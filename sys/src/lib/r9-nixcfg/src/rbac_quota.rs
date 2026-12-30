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
    pub policy_seq: String,
    pub group_ceiling: NixValue,
    pub group_claims: NixValue,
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
            && nix_eq(&self.group_ceiling, &other.group_ceiling)
            && nix_eq(&self.group_claims, &other.group_claims)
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
            policy_seq: "0".to_owned(),
            group_ceiling: NixValue::List(Vec::new()),
            group_claims: NixValue::Attrs(BTreeMap::new()),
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

fn reject_retired_rbac_keys(value: &NixValue, path: &str) -> Result<(), NixCfgError> {
    match value {
        NixValue::Attrs(map) => {
            for (key, child) in map {
                let child_path = format!("{path}.{key}");
                if matches!(key.as_str(), "groups64" | "allowedGroups64Ceiling" | "claimRoleMap")
                {
                    return Err(invariant(
                        "E_RBAC_QUOTA",
                        format!(
                            "{child_path} is retired; use directory labels or canonical decimal GIDs and `groupCeiling`/`groupClaims`"
                        ),
                    ));
                }
                reject_retired_rbac_keys(&child.value, &child_path)?;
            }
        }
        NixValue::List(items) => {
            for (index, item) in items.iter().enumerate() {
                reject_retired_rbac_keys(item, &format!("{path}[{index}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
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

fn validate_canonical_uint(attr_path: &str, text: &str, allow_zero: bool) -> Result<(), NixCfgError> {
    let canonical = !text.is_empty()
        && text.len() <= 20
        && !(text.len() > 1 && text.starts_with('0'))
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && text.parse::<u64>().is_ok()
        && (allow_zero || text != "0");
    if canonical {
        Ok(())
    } else {
        let kind = if allow_zero { "unsigned decimal 0..=18446744073709551615" } else { "unsigned decimal 1..=18446744073709551615" };
        Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must be a canonical {kind} string, got '{text}'"),
        ))
    }
}

fn validate_decimal_string(
    attr_path: &str,
    value: &NixValue,
    allow_zero: bool,
) -> Result<(), NixCfgError> {
    match value {
        NixValue::Str(text) => validate_canonical_uint(attr_path, text, allow_zero),
        other => Err(invariant(
            "E_RBAC_QUOTA",
            format!(
                "{attr_path} must be a canonical unsigned decimal string, got {}",
                other.type_name()
            ),
        )),
    }
}

fn validate_group_token_text(attr_path: &str, token: &str) -> Result<(), NixCfgError> {
    if token.is_empty() {
        return Err(invariant("E_RBAC_QUOTA", format!("{attr_path} must not be empty")));
    }
    if token.bytes().all(|byte| byte.is_ascii_digit()) {
        return validate_canonical_uint(attr_path, token, true);
    }
    let valid_label = token.len() <= 27
        && token
            .bytes()
            .all(|byte| byte > b' ' && byte < 0x7f && byte != b'/' && byte != b':');
    if valid_label {
        Ok(())
    } else {
        Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} has invalid directory label '{token}'"),
        ))
    }
}

fn validate_group_token(attr_path: &str, value: &NixValue) -> Result<(), NixCfgError> {
    match value {
        NixValue::Str(token) => validate_group_token_text(attr_path, token),
        other => Err(invariant(
            "E_RBAC_QUOTA",
            format!(
                "{attr_path} must be a canonical GID or directory label string, got {}",
                other.type_name()
            ),
        )),
    }
}

fn validate_group_token_list(attr_path: &str, value: &NixValue) -> Result<(), NixCfgError> {
    let NixValue::List(items) = value else {
        return Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must be a list of group tokens, got {}", value.type_name()),
        ));
    };
    for (index, item) in items.iter().enumerate() {
        validate_group_token(&format!("{attr_path}[{index}]"), item)?;
    }
    Ok(())
}

fn validate_principal_key(attr_path: &str, key: &str) -> Result<(), NixCfgError> {
    let Some((domain, uid)) = key.split_once(':') else {
        return Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must name a principal as `<domain>:<uid>`, got '{key}'"),
        ));
    };
    if domain.is_empty() || uid.contains(':') {
        return Err(invariant(
            "E_RBAC_QUOTA",
            format!("{attr_path} must name a principal as `<domain>:<uid>`, got '{key}'"),
        ));
    }
    validate_canonical_uint(&format!("{attr_path}.uid"), uid, false)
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
        for retired in ["groups64"] {
            if fields.contains_key(retired) {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!(
                        "mesh.rbac.roles.{role}.{retired} is retired; use `groups` with directory labels or decimal GIDs"
                    ),
                ));
            }
        }
        if let Some(groups) = fields.get("groups") {
            validate_group_token_list(
                &format!("mesh.rbac.roles.{role}.groups"),
                &groups.value,
            )?;
        }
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

fn validate_group_claims(value: &NixValue, base: &str) -> Result<(), NixCfgError> {
    let Some(claims) = attrs_to_map(value) else {
        return Err(invariant("E_RBAC_QUOTA", format!("{base}.groupClaims must be an attrset")));
    };
    for (token, annotated) in &claims {
        let claim_path = format!("{base}.groupClaims.{token}");
        validate_group_token_text(&claim_path, token)?;
        let Some(claim_fields) = attrs_to_map(&annotated.value) else {
            return Err(invariant(
                "E_RBAC_QUOTA",
                format!("{claim_path} must be an attrset `{{ role = ...; required = [...]; }}`"),
            ));
        };
        for key in claim_fields.keys() {
            if key != "role" && key != "required" {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!("{claim_path}.{key} is not a group claim field"),
                ));
            }
        }
        match claim_fields.get("role") {
            Some(AnnotatedValue { value: NixValue::Str(role_name), .. })
                if !role_name.is_empty() => {}
            _ => {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!("{claim_path}.role must be a non-empty role name string"),
                ));
            }
        }
        if let Some(required) = claim_fields.get("required") {
            validate_group_token_list(&format!("{claim_path}.required"), &required.value)?;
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
            let base = format!("mesh.rbac.federation.providers.{provider}");
            for retired in ["allowedGroups64Ceiling", "claimRoleMap"] {
                if fields.contains_key(retired) {
                    return Err(invariant(
                        "E_RBAC_QUOTA",
                        format!(
                            "{base}.{retired} is retired; use `groupCeiling` / `groupClaims` with directory labels or decimal GIDs"
                        ),
                    ));
                }
            }
            if let Some(value) = fields.get("groupCeiling") {
                validate_group_token_list(&format!("{base}.groupCeiling"), &value.value)?;
            }
            if let Some(value) = fields.get("groupClaims") {
                validate_group_claims(&value.value, &base)?;
            }
            if let Some(value) = fields.get("projections") {
                match &value.value {
                    NixValue::Attrs(map) => {
                        for (origin, annotated) in map {
                            let path = format!("{base}.projections.{origin}");
                            validate_group_token_text(&path, origin)?;
                            validate_group_token(&path, &annotated.value)?;
                        }
                    }
                    NixValue::List(items) => {
                        for (index, item) in items.iter().enumerate() {
                            let path = format!("{base}.projections[{index}]");
                            let Some(map) = attrs_to_map(item) else {
                                return Err(invariant(
                                    "E_RBAC_QUOTA",
                                    format!("{path} must be an attrset with origin and serving"),
                                ));
                            };
                            match map.get("origin") {
                                Some(AnnotatedValue { value, .. }) => {
                                    validate_group_token(&format!("{path}.origin"), value)?
                                }
                                None => {
                                    return Err(invariant(
                                        "E_RBAC_QUOTA",
                                        format!("{path}.origin is required"),
                                    ));
                                }
                            }
                            match map.get("serving") {
                                Some(AnnotatedValue { value, .. }) => {
                                    validate_group_token(&format!("{path}.serving"), value)?
                                }
                                None => {
                                    return Err(invariant(
                                        "E_RBAC_QUOTA",
                                        format!("{path}.serving is required"),
                                    ));
                                }
                            }
                        }
                    }
                    other => {
                        return Err(invariant(
                            "E_RBAC_QUOTA",
                            format!("{base}.projections must be an attrset or list, got {}", other.type_name()),
                        ));
                    }
                }
            }
            if let Some(value) = fields.get("mappings") {
                let Some(mappings) = attrs_to_map(&value.value) else {
                    return Err(invariant(
                        "E_RBAC_QUOTA",
                        format!("{base}.mappings must be an attrset"),
                    ));
                };
                for (origin, annotated) in &mappings {
                    let path = format!("{base}.mappings.{origin}");
                    validate_canonical_uint(&format!("{path}.origin"), origin, true)?;
                    validate_decimal_string(&path, &annotated.value, true)?;
                }
            }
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
        validate_principal_key(&path, principal)?;
        match &annotated.value {
            NixValue::Str(_) => validate_quota_ref(&path, &annotated.value, profiles)?,
            NixValue::Attrs(fields) => {
                if let Some(value) = fields.get("quota") {
                    validate_quota_ref(&path, &value.value, profiles)?;
                }
                if let Some(value) = fields.get("mappedUid") {
                    validate_decimal_string(&format!("{path}.mappedUid"), &value.value, false)?;
                }
                if let Some(value) = fields.get("projectedGroups") {
                    validate_group_token_list(&format!("{path}.projectedGroups"), &value.value)?;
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
    reject_retired_rbac_keys(&NixValue::Attrs(rbac.clone()), "mesh.rbac")?;
    let policy_seq = match rbac.get("policySeq") {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => "0".to_owned(),
        Some(annotated) => match &annotated.value {
            NixValue::Str(text) => {
                validate_canonical_uint("mesh.rbac.policySeq", text, true)?;
                text.clone()
            }
            other => {
                return Err(invariant(
                    "E_RBAC_QUOTA",
                    format!(
                        "mesh.rbac.policySeq must be a canonical unsigned decimal string, got {}",
                        other.type_name()
                    ),
                ));
            }
        },
    };
    let group_ceiling = match rbac.get("groupCeiling") {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => NixValue::List(Vec::new()),
        Some(annotated) => annotated.value.clone(),
    };
    validate_group_token_list("mesh.rbac.groupCeiling", &group_ceiling)?;
    let group_claims = extract_attr_map(&rbac, "groupClaims")?;
    let quota_profiles = extract_attr_map(&rbac, "quotaProfiles")?;
    let roles = extract_attr_map(&rbac, "roles")?;
    let scopes = extract_attr_map(&rbac, "scopes")?;
    let federation = extract_attr_map(&rbac, "federation")?;
    let principal_overrides = extract_attr_map(&rbac, "principalOverrides")?;

    for (name, annotated) in &quota_profiles {
        validate_profile(name, &annotated.value)?;
    }
    let group_claims_value = clone_attrs_raw(&group_claims);
    let roles_value = clone_attrs_raw(&roles);
    let scopes_value = clone_attrs_raw(&scopes);
    let federation_value = clone_attrs_raw(&federation);
    let overrides_value = clone_attrs_raw(&principal_overrides);
    validate_group_claims(&group_claims_value, "mesh.rbac")?;
    validate_roles(&roles_value, &quota_profiles)?;
    validate_scopes(&scopes_value, &quota_profiles)?;
    validate_federation(&federation_value, &quota_profiles)?;
    validate_principal_overrides(&overrides_value, &quota_profiles)?;

    Ok(RbacQuotaSpec {
        policy_seq,
        group_ceiling,
        group_claims: group_claims_value,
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
            policySeq = "18446744073709551615";
            quotaProfiles.memberInteractive = {
              sustainedBps = "250M";
              burstBytes = "16M";
              maxIops = 5000;
              maxFids = 2048;
              qosClass = "member";
              elastic = true;
            };
            roles.dev = {
              groups = [ "dev" "4294967297" ];
              quota = "memberInteractive";
            };
            scopes."/dev/gpu".guardrailQuota = "memberInteractive";
            scopes."/n/venti".roleQuotas.dev = "unlimited";
            federation.providers."north.roads.r9" = {
              slot = 1;
              groupCeiling = [ "dev" "import" ];
              groupClaims = {
                import = { role = "dev"; required = [ "dev" ]; };
              };
              ceilingQuota = "memberInteractive";
            };
            federation.providers."north.roads.r9".mappings."0" = "18446744073709551615";
            principalOverrides."local:9007199254740993" = "memberInteractive";
            principalOverrides."local:18446744073709551615" = { mappedUid = "18446744073709551615"; };
          };
        "#;
        let generation = eval_with(extra).expect("valid mesh.rbac quota config");
        assert_eq!(generation.spec.rbac.policy_seq, "18446744073709551615");
        let json = generation.spec.to_canonical_json();
        assert!(json.contains("\"rbac\":{"));
        assert!(json.contains("\"policySeq\":\"18446744073709551615\""));
        assert!(json.contains("\"quotaProfiles\":{\"memberInteractive\":{"));
        assert!(json.contains("\"sustainedBps\":\"250M\""));
        assert!(json.contains("\"principalOverrides\":{\"local:18446744073709551615\":{\"mappedUid\":\"18446744073709551615\"},\"local:9007199254740993\":\"memberInteractive\"}"));
        assert!(json.contains("\"mappings\":{\"0\":\"18446744073709551615\"}"));
        assert!(json.contains("\"groupClaims\":{\"import\":{\"required\":[\"dev\"],\"role\":\"dev\"}}"));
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

        for retired in [
            r#"mesh.rbac.groups64 = { dev = 0; };"#,
            r#"mesh.rbac.roles.dev.groups64 = [ "dev" ];"#,
            r#"mesh.rbac.federation.providers."x.roads".allowedGroups64Ceiling = [ "dev" ];"#,
            r#"mesh.rbac.federation.providers."x.roads".claimRoleMap = { "16" = [ "dev" ]; };"#,
            r#"mesh.rbac.policySeq = 42;"#,
            r#"mesh.rbac.policySeq = "042";"#,
            r#"mesh.rbac.principalOverrides."local:0" = "unlimited";"#,
            r#"mesh.rbac.principalOverrides."local:01" = "unlimited";"#,
            r#"mesh.rbac.principalOverrides."local:4294967295" = { mappedUid = "0"; };"#,
            r#"mesh.rbac.federation.providers."x.roads".groupClaims.import = { role = "dev"; bogus = [ ]; };"#,
            r#"mesh.rbac.federation.providers."x.roads".groupCeiling = [ "01" ];"#,
        ] {
            let err = eval_with(retired).expect_err("retired or noncanonical RBAC config rejected");
            assert!(
                matches!(err, NixCfgError::SchemaInvariant { code: "E_RBAC_QUOTA", .. }),
                "{retired}: {err}"
            );
        }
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
