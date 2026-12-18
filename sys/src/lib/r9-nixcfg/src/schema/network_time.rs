//! Networking and environment option trees and types.
#![allow(dead_code)]
use std::collections::BTreeMap;

use super::{DefaultRule, LeafType, OptionNode, group, leaf};
use crate::error::NixCfgError;

pub(super) const ENVIRONMENT: OptionNode = group(&[
    ("systemPackages", leaf(LeafType::ListOfStr, DefaultRule::SystemPackages)),
    ("sourceTrees", leaf(LeafType::ListOfStr, DefaultRule::SourceTrees)),
    ("variables", leaf(LeafType::AttrsOfStr, DefaultRule::EmptyAttrs)),
    ("namespace", group(&[("extraBinds", leaf(LeafType::ListOfStr, DefaultRule::List(&[])))])),
]);

pub(super) const NETWORKING: OptionNode = group(&[
    ("sysname", leaf(LeafType::Str, DefaultRule::None)),
    ("domain", leaf(LeafType::Str, DefaultRule::None)),
    ("interfaces", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("requireNoLegacy", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("nameservers", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("dhcp", group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))])),
    ("ipv6", group(&[("slaac", leaf(LeafType::Bool, DefaultRule::Bool(true)))])),
    ("ndb", group(&[("extraLines", leaf(LeafType::ListOfStr, DefaultRule::List(&[])))])),
]);

#[allow(dead_code)]
pub(super) const TIME: OptionNode = group(&[
    ("timeZone", leaf(LeafType::Str, DefaultRule::Str("UTC"))),
    (
        "ntp",
        group(&[
            ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
            ("servers", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
        ]),
    ),
]);

fn is_control_byte(byte: u8) -> bool {
    byte < 0x20 || byte == 0x7f
}

pub(super) fn validate_timezone(time_zone: &str) -> Result<(), NixCfgError> {
    if time_zone.is_empty() || time_zone.contains("..") || time_zone.bytes().any(is_control_byte) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_INVALID_TIMEZONE",
            message: format!(
                "time.timeZone '{time_zone}' must be non-empty without '..' or control bytes"
            ),
        });
    }
    Ok(())
}

pub(super) fn validate_env_var_name(name: &str) -> Result<(), NixCfgError> {
    if name.is_empty() || name.contains('/') || name.contains('\0') {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_ENV_VAR_NAME",
            message: format!(
                "environment.variables key '{name}' must be non-empty without '/' or NUL"
            ),
        });
    }
    Ok(())
}

pub(super) fn validate_namespace_line(line: &str) -> Result<(), NixCfgError> {
    if line.bytes().any(is_control_byte) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_NAMESPACE_LINE",
            message: "environment.namespace.extraBinds entries must not contain control characters or newlines".to_owned(),
        });
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentSpec {
    pub system_packages: Vec<String>,
    pub source_trees: Vec<String>,
    pub variables: BTreeMap<String, String>,
    pub namespace_extra_binds: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ipv4Config {
    Mode(String),
    Cidr { address: String, gateway: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkInterfaceSpec {
    pub mac: Option<String>,
    pub ipv4: Ipv4Config,
    pub ipv6_link_local: bool,
    pub mesh_role: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::NixCfgError;
    use crate::imports::StdFsLoader;
    use crate::merge::ModuleFixpoint;
    use crate::schema::{DefaultRule, LeafType, OptionKind, default_rule, leaf_type};
    use crate::value::NixValue;
    use std::path::Path;

    fn path(segments: &[&str]) -> Vec<String> {
        segments.iter().map(|segment| (*segment).to_owned()).collect()
    }

    fn eval_fixture(name: &str, arch: &str) -> NixValue {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).expect("repo root");
        let fixture = root.join("gates/nixcfg/fixtures").join(name);
        let loader = StdFsLoader;
        let mut fixpoint =
            ModuleFixpoint::load_closure(&loader, fixture.to_str().expect("fixture path"), arch)
                .expect("load fixture closure");
        fixpoint.evaluate_all().expect("evaluate fixture")
    }

    fn at<'a>(root: &'a NixValue, segments: &[&str]) -> &'a NixValue {
        let mut value = root;
        for segment in segments {
            let NixValue::Attrs(map) = value else {
                panic!("expected attrset before '{segment}'");
            };
            value = &map.get(*segment).unwrap_or_else(|| panic!("missing '{segment}'")).value;
        }
        value
    }

    fn child<'a>(node: &'a OptionNode, name: &str) -> &'a OptionNode {
        &node
            .children
            .iter()
            .find(|(key, _)| *key == name)
            .unwrap_or_else(|| panic!("missing {name}"))
            .1
    }

    fn expect_code(err: NixCfgError, code: &'static str) {
        match err {
            NixCfgError::SchemaInvariant { code: actual, .. } => assert_eq!(actual, code),
            other => panic!("expected [{code}], got {other:?}"),
        }
    }

    #[test]
    fn networking_time_and_environment_options_are_declared() {
        assert_eq!(
            default_rule(&path(&["environment", "variables"])),
            Some(DefaultRule::EmptyAttrs)
        );
        assert_eq!(
            leaf_type(&path(&["environment", "namespace", "extraBinds"])),
            Some(LeafType::ListOfStr)
        );
        assert_eq!(
            default_rule(&path(&["environment", "namespace", "extraBinds"])),
            Some(DefaultRule::List(&[]))
        );
        assert_eq!(
            default_rule(&path(&["networking", "nameservers"])),
            Some(DefaultRule::List(&[]))
        );
        assert_eq!(
            default_rule(&path(&["networking", "dhcp", "enable"])),
            Some(DefaultRule::Bool(false))
        );
        assert_eq!(
            default_rule(&path(&["networking", "ipv6", "slaac"])),
            Some(DefaultRule::Bool(true))
        );
        assert_eq!(
            default_rule(&path(&["networking", "ndb", "extraLines"])),
            Some(DefaultRule::List(&[]))
        );

        let time_zone = child(&TIME, "timeZone");
        assert_eq!(time_zone.kind, OptionKind::Leaf(LeafType::Str));
        assert_eq!(time_zone.default, DefaultRule::Str("UTC"));
        let ntp = child(&TIME, "ntp");
        assert_eq!(child(ntp, "enable").default, DefaultRule::Bool(true));
        assert_eq!(child(ntp, "servers").default, DefaultRule::List(&[]));
    }

    #[test]
    fn time_env_validation_codes_are_reported() {
        assert!(validate_timezone("UTC").is_ok());
        assert!(validate_timezone("America/New_York").is_ok());
        expect_code(validate_timezone("").unwrap_err(), "E_INVALID_TIMEZONE");
        expect_code(validate_timezone("Etc/../UTC").unwrap_err(), "E_INVALID_TIMEZONE");
        expect_code(validate_timezone("UTC\n").unwrap_err(), "E_INVALID_TIMEZONE");
        expect_code(validate_timezone("UTC\u{1}").unwrap_err(), "E_INVALID_TIMEZONE");

        assert!(validate_env_var_name("PATH").is_ok());
        assert!(validate_env_var_name("R9_PROFILE").is_ok());
        expect_code(validate_env_var_name("").unwrap_err(), "E_ENV_VAR_NAME");
        expect_code(validate_env_var_name("BAD/NAME").unwrap_err(), "E_ENV_VAR_NAME");
        expect_code(validate_env_var_name("BAD\0NAME").unwrap_err(), "E_ENV_VAR_NAME");

        assert!(validate_namespace_line("bind -b /usr /n/usr").is_ok());
        expect_code(
            validate_namespace_line("bind\n-b /usr /n/usr").unwrap_err(),
            "E_NAMESPACE_LINE",
        );
        expect_code(
            validate_namespace_line("bind\t-b /usr /n/usr").unwrap_err(),
            "E_NAMESPACE_LINE",
        );
        expect_code(validate_namespace_line("bind\u{7f}").unwrap_err(), "E_NAMESPACE_LINE");
    }

    #[test]
    fn fixtures_match_network_time_validators() {
        let valid = eval_fixture("valid-net-time-env.nix", "aarch64");
        let NixValue::Str(time_zone) = at(&valid, &["time", "timeZone"]) else {
            panic!("time.timeZone must be a string");
        };
        validate_timezone(time_zone).expect("valid timezone");
        let NixValue::Attrs(variables) = at(&valid, &["environment", "variables"]) else {
            panic!("environment.variables must be an attrset");
        };
        for key in variables.keys() {
            validate_env_var_name(key).expect("valid env var name");
        }
        let NixValue::List(binds) = at(&valid, &["environment", "namespace", "extraBinds"]) else {
            panic!("environment.namespace.extraBinds must be a list");
        };
        for line in binds {
            let NixValue::Str(line) = line else {
                panic!("namespace line must be a string");
            };
            validate_namespace_line(line).expect("valid namespace line");
        }

        let bad = eval_fixture("invalid-env-var-name.nix", "x86_64");
        let NixValue::Attrs(variables) = at(&bad, &["environment", "variables"]) else {
            panic!("environment.variables must be an attrset");
        };
        let bad_key = variables
            .keys()
            .find(|key| validate_env_var_name(key).is_err())
            .expect("fixture must contain an invalid variable name");
        expect_code(validate_env_var_name(bad_key).unwrap_err(), "E_ENV_VAR_NAME");
    }
}
