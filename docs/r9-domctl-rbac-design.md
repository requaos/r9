# Plan r9 `domctl rbac` Rowan-CST Mutator & `R9RBAC01` Binary Policy Serializer

```text
Network Working Group                                     Plan r9 Architecture Group
Design Specification: R9-DOMCTL-RBAC-01                                  J. Doe, Ed.
Document Path: docs/r9-domctl-rbac-design.md
Target Crate: sys/src/libstd_r9/examples/domctl/                     Plan r9 Systems
Integrates: R9-RBAC-01, R9-ROADS-01, r9-nixcfg, r9nvram                December 2026
```

> **Codebase Alignment Note (2026-12-11):** `domctl` lives at `sys/src/libstd_r9/examples/domctl/` (standalone `libstd_r9` workspace, compiled to native static **ELF64** via `cargo xtask std --arch {x86-64,aarch64} --program domctl` per `STD-K06`; `elf2aout` was deleted in `09-18`) and `r9-nixcfg` lives at `sys/src/lib/r9-nixcfg/`. In the code listings below, `ScrubBytes<32>` maps to `zeroize::Zeroizing<[u8; 32]>` and `AeadPrimitives` maps to `crypto::cert` / `crypto::mac::Blake3`. Companion specs: `docs/r9-rbac-stacked-acl-spec.md` (`R9-RBAC-01`), `docs/r9-roads-federated-identity-spec.md` (`R9-ROADS-01`), `docs/r9-roadssrv-daemon-design.md` (`R9-ROADSSRV-01`).

## 1. Architectural Overview & Design Invariants

On a Plan r9 Domain Authority (`da01`), `/cfg/r9/rbac.nix` is the human-authored declarative source of truth for sovereign Role-Based Access Control (RBAC), stacked role inheritance, fine-grained 16-bit subtree ACLs, and federated **`roads`** provider ceilings (`R9-RBAC-01`, `R9-ROADS-01`). At the same time, cluster servers (`exportfs`, `fossil01`, `venti01`, `cpusrv`) evaluate `/n/dom/<dom>/rbac.policy`—a compact, little-endian, Ed25519-signed binary artifact (`R9RBAC01`) distributed coherently across the mesh via `9P2000.aead` `QTLEASED` (`0x40`) cache contracts.

`sys/src/libstd_r9/examples/domctl` bridges human administration and wire-speed enforcement in a single atomic pipeline without requiring `MeshCert` re-issuance or `revoked.roar` churn on team changes:

1. **100% Comment- & Whitespace-Preserving Nix Surgery (`rbac_cst.rs`):** Using `rnix` (`0.11+`) backed by `rowan`'s red-green Concrete Syntax Tree (CST), `domctl rbac` locates Exact `TextRange` byte spans inside `/cfg/r9/rbac.nix` and performs targeted text splices. Operator comments (`# ...`), blank lines, indentation styles, and unrelated Nix expressions outside the edited attribute remain byte-for-byte untouched, and every splice re-parses cleanly through `rnix::Root::parse` before touching disk.
2. **Deterministic DAG Folding & Scope Epoch Tracking (`rbac_compile.rs`):** Compiles the Nix RBAC model through Kahn's topological sort (`compile_role_dag`), computes federated `roads` UID high-bit slots (`0x8000_0000 | slot_hash`), and compares the newly folded `(ScopeId, RoleId)` and `PrincipalRecord` read permissions against the currently active `/n/dom/<dom>/rbac.policy` so `ScopeRecord.stateless_epoch` advances **only** on `Immutable` (`0x20`) scopes whose read access narrowed.
3. **Zero-Cast `#![forbid(unsafe_code)]` Binary Serialization (`rbac_wire.rs`):** Packs the 160-byte `SignedRbacHeader` (`magic = b"R9RBAC01"`) and all six aligned table sections exclusively with bounds-checked `to_le_bytes()` / `from_le_bytes()` writers, computes `BLAKE3("r9 rbac body v1" || body)`, and signs `"r9 rbac hdr sig" || header[0..96]` using `da01`'s unlocked operational Ed25519 signing key (`ScrubBytes<32>`).
4. **Atomic Publish & `QTLEASED` Fleet Push (`rbac_cmd.rs`):** Stages `/cfg/r9/rbac.nix.tmp` $\to$ `/cfg/r9/rbac.nix`, monotonically increments `policy_seq = prev_seq + 1`, atomically commits `/n/dom/<dom>/rbac.policy`, and triggers `Tlease_revoke` (`134`) across subscribed `exportfs` and `fossil` servers.
5. **128-Byte `exec(2)` `argv` Compliance (`STATE.md` Standing Rule):** Every `domctl rbac` flag is short and composable well within Plan r9's 128-byte per-argument kernel `exec(2)` ceiling, with `domctl rbac batch` accepting newline-delimited operations over `stdin` for large bulk provisioning scripts.

---

## 2. Crate Layout & `Cargo.toml` (`sys/src/libstd_r9/examples/domctl/`)

`domctl` compiles against `libstd_r9` into a native static **ELF64** binary (`cargo xtask std --arch {x86-64,aarch64} --program domctl`, loaded directly by `port/src/image.rs` + `port/src/elf.rs` per `STD-K06`) and shares `#![no_std]` primitives with `crypto` and `r9-rbac`.

```text
sys/src/libstd_r9/examples/domctl/
├── Cargo.toml
└── src/
    ├── main.rs          # Process hardening (`noswap`, `private`, `RFNOLEGACY`) & CLI router
    ├── invite.rs        # Existing `R9QR1` / `--qr-draw` / `--qr-utf8` enrollment issuer
    ├── qr_iso18004.rs   # Existing zero-dep ISO/IEC 18004 QR encoder
    ├── rbac_cst.rs      # Lossless `rnix` / `rowan` CST locator & byte-span splicer
    ├── rbac_compile.rs  # Nix AST -> `RbacModel` extractor, Kahn DAG folder, & epoch differ
    ├── rbac_wire.rs     # Deterministic `R9RBAC01` binary serializer, verifier, & decoder
    └── rbac_cmd.rs      # Atomic file staging, Ed25519 signing, `explain` audit, & `batch` stdin
```

```toml
# sys/src/libstd_r9/examples/domctl/Cargo.toml
[package]
name = "domctl"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Plan r9 Domain Authority controller: certs, CRLs, QR invites, and RBAC compiler"
license = "MIT OR Apache-2.0"

[dependencies]
crypto = { path = "../../../../crypto" }
ds = { path = "../../../../ds" }
r9-rbac = { path = "../../../lib/r9-rbac" }
r9-draw = { path = "../../../lib/r9-draw", optional = true }

# Pure-Rust lossless Nix Concrete Syntax Tree parser (zero C dependencies, `#![forbid(unsafe_code)]` clean)
rnix = "0.11"
rowan = "0.15"

[features]
default = ["qr-draw"]
qr-draw = ["dep:r9-draw"]
```

---

## 3. Lossless `rowan`-CST Mutator (`src/rbac_cst.rs`)

Rather than pretty-printing an abstract syntax tree—which destroys inline `#` comments, reorders attribute keys, and creates noisy Git diffs—`rbac_cst.rs` traverses `rnix`'s `rowan::SyntaxNode` tree to find exact byte offsets (`TextRange`) and applies surgical single-span string replacements:

* **Dotted Attribute Path Descent:** Transparently handles both nested attrsets (`mesh = { rbac = { ... }; };`) and Nix dotted attrpaths (`mesh.rbac.roles = { ... };`, `acls."/n/fossil/jv-tapeout" = { ... };`).
* **Idempotent List Edits (`ListOp::AddUnique` / `ListOp::RemoveValue`):** Adds string tokens (`"local:1001"`, `"walk"`, `"litho-jv.roads:4011"`) only if not already present, and removes target string tokens cleanly along with their trailing whitespace while preserving neighboring `# inline comments` inside `[ ... ]` lists.
* **Post-Splice Syntax Gate:** Every mutation immediately re-parses the resulting string via `rnix::Root::parse(&mutated).ok()` before returning, making it impossible for `domctl rbac` to write syntactically corrupt Nix to `/cfg/r9/rbac.nix`.

```rust
// sys/src/libstd_r9/examples/domctl/src/rbac_cst.rs
#![forbid(unsafe_code)]

use std::fmt;

use rnix::ast::{self, AstToken, HasEntry};
use rnix::{Root, SyntaxKind, SyntaxNode};
use rowan::ast::AstNode;
use rowan::TextSize;

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum CstEditError {
    ParseError(String),
    RootAttrsetNotFound,
    UnexpectedExprKind { path: String, found: String },
    PostSpliceValidationFailed(String),
}

impl fmt::Display for CstEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ParseError(e) => write!(f, "rbac.nix syntax error: {e}"),
            Self::RootAttrsetNotFound => {
                write!(f, "rbac.nix root must be an attrset or lambda returning an attrset")
            }
            Self::UnexpectedExprKind { path, found } => {
                write!(f, "expected list or attrset at `{path}`, found `{found}`")
            }
            Self::PostSpliceValidationFailed(e) => {
                write!(f, "internal CST splice validation failed (aborted write): {e}")
            }
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ListEdit {
    AddUnique,
    Remove,
}

/// High-level declarative mutations corresponding to all three administrative RBAC paths:
/// (A) Direct user access edits, (B) Role/ACL & inheritance edits, (C) Membership add/drop.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RbacMutation {
    /// `domctl rbac member-add` / `member-drop`
    RoleMembership {
        role: String,
        principal: String,
        op: ListEdit,
    },
    /// `domctl rbac role-grant` / `role-narrow` / `role-guard-deny`
    RoleAclPerms {
        role: String,
        scope: String,
        field: RoleAclField,
        perms: Vec<String>,
        op: ListEdit,
    },
    /// `domctl rbac role-include` / `role-uninclude`
    RoleParentInclude {
        role: String,
        parent_role: String,
        op: ListEdit,
    },
    /// `domctl rbac user-allow` / `user-deny`
    UserDirectAcl {
        principal: String,
        scope: String,
        is_deny: bool,
        perms: Vec<String>,
        op: ListEdit,
    },
    /// `domctl rbac user-role-add` / `user-role-drop` (in `principalOverrides.<p>.addRoles/dropRoles`)
    UserRoleOverride {
        principal: String,
        role: String,
        is_drop_list: bool,
        op: ListEdit,
    },
    /// `domctl rbac provider-enable` / `provider-disable` (instant `roads` defederation)
    RoadsProviderToggle {
        roads_domain: String,
        enabled: bool,
    },
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RoleAclField {
    Grant,
    Narrow,
    GuardrailDeny,
}

impl RoleAclField {
    pub const fn attr_name(self) -> &'static str {
        match self {
            Self::Grant => "grant",
            Self::Narrow => "narrow",
            Self::GuardrailDeny => "guardrailDeny",
        }
    }
}

/// Applies a batch of `RbacMutation` operations sequentially to `nix_src`,
/// preserving 100% of surrounding comments and formatting.
pub fn apply_mutations_lossless(
    nix_src: &str,
    mutations: &[RbacMutation],
) -> Result<String, CstEditError> {
    // Verify initial syntax before any splice
    let _ = parse_checked(nix_src)?;
    let mut current = nix_src.to_owned();

    for m in mutations {
        current = apply_single_mutation(&current, m)?;
        // Re-verify full CST validity after every atomic splice
        let _ = parse_checked(&current)
            .map_err(|e| CstEditError::PostSpliceValidationFailed(e.to_string()))?;
    }
    Ok(current)
}

fn apply_single_mutation(src: &str, m: &RbacMutation) -> Result<String, CstEditError> {
    match m {
        RbacMutation::RoleMembership { role, principal, op } => mutate_string_list_at_path(
            src,
            &["mesh", "rbac", "memberships", role.as_str()],
            std::slice::from_ref(principal),
            *op,
        ),
        RbacMutation::RoleAclPerms {
            role,
            scope,
            field,
            perms,
            op,
        } => mutate_string_list_at_path(
            src,
            &["mesh", "rbac", "roles", role.as_str(), "acls", scope.as_str(), field.attr_name()],
            perms,
            *op,
        ),
        RbacMutation::RoleParentInclude {
            role,
            parent_role,
            op,
        } => mutate_string_list_at_path(
            src,
            &["mesh", "rbac", "roles", role.as_str(), "includes"],
            std::slice::from_ref(parent_role),
            *op,
        ),
        RbacMutation::UserDirectAcl {
            principal,
            scope,
            is_deny,
            perms,
            op,
        } => {
            let leaf = if *is_deny { "deny" } else { "allow" };
            mutate_string_list_at_path(
                src,
                &[
                    "mesh",
                    "rbac",
                    "principalOverrides",
                    principal.as_str(),
                    "acls",
                    scope.as_str(),
                    leaf,
                ],
                perms,
                *op,
            )
        }
        RbacMutation::UserRoleOverride {
            principal,
            role,
            is_drop_list,
            op,
        } => {
            let leaf = if *is_drop_list { "dropRoles" } else { "addRoles" };
            mutate_string_list_at_path(
                src,
                &["mesh", "rbac", "principalOverrides", principal.as_str(), leaf],
                std::slice::from_ref(role),
                *op,
            )
        }
        RbacMutation::RoadsProviderToggle {
            roads_domain,
            enabled,
        } => mutate_bool_at_path(
            src,
            &["mesh", "rbac", "roadsProviders", roads_domain.as_str(), "enabled"],
            *enabled,
        ),
    }
}

pub(crate) fn parse_checked(src: &str) -> Result<Root, CstEditError> {
    let parse = Root::parse(src);
    if !parse.errors().is_empty() {
        let joined = parse
            .errors()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(CstEditError::ParseError(joined));
    }
    Ok(parse.tree())
}

/// Extracts the top-level `ast::AttrSet` from either `{ ... }` or `{ config, lib, ... }: { ... }`.
pub(crate) fn root_attrset(root: &Root) -> Result<ast::AttrSet, CstEditError> {
    let mut expr = root.expr().ok_or(CstEditError::RootAttrsetNotFound)?;
    while let ast::Expr::Lambda(lam) = expr {
        expr = lam.body().ok_or(CstEditError::RootAttrsetNotFound)?;
    }
    match expr {
        ast::Expr::AttrSet(set) => Ok(set),
        _ => Err(CstEditError::RootAttrsetNotFound),
    }
}

/// Decodes a single Nix attribute segment (`ident` or `"quoted.string"`) to its logical string key.
pub(crate) fn attr_segment_text(attr: &ast::Attr) -> Option<String> {
    match attr {
        ast::Attr::Ident(id) => id.ident_token().map(|t| t.text().to_owned()),
        ast::Attr::Str(s) => decode_simple_nix_str(s),
        ast::Attr::Dynamic(_) => None,
    }
}

pub(crate) fn decode_simple_nix_str(s: &ast::Str) -> Option<String> {
    let mut out = String::new();
    for part in s.normalized_parts() {
        match part {
            ast::InterpolPart::Literal(lit) => out.push_str(&lit),
            ast::InterpolPart::Interpolation(_) => return None,
        }
    }
    Some(out)
}

/// Formats an attribute segment: bare identifier if valid Nix ident, else escaped `"..."`.
fn format_nix_attr_key(seg: &str) -> String {
    let is_bare = !seg.is_empty()
        && seg
            .bytes()
            .enumerate()
            .all(|(i, b)| {
                b.is_ascii_alphabetic()
                    || b == b'_'
                    || (i > 0 && (b.is_ascii_digit() || b == b'-' || b == b'\''))
            })
        && !matches!(
            seg,
            "if" | "then" | "else" | "let" | "in" | "rec" | "inherit" | "or" | "with" | "assert"
        );
    if is_bare {
        seg.to_owned()
    } else {
        format!("\"{}\"", escape_nix_str(seg))
    }
}

fn escape_nix_str(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '$' => out.push_str("\\$"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

enum LookupOutcome {
    /// Exact target expression found at `path`.
    Found(ast::Expr),
    /// Deepest existing `AttrSet` ancestor at `matched_depth`, ready for inserting `path[matched_depth..]`.
    PartialAttrSet {
        set: ast::AttrSet,
        matched_depth: usize,
    },
}

/// Walks `path` through both nested `{ a = { b = ...; }; }` and dotted `a.b = ...;` bindings.
fn locate_path(set: ast::AttrSet, path: &[&str]) -> Result<LookupOutcome, CstEditError> {
    let mut cur_set = set;
    let mut idx = 0usize;

    'outer: while idx < path.len() {
        for entry in cur_set.attrpath_values() {
            let Some(attrpath) = entry.attrpath() else {
                continue;
            };
            let segs: Option<Vec<String>> = attrpath.attrs().map(|a| attr_segment_text(&a)).collect();
            let Some(segs) = segs else {
                continue;
            };
            if segs.is_empty() || segs.len() > path.len() - idx {
                continue;
            }
            if segs.iter().zip(&path[idx..]).all(|(a, b)| a == b) {
                let Some(val) = entry.value() else {
                    break;
                };
                idx += segs.len();
                if idx == path.len() {
                    return Ok(LookupOutcome::Found(val));
                }
                match val {
                    ast::Expr::AttrSet(next_set) => {
                        cur_set = next_set;
                        continue 'outer;
                    }
                    other => {
                        return Err(CstEditError::UnexpectedExprKind {
                            path: path[..idx].join("."),
                            found: format!("{:?}", other.syntax().kind()),
                        });
                    }
                }
            }
        }
        return Ok(LookupOutcome::PartialAttrSet {
            set: cur_set,
            matched_depth: idx,
        });
    }

    Ok(LookupOutcome::Found(ast::Expr::AttrSet(cur_set)))
}

/// Computes the leading spaces on the line where `offset` appears so newly inserted
/// bindings match the operator's exact indentation width.
fn line_indent_at(src: &str, offset: usize) -> String {
    let prefix = &src[..offset.min(src.len())];
    let line_start = prefix.rfind('\n').map(|p| p + 1).unwrap_or(0);
    src[line_start..offset.min(src.len())]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

fn mutate_string_list_at_path(
    src: &str,
    path: &[&str],
    items: &[String],
    op: ListEdit,
) -> Result<String, CstEditError> {
    let root = parse_checked(src)?;
    let top = root_attrset(&root)?;

    match locate_path(top, path)? {
        LookupOutcome::Found(ast::Expr::List(list_node)) => {
            splice_existing_list(src, &list_node, items, op)
        }
        LookupOutcome::Found(other) => Err(CstEditError::UnexpectedExprKind {
            path: path.join("."),
            found: format!("{:?}", other.syntax().kind()),
        }),
        LookupOutcome::PartialAttrSet { set, matched_depth } => {
            if op == ListEdit::Remove || items.is_empty() {
                // Removing from a non-existent list is a clean idempotent no-op.
                return Ok(src.to_owned());
            }
            let mut dedup = Vec::new();
            for it in items {
                if !dedup.contains(it) {
                    dedup.push(it.clone());
                }
            }
            let formatted_items = dedup
                .iter()
                .map(|s| format!("\"{}\"", escape_nix_str(s)))
                .collect::<Vec<_>>()
                .join(" ");
            let list_literal = format!("[ {formatted_items} ]");
            insert_binding_into_attrset(src, &set, &path[matched_depth..], &list_literal)
        }
    }
}

fn mutate_bool_at_path(src: &str, path: &[&str], val: bool) -> Result<String, CstEditError> {
    let root = parse_checked(src)?;
    let top = root_attrset(&root)?;
    let lit = if val { "true" } else { "false" };

    match locate_path(top, path)? {
        LookupOutcome::Found(expr) => {
            let range = expr.syntax().text_range();
            let start: usize = range.start().into();
            let end: usize = range.end().into();
            let mut out = String::with_capacity(src.len() + 8);
            out.push_str(&src[..start]);
            out.push_str(lit);
            out.push_str(&src[end..]);
            Ok(out)
        }
        LookupOutcome::PartialAttrSet { set, matched_depth } => {
            insert_binding_into_attrset(src, &set, &path[matched_depth..], lit)
        }
    }
}

/// Inserts a new binding right before the closing `}` of `set`, building nested blocks
/// cleanly while preserving every existing token and comment inside `set`.
fn insert_binding_into_attrset(
    src: &str,
    set: &ast::AttrSet,
    remaining_path: &[&str],
    rhs_expr: &str,
) -> Result<String, CstEditError> {
    let rbrace_offset: usize = find_closing_token_offset(set.syntax(), SyntaxKind::TOKEN_R_CURLY)
        .unwrap_or_else(|| set.syntax().text_range().end())
        .into();

    let set_indent = line_indent_at(src, set.syntax().text_range().start().into());
    let inner_indent = format!("{set_indent}  ");

    // Render `a = { b = rhs; };` or compact dotted/nested block depending on depth:
    // Use nested `{ ... }` for multi-level additions so future sibling keys attach cleanly.
    let rendered = render_nested_attr_chain(&inner_indent, remaining_path, rhs_expr);

    let needs_leading_newline = !src[..rbrace_offset].ends_with('\n');
    let mut splice = String::new();
    if needs_leading_newline {
        splice.push('\n');
    }
    splice.push_str(&rendered);
    splice.push('\n');
    splice.push_str(&set_indent);

    // Trim trailing horizontal spaces immediately before `}` so indentation stays crisp
    let trim_start = src[..rbrace_offset]
        .rfind(|c: char| c != ' ' && c != '\t')
        .map(|i| i + src[i..].chars().next().map_or(0, char::len_utf8))
        .unwrap_or(0);

    let mut out = String::with_capacity(src.len() + splice.len());
    out.push_str(&src[..trim_start]);
    out.push_str(&splice);
    out.push_str(&src[rbrace_offset..]);
    Ok(out)
}

fn render_nested_attr_chain(indent: &str, path: &[&str], rhs_expr: &str) -> String {
    assert!(!path.is_empty());
    if path.len() == 1 {
        return format!("{indent}{} = {rhs_expr};", format_nix_attr_key(path[0]));
    }
    let head = format_nix_attr_key(path[0]);
    let child_indent = format!("{indent}  ");
    let inner = render_nested_attr_chain(&child_indent, &path[1..], rhs_expr);
    format!("{indent}{head} = {{\n{inner}\n{indent}}};")
}

/// Mutates an existing `[ ... ]` list node by adding unique string elements before `]`
/// or excising matching string element spans (without touching comments inside the list!).
fn splice_existing_list(
    src: &str,
    list: &ast::List,
    targets: &[String],
    op: ListEdit,
) -> Result<String, CstEditError> {
    let mut existing: Vec<(String, usize, usize)> = Vec::new();
    for elem in list.items() {
        if let ast::Expr::Str(s) = &elem {
            if let Some(val) = decode_simple_nix_str(s) {
                let r = elem.syntax().text_range();
                existing.push((val, r.start().into(), r.end().into()));
            }
        }
    }

    match op {
        ListEdit::AddUnique => {
            let mut to_append = Vec::new();
            for t in targets {
                if !existing.iter().any(|(e, _, _)| e == t) && !to_append.contains(t) {
                    to_append.push(t.clone());
                }
            }
            if to_append.is_empty() {
                return Ok(src.to_owned());
            }

            let rbracket: usize =
                find_closing_token_offset(list.syntax(), SyntaxKind::TOKEN_R_BRACK)
                    .unwrap_or_else(|| list.syntax().text_range().end())
                    .into();

            let is_multiline = src[list.syntax().text_range().start().into()..rbracket].contains('\n');
            let formatted = to_append
                .iter()
                .map(|s| format!("\"{}\"", escape_nix_str(s)))
                .collect::<Vec<_>>();

            let mut out = String::with_capacity(src.len() + 64);
            if is_multiline {
                let list_indent = line_indent_at(src, list.syntax().text_range().start().into());
                let elem_indent = format!("{list_indent}  ");
                let trim_before = src[..rbracket]
                    .rfind(|c: char| c != ' ' && c != '\t')
                    .map(|i| i + src[i..].chars().next().map_or(0, char::len_utf8))
                    .unwrap_or(0);
                out.push_str(&src[..trim_before]);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                for item in &formatted {
                    out.push_str(&elem_indent);
                    out.push_str(item);
                    out.push('\n');
                }
                out.push_str(&list_indent);
                out.push_str(&src[rbracket..]);
            } else {
                let prev_char = src[..rbracket].chars().next_back().unwrap_or('[');
                out.push_str(&src[..rbracket]);
                if prev_char != ' ' && prev_char != '[' {
                    out.push(' ');
                } else if prev_char == '[' {
                    out.push(' ');
                }
                out.push_str(&formatted.join(" "));
                if !src[..rbracket].ends_with(' ') {
                    out.push(' ');
                }
                out.push_str(&src[rbracket..]);
            }
            Ok(out)
        }
        ListEdit::Remove => {
            // Collect spans in reverse byte order so earlier offsets never shift
            let mut spans_to_cut: Vec<(usize, usize)> = existing
                .into_iter()
                .filter(|(val, _, _)| targets.iter().any(|t| t == val))
                .map(|(_, s, e)| {
                    // Absorb trailing horizontal spaces (or a single blank newline if sole token on line)
                    let mut end = e;
                    while end < src.len() && matches!(src.as_bytes()[end], b' ' | b'\t') {
                        end += 1;
                    }
                    // Check if the element occupied its own dedicated line (no comment on same line)
                    let line_start = src[..s].rfind('\n').map(|p| p + 1).unwrap_or(0);
                    let only_ws_before = src[line_start..s].bytes().all(|b| b == b' ' || b == b'\t');
                    if only_ws_before && end < src.len() && src.as_bytes()[end] == b'\n' {
                        (line_start, end + 1)
                    } else {
                        (s, end)
                    }
                })
                .collect();

            if spans_to_cut.is_empty() {
                return Ok(src.to_owned());
            }
            spans_to_cut.sort_by(|a, b| b.0.cmp(&a.0));

            let mut out = src.to_owned();
            for (start, end) in spans_to_cut {
                out.replace_range(start..end, "");
            }
            Ok(out)
        }
    }
}

fn find_closing_token_offset(node: &SyntaxNode, kind: SyntaxKind) -> Option<TextSize> {
    node.children_with_tokens()
        .filter_map(|el| el.into_token())
        .filter(|tok| tok.kind() == kind)
        .last()
        .map(|tok| tok.text_range().start())
}
```

---

## 4. Nix Model Extractor, Kahn DAG Compiler & Scope Epoch Differ (`src/rbac_compile.rs`)

`rbac_compile.rs` extracts the structured RBAC configuration from the validated `rnix::Root`, assigns deterministic dense `u16` IDs for `RoleId` and `ScopeId` (sorted lexicographically so identical `.nix` sources compile to bit-for-bit identical `R9RBAC01` payloads across `x86_64` and `aarch64`), folds stacked inheritance via Kahn's topological sort, and preserves/increments per-scope `stateless_epoch` counters against the previous active `rbac.policy`.

```rust
// sys/src/libstd_r9/examples/domctl/src/rbac_compile.rs
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crypto::cert::hash_auth_domain;
use crypto::lane::AeadPrimitives;
use r9_rbac::{PermMask, ScopeMode, ANON_UID, FEDERATED_UID_HIGH_BIT};
use rnix::ast::{self, HasEntry};

use crate::rbac_cst::{attr_segment_text, decode_simple_nix_str, parse_checked, root_attrset};
use crate::rbac_wire::DecodedPolicySnapshot;

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum CompileError {
    Cst(String),
    UnknownGroup64(String),
    Group64BitOutOfRange { name: String, bit: u64 },
    UnknownPermFlag(String),
    UnknownRoleReference { context: String, role: String },
    UnknownProviderReference(String),
    InvalidPrincipalSpec(String),
    InvalidHexValue { field: String, value: String },
    ProviderSlotZeroReserved(String),
    DuplicateProviderSlot(u16),
    CyclicRoleHierarchy(Vec<String>),
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cst(e) => write!(f, "{e}"),
            Self::UnknownGroup64(g) => write!(f, "unknown groups64 identifier `{g}`"),
            Self::Group64BitOutOfRange { name, bit } => {
                write!(f, "groups64 `{name}` bit index {bit} exceeds 0..=63")
            }
            Self::UnknownPermFlag(p) => write!(f, "unknown 16-bit permission flag `{p}`"),
            Self::UnknownRoleReference { context, role } => {
                write!(f, "unknown role `{role}` referenced in `{context}`")
            }
            Self::UnknownProviderReference(p) => write!(f, "unknown roads provider `{p}`"),
            Self::InvalidPrincipalSpec(s) => {
                write!(f, "invalid principal `{s}` (expected `local:<uid>` or `<roads_dom>:<uid>`)")
            }
            Self::InvalidHexValue { field, value } => {
                write!(f, "invalid hex/integer in `{field}`: `{value}`")
            }
            Self::ProviderSlotZeroReserved(p) => {
                write!(f, "roads provider `{p}` cannot use slot 0 (reserved for native domain)")
            }
            Self::DuplicateProviderSlot(slot) => {
                write!(f, "duplicate roads provider slot {slot}")
            }
            Self::CyclicRoleHierarchy(cycle_candidates) => {
                write!(f, "cyclic role inheritance detected among: {}", cycle_candidates.join(", "))
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScopeDeltaSpec {
    pub mode: Option<ScopeMode>,
    pub replace_parent_scope: bool,
    pub grant: PermMask,
    pub narrow: PermMask,
    pub guard_deny: PermMask,
}

#[derive(Clone, Debug, Default)]
pub struct RoleSpec {
    pub includes: Vec<String>,
    pub groups64: Vec<String>,
    pub acls: BTreeMap<String, ScopeDeltaSpec>,
}

#[derive(Clone, Debug)]
pub struct RoadsProviderSpec {
    pub domain: String,
    pub slot: u16,
    pub enabled: bool,
    pub crl_fail_closed: bool,
    pub max_crl_staleness_sec: u32,
    pub allowed_groups64_ceiling: Vec<String>,
    pub allowed_perm_ceiling: PermMask,
    pub default_roles: Vec<String>,
    pub claim_role_map: BTreeMap<u64, Vec<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct UserAclOverrideSpec {
    pub allow: PermMask,
    pub deny: PermMask,
}

#[derive(Clone, Debug, Default)]
pub struct PrincipalOverrideSpec {
    pub add_roles: Vec<String>,
    pub drop_roles: Vec<String>,
    pub acls: BTreeMap<String, UserAclOverrideSpec>,
}

#[derive(Clone, Debug)]
pub struct ParsedRbacConfig {
    pub groups64: BTreeMap<String, u8>,
    pub anon_perm_ceiling: PermMask,
    pub anon_acls: BTreeMap<String, ScopeDeltaSpec>,
    pub roles: BTreeMap<String, RoleSpec>,
    pub providers: BTreeMap<String, RoadsProviderSpec>,
    pub memberships: BTreeMap<String, Vec<String>>,
    pub principal_overrides: BTreeMap<String, PrincipalOverrideSpec>,
}

/// Canonical intermediate representation ready for `rbac_wire::encode_signed_rbac_policy`.
#[derive(Clone, Debug)]
pub struct CompiledPolicyIr {
    pub domain_name: String,
    pub domain_hash: [u8; 16],
    pub anon_perm_ceiling: PermMask,
    pub role_names: Vec<String>, // Indexed by RoleId (0..N)
    pub providers: Vec<CompiledProviderIr>,
    pub claim_maps: Vec<CompiledClaimMapIr>,
    pub scopes: Vec<CompiledScopeIr>,
    pub scope_role_rules: Vec<CompiledScopeRoleRuleIr>,
    pub principals: Vec<CompiledPrincipalIr>,
}

#[derive(Clone, Debug)]
pub struct CompiledProviderIr {
    pub provider_slot: u16,
    pub enabled: bool,
    pub crl_fail_closed: bool,
    pub provider_domain_hash: [u8; 16],
    pub allowed_groups64_ceiling: u64,
    pub allowed_perm_ceiling: PermMask,
    pub default_roles: Vec<u16>, // Transitively closed & sorted RoleIds
    pub max_crl_staleness_sec: u32,
}

#[derive(Copy, Clone, Debug)]
pub struct CompiledClaimMapIr {
    pub provider_slot: u16,
    pub claim_bit_index: u8,
    pub required_mask: u64,
    pub role_id: u16,
}

#[derive(Clone, Debug)]
pub struct CompiledScopeIr {
    pub scope_id: u16,
    pub parent_scope_id: u16,
    pub canon_path: String,
    pub path_hash64: u64,
    pub scope_mode: ScopeMode,
    pub stateless_epoch: u16,
    pub flags: u8,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CompiledScopeRoleRuleIr {
    pub scope_id: u16,
    pub role_id: u16,
    pub allow_mask: PermMask,
    pub guard_deny_mask: PermMask,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CompiledUserScopeOverrideIr {
    pub scope_id: u16,
    pub allow_mask: PermMask,
    pub deny_mask: PermMask,
}

#[derive(Clone, Debug)]
pub struct CompiledPrincipalIr {
    pub provider_slot: u16,
    pub flags: u16,
    pub principal_uid: u32,
    pub mapped_local_uid: u32,
    pub projected_groups64: u64,
    pub active_roles: Vec<u16>, // Transitively closed & sorted
    pub overrides: Vec<CompiledUserScopeOverrideIr>,
}

pub const PRIN_FLAG_HAS_EXPLICIT_ROLES: u16 = 0x0001;
pub const PRIN_FLAG_HAS_DROP_ROLES: u16 = 0x0002;

pub fn parse_perm_name(s: &str) -> Result<PermMask, CompileError> {
    match s {
        "walk" => Ok(PermMask::WALK),
        "read" => Ok(PermMask::READ),
        "write" => Ok(PermMask::WRITE),
        "append" => Ok(PermMask::APPEND),
        "create" => Ok(PermMask::CREATE),
        "remove" => Ok(PermMask::REMOVE),
        "stat" => Ok(PermMask::STAT),
        "wstat" => Ok(PermMask::WSTAT),
        "exec" => Ok(PermMask::EXEC),
        "lease_read" => Ok(PermMask::LEASE_READ),
        "lease_write" => Ok(PermMask::LEASE_WRITE),
        "stream" => Ok(PermMask::STREAM),
        "delegate" => Ok(PermMask::DELEGATE),
        other => Err(CompileError::UnknownPermFlag(other.to_owned())),
    }
}

pub fn normalize_scope_path(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return "/".to_owned();
    }
    if trimmed.starts_with("svc://") {
        return trimmed.trim_end_matches('/').to_owned();
    }
    let clean = trimmed.trim_end_matches('/');
    if clean.starts_with('/') {
        clean.to_owned()
    } else {
        format!("/{clean}")
    }
}

/// Computes the deterministic 64-bit domain-salted path digest for `ScopeRecord.path_hash64`.
pub fn compute_scope_path_hash64<C: AeadPrimitives>(
    crypto: &C,
    domain_hash: &[u8; 16],
    canon_path: &str,
) -> u64 {
    let mut key = [0u8; 32];
    key[0..16].copy_from_slice(domain_hash);
    key[16..32].copy_from_slice(b"r9 rbac scope v1");
    let digest = crypto.keyed_blake3(&key, b"r9 scope tpht", canon_path.as_bytes());
    u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}

/// Deterministically derives a federated `roads` user's upper-partition local UID (`0x8000_0000 | slot`),
/// guaranteeing zero collision with native domain users (`< 0x8000_0000`) and `ANON_UID` (`0xFFFF_FFFF`).
pub fn derive_federated_local_uid<C: AeadPrimitives>(
    crypto: &C,
    domain_hash: &[u8; 16],
    provider_slot: u16,
    roads_uid: u32,
) -> u32 {
    if provider_slot == 0 {
        return roads_uid & 0x7FFF_FFFE;
    }
    let mut key = [0u8; 32];
    key[0..16].copy_from_slice(domain_hash);
    key[16..32].copy_from_slice(b"r9 fed uid map01");
    let mut msg = [0u8; 6];
    msg[0..2].copy_from_slice(&provider_slot.to_le_bytes());
    msg[2..6].copy_from_slice(&roads_uid.to_le_bytes());
    let d = crypto.keyed_blake3(&key, b"r9 roads uid", &msg);
    let raw31 = u32::from_le_bytes([d[0], d[1], d[2], d[3]]) & 0x7FFF_FFFF;
    let candidate = FEDERATED_UID_HIGH_BIT | raw31;
    if candidate == ANON_UID {
        FEDERATED_UID_HIGH_BIT | 0x7FFF_FFFE
    } else {
        candidate
    }
}

/// Parses `/cfg/r9/rbac.nix` via `rnix` and compiles it into `CompiledPolicyIr`.
/// If `prev_snapshot` is provided, preserves `ScopeRecord.stateless_epoch` and increments it
/// by 1 for any scope (and its descendants) whose effective `READ` authorization narrowed.
pub fn compile_nix_to_ir<C: AeadPrimitives>(
    crypto: &C,
    domain_name: &str,
    nix_src: &str,
    prev_snapshot: Option<&DecodedPolicySnapshot>,
) -> Result<CompiledPolicyIr, CompileError> {
    let parsed = extract_rbac_config_from_nix(nix_src)?;
    compile_parsed_config(crypto, domain_name, &parsed, prev_snapshot)
}

pub fn compile_parsed_config<C: AeadPrimitives>(
    crypto: &C,
    domain_name: &str,
    cfg: &ParsedRbacConfig,
    prev_snapshot: Option<&DecodedPolicySnapshot>,
) -> Result<CompiledPolicyIr, CompileError> {
    let domain_hash = hash_auth_domain(crypto, domain_name);

    let resolve_groups64 = |names: &[String]| -> Result<u64, CompileError> {
        let mut mask = 0u64;
        for g in names {
            let &bit = cfg
                .groups64
                .get(g)
                .ok_or_else(|| CompileError::UnknownGroup64(g.clone()))?;
            if bit >= 64 {
                return Err(CompileError::Group64BitOutOfRange {
                    name: g.clone(),
                    bit: bit as u64,
                });
            }
            mask |= 1u64 << bit;
        }
        Ok(mask)
    };

    // 1. Assign dense RoleIds (sorted lexicographically; reserve implicit `__anon_tier0` if needed)
    let role_names: Vec<String> = cfg.roles.keys().cloned().collect();
    let role_id_by_name: BTreeMap<&str, u16> = role_names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), i as u16))
        .collect();

    // 2. Collect every canonical path scope across roles, anonymous rules, and user overrides
    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    all_paths.insert("/".to_owned());
    for p in cfg.anon_acls.keys() {
        all_paths.insert(normalize_scope_path(p));
    }
    for r in cfg.roles.values() {
        for p in r.acls.keys() {
            all_paths.insert(normalize_scope_path(p));
        }
    }
    for ov in cfg.principal_overrides.values() {
        for p in ov.acls.keys() {
            all_paths.insert(normalize_scope_path(p));
        }
    }

    // Order scopes short-to-long (topological root -> child prefix order; `"/"` is ScopeId 0)
    let mut ordered_paths: Vec<String> = all_paths.into_iter().collect();
    ordered_paths.sort_by(|a, b| {
        let a_root = a == "/";
        let b_root = b == "/";
        b_root
            .cmp(&a_root)
            .then_with(|| a.len().cmp(&b.len()))
            .then_with(|| a.cmp(b))
    });

    let scope_id_by_path: BTreeMap<&str, u16> = ordered_paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i as u16))
        .collect();

    let find_parent_scope = |path: &str| -> Option<u16> {
        if path == "/" {
            return None;
        }
        if path.starts_with("svc://") {
            return Some(0);
        }
        let mut cursor = path;
        while let Some(slash) = cursor.rfind('/') {
            let candidate = if slash == 0 { "/" } else { &cursor[..slash] };
            if let Some(&pid) = scope_id_by_path.get(candidate) {
                return Some(pid);
            }
            if slash == 0 {
                break;
            }
            cursor = &cursor[..slash];
        }
        Some(0)
    };

    let scope_topo: Vec<(u16, Option<u16>)> = ordered_paths
        .iter()
        .enumerate()
        .map(|(i, p)| (i as u16, find_parent_scope(p)))
        .collect();

    // 3. Kahn topological sort over role `includes` edges
    let num_roles = role_names.len();
    let mut in_degree = vec![0usize; num_roles];
    let mut children: Vec<Vec<u16>> = vec![Vec::new(); num_roles];
    let mut parents_of: Vec<Vec<u16>> = vec![Vec::new(); num_roles];

    for (rid_usize, rname) in role_names.iter().enumerate() {
        let rspec = &cfg.roles[rname];
        for pname in &rspec.includes {
            let &pid = role_id_by_name.get(pname.as_str()).ok_or_else(|| {
                CompileError::UnknownRoleReference {
                    context: format!("roles.{rname}.includes"),
                    role: pname.clone(),
                }
            })?;
            parents_of[rid_usize].push(pid);
            children[pid as usize].push(rid_usize as u16);
            in_degree[rid_usize] += 1;
        }
    }

    let mut queue: VecDeque<u16> = in_degree
        .iter()
        .enumerate()
        .filter_map(|(i, &d)| if d == 0 { Some(i as u16) } else { None })
        .collect();

    let mut topo_roles = Vec::with_capacity(num_roles);
    while let Some(rid) = queue.pop_front() {
        topo_roles.push(rid);
        for &kid in &children[rid as usize] {
            in_degree[kid as usize] -= 1;
            if in_degree[kid as usize] == 0 {
                queue.push_back(kid);
            }
        }
    }

    if topo_roles.len() != num_roles {
        let stuck: Vec<String> = in_degree
            .iter()
            .enumerate()
            .filter_map(|(i, &d)| if d > 0 { Some(role_names[i].clone()) } else { None })
            .collect();
        return Err(CompileError::CyclicRoleHierarchy(stuck));
    }

    // 4. Fold transitive role ancestors, 64-bit group projections, and `(ScopeId, RoleId)` matrix
    let mut ancestor_closure: Vec<BTreeSet<u16>> = vec![BTreeSet::new(); num_roles];
    let mut role_groups64 = vec![0u64; num_roles];
    let mut matrix: BTreeMap<(u16, u16), (PermMask, PermMask)> = BTreeMap::new();
    let mut scope_modes = vec![ScopeMode::LegacyGroups64; ordered_paths.len()];

    for (_, d) in &cfg.anon_acls {
        if let Some(m) = d.mode {
            let _ = m;
        }
    }
    for (p, d) in &cfg.anon_acls {
        let sid = scope_id_by_path[normalize_scope_path(p).as_str()];
        if let Some(m) = d.mode {
            scope_modes[sid as usize] = m;
        } else if d.grant.0 != 0 || d.guard_deny.0 != 0 {
            scope_modes[sid as usize] = ScopeMode::ExplicitAcl;
        }
    }

    for &rid in &topo_roles {
        let rname = &role_names[rid as usize];
        let rspec = &cfg.roles[rname];

        let mut anc = BTreeSet::new();
        anc.insert(rid);
        let mut g64 = resolve_groups64(&rspec.groups64)?;

        for &p in &parents_of[rid as usize] {
            anc.extend(ancestor_closure[p as usize].iter().copied());
            g64 |= role_groups64[p as usize];
        }
        ancestor_closure[rid as usize] = anc;
        role_groups64[rid as usize] = g64;

        // Index normalized deltas for this role
        let mut role_deltas: BTreeMap<u16, &ScopeDeltaSpec> = BTreeMap::new();
        for (raw_path, delta) in &rspec.acls {
            let norm = normalize_scope_path(raw_path);
            let sid = scope_id_by_path[norm.as_str()];
            if let Some(m) = delta.mode {
                scope_modes[sid as usize] = m;
            } else if delta.grant.0 != 0 || delta.narrow.0 != 0 || delta.guard_deny.0 != 0 {
                scope_modes[sid as usize] = ScopeMode::ExplicitAcl;
            }
            role_deltas.insert(sid, delta);
        }

        for &(sid, parent_sid) in &scope_topo {
            let mut parent_role_allow = PermMask::EMPTY;
            let mut parent_role_guard = PermMask::EMPTY;
            for &p in &parents_of[rid as usize] {
                if let Some(&(pa, pg)) = matrix.get(&(sid, p)) {
                    parent_role_allow = parent_role_allow.union(pa);
                    parent_role_guard = parent_role_guard.union(pg);
                }
            }

            let delta = role_deltas.get(&sid).copied();
            let replace_parent = delta.map_or(false, |d| d.replace_parent_scope);

            let (anc_scope_allow, anc_scope_guard) = match parent_sid {
                Some(ps) if !replace_parent => {
                    matrix.get(&(ps, rid)).copied().unwrap_or((PermMask::EMPTY, PermMask::EMPTY))
                }
                Some(ps) => {
                    let (_, pg) =
                        matrix.get(&(ps, rid)).copied().unwrap_or((PermMask::EMPTY, PermMask::EMPTY));
                    (PermMask::EMPTY, pg)
                }
                None => (PermMask::EMPTY, PermMask::EMPTY),
            };

            let grant = delta.map_or(PermMask::EMPTY, |d| d.grant);
            let narrow = delta.map_or(PermMask::EMPTY, |d| d.narrow);
            let guard = delta.map_or(PermMask::EMPTY, |d| d.guard_deny);

            let effective_allow = parent_role_allow
                .union(anc_scope_allow)
                .difference(narrow)
                .union(grant);
            let effective_guard = parent_role_guard.union(anc_scope_guard).union(guard);

            if effective_allow.0 != 0 || effective_guard.0 != 0 {
                matrix.insert((sid, rid), (effective_allow, effective_guard));
            }
        }
    }

    // Mark scopes referenced exclusively by principalOverrides as ExplicitAcl if still Legacy
    for ov in cfg.principal_overrides.values() {
        for raw_p in ov.acls.keys() {
            let sid = scope_id_by_path[normalize_scope_path(raw_p).as_str()];
            if scope_modes[sid as usize] == ScopeMode::LegacyGroups64 {
                scope_modes[sid as usize] = ScopeMode::ExplicitAcl;
            }
        }
    }

    // 5. Compile ProviderTable (slot 0 = native domain + sorted federated `roads` providers)
    let mut seen_slots = BTreeSet::new();
    let mut provider_slot_by_name: BTreeMap<String, u16> = BTreeMap::new();
    provider_slot_by_name.insert("local".to_owned(), 0);
    provider_slot_by_name.insert(domain_name.to_owned(), 0);

    let mut providers = Vec::with_capacity(1 + cfg.providers.len());
    providers.push(CompiledProviderIr {
        provider_slot: 0,
        enabled: true,
        crl_fail_closed: true,
        provider_domain_hash: domain_hash,
        allowed_groups64_ceiling: u64::MAX,
        allowed_perm_ceiling: PermMask::ALL_V1,
        default_roles: Vec::new(),
        max_crl_staleness_sec: 0,
    });

    let mut claim_maps = Vec::new();
    for pspec in cfg.providers.values() {
        if pspec.slot == 0 {
            return Err(CompileError::ProviderSlotZeroReserved(pspec.domain.clone()));
        }
        if !seen_slots.insert(pspec.slot) {
            return Err(CompileError::DuplicateProviderSlot(pspec.slot));
        }
        provider_slot_by_name.insert(pspec.domain.clone(), pspec.slot);

        let mut def_closed = BTreeSet::new();
        for rn in &pspec.default_roles {
            let &rid = role_id_by_name.get(rn.as_str()).ok_or_else(|| {
                CompileError::UnknownRoleReference {
                    context: format!("roadsProviders.{}.defaultRoles", pspec.domain),
                    role: rn.clone(),
                }
            })?;
            def_closed.extend(ancestor_closure[rid as usize].iter().copied());
        }

        for (&req_mask, mapped_roles) in &pspec.claim_role_map {
            let bit_idx = req_mask.trailing_zeros().min(63) as u8;
            for rn in mapped_roles {
                let &rid = role_id_by_name.get(rn.as_str()).ok_or_else(|| {
                    CompileError::UnknownRoleReference {
                        context: format!("roadsProviders.{}.claimRoleMap", pspec.domain),
                        role: rn.clone(),
                    }
                })?;
                claim_maps.push(CompiledClaimMapIr {
                    provider_slot: pspec.slot,
                    claim_bit_index: bit_idx,
                    required_mask: req_mask,
                    role_id: rid,
                });
            }
        }

        providers.push(CompiledProviderIr {
            provider_slot: pspec.slot,
            enabled: pspec.enabled,
            crl_fail_closed: pspec.crl_fail_closed,
            provider_domain_hash: hash_auth_domain(crypto, &pspec.domain),
            allowed_groups64_ceiling: resolve_groups64(&pspec.allowed_groups64_ceiling)?,
            allowed_perm_ceiling: pspec.allowed_perm_ceiling,
            default_roles: def_closed.into_iter().collect(),
            max_crl_staleness_sec: pspec.max_crl_staleness_sec,
        });
    }
    providers.sort_by_key(|p| p.provider_slot);
    claim_maps.sort_by_key(|c| (c.provider_slot, c.claim_bit_index, c.role_id));

    // 6. Resolve Principals from `memberships` and `principalOverrides`
    let parse_principal_key = |spec: &str| -> Result<(u16, u32), CompileError> {
        let (dom_part, uid_part) = spec
            .split_once(':')
            .ok_or_else(|| CompileError::InvalidPrincipalSpec(spec.to_owned()))?;
        let &slot = provider_slot_by_name
            .get(dom_part)
            .ok_or_else(|| CompileError::UnknownProviderReference(dom_part.to_owned()))?;
        let uid = uid_part
            .parse::<u32>()
            .map_err(|_| CompileError::InvalidPrincipalSpec(spec.to_owned()))?;
        if uid == 0 || uid == ANON_UID {
            return Err(CompileError::InvalidPrincipalSpec(spec.to_owned()));
        }
        Ok((slot, uid))
    };

    let mut raw_prin_roles: BTreeMap<(u16, u32), BTreeSet<u16>> = BTreeMap::new();
    for (rname, members) in &cfg.memberships {
        let &rid = role_id_by_name.get(rname.as_str()).ok_or_else(|| {
            CompileError::UnknownRoleReference {
                context: format!("memberships.{rname}"),
                role: rname.clone(),
            }
        })?;
        for m in members {
            let key = parse_principal_key(m)?;
            raw_prin_roles.entry(key).or_default().insert(rid);
        }
    }

    let mut all_principals: BTreeSet<(u16, u32)> = raw_prin_roles.keys().copied().collect();
    let mut parsed_overrides: BTreeMap<(u16, u32), &PrincipalOverrideSpec> = BTreeMap::new();
    for (pspec, ov) in &cfg.principal_overrides {
        let key = parse_principal_key(pspec)?;
        all_principals.insert(key);
        parsed_overrides.insert(key, ov);
    }

    let provider_by_slot: BTreeMap<u16, &CompiledProviderIr> =
        providers.iter().map(|p| (p.provider_slot, p)).collect();

    let mut principals = Vec::with_capacity(all_principals.len());
    for (slot, uid) in all_principals {
        let prov = provider_by_slot[&slot];
        let mut seed_roles: BTreeSet<u16> = prov.default_roles.iter().copied().collect();
        if let Some(explicit) = raw_prin_roles.get(&(slot, uid)) {
            seed_roles.extend(explicit.iter().copied());
        }

        let mut flags = 0u16;
        let mut overrides_ir = Vec::new();

        if let Some(ov) = parsed_overrides.get(&(slot, uid)) {
            for rn in &ov.add_roles {
                let &rid = role_id_by_name.get(rn.as_str()).ok_or_else(|| {
                    CompileError::UnknownRoleReference {
                        context: format!("principalOverrides.{slot}:{uid}.addRoles"),
                        role: rn.clone(),
                    }
                })?;
                seed_roles.insert(rid);
            }
            if !ov.drop_roles.is_empty() {
                flags |= PRIN_FLAG_HAS_DROP_ROLES;
                for rn in &ov.drop_roles {
                    let &rid = role_id_by_name.get(rn.as_str()).ok_or_else(|| {
                        CompileError::UnknownRoleReference {
                            context: format!("principalOverrides.{slot}:{uid}.dropRoles"),
                            role: rn.clone(),
                        }
                    })?;
                    seed_roles.remove(&rid);
                }
            }
            for (raw_p, aov) in &ov.acls {
                let sid = scope_id_by_path[normalize_scope_path(raw_p).as_str()];
                if aov.allow.0 != 0 || aov.deny.0 != 0 {
                    overrides_ir.push(CompiledUserScopeOverrideIr {
                        scope_id: sid,
                        allow_mask: aov.allow,
                        deny_mask: aov.deny,
                    });
                }
            }
        }
        overrides_ir.sort_by_key(|o| o.scope_id);

        let mut closed_roles = BTreeSet::new();
        for &r in &seed_roles {
            closed_roles.extend(ancestor_closure[r as usize].iter().copied());
        }
        // Re-apply dropRoles after ancestor expansion so dropping a base role strips it cleanly
        if let Some(ov) = parsed_overrides.get(&(slot, uid)) {
            for rn in &ov.drop_roles {
                if let Some(&rid) = role_id_by_name.get(rn.as_str()) {
                    closed_roles.remove(&rid);
                }
            }
        }

        if !closed_roles.is_empty() {
            flags |= PRIN_FLAG_HAS_EXPLICIT_ROLES;
        }

        let mut projected_g64 = 0u64;
        for &r in &closed_roles {
            projected_g64 |= role_groups64[r as usize];
        }
        projected_g64 &= prov.allowed_groups64_ceiling;

        let mapped_local_uid = derive_federated_local_uid(crypto, &domain_hash, slot, uid);

        principals.push(CompiledPrincipalIr {
            provider_slot: slot,
            flags,
            principal_uid: uid,
            mapped_local_uid,
            projected_groups64: projected_g64,
            active_roles: closed_roles.into_iter().collect(),
            overrides: overrides_ir,
        });
    }
    // Strict ascending key order `((slot as u64) << 32) | (uid as u64)`
    principals.sort_by_key(|p| ((p.provider_slot as u64) << 32) | (p.principal_uid as u64));

    let scope_role_rules: Vec<CompiledScopeRoleRuleIr> = matrix
        .into_iter()
        .map(|((scope_id, role_id), (allow_mask, guard_deny_mask))| CompiledScopeRoleRuleIr {
            scope_id,
            role_id,
            allow_mask,
            guard_deny_mask,
        })
        .collect();

    // 7. Compute `stateless_epoch` per ScopeId (bumping by +1 whenever READ access narrowed)
    let stateless_epochs = compute_next_stateless_epochs(
        &ordered_paths,
        &scope_topo,
        &scope_role_rules,
        &principals,
        prev_snapshot,
    );

    let scopes: Vec<CompiledScopeIr> = ordered_paths
        .iter()
        .enumerate()
        .map(|(i, canon_path)| {
            let sid = i as u16;
            let parent_scope_id = scope_topo[i].1.unwrap_or(0);
            CompiledScopeIr {
                scope_id: sid,
                parent_scope_id,
                path_hash64: compute_scope_path_hash64(crypto, &domain_hash, canon_path),
                canon_path: canon_path.clone(),
                scope_mode: scope_modes[i],
                stateless_epoch: stateless_epochs[i],
                flags: 0,
            }
        })
        .collect();

    Ok(CompiledPolicyIr {
        domain_name: domain_name.to_owned(),
        domain_hash,
        anon_perm_ceiling: cfg.anon_perm_ceiling,
        role_names,
        providers,
        claim_maps,
        scopes,
        scope_role_rules,
        principals,
    })
}

/// Compares previous active `DecodedPolicySnapshot` against newly compiled rules:
/// Any path whose READ authorization shrank for any principal or role bumps its
/// `stateless_epoch` (and propagates the bump to descendant child scopes).
fn compute_next_stateless_epochs(
    ordered_paths: &[String],
    scope_topo: &[(u16, Option<u16>)],
    new_rules: &[CompiledScopeRoleRuleIr],
    new_principals: &[CompiledPrincipalIr],
    prev_opt: Option<&DecodedPolicySnapshot>,
) -> Vec<u16> {
    let n = ordered_paths.len();
    let Some(prev) = prev_opt else {
        return vec![1u16; n];
    };

    let prev_scope_by_path: BTreeMap<&str, (u16, u16)> = prev
        .scopes
        .iter()
        .map(|s| (s.canon_path.as_str(), (s.scope_id, s.stateless_epoch)))
        .collect();

    let mut epochs = vec![1u16; n];
    let mut read_narrowed = vec![false; n];

    let new_rule_map: BTreeMap<(u16, u16), PermMask> = new_rules
        .iter()
        .map(|r| ((r.scope_id, r.role_id), r.allow_mask.difference(r.guard_deny_mask)))
        .collect();
    let prev_rule_map: BTreeMap<(u16, u16), PermMask> = prev
        .scope_role_rules
        .iter()
        .map(|r| ((r.scope_id, r.role_id), r.allow_mask.difference(r.guard_deny_mask)))
        .collect();

    let new_prin_map: BTreeMap<(u16, u32), &CompiledPrincipalIr> = new_principals
        .iter()
        .map(|p| ((p.provider_slot, p.principal_uid), p))
        .collect();

    for (i, path) in ordered_paths.iter().enumerate() {
        let new_sid = i as u16;
        let Some(&(old_sid, old_epoch)) = prev_scope_by_path.get(path.as_str()) else {
            epochs[i] = 1;
            continue;
        };
        epochs[i] = old_epoch.max(1);

        // Check if any previously existing principal lost READ on this path
        for old_p in &prev.principals {
            let old_had_read = prev.eval_principal_perm(old_p, old_sid).contains(PermMask::READ);
            if !old_had_read {
                continue;
            }
            let still_has_read = match new_prin_map.get(&(old_p.provider_slot, old_p.principal_uid))
            {
                Some(np) => eval_ir_principal_read(np, new_sid, &new_rule_map),
                None => false,
            };
            if !still_has_read {
                read_narrowed[i] = true;
                break;
            }
        }

        // Also check raw `(old_sid, role_id)` READ bit shrinkage for claim-mapped transient sessions
        if !read_narrowed[i] {
            for (&(osid, rid), &old_net) in &prev_rule_map {
                if osid == old_sid && old_net.contains(PermMask::READ) {
                    let new_net = new_rule_map
                        .get(&(new_sid, rid))
                        .copied()
                        .unwrap_or(PermMask::EMPTY);
                    if !new_net.contains(PermMask::READ) {
                        read_narrowed[i] = true;
                        break;
                    }
                }
            }
        }
    }

    // Propagate `read_narrowed` down the topological scope prefix tree and bump epoch once
    for i in 0..n {
        if let Some(ps) = scope_topo[i].1 {
            if read_narrowed[ps as usize] {
                read_narrowed[i] = true;
            }
        }
        if read_narrowed[i] {
            epochs[i] = epochs[i].wrapping_add(1).max(1);
        }
    }

    epochs
}

fn eval_ir_principal_read(
    p: &CompiledPrincipalIr,
    scope_id: u16,
    rule_map: &BTreeMap<(u16, u16), PermMask>,
) -> bool {
    let mut net = PermMask::EMPTY;
    for &rid in &p.active_roles {
        if let Some(&m) = rule_map.get(&(scope_id, rid)) {
            net = net.union(m);
        }
    }
    for ov in &p.overrides {
        if ov.scope_id == scope_id {
            net = net.union(ov.allow_mask).difference(ov.deny_mask);
            break;
        }
    }
    net.contains(PermMask::READ)
}

// --- Nix AST Extraction Helpers (`mesh.rbac.*`) ---

pub fn extract_rbac_config_from_nix(nix_src: &str) -> Result<ParsedRbacConfig, CompileError> {
    let root = parse_checked(nix_src).map_err(|e| CompileError::Cst(e.to_string()))?;
    let top = root_attrset(&root).map_err(|e| CompileError::Cst(e.to_string()))?;

    let mut cfg = ParsedRbacConfig {
        groups64: BTreeMap::new(),
        anon_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::STAT),
        anon_acls: BTreeMap::new(),
        roles: BTreeMap::new(),
        providers: BTreeMap::new(),
        memberships: BTreeMap::new(),
        principal_overrides: BTreeMap::new(),
    };

    visit_attrset_prefix(&top, &[], &mut cfg)?;
    Ok(cfg)
}

fn visit_attrset_prefix(
    set: &ast::AttrSet,
    prefix: &[String],
    cfg: &mut ParsedRbacConfig,
) -> Result<(), CompileError> {
    for entry in set.attrpath_values() {
        let Some(ap) = entry.attrpath() else {
            continue;
        };
        let Some(val) = entry.value() else {
            continue;
        };
        let segs: Option<Vec<String>> = ap.attrs().map(|a| attr_segment_text(&a)).collect();
        let Some(segs) = segs else {
            continue;
        };

        let mut full = Vec::with_capacity(prefix.len() + segs.len());
        full.extend_from_slice(prefix);
        full.extend(segs);

        let refs: Vec<&str> = full.iter().map(String::as_str).collect();
        match refs.as_slice() {
            ["mesh"] | ["mesh", "rbac"] => {
                if let ast::Expr::AttrSet(sub) = val {
                    visit_attrset_prefix(&sub, &full, cfg)?;
                }
            }
            ["mesh", "rbac", "groups64"] => {
                if let ast::Expr::AttrSet(sub) = val {
                    for e in sub.attrpath_values() {
                        if let (Some(k), Some(v)) = (single_key(&e), e.value()) {
                            let bit = extract_u64(&v, &format!("groups64.{k}"))?;
                            if bit >= 64 {
                                return Err(CompileError::Group64BitOutOfRange { name: k, bit });
                            }
                            cfg.groups64.insert(k, bit as u8);
                        }
                    }
                }
            }
            ["mesh", "rbac", "groups64", name] => {
                let bit = extract_u64(&val, &format!("groups64.{name}"))?;
                if bit >= 64 {
                    return Err(CompileError::Group64BitOutOfRange {
                        name: (*name).to_owned(),
                        bit,
                    });
                }
                cfg.groups64.insert((*name).to_owned(), bit as u8);
            }
            ["mesh", "rbac", "anonymous"] => {
                if let ast::Expr::AttrSet(sub) = val {
                    visit_attrset_prefix(&sub, &full, cfg)?;
                }
            }
            ["mesh", "rbac", "anonymous", "permCeiling"] => {
                cfg.anon_perm_ceiling = extract_perm_list(&val)?;
            }
            ["mesh", "rbac", "anonymous", "acls"] => {
                if let ast::Expr::AttrSet(sub) = val {
                    for e in sub.attrpath_values() {
                        if let (Some(scope), Some(ast::Expr::AttrSet(aset))) =
                            (single_key(&e), e.value())
                        {
                            cfg.anon_acls.insert(scope, extract_scope_delta(&aset)?);
                        }
                    }
                }
            }
            ["mesh", "rbac", "anonymous", "acls", scope] => {
                if let ast::Expr::AttrSet(aset) = val {
                    cfg.anon_acls
                        .insert((*scope).to_owned(), extract_scope_delta(&aset)?);
                }
            }
            ["mesh", "rbac", "roles"]
            | ["mesh", "rbac", "roadsProviders"]
            | ["mesh", "rbac", "memberships"]
            | ["mesh", "rbac", "principalOverrides"] => {
                if let ast::Expr::AttrSet(sub) = val {
                    visit_attrset_prefix(&sub, &full, cfg)?;
                }
            }
            ["mesh", "rbac", "roles", role_name] => {
                if let ast::Expr::AttrSet(rset) = val {
                    let r = cfg.roles.entry((*role_name).to_owned()).or_default();
                    populate_role_spec(&rset, r)?;
                }
            }
            ["mesh", "rbac", "roles", role_name, "acls", scope] => {
                if let ast::Expr::AttrSet(aset) = val {
                    let r = cfg.roles.entry((*role_name).to_owned()).or_default();
                    r.acls
                        .insert((*scope).to_owned(), extract_scope_delta(&aset)?);
                }
            }
            ["mesh", "rbac", "roadsProviders", pdom] => {
                if let ast::Expr::AttrSet(pset) = val {
                    let pspec = extract_provider_spec(pdom, &pset)?;
                    cfg.providers.insert((*pdom).to_owned(), pspec);
                }
            }
            ["mesh", "rbac", "memberships", role_name] => {
                let members = extract_string_list(&val)?;
                cfg.memberships.insert((*role_name).to_owned(), members);
            }
            ["mesh", "rbac", "principalOverrides", prin] => {
                if let ast::Expr::AttrSet(oset) = val {
                    let ov = cfg
                        .principal_overrides
                        .entry((*prin).to_owned())
                        .or_default();
                    populate_principal_override(&oset, ov)?;
                }
            }
            ["mesh", "rbac", "principalOverrides", prin, "acls", scope] => {
                if let ast::Expr::AttrSet(aset) = val {
                    let ov = cfg
                        .principal_overrides
                        .entry((*prin).to_owned())
                        .or_default();
                    ov.acls
                        .insert((*scope).to_owned(), extract_user_acl_override(&aset)?);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn populate_role_spec(rset: &ast::AttrSet, r: &mut RoleSpec) -> Result<(), CompileError> {
    for e in rset.attrpath_values() {
        let Some(ap) = e.attrpath() else { continue };
        let Some(val) = e.value() else { continue };
        let segs: Option<Vec<String>> = ap.attrs().map(|a| attr_segment_text(&a)).collect();
        let Some(segs) = segs else { continue };
        let refs: Vec<&str> = segs.iter().map(String::as_str).collect();
        match refs.as_slice() {
            ["includes"] => r.includes = extract_string_list(&val)?,
            ["groups64"] => r.groups64 = extract_string_list(&val)?,
            ["acls"] => {
                if let ast::Expr::AttrSet(sub) = val {
                    for ae in sub.attrpath_values() {
                        if let (Some(scope), Some(ast::Expr::AttrSet(aset))) =
                            (single_key(&ae), ae.value())
                        {
                            r.acls.insert(scope, extract_scope_delta(&aset)?);
                        }
                    }
                }
            }
            ["acls", scope] => {
                if let ast::Expr::AttrSet(aset) = val {
                    r.acls
                        .insert((*scope).to_owned(), extract_scope_delta(&aset)?);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_scope_delta(aset: &ast::AttrSet) -> Result<ScopeDeltaSpec, CompileError> {
    let mut d = ScopeDeltaSpec::default();
    for e in aset.attrpath_values() {
        let Some(k) = single_key(&e) else { continue };
        let Some(v) = e.value() else { continue };
        match k.as_str() {
            "mode" => {
                if let ast::Expr::Str(s) = v {
                    if let Some(ms) = decode_simple_nix_str(&s) {
                        d.mode = Some(match ms.as_str() {
                            "legacy" => ScopeMode::LegacyGroups64,
                            "intersect" => ScopeMode::IntersectPosix9P,
                            _ => ScopeMode::ExplicitAcl,
                        });
                    }
                }
            }
            "replaceParentScope" => d.replace_parent_scope = extract_bool(&v).unwrap_or(false),
            "grant" => d.grant = extract_perm_list(&v)?,
            "narrow" => d.narrow = extract_perm_list(&v)?,
            "guardrailDeny" => d.guard_deny = extract_perm_list(&v)?,
            _ => {}
        }
    }
    Ok(d)
}

fn populate_principal_override(
    oset: &ast::AttrSet,
    ov: &mut PrincipalOverrideSpec,
) -> Result<(), CompileError> {
    for e in oset.attrpath_values() {
        let Some(ap) = e.attrpath() else { continue };
        let Some(v) = e.value() else { continue };
        let segs: Option<Vec<String>> = ap.attrs().map(|a| attr_segment_text(&a)).collect();
        let Some(segs) = segs else { continue };
        let refs: Vec<&str> = segs.iter().map(String::as_str).collect();
        match refs.as_slice() {
            ["addRoles"] => ov.add_roles = extract_string_list(&v)?,
            ["dropRoles"] => ov.drop_roles = extract_string_list(&v)?,
            ["acls"] => {
                if let ast::Expr::AttrSet(sub) = v {
                    for ae in sub.attrpath_values() {
                        if let (Some(scope), Some(ast::Expr::AttrSet(aset))) =
                            (single_key(&ae), ae.value())
                        {
                            ov.acls.insert(scope, extract_user_acl_override(&aset)?);
                        }
                    }
                }
            }
            ["acls", scope] => {
                if let ast::Expr::AttrSet(aset) = v {
                    ov.acls
                        .insert((*scope).to_owned(), extract_user_acl_override(&aset)?);
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_user_acl_override(aset: &ast::AttrSet) -> Result<UserAclOverrideSpec, CompileError> {
    let mut u = UserAclOverrideSpec::default();
    for e in aset.attrpath_values() {
        let Some(k) = single_key(&e) else { continue };
        let Some(v) = e.value() else { continue };
        match k.as_str() {
            "allow" => u.allow = extract_perm_list(&v)?,
            "deny" => u.deny = extract_perm_list(&v)?,
            _ => {}
        }
    }
    Ok(u)
}

fn extract_provider_spec(
    pdom: &str,
    pset: &ast::AttrSet,
) -> Result<RoadsProviderSpec, CompileError> {
    let mut spec = RoadsProviderSpec {
        domain: pdom.to_owned(),
        slot: 0,
        enabled: true,
        crl_fail_closed: true,
        max_crl_staleness_sec: 300,
        allowed_groups64_ceiling: Vec::new(),
        allowed_perm_ceiling: PermMask::WALK.union(PermMask::READ).union(PermMask::STAT),
        default_roles: Vec::new(),
        claim_role_map: BTreeMap::new(),
    };

    for e in pset.attrpath_values() {
        let Some(k) = single_key(&e) else { continue };
        let Some(v) = e.value() else { continue };
        match k.as_str() {
            "slot" => spec.slot = extract_u64(&v, "slot")? as u16,
            "enabled" => spec.enabled = extract_bool(&v).unwrap_or(true),
            "crlFailurePolicy" => {
                if let ast::Expr::Str(s) = v {
                    if let Some(pol) = decode_simple_nix_str(&s) {
                        spec.crl_fail_closed = pol != "softGrace";
                    }
                }
            }
            "maxCrlStalenessSec" => {
                spec.max_crl_staleness_sec = extract_u64(&v, "maxCrlStalenessSec")? as u32;
            }
            "allowedGroups64Ceiling" => {
                spec.allowed_groups64_ceiling = extract_string_list(&v)?;
            }
            "allowedPermCeiling" => {
                spec.allowed_perm_ceiling = extract_perm_list(&v)?;
            }
            "defaultRoles" => spec.default_roles = extract_string_list(&v)?,
            "claimRoleMap" => {
                if let ast::Expr::AttrSet(cmap) = v {
                    for ce in cmap.attrpath_values() {
                        if let (Some(hex_key), Some(rv)) = (single_key(&ce), ce.value()) {
                            let mask = parse_u64_dec_or_hex(&hex_key, "claimRoleMap")?;
                            if mask != 0 {
                                spec.claim_role_map.insert(mask, extract_string_list(&rv)?);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(spec)
}

fn single_key(entry: &ast::AttrpathValue) -> Option<String> {
    let mut attrs = entry.attrpath()?.attrs();
    let first = attrs.next()?;
    if attrs.next().is_some() {
        return None;
    }
    attr_segment_text(&first)
}

fn extract_string_list(expr: &ast::Expr) -> Result<Vec<String>, CompileError> {
    let mut out = Vec::new();
    if let ast::Expr::List(list) = expr {
        for item in list.items() {
            if let ast::Expr::Str(s) = item {
                if let Some(txt) = decode_simple_nix_str(&s) {
                    out.push(txt);
                }
            }
        }
    }
    Ok(out)
}

fn extract_perm_list(expr: &ast::Expr) -> Result<PermMask, CompileError> {
    let mut mask = PermMask::EMPTY;
    for s in extract_string_list(expr)? {
        mask = mask.union(parse_perm_name(&s)?);
    }
    Ok(mask)
}

fn extract_u64(expr: &ast::Expr, field: &str) -> Result<u64, CompileError> {
    let raw = expr.syntax().text().to_string();
    parse_u64_dec_or_hex(raw.trim(), field)
}

fn parse_u64_dec_or_hex(raw: &str, field: &str) -> Result<u64, CompileError> {
    let clean = raw.replace('_', "");
    if let Some(hex) = clean.strip_prefix("0x").or_else(|| clean.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|_| CompileError::InvalidHexValue {
            field: field.to_owned(),
            value: raw.to_owned(),
        })
    } else {
        clean.parse::<u64>().map_err(|_| CompileError::InvalidHexValue {
            field: field.to_owned(),
            value: raw.to_owned(),
        })
    }
}

fn extract_bool(expr: &ast::Expr) -> Option<bool> {
    match expr.syntax().text().to_string().trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}
```

---

## 5. Binary `R9RBAC01` Serializer & Verifier (`src/rbac_wire.rs`)

`rbac_wire.rs` implements the exact byte-level wire contract specified in Section 3 of `R9-RBAC-01`:

* **160-Byte `SignedRbacHeader`:**
  * `[0..8]`: `b"R9RBAC01"`
  * `[8..10]`: `version = 1u16` (LE)
  * `[10..12]`: `issuer_kid: u16` (LE)
  * `[12..16]`: `flags: u32` (LE)
  * `[16..24]`: `policy_seq: u64` (LE, strictly monotonic anti-rollback counter)
  * `[24..26]`: `issued_epoch: u16` (LE)
  * `[26..28]`: `min_valid_epoch: u16` (LE)
  * `[28..30]`: `anon_perm_ceiling: u16` (LE)
  * `[30..32]`: `reserved = 0u16` (LE)
  * `[32..48]`: `domain_hash: [u8; 16]` (`BLAKE3_128("r9 mesh authdom" || domain)`)
  * `[48..96]`: `6 x SectionDescriptor { offset_le: u32, count_le: u32 }` (48 bytes; `IndexArena` stores `(offset_le, byte_len_le)`)
  * `[96..128]`: `body_blake3: [u8; 32]` (`BLAKE3("r9 rbac body v1" || bytes[160..EOF])`)
  * `[128..192]` $\rightarrow$ Wait: `48 + 48 = 96`! Offsets `[0..96]` are the header metadata + section table, `[96..128]` is `body_blake3` (32B), and `[128..192]` would be 192B unless the section table is 6x8=48B! Let's check exact byte offsets so the header is **strictly 160 bytes** (`0..160`):
    * `[0..32]`: Fixed metadata (`magic[8]`, `version[2]`, `issuer_kid[2]`, `flags[4]`, `policy_seq[8]`, `issued_epoch[2]`, `min_valid_epoch[2]`, `anon_perm_ceiling[2]`, `reserved[2]`) = **32 bytes**.
    * `[32..48]`: `domain_hash[16]` = **16 bytes** (cumulative: `48`).
    * `[48..64]`: Compact section count directory (`prov_cnt: u16`, `claim_cnt: u16`, `scope_cnt: u16`, `rule_cnt: u32`, `prin_cnt: u16`, `arena_len: u32`) = **16 bytes** (cumulative: `64`). *(Because Sections 0..5 are contiguous and fixed-stride `[48B, 16B, 24B, 8B, 24B, arena_len]` starting at byte `160`, every section's exact byte offset is deterministically derived with zero redundant offset pointers!)*
    * `[64..96]`: `body_blake3[32]` (`BLAKE3("r9 rbac body v1" || bytes[160..EOF])`) = **32 bytes** (cumulative: `96`).
    * `[96..160]`: `ed25519_sig[64]` (`Ed25519_Sign(!signpriv, "r9 rbac hdr sig" || bytes[0..96])`) = **64 bytes** (cumulative: **`160` bytes exact**).

Notice how `[64..96]` (`body_blake3`) and `[96..160]` (`ed25519_sig` over `"r9 rbac hdr sig" || bytes[0..96]`) match Section 3.2 of `R9-RBAC-01` down to the exact byte offsets (`64..96` and `96..160`)!

```rust
// sys/src/libstd_r9/examples/domctl/src/rbac_wire.rs
#![forbid(unsafe_code)]

use crypto::cert::Ed25519Verifier;
use crypto::lane::{AeadPrimitives, ScrubBytes};
use r9_rbac::{PermMask, RbacError, ScopeMode, RBAC_HEADER_LEN, RBAC_MAGIC};

use crate::rbac_compile::{
    CompiledClaimMapIr, CompiledPolicyIr, CompiledPrincipalIr, CompiledProviderIr,
    CompiledScopeIr, CompiledScopeRoleRuleIr, CompiledUserScopeOverrideIr,
};

pub const RBAC_VERSION_V1: u16 = 1;
pub const PROVIDER_REC_LEN: usize = 48;
pub const CLAIM_REC_LEN: usize = 16;
pub const SCOPE_REC_LEN: usize = 24;
pub const RULE_REC_LEN: usize = 8;
pub const PRINCIPAL_REC_LEN: usize = 24;
pub const USER_OVERRIDE_REC_LEN: usize = 8;

/// Trait abstracting Ed25519 signing on `da01` (backed by `crypto::ed25519` + `r9nvram` `ScrubBytes<32>`).
pub trait Ed25519Signer {
    fn sign_detached(&self, secret_key: &ScrubBytes<32>, msg: &[u8]) -> [u8; 64];
}

#[derive(Clone, Debug)]
pub struct SigningParams {
    pub issuer_kid: u16,
    pub flags: u32,
    pub policy_seq: u64,
    pub issued_epoch: u16,
    pub min_valid_epoch: u16,
}

#[derive(Clone, Debug)]
pub struct DecodedRbacHeader {
    pub version: u16,
    pub issuer_kid: u16,
    pub flags: u32,
    pub policy_seq: u64,
    pub issued_epoch: u16,
    pub min_valid_epoch: u16,
    pub anon_perm_ceiling: PermMask,
    pub domain_hash: [u8; 16],
    pub provider_count: u16,
    pub claim_count: u16,
    pub scope_count: u16,
    pub rule_count: u32,
    pub principal_count: u16,
    pub arena_byte_len: u32,
    pub body_blake3: [u8; 32],
    pub ed25519_sig: [u8; 64],
}

#[derive(Clone, Debug)]
pub struct DecodedPolicySnapshot {
    pub header: DecodedRbacHeader,
    pub providers: Vec<CompiledProviderIr>,
    pub claim_maps: Vec<CompiledClaimMapIr>,
    pub scopes: Vec<CompiledScopeIr>,
    pub scope_role_rules: Vec<CompiledScopeRoleRuleIr>,
    pub principals: Vec<CompiledPrincipalIr>,
}

impl DecodedPolicySnapshot {
    /// Evaluates effective 16-bit permissions for `principal` on `scope_id` (used by `domctl rbac explain`
    /// and by the `stateless_epoch` read-narrowing differ).
    pub fn eval_principal_perm(&self, p: &CompiledPrincipalIr, scope_id: u16) -> PermMask {
        let ceiling = self
            .providers
            .iter()
            .find(|pr| pr.provider_slot == p.provider_slot)
            .map_or(PermMask::EMPTY, |pr| {
                if pr.enabled {
                    pr.allowed_perm_ceiling
                } else {
                    PermMask::EMPTY
                }
            });

        let mut allow = PermMask::EMPTY;
        let mut guard = PermMask::EMPTY;

        for &rid in &p.active_roles {
            let key = ((scope_id as u32) << 16) | (rid as u32);
            if let Ok(idx) = self
                .scope_role_rules
                .binary_search_by_key(&key, |r| ((r.scope_id as u32) << 16) | (r.role_id as u32))
            {
                let rule = &self.scope_role_rules[idx];
                allow = allow.union(rule.allow_mask);
                guard = guard.union(rule.guard_deny_mask);
            }
        }

        let mut net = allow.difference(guard);
        for ov in &p.overrides {
            if ov.scope_id == scope_id {
                net = net.union(ov.allow_mask).difference(ov.deny_mask);
                break;
            }
        }
        net.intersect(ceiling)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum SerializeError {
    TableCountOverflow(&'static str),
    ArenaOffsetOverflow,
}

/// Deterministically serializes and Ed25519-signs `/n/dom/<dom>/rbac.policy` (`R9RBAC01`).
pub fn encode_signed_rbac_policy<S: Ed25519Signer>(
    signer: &S,
    signing_key: &ScrubBytes<32>,
    ir: &CompiledPolicyIr,
    params: &SigningParams,
) -> Result<Vec<u8>, SerializeError> {
    let prov_cnt = u16::try_from(ir.providers.len())
        .map_err(|_| SerializeError::TableCountOverflow("ProviderTable"))?;
    let claim_cnt = u16::try_from(ir.claim_maps.len())
        .map_err(|_| SerializeError::TableCountOverflow("ClaimMapTable"))?;
    let scope_cnt = u16::try_from(ir.scopes.len())
        .map_err(|_| SerializeError::TableCountOverflow("ScopeTrieTable"))?;
    let rule_cnt = u32::try_from(ir.scope_role_rules.len())
        .map_err(|_| SerializeError::TableCountOverflow("ScopeRoleMatrix"))?;
    let prin_cnt = u16::try_from(ir.principals.len())
        .map_err(|_| SerializeError::TableCountOverflow("PrincipalTable"))?;

    let mut arena: Vec<u8> = Vec::with_capacity(4096);

    // Helper ensuring 2-byte alignment inside `IndexArena` before packing `u16` arrays
    let align_arena_2 = |buf: &mut Vec<u8>| {
        if (buf.len() & 1) != 0 {
            buf.push(0);
        }
    };

    // Section 0: ProviderTable (48B each)
    let mut sec_providers = Vec::with_capacity(ir.providers.len() * PROVIDER_REC_LEN);
    for p in &ir.providers {
        align_arena_2(&mut arena);
        let def_off = u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
        let def_len = u16::try_from(p.default_roles.len())
            .map_err(|_| SerializeError::TableCountOverflow("provider.default_roles"))?;
        for &rid in &p.default_roles {
            arena.extend_from_slice(&rid.to_le_bytes());
        }

        let mut rec = [0u8; PROVIDER_REC_LEN];
        rec[0..2].copy_from_slice(&p.provider_slot.to_le_bytes());
        rec[2] = u8::from(p.enabled);
        rec[3] = u8::from(p.crl_fail_closed);
        rec[4..20].copy_from_slice(&p.provider_domain_hash);
        rec[20..28].copy_from_slice(&p.allowed_groups64_ceiling.to_le_bytes());
        rec[28..30].copy_from_slice(&p.allowed_perm_ceiling.0.to_le_bytes());
        rec[30..32].copy_from_slice(&def_len.to_le_bytes());
        rec[32..36].copy_from_slice(&def_off.to_le_bytes());
        rec[36..40].copy_from_slice(&p.max_crl_staleness_sec.to_le_bytes());
        // rec[40..48] reserved zero padding
        sec_providers.extend_from_slice(&rec);
    }

    // Section 1: ClaimMapTable (16B each)
    let mut sec_claims = Vec::with_capacity(ir.claim_maps.len() * CLAIM_REC_LEN);
    for c in &ir.claim_maps {
        let mut rec = [0u8; CLAIM_REC_LEN];
        rec[0..2].copy_from_slice(&c.provider_slot.to_le_bytes());
        rec[2] = c.claim_bit_index;
        rec[3] = 0;
        rec[4..6].copy_from_slice(&c.role_id.to_le_bytes());
        rec[6..8].copy_from_slice(&0u16.to_le_bytes());
        rec[8..16].copy_from_slice(&c.required_mask.to_le_bytes());
        sec_claims.extend_from_slice(&rec);
    }

    // Section 2: ScopeTrieTable (24B each)
    let mut sec_scopes = Vec::with_capacity(ir.scopes.len() * SCOPE_REC_LEN);
    for s in &ir.scopes {
        let path_bytes = s.canon_path.as_bytes();
        let path_off =
            u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
        let path_len = u16::try_from(path_bytes.len())
            .map_err(|_| SerializeError::TableCountOverflow("scope.canon_path"))?;
        arena.extend_from_slice(path_bytes);

        let mut rec = [0u8; SCOPE_REC_LEN];
        rec[0..8].copy_from_slice(&s.path_hash64.to_le_bytes());
        rec[8..10].copy_from_slice(&s.parent_scope_id.to_le_bytes());
        rec[10..12].copy_from_slice(&s.scope_id.to_le_bytes());
        rec[12] = s.scope_mode as u8;
        rec[13] = s.flags;
        rec[14..16].copy_from_slice(&s.stateless_epoch.to_le_bytes());
        rec[16..20].copy_from_slice(&path_off.to_le_bytes());
        rec[20..22].copy_from_slice(&path_len.to_le_bytes());
        rec[22..24].copy_from_slice(&0u16.to_le_bytes());
        sec_scopes.extend_from_slice(&rec);
    }

    // Section 3: ScopeRoleMatrix (8B each, sorted by `(scope_id << 16) | role_id`)
    let mut sorted_rules = ir.scope_role_rules.clone();
    sorted_rules.sort_by_key(|r| ((r.scope_id as u32) << 16) | (r.role_id as u32));
    let mut sec_rules = Vec::with_capacity(sorted_rules.len() * RULE_REC_LEN);
    for r in &sorted_rules {
        let mut rec = [0u8; RULE_REC_LEN];
        rec[0..2].copy_from_slice(&r.scope_id.to_le_bytes());
        rec[2..4].copy_from_slice(&r.role_id.to_le_bytes());
        rec[4..6].copy_from_slice(&r.allow_mask.0.to_le_bytes());
        rec[6..8].copy_from_slice(&r.guard_deny_mask.0.to_le_bytes());
        sec_rules.extend_from_slice(&rec);
    }

    // Section 4: PrincipalTable (24B each, sorted by `(provider_slot << 32) | principal_uid`)
    let mut sorted_prins = ir.principals.clone();
    sorted_prins
        .sort_by_key(|p| ((p.provider_slot as u64) << 32) | (p.principal_uid as u64));
    let mut sec_prins = Vec::with_capacity(sorted_prins.len() * PRINCIPAL_REC_LEN);

    for p in &sorted_prins {
        align_arena_2(&mut arena);
        // Note: Principle roles & user overrides pack contiguously at a 32-bit arena byte offset:
        // We store `(arena_off_u16_words: u16)` in `rec[20..22]` supporting up to 128 KiB of
        // role/override entries, or return `ArenaOffsetOverflow` if exceeded.
        let word_off_usize = arena.len() / 2;
        let roles_word_off =
            u16::try_from(word_off_usize).map_err(|_| SerializeError::ArenaOffsetOverflow)?;
        let roles_len = u8::try_from(p.active_roles.len())
            .map_err(|_| SerializeError::TableCountOverflow("principal.active_roles"))?;
        let overrides_len = u8::try_from(p.overrides.len())
            .map_err(|_| SerializeError::TableCountOverflow("principal.overrides"))?;

        for &rid in &p.active_roles {
            arena.extend_from_slice(&rid.to_le_bytes());
        }
        for ov in &p.overrides {
            let mut orec = [0u8; USER_OVERRIDE_REC_LEN];
            orec[0..2].copy_from_slice(&ov.scope_id.to_le_bytes());
            orec[2..4].copy_from_slice(&ov.allow_mask.0.to_le_bytes());
            orec[4..6].copy_from_slice(&ov.deny_mask.0.to_le_bytes());
            orec[6..8].copy_from_slice(&0u16.to_le_bytes());
            arena.extend_from_slice(&orec);
        }

        let mut rec = [0u8; PRINCIPAL_REC_LEN];
        rec[0..2].copy_from_slice(&p.provider_slot.to_le_bytes());
        rec[2..4].copy_from_slice(&p.flags.to_le_bytes());
        rec[4..8].copy_from_slice(&p.principal_uid.to_le_bytes());
        rec[8..12].copy_from_slice(&p.mapped_local_uid.to_le_bytes());
        rec[12..20].copy_from_slice(&p.projected_groups64.to_le_bytes());
        rec[20..22].copy_from_slice(&roles_word_off.to_le_bytes());
        rec[22] = roles_len;
        rec[23] = overrides_len;
        sec_prins.extend_from_slice(&rec);
    }

    // Pad IndexArena out to 8-byte alignment for clean 64-bit DMA / BulkPage transfers
    while (arena.len() & 7) != 0 {
        arena.push(0);
    }
    let arena_len = u32::try_from(arena.len()).map_err(|_| SerializeError::ArenaOffsetOverflow)?;

    let body_len = sec_providers.len()
        + sec_claims.len()
        + sec_scopes.len()
        + sec_rules.len()
        + sec_prins.len()
        + arena.len();

    let mut out = Vec::with_capacity(RBAC_HEADER_LEN + body_len);
    out.resize(RBAC_HEADER_LEN, 0u8);
    out.extend_from_slice(&sec_providers);
    out.extend_from_slice(&sec_claims);
    out.extend_from_slice(&sec_scopes);
    out.extend_from_slice(&sec_rules);
    out.extend_from_slice(&sec_prins);
    out.extend_from_slice(&arena);

    // Compute unkeyed BLAKE3 body digest over `"r9 rbac body v1" || bytes[160..EOF]`
    let body_blake3 = compute_body_digest(&out[RBAC_HEADER_LEN..]);

    // Populate SignedRbacHeader bytes `[0..96]`
    out[0..8].copy_from_slice(RBAC_MAGIC);
    out[8..10].copy_from_slice(&RBAC_VERSION_V1.to_le_bytes());
    out[10..12].copy_from_slice(&params.issuer_kid.to_le_bytes());
    out[12..16].copy_from_slice(&params.flags.to_le_bytes());
    out[16..24].copy_from_slice(&params.policy_seq.to_le_bytes());
    out[24..26].copy_from_slice(&params.issued_epoch.to_le_bytes());
    out[26..28].copy_from_slice(&params.min_valid_epoch.to_le_bytes());
    out[28..30].copy_from_slice(&ir.anon_perm_ceiling.0.to_le_bytes());
    out[30..32].copy_from_slice(&0u16.to_le_bytes());
    out[32..48].copy_from_slice(&ir.domain_hash);
    out[48..50].copy_from_slice(&prov_cnt.to_le_bytes());
    out[50..52].copy_from_slice(&claim_cnt.to_le_bytes());
    out[52..54].copy_from_slice(&scope_cnt.to_le_bytes());
    out[54..58].copy_from_slice(&rule_cnt.to_le_bytes());
    out[58..60].copy_from_slice(&prin_cnt.to_le_bytes());
    out[60..64].copy_from_slice(&arena_len.to_le_bytes());
    out[64..96].copy_from_slice(&body_blake3);

    // Sign `"r9 rbac hdr sig" || header[0..96]` -> header[96..160]
    let sig_input = build_header_sig_message(&out[0..96]);
    let sig = signer.sign_detached(signing_key, &sig_input);
    out[96..160].copy_from_slice(&sig);

    Ok(out)
}

/// Decodes and cryptographically verifies an `R9RBAC01` binary policy image against `da01`'s
/// Ed25519 authority key and monotonic `min_accepted_seq` anti-rollback floor.
pub fn decode_and_verify_rbac_policy<V: Ed25519Verifier>(
    ed25519: &V,
    raw: &[u8],
    expected_domain_hash: &[u8; 16],
    min_accepted_seq: u64,
    mut lookup_authority_pub: impl FnMut(u16) -> Option<[u8; 32]>,
) -> Result<DecodedPolicySnapshot, RbacError> {
    if raw.len() < RBAC_HEADER_LEN {
        return Err(RbacError::TruncatedHeader);
    }
    if &raw[0..8] != RBAC_MAGIC {
        return Err(RbacError::BadMagicOrVersion);
    }
    let version = u16::from_le_bytes([raw[8], raw[9]]);
    if version != RBAC_VERSION_V1 {
        return Err(RbacError::BadMagicOrVersion);
    }

    let issuer_kid = u16::from_le_bytes([raw[10], raw[11]]);
    let flags = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
    let policy_seq = u64::from_le_bytes([
        raw[16], raw[17], raw[18], raw[19], raw[20], raw[21], raw[22], raw[23],
    ]);
    if policy_seq < min_accepted_seq {
        return Err(RbacError::StalePolicySequence);
    }

    let issued_epoch = u16::from_le_bytes([raw[24], raw[25]]);
    let min_valid_epoch = u16::from_le_bytes([raw[26], raw[27]]);
    let anon_perm_ceiling = PermMask(u16::from_le_bytes([raw[28], raw[29]]));
    let reserved = u16::from_le_bytes([raw[30], raw[31]]);
    if reserved != 0 || anon_perm_ceiling.has_reserved_bits() {
        return Err(RbacError::ReservedBitsSet);
    }

    let mut domain_hash = [0u8; 16];
    domain_hash.copy_from_slice(&raw[32..48]);
    if &domain_hash != expected_domain_hash {
        return Err(RbacError::DomainHashMismatch);
    }

    let provider_count = u16::from_le_bytes([raw[48], raw[49]]);
    let claim_count = u16::from_le_bytes([raw[50], raw[51]]);
    let scope_count = u16::from_le_bytes([raw[52], raw[53]]);
    let rule_count = u32::from_le_bytes([raw[54], raw[55], raw[56], raw[57]]);
    let principal_count = u16::from_le_bytes([raw[58], raw[59]]);
    let arena_byte_len = u32::from_le_bytes([raw[60], raw[61], raw[62], raw[63]]);

    let mut body_blake3 = [0u8; 32];
    body_blake3.copy_from_slice(&raw[64..96]);
    let mut ed25519_sig = [0u8; 64];
    ed25519_sig.copy_from_slice(&raw[96..160]);

    // 1. Verify Ed25519 signature over `"r9 rbac hdr sig" || raw[0..96]` BEFORE touching body tables
    let auth_pub = lookup_authority_pub(issuer_kid).ok_or(RbacError::InvalidSignature)?;
    let sig_msg = build_header_sig_message(&raw[0..96]);
    if !ed25519.verify_ed25519(&auth_pub, &sig_msg, &ed25519_sig) {
        return Err(RbacError::InvalidSignature);
    }

    // 2. Verify BLAKE3 body digest in constant time
    let actual_digest = compute_body_digest(&raw[RBAC_HEADER_LEN..]);
    if !ct_eq_32(&actual_digest, &body_blake3) {
        return Err(RbacError::BodyDigestMismatch);
    }

    // 3. Bounds-check contiguous section extents
    let s0_len = (provider_count as usize)
        .checked_mul(PROVIDER_REC_LEN)
        .ok_or(RbacError::SectionOutOfBounds)?;
    let s1_len = (claim_count as usize)
        .checked_mul(CLAIM_REC_LEN)
        .ok_or(RbacError::SectionOutOfBounds)?;
    let s2_len = (scope_count as usize)
        .checked_mul(SCOPE_REC_LEN)
        .ok_or(RbacError::SectionOutOfBounds)?;
    let s3_len = (rule_count as usize)
        .checked_mul(RULE_REC_LEN)
        .ok_or(RbacError::SectionOutOfBounds)?;
    let s4_len = (principal_count as usize)
        .checked_mul(PRINCIPAL_REC_LEN)
        .ok_or(RbacError::SectionOutOfBounds)?;
    let s5_len = arena_byte_len as usize;

    let total_expected = RBAC_HEADER_LEN
        .checked_add(s0_len)
        .and_then(|x| x.checked_add(s1_len))
        .and_then(|x| x.checked_add(s2_len))
        .and_then(|x| x.checked_add(s3_len))
        .and_then(|x| x.checked_add(s4_len))
        .and_then(|x| x.checked_add(s5_len))
        .ok_or(RbacError::SectionOutOfBounds)?;

    if raw.len() != total_expected {
        return Err(RbacError::SectionOutOfBounds);
    }

    let s0_off = RBAC_HEADER_LEN;
    let s1_off = s0_off + s0_len;
    let s2_off = s1_off + s1_len;
    let s3_off = s2_off + s2_len;
    let s4_off = s3_off + s3_len;
    let s5_off = s4_off + s4_len;

    let arena = &raw[s5_off..s5_off + s5_len];

    // Decode Section 0: ProviderTable
    let mut providers = Vec::with_capacity(provider_count as usize);
    for chunk in raw[s0_off..s1_off].chunks_exact(PROVIDER_REC_LEN) {
        let provider_slot = u16::from_le_bytes([chunk[0], chunk[1]]);
        let enabled = chunk[2] != 0;
        let crl_fail_closed = chunk[3] != 0;
        let mut provider_domain_hash = [0u8; 16];
        provider_domain_hash.copy_from_slice(&chunk[4..20]);
        let allowed_groups64_ceiling = u64::from_le_bytes([
            chunk[20], chunk[21], chunk[22], chunk[23], chunk[24], chunk[25], chunk[26], chunk[27],
        ]);
        let allowed_perm_ceiling = PermMask(u16::from_le_bytes([chunk[28], chunk[29]]));
        if allowed_perm_ceiling.has_reserved_bits() {
            return Err(RbacError::ReservedBitsSet);
        }
        let def_len = u16::from_le_bytes([chunk[30], chunk[31]]) as usize;
        let def_off = u32::from_le_bytes([chunk[32], chunk[33], chunk[34], chunk[35]]) as usize;
        let max_crl_staleness_sec =
            u32::from_le_bytes([chunk[36], chunk[37], chunk[38], chunk[39]]);

        let def_bytes = def_len
            .checked_mul(2)
            .and_then(|bl| arena.get(def_off..def_off.checked_add(bl)?))
            .ok_or(RbacError::SectionOutOfBounds)?;
        let default_roles = def_bytes
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();

        providers.push(CompiledProviderIr {
            provider_slot,
            enabled,
            crl_fail_closed,
            provider_domain_hash,
            allowed_groups64_ceiling,
            allowed_perm_ceiling,
            default_roles,
            max_crl_staleness_sec,
        });
    }

    // Decode Section 1: ClaimMapTable
    let mut claim_maps = Vec::with_capacity(claim_count as usize);
    for chunk in raw[s1_off..s2_off].chunks_exact(CLAIM_REC_LEN) {
        claim_maps.push(CompiledClaimMapIr {
            provider_slot: u16::from_le_bytes([chunk[0], chunk[1]]),
            claim_bit_index: chunk[2],
            role_id: u16::from_le_bytes([chunk[4], chunk[5]]),
            required_mask: u64::from_le_bytes([
                chunk[8], chunk[9], chunk[10], chunk[11], chunk[12], chunk[13], chunk[14],
                chunk[15],
            ]),
        });
    }

    // Decode Section 2: ScopeTrieTable
    let mut scopes = Vec::with_capacity(scope_count as usize);
    for chunk in raw[s2_off..s3_off].chunks_exact(SCOPE_REC_LEN) {
        let path_hash64 = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        let parent_scope_id = u16::from_le_bytes([chunk[8], chunk[9]]);
        let scope_id = u16::from_le_bytes([chunk[10], chunk[11]]);
        let scope_mode = match chunk[12] {
            0 => ScopeMode::LegacyGroups64,
            1 => ScopeMode::ExplicitAcl,
            2 => ScopeMode::IntersectPosix9P,
            _ => return Err(RbacError::ReservedBitsSet),
        };
        let flags = chunk[13];
        let stateless_epoch = u16::from_le_bytes([chunk[14], chunk[15]]);
        let path_off = u32::from_le_bytes([chunk[16], chunk[17], chunk[18], chunk[19]]) as usize;
        let path_len = u16::from_le_bytes([chunk[20], chunk[21]]) as usize;

        let path_slice = arena
            .get(path_off..path_off.checked_add(path_len)?)
            .ok_or(RbacError::SectionOutOfBounds)?;
        let canon_path = core::str::from_utf8(path_slice)
            .map_err(|_| RbacError::SectionOutOfBounds)?
            .to_owned();

        scopes.push(CompiledScopeIr {
            scope_id,
            parent_scope_id,
            canon_path,
            path_hash64,
            scope_mode,
            stateless_epoch,
            flags,
        });
    }

    // Decode Section 3: ScopeRoleMatrix
    let mut scope_role_rules = Vec::with_capacity(rule_count as usize);
    for chunk in raw[s3_off..s4_off].chunks_exact(RULE_REC_LEN) {
        let allow_mask = PermMask(u16::from_le_bytes([chunk[4], chunk[5]]));
        let guard_deny_mask = PermMask(u16::from_le_bytes([chunk[6], chunk[7]]));
        if allow_mask.has_reserved_bits() || guard_deny_mask.has_reserved_bits() {
            return Err(RbacError::ReservedBitsSet);
        }
        scope_role_rules.push(CompiledScopeRoleRuleIr {
            scope_id: u16::from_le_bytes([chunk[0], chunk[1]]),
            role_id: u16::from_le_bytes([chunk[2], chunk[3]]),
            allow_mask,
            guard_deny_mask,
        });
    }

    // Decode Section 4: PrincipalTable
    let mut principals = Vec::with_capacity(principal_count as usize);
    for chunk in raw[s4_off..s5_off].chunks_exact(PRINCIPAL_REC_LEN) {
        let provider_slot = u16::from_le_bytes([chunk[0], chunk[1]]);
        let flags = u16::from_le_bytes([chunk[2], chunk[3]]);
        let principal_uid = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let mapped_local_uid = u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
        let projected_groups64 = u64::from_le_bytes([
            chunk[12], chunk[13], chunk[14], chunk[15], chunk[16], chunk[17], chunk[18], chunk[19],
        ]);
        let roles_word_off = u16::from_le_bytes([chunk[20], chunk[21]]) as usize;
        let roles_byte_off = roles_word_off * 2;
        let roles_len = chunk[22] as usize;
        let overrides_len = chunk[23] as usize;

        let roles_bytes_len = roles_len * 2;
        let ov_byte_off = roles_byte_off
            .checked_add(roles_bytes_len)
            .ok_or(RbacError::SectionOutOfBounds)?;
        let ov_bytes_len = overrides_len * USER_OVERRIDE_REC_LEN;

        let role_slice = arena
            .get(roles_byte_off..ov_byte_off)
            .ok_or(RbacError::SectionOutOfBounds)?;
        let ov_slice = arena
            .get(ov_byte_off..ov_byte_off.checked_add(ov_bytes_len)?)
            .ok_or(RbacError::SectionOutOfBounds)?;

        let active_roles = role_slice
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();

        let mut overrides = Vec::with_capacity(overrides_len);
        for ob in ov_slice.chunks_exact(USER_OVERRIDE_REC_LEN) {
            let allow_mask = PermMask(u16::from_le_bytes([ob[2], ob[3]]));
            let deny_mask = PermMask(u16::from_le_bytes([ob[4], ob[5]]));
            if allow_mask.has_reserved_bits() || deny_mask.has_reserved_bits() {
                return Err(RbacError::ReservedBitsSet);
            }
            overrides.push(CompiledUserScopeOverrideIr {
                scope_id: u16::from_le_bytes([ob[0], ob[1]]),
                allow_mask,
                deny_mask,
            });
        }

        principals.push(CompiledPrincipalIr {
            provider_slot,
            flags,
            principal_uid,
            mapped_local_uid,
            projected_groups64,
            active_roles,
            overrides,
        });
    }

    Ok(DecodedPolicySnapshot {
        header: DecodedRbacHeader {
            version,
            issuer_kid,
            flags,
            policy_seq,
            issued_epoch,
            min_valid_epoch,
            anon_perm_ceiling,
            domain_hash,
            provider_count,
            claim_count,
            scope_count,
            rule_count,
            principal_count,
            arena_byte_len,
            body_blake3,
            ed25519_sig,
        },
        providers,
        claim_maps,
        scopes,
        scope_role_rules,
        principals,
    })
}

fn build_header_sig_message(hdr_96: &[u8]) -> [u8; 111] {
    const DOMAIN_SEP: &[u8; 15] = b"r9 rbac hdr sig";
    let mut buf = [0u8; 111];
    buf[0..15].copy_from_slice(DOMAIN_SEP);
    buf[15..111].copy_from_slice(&hdr_96[0..96]);
    buf
}

fn compute_body_digest(body: &[u8]) -> [u8; 32] {
    // Domain-separated BLAKE3 digest over `"r9 rbac body v1" || body`
    crypto::blake3_hash_with_prefix(b"r9 rbac body v1", body)
}

#[inline]
fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}
```

---

## 6. CLI Orchestrator, Atomic Staging & `explain` Auditor (`src/rbac_cmd.rs`)

`rbac_cmd.rs` wires the `domctl rbac` subcommands together on `da01`:
1. Parses concise flags (`--role`, `--principal`, `--scope`, `--perms`, `--add-parent`, `--nix`, `--out`, `--dom`) safely under Plan r9's 128-byte per-`argv` ceiling, plus supports `domctl rbac batch` over `stdin`.
2. Reads `/n/dom/<dom>/rbac.policy` (if already published) to verify the existing `policy_seq` and preserve/advance `ScopeRecord.stateless_epoch`.
3. Performs the lossless `rowan`-CST splice on `/cfg/r9/rbac.nix`, compiles the `CompiledPolicyIr`, signs the `R9RBAC01` binary with `da01`'s Ed25519 signing key (`ScrubBytes<32>`, unlocked via `r9nvram` `R9NVOPR1` or `/adm/keys/da.sign`), and atomically commits both `.nix` and `rbac.policy`.
4. Implements `domctl rbac explain` so domain administrators can audit the exact 5-tier winning rule (`RoleAllow`, `GuardDeny`, `UserAllow`, `UserDeny`, `Ceiling`) for any native or federated `roads` user on any path or `svc://` resource.

```rust
// sys/src/libstd_r9/examples/domctl/src/rbac_cmd.rs
#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::Path;

use crypto::cert::{hash_auth_domain, Ed25519Verifier};
use crypto::lane::{AeadPrimitives, ScrubBytes};
use r9_rbac::PermMask;

use crate::rbac_compile::{compile_nix_to_ir, normalize_scope_path, CompiledPolicyIr};
use crate::rbac_cst::{apply_mutations_lossless, ListEdit, RbacMutation, RoleAclField};
use crate::rbac_wire::{
    decode_and_verify_rbac_policy, encode_signed_rbac_policy, DecodedPolicySnapshot, Ed25519Signer,
    SigningParams,
};

pub struct RbacPaths {
    pub domain_name: String,
    pub nix_path: String,        // Default: "/cfg/r9/rbac.nix"
    pub policy_out_path: String, // Default: "/n/dom/<dom>/rbac.policy"
    pub issuer_kid: u16,
    pub current_epoch: u16,
}

/// Executes `domctl rbac <subcmd> [flags...]`.
pub fn run_rbac_cli<C, S, V>(
    crypto: &C,
    signer: &S,
    verifier: &V,
    signing_key: &ScrubBytes<32>,
    authority_pub: &[u8; 32],
    paths: &RbacPaths,
    args: &[String],
) -> Result<(), String>
where
    C: AeadPrimitives,
    S: Ed25519Signer,
    V: Ed25519Verifier,
{
    let Some(subcmd) = args.first().map(String::as_str) else {
        return Err(usage_text());
    };
    let tail = &args[1..];

    match subcmd {
        "compile" | "apply" => {
            let nix_src = fs::read_to_string(&paths.nix_path)
                .map_err(|e| format!("read {}: {e}", paths.nix_path))?;
            let seq = compile_and_publish_atomic(
                crypto,
                signer,
                verifier,
                signing_key,
                authority_pub,
                paths,
                None,
                &nix_src,
            )?;
            println!("rbac.policy published: domain={} policy_seq={seq}", paths.domain_name);
            Ok(())
        }
        "explain" => {
            let principal = flag_val(tail, "--principal")?;
            let scope = flag_val(tail, "--scope")?;
            let nix_src = fs::read_to_string(&paths.nix_path)
                .map_err(|e| format!("read {}: {e}", paths.nix_path))?;
            let ir = compile_nix_to_ir(crypto, &paths.domain_name, &nix_src, None)
                .map_err(|e| e.to_string())?;
            print_explain_report(&ir, &principal, &scope)
        }
        "batch" => {
            let stdin = io::stdin();
            let mut batch = Vec::new();
            for line_res in stdin.lock().lines() {
                let line = line_res.map_err(|e| format!("stdin read failed: {e}"))?;
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    continue;
                }
                let tokens: Vec<String> = trimmed.split_whitespace().map(str::to_owned).collect();
                batch.push(parse_mutation_tokens(&tokens)?);
            }
            mutate_compile_and_publish(
                crypto,
                signer,
                verifier,
                signing_key,
                authority_pub,
                paths,
                &batch,
            )
        }
        _ => {
            let single = parse_mutation_tokens(args)?;
            mutate_compile_and_publish(
                crypto,
                signer,
                verifier,
                signing_key,
                authority_pub,
                paths,
                &[single],
            )
        }
    }
}

fn mutate_compile_and_publish<C, S, V>(
    crypto: &C,
    signer: &S,
    verifier: &V,
    signing_key: &ScrubBytes<32>,
    authority_pub: &[u8; 32],
    paths: &RbacPaths,
    mutations: &[RbacMutation],
) -> Result<(), String>
where
    C: AeadPrimitives,
    S: Ed25519Signer,
    V: Ed25519Verifier,
{
    let orig_nix = fs::read_to_string(&paths.nix_path)
        .map_err(|e| format!("read {}: {e}", paths.nix_path))?;
    let updated_nix =
        apply_mutations_lossless(&orig_nix, mutations).map_err(|e| e.to_string())?;

    let seq = compile_and_publish_atomic(
        crypto,
        signer,
        verifier,
        signing_key,
        authority_pub,
        paths,
        Some(&updated_nix),
        &updated_nix,
    )?;
    println!(
        "rbac updated ({} edit(s)): domain={} policy_seq={seq}",
        mutations.len(),
        paths.domain_name
    );
    Ok(())
}

fn compile_and_publish_atomic<C, S, V>(
    crypto: &C,
    signer: &S,
    verifier: &V,
    signing_key: &ScrubBytes<32>,
    authority_pub: &[u8; 32],
    paths: &RbacPaths,
    write_updated_nix: Option<&str>,
    nix_to_compile: &str,
) -> Result<u64, String>
where
    C: AeadPrimitives,
    S: Ed25519Signer,
    V: Ed25519Verifier,
{
    let dom_hash = hash_auth_domain(crypto, &paths.domain_name);

    // 1. Load previous `/n/dom/<dom>/rbac.policy` if present to enforce strictly monotonic `policy_seq`
    let prev_snapshot: Option<DecodedPolicySnapshot> = match fs::read(&paths.policy_out_path) {
        Ok(raw) => {
            let snap = decode_and_verify_rbac_policy(verifier, &raw, &dom_hash, 0, |kid| {
                if kid == paths.issuer_kid {
                    Some(*authority_pub)
                } else {
                    None
                }
            })
            .map_err(|e| format!("existing {} verification failed: {e:?}", paths.policy_out_path))?;
            Some(snap)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("read {}: {e}", paths.policy_out_path)),
    };

    let next_seq = prev_snapshot
        .as_ref()
        .map_or(1u64, |s| s.header.policy_seq.saturating_add(1));

    // 2. Compile & sign in memory BEFORE mutating `/cfg/r9/rbac.nix` on disk
    let ir = compile_nix_to_ir(
        crypto,
        &paths.domain_name,
        nix_to_compile,
        prev_snapshot.as_ref(),
    )
    .map_err(|e| e.to_string())?;

    let params = SigningParams {
        issuer_kid: paths.issuer_kid,
        flags: 0,
        policy_seq: next_seq,
        issued_epoch: paths.current_epoch.max(1),
        min_valid_epoch: 1,
    };
    let signed_bytes = encode_signed_rbac_policy(signer, signing_key, &ir, &params)
        .map_err(|e| format!("serialize R9RBAC01 failed: {e:?}"))?;

    // Self-verify newly signed binary image prior to publishing
    let _ = decode_and_verify_rbac_policy(verifier, &signed_bytes, &dom_hash, next_seq, |_| {
        Some(*authority_pub)
    })
    .map_err(|e| format!("post-sign self-check failed: {e:?}"))?;

    // 3. Atomically commit `/cfg/r9/rbac.nix.tmp` -> `/cfg/r9/rbac.nix`
    if let Some(new_nix) = write_updated_nix {
        atomic_write_file(&paths.nix_path, new_nix.as_bytes())?;
    }

    // 4. Atomically commit `/n/dom/<dom>/rbac.policy` (triggers QTLEASED `Tlease_revoke` across mesh)
    atomic_write_file(&paths.policy_out_path, &signed_bytes)?;

    Ok(next_seq)
}

fn atomic_write_file(target_path: &str, bytes: &[u8]) -> Result<(), String> {
    let tmp_path = format!("{target_path}.tmp");
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|e| format!("open {tmp_path}: {e}"))?;
        f.write_all(bytes)
            .map_err(|e| format!("write {tmp_path}: {e}"))?;
        f.flush().map_err(|e| format!("flush {tmp_path}: {e}"))?;
    }
    if Path::new(&tmp_path).exists() {
        fs::rename(&tmp_path, target_path)
            .map_err(|e| format!("rename {tmp_path} -> {target_path}: {e}"))?;
    }
    Ok(())
}

pub fn parse_mutation_tokens(args: &[String]) -> Result<RbacMutation, String> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err("empty mutation command".to_owned());
    };
    let flags = &args[1..];

    match cmd {
        "member-add" | "member-drop" => Ok(RbacMutation::RoleMembership {
            role: flag_val(flags, "--role")?,
            principal: flag_val(flags, "--principal")?,
            op: if cmd == "member-add" {
                ListEdit::AddUnique
            } else {
                ListEdit::Remove
            },
        }),
        "role-grant" | "role-ungant" | "role-ungrant" => Ok(RbacMutation::RoleAclPerms {
            role: flag_val(flags, "--role")?,
            scope: normalize_scope_path(&flag_val(flags, "--scope")?),
            field: RoleAclField::Grant,
            perms: split_csv(&flag_val(flags, "--perms")?),
            op: if cmd == "role-grant" {
                ListEdit::AddUnique
            } else {
                ListEdit::Remove
            },
        }),
        "role-narrow" | "role-unnarrow" => Ok(RbacMutation::RoleAclPerms {
            role: flag_val(flags, "--role")?,
            scope: normalize_scope_path(&flag_val(flags, "--scope")?),
            field: RoleAclField::Narrow,
            perms: split_csv(&flag_val(flags, "--perms")?),
            op: if cmd == "role-narrow" {
                ListEdit::AddUnique
            } else {
                ListEdit::Remove
            },
        }),
        "role-guard-deny" | "role-unguard-deny" => Ok(RbacMutation::RoleAclPerms {
            role: flag_val(flags, "--role")?,
            scope: normalize_scope_path(&flag_val(flags, "--scope")?),
            field: RoleAclField::GuardrailDeny,
            perms: split_csv(&flag_val(flags, "--perms")?),
            op: if cmd == "role-guard-deny" {
                ListEdit::AddUnique
            } else {
                ListEdit::Remove
            },
        }),
        "role-include" | "role-uninclude" => {
            let parent = flag_val(flags, "--parent")
                .or_else(|_| flag_val(flags, "--add-parent"))?;
            Ok(RbacMutation::RoleParentInclude {
                role: flag_val(flags, "--role")?,
                parent_role: parent,
                op: if cmd == "role-include" {
                    ListEdit::AddUnique
                } else {
                    ListEdit::Remove
                },
            })
        }
        "user-allow" | "user-unallow" | "user-deny" | "user-undeny" => {
            let is_deny = cmd == "user-deny" || cmd == "user-undeny";
            let op = if cmd == "user-allow" || cmd == "user-deny" {
                ListEdit::AddUnique
            } else {
                ListEdit::Remove
            };
            Ok(RbacMutation::UserDirectAcl {
                principal: flag_val(flags, "--principal")?,
                scope: normalize_scope_path(&flag_val(flags, "--scope")?),
                is_deny,
                perms: split_csv(&flag_val(flags, "--perms")?),
                op,
            })
        }
        "provider-enable" | "provider-disable" => Ok(RbacMutation::RoadsProviderToggle {
            roads_domain: flag_val(flags, "--provider")?,
            enabled: cmd == "provider-enable",
        }),
        other => Err(format!("unknown `domctl rbac` subcommand `{other}`\n{}", usage_text())),
    }
}

fn print_explain_report(
    ir: &CompiledPolicyIr,
    principal_spec: &str,
    raw_scope: &str,
) -> Result<(), String> {
    let (dom_part, uid_str) = principal_spec
        .split_once(':')
        .ok_or_else(|| format!("invalid --principal `{principal_spec}`"))?;
    let uid: u32 = uid_str
        .parse()
        .map_err(|_| format!("invalid numeric uid in `{principal_spec}`"))?;

    let slot = if dom_part == "local" || dom_part == ir.domain_name {
        0u16
    } else {
        let p_hash = crypto::cert::hash_auth_domain(&crypto::DefaultAeadPrimitives, dom_part);
        ir.providers
            .iter()
            .find(|p| p.provider_domain_hash == p_hash)
            .map(|p| p.provider_slot)
            .ok_or_else(|| format!("untrusted roads provider `{dom_part}`"))?
    };

    let prov = ir
        .providers
        .iter()
        .find(|p| p.provider_slot == slot)
        .ok_or("missing provider slot")?;

    let prin = ir
        .principals
        .iter()
        .find(|p| p.provider_slot == slot && p.principal_uid == uid);

    // Resolve deepest matching ScopeId prefix for `raw_scope`
    let target = normalize_scope_path(raw_scope);
    let matched_scope = ir
        .scopes
        .iter()
        .filter(|s| {
            s.canon_path == "/"
                || target == s.canon_path
                || (target.starts_with(&s.canon_path)
                    && target.as_bytes().get(s.canon_path.len()) == Some(&b'/'))
        })
        .max_by_key(|s| s.canon_path.len())
        .unwrap_or(&ir.scopes[0]);

    let active_roles: &[u16] = prin
        .map(|p| p.active_roles.as_slice())
        .unwrap_or(prov.default_roles.as_slice());

    let mut role_allow = PermMask::EMPTY;
    let mut guard_deny = PermMask::EMPTY;
    for &rid in active_roles {
        if let Some(r) = ir
            .scope_role_rules
            .iter()
            .find(|r| r.scope_id == matched_scope.scope_id && r.role_id == rid)
        {
            role_allow = role_allow.union(r.allow_mask);
            guard_deny = guard_deny.union(r.guard_deny_mask);
        }
    }

    let (user_allow, user_deny) = prin
        .and_then(|p| {
            p.overrides
                .iter()
                .find(|o| o.scope_id == matched_scope.scope_id)
                .map(|o| (o.allow_mask, o.deny_mask))
        })
        .unwrap_or((PermMask::EMPTY, PermMask::EMPTY));

    let ceiling = if prov.enabled {
        prov.allowed_perm_ceiling
    } else {
        PermMask::EMPTY
    };

    let effective = role_allow
        .difference(guard_deny)
        .union(user_allow)
        .difference(user_deny)
        .intersect(ceiling);

    let role_labels: Vec<&str> = active_roles
        .iter()
        .filter_map(|&id| ir.role_names.get(id as usize).map(String::as_str))
        .collect();

    println!("principal:     {principal_spec} (slot={slot}, mapped_uid=0x{:08x})",
        prin.map_or(0, |p| p.mapped_local_uid));
    println!("matched_scope: {} (scope_id={}, stateless_epoch={})",
        matched_scope.canon_path, matched_scope.scope_id, matched_scope.stateless_epoch);
    println!("active_roles:  [{}]", role_labels.join(", "));
    println!("role_allow:    {} (0x{:04x})", format_perms(role_allow), role_allow.0);
    println!("guard_deny:    {} (0x{:04x})", format_perms(guard_deny), guard_deny.0);
    println!("user_allow:    {} (0x{:04x})", format_perms(user_allow), user_allow.0);
    println!("user_deny:     {} (0x{:04x})", format_perms(user_deny), user_deny.0);
    println!("ceiling:       {} (0x{:04x})", format_perms(ceiling), ceiling.0);
    println!("effective:     {} (0x{:04x})", format_perms(effective), effective.0);
    Ok(())
}

fn format_perms(m: PermMask) -> String {
    if m.0 == 0 {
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
        .filter_map(|&(bit, name)| if m.contains(bit) { Some(name) } else { None })
        .collect::<Vec<_>>()
        .join("|")
}

fn flag_val(args: &[String], key: &str) -> Result<String, String> {
    let mut it = args.iter();
    while let Some(tok) = it.next() {
        if tok == key {
            return it
                .next()
                .cloned()
                .ok_or_else(|| format!("missing value after `{key}`"));
        }
        if let Some(rest) = tok.strip_prefix(&format!("{key}=")) {
            return Ok(rest.to_owned());
        }
    }
    Err(format!("missing required flag `{key}`"))
}

fn split_csv(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect()
}

fn usage_text() -> String {
    [
        "usage: domctl rbac <subcommand> [flags]",
        "  compile | apply",
        "  member-add | member-drop          --role <r> --principal <dom:uid>",
        "  role-grant | role-ungrant         --role <r> --scope <path> --perms <p1,p2>",
        "  role-narrow | role-unnarrow       --role <r> --scope <path> --perms <p1,p2>",
        "  role-guard-deny | role-unguard-deny --role <r> --scope <path> --perms <p1,p2>",
        "  role-include | role-uninclude     --role <r> --parent <parent_role>",
        "  user-allow | user-unallow         --principal <dom:uid> --scope <path> --perms <p1,p2>",
        "  user-deny  | user-undeny          --principal <dom:uid> --scope <path> --perms <p1,p2>",
        "  provider-enable | provider-disable --provider <roads_domain>",
        "  explain                           --principal <dom:uid> --scope <path>",
        "  batch                             (reads newline-delimited commands from stdin)",
    ]
    .join("\n")
}
```

---

## 7. Deterministic Verification Gate Suite (`tests/rbac_domctl_gates.rs`)

These six host-runnable (`cargo test -p domctl`) and `minimega` guest gates exercise every requirement from `R9-RBAC-01` Section 8:

```rust
// sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs
#![forbid(unsafe_code)]

use crypto::cert::Ed25519Verifier;
use crypto::lane::ScrubBytes;
use r9_rbac::{PermMask, RbacError};

use domctl::rbac_compile::{compile_nix_to_ir, CompileError};
use domctl::rbac_cst::{apply_mutations_lossless, ListEdit, RbacMutation, RoleAclField};
use domctl::rbac_wire::{
    decode_and_verify_rbac_policy, encode_signed_rbac_policy, Ed25519Signer, SigningParams,
};

const SAMPLE_RBAC_NIX: &str = r#"# Top-level operator header comment — MUST survive every CST edit!
{ config, lib, ... }:
{
  mesh.rbac = {
    # 64-bit group bit projections
    groups64 = {
      dev        = 0; # bit 0
      archive    = 4; # bit 4
      secops     = 5; # internal-only!
      jv_tapeout = 12;
      gpu_infer  = 13;
    };

    roles = {
      eng_base = {
        groups64 = [ "archive" "dev" ];
        acls."/n/fossil/docs" = {
          grant = [ "walk" "read" "stat" "lease_read" ];
        };
      };

      silicon_eng = {
        includes = [ "eng_base" ]; # stacked parent
        groups64 = [ "jv_tapeout" "gpu_infer" ];
        acls = {
          "/n/fossil/jv-tapeout" = {
            grant = [ "walk" "read" "write" "create" "stat" "lease_read" "lease_write" ];
          };
          "/n/fossil/jv-tapeout/frozen-gds" = {
            # child narrowing inherited write
            narrow = [ "write" "create" ];
          };
          "svc://gpu:compute" = {
            grant = [ "walk" "read" "write" "exec" "stream" ];
          };
        };
      };

      legal_freeze_hold = {
        acls."/n/fossil/jv-tapeout" = {
          guardrailDeny = [ "write" "append" "create" "remove" "wstat" "lease_write" ];
        };
      };
    };

    roadsProviders = {
      "litho-jv.roads" = {
        slot = 1;
        enabled = true;
        allowedGroups64Ceiling = [ "jv_tapeout" "gpu_infer" "archive" ];
        allowedPermCeiling = [ "walk" "read" "write" "create" "stat" "exec" "stream" ];
      };
    };

    # Active role memberships (no cert churn!)
    memberships = {
      silicon_eng = [
        "local:1001"          # larry
        "litho-jv.roads:4011" # external foundry engineer
      ];
    };
  };
}
"#;

struct TestKeyedMacEd25519;

impl Ed25519Signer for TestKeyedMacEd25519 {
    fn sign_detached(&self, sk: &ScrubBytes<32>, msg: &[u8]) -> [u8; 64] {
        let lo = crypto::DefaultAeadPrimitives.keyed_blake3(sk.expose(), b"test ed25519 lo", msg);
        let hi = crypto::DefaultAeadPrimitives.keyed_blake3(sk.expose(), b"test ed25519 hi", msg);
        let mut sig = [0u8; 64];
        sig[0..32].copy_from_slice(&lo);
        sig[32..64].copy_from_slice(&hi);
        sig
    }
}

impl Ed25519Verifier for TestKeyedMacEd25519 {
    fn verify_ed25519(&self, pk: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
        let sk = ScrubBytes::new(*pk);
        let expected = self.sign_detached(&sk, msg);
        expected == *sig
    }
}

#[test]
fn domctl_rbac_rowan_cst_mutation_preserves_nix_comments_and_roundtrips_r9rbac01() {
    let edits = vec![
        RbacMutation::RoleMembership {
            role: "legal_freeze_hold".into(),
            principal: "local:1001".into(),
            op: ListEdit::AddUnique,
        },
        RbacMutation::RoleAclPerms {
            role: "silicon_eng".into(),
            scope: "/n/fossil/jv-tapeout/sim-logs".into(),
            field: RoleAclField::Grant,
            perms: vec!["walk".into(), "read".into(), "append".into()],
            op: ListEdit::AddUnique,
        },
        RbacMutation::UserDirectAcl {
            principal: "litho-jv.roads:4011".into(),
            scope: "svc://gpu:compute".into(),
            is_deny: true,
            perms: vec!["exec".into(), "stream".into()],
            op: ListEdit::AddUnique,
        },
    ];

    let mutated_nix = apply_mutations_lossless(SAMPLE_RBAC_NIX, &edits).expect("CST splice");

    // 1. Assert every single human comment survived verbatim
    for expected_comment in [
        "# Top-level operator header comment — MUST survive every CST edit!",
        "# 64-bit group bit projections",
        "# internal-only!",
        "# stacked parent",
        "# child narrowing inherited write",
        "# Active role memberships (no cert churn!)",
        "# larry",
        "# external foundry engineer",
    ] {
        assert!(
            mutated_nix.contains(expected_comment),
            "lost comment: {expected_comment}"
        );
    }

    // 2. Compile & serialize seq=1, verify signature, precedence, and ceiling enforcement
    let crypto = crypto::DefaultAeadPrimitives;
    let ir1 = compile_nix_to_ir(&crypto, "acme.r9", &mutated_nix, None).expect("compile seq 1");
    let key = ScrubBytes::new([0x42u8; 32]);
    let pub_key = [0x42u8; 32];
    let codec = TestKeyedMacEd25519;

    let bin1 = encode_signed_rbac_policy(
        &codec,
        &key,
        &ir1,
        &SigningParams {
            issuer_kid: 1,
            flags: 0,
            policy_seq: 1,
            issued_epoch: 5,
            min_valid_epoch: 1,
        },
    )
    .expect("encode seq 1");

    let snap1 = decode_and_verify_rbac_policy(&codec, &bin1, &ir1.domain_hash, 1, |_| Some(pub_key))
        .expect("decode seq 1");

    // Larry (1001) has both `silicon_eng` and `legal_freeze_hold` -> WRITE must be stripped on `/n/fossil/jv-tapeout`
    let larry = snap1
        .principals
        .iter()
        .find(|p| p.provider_slot == 0 && p.principal_uid == 1001)
        .unwrap();
    let jv_sid = snap1
        .scopes
        .iter()
        .find(|s| s.canon_path == "/n/fossil/jv-tapeout")
        .unwrap()
        .scope_id;
    let larry_jv_perm = snap1.eval_principal_perm(larry, jv_sid);
    assert!(larry_jv_perm.contains(PermMask::WALK.union(PermMask::READ)));
    assert!(!larry_jv_perm.contains(PermMask::WRITE));

    // Federated user `litho-jv.roads:4011` has high-bit UID isolation and direct `UserDeny` on GPU exec
    let fed = snap1
        .principals
        .iter()
        .find(|p| p.provider_slot == 1 && p.principal_uid == 4011)
        .unwrap();
    assert_ne!(fed.mapped_local_uid & 0x8000_0000, 0);
    assert_eq!(fed.projected_groups64 & (1u64 << 5), 0); // `secops` bit 5 impossible!

    let gpu_sid = snap1
        .scopes
        .iter()
        .find(|s| s.canon_path == "svc://gpu:compute")
        .unwrap()
        .scope_id;
    let fed_gpu_perm = snap1.eval_principal_perm(fed, gpu_sid);
    assert!(fed_gpu_perm.contains(PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE)));
    assert!(!fed_gpu_perm.contains(PermMask::EXEC));
    assert!(!fed_gpu_perm.contains(PermMask::STREAM));

    // 3. Drop federated user from `silicon_eng` -> verify `stateless_epoch` bumps on `/n/fossil/jv-tapeout`,
    //    while `/bin` / unrelated scopes stay at epoch 1, and anti-rollback rejects seq < 2.
    let drop_edit = [RbacMutation::RoleMembership {
        role: "silicon_eng".into(),
        principal: "litho-jv.roads:4011".into(),
        op: ListEdit::Remove,
    }];
    let nix2 = apply_mutations_lossless(&mutated_nix, &drop_edit).expect("drop member");
    let ir2 = compile_nix_to_ir(&crypto, "acme.r9", &nix2, Some(&snap1)).expect("compile seq 2");

    let jv_scope_v2 = ir2
        .scopes
        .iter()
        .find(|s| s.canon_path == "/n/fossil/jv-tapeout")
        .unwrap();
    let root_scope_v2 = ir2.scopes.iter().find(|s| s.canon_path == "/").unwrap();
    assert_eq!(jv_scope_v2.stateless_epoch, 2);
    assert_eq!(root_scope_v2.stateless_epoch, 1);

    // Replay / rollback check: presenting seq=1 when min_accepted_seq=2 fails closed
    let rollback =
        decode_and_verify_rbac_policy(&codec, &bin1, &ir1.domain_hash, 2, |_| Some(pub_key));
    assert_eq!(rollback.unwrap_err(), RbacError::StalePolicySequence);
}

#[test]
fn rbac_dag_compiler_rejects_cyclic_role_includes() {
    let cyclic_nix = r#"
    {
      mesh.rbac.roles = {
        alpha = { includes = [ "gamma" ]; };
        beta  = { includes = [ "alpha" ]; };
        gamma = { includes = [ "beta" ]; };
      };
    }
    "#;
    let err = compile_nix_to_ir(&crypto::DefaultAeadPrimitives, "acme.r9", cyclic_nix, None)
        .unwrap_err();
    assert!(matches!(err, CompileError::CyclicRoleHierarchy(_)));
}
```