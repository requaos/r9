//! Canonical `mesh.rbac` quota schema extraction and validation.
//!
//! Uses the shared `r9_rbac::parse_quantity`/`parse_qos_class` parser and
//! preserves raw Nix values for byte-exact canonical JSON parity.

use std::collections::BTreeMap;

use r9_rbac::{parse_qos_class, parse_quantity};

use crate::error::NixCfgError;
use crate::value::{AnnotatedValue, NixValue};

pub const QUOTA_PROFILE_KEYS: &[&str] = &[
    "sustainedBps",
    "burstBytes",
    "maxIops",
    "maxFids",
    "qosClass",
    "elastic",
    "hardReject",
    "denyBulkOnCongestion",
];

#[derive(Clone, Debug)]
pub struct RbacQuotaSpec {
    pub policy_seq: u32,
    pub quota_profiles: NixValue,
    pub roles: NixValue,
    pub scopes: NixValue,
    pub federation: NixValue,
    pub principal_overrides: NixValue,
}

fn nix_eq(a: &NixValue, b: &NixValue) -> bool {
    match (a, b) {
        (NixValue::Null, NixValue::Null) => true,
        (NixValue::Bool(x), NixValue::Bool(y)) => x == y,
        (NixValue::Int(x), NixValue::Int(y)) => x == y,
        (NixValue::Str(x), NixValue::Str(y)) => x == y,
        (NixValue::Path(x), NixValue::Path(y)) => x == y,
        (NixValue::Str(x), NixValue::Path(y)) | (NixValue::Path(x), NixValue::Str(y)) => x == y,
        (NixValue::List(xs), NixValue::List(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| nix_eq(x, y))
        }
        (NixValue::Attrs(xs), NixValue::Attrs(ys)) => {
            xs.len() == ys.len()
                && xs.iter().all(|(key, x)| {
                    ys.get(key).is_some_and(|y| nix_eq(&x.value, &y.value))
                })
        }
        _ => false,
    }
}

impl PartialEq for RbacQuotaSpec {
    fn eq(&self, other: &Self) -> bool {
        self.policy_seq == other.policy_seq
            && nix_eq(&self.quota_profiles, &other.quota_profiles)
            && nix_eq(&self.roles, &other.roles)
            && nix_eq(&self.scopes, &other.scopes)
            && nix_eq(&self.federation, &other.federation)
            && nix_eq(&self.principal_overrides, &other.principal_overrides)
    }
}

impl Eq for RbacQuotaSpec {}

impl Default for RbacQuotaSpec {
    fn default() -> Self {
        Self {
            policy_seq: 0,
            quota_profiles: NixValue::Attrs(BTreeMap::new()),
            roles: NixValue::Attrs(BTreeMap::new()),
            scopes: NixValue::Attrs(BTreeMap::new()),
            federation: NixValue::Attrs(BTreeMap::new()),
            principal_overrides: NixValue::Attrs(BTreeMap::new()),
        }
    }
}

fn invariant(code: &'static str, message: impl Into<String>) -> NixCfgError {
    NixCfgError::SchemaInvariant { code, message: message.into() }
}

fn attrs_to_map(value: &NixValue) -> Option<BTreeMap<String, AnnotatedValue>> {
    match value {
        NixValue::Attrs(map) => Some(map.clone()),
        _ => None,
    }
}

fn clone_attrs_raw(map: &BTreeMap<String, AnnotatedValue>) -> NixValue {
    NixValue::Attrs(map.clone())
}

fn parse_quantity_value(
    attr_path: &str,
    value: &NixValue,
) -> Result<u64, NixCfgError> {
    match value {
        NixValue::Str(text) => parse_quantity(text).map_err(|_| {
            invariant(
                "E_RBAC_QUOTA",
                format!("{attr_path} has invalid quantity string '{text}'"),
            )
        }),
        NixValue::Int(raw) if *raw >= 0 => Ok(*raw as u64),
        NixValue::Int(raw) => Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must be a non-negative quantity, got {raw}"),
        )),
        other => Err(invariant(
            "E_RBAC_QUOTA",
            format!(
                "{attr_path} must be a quantity string or non-negative int, got {}",
                other.type_name()
            ),
        )),
    }
}

fn parse_int_range(
    attr_path: &str,
    value: &NixValue,
    max: u64,
) -> Result<u64, NixCfgError> {
    let NixValue::Int(raw) = value else {
        return Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must be an integer, got {}", value.type_name()),
        ));
    };
    if *raw < 0 || (*raw as u64) > max {
        return Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must be in 0..={max}, got {raw}"),
        ));
    }
    Ok(*raw as u64)
}

fn parse_bool(attr_path: &str, value: &NixValue) -> Result<bool, NixCfgError> {
    match value {
        NixValue::Bool(flag) => Ok(*flag),
        other => Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must be a bool, got {}", other.type_name()),
        )),
    }
}

fn parse_qos(attr_path: &str, value: &NixValue) -> Result<u8, NixCfgError> {
    match value {
        NixValue::Str(text) => parse_qos_class(text).map_err(|_| {
            invariant(
                "E_RBAC_QUOTA",
                format!("{attr_path} has invalid qos class '{text}'"),
            )
        }),
        NixValue::Int(raw) if (0..=3).contains(raw) => Ok(*raw as u8),
        NixValue::Int(raw) => Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} qos class {raw} is out of 0..=3"),
        )),
        other => Err(invariant(
            "E_RBAC_QUOTA",
            format!(
                "{attr_path} must be a symbolic qos class or 0..=3, got {}",
                other.type_name()
            ),
        )),
    }
}

fn validate_profile(name: &str, value: &NixValue) -> Result<(), NixCfgError> {
    let Some(attrs) = attrs_to_map(value) else {
        return Err(invariant(
            "E_RBAC_QUOTA",
            format!("mesh.rbac.quotaProfiles.{name} must be an attrset"),
        ));
    };
    for key in attrs.keys() {
        if !QUOTA_PROFILE_KEYS.contains(&key.as_str()) {
            return Err(invariant(
                "E_RBAC_QUOTA",
                format!("mesh.rbac.quotaProfiles.{name}.{key} is not a quota profile field"),
            ));
        }
    }
    let base = format!("mesh.rbac.quotaProfiles.{name}");
    for required in ["sustainedBps", "burstBytes", "qosClass"] {
        if !attrs.contains_key(required) {
            return Err(invariant(
                "E_RBAC_QUOTA",
                format!("{base}.{required} is required"),
            ));
        }
    }
    let sustained = &attrs["sustainedBps"].value;
    let _ = parse_quantity_value(&format!("{base}.sustainedBps"), sustained)?;
    let burst = &attrs["burstBytes"].value;
    let _ = parse_quantity_value(&format!("{base}.burstBytes"), burst)?;
    let _ = parse_qos(&format!("{base}.qosClass"), &attrs["qosClass"].value)?;
    if let Some(attr) = attrs.get("maxIops") {
        let _ = parse_int_range(&format!("{base}.maxIops"), &attr.value, u32::MAX as u64)?;
    }
    if let Some(attr) = attrs.get("maxFids") {
        let _ = parse_int_range(&format!("{base}.maxFids"), &attr.value, u16::MAX as u64)?;
    }
    for flag in ["elastic", "hardReject", "denyBulkOnCongestion"] {
        if let Some(attr) = attrs.get(flag) {
            let _ = parse_bool(&format!("{base}.{flag}"), &attr.value)?;
        }
    }
    Ok(())
}

fn validate_quota_ref(
    attr_path: &str,
    value: &NixValue,
    profiles: &BTreeMap<String, AnnotatedValue>,
) -> Result<(), NixCfgError> {
    let NixValue::Str(name) = value else {
        return Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must name a quota profile string"),
        ));
    };
    if name == "unlimited" || name == "defaultAnon" || profiles.contains_key(name) {
        Ok(())
    } else {
        Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} references unknown quota profile '{name}'"),
        ))
    }
}

fn validate_roles(
    roles: &NixValue,
    profiles: &BTreeMap<String, AnnotatedValue>,
) -> Result<(), NixCfgError> {
    let Some(role_map) = attrs_to_map(roles) else {
        return Err(invariant("E_RBAC_QUOTA", "mesh.rbac.roles must be an attrset"));
    };
    for (role, annotated) in &role_map {
        let Some(fields) = attrs_to_map(&annotated.value) else {
            return Err(invariant(
                "E_RBAC_QUOTA",
                format!("mesh.rbac.roles.{role} must be an attrset"),
            ));
        };
        if let Some(quota) = fields.get("quota") {
            validate_quota_ref(
                &format!("mesh.rbac.roles.{role}.quota"),
                &quota.value,
                profiles,
            )?;
        }
        if let Some(role_quotas) = fields.get("roleQuotas") {
            let Some(map) = attrs_to_map(&role_quotas.value) else {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!("mesh.rbac.roles.{role}.roleQuotas must be an attrset"),
                ));
            };
            for (scope, value) in &map {
                validate_quota_ref(
                    &format!("mesh.rbac.roles.{role}.roleQuotas.{scope}"),
                    &value.value,
                    profiles,
                )?;
            }
        }
    }
    Ok(())
}

fn validate_scopes(
    scopes: &NixValue,
    profiles: &BTreeMap<String, AnnotatedValue>,
) -> Result<(), NixCfgError> {
    let Some(scope_map) = attrs_to_map(scopes) else {
        return Err(invariant("E_RBAC_QUOTA", "mesh.rbac.scopes must be an attrset"));
    };
    for (scope, annotated) in &scope_map {
        let Some(fields) = attrs_to_map(&annotated.value) else {
            return Err(invariant(
                "E_RBAC_QUOTA",
                format!("mesh.rbac.scopes.{scope} must be an attrset"),
            ));
        };
        for key in ["guardrailQuota", "quota"] {
            if let Some(value) = fields.get(key) {
                validate_quota_ref(
                    &format!("mesh.rbac.scopes.{scope}.{key}"),
                    &value.value,
                    profiles,
                )?;
            }
        }
        if let Some(role_quotas) = fields.get("roleQuotas") {
            let Some(map) = attrs_to_map(&role_quotas.value) else {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!("mesh.rbac.scopes.{scope}.roleQuotas must be an attrset"),
                ));
            };
            for (role, value) in &map {
                validate_quota_ref(
                    &format!("mesh.rbac.scopes.{scope}.roleQuotas.{role}"),
                    &value.value,
                    profiles,
                )?;
            }
        }
    }
    Ok(())
}

fn validate_federation(
    federation: &NixValue,
    profiles: &BTreeMap<String, AnnotatedValue>,
) -> Result<(), NixCfgError> {
    let Some(fed_map) = attrs_to_map(federation) else {
        return Err(invariant(
            "E_RBAC_QUOTA",
            "mesh.rbac.federation must be an attrset",
        ));
    };
    if let Some(providers) = fed_map.get("providers") {
        let Some(provider_map) = attrs_to_map(&providers.value) else {
            return Err(invariant(
                "E_RBAC_QUOTA",
                "mesh.rbac.federation.providers must be an attrset",
            ));
        };
        for (provider, annotated) in &provider_map {
            let Some(fields) = attrs_to_map(&annotated.value) else {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!("mesh.rbac.federation.providers.{provider} must be an attrset"),
                ));
            };
            if let Some(value) = fields.get("ceilingQuota") {
                validate_quota_ref(
                    &format!("mesh.rbac.federation.providers.{provider}.ceilingQuota"),
                    &value.value,
                    profiles,
                )?;
            }
            if let Some(value) = fields.get("slot") {
                let slot = parse_int_range(
                    &format!("mesh.rbac.federation.providers.{provider}.slot"),
                    &value.value,
                    u16::MAX as u64,
                )?;
                if slot == 0 {
                    return Err(invariant(
                        "E_RBAC_QUOTA",
                        format!(
                            "mesh.rbac.federation.providers.{provider}.slot 0 is reserved"
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_principal_overrides(
    overrides: &NixValue,
    profiles: &BTreeMap<String, AnnotatedValue>,
) -> Result<(), NixCfgError> {
    let Some(override_map) = attrs_to_map(overrides) else {
        return Err(invariant(
            "E_RBAC_QUOTA",
            "mesh.rbac.principalOverrides must be an attrset",
        ));
    };
    for (principal, annotated) in &override_map {
        let path = format!("mesh.rbac.principalOverrides.{principal}");
        match &annotated.value {
            NixValue::Str(_) => validate_quota_ref(&path, &annotated.value, profiles)?,
            NixValue::Attrs(fields) => {
                if let Some(value) = fields.get("quota") {
                    validate_quota_ref(&path, &value.value, profiles)?;
                }
            }
            other => {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!("{path} must be a quota profile string or attrset, got {}", other.type_name()),
                ));
            }
        }
    }
    Ok(())
}

fn extract_attr_map(
    map: &BTreeMap<String, AnnotatedValue>,
    key: &str,
) -> Result<BTreeMap<String, AnnotatedValue>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(BTreeMap::new()),
        Some(AnnotatedValue { value: NixValue::Attrs(attrs), .. }) => Ok(attrs.clone()),
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: format!("mesh.rbac.{key}"),
            expected: "attrset",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

/// Extracts and validates `mesh.rbac` quota fields from the evaluated node.
pub fn extract_mesh_rbac(
    mesh: &BTreeMap<String, AnnotatedValue>,
) -> Result<RbacQuotaSpec, NixCfgError> {
    let rbac = match mesh.get("rbac") {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => BTreeMap::new(),
        Some(AnnotatedValue { value: NixValue::Attrs(map), .. }) => map.clone(),
        Some(annotated) => {
            return Err(NixCfgError::TypeMismatch {
                attr_path: "mesh.rbac".to_owned(),
                expected: "attrset",
                found: annotated.value.type_name().to_owned(),
                span: Some(annotated.span.clone()),
            });
        }
    };
    let policy_seq = match rbac.get("policySeq") {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => 0,
        Some(AnnotatedValue { value: NixValue::Int(raw), .. }) if *raw >= 0 => {
            if *raw as u64 > u32::MAX as u64 {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!("mesh.rbac.policySeq {raw} exceeds u32::MAX"),
                ));
            }
            *raw as u32
        }
        Some(annotated) => {
            return Err(invariant(
                "E_RBAC_QUOTA",
                format!(
                    "mesh.rbac.policySeq must be a non-negative u32 integer, got {}",
                    annotated.value.type_name()
                ),
            ));
        }
    };
    let quota_profiles = extract_attr_map(&rbac, "quotaProfiles")?;
    let roles = extract_attr_map(&rbac, "roles")?;
    let scopes = extract_attr_map(&rbac, "scopes")?;
    let federation = extract_attr_map(&rbac, "federation")?;
    let principal_overrides = extract_attr_map(&rbac, "principalOverrides")?;

    for (name, annotated) in &quota_profiles {
        validate_profile(name, &annotated.value)?;
    }
    let roles_value = clone_attrs_raw(&roles);
    let scopes_value = clone_attrs_raw(&scopes);
    let federation_value = clone_attrs_raw(&federation);
    let overrides_value = clone_attrs_raw(&principal_overrides);
    validate_roles(&roles_value, &quota_profiles)?;
    validate_scopes(&scopes_value, &quota_profiles)?;
    validate_federation(&federation_value, &quota_profiles)?;
    validate_principal_overrides(&overrides_value, &quota_profiles)?;

    Ok(RbacQuotaSpec {
        policy_seq,
        quota_profiles: clone_attrs_raw(&quota_profiles),
        roles: roles_value,
        scopes: scopes_value,
        federation: federation_value,
        principal_overrides: overrides_value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imports::MemoryLoader;
    use crate::evaluate_node_config;

    const BASE: &str = r#"
    { ... }:
    {
      networking = { sysname = "desk"; domain = "glenda.r9"; };
      mesh.authority = {
        enable = true;
        mode = "standalone";
        rootCaPub = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
      };
      services = {
        venti = { enable = true; arenas = [ "/dev/nvme0n1/arenas0" ]; index = [ "/dev/nvme0n1/isect0" ]; };
        fossil = { enable = true; partition = "/dev/nvme0n1/fossil"; };
        cpu.enable = true;
        gpu.enable = true;
        desktop.enable = true;
        r9sl.enable = true;
      };
      system.stateVersion = "2026.12";
    }
    "#;

    fn eval_with(extra: &str) -> Result<crate::EvaluatedGeneration, NixCfgError> {
        let mut source = BASE.replacen("{ ... }:", "{ ... }:", 1);
        // Inject the mesh.rbac block before the closing brace.
        let insert_at = source.rfind('}').expect("closing brace");
        source.insert_str(insert_at, extra);
        let mut loader = MemoryLoader::new();
        loader.insert("/cfg/r9/configuration.nix", source);
        evaluate_node_config(&loader, "/cfg/r9/configuration.nix", "x86_64")
    }

    #[test]
    fn canonical_mesh_rbac_quota_schema_parses_and_renders() {
        let extra = r#"
          mesh.rbac = {
            policySeq = 42;
            quotaProfiles.memberInteractive = {
              sustainedBps = "250M";
              burstBytes = "16M";
              maxIops = 5000;
              maxFids = 2048;
              qosClass = "member";
              elastic = true;
            };
            roles.dev.quota = "memberInteractive";
            scopes."/dev/gpu".guardrailQuota = "memberInteractive";
            scopes."/n/venti".roleQuotas.dev = "unlimited";
            federation.providers."north.roads.r9" = {
              slot = 1;
              ceilingQuota = "memberInteractive";
            };
            principalOverrides."local:1001" = "memberInteractive";
          };
        "#;
        let generation = eval_with(extra).expect("valid mesh.rbac quota config");
        assert_eq!(generation.spec.rbac.policy_seq, 42);
        let json = generation.spec.to_canonical_json();
        assert!(json.contains("\"rbac\":{"));
        assert!(json.contains("\"policySeq\":42"));
        assert!(json.contains("\"quotaProfiles\":{\"memberInteractive\":{"));
        assert!(json.contains("\"sustainedBps\":\"250M\""));
        assert!(json.contains("\"principalOverrides\":{\"local:1001\":\"memberInteractive\"}"));
    }

    #[test]
    fn malformed_quota_schema_fails_with_stable_code() {
        let overflow = r#"mesh.rbac.quotaProfiles.big = {
            sustainedBps = "999999999999999999999T";
            burstBytes = "1M";
            qosClass = "member";
          };"#;
        let err = eval_with(overflow).expect_err("overflow quantity rejected");
        assert!(matches!(err, NixCfgError::SchemaInvariant { code: "E_RBAC_QUOTA", .. }));

        let bad_qos = r#"mesh.rbac.quotaProfiles.p = {
            sustainedBps = "1M";
            burstBytes = "1K";
            qosClass = "turbo";
          };"#;
        assert!(matches!(
            eval_with(bad_qos),
            Err(NixCfgError::SchemaInvariant { code: "E_RBAC_QUOTA", .. })
        ));

        let bad_ref = r#"mesh.rbac.roles.dev.quota = "nope";"#;
        assert!(matches!(
            eval_with(bad_ref),
            Err(NixCfgError::SchemaInvariant { code: "E_RBAC_QUOTA", .. })
        ));

        let unknown_field = r#"mesh.rbac.quotaProfiles.p = {
            sustainedBps = "1M";
            burstBytes = "1K";
            qosClass = "member";
            bogus = true;
          };"#;
        assert!(matches!(
            eval_with(unknown_field),
            Err(NixCfgError::SchemaInvariant { code: "E_RBAC_QUOTA", .. })
        ));

        let reserved_slot = r#"mesh.rbac.federation.providers."x.roads".slot = 0;"#;
        assert!(matches!(
            eval_with(reserved_slot),
            Err(NixCfgError::SchemaInvariant { code: "E_RBAC_QUOTA", .. })
        ));
    }

    #[test]
    fn shared_quantity_parser_is_the_only_quantity_parser() {
        assert_eq!(r9_rbac::parse_quantity("250M"), Ok(250 * 1024 * 1024));
        assert_eq!(r9_rbac::parse_quantity("16M"), Ok(16 * 1024 * 1024));
        assert_eq!(r9_rbac::parse_quantity("256K"), Ok(256 * 1024));
        assert!(r9_rbac::parse_quantity("1.5M").is_err());
        assert_eq!(r9_rbac::parse_qos_class("scavenger"), Ok(3));
    }
}
