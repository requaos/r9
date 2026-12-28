//! Users/principals, programs.rc and programs.starship option trees and types.
use std::collections::BTreeMap;

use crate::error::NixCfgError;
use crate::value::{AnnotatedValue, NixValue};

use super::{
    DefaultRule, LeafType, NULL_STR, OptionNode, bool_leaf, get_submap, group, int, json_object,
    json_opt_str, json_str, json_str_list, leaf, opt_bool, opt_str, opt_str_list, str_leaf,
};

#[allow(dead_code)]
pub const RC_COLOR_ROLES: &[&str] = &[
    "commandValid",
    "commandInvalid",
    "keyword",
    "variable",
    "string",
    "operator",
    "redirect",
    "comment",
    "error",
    "suggestion",
    "menuSelectedBg",
    "menuSelectedFg",
];

pub const STARSHIP_PRESETS: &[&str] = &[
    "nerd-font-symbols",
    "pastel-powerline",
    "tokyo-night",
    "gruvbox-rainbow",
    "plain-text-symbols",
    "pure-preset",
    "plan9-r9",
];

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

const RC_SYNTAX_HIGHLIGHT_COLORS: OptionNode = group(&[
    ("commandValid", NULL_STR),
    ("commandInvalid", NULL_STR),
    ("keyword", NULL_STR),
    ("variable", NULL_STR),
    ("string", NULL_STR),
    ("operator", NULL_STR),
    ("redirect", NULL_STR),
    ("comment", NULL_STR),
    ("error", NULL_STR),
    ("suggestion", NULL_STR),
    ("menuSelectedBg", NULL_STR),
    ("menuSelectedFg", NULL_STR),
]);

const RC_SYNTAX_HIGHLIGHT: OptionNode = group(&[
    ("enable", bool_leaf(true)),
    ("colors", RC_SYNTAX_HIGHLIGHT_COLORS),
]);

const RC_COMPLETIONS: OptionNode = group(&[
    ("enable", bool_leaf(true)),
    ("menu", bool_leaf(true)),
    ("dirs", leaf(LeafType::ListOfStr, DefaultRule::List(&["/lib/rc/completions"]))),
]);

const RC_AUTOSUGGEST: OptionNode = group(&[
    ("enable", bool_leaf(true)),
    ("sources", leaf(LeafType::ListOfStr, DefaultRule::List(&["history", "completion"]))),
]);

const RC_HISTORY: OptionNode = group(&[
    ("enable", bool_leaf(true)),
    ("path", NULL_STR),
    ("maxEntries", int(10000)),
    ("ignoreDuplicates", bool_leaf(true)),
    ("ignoreSpace", bool_leaf(true)),
]);

const RC: OptionNode = group(&[
    ("enable", bool_leaf(true)),
    ("lineEditor", leaf(LeafType::Enum(&["auto", "raw", "cooked"]), DefaultRule::Str("auto"))),
    ("trueColor", bool_leaf(true)),
    ("syntaxHighlight", RC_SYNTAX_HIGHLIGHT),
    ("completions", RC_COMPLETIONS),
    ("autosuggest", RC_AUTOSUGGEST),
    ("history", RC_HISTORY),
]);

const STARSHIP_CHARACTER: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("successSymbol", NULL_STR),
    ("errorSymbol", NULL_STR),
]);

const STARSHIP_DIRECTORY: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("style", NULL_STR),
    ("truncationLength", int(3)),
    ("truncationSymbol", NULL_STR),
    ("truncateToRepo", bool_leaf(true)),
    ("readOnly", bool_leaf(false)),
    ("readOnlyStyle", NULL_STR),
    ("homeSymbol", NULL_STR),
    ("substitutions", leaf(LeafType::AttrsOfStr, DefaultRule::EmptyAttrs)),
]);

const STARSHIP_GIT_BRANCH: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("symbol", NULL_STR),
    ("style", NULL_STR),
    ("truncationLength", int(0)),
    ("onlyAttached", bool_leaf(false)),
]);

const STARSHIP_GIT_STATUS: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("style", NULL_STR),
    ("conflicted", NULL_STR),
    ("ahead", NULL_STR),
    ("behind", NULL_STR),
    ("diverged", NULL_STR),
    ("untracked", NULL_STR),
    ("stashed", NULL_STR),
    ("modified", NULL_STR),
    ("staged", NULL_STR),
    ("renamed", NULL_STR),
    ("deleted", NULL_STR),
]);

const STARSHIP_USERNAME: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("showAlways", bool_leaf(false)),
    ("format", NULL_STR),
    ("styleUser", NULL_STR),
    ("styleRoot", NULL_STR),
]);

const STARSHIP_HOSTNAME: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("sshOnly", bool_leaf(true)),
    ("format", NULL_STR),
    ("style", NULL_STR),
    ("trimAt", int(0)),
]);

const STARSHIP_CMD_DURATION: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("minTime", int(2000)),
    ("format", NULL_STR),
    ("style", NULL_STR),
    ("showMilliseconds", bool_leaf(false)),
]);

const STARSHIP_STATUS: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("symbol", NULL_STR),
    ("style", NULL_STR),
    ("mapSymbol", bool_leaf(false)),
]);

const STARSHIP_TIME: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("style", NULL_STR),
    ("timeFormat", NULL_STR),
    ("use12hr", bool_leaf(false)),
]);

const STARSHIP_JOBS: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("symbol", NULL_STR),
    ("style", NULL_STR),
    ("threshold", int(1)),
]);

const STARSHIP_RUST: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("symbol", NULL_STR),
    ("style", NULL_STR),
    ("detectExtensions", leaf(LeafType::ListOfStr, DefaultRule::List(&["rs"]))),
    ("detectFiles", leaf(LeafType::ListOfStr, DefaultRule::List(&["Cargo.toml"]))),
]);

const STARSHIP_NIX_SHELL: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("symbol", NULL_STR),
    ("style", NULL_STR),
    ("impureMsg", NULL_STR),
    ("pureMsg", NULL_STR),
]);

const STARSHIP_MEMORY_USAGE: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("threshold", int(75)),
    ("format", NULL_STR),
    ("symbol", NULL_STR),
    ("style", NULL_STR),
]);

const STARSHIP_R9_MESH: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("symbol", NULL_STR),
    ("style", NULL_STR),
]);

const STARSHIP_R9_GENERATION: OptionNode = group(&[
    ("disabled", bool_leaf(false)),
    ("format", NULL_STR),
    ("symbol", NULL_STR),
    ("style", NULL_STR),
]);

const STARSHIP_MODULES: OptionNode = group(&[
    ("character", STARSHIP_CHARACTER),
    ("directory", STARSHIP_DIRECTORY),
    ("gitBranch", STARSHIP_GIT_BRANCH),
    ("gitStatus", STARSHIP_GIT_STATUS),
    ("username", STARSHIP_USERNAME),
    ("hostname", STARSHIP_HOSTNAME),
    ("cmdDuration", STARSHIP_CMD_DURATION),
    ("status", STARSHIP_STATUS),
    ("time", STARSHIP_TIME),
    ("jobs", STARSHIP_JOBS),
    ("rust", STARSHIP_RUST),
    ("nixShell", STARSHIP_NIX_SHELL),
    ("memoryUsage", STARSHIP_MEMORY_USAGE),
    ("r9Mesh", STARSHIP_R9_MESH),
    ("r9Generation", STARSHIP_R9_GENERATION),
]);

const STARSHIP_SETTINGS: OptionNode = group(&[
    ("format", NULL_STR),
    ("rightFormat", NULL_STR),
    ("addNewline", bool_leaf(true)),
    ("commandTimeoutMs", int(500)),
    ("palette", NULL_STR),
    ("palettes", leaf(LeafType::AttrsOfAttrs, DefaultRule::EmptyAttrs)),
    ("modules", STARSHIP_MODULES),
    ("envVar", leaf(LeafType::AttrsOfAttrs, DefaultRule::EmptyAttrs)),
    ("custom", leaf(LeafType::AttrsOfAttrs, DefaultRule::EmptyAttrs)),
]);

/// GFX-05's program (plan 14-02's T7): a package alone, no unit.
const GFX05: OptionNode = group(&[("enable", bool_leaf(false))]);

const STARSHIP: OptionNode = group(&[
    ("enable", bool_leaf(false)),
    ("mode", leaf(LeafType::Enum(&["daemon", "oneshot"]), DefaultRule::Str("daemon"))),
    ("preset", NULL_STR),
    ("configPath", NULL_STR),
    ("extraToml", NULL_STR),
    ("settings", STARSHIP_SETTINGS),
]);

#[allow(dead_code)]
pub const PROGRAMS: OptionNode = group(&[
    ("git", GIT),
    ("toolchain", TOOLCHAIN),
    ("rc", RC),
    ("starship", STARSHIP),
    ("gfx05", GFX05),
]);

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

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RcColorsSpec {
    pub command_valid: Option<String>,
    pub command_invalid: Option<String>,
    pub keyword: Option<String>,
    pub variable: Option<String>,
    pub string: Option<String>,
    pub operator: Option<String>,
    pub redirect: Option<String>,
    pub comment: Option<String>,
    pub error: Option<String>,
    pub suggestion: Option<String>,
    pub menu_selected_bg: Option<String>,
    pub menu_selected_fg: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RcSyntaxHighlightSpec {
    pub enable: bool,
    pub colors: RcColorsSpec,
}

impl Default for RcSyntaxHighlightSpec {
    fn default() -> Self {
        Self { enable: true, colors: RcColorsSpec::default() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RcCompletionsSpec {
    pub enable: bool,
    pub menu: bool,
    pub dirs: Vec<String>,
}

impl Default for RcCompletionsSpec {
    fn default() -> Self {
        Self {
            enable: true,
            menu: true,
            dirs: vec!["/lib/rc/completions".to_owned()],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RcAutosuggestSpec {
    pub enable: bool,
    pub sources: Vec<String>,
}

impl Default for RcAutosuggestSpec {
    fn default() -> Self {
        Self {
            enable: true,
            sources: vec!["history".to_owned(), "completion".to_owned()],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RcHistorySpec {
    pub enable: bool,
    pub path: Option<String>,
    pub max_entries: i64,
    pub ignore_duplicates: bool,
    pub ignore_space: bool,
}

impl Default for RcHistorySpec {
    fn default() -> Self {
        Self {
            enable: true,
            path: None,
            max_entries: 10000,
            ignore_duplicates: true,
            ignore_space: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RcSpec {
    pub enable: bool,
    pub line_editor: String,
    pub true_color: bool,
    pub syntax_highlight: RcSyntaxHighlightSpec,
    pub completions: RcCompletionsSpec,
    pub autosuggest: RcAutosuggestSpec,
    pub history: RcHistorySpec,
}

impl Default for RcSpec {
    fn default() -> Self {
        Self {
            enable: true,
            line_editor: "auto".to_owned(),
            true_color: true,
            syntax_highlight: RcSyntaxHighlightSpec::default(),
            completions: RcCompletionsSpec::default(),
            autosuggest: RcAutosuggestSpec::default(),
            history: RcHistorySpec::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CharacterModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub success_symbol: Option<String>,
    pub error_symbol: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub style: Option<String>,
    pub truncation_length: i64,
    pub truncation_symbol: Option<String>,
    pub truncate_to_repo: bool,
    pub read_only: bool,
    pub read_only_style: Option<String>,
    pub home_symbol: Option<String>,
    pub substitutions: BTreeMap<String, String>,
}

impl Default for DirectoryModuleSpec {
    fn default() -> Self {
        Self {
            disabled: false,
            format: None,
            style: None,
            truncation_length: 3,
            truncation_symbol: None,
            truncate_to_repo: true,
            read_only: false,
            read_only_style: None,
            home_symbol: None,
            substitutions: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct GitBranchModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub symbol: Option<String>,
    pub style: Option<String>,
    pub truncation_length: i64,
    pub only_attached: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct GitStatusModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub style: Option<String>,
    pub conflicted: Option<String>,
    pub ahead: Option<String>,
    pub behind: Option<String>,
    pub diverged: Option<String>,
    pub untracked: Option<String>,
    pub stashed: Option<String>,
    pub modified: Option<String>,
    pub staged: Option<String>,
    pub renamed: Option<String>,
    pub deleted: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct UsernameModuleSpec {
    pub disabled: bool,
    pub show_always: bool,
    pub format: Option<String>,
    pub style_user: Option<String>,
    pub style_root: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostnameModuleSpec {
    pub disabled: bool,
    pub ssh_only: bool,
    pub format: Option<String>,
    pub style: Option<String>,
    pub trim_at: i64,
}

impl Default for HostnameModuleSpec {
    fn default() -> Self {
        Self { disabled: false, ssh_only: true, format: None, style: None, trim_at: 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CmdDurationModuleSpec {
    pub disabled: bool,
    pub min_time: i64,
    pub format: Option<String>,
    pub style: Option<String>,
    pub show_milliseconds: bool,
}

impl Default for CmdDurationModuleSpec {
    fn default() -> Self {
        Self {
            disabled: false,
            min_time: 2000,
            format: None,
            style: None,
            show_milliseconds: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct StatusModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub symbol: Option<String>,
    pub style: Option<String>,
    pub map_symbol: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TimeModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub style: Option<String>,
    pub time_format: Option<String>,
    pub use_12hr: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobsModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub symbol: Option<String>,
    pub style: Option<String>,
    pub threshold: i64,
}

impl Default for JobsModuleSpec {
    fn default() -> Self {
        Self { disabled: false, format: None, symbol: None, style: None, threshold: 1 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RustModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub symbol: Option<String>,
    pub style: Option<String>,
    pub detect_extensions: Vec<String>,
    pub detect_files: Vec<String>,
}

impl Default for RustModuleSpec {
    fn default() -> Self {
        Self {
            disabled: false,
            format: None,
            symbol: None,
            style: None,
            detect_extensions: vec!["rs".to_owned()],
            detect_files: vec!["Cargo.toml".to_owned()],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct NixShellModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub symbol: Option<String>,
    pub style: Option<String>,
    pub impure_msg: Option<String>,
    pub pure_msg: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryUsageModuleSpec {
    pub disabled: bool,
    pub threshold: i64,
    pub format: Option<String>,
    pub symbol: Option<String>,
    pub style: Option<String>,
}

impl Default for MemoryUsageModuleSpec {
    fn default() -> Self {
        Self { disabled: false, threshold: 75, format: None, symbol: None, style: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct R9MeshModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub symbol: Option<String>,
    pub style: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct R9GenerationModuleSpec {
    pub disabled: bool,
    pub format: Option<String>,
    pub symbol: Option<String>,
    pub style: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct StarshipModulesSpec {
    pub character: CharacterModuleSpec,
    pub directory: DirectoryModuleSpec,
    pub git_branch: GitBranchModuleSpec,
    pub git_status: GitStatusModuleSpec,
    pub username: UsernameModuleSpec,
    pub hostname: HostnameModuleSpec,
    pub cmd_duration: CmdDurationModuleSpec,
    pub status: StatusModuleSpec,
    pub time: TimeModuleSpec,
    pub jobs: JobsModuleSpec,
    pub rust: RustModuleSpec,
    pub nix_shell: NixShellModuleSpec,
    pub memory_usage: MemoryUsageModuleSpec,
    pub r9_mesh: R9MeshModuleSpec,
    pub r9_generation: R9GenerationModuleSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StarshipEntryValue {
    Str(String),
    Bool(bool),
    Int(i64),
    Null,
    Other(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct StarshipEntrySpec {
    pub fields: BTreeMap<String, StarshipEntryValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StarshipSettingsSpec {
    pub format: Option<String>,
    pub right_format: Option<String>,
    pub add_newline: bool,
    pub command_timeout_ms: i64,
    pub palette: Option<String>,
    pub palettes: PalettesMap,
    pub modules: StarshipModulesSpec,
    pub env_var: BTreeMap<String, StarshipEntrySpec>,
    pub custom: BTreeMap<String, StarshipEntrySpec>,
}

impl Default for StarshipSettingsSpec {
    fn default() -> Self {
        Self {
            format: None,
            right_format: None,
            add_newline: true,
            command_timeout_ms: 500,
            palette: None,
            palettes: BTreeMap::new(),
            modules: StarshipModulesSpec::default(),
            env_var: BTreeMap::new(),
            custom: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StarshipSpec {
    pub enable: bool,
    pub mode: String,
    pub preset: Option<String>,
    pub config_path: Option<String>,
    pub extra_toml: Option<String>,
    pub settings: StarshipSettingsSpec,
}

impl Default for StarshipSpec {
    fn default() -> Self {
        Self {
            enable: false,
            mode: "daemon".to_owned(),
            preset: None,
            config_path: None,
            extra_toml: None,
            settings: StarshipSettingsSpec::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramsSpec {
    pub git: GitSpec,
    pub toolchain: ToolchainSpec,
    pub rc: RcSpec,
    pub starship: StarshipSpec,
    pub gfx05: Gfx05Spec,
}

/// `programs.gfx05`: GFX-05's program, a package alone.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Gfx05Spec {
    pub enable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrincipalSpec {
    pub uid: String,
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

fn opt_i64(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<i64>, NixCfgError> {
    match map.get(key) {
        None | Some(AnnotatedValue { value: NixValue::Null, .. }) => Ok(None),
        Some(AnnotatedValue { value: NixValue::Int(number), .. }) => Ok(Some(*number)),
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "int",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn field_str(
    map: &BTreeMap<String, AnnotatedValue>,
    prefix: &str,
    key: &str,
) -> Result<Option<String>, NixCfgError> {
    opt_str(map, &format!("{prefix}.{key}"), key)
}

fn field_bool(
    map: &BTreeMap<String, AnnotatedValue>,
    prefix: &str,
    key: &str,
) -> Result<Option<bool>, NixCfgError> {
    opt_bool(map, &format!("{prefix}.{key}"), key)
}

fn field_int_opt(
    map: &BTreeMap<String, AnnotatedValue>,
    prefix: &str,
    key: &str,
) -> Result<Option<i64>, NixCfgError> {
    opt_i64(map, &format!("{prefix}.{key}"), key)
}

fn field_str_list(
    map: &BTreeMap<String, AnnotatedValue>,
    prefix: &str,
    key: &str,
) -> Result<Option<Vec<String>>, NixCfgError> {
    opt_str_list(map, &format!("{prefix}.{key}"), key)
}

fn parse_str_map(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<BTreeMap<String, String>>, NixCfgError> {
    match map.get(key) {
        None => Ok(None),
        Some(AnnotatedValue { value: NixValue::Attrs(entries), .. }) => {
            let mut out = BTreeMap::new();
            for (name, annotated) in entries {
                match &annotated.value {
                    NixValue::Str(value) => {
                        out.insert(name.clone(), value.clone());
                    }
                    other => {
                        return Err(NixCfgError::TypeMismatch {
                            attr_path: format!("{full_path}.{name}"),
                            expected: "string",
                            found: other.type_name().to_owned(),
                            span: Some(annotated.span.clone()),
                        });
                    }
                }
            }
            Ok(Some(out))
        }
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "attrset of strings",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

type PalettesMap = BTreeMap<String, BTreeMap<String, String>>;

fn parse_palettes(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<PalettesMap>, NixCfgError> {
    match map.get(key) {
        None => Ok(None),
        Some(AnnotatedValue { value: NixValue::Attrs(entries), .. }) => {
            let mut out = BTreeMap::new();
            for (palette_name, annotated) in entries {
                let NixValue::Attrs(colors) = &annotated.value else {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: format!("{full_path}.{palette_name}"),
                        expected: "attrset of strings",
                        found: annotated.value.type_name().to_owned(),
                        span: Some(annotated.span.clone()),
                    });
                };
                let mut parsed = BTreeMap::new();
                for (color_name, color_annotated) in colors {
                    match &color_annotated.value {
                        NixValue::Str(value) => {
                            parsed.insert(color_name.clone(), value.clone());
                        }
                        other => {
                            return Err(NixCfgError::TypeMismatch {
                                attr_path: format!("{full_path}.{palette_name}.{color_name}"),
                                expected: "string",
                                found: other.type_name().to_owned(),
                                span: Some(color_annotated.span.clone()),
                            });
                        }
                    }
                }
                out.insert(palette_name.clone(), parsed);
            }
            Ok(Some(out))
        }
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "attrset of attrsets of strings",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

fn entry_value(value: &NixValue) -> StarshipEntryValue {
    match value {
        NixValue::Str(text) => StarshipEntryValue::Str(text.clone()),
        NixValue::Bool(flag) => StarshipEntryValue::Bool(*flag),
        NixValue::Int(number) => StarshipEntryValue::Int(*number),
        NixValue::Null => StarshipEntryValue::Null,
        other => StarshipEntryValue::Other(other.type_name().to_owned()),
    }
}

fn parse_entries(
    map: &BTreeMap<String, AnnotatedValue>,
    full_path: &str,
    key: &str,
) -> Result<Option<BTreeMap<String, StarshipEntrySpec>>, NixCfgError> {
    match map.get(key) {
        None => Ok(None),
        Some(AnnotatedValue { value: NixValue::Attrs(entries), .. }) => {
            let mut out = BTreeMap::new();
            for (name, annotated) in entries {
                let NixValue::Attrs(fields) = &annotated.value else {
                    return Err(NixCfgError::TypeMismatch {
                        attr_path: format!("{full_path}.{name}"),
                        expected: "attrset",
                        found: annotated.value.type_name().to_owned(),
                        span: Some(annotated.span.clone()),
                    });
                };
                let parsed = fields
                    .iter()
                    .map(|(field_name, field_value)| {
                        (field_name.clone(), entry_value(&field_value.value))
                    })
                    .collect();
                out.insert(name.clone(), StarshipEntrySpec { fields: parsed });
            }
            Ok(Some(out))
        }
        Some(annotated) => Err(NixCfgError::TypeMismatch {
            attr_path: full_path.to_owned(),
            expected: "attrset of attrsets",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        }),
    }
}

pub fn project_rc(map: &BTreeMap<String, AnnotatedValue>) -> Result<RcSpec, NixCfgError> {
    let mut rc = RcSpec::default();
    let prefix = "programs.rc";
    if let Some(value) = field_bool(map, prefix, "enable")? {
        rc.enable = value;
    }
    if let Some(value) = field_str(map, prefix, "lineEditor")? {
        rc.line_editor = value;
    }
    if let Some(value) = field_bool(map, prefix, "trueColor")? {
        rc.true_color = value;
    }

    let syntax = get_submap(map, "syntaxHighlight")?;
    let syntax_prefix = "programs.rc.syntaxHighlight";
    if let Some(value) = field_bool(&syntax, syntax_prefix, "enable")? {
        rc.syntax_highlight.enable = value;
    }
    let colors = get_submap(&syntax, "colors")?;
    let colors_prefix = "programs.rc.syntaxHighlight.colors";
    rc.syntax_highlight.colors.command_valid = field_str(&colors, colors_prefix, "commandValid")?;
    rc.syntax_highlight.colors.command_invalid =
        field_str(&colors, colors_prefix, "commandInvalid")?;
    rc.syntax_highlight.colors.keyword = field_str(&colors, colors_prefix, "keyword")?;
    rc.syntax_highlight.colors.variable = field_str(&colors, colors_prefix, "variable")?;
    rc.syntax_highlight.colors.string = field_str(&colors, colors_prefix, "string")?;
    rc.syntax_highlight.colors.operator = field_str(&colors, colors_prefix, "operator")?;
    rc.syntax_highlight.colors.redirect = field_str(&colors, colors_prefix, "redirect")?;
    rc.syntax_highlight.colors.comment = field_str(&colors, colors_prefix, "comment")?;
    rc.syntax_highlight.colors.error = field_str(&colors, colors_prefix, "error")?;
    rc.syntax_highlight.colors.suggestion = field_str(&colors, colors_prefix, "suggestion")?;
    rc.syntax_highlight.colors.menu_selected_bg =
        field_str(&colors, colors_prefix, "menuSelectedBg")?;
    rc.syntax_highlight.colors.menu_selected_fg =
        field_str(&colors, colors_prefix, "menuSelectedFg")?;

    let completions = get_submap(map, "completions")?;
    let completions_prefix = "programs.rc.completions";
    if let Some(value) = field_bool(&completions, completions_prefix, "enable")? {
        rc.completions.enable = value;
    }
    if let Some(value) = field_bool(&completions, completions_prefix, "menu")? {
        rc.completions.menu = value;
    }
    if let Some(value) = field_str_list(&completions, completions_prefix, "dirs")? {
        rc.completions.dirs = value;
    }

    let autosuggest = get_submap(map, "autosuggest")?;
    let autosuggest_prefix = "programs.rc.autosuggest";
    if let Some(value) = field_bool(&autosuggest, autosuggest_prefix, "enable")? {
        rc.autosuggest.enable = value;
    }
    if let Some(value) = field_str_list(&autosuggest, autosuggest_prefix, "sources")? {
        rc.autosuggest.sources = value;
    }

    let history = get_submap(map, "history")?;
    let history_prefix = "programs.rc.history";
    if let Some(value) = field_bool(&history, history_prefix, "enable")? {
        rc.history.enable = value;
    }
    rc.history.path = field_str(&history, history_prefix, "path")?;
    if let Some(value) = field_int_opt(&history, history_prefix, "maxEntries")? {
        rc.history.max_entries = value;
    }
    if let Some(value) = field_bool(&history, history_prefix, "ignoreDuplicates")? {
        rc.history.ignore_duplicates = value;
    }
    if let Some(value) = field_bool(&history, history_prefix, "ignoreSpace")? {
        rc.history.ignore_space = value;
    }
    Ok(rc)
}

#[allow(clippy::field_reassign_with_default)]
pub fn project_starship(
    map: &BTreeMap<String, AnnotatedValue>,
) -> Result<StarshipSpec, NixCfgError> {
    let mut spec = StarshipSpec::default();
    let prefix = "programs.starship";
    if let Some(value) = field_bool(map, prefix, "enable")? {
        spec.enable = value;
    }
    if let Some(value) = field_str(map, prefix, "mode")? {
        spec.mode = value;
    }
    spec.preset = field_str(map, prefix, "preset")?;
    spec.config_path = field_str(map, prefix, "configPath")?;
    spec.extra_toml = field_str(map, prefix, "extraToml")?;

    let settings_map = get_submap(map, "settings")?;
    let sp = "programs.starship.settings";
    let mut settings = StarshipSettingsSpec::default();
    settings.format = field_str(&settings_map, sp, "format")?;
    settings.right_format = field_str(&settings_map, sp, "rightFormat")?;
    if let Some(value) = field_bool(&settings_map, sp, "addNewline")? {
        settings.add_newline = value;
    }
    if let Some(value) = field_int_opt(&settings_map, sp, "commandTimeoutMs")? {
        settings.command_timeout_ms = value;
    }
    settings.palette = field_str(&settings_map, sp, "palette")?;
    if let Some(value) =
        parse_palettes(&settings_map, "programs.starship.settings.palettes", "palettes")?
    {
        settings.palettes = value;
    }

    let modules_map = get_submap(&settings_map, "modules")?;
    let mp = "programs.starship.settings.modules";
    let mut modules = StarshipModulesSpec::default();

    {
        let m = get_submap(&modules_map, "character")?;
        let p = format!("{mp}.character");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.character.disabled = value;
        }
        modules.character.format = field_str(&m, &p, "format")?;
        modules.character.success_symbol = field_str(&m, &p, "successSymbol")?;
        modules.character.error_symbol = field_str(&m, &p, "errorSymbol")?;
    }
    {
        let m = get_submap(&modules_map, "directory")?;
        let p = format!("{mp}.directory");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.directory.disabled = value;
        }
        modules.directory.format = field_str(&m, &p, "format")?;
        modules.directory.style = field_str(&m, &p, "style")?;
        if let Some(value) = field_int_opt(&m, &p, "truncationLength")? {
            modules.directory.truncation_length = value;
        }
        modules.directory.truncation_symbol = field_str(&m, &p, "truncationSymbol")?;
        if let Some(value) = field_bool(&m, &p, "truncateToRepo")? {
            modules.directory.truncate_to_repo = value;
        }
        if let Some(value) = field_bool(&m, &p, "readOnly")? {
            modules.directory.read_only = value;
        }
        modules.directory.read_only_style = field_str(&m, &p, "readOnlyStyle")?;
        modules.directory.home_symbol = field_str(&m, &p, "homeSymbol")?;
        if let Some(value) = parse_str_map(&m, &format!("{p}.substitutions"), "substitutions")? {
            modules.directory.substitutions = value;
        }
    }
    {
        let m = get_submap(&modules_map, "gitBranch")?;
        let p = format!("{mp}.gitBranch");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.git_branch.disabled = value;
        }
        modules.git_branch.format = field_str(&m, &p, "format")?;
        modules.git_branch.symbol = field_str(&m, &p, "symbol")?;
        modules.git_branch.style = field_str(&m, &p, "style")?;
        if let Some(value) = field_int_opt(&m, &p, "truncationLength")? {
            modules.git_branch.truncation_length = value;
        }
        if let Some(value) = field_bool(&m, &p, "onlyAttached")? {
            modules.git_branch.only_attached = value;
        }
    }
    {
        let m = get_submap(&modules_map, "gitStatus")?;
        let p = format!("{mp}.gitStatus");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.git_status.disabled = value;
        }
        modules.git_status.format = field_str(&m, &p, "format")?;
        modules.git_status.style = field_str(&m, &p, "style")?;
        modules.git_status.conflicted = field_str(&m, &p, "conflicted")?;
        modules.git_status.ahead = field_str(&m, &p, "ahead")?;
        modules.git_status.behind = field_str(&m, &p, "behind")?;
        modules.git_status.diverged = field_str(&m, &p, "diverged")?;
        modules.git_status.untracked = field_str(&m, &p, "untracked")?;
        modules.git_status.stashed = field_str(&m, &p, "stashed")?;
        modules.git_status.modified = field_str(&m, &p, "modified")?;
        modules.git_status.staged = field_str(&m, &p, "staged")?;
        modules.git_status.renamed = field_str(&m, &p, "renamed")?;
        modules.git_status.deleted = field_str(&m, &p, "deleted")?;
    }
    {
        let m = get_submap(&modules_map, "username")?;
        let p = format!("{mp}.username");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.username.disabled = value;
        }
        if let Some(value) = field_bool(&m, &p, "showAlways")? {
            modules.username.show_always = value;
        }
        modules.username.format = field_str(&m, &p, "format")?;
        modules.username.style_user = field_str(&m, &p, "styleUser")?;
        modules.username.style_root = field_str(&m, &p, "styleRoot")?;
    }
    {
        let m = get_submap(&modules_map, "hostname")?;
        let p = format!("{mp}.hostname");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.hostname.disabled = value;
        }
        if let Some(value) = field_bool(&m, &p, "sshOnly")? {
            modules.hostname.ssh_only = value;
        }
        modules.hostname.format = field_str(&m, &p, "format")?;
        modules.hostname.style = field_str(&m, &p, "style")?;
        if let Some(value) = field_int_opt(&m, &p, "trimAt")? {
            modules.hostname.trim_at = value;
        }
    }
    {
        let m = get_submap(&modules_map, "cmdDuration")?;
        let p = format!("{mp}.cmdDuration");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.cmd_duration.disabled = value;
        }
        if let Some(value) = field_int_opt(&m, &p, "minTime")? {
            modules.cmd_duration.min_time = value;
        }
        modules.cmd_duration.format = field_str(&m, &p, "format")?;
        modules.cmd_duration.style = field_str(&m, &p, "style")?;
        if let Some(value) = field_bool(&m, &p, "showMilliseconds")? {
            modules.cmd_duration.show_milliseconds = value;
        }
    }
    {
        let m = get_submap(&modules_map, "status")?;
        let p = format!("{mp}.status");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.status.disabled = value;
        }
        modules.status.format = field_str(&m, &p, "format")?;
        modules.status.symbol = field_str(&m, &p, "symbol")?;
        modules.status.style = field_str(&m, &p, "style")?;
        if let Some(value) = field_bool(&m, &p, "mapSymbol")? {
            modules.status.map_symbol = value;
        }
    }
    {
        let m = get_submap(&modules_map, "time")?;
        let p = format!("{mp}.time");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.time.disabled = value;
        }
        modules.time.format = field_str(&m, &p, "format")?;
        modules.time.style = field_str(&m, &p, "style")?;
        modules.time.time_format = field_str(&m, &p, "timeFormat")?;
        if let Some(value) = field_bool(&m, &p, "use12hr")? {
            modules.time.use_12hr = value;
        }
    }
    {
        let m = get_submap(&modules_map, "jobs")?;
        let p = format!("{mp}.jobs");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.jobs.disabled = value;
        }
        modules.jobs.format = field_str(&m, &p, "format")?;
        modules.jobs.symbol = field_str(&m, &p, "symbol")?;
        modules.jobs.style = field_str(&m, &p, "style")?;
        if let Some(value) = field_int_opt(&m, &p, "threshold")? {
            modules.jobs.threshold = value;
        }
    }
    {
        let m = get_submap(&modules_map, "rust")?;
        let p = format!("{mp}.rust");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.rust.disabled = value;
        }
        modules.rust.format = field_str(&m, &p, "format")?;
        modules.rust.symbol = field_str(&m, &p, "symbol")?;
        modules.rust.style = field_str(&m, &p, "style")?;
        if let Some(value) = field_str_list(&m, &p, "detectExtensions")? {
            modules.rust.detect_extensions = value;
        }
        if let Some(value) = field_str_list(&m, &p, "detectFiles")? {
            modules.rust.detect_files = value;
        }
    }
    {
        let m = get_submap(&modules_map, "nixShell")?;
        let p = format!("{mp}.nixShell");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.nix_shell.disabled = value;
        }
        modules.nix_shell.format = field_str(&m, &p, "format")?;
        modules.nix_shell.symbol = field_str(&m, &p, "symbol")?;
        modules.nix_shell.style = field_str(&m, &p, "style")?;
        modules.nix_shell.impure_msg = field_str(&m, &p, "impureMsg")?;
        modules.nix_shell.pure_msg = field_str(&m, &p, "pureMsg")?;
    }
    {
        let m = get_submap(&modules_map, "memoryUsage")?;
        let p = format!("{mp}.memoryUsage");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.memory_usage.disabled = value;
        }
        if let Some(value) = field_int_opt(&m, &p, "threshold")? {
            modules.memory_usage.threshold = value;
        }
        modules.memory_usage.format = field_str(&m, &p, "format")?;
        modules.memory_usage.symbol = field_str(&m, &p, "symbol")?;
        modules.memory_usage.style = field_str(&m, &p, "style")?;
    }
    {
        let m = get_submap(&modules_map, "r9Mesh")?;
        let p = format!("{mp}.r9Mesh");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.r9_mesh.disabled = value;
        }
        modules.r9_mesh.format = field_str(&m, &p, "format")?;
        modules.r9_mesh.symbol = field_str(&m, &p, "symbol")?;
        modules.r9_mesh.style = field_str(&m, &p, "style")?;
    }
    {
        let m = get_submap(&modules_map, "r9Generation")?;
        let p = format!("{mp}.r9Generation");
        if let Some(value) = field_bool(&m, &p, "disabled")? {
            modules.r9_generation.disabled = value;
        }
        modules.r9_generation.format = field_str(&m, &p, "format")?;
        modules.r9_generation.symbol = field_str(&m, &p, "symbol")?;
        modules.r9_generation.style = field_str(&m, &p, "style")?;
    }

    settings.modules = modules;
    if let Some(value) =
        parse_entries(&settings_map, "programs.starship.settings.envVar", "envVar")?
    {
        settings.env_var = value;
    }
    if let Some(value) =
        parse_entries(&settings_map, "programs.starship.settings.custom", "custom")?
    {
        settings.custom = value;
    }
    spec.settings = settings;
    Ok(spec)
}

fn program_invariant(code: &'static str, message: impl Into<String>) -> NixCfgError {
    NixCfgError::SchemaInvariant { code, message: message.into() }
}

fn is_rrggbb(value: &str) -> bool {
    value.len() == 7
        && value.starts_with('#')
        && value[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn toml_safe(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| matches!(byte, b'\n' | b'\r' | b'\t') || (byte >= 0x20 && byte != 0x7f))
}

pub fn validate_rc(rc: &RcSpec) -> Result<(), NixCfgError> {
    if !matches!(rc.line_editor.as_str(), "auto" | "raw" | "cooked") {
        return Err(program_invariant(
            "E_RC_LINE_EDITOR",
            format!(
                "programs.rc.lineEditor '{}' must be one of auto, raw, cooked",
                rc.line_editor
            ),
        ));
    }
    let colors = &rc.syntax_highlight.colors;
    for (role, value) in [
        ("commandValid", &colors.command_valid),
        ("commandInvalid", &colors.command_invalid),
        ("keyword", &colors.keyword),
        ("variable", &colors.variable),
        ("string", &colors.string),
        ("operator", &colors.operator),
        ("redirect", &colors.redirect),
        ("comment", &colors.comment),
        ("error", &colors.error),
        ("suggestion", &colors.suggestion),
        ("menuSelectedBg", &colors.menu_selected_bg),
        ("menuSelectedFg", &colors.menu_selected_fg),
    ] {
        if let Some(color) = value
            && !is_rrggbb(color)
        {
            return Err(program_invariant(
                "E_RC_COLOR",
                format!("programs.rc.syntaxHighlight.colors.{role} must be '#RRGGBB'"),
            ));
        }
    }
    for (index, dir) in rc.completions.dirs.iter().enumerate() {
        if !crate::r9_desktop_config::validate_guest_path(dir) {
            return Err(program_invariant(
                "E_RC_PATH",
                format!(
                    "programs.rc.completions.dirs[{index}] must be an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components"
                ),
            ));
        }
    }
    let sources = &rc.autosuggest.sources;
    if sources.is_empty()
        || sources
            .iter()
            .any(|source| !matches!(source.as_str(), "history" | "completion"))
        || sources.iter().enumerate().any(|(index, source)| {
            sources[..index].contains(source)
        })
    {
        return Err(program_invariant(
            "E_RC_SUGGEST_SOURCE",
            "programs.rc.autosuggest.sources must be a non-empty subset of history and completion without duplicates",
        ));
    }
    if let Some(path) = &rc.history.path
        && !crate::r9_desktop_config::validate_guest_path(path)
    {
        return Err(program_invariant(
            "E_RC_PATH",
            "programs.rc.history.path must be null or an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components",
        ));
    }
    if !(100..=1_000_000).contains(&rc.history.max_entries) {
        return Err(program_invariant(
            "E_RC_HISTORY_LIMIT",
            format!(
                "programs.rc.history.maxEntries {} must be 100..1000000",
                rc.history.max_entries
            ),
        ));
    }
    Ok(())
}

fn validate_entry_fields(
    prefix: &str,
    entries: &BTreeMap<String, StarshipEntrySpec>,
    string_fields: &[&str],
) -> Result<(), NixCfgError> {
    for (name, entry) in entries {
        for (field, value) in &entry.fields {
            let ok = if field == "disabled" {
                matches!(value, StarshipEntryValue::Bool(_))
            } else if string_fields.contains(&field.as_str()) {
                matches!(value, StarshipEntryValue::Str(_))
            } else {
                false
            };
            if !ok {
                return Err(program_invariant(
                    "E_STARSHIP_MODULE",
                    format!(
                        "programs.starship.{prefix}.{name}.{field} has an invalid field name or type"
                    ),
                ));
            }
        }
    }
    Ok(())
}

pub fn validate_starship(spec: &StarshipSpec) -> Result<(), NixCfgError> {
    if !matches!(spec.mode.as_str(), "daemon" | "oneshot") {
        return Err(program_invariant(
            "E_STARSHIP_MODE",
            format!("programs.starship.mode '{}' must be daemon or oneshot", spec.mode),
        ));
    }
    if let Some(preset) = &spec.preset
        && !STARSHIP_PRESETS.contains(&preset.as_str())
    {
        return Err(program_invariant(
            "E_STARSHIP_PRESET",
            format!("programs.starship.preset '{preset}' must be null or a known preset"),
        ));
    }
    if let Some(path) = &spec.config_path
        && !crate::r9_desktop_config::validate_guest_path(path)
    {
        return Err(program_invariant(
            "E_STARSHIP_PATH",
            "programs.starship.configPath must be null or an absolute guest path of 2..1024 bytes without control bytes, empty, '.' or '..' components",
        ));
    }
    if let Some(toml) = &spec.extra_toml
        && !toml_safe(toml)
    {
        return Err(program_invariant(
            "E_STARSHIP_TOML",
            "programs.starship.extraToml must be null or free of NUL/control bytes other than LF, CR and TAB",
        ));
    }
    if !(50..=30_000).contains(&spec.settings.command_timeout_ms) {
        return Err(program_invariant(
            "E_STARSHIP_TIMEOUT",
            format!(
                "programs.starship.settings.commandTimeoutMs {} must be 50..30000",
                spec.settings.command_timeout_ms
            ),
        ));
    }
    for (palette_name, colors) in &spec.settings.palettes {
        for (color_name, color) in colors {
            if !is_rrggbb(color) {
                return Err(program_invariant(
                    "E_STARSHIP_COLOR",
                    format!(
                        "programs.starship.settings.palettes.{palette_name}.{color_name} must be '#RRGGBB'"
                    ),
                ));
            }
        }
    }
    if let Some(palette) = &spec.settings.palette
        && !spec.settings.palettes.contains_key(palette)
    {
        return Err(program_invariant(
            "E_STARSHIP_PALETTE",
            format!(
                "programs.starship.settings.palette '{palette}' must name a palette declared in settings.palettes"
            ),
        ));
    }
    let modules = &spec.settings.modules;
    for (path, value) in [
        ("directory.truncationLength", modules.directory.truncation_length),
        ("gitBranch.truncationLength", modules.git_branch.truncation_length),
        ("hostname.trimAt", modules.hostname.trim_at),
        ("cmdDuration.minTime", modules.cmd_duration.min_time),
        ("jobs.threshold", modules.jobs.threshold),
        ("memoryUsage.threshold", modules.memory_usage.threshold),
    ] {
        if value < 0 {
            return Err(program_invariant(
                "E_STARSHIP_MODULE",
                format!("programs.starship.settings.modules.{path} must be >= 0"),
            ));
        }
    }
    validate_entry_fields(
        "settings.envVar",
        &spec.settings.env_var,
        &["variable", "symbol", "style", "format"],
    )?;
    validate_entry_fields(
        "settings.custom",
        &spec.settings.custom,
        &["command", "when", "symbol", "style", "format"],
    )?;
    Ok(())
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

pub(super) fn rc_json(rc: &RcSpec) -> String {
    let colors = &rc.syntax_highlight.colors;
    let colors_json = json_object(vec![
        ("commandInvalid", json_opt_str(&colors.command_invalid)),
        ("commandValid", json_opt_str(&colors.command_valid)),
        ("comment", json_opt_str(&colors.comment)),
        ("error", json_opt_str(&colors.error)),
        ("keyword", json_opt_str(&colors.keyword)),
        ("menuSelectedBg", json_opt_str(&colors.menu_selected_bg)),
        ("menuSelectedFg", json_opt_str(&colors.menu_selected_fg)),
        ("operator", json_opt_str(&colors.operator)),
        ("redirect", json_opt_str(&colors.redirect)),
        ("string", json_opt_str(&colors.string)),
        ("suggestion", json_opt_str(&colors.suggestion)),
        ("variable", json_opt_str(&colors.variable)),
    ]);
    json_object(vec![
        (
            "autosuggest",
            json_object(vec![
                ("enable", rc.autosuggest.enable.to_string()),
                ("sources", json_str_list(&rc.autosuggest.sources)),
            ]),
        ),
        (
            "completions",
            json_object(vec![
                ("dirs", json_str_list(&rc.completions.dirs)),
                ("enable", rc.completions.enable.to_string()),
                ("menu", rc.completions.menu.to_string()),
            ]),
        ),
        ("enable", rc.enable.to_string()),
        (
            "history",
            json_object(vec![
                ("enable", rc.history.enable.to_string()),
                ("ignoreDuplicates", rc.history.ignore_duplicates.to_string()),
                ("ignoreSpace", rc.history.ignore_space.to_string()),
                ("maxEntries", rc.history.max_entries.to_string()),
                ("path", json_opt_str(&rc.history.path)),
            ]),
        ),
        ("lineEditor", json_str(&rc.line_editor)),
        (
            "syntaxHighlight",
            json_object(vec![
                ("colors", colors_json),
                ("enable", rc.syntax_highlight.enable.to_string()),
            ]),
        ),
        ("trueColor", rc.true_color.to_string()),
    ])
}

fn entry_value_json(value: &StarshipEntryValue) -> String {
    match value {
        StarshipEntryValue::Str(text) => json_str(text),
        StarshipEntryValue::Bool(flag) => flag.to_string(),
        StarshipEntryValue::Int(number) => number.to_string(),
        StarshipEntryValue::Null | StarshipEntryValue::Other(_) => "null".to_owned(),
    }
}

fn entries_json(entries: &BTreeMap<String, StarshipEntrySpec>) -> String {
    format!(
        "{{{}}}",
        entries
            .iter()
            .map(|(name, entry)| {
                let fields: Vec<(&str, String)> = entry
                    .fields
                    .iter()
                    .map(|(field, value)| (field.as_str(), entry_value_json(value)))
                    .collect();
                format!("{}:{}", json_str(name), json_object(fields))
            })
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn palettes_json(palettes: &PalettesMap) -> String {
    format!(
        "{{{}}}",
        palettes
            .iter()
            .map(|(name, colors)| {
                let color_fields: Vec<(&str, String)> = colors
                    .iter()
                    .map(|(key, value)| (key.as_str(), json_str(value)))
                    .collect();
                format!("{}:{}", json_str(name), json_object(color_fields))
            })
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn modules_json(modules: &StarshipModulesSpec) -> String {
    let character = &modules.character;
    let character_json = json_object(vec![
        ("disabled", character.disabled.to_string()),
        ("errorSymbol", json_opt_str(&character.error_symbol)),
        ("format", json_opt_str(&character.format)),
        ("successSymbol", json_opt_str(&character.success_symbol)),
    ]);
    let directory = &modules.directory;
    let directory_json = json_object(vec![
        ("disabled", directory.disabled.to_string()),
        ("format", json_opt_str(&directory.format)),
        ("homeSymbol", json_opt_str(&directory.home_symbol)),
        ("readOnly", directory.read_only.to_string()),
        ("readOnlyStyle", json_opt_str(&directory.read_only_style)),
        ("style", json_opt_str(&directory.style)),
        (
            "substitutions",
            format!(
                "{{{}}}",
                directory
                    .substitutions
                    .iter()
                    .map(|(key, value)| format!("{}:{}", json_str(key), json_str(value)))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        ),
        ("truncateToRepo", directory.truncate_to_repo.to_string()),
        ("truncationLength", directory.truncation_length.to_string()),
        ("truncationSymbol", json_opt_str(&directory.truncation_symbol)),
    ]);
    let git_branch = &modules.git_branch;
    let git_branch_json = json_object(vec![
        ("disabled", git_branch.disabled.to_string()),
        ("format", json_opt_str(&git_branch.format)),
        ("onlyAttached", git_branch.only_attached.to_string()),
        ("style", json_opt_str(&git_branch.style)),
        ("symbol", json_opt_str(&git_branch.symbol)),
        ("truncationLength", git_branch.truncation_length.to_string()),
    ]);
    let git_status = &modules.git_status;
    let git_status_json = json_object(vec![
        ("ahead", json_opt_str(&git_status.ahead)),
        ("behind", json_opt_str(&git_status.behind)),
        ("conflicted", json_opt_str(&git_status.conflicted)),
        ("deleted", json_opt_str(&git_status.deleted)),
        ("disabled", git_status.disabled.to_string()),
        ("diverged", json_opt_str(&git_status.diverged)),
        ("format", json_opt_str(&git_status.format)),
        ("modified", json_opt_str(&git_status.modified)),
        ("renamed", json_opt_str(&git_status.renamed)),
        ("staged", json_opt_str(&git_status.staged)),
        ("stashed", json_opt_str(&git_status.stashed)),
        ("style", json_opt_str(&git_status.style)),
        ("untracked", json_opt_str(&git_status.untracked)),
    ]);
    let username = &modules.username;
    let username_json = json_object(vec![
        ("disabled", username.disabled.to_string()),
        ("format", json_opt_str(&username.format)),
        ("showAlways", username.show_always.to_string()),
        ("styleRoot", json_opt_str(&username.style_root)),
        ("styleUser", json_opt_str(&username.style_user)),
    ]);
    let hostname = &modules.hostname;
    let hostname_json = json_object(vec![
        ("disabled", hostname.disabled.to_string()),
        ("format", json_opt_str(&hostname.format)),
        ("sshOnly", hostname.ssh_only.to_string()),
        ("style", json_opt_str(&hostname.style)),
        ("trimAt", hostname.trim_at.to_string()),
    ]);
    let cmd_duration = &modules.cmd_duration;
    let cmd_duration_json = json_object(vec![
        ("disabled", cmd_duration.disabled.to_string()),
        ("format", json_opt_str(&cmd_duration.format)),
        ("minTime", cmd_duration.min_time.to_string()),
        ("showMilliseconds", cmd_duration.show_milliseconds.to_string()),
        ("style", json_opt_str(&cmd_duration.style)),
    ]);
    let status = &modules.status;
    let status_json = json_object(vec![
        ("disabled", status.disabled.to_string()),
        ("format", json_opt_str(&status.format)),
        ("mapSymbol", status.map_symbol.to_string()),
        ("style", json_opt_str(&status.style)),
        ("symbol", json_opt_str(&status.symbol)),
    ]);
    let time = &modules.time;
    let time_json = json_object(vec![
        ("disabled", time.disabled.to_string()),
        ("format", json_opt_str(&time.format)),
        ("style", json_opt_str(&time.style)),
        ("timeFormat", json_opt_str(&time.time_format)),
        ("use12hr", time.use_12hr.to_string()),
    ]);
    let jobs = &modules.jobs;
    let jobs_json = json_object(vec![
        ("disabled", jobs.disabled.to_string()),
        ("format", json_opt_str(&jobs.format)),
        ("style", json_opt_str(&jobs.style)),
        ("symbol", json_opt_str(&jobs.symbol)),
        ("threshold", jobs.threshold.to_string()),
    ]);
    let rust = &modules.rust;
    let rust_json = json_object(vec![
        ("detectExtensions", json_str_list(&rust.detect_extensions)),
        ("detectFiles", json_str_list(&rust.detect_files)),
        ("disabled", rust.disabled.to_string()),
        ("format", json_opt_str(&rust.format)),
        ("style", json_opt_str(&rust.style)),
        ("symbol", json_opt_str(&rust.symbol)),
    ]);
    let nix_shell = &modules.nix_shell;
    let nix_shell_json = json_object(vec![
        ("disabled", nix_shell.disabled.to_string()),
        ("format", json_opt_str(&nix_shell.format)),
        ("impureMsg", json_opt_str(&nix_shell.impure_msg)),
        ("pureMsg", json_opt_str(&nix_shell.pure_msg)),
        ("style", json_opt_str(&nix_shell.style)),
        ("symbol", json_opt_str(&nix_shell.symbol)),
    ]);
    let memory_usage = &modules.memory_usage;
    let memory_usage_json = json_object(vec![
        ("disabled", memory_usage.disabled.to_string()),
        ("format", json_opt_str(&memory_usage.format)),
        ("style", json_opt_str(&memory_usage.style)),
        ("symbol", json_opt_str(&memory_usage.symbol)),
        ("threshold", memory_usage.threshold.to_string()),
    ]);
    let r9_mesh = &modules.r9_mesh;
    let r9_mesh_json = json_object(vec![
        ("disabled", r9_mesh.disabled.to_string()),
        ("format", json_opt_str(&r9_mesh.format)),
        ("style", json_opt_str(&r9_mesh.style)),
        ("symbol", json_opt_str(&r9_mesh.symbol)),
    ]);
    let r9_generation = &modules.r9_generation;
    let r9_generation_json = json_object(vec![
        ("disabled", r9_generation.disabled.to_string()),
        ("format", json_opt_str(&r9_generation.format)),
        ("style", json_opt_str(&r9_generation.style)),
        ("symbol", json_opt_str(&r9_generation.symbol)),
    ]);
    json_object(vec![
        ("character", character_json),
        ("cmdDuration", cmd_duration_json),
        ("directory", directory_json),
        ("gitBranch", git_branch_json),
        ("gitStatus", git_status_json),
        ("hostname", hostname_json),
        ("jobs", jobs_json),
        ("memoryUsage", memory_usage_json),
        ("nixShell", nix_shell_json),
        ("r9Generation", r9_generation_json),
        ("r9Mesh", r9_mesh_json),
        ("rust", rust_json),
        ("status", status_json),
        ("time", time_json),
        ("username", username_json),
    ])
}

pub(super) fn gfx05_json(spec: &Gfx05Spec) -> String {
    json_object(vec![("enable", spec.enable.to_string())])
}

pub(super) fn starship_json(spec: &StarshipSpec) -> String {
    let settings = &spec.settings;
    let settings_json = json_object(vec![
        ("addNewline", settings.add_newline.to_string()),
        ("commandTimeoutMs", settings.command_timeout_ms.to_string()),
        ("custom", entries_json(&settings.custom)),
        ("envVar", entries_json(&settings.env_var)),
        ("format", json_opt_str(&settings.format)),
        ("modules", modules_json(&settings.modules)),
        ("palette", json_opt_str(&settings.palette)),
        ("palettes", palettes_json(&settings.palettes)),
        ("rightFormat", json_opt_str(&settings.right_format)),
    ]);
    json_object(vec![
        ("configPath", json_opt_str(&spec.config_path)),
        ("enable", spec.enable.to_string()),
        ("extraToml", json_opt_str(&spec.extra_toml)),
        ("mode", json_str(&spec.mode)),
        ("preset", json_opt_str(&spec.preset)),
        ("settings", settings_json),
    ])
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

    #[test]
    fn rc_and_starship_option_defaults_match_contract() {
        let rc = child(&PROGRAMS, "rc");
        assert_eq!(child(rc, "enable").default, DefaultRule::Bool(true));
        assert_eq!(child(rc, "lineEditor").default, DefaultRule::Str("auto"));
        assert_eq!(child(rc, "trueColor").default, DefaultRule::Bool(true));
        let syntax = child(rc, "syntaxHighlight");
        assert_eq!(child(syntax, "enable").default, DefaultRule::Bool(true));
        let colors = child(syntax, "colors");
        for role in RC_COLOR_ROLES {
            assert_eq!(child(colors, role).default, DefaultRule::Null, "{role}");
        }
        let completions = child(rc, "completions");
        assert_eq!(child(completions, "enable").default, DefaultRule::Bool(true));
        assert_eq!(child(completions, "menu").default, DefaultRule::Bool(true));
        assert_eq!(
            child(completions, "dirs").default,
            DefaultRule::List(&["/lib/rc/completions"])
        );
        let autosuggest = child(rc, "autosuggest");
        assert_eq!(child(autosuggest, "enable").default, DefaultRule::Bool(true));
        assert_eq!(
            child(autosuggest, "sources").default,
            DefaultRule::List(&["history", "completion"])
        );
        let history = child(rc, "history");
        assert_eq!(child(history, "enable").default, DefaultRule::Bool(true));
        assert_eq!(child(history, "path").default, DefaultRule::Null);
        assert_eq!(child(history, "maxEntries").default, DefaultRule::Int(10000));
        assert_eq!(child(history, "ignoreDuplicates").default, DefaultRule::Bool(true));
        assert_eq!(child(history, "ignoreSpace").default, DefaultRule::Bool(true));

        let gfx05 = child(&PROGRAMS, "gfx05");
        assert_eq!(child(gfx05, "enable").default, DefaultRule::Bool(false));
        assert_eq!(gfx05.children.len(), 1);

        let starship = child(&PROGRAMS, "starship");
        assert_eq!(child(starship, "enable").default, DefaultRule::Bool(false));
        assert_eq!(child(starship, "mode").default, DefaultRule::Str("daemon"));
        assert_eq!(child(starship, "preset").default, DefaultRule::Null);
        assert_eq!(child(starship, "configPath").default, DefaultRule::Null);
        assert_eq!(child(starship, "extraToml").default, DefaultRule::Null);
        let settings = child(starship, "settings");
        assert_eq!(child(settings, "addNewline").default, DefaultRule::Bool(true));
        assert_eq!(child(settings, "commandTimeoutMs").default, DefaultRule::Int(500));
        assert_eq!(child(settings, "palette").default, DefaultRule::Null);
        assert_eq!(child(settings, "palettes").default, DefaultRule::EmptyAttrs);
        assert_eq!(child(settings, "envVar").default, DefaultRule::EmptyAttrs);
        assert_eq!(child(settings, "custom").default, DefaultRule::EmptyAttrs);
        let modules = child(settings, "modules");
        assert_eq!(
            child(child(modules, "directory"), "truncationLength").default,
            DefaultRule::Int(3)
        );
        assert_eq!(
            child(child(modules, "hostname"), "sshOnly").default,
            DefaultRule::Bool(true)
        );
        assert_eq!(
            child(child(modules, "memoryUsage"), "threshold").default,
            DefaultRule::Int(75)
        );
        assert_eq!(
            child(child(modules, "rust"), "detectExtensions").default,
            DefaultRule::List(&["rs"])
        );
    }

    #[test]
    fn star_wiring_fixtures_project_packages_and_source_trees() {
        let fixture = repo_root().join("gates/nixcfg/fixtures/valid-programs-rc-starship.nix");
        let evaluated = crate::evaluate_node_config(
            &StdFsLoader,
            fixture.to_str().expect("fixture path"),
            "x86_64",
        )
        .expect("programs fixture");
        assert_eq!(
            evaluated
                .spec
                .environment
                .system_packages
                .iter()
                .filter(|name| *name == "r9-starship")
                .count(),
            1
        );
        assert!(!evaluated.spec.environment.source_trees.contains(&"r9-nerd-fonts".to_owned()));
        assert_eq!(evaluated.spec.programs.rc.line_editor, "raw");
        assert_eq!(evaluated.spec.programs.rc.history.max_entries, 20000);
        let starship = &evaluated.spec.programs.starship;
        assert!(starship.enable);
        assert_eq!(starship.mode, "oneshot");
        assert_eq!(starship.preset.as_deref(), Some("gruvbox-rainbow"));
        assert_eq!(starship.settings.command_timeout_ms, 400);
        assert_eq!(starship.settings.modules.directory.truncation_length, 4);
        assert_eq!(
            starship.settings.modules.directory.substitutions.get("Projects").map(String::as_str),
            Some("proj")
        );
        assert_eq!(starship.settings.env_var.len(), 1);
        assert_eq!(starship.settings.custom.len(), 1);

        let ttf_fixture = repo_root().join("gates/nixcfg/fixtures/valid-desktop-ttf-font.nix");
        let ttf = crate::evaluate_node_config(
            &StdFsLoader,
            ttf_fixture.to_str().expect("fixture path"),
            "x86_64",
        )
        .expect("ttf fixture");
        assert_eq!(ttf.spec.environment.source_trees, vec!["r9-fonts", "r9-nerd-fonts"]);
        assert!(!ttf.spec.environment.system_packages.contains(&"r9-starship".to_owned()));
        assert!(!ttf.spec.services.desktop.settings.shell.true_color);

        let desktop_fixture = repo_root().join("gates/nixcfg/fixtures/valid-starship-desktop.nix");
        let desktop = crate::evaluate_node_config(
            &StdFsLoader,
            desktop_fixture.to_str().expect("fixture path"),
            "x86_64",
        )
        .expect("starship desktop fixture");
        assert_eq!(desktop.spec.environment.source_trees, vec!["r9-fonts", "r9-nerd-fonts"]);
        assert!(desktop.spec.environment.system_packages.contains(&"r9-starship".to_owned()));

        let mut loader = MemoryLoader::new();
        loader.insert(
            ENTRY,
            r#"
            { ... }:
            {
              networking = { sysname = "node"; domain = "glenda.r9"; };
              mesh.authority = { enable = true; mode = "standalone"; };
              system.stateVersion = "2026.12";
              services.desktop.enable = true;
              programs.starship.enable = true;
            }
            "#,
        );
        let auto = crate::evaluate_node_config(&loader, ENTRY, "x86_64").expect("autowire");
        assert_eq!(auto.spec.environment.source_trees, vec!["r9-fonts", "r9-nerd-fonts"]);
    }

    #[test]
    fn rc_and_starship_negative_fixtures_report_codes() {
        for (fixture, expected) in [
            ("invalid-rc-line-editor.nix", "E_RC_LINE_EDITOR"),
            ("invalid-rc-color.nix", "E_RC_COLOR"),
            ("invalid-rc-path.nix", "E_RC_PATH"),
            ("invalid-rc-history-path.nix", "E_RC_PATH"),
            ("invalid-rc-suggest-source.nix", "E_RC_SUGGEST_SOURCE"),
            ("invalid-rc-history-limit.nix", "E_RC_HISTORY_LIMIT"),
            ("invalid-starship-mode.nix", "E_STARSHIP_MODE"),
            ("invalid-starship-preset.nix", "E_STARSHIP_PRESET"),
            ("invalid-starship-path.nix", "E_STARSHIP_PATH"),
            ("invalid-starship-toml.nix", "E_STARSHIP_TOML"),
            ("invalid-starship-timeout.nix", "E_STARSHIP_TIMEOUT"),
            ("invalid-starship-palette.nix", "E_STARSHIP_PALETTE"),
            ("invalid-starship-color.nix", "E_STARSHIP_COLOR"),
            ("invalid-starship-module.nix", "E_STARSHIP_MODULE"),
            ("invalid-starship-module-range.nix", "E_STARSHIP_MODULE"),
        ] {
            let path = repo_root().join("gates/nixcfg/fixtures").join(fixture);
            let err = crate::evaluate_node_config(
                &StdFsLoader,
                path.to_str().expect("fixture path"),
                "x86_64",
            )
            .expect_err(fixture);
            assert_eq!(err.schema_code(), Some(expected), "{fixture}: {err}");
        }
    }
}
