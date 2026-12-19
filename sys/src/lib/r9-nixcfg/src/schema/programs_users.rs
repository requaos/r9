//! Users/principals option tree and types.
use std::collections::BTreeMap;

use crate::error::NixCfgError;
use crate::value::{AnnotatedValue, NixValue};

use super::{DefaultRule, LeafType, NULL_STR, OptionNode, bool_leaf, group, int, leaf, str_leaf};

#[allow(dead_code)]
const GIT: OptionNode = group(&[
    ("enable", bool_leaf(true)),
    ("geometricFactor", int(2)),
    ("packCacheMiB", int(16)),
    ("allowFullRepack", bool_leaf(false)),
    ("defaultBranch", str_leaf("main")),
    ("userName", NULL_STR),
    ("userEmail", NULL_STR),
]);

#[allow(dead_code)]
const TOOLCHAIN: OptionNode = group(&[
    ("enable", bool_leaf(false)),
    ("rustcBackend", leaf(LeafType::Enum(&["cranelift", "llvm"]), DefaultRule::Str("cranelift"))),
    ("clangEnable", bool_leaf(false)),
    ("apexSysroot", str_leaf("/sys/lib/apex")),
    ("vendorDir", str_leaf("/sys/src/r9/vendor")),
    ("pipeProcMacros", bool_leaf(true)),
]);

#[allow(dead_code)]
pub const PROGRAMS: OptionNode = group(&[("git", GIT), ("toolchain", TOOLCHAIN)]);

#[allow(dead_code)]
pub const USER: OptionNode = group(&[
    ("home", leaf(LeafType::Str, DefaultRule::None)),
    ("groups", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("packages", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("shell", str_leaf("/bin/rc")),
    ("profile", NULL_STR),
]);

pub(super) const USERS: OptionNode = group(&[
    ("principals", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
    ("users", leaf(LeafType::Attrs, DefaultRule::EmptyAttrs)),
]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitSpec {
    pub enable: bool,
    pub geometric_factor: u32,
    pub pack_cache_mib: u32,
    pub allow_full_repack: bool,
    pub default_branch: String,
    pub user_name: Option<String>,
    pub user_email: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolchainSpec {
    pub enable: bool,
    pub rustc_backend: String,
    pub clang_enable: bool,
    pub apex_sysroot: String,
    pub vendor_dir: String,
    pub pipe_proc_macros: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramsSpec {
    pub git: GitSpec,
    pub toolchain: ToolchainSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrincipalSpec {
    pub uid: u32,
    pub groups: Vec<String>,
    pub home: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserSpec {
    pub home: String,
    pub groups: Vec<String>,
    pub packages: Vec<String>,
    pub shell: String,
    pub profile: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsersSpec {
    pub principals: BTreeMap<String, PrincipalSpec>,
    pub users: BTreeMap<String, UserSpec>,
}

pub fn default_user_home(name: &str) -> String {
    format!("/usr/{name}")
}

#[allow(dead_code)]
fn field_int(
    map: &BTreeMap<String, AnnotatedValue>,
    prefix: &str,
    key: &str,
    default: i64,
) -> Result<i64, NixCfgError> {
    match map.get(key) {
        None => Ok(default),
        Some(AnnotatedValue { value: NixValue::Int(number), .. }) => Ok(*number),
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: format!("{prefix}.{key}"),
            expected: "int",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

#[allow(dead_code)]
pub fn validate_git(git: &BTreeMap<String, AnnotatedValue>) -> Result<(), NixCfgError> {
    let geometric = field_int(git, "programs.git", "geometricFactor", 2)?;
    if !(2..=16).contains(&geometric) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_GIT_GEOMETRIC_FACTOR",
            message: format!("programs.git.geometricFactor {geometric} must be 2..16"),
        });
    }
    let cache = field_int(git, "programs.git", "packCacheMiB", 16)?;
    if !(1..=4096).contains(&cache) {
        return Err(NixCfgError::SchemaInvariant {
            code: "E_GIT_PACK_CACHE",
            message: format!("programs.git.packCacheMiB {cache} must be 1..4096"),
        });
    }
    Ok(())
}

#[allow(dead_code)]
pub fn validate_users(users: &BTreeMap<String, AnnotatedValue>) -> Result<(), NixCfgError> {
    for (name, annotated) in users {
        let NixValue::Attrs(user) = &annotated.value else {
            return Err(NixCfgError::TypeMismatch {
                attr_path: format!("users.users.{name}"),
                expected: "attrset",
                found: annotated.value.type_name().to_owned(),
                span: Some(annotated.span.clone()),
            });
        };
        let Some(packages) = user.get("packages") else { continue };
        let NixValue::List(items) = &packages.value else {
            return Err(NixCfgError::TypeMismatch {
                attr_path: format!("users.users.{name}.packages"),
                expected: "list of strings",
                found: packages.value.type_name().to_owned(),
                span: Some(packages.span.clone()),
            });
        };
        for item in items {
            let NixValue::Str(package) = item else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("users.users.{name}.packages"),
                    expected: "list of strings",
                    found: item.type_name().to_owned(),
                    span: Some(packages.span.clone()),
                });
            };
            if !crate::pkgs::has_package(package) {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_UNKNOWN_PKG",
                    message: format!(
                        "users.users.{name}.packages entry '{package}' not found in r9pkgs catalog"
                    ),
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use crate::imports::{MemoryLoader, StdFsLoader};
    use crate::merge::ModuleFixpoint;
    use crate::value::{AnnotatedValue, NixValue};

    use super::*;

    const ENTRY: &str = "/cfg/r9/configuration.nix";

    fn repo_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(4).expect("repo root").to_path_buf()
    }

    fn fixture_root(name: &str) -> BTreeMap<String, AnnotatedValue> {
        let path = repo_root().join("gates/nixcfg/fixtures").join(name);
        let mut fixpoint = ModuleFixpoint::load_closure(
            &StdFsLoader,
            path.to_str().expect("fixture path"),
            "x86_64",
        )
        .expect("load fixture");
        match fixpoint.evaluate_all().expect("evaluate fixture") {
            NixValue::Attrs(map) => map,
            other => panic!("expected attrset, got {other:?}"),
        }
    }

    fn submap<'a>(
        map: &'a BTreeMap<String, AnnotatedValue>,
        key: &str,
    ) -> &'a BTreeMap<String, AnnotatedValue> {
        match &map.get(key).unwrap_or_else(|| panic!("missing {key}")).value {
            NixValue::Attrs(child) => child,
            other => panic!("expected attrset at {key}, got {other:?}"),
        }
    }

    fn memory_root(body: &str) -> BTreeMap<String, AnnotatedValue> {
        let mut loader = MemoryLoader::new();
        loader.insert(
            ENTRY,
            format!(
                r#"
                {{ ... }}:
                {{
                  networking = {{ sysname = "node"; domain = "glenda.r9"; }};
                  mesh.authority = {{ enable = true; mode = "standalone"; }};
                  system.stateVersion = "2026.12";
                  {body}
                }}
                "#
            ),
        );
        let mut fixpoint = ModuleFixpoint::load_closure(&loader, ENTRY, "x86_64").expect("load");
        match fixpoint.evaluate_all().expect("evaluate") {
            NixValue::Attrs(map) => map,
            other => panic!("expected attrset, got {other:?}"),
        }
    }

    fn child<'a>(node: &'a OptionNode, name: &str) -> &'a OptionNode {
        &node
            .children
            .iter()
            .find(|(key, _)| *key == name)
            .unwrap_or_else(|| panic!("missing child {name}"))
            .1
    }

    #[test]
    fn program_and_user_option_defaults_match_contract() {
        let git = child(&PROGRAMS, "git");
        assert_eq!(child(git, "enable").default, DefaultRule::Bool(true));
        assert_eq!(child(git, "geometricFactor").default, DefaultRule::Int(2));
        assert_eq!(child(git, "packCacheMiB").default, DefaultRule::Int(16));
        assert_eq!(child(git, "allowFullRepack").default, DefaultRule::Bool(false));
        assert_eq!(child(git, "defaultBranch").default, DefaultRule::Str("main"));
        assert_eq!(child(git, "userName").default, DefaultRule::Null);
        assert_eq!(child(git, "userEmail").default, DefaultRule::Null);

        let toolchain = child(&PROGRAMS, "toolchain");
        assert_eq!(child(toolchain, "enable").default, DefaultRule::Bool(false));
        assert_eq!(child(toolchain, "rustcBackend").default, DefaultRule::Str("cranelift"));
        assert_eq!(child(toolchain, "clangEnable").default, DefaultRule::Bool(false));
        assert_eq!(child(toolchain, "apexSysroot").default, DefaultRule::Str("/sys/lib/apex"));
        assert_eq!(child(toolchain, "vendorDir").default, DefaultRule::Str("/sys/src/r9/vendor"));
        assert_eq!(child(toolchain, "pipeProcMacros").default, DefaultRule::Bool(true));

        assert_eq!(child(&USER, "home").default, DefaultRule::None);
        assert_eq!(child(&USER, "groups").default, DefaultRule::List(&[]));
        assert_eq!(child(&USER, "packages").default, DefaultRule::List(&[]));
        assert_eq!(child(&USER, "shell").default, DefaultRule::Str("/bin/rc"));
        assert_eq!(child(&USER, "profile").default, DefaultRule::Null);
        assert_eq!(default_user_home("glenda"), "/usr/glenda");

        assert!(USERS.children.iter().any(|(name, _)| *name == "users"));
    }

    #[test]
    fn valid_git_toolchain_users_fixture_evaluates_and_validates() {
        let path = repo_root().join("gates/nixcfg/fixtures/valid-git-toolchain-users.nix");
        crate::evaluate_node_config(&StdFsLoader, path.to_str().expect("fixture path"), "x86_64")
            .expect("valid fixture");
        let root = fixture_root("valid-git-toolchain-users.nix");
        let git = submap(submap(&root, "programs"), "git");
        validate_git(git).expect("valid git");
        let users = submap(submap(&root, "users"), "users");
        validate_users(users).expect("valid users");
    }

    #[test]
    fn invalid_git_geometric_fixture_reports_documented_code() {
        let root = fixture_root("invalid-git-geometric.nix");
        let git = submap(submap(&root, "programs"), "git");
        let err = validate_git(git).expect_err("invalid geometricFactor must fail");
        assert_eq!(err.schema_code(), Some("E_GIT_GEOMETRIC_FACTOR"), "{err}");

        let root = memory_root("programs.git.geometricFactor = 1;");
        let git = submap(submap(&root, "programs"), "git");
        let err = validate_git(git).expect_err("geometricFactor below 2 must fail");
        assert_eq!(err.schema_code(), Some("E_GIT_GEOMETRIC_FACTOR"), "{err}");
    }

    #[test]
    fn git_pack_cache_range_is_checked() {
        let root = memory_root("programs.git.packCacheMiB = 4097;");
        let git = submap(submap(&root, "programs"), "git");
        let err = validate_git(git).expect_err("packCacheMiB above 4096 must fail");
        assert_eq!(err.schema_code(), Some("E_GIT_PACK_CACHE"), "{err}");

        let root = memory_root("programs.git.packCacheMiB = 0;");
        let git = submap(submap(&root, "programs"), "git");
        let err = validate_git(git).expect_err("packCacheMiB below 1 must fail");
        assert_eq!(err.schema_code(), Some("E_GIT_PACK_CACHE"), "{err}");
    }

    #[test]
    fn toolchain_autowire_fixtures_project_backend_and_clang_packages() {
        let fixture = repo_root().join("gates/nixcfg/fixtures/valid-toolchain-cranelift.nix");
        let cranelift = crate::evaluate_node_config(
            &StdFsLoader,
            fixture.to_str().expect("fixture path"),
            "x86_64",
        )
        .expect("cranelift fixture");
        for wanted in ["rustc", "rust-lld", "r9-build"] {
            assert!(
                cranelift.spec.environment.system_packages.contains(&wanted.to_owned()),
                "missing {wanted}"
            );
        }
        for absent in ["rustc-llvm", "cargo", "clang", "apex-sysroot"] {
            assert!(
                !cranelift.spec.environment.system_packages.contains(&absent.to_owned()),
                "unexpected {absent}"
            );
        }

        let fixture = repo_root().join("gates/nixcfg/fixtures/valid-toolchain-llvm-clang.nix");
        let llvm = crate::evaluate_node_config(
            &StdFsLoader,
            fixture.to_str().expect("fixture path"),
            "aarch64",
        )
        .expect("llvm clang fixture");
        for wanted in ["rustc-llvm", "rust-lld", "cargo", "clang", "apex-sysroot"] {
            assert!(
                llvm.spec.environment.system_packages.contains(&wanted.to_owned()),
                "missing {wanted}"
            );
        }
        for absent in ["rustc", "r9-build"] {
            assert!(
                !llvm.spec.environment.system_packages.contains(&absent.to_owned()),
                "unexpected {absent}"
            );
        }
        let emitted = crate::emit_configuration_nix(&llvm.spec);
        assert!(!emitted.contains("environment.systemPackages"), "{emitted}");
    }

    #[test]
    fn invalid_user_pkg_fixture_reports_documented_code() {
        let root = fixture_root("invalid-user-pkg.nix");
        let users = submap(submap(&root, "users"), "users");
        let err = validate_users(users).expect_err("unknown user package must fail");
        assert_eq!(err.schema_code(), Some("E_UNKNOWN_PKG"), "{err}");
    }
}
