//! `domctl rbac` CLI: lossless Nix edit, compile, sign and atomic publish.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, BufRead};
use std::path::Path;

use crypto::cert::{DalekEd25519, Ed25519Signer, hash_auth_domain};
use r9_rbac::PermMask;

use crate::rbac_compile::{
    CompiledPolicyIr, compile_nix_to_ir, extract_domain_name, normalize_scope_path,
};
use crate::rbac_cst::{ListEdit, RbacMutation, RoleAclField, apply_mutations_lossless};
use crate::rbac_wire::{
    DecodedPolicySnapshot, SigningParams, decode_and_verify_rbac_policy, encode_signed_rbac_policy,
};

pub struct RbacPaths {
    pub domain_name: String,
    pub nix_path: String,
    pub policy_out_path: String,
    pub issuer_kid: u16,
    pub current_epoch: u16,
}

/// Executes `domctl rbac <subcommand> [flags]`.
pub fn run_rbac_cli(args: &[String]) -> Result<(), String> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Err(usage_text());
    };
    let tail = &args[1..];

    match subcommand {
        "help" | "--help" | "-h" => {
            println!("{}", usage_text());
            Ok(())
        }
        "explain" => {
            let nix_path = flag_opt(tail, "nix").unwrap_or_else(|| "/cfg/r9/rbac.nix".to_owned());
            let nix_src =
                fs::read_to_string(&nix_path).map_err(|e| format!("read {nix_path}: {e}"))?;
            let paths = paths_from_flags(tail, &nix_src)?;
            let previous = load_signing_seed(tail).ok().and_then(|seed| {
                let domain_hash = hash_auth_domain(&paths.domain_name);
                let authority_pub = DalekEd25519.pubkey_from_seed(&seed);
                fs::read(&paths.policy_out_path).ok().and_then(|raw| {
                    decode_and_verify_rbac_policy(&DalekEd25519, &raw, &domain_hash, 0, |kid| {
                        (kid == paths.issuer_kid).then_some(authority_pub)
                    })
                    .ok()
                })
            });
            let policy_seq = previous.as_ref().map_or(0, |snapshot| snapshot.header.policy_seq);
            let ir = compile_nix_to_ir(&paths.domain_name, &nix_src, previous.as_ref())
                .map_err(|e| e.to_string())?;
            let principal = flag_val(tail, "principal")?;
            let scope = flag_val(tail, "scope")?;
            print_explain_report(&ir, &principal, &scope, policy_seq)
        }
        "batch" => {
            let nix_path = flag_opt(tail, "nix").unwrap_or_else(|| "/cfg/r9/rbac.nix".to_owned());
            let nix_src =
                fs::read_to_string(&nix_path).map_err(|e| format!("read {nix_path}: {e}"))?;
            let paths = paths_from_flags(tail, &nix_src)?;
            let seed = load_signing_seed(tail)?;
            let stdin = io::stdin();
            let mut mutations = Vec::new();
            for line in stdin.lock().lines() {
                let line = line.map_err(|e| format!("stdin read failed: {e}"))?;
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                let tokens = trimmed.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
                mutations.push(parse_mutation_tokens(&tokens)?);
            }
            if mutations.is_empty() {
                return Err("rbac batch: no mutations on stdin".to_owned());
            }
            let seq = mutate_compile_and_publish(&paths, &mutations, &seed)?;
            println!(
                "rbac updated ({} edit(s)): domain={} policy_seq={seq}",
                mutations.len(),
                paths.domain_name
            );
            Ok(())
        }
        "compile" | "apply" => {
            let nix_path = flag_opt(tail, "nix").unwrap_or_else(|| "/cfg/r9/rbac.nix".to_owned());
            let nix_src =
                fs::read_to_string(&nix_path).map_err(|e| format!("read {nix_path}: {e}"))?;
            let paths = paths_from_flags(tail, &nix_src)?;
            let seed = load_signing_seed(tail)?;
            let seq = compile_and_publish_atomic(&paths, None, &nix_src, &seed)?;
            println!(
                "rbac.policy published: domain={} policy_seq={seq} out={}",
                paths.domain_name, paths.policy_out_path
            );
            Ok(())
        }
        _ => {
            let mutation = parse_mutation_tokens(args)?;
            let nix_path = flag_opt(tail, "nix").unwrap_or_else(|| "/cfg/r9/rbac.nix".to_owned());
            let nix_src =
                fs::read_to_string(&nix_path).map_err(|e| format!("read {nix_path}: {e}"))?;
            let paths = paths_from_flags(tail, &nix_src)?;
            let seed = load_signing_seed(tail)?;
            let seq = mutate_compile_and_publish(&paths, &[mutation], &seed)?;
            println!("rbac updated: domain={} policy_seq={seq}", paths.domain_name);
            Ok(())
        }
    }
}

fn paths_from_flags(args: &[String], nix_src: &str) -> Result<RbacPaths, String> {
    let domain_name = flag_opt(args, "dom")
        .or_else(|| extract_domain_name(nix_src))
        .ok_or("missing --dom (and networking.domain not found in rbac.nix)")?;
    let nix_path = flag_opt(args, "nix").unwrap_or_else(|| "/cfg/r9/rbac.nix".to_owned());
    let policy_out_path =
        flag_opt(args, "out").unwrap_or_else(|| format!("/n/dom/{domain_name}/rbac.policy"));
    let issuer_kid = parse_flag(args, "kid", 1)?;
    let current_epoch = parse_flag(args, "epoch", 1)?;
    Ok(RbacPaths { domain_name, nix_path, policy_out_path, issuer_kid, current_epoch })
}

fn parse_flag(args: &[String], name: &str, default: u16) -> Result<u16, String> {
    match flag_opt(args, name) {
        None => Ok(default),
        Some(value) => value.parse().map_err(|_| format!("--{name}: not a u16")),
    }
}

fn load_signing_seed(args: &[String]) -> Result<[u8; 32], String> {
    let key_path = flag_opt(args, "key").unwrap_or_else(|| "/adm/keys/da.sign".to_owned());
    let text = fs::read_to_string(&key_path).map_err(|e| format!("read {key_path}: {e}"))?;
    crate::hex32(text.trim()).map_err(|e| format!("{key_path}: {e}"))
}

fn mutate_compile_and_publish(
    paths: &RbacPaths,
    mutations: &[RbacMutation],
    seed: &[u8; 32],
) -> Result<u64, String> {
    let original =
        fs::read_to_string(&paths.nix_path).map_err(|e| format!("read {}: {e}", paths.nix_path))?;
    let updated = apply_mutations_lossless(&original, mutations).map_err(|e| e.to_string())?;
    compile_and_publish_atomic(paths, Some(&updated), &updated, seed)
}

fn compile_and_publish_atomic(
    paths: &RbacPaths,
    write_updated_nix: Option<&str>,
    nix_to_compile: &str,
    seed: &[u8; 32],
) -> Result<u64, String> {
    let domain_hash = hash_auth_domain(&paths.domain_name);
    let authority_pub = DalekEd25519.pubkey_from_seed(seed);

    let previous: Option<DecodedPolicySnapshot> = match fs::read(&paths.policy_out_path) {
        Ok(raw) => Some(
            decode_and_verify_rbac_policy(&DalekEd25519, &raw, &domain_hash, 0, |kid| {
                (kid == paths.issuer_kid).then_some(authority_pub)
            })
            .map_err(|e| {
                format!("existing {} verification failed: {e:?}", paths.policy_out_path)
            })?,
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("read {}: {error}", paths.policy_out_path)),
    };

    let next_seq =
        previous.as_ref().map_or(1u64, |snapshot| snapshot.header.policy_seq.saturating_add(1));

    let ir = compile_nix_to_ir(&paths.domain_name, nix_to_compile, previous.as_ref())
        .map_err(|e| e.to_string())?;
    let params = SigningParams {
        issuer_kid: paths.issuer_kid,
        flags: 0,
        policy_seq: next_seq,
        issued_epoch: paths.current_epoch.max(1),
        min_valid_epoch: 1,
    };
    let signed = encode_signed_rbac_policy(&DalekEd25519, seed, &ir, &params)
        .map_err(|e| format!("serialize RBAC policy failed: {e:?}"))?;

    let _ = decode_and_verify_rbac_policy(&DalekEd25519, &signed, &domain_hash, next_seq, |_| {
        Some(authority_pub)
    })
    .map_err(|e| format!("post-sign self-check failed: {e:?}"))?;

    if let Some(new_nix) = write_updated_nix {
        write_atomic_exact(&paths.nix_path, new_nix.as_bytes())?;
    }
    if let Some(parent) = Path::new(&paths.policy_out_path).parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    write_atomic_exact(&paths.policy_out_path, &signed)?;
    Ok(next_seq)
}

fn write_atomic_exact(path: &str, bytes: &[u8]) -> Result<(), String> {
    let temporary = format!("{path}.tmp");
    fs::write(&temporary, bytes).map_err(|e| format!("write {temporary}: {e}"))?;
    fs::rename(&temporary, path).map_err(|e| format!("rename {temporary} -> {path}: {e}"))
}

pub fn parse_mutation_tokens(args: &[String]) -> Result<RbacMutation, String> {
    let Some(command) = args.first().map(String::as_str) else {
        return Err("empty rbac mutation command".to_owned());
    };
    let flags = &args[1..];

    match command {
        "member-add" | "member-drop" => Ok(RbacMutation::RoleMembership {
            role: flag_val(flags, "role")?,
            principal: flag_val(flags, "principal")?,
            op: if command == "member-add" { ListEdit::AddUnique } else { ListEdit::Remove },
        }),
        "role-grant" | "role-ungrant" | "role-ungant" => Ok(RbacMutation::RoleAclPerms {
            role: flag_val(flags, "role")?,
            scope: normalize_scope_path(&flag_val(flags, "scope")?),
            field: RoleAclField::Grant,
            perms: split_csv(&flag_val(flags, "perms")?),
            op: if command == "role-grant" { ListEdit::AddUnique } else { ListEdit::Remove },
        }),
        "role-narrow" | "role-unnarrow" => Ok(RbacMutation::RoleAclPerms {
            role: flag_val(flags, "role")?,
            scope: normalize_scope_path(&flag_val(flags, "scope")?),
            field: RoleAclField::Narrow,
            perms: split_csv(&flag_val(flags, "perms")?),
            op: if command == "role-narrow" { ListEdit::AddUnique } else { ListEdit::Remove },
        }),
        "role-guard-deny" | "role-unguard-deny" => Ok(RbacMutation::RoleAclPerms {
            role: flag_val(flags, "role")?,
            scope: normalize_scope_path(&flag_val(flags, "scope")?),
            field: RoleAclField::GuardrailDeny,
            perms: split_csv(&flag_val(flags, "perms")?),
            op: if command == "role-guard-deny" { ListEdit::AddUnique } else { ListEdit::Remove },
        }),
        "role-include" | "role-uninclude" => {
            let parent = flag_opt(flags, "parent")
                .or_else(|| flag_opt(flags, "add-parent"))
                .ok_or("missing required flag `--parent`")?;
            Ok(RbacMutation::RoleParentInclude {
                role: flag_val(flags, "role")?,
                parent_role: parent,
                op: if command == "role-include" { ListEdit::AddUnique } else { ListEdit::Remove },
            })
        }
        "user-allow" | "user-unallow" | "user-deny" | "user-undeny" => {
            let is_deny = command == "user-deny" || command == "user-undeny";
            let op = if command == "user-allow" || command == "user-deny" {
                ListEdit::AddUnique
            } else {
                ListEdit::Remove
            };
            Ok(RbacMutation::UserDirectAcl {
                principal: flag_val(flags, "principal")?,
                scope: normalize_scope_path(&flag_val(flags, "scope")?),
                is_deny,
                perms: split_csv(&flag_val(flags, "perms")?),
                op,
            })
        }
        "user-role-add" | "user-role-drop" => Ok(RbacMutation::UserRoleOverride {
            principal: flag_val(flags, "principal")?,
            role: flag_val(flags, "role")?,
            is_drop_list: command == "user-role-drop",
            op: if command == "user-role-add" { ListEdit::AddUnique } else { ListEdit::Remove },
        }),
        "provider-enable" | "provider-disable" => Ok(RbacMutation::RoadsProviderToggle {
            roads_domain: flag_val(flags, "provider")?,
            enabled: command == "provider-enable",
        }),
        "set-quota-profile" => {
            let name = flags
                .first()
                .filter(|arg| !arg.starts_with("--"))
                .cloned()
                .ok_or("set-quota-profile needs a profile name")?;
            let rest = &flags[1..];
            let sustained_bps = flag_val(rest, "bps")?;
            let burst_bytes = flag_val(rest, "burst")?;
            r9_rbac::parse_quantity(&sustained_bps)
                .map_err(|_| format!("--bps: invalid quantity `{sustained_bps}`"))?;
            r9_rbac::parse_quantity(&burst_bytes)
                .map_err(|_| format!("--burst: invalid quantity `{burst_bytes}`"))?;
            let max_iops: u32 = flag_val(rest, "iops")?
                .parse()
                .map_err(|_| "--iops: not a u32".to_owned())?;
            let max_fids: u16 = flag_val(rest, "fids")?
                .parse()
                .map_err(|_| "--fids: not a u16".to_owned())?;
            let qos_class = flag_val(rest, "qos")?;
            r9_rbac::parse_qos_class(&qos_class)
                .map_err(|_| format!("--qos: unknown class `{qos_class}`"))?;
            Ok(RbacMutation::QuotaProfileSet {
                name,
                sustained_bps,
                burst_bytes,
                max_iops,
                max_fids,
                qos_class,
                elastic: has_flag(rest, "elastic"),
                hard_reject: has_flag(rest, "hard-reject"),
                deny_bulk_on_congestion: has_flag(rest, "deny-bulk-congested"),
            })
        }
        "scope-quota" => {
            let scope = normalize_scope_path(
                &flags
                    .first()
                    .filter(|arg| !arg.starts_with("--"))
                    .cloned()
                    .ok_or("scope-quota needs a scope path")?,
            );
            let rest = &flags[1..];
            if let Some(role) = flag_opt(rest, "role") {
                let quota = flag_val(rest, "quota")?;
                Ok(RbacMutation::ScopeQuota { scope, role: Some(role), quota })
            } else {
                let quota = flag_opt(rest, "guardrail")
                    .or_else(|| flag_opt(rest, "quota"))
                    .ok_or("scope-quota needs --guardrail <profile>")?;
                Ok(RbacMutation::ScopeQuota { scope, role: None, quota })
            }
        }
        "provider-ceiling" => {
            let provider = flags
                .first()
                .filter(|arg| !arg.starts_with("--"))
                .cloned()
                .ok_or("provider-ceiling needs a provider name")?;
            let rest = &flags[1..];
            let quota = flag_opt(rest, "quota")
                .or_else(|| flag_opt(rest, "profile"))
                .ok_or("provider-ceiling needs --quota <profile>")?;
            Ok(RbacMutation::ProviderCeilingQuota { provider, quota })
        }
        other => Err(format!("unknown `domctl rbac` subcommand `{other}`\n{}", usage_text())),
    }
}

fn print_explain_report(
    ir: &CompiledPolicyIr,
    principal_spec: &str,
    raw_scope: &str,
    policy_seq: u64,
) -> Result<(), String> {
    let (domain_part, uid_text) = principal_spec
        .split_once(':')
        .ok_or_else(|| format!("invalid --principal `{principal_spec}`"))?;
    let uid: u32 =
        uid_text.parse().map_err(|_| format!("invalid numeric uid in `{principal_spec}`"))?;

    let slot = if domain_part == "local" || domain_part == ir.domain_name {
        0u16
    } else {
        let provider_hash = hash_auth_domain(domain_part);
        ir.providers
            .iter()
            .find(|provider| provider.provider_domain_hash == provider_hash)
            .map(|provider| provider.provider_slot)
            .ok_or_else(|| format!("untrusted roads provider `{domain_part}`"))?
    };

    let provider = ir
        .providers
        .iter()
        .find(|provider| provider.provider_slot == slot)
        .ok_or("missing provider slot")?;
    let principal = ir
        .principals
        .iter()
        .find(|principal| principal.provider_slot == slot && principal.principal_uid == uid);

    let target = normalize_scope_path(raw_scope);
    let matched_scope = ir
        .scopes
        .iter()
        .filter(|scope| scope_matches_scope(&scope.canon_path, &target))
        .max_by_key(|scope| scope.canon_path.len())
        .unwrap_or(&ir.scopes[0]);

    let active_roles: &[u16] = principal
        .map(|principal| principal.active_roles.as_slice())
        .unwrap_or(provider.default_roles.as_slice());

    let mut role_allow = PermMask::EMPTY;
    let mut guard_deny = PermMask::EMPTY;
    for &role_id in active_roles {
        if let Some(rule) = ir
            .scope_role_rules
            .iter()
            .find(|rule| rule.scope_id == matched_scope.scope_id && rule.role_id == role_id)
        {
            role_allow = role_allow.union(rule.allow);
            guard_deny = guard_deny.union(rule.guard_deny);
        }
    }

    let (user_allow, user_deny) = principal
        .and_then(|principal| {
            principal
                .overrides
                .iter()
                .find(|override_spec| override_spec.scope_id == matched_scope.scope_id)
                .map(|override_spec| (override_spec.allow, override_spec.deny))
        })
        .unwrap_or((PermMask::EMPTY, PermMask::EMPTY));

    let ceiling = if provider.enabled { provider.allowed_perm_ceiling } else { PermMask::EMPTY };
    let effective = role_allow
        .difference(guard_deny)
        .union(user_allow)
        .difference(user_deny)
        .intersect(ceiling);

    let role_labels: Vec<&str> = active_roles
        .iter()
        .filter_map(|&role_id| ir.role_names.get(role_id as usize).map(String::as_str))
        .collect();

    println!(
        "principal:     {principal_spec} (slot={slot}, mapped_uid=0x{:08x})",
        principal.map_or(0, |principal| principal.mapped_local_uid)
    );
    println!(
        "matched_scope: {} (scope_id={}, stateless_epoch={})",
        matched_scope.canon_path, matched_scope.scope_id, matched_scope.stateless_epoch
    );
    println!("active_roles:  [{}]", role_labels.join(", "));
    println!("role_allow:    {} (0x{:04x})", format_perms(role_allow), role_allow.0);
    println!("guard_deny:    {} (0x{:04x})", format_perms(guard_deny), guard_deny.0);
    println!("user_allow:    {} (0x{:04x})", format_perms(user_allow), user_allow.0);
    println!("user_deny:     {} (0x{:04x})", format_perms(user_deny), user_deny.0);
    println!("ceiling:       {} (0x{:04x})", format_perms(ceiling), ceiling.0);
    println!(
        "effective:     {} (0x{:04x}) [policy_seq={policy_seq}]",
        format_perms(effective),
        effective.0
    );
    let snapshot = DecodedPolicySnapshot::from_ir(ir);
    let base_policy = snapshot.to_decoded_policy();
    let ctx = if uid == r9_rbac::ANON_UID {
        base_policy.resolve_anonymous()
    } else {
        base_policy
            .resolve_principal(slot, uid, 0)
            .ok_or_else(|| format!("cannot resolve principal {principal_spec}"))?
    };
    let effective_quota = ir
        .quota
        .effective_permission(&base_policy, &ctx, matched_scope.scope_id)
        .map_err(|error| format!("quota evaluation failed: {error:?}"))?;
    let profile_label = if effective_quota.quota_id == r9_rbac::QuotaProfileId::INVALID {
        "composed".to_owned()
    } else {
        ir.quota_profile_names
            .get(effective_quota.quota_id.0 as usize)
            .cloned()
            .unwrap_or_else(|| format!("profile#{}", effective_quota.quota_id.0))
    };
    let provider_quota_id = ir
        .quota
        .bindings
        .iter()
        .find(|binding| {
            binding.kind == r9_rbac::QuotaBindingKind::ProviderCeiling
                && binding.provider_slot == slot
        })
        .map(|binding| binding.quota_id.0);
    let guardrail_quota_ids: Vec<u16> = ir
        .quota
        .bindings
        .iter()
        .filter(|binding| {
            binding.kind == r9_rbac::QuotaBindingKind::ScopeGuardrail
                && ir
                    .scopes
                    .iter()
                    .any(|scope| scope.scope_id == binding.scope_id && domain_part_matches(&scope.canon_path, &target))
        })
        .map(|binding| binding.quota_id.0)
        .collect();
    println!("quota_profile: {profile_label} (quota_id={})", effective_quota.quota_id.0);
    println!(
        "quota:         sustained_bps={} burst_bytes={} max_iops={} max_stateful_fids={} qos_class={} flags=0x{:02x}",
        effective_quota.quota.sustained_bps,
        effective_quota.quota.burst_bytes,
        effective_quota.quota.max_iops,
        effective_quota.quota.max_stateful_fids,
        effective_quota.quota.qos_class,
        effective_quota.quota.flags,
    );
    println!(
        "provider_clamp: {}",
        provider_quota_id
            .map(|id| format!("provider_ceiling_quota_id={id}"))
            .unwrap_or_else(|| "none".to_owned())
    );
    println!(
        "guardrail_clamp: {}",
        if guardrail_quota_ids.is_empty() {
            "none".to_owned()
        } else {
            format!(
                "guardrail_quota_ids={:?}",
                guardrail_quota_ids
            )
        }
    );
    Ok(())
}

fn domain_part_matches(scope_path: &str, target: &str) -> bool {
    scope_matches_scope(scope_path, target)
}

fn scope_matches_scope(scope_path: &str, target: &str) -> bool {
    if scope_path == "/" || scope_path == target {
        return true;
    }
    if scope_path.starts_with("svc://") {
        return false;
    }
    target.starts_with(scope_path) && target.as_bytes().get(scope_path.len()) == Some(&b'/')
}

fn format_perms(mask: PermMask) -> String {
    if mask.is_empty() {
        return "none".to_owned();
    }
    let table = [
        (PermMask::WALK, "walk"),
        (PermMask::READ, "read"),
        (PermMask::WRITE, "write"),
        (PermMask::APPEND, "append"),
        (PermMask::CREATE, "create"),
        (PermMask::REMOVE, "remove"),
        (PermMask::STAT, "stat"),
        (PermMask::WSTAT, "wstat"),
        (PermMask::EXEC, "exec"),
        (PermMask::LEASE_READ, "lease_read"),
        (PermMask::LEASE_WRITE, "lease_write"),
        (PermMask::STREAM, "stream"),
        (PermMask::DELEGATE, "delegate"),
    ];
    table
        .iter()
        .filter_map(|&(bit, name)| mask.contains(bit).then_some(name))
        .collect::<Vec<_>>()
        .join("|")
}

fn flag_val(args: &[String], name: &str) -> Result<String, String> {
    flag_opt(args, name).ok_or_else(|| format!("missing required flag `--{name}`"))
}

fn has_flag(args: &[String], name: &str) -> bool {
    let dashed = format!("--{name}");
    args.iter().any(|arg| arg == &dashed)
}

fn flag_opt(args: &[String], name: &str) -> Option<String> {
    let dashed = format!("--{name}");
    let dashed_eq = format!("--{name}=");
    let bare_eq = format!("{name}=");
    let mut index = 0usize;
    while index < args.len() {
        let token = &args[index];
        if token == &dashed || token == name {
            return args.get(index + 1).cloned();
        }
        if let Some(value) = token.strip_prefix(&dashed_eq) {
            return Some(value.to_owned());
        }
        if let Some(value) = token.strip_prefix(&bare_eq) {
            return Some(value.to_owned());
        }
        index += 1;
    }
    None
}

fn split_csv(value: &str) -> Vec<String> {
    value.split(',').map(str::trim).filter(|token| !token.is_empty()).map(str::to_owned).collect()
}

fn usage_text() -> String {
    [
        "usage: domctl rbac <subcommand> [flags]",
        "  compile | apply                     [--dom <d>] [--nix <path>] [--out <path>] --key <seed>",
        "  member-add | member-drop            --role <r> --principal <dom:uid>",
        "  role-grant | role-ungrant           --role <r> --scope <path> --perms <p1,p2>",
        "  role-narrow | role-unnarrow         --role <r> --scope <path> --perms <p1,p2>",
        "  role-guard-deny | role-unguard-deny --role <r> --scope <path> --perms <p1,p2>",
        "  role-include | role-uninclude       --role <r> --parent <parent_role>",
        "  user-allow | user-unallow           --principal <dom:uid> --scope <path> --perms <p1,p2>",
        "  user-deny  | user-undeny            --principal <dom:uid> --scope <path> --perms <p1,p2>",
        "  user-role-add | user-role-drop      --principal <dom:uid> --role <r>",
        "  provider-enable | provider-disable  --provider <roads_domain>",
        "  set-quota-profile <name> --bps <q> --burst <q> --iops <n> --fids <n> --qos <class> [--elastic] [--hard-reject] [--deny-bulk-congested]",
        "  scope-quota <path> --guardrail <profile>",
        "  scope-quota <path> --role <role> --quota <profile>",
        "  provider-ceiling <provider> --quota <profile>",
        "  explain                             --principal <dom:uid> --scope <path>",
        "  batch                               (newline-delimited commands on stdin)",
        "",
        "flags may be written `--name value`, `--name=value` or `name=value`.",
    ]
    .join("\n")
}
