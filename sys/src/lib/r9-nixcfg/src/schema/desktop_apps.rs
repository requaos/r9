//! GPU, desktop, audio and r9sl option trees, types, and desktop projection helpers.
use std::collections::BTreeMap;

use r9_desktop_config::{
    ColorRole, DesktopError, GeometryValue, RawDesktopSettings, RawScrollStep, StartupWindow,
};

use crate::error::{NixCfgError, SourceSpan};
use crate::value::{AnnotatedValue, NixValue};

use super::{DefaultRule, LeafType, NULL_STR, OptionNode, bool_leaf, group, int, leaf, str_leaf};

const GPU_INFER: OptionNode = group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);

pub(super) const GPU: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("devices", leaf(LeafType::ListOfInt, DefaultRule::IntList(&[0]))),
    ("headless", leaf(LeafType::Bool, DefaultRule::GpuHeadless)),
    ("requiredGroups", leaf(LeafType::ListOfStr, DefaultRule::List(&["gpu"]))),
    ("inferDaemon", GPU_INFER),
]);

const DESKTOP_VDBAR: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    ("localWorkspaces", leaf(LeafType::Int, DefaultRule::Int(4))),
]);

const DESKTOP_BAR: OptionNode = group(&[
    ("enable", bool_leaf(false)),
    ("position", str_leaf("br")),
    ("separator", str_leaf(" | ")),
    ("width", int(0)),
    ("dateFormat", str_leaf("%Y-%m-%d %H:%M")),
    ("showSysstat", bool_leaf(true)),
    ("showSwap", bool_leaf(true)),
]);

const DESKTOP_PLUMBER: OptionNode = group(&[
    ("enableR9Enroll", leaf(LeafType::Bool, DefaultRule::Bool(true))),
    // Resolves config.services.desktop.enable, matching the Nix default.
    ("enable", leaf(LeafType::Bool, DefaultRule::AudioEnable)),
    ("rulesFiles", leaf(LeafType::ListOfStr, DefaultRule::List(&["/sys/lib/plumb/basic"]))),
    ("extraRules", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
]);

const DESKTOP_FBCONS: OptionNode = group(&[("enable", bool_leaf(false)), ("font", NULL_STR)]);

const DESKTOP_BACKGROUND: OptionNode =
    group(&[("image", NULL_STR), ("fit", str_leaf("cover")), ("color", NULL_STR)]);

// Same order as `r9_desktop_config::ColorRole::ALL`.
const DESKTOP_THEME_COLORS: OptionNode = group(&[
    ("desktop", NULL_STR),
    ("windowBg", NULL_STR),
    ("windowBgUnfocused", NULL_STR),
    ("windowFg", NULL_STR),
    ("cursor", NULL_STR),
    ("focusBorder", NULL_STR),
    ("idleBorder", NULL_STR),
    ("scrollBg", NULL_STR),
    ("scrollThumb", NULL_STR),
    ("scrollRule", NULL_STR),
    ("menuBg", NULL_STR),
    ("menuItemBg", NULL_STR),
    ("menuBorder", NULL_STR),
    ("menuHover", NULL_STR),
    ("menuText", NULL_STR),
    ("menuHoverText", NULL_STR),
    ("sweep", NULL_STR),
    ("selectionBg", NULL_STR),
    ("selectionFg", NULL_STR),
    ("pointerFill", NULL_STR),
    ("pointerOutline", NULL_STR),
    ("titleBg", NULL_STR),
    ("titleFocused", NULL_STR),
    ("titleIdle", NULL_STR),
    ("gpuPlaceholder", NULL_STR),
    ("vdbarBg", NULL_STR),
    ("vdbarActive", NULL_STR),
    ("vdbarTab", NULL_STR),
    ("vdbarText", NULL_STR),
    ("vdbarBadge", NULL_STR),
]);

const DESKTOP_THEME_WINDOW_BEVEL: OptionNode = group(&[("enable", bool_leaf(false))]);

const DESKTOP_THEME_WINDOW: OptionNode =
    group(&[("cornerRadius", int(0)), ("bevel", DESKTOP_THEME_WINDOW_BEVEL)]);

const DESKTOP_THEME_MENU_ITEM_BEVEL: OptionNode =
    group(&[("enable", bool_leaf(false)), ("thickness", int(1))]);

const DESKTOP_THEME_MENU: OptionNode = group(&[
    ("cornerRadius", int(0)),
    ("itemCornerRadius", int(0)),
    ("itemGap", int(0)),
    ("itemInset", int(0)),
    ("itemBevel", DESKTOP_THEME_MENU_ITEM_BEVEL),
]);

const DESKTOP_THEME_SCROLLBAR: OptionNode =
    group(&[("trackCornerRadius", int(0)), ("thumbCornerRadius", int(0))]);

const DESKTOP_THEME: OptionNode = group(&[
    ("preset", str_leaf("plan9-classic")),
    ("colors", DESKTOP_THEME_COLORS),
    ("borderWidth", int(4)),
    ("window", DESKTOP_THEME_WINDOW),
    ("menu", DESKTOP_THEME_MENU),
    ("scrollbar", DESKTOP_THEME_SCROLLBAR),
]);

const DESKTOP_DROP_SHADOW: OptionNode = group(&[
    ("enable", bool_leaf(false)),
    ("offsetX", int(4)),
    ("offsetY", int(6)),
    ("radius", int(8)),
    ("spread", int(0)),
    ("color", str_leaf("#000000")),
    ("opacity", int(35)),
]);

const DESKTOP_WINDOW_OPACITY: OptionNode = group(&[("focused", int(100)), ("unfocused", int(100))]);

const DESKTOP_EFFECTS: OptionNode =
    group(&[("dropShadow", DESKTOP_DROP_SHADOW), ("windowOpacity", DESKTOP_WINDOW_OPACITY)]);

const DESKTOP_SHELL_FONT: OptionNode = group(&[
    ("source", str_leaf("builtin")),
    ("family", str_leaf("mono")),
    ("path", NULL_STR),
    ("fallbackPaths", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("scale", int(2)),
    ("size", int(0)),
    ("lineSpacing", int(2)),
    ("padding", int(6)),
    ("weight", str_leaf("normal")),
    ("antialias", bool_leaf(false)),
]);

const DESKTOP_SHELL: OptionNode =
    group(&[("font", DESKTOP_SHELL_FONT), ("trueColor", bool_leaf(true))]);

const DESKTOP_MOUSE: OptionNode = group(&[
    ("bindings", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("chordWindowMs", int(55)),
    ("chordSlopPx", int(4)),
]);

const DESKTOP_SCROLL_WHEEL: OptionNode = group(&[("enable", bool_leaf(true))]);

const DESKTOP_SCROLL: OptionNode = group(&[
    ("linesPerStep", leaf(LeafType::IntOrStr, DefaultRule::Int(1))),
    ("invert", bool_leaf(false)),
    ("followsPointer", bool_leaf(true)),
    ("wheel", DESKTOP_SCROLL_WHEEL),
]);

const DESKTOP_INPUT: OptionNode = group(&[("mouse", DESKTOP_MOUSE), ("scroll", DESKTOP_SCROLL)]);

const DESKTOP_ORNAMENTS: OptionNode = group(&[
    ("enable", bool_leaf(false)),
    ("dwellDelayMs", int(10000)),
    ("growthTickMs", int(125)),
    ("defaultTheme", str_leaf("by-label")),
    ("pillarLedges", str_leaf("windows")),
    ("pillarFade", str_leaf("bayer-dither")),
    ("vineSway", bool_leaf(false)),
]);

/// Customization groups whose keys are closed: unknown keys are rejected.
pub const DESKTOP_CUSTOMIZATION_GROUPS: &[&str] =
    &["background", "theme", "effects", "shell", "input", "ornaments"];

pub(super) const DESKTOP: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("windowManager", leaf(LeafType::Enum(&["rio-gpui"]), DefaultRule::Str("rio-gpui"))),
    ("vdbar", DESKTOP_VDBAR),
    ("autoLaunch", leaf(LeafType::ListOfStr, DefaultRule::List(&["acme"]))),
    ("startupWindows", leaf(LeafType::ListOfAttrs, DefaultRule::List(&[]))),
    ("exportRemoteRio", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("bar", DESKTOP_BAR),
    ("plumber", DESKTOP_PLUMBER),
    ("fbcons", DESKTOP_FBCONS),
    ("background", DESKTOP_BACKGROUND),
    ("theme", DESKTOP_THEME),
    ("effects", DESKTOP_EFFECTS),
    ("shell", DESKTOP_SHELL),
    ("input", DESKTOP_INPUT),
    ("ornaments", DESKTOP_ORNAMENTS),
]);

const AUDIO_MUX: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::AudioMuxEnable)),
    ("sampleRate", int(48000)),
    ("channels", int(2)),
    ("bufferMs", int(20)),
]);

pub(super) const AUDIO: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::AudioEnable)),
    ("exportSink", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("instance", leaf(LeafType::Str, DefaultRule::AudioInstance)),
    ("hwDelayMs", leaf(LeafType::Int, DefaultRule::Int(12))),
    ("mux", AUDIO_MUX),
]);

#[allow(dead_code)]
const WEBFS_SRVNAME: OptionNode = leaf(LeafType::NullOrStr, DefaultRule::Str("webfs"));

#[allow(dead_code)]
pub const WEBFS: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::AudioEnable)),
    ("mountPoint", str_leaf("/mnt/web")),
    ("srvName", WEBFS_SRVNAME),
    ("userAgent", str_leaf("r9-webfs/1.0")),
    ("timeoutMs", int(30000)),
    ("maxRedirects", int(10)),
]);

#[allow(dead_code)]
const UPAS_IMAP: OptionNode =
    group(&[("enable", bool_leaf(false)), ("listenAddr", str_leaf("tcp!*!143"))]);

#[allow(dead_code)]
const UPAS_SMTP: OptionNode = group(&[("enable", bool_leaf(false))]);

#[allow(dead_code)]
pub const UPAS: OptionNode = group(&[
    ("enable", bool_leaf(false)),
    ("maildir", str_leaf("/mail/box")),
    ("faceDict", str_leaf("/lib/face/.dict")),
    ("imap", UPAS_IMAP),
    ("smtp", UPAS_SMTP),
]);

#[allow(dead_code)]
pub const CHAT: OptionNode = group(&[("enable", bool_leaf(false)), ("srvName", str_leaf("chat"))]);

pub(super) const R9SL: OptionNode = group(&[
    ("enable", leaf(LeafType::Bool, DefaultRule::Bool(false))),
    ("vcpus", leaf(LeafType::Int, DefaultRule::Int(4))),
    ("memoryMiB", leaf(LeafType::Int, DefaultRule::Int(4096))),
    ("kernel", leaf(LeafType::Str, DefaultRule::R9slKernel)),
    (
        "initramfs",
        leaf(LeafType::Str, DefaultRule::Str("/boot/linux/initramfs-waybridge.cpio.zst")),
    ),
    ("sharedMounts", leaf(LeafType::AttrsOfStr, DefaultRule::SharedMountsDefault)),
    ("seamlessWayland", leaf(LeafType::Bool, DefaultRule::Bool(true))),
]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuRole {
    pub enable: bool,
    pub devices: Vec<u32>,
    pub headless: bool,
    pub required_groups: Vec<String>,
    pub infer_daemon: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopBarSpec {
    pub enable: bool,
    pub position: String,
    pub separator: String,
    pub width: u32,
    pub date_format: String,
    pub show_sysstat: bool,
    pub show_swap: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopPlumberSpec {
    pub enable_r9_enroll: bool,
    pub enable: bool,
    pub rules_files: Vec<String>,
    pub extra_rules: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopFbconsSpec {
    pub enable: bool,
    pub font: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopRole {
    pub enable: bool,
    pub window_manager: String,
    pub vdbar_enable: bool,
    pub local_workspaces: u32,
    pub auto_launch: Vec<String>,
    pub export_remote_rio: bool,
    pub bar: DesktopBarSpec,
    pub plumber: DesktopPlumberSpec,
    pub fbcons: DesktopFbconsSpec,
    pub settings: r9_desktop_config::DesktopSettings,
    pub startup_windows: Vec<StartupWindow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioMuxSpec {
    pub enable: bool,
    pub sample_rate: u32,
    pub channels: u32,
    pub buffer_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioRole {
    pub enable: bool,
    pub export_sink: bool,
    pub instance: String,
    pub hw_delay_ms: u32,
    pub mux: AudioMuxSpec,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct R9SlRole {
    pub enable: bool,
    pub vcpus: u32,
    pub memory_mib: u32,
    pub kernel: String,
    pub initramfs: String,
    pub shared_mounts: BTreeMap<String, String>,
    pub seamless_wayland: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebfsSpec {
    pub enable: bool,
    pub mount_point: String,
    pub srv_name: Option<String>,
    pub user_agent: String,
    pub timeout_ms: u32,
    pub max_redirects: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpasImapSpec {
    pub enable: bool,
    pub listen_addr: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpasSpec {
    pub enable: bool,
    pub maildir: String,
    pub face_dict: String,
    pub imap: UpasImapSpec,
    pub smtp_enable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatSpec {
    pub enable: bool,
    pub srv_name: String,
}

pub(super) fn desktop_invariant(error: DesktopError) -> NixCfgError {
    NixCfgError::SchemaInvariant {
        code: error.code(),
        message: format!("services.desktop.{}: {}", error.path, error.detail),
    }
}

fn opt_null_str(value: &Option<String>) -> NixValue {
    value.clone().map_or(NixValue::Null, NixValue::Str)
}

/// Every customization leaf as `(path relative to services.desktop, value)`,
/// in option-tree order; unset nullable leaves are `Null`.
pub fn desktop_customization_leaves(raw: &RawDesktopSettings) -> Vec<(String, NixValue)> {
    let int = NixValue::Int;
    let s = |text: &str| NixValue::Str(text.to_owned());
    let mut leaves = vec![
        ("background.image".to_owned(), opt_null_str(&raw.background_image)),
        ("background.fit".to_owned(), s(&raw.background_fit)),
        ("background.color".to_owned(), opt_null_str(&raw.background_color)),
        ("theme.preset".to_owned(), s(&raw.theme_preset)),
    ];
    for role in ColorRole::ALL {
        leaves.push((
            format!("theme.colors.{}", role.key()),
            opt_null_str(&raw.theme_colors.get(role).cloned()),
        ));
    }
    leaves.extend([
        ("theme.borderWidth".to_owned(), int(raw.theme_border_width)),
        ("theme.window.cornerRadius".to_owned(), int(raw.theme_window_corner_radius)),
        ("theme.window.bevel.enable".to_owned(), NixValue::Bool(raw.theme_window_bevel_enable)),
        ("theme.menu.cornerRadius".to_owned(), int(raw.theme_menu_corner_radius)),
        ("theme.menu.itemCornerRadius".to_owned(), int(raw.theme_menu_item_corner_radius)),
        ("theme.menu.itemGap".to_owned(), int(raw.theme_menu_item_gap)),
        ("theme.menu.itemInset".to_owned(), int(raw.theme_menu_item_inset)),
        (
            "theme.menu.itemBevel.enable".to_owned(),
            NixValue::Bool(raw.theme_menu_item_bevel_enable),
        ),
        (
            "theme.menu.itemBevel.thickness".to_owned(),
            int(raw.theme_menu_item_bevel_thickness),
        ),
        (
            "theme.scrollbar.trackCornerRadius".to_owned(),
            int(raw.theme_scrollbar_track_corner_radius),
        ),
        (
            "theme.scrollbar.thumbCornerRadius".to_owned(),
            int(raw.theme_scrollbar_thumb_corner_radius),
        ),
        ("effects.dropShadow.enable".to_owned(), NixValue::Bool(raw.shadow_enable)),
        ("effects.dropShadow.offsetX".to_owned(), int(raw.shadow_offset_x)),
        ("effects.dropShadow.offsetY".to_owned(), int(raw.shadow_offset_y)),
        ("effects.dropShadow.radius".to_owned(), int(raw.shadow_radius)),
        ("effects.dropShadow.spread".to_owned(), int(raw.shadow_spread)),
        ("effects.dropShadow.color".to_owned(), s(&raw.shadow_color)),
        ("effects.dropShadow.opacity".to_owned(), int(raw.shadow_opacity)),
        ("effects.windowOpacity.focused".to_owned(), int(raw.opacity_focused)),
        ("effects.windowOpacity.unfocused".to_owned(), int(raw.opacity_unfocused)),
        ("shell.font.source".to_owned(), s(&raw.font_source)),
        ("shell.font.family".to_owned(), s(&raw.font_family)),
        ("shell.font.path".to_owned(), opt_null_str(&raw.font_path)),
        (
            "shell.font.fallbackPaths".to_owned(),
            NixValue::List(
                raw.font_fallback_paths.iter().map(|path| NixValue::Str(path.clone())).collect(),
            ),
        ),
        ("shell.font.scale".to_owned(), int(raw.font_scale)),
        ("shell.font.size".to_owned(), int(raw.font_size)),
        ("shell.font.lineSpacing".to_owned(), int(raw.font_line_spacing)),
        ("shell.font.padding".to_owned(), int(raw.font_padding)),
        ("shell.font.weight".to_owned(), s(&raw.font_weight)),
        ("shell.font.antialias".to_owned(), NixValue::Bool(raw.font_antialias)),
        ("shell.trueColor".to_owned(), NixValue::Bool(raw.true_color)),
        (
            "input.mouse.bindings".to_owned(),
            NixValue::List(raw.mouse_bindings.iter().map(|b| s(b)).collect()),
        ),
        ("input.mouse.chordWindowMs".to_owned(), int(raw.chord_window_ms)),
        ("input.mouse.chordSlopPx".to_owned(), int(raw.chord_slop_px)),
        (
            "input.scroll.linesPerStep".to_owned(),
            match &raw.scroll_lines_per_step {
                RawScrollStep::Int(n) => int(*n),
                RawScrollStep::Str(text) => s(text),
            },
        ),
        ("input.scroll.invert".to_owned(), NixValue::Bool(raw.scroll_invert)),
        ("input.scroll.followsPointer".to_owned(), NixValue::Bool(raw.scroll_follows_pointer)),
        ("input.scroll.wheel.enable".to_owned(), NixValue::Bool(raw.scroll_wheel_enable)),
        ("ornaments.enable".to_owned(), NixValue::Bool(raw.ornaments_enable)),
        ("ornaments.dwellDelayMs".to_owned(), int(raw.ornaments_dwell_delay_ms)),
        ("ornaments.growthTickMs".to_owned(), int(raw.ornaments_growth_tick_ms)),
        ("ornaments.defaultTheme".to_owned(), s(&raw.ornaments_default_theme)),
        ("ornaments.pillarLedges".to_owned(), s(&raw.ornaments_pillar_ledges)),
        ("ornaments.pillarFade".to_owned(), s(&raw.ornaments_pillar_fade)),
        ("ornaments.vineSway".to_owned(), NixValue::Bool(raw.ornaments_vine_sway)),
    ]);
    leaves
}

fn insert_dotted(map: &mut BTreeMap<String, AnnotatedValue>, path: &[&str], value: NixValue) {
    let span = || SourceSpan::synthetic("<normalized>");
    if let [leaf] = path {
        map.insert((*leaf).to_owned(), AnnotatedValue { value, span: span() });
        return;
    }
    let entry = map.entry(path[0].to_owned()).or_insert_with(|| AnnotatedValue {
        value: NixValue::Attrs(BTreeMap::new()),
        span: span(),
    });
    if let NixValue::Attrs(child) = &mut entry.value {
        insert_dotted(child, &path[1..], value);
    }
}

/// The desktop object of `normalizedSpec`: legacy flattened fields plus the
/// nested customization groups with raw values.
pub(super) fn desktop_normalized(desktop: &DesktopRole) -> NixValue {
    let mut map = BTreeMap::new();
    let flat = [
        (
            "autoLaunch",
            NixValue::List(desktop.auto_launch.iter().cloned().map(NixValue::Str).collect()),
        ),
        ("enable", NixValue::Bool(desktop.enable)),
        ("exportRemoteRio", NixValue::Bool(desktop.export_remote_rio)),
        ("localWorkspaces", NixValue::Int(desktop.local_workspaces.into())),
        ("vdbarEnable", NixValue::Bool(desktop.vdbar_enable)),
    ];
    for (key, value) in flat {
        insert_dotted(&mut map, &[key], value);
    }
    insert_dotted(
        &mut map,
        &["windowManager"],
        NixValue::Str(desktop.window_manager.clone()),
    );
    let bar = [
        ("enable", NixValue::Bool(desktop.bar.enable)),
        ("position", NixValue::Str(desktop.bar.position.clone())),
        ("separator", NixValue::Str(desktop.bar.separator.clone())),
        ("width", NixValue::Int(desktop.bar.width.into())),
        ("dateFormat", NixValue::Str(desktop.bar.date_format.clone())),
        ("showSysstat", NixValue::Bool(desktop.bar.show_sysstat)),
        ("showSwap", NixValue::Bool(desktop.bar.show_swap)),
    ];
    for (key, value) in bar {
        insert_dotted(&mut map, &["bar", key], value);
    }
    let plumber = [
        ("enableR9Enroll", NixValue::Bool(desktop.plumber.enable_r9_enroll)),
        ("enable", NixValue::Bool(desktop.plumber.enable)),
        (
            "rulesFiles",
            NixValue::List(desktop.plumber.rules_files.iter().cloned().map(NixValue::Str).collect()),
        ),
        (
            "extraRules",
            NixValue::List(desktop.plumber.extra_rules.iter().cloned().map(NixValue::Str).collect()),
        ),
    ];
    for (key, value) in plumber {
        insert_dotted(&mut map, &["plumber", key], value);
    }
    let fbcons = [
        ("enable", NixValue::Bool(desktop.fbcons.enable)),
        ("font", opt_null_str(&desktop.fbcons.font)),
    ];
    for (key, value) in fbcons {
        insert_dotted(&mut map, &["fbcons", key], value);
    }
    for (path, value) in desktop_customization_leaves(&desktop.settings.to_raw()) {
        insert_dotted(&mut map, &path.split('.').collect::<Vec<_>>(), value);
    }
    if !desktop.startup_windows.is_empty() {
        let span = || SourceSpan::synthetic("<normalized>");
        let windows: Vec<NixValue> = desktop
            .startup_windows
            .iter()
            .map(|window| {
                let geometry = |value: &GeometryValue| match value {
                    GeometryValue::Px(n) => NixValue::Int(*n),
                    GeometryValue::Text(text) => NixValue::Str(text.clone()),
                };
                let mut fields = BTreeMap::new();
                fields.insert(
                    "command".to_owned(),
                    AnnotatedValue { value: NixValue::Str(window.command.clone()), span: span() },
                );
                fields.insert(
                    "x".to_owned(),
                    AnnotatedValue { value: geometry(&window.x), span: span() },
                );
                fields.insert(
                    "y".to_owned(),
                    AnnotatedValue { value: geometry(&window.y), span: span() },
                );
                fields.insert(
                    "width".to_owned(),
                    AnnotatedValue { value: geometry(&window.width), span: span() },
                );
                fields.insert(
                    "height".to_owned(),
                    AnnotatedValue { value: geometry(&window.height), span: span() },
                );
                fields.insert(
                    "label".to_owned(),
                    AnnotatedValue {
                        value: window
                            .label
                            .clone()
                            .map_or(NixValue::Null, NixValue::Str),
                        span: span(),
                    },
                );
                fields.insert(
                    "workspace".to_owned(),
                    AnnotatedValue { value: NixValue::Int(window.workspace), span: span() },
                );
                NixValue::Attrs(fields)
            })
            .collect();
        insert_dotted(&mut map, &["startupWindows"], NixValue::List(windows));
    }
    NixValue::Attrs(map)
}

struct DesktopReader<'a> {
    map: &'a BTreeMap<String, AnnotatedValue>,
    prefix: &'static str,
}

impl<'a> DesktopReader<'a> {
    fn new(map: &'a BTreeMap<String, AnnotatedValue>, prefix: &'static str) -> Self {
        Self { map, prefix }
    }

    fn get(&self, path: &str) -> Result<Option<&AnnotatedValue>, NixCfgError> {
        let mut map = self.map;
        let segments: Vec<&str> = path.split('.').collect();
        for (index, segment) in segments.iter().enumerate() {
            let Some(annotated) = map.get(*segment) else { return Ok(None) };
            if index + 1 == segments.len() {
                return Ok(Some(annotated));
            }
            match &annotated.value {
                NixValue::Attrs(child) => map = child,
                other => {
                    return Err(desktop_type_error(
                        self.prefix,
                        &segments[..=index].join("."),
                        "attrset",
                        other,
                        annotated,
                    ));
                }
            }
        }
        Ok(None)
    }

    fn typed<T>(
        &self,
        path: &str,
        expected: &'static str,
        default: T,
        convert: impl Fn(&NixValue) -> Option<T>,
    ) -> Result<T, NixCfgError> {
        match self.get(path)? {
            None => Ok(default),
            Some(annotated) => convert(&annotated.value).ok_or_else(|| {
                desktop_type_error(self.prefix, path, expected, &annotated.value, annotated)
            }),
        }
    }

    fn string(&self, path: &str, default: &str) -> Result<String, NixCfgError> {
        self.typed(path, "string", default.to_owned(), |value| match value {
            NixValue::Str(text) => Some(text.clone()),
            _ => None,
        })
    }

    fn null_or_string(&self, path: &str) -> Result<Option<String>, NixCfgError> {
        self.typed(path, "null or string", None, |value| match value {
            NixValue::Null => Some(None),
            NixValue::Str(text) => Some(Some(text.clone())),
            _ => None,
        })
    }

    fn int(&self, path: &str, default: i64) -> Result<i64, NixCfgError> {
        self.typed(path, "int", default, |value| match value {
            NixValue::Int(number) => Some(*number),
            _ => None,
        })
    }

    fn boolean(&self, path: &str, default: bool) -> Result<bool, NixCfgError> {
        self.typed(path, "bool", default, |value| match value {
            NixValue::Bool(flag) => Some(*flag),
            _ => None,
        })
    }

    fn string_list(&self, path: &str) -> Result<Vec<String>, NixCfgError> {
        self.typed(path, "list of strings", Vec::new(), |value| match value {
            NixValue::List(items) => items
                .iter()
                .map(|item| match item {
                    NixValue::Str(text) => Some(text.clone()),
                    _ => None,
                })
                .collect(),
            _ => None,
        })
    }

    fn int_or_string(
        &self,
        path: &str,
        default: RawScrollStep,
    ) -> Result<RawScrollStep, NixCfgError> {
        self.typed(path, "int or string", default, |value| match value {
            NixValue::Int(number) => Some(RawScrollStep::Int(*number)),
            NixValue::Str(text) => Some(RawScrollStep::Str(text.clone())),
            _ => None,
        })
    }
}

fn desktop_type_error(
    prefix: &str,
    path: &str,
    expected: &'static str,
    found: &NixValue,
    annotated: &AnnotatedValue,
) -> NixCfgError {
    NixCfgError::TypeMismatch {
        attr_path: format!("{prefix}.{path}"),
        expected,
        found: found.type_name().to_owned(),
        span: Some(annotated.span.clone()),
    }
}

fn app_invariant(code: &'static str, message: impl Into<String>) -> NixCfgError {
    NixCfgError::SchemaInvariant { code, message: message.into() }
}

fn validate_desktop_subservices(d: &DesktopReader<'_>) -> Result<(), NixCfgError> {
    let _ = d.boolean("bar.enable", false)?;
    let position = d.string("bar.position", "br")?;
    if !matches!(position.as_str(), "tl" | "tr" | "bl" | "br" | "t" | "b") {
        return Err(app_invariant(
            "E_DESKTOP_BAR_POS",
            format!(
                "services.desktop.bar.position '{position}' must be one of tl, tr, bl, br, t, b"
            ),
        ));
    }
    let _ = d.string("bar.separator", " | ")?;
    let _ = d.int("bar.width", 0)?;
    let _ = d.string("bar.dateFormat", "%Y-%m-%d %H:%M")?;
    let _ = d.boolean("bar.showSysstat", true)?;
    let _ = d.boolean("bar.showSwap", true)?;

    let _ = d.boolean("plumber.enableR9Enroll", true)?;
    let _ = d.boolean("plumber.enable", false)?;
    let _ = d.string_list("plumber.rulesFiles")?;
    let _ = d.string_list("plumber.extraRules")?;

    let _ = d.boolean("fbcons.enable", false)?;
    let _ = d.null_or_string("fbcons.font")?;
    Ok(())
}

#[allow(dead_code)]
pub fn validate_audio_mux(audio: &BTreeMap<String, AnnotatedValue>) -> Result<(), NixCfgError> {
    let r = DesktopReader::new(audio, "services.audio");
    let sample_rate = r.int("mux.sampleRate", 48000)?;
    if !(8000..=192000).contains(&sample_rate) {
        return Err(app_invariant(
            "E_AUDIO_SAMPLE_RATE",
            format!("services.audio.mux.sampleRate {sample_rate} must be 8000..192000"),
        ));
    }
    let channels = r.int("mux.channels", 2)?;
    if !(1..=8).contains(&channels) {
        return Err(app_invariant(
            "E_AUDIO_CHANNELS",
            format!("services.audio.mux.channels {channels} must be 1..8"),
        ));
    }
    let _ = r.int("mux.bufferMs", 20)?;
    let _ = r.boolean("mux.enable", false)?;
    Ok(())
}

#[allow(dead_code)]
pub fn validate_webfs(webfs: &BTreeMap<String, AnnotatedValue>) -> Result<(), NixCfgError> {
    let r = DesktopReader::new(webfs, "services.webfs");
    let _ = r.boolean("enable", false)?;
    let _ = r.string("mountPoint", "/mnt/web")?;
    let _ = r.null_or_string("srvName")?;
    let _ = r.string("userAgent", "r9-webfs/1.0")?;
    let _ = r.int("timeoutMs", 30000)?;
    let max_redirects = r.int("maxRedirects", 10)?;
    if !(0..=32).contains(&max_redirects) {
        return Err(app_invariant(
            "E_WEBFS_REDIRECTS",
            format!("services.webfs.maxRedirects {max_redirects} must be 0..32"),
        ));
    }
    Ok(())
}

/// Typed projection of `services.desktop.startupWindows` (Contract C).
pub fn project_startup_windows(
    desktop: &BTreeMap<String, AnnotatedValue>,
) -> Result<Vec<StartupWindow>, NixCfgError> {
    let Some(annotated) = desktop.get("startupWindows") else {
        return Ok(Vec::new());
    };
    let NixValue::List(items) = &annotated.value else {
        return Err(NixCfgError::TypeMismatch {
            attr_path: "services.desktop.startupWindows".to_owned(),
            expected: "list of attrsets",
            found: annotated.value.type_name().to_owned(),
            span: Some(annotated.span.clone()),
        });
    };
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let prefix = format!("services.desktop.startupWindows[{index}]");
        let NixValue::Attrs(fields) = item else {
            return Err(NixCfgError::TypeMismatch {
                attr_path: prefix,
                expected: "attrset",
                found: item.type_name().to_owned(),
                span: Some(annotated.span.clone()),
            });
        };
        const FIELDS: [&str; 7] =
            ["command", "x", "y", "width", "height", "label", "workspace"];
        if let Some((key, field)) =
            fields.iter().find(|(key, _)| !FIELDS.contains(&key.as_str()))
        {
            return Err(NixCfgError::UnknownOption {
                attr_path: format!("{prefix}.{key}"),
                span: Some(field.span.clone()),
            });
        }
        let command = match fields.get("command") {
            Some(AnnotatedValue { value: NixValue::Str(text), .. }) => text.clone(),
            None => {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("{prefix}.command"),
                    expected: "non-null string",
                    found: "unset".to_owned(),
                    span: None,
                });
            }
            Some(annotated) => {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("{prefix}.command"),
                    expected: "string",
                    found: annotated.value.type_name().to_owned(),
                    span: Some(annotated.span.clone()),
                });
            }
        };
        let geometry = |field: &str| -> Result<GeometryValue, NixCfgError> {
            let path = format!("{prefix}.{field}");
            let Some(annotated) = fields.get(field) else {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: path,
                    expected: "int or string",
                    found: "unset".to_owned(),
                    span: None,
                });
            };
            match &annotated.value {
                NixValue::Int(number) => Ok(GeometryValue::Px(*number)),
                NixValue::Str(text) => Ok(GeometryValue::Text(text.clone())),
                other => Err(NixCfgError::TypeMismatch {
                    attr_path: path,
                    expected: "int or string",
                    found: other.type_name().to_owned(),
                    span: Some(annotated.span.clone()),
                }),
            }
        };
        let x = geometry("x")?;
        let y = geometry("y")?;
        let width = geometry("width")?;
        let height = geometry("height")?;
        let label = match fields.get("label") {
            None | Some(AnnotatedValue { value: NixValue::Null, .. }) => None,
            Some(AnnotatedValue { value: NixValue::Str(text), .. }) => Some(text.clone()),
            Some(annotated) => {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("{prefix}.label"),
                    expected: "null or string",
                    found: annotated.value.type_name().to_owned(),
                    span: Some(annotated.span.clone()),
                });
            }
        };
        let workspace = match fields.get("workspace") {
            None => 0,
            Some(AnnotatedValue { value: NixValue::Int(number), .. }) => *number,
            Some(annotated) => {
                return Err(NixCfgError::TypeMismatch {
                    attr_path: format!("{prefix}.workspace"),
                    expected: "int",
                    found: annotated.value.type_name().to_owned(),
                    span: Some(annotated.span.clone()),
                });
            }
        };
        out.push(StartupWindow { command, x, y, width, height, label, workspace });
    }
    Ok(out)
}

/// Typed projection of the evaluated customization tree.  Every type is
/// checked here, before `validate` performs any range or unsigned checks.
pub fn project_desktop_settings(
    desktop: &BTreeMap<String, AnnotatedValue>,
) -> Result<RawDesktopSettings, NixCfgError> {
    let d = DesktopReader::new(desktop, "services.desktop");
    validate_desktop_subservices(&d)?;
    let def = RawDesktopSettings::default();
    let mut theme_colors = BTreeMap::new();
    for role in ColorRole::ALL {
        if let Some(color) = d.null_or_string(&format!("theme.colors.{}", role.key()))? {
            theme_colors.insert(*role, color);
        }
    }
    Ok(RawDesktopSettings {
        background_image: d.null_or_string("background.image")?,
        background_fit: d.string("background.fit", &def.background_fit)?,
        background_color: d.null_or_string("background.color")?,
        theme_preset: d.string("theme.preset", &def.theme_preset)?,
        theme_colors,
        theme_border_width: d.int("theme.borderWidth", def.theme_border_width)?,
        theme_window_corner_radius: d.int(
            "theme.window.cornerRadius",
            def.theme_window_corner_radius,
        )?,
        theme_window_bevel_enable: d
            .boolean("theme.window.bevel.enable", def.theme_window_bevel_enable)?,
        theme_menu_corner_radius: d.int("theme.menu.cornerRadius", def.theme_menu_corner_radius)?,
        theme_menu_item_corner_radius: d.int(
            "theme.menu.itemCornerRadius",
            def.theme_menu_item_corner_radius,
        )?,
        theme_menu_item_gap: d.int("theme.menu.itemGap", def.theme_menu_item_gap)?,
        theme_menu_item_inset: d.int("theme.menu.itemInset", def.theme_menu_item_inset)?,
        theme_menu_item_bevel_enable: d
            .boolean("theme.menu.itemBevel.enable", def.theme_menu_item_bevel_enable)?,
        theme_menu_item_bevel_thickness: d.int(
            "theme.menu.itemBevel.thickness",
            def.theme_menu_item_bevel_thickness,
        )?,
        theme_scrollbar_track_corner_radius: d.int(
            "theme.scrollbar.trackCornerRadius",
            def.theme_scrollbar_track_corner_radius,
        )?,
        theme_scrollbar_thumb_corner_radius: d.int(
            "theme.scrollbar.thumbCornerRadius",
            def.theme_scrollbar_thumb_corner_radius,
        )?,
        shadow_enable: d.boolean("effects.dropShadow.enable", def.shadow_enable)?,
        shadow_offset_x: d.int("effects.dropShadow.offsetX", def.shadow_offset_x)?,
        shadow_offset_y: d.int("effects.dropShadow.offsetY", def.shadow_offset_y)?,
        shadow_radius: d.int("effects.dropShadow.radius", def.shadow_radius)?,
        shadow_spread: d.int("effects.dropShadow.spread", def.shadow_spread)?,
        shadow_color: d.string("effects.dropShadow.color", &def.shadow_color)?,
        shadow_opacity: d.int("effects.dropShadow.opacity", def.shadow_opacity)?,
        opacity_focused: d.int("effects.windowOpacity.focused", def.opacity_focused)?,
        opacity_unfocused: d.int("effects.windowOpacity.unfocused", def.opacity_unfocused)?,
        font_source: d.string("shell.font.source", &def.font_source)?,
        font_family: d.string("shell.font.family", &def.font_family)?,
        font_path: d.null_or_string("shell.font.path")?,
        font_fallback_paths: d.string_list("shell.font.fallbackPaths")?,
        font_scale: d.int("shell.font.scale", def.font_scale)?,
        font_size: d.int("shell.font.size", def.font_size)?,
        font_line_spacing: d.int("shell.font.lineSpacing", def.font_line_spacing)?,
        font_padding: d.int("shell.font.padding", def.font_padding)?,
        font_weight: d.string("shell.font.weight", &def.font_weight)?,
        font_antialias: d.boolean("shell.font.antialias", def.font_antialias)?,
        true_color: d.boolean("shell.trueColor", def.true_color)?,
        mouse_bindings: d.string_list("input.mouse.bindings")?,
        chord_window_ms: d.int("input.mouse.chordWindowMs", def.chord_window_ms)?,
        chord_slop_px: d.int("input.mouse.chordSlopPx", def.chord_slop_px)?,
        scroll_lines_per_step: d
            .int_or_string("input.scroll.linesPerStep", def.scroll_lines_per_step.clone())?,
        scroll_invert: d.boolean("input.scroll.invert", def.scroll_invert)?,
        scroll_follows_pointer: d
            .boolean("input.scroll.followsPointer", def.scroll_follows_pointer)?,
        scroll_wheel_enable: d.boolean("input.scroll.wheel.enable", def.scroll_wheel_enable)?,
        ornaments_enable: d.boolean("ornaments.enable", def.ornaments_enable)?,
        ornaments_dwell_delay_ms: d
            .int("ornaments.dwellDelayMs", def.ornaments_dwell_delay_ms)?,
        ornaments_growth_tick_ms: d
            .int("ornaments.growthTickMs", def.ornaments_growth_tick_ms)?,
        ornaments_default_theme: d
            .string("ornaments.defaultTheme", &def.ornaments_default_theme)?,
        ornaments_pillar_ledges: d
            .string("ornaments.pillarLedges", &def.ornaments_pillar_ledges)?,
        ornaments_pillar_fade: d.string("ornaments.pillarFade", &def.ornaments_pillar_fade)?,
        ornaments_vine_sway: d.boolean("ornaments.vineSway", def.ornaments_vine_sway)?,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::Path;

    use crate::imports::{MemoryLoader, StdFsLoader};
    use crate::merge::ModuleFixpoint;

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
                  networking = {{ sysname = "desk"; domain = "glenda.r9"; }};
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
    fn desktop_subservice_option_defaults_match_contract() {
        let bar = child(&DESKTOP, "bar");
        assert_eq!(child(bar, "enable").default, DefaultRule::Bool(false));
        assert_eq!(child(bar, "position").default, DefaultRule::Str("br"));
        assert_eq!(child(bar, "separator").default, DefaultRule::Str(" | "));
        assert_eq!(child(bar, "width").default, DefaultRule::Int(0));
        assert_eq!(child(bar, "dateFormat").default, DefaultRule::Str("%Y-%m-%d %H:%M"));
        assert_eq!(child(bar, "showSysstat").default, DefaultRule::Bool(true));
        assert_eq!(child(bar, "showSwap").default, DefaultRule::Bool(true));

        let plumber = child(&DESKTOP, "plumber");
        assert_eq!(child(plumber, "enableR9Enroll").default, DefaultRule::Bool(true));
        assert_eq!(child(plumber, "enable").default, DefaultRule::AudioEnable);
        assert_eq!(
            child(plumber, "rulesFiles").default,
            DefaultRule::List(&["/sys/lib/plumb/basic"])
        );
        assert_eq!(child(plumber, "extraRules").default, DefaultRule::List(&[]));

        let fbcons = child(&DESKTOP, "fbcons");
        assert_eq!(child(fbcons, "enable").default, DefaultRule::Bool(false));
        assert_eq!(child(fbcons, "font").default, DefaultRule::Null);

        let mux = child(&AUDIO, "mux");
        assert_eq!(child(mux, "enable").default, DefaultRule::AudioMuxEnable);
        assert_eq!(child(mux, "sampleRate").default, DefaultRule::Int(48000));
        assert_eq!(child(mux, "channels").default, DefaultRule::Int(2));
        assert_eq!(child(mux, "bufferMs").default, DefaultRule::Int(20));

        assert_eq!(child(&WEBFS, "enable").default, DefaultRule::AudioEnable);
        assert_eq!(child(&WEBFS, "mountPoint").default, DefaultRule::Str("/mnt/web"));
        assert_eq!(child(&WEBFS, "srvName").default, DefaultRule::Str("webfs"));
        assert_eq!(child(&WEBFS, "userAgent").default, DefaultRule::Str("r9-webfs/1.0"));
        assert_eq!(child(&WEBFS, "timeoutMs").default, DefaultRule::Int(30000));
        assert_eq!(child(&WEBFS, "maxRedirects").default, DefaultRule::Int(10));

        assert_eq!(child(&UPAS, "enable").default, DefaultRule::Bool(false));
        assert_eq!(child(&UPAS, "maildir").default, DefaultRule::Str("/mail/box"));
        assert_eq!(child(&UPAS, "faceDict").default, DefaultRule::Str("/lib/face/.dict"));
        let imap = child(&UPAS, "imap");
        assert_eq!(child(imap, "enable").default, DefaultRule::Bool(false));
        assert_eq!(child(imap, "listenAddr").default, DefaultRule::Str("tcp!*!143"));
        let smtp = child(&UPAS, "smtp");
        assert_eq!(child(smtp, "enable").default, DefaultRule::Bool(false));

        assert_eq!(child(&CHAT, "enable").default, DefaultRule::Bool(false));
        assert_eq!(child(&CHAT, "srvName").default, DefaultRule::Str("chat"));
    }

    #[test]
    fn valid_bar_webfs_upas_fixture_evaluates_and_validates() {
        let path = repo_root().join("gates/nixcfg/fixtures/valid-bar-webfs-upas.nix");
        crate::evaluate_node_config(&StdFsLoader, path.to_str().expect("fixture path"), "x86_64")
            .expect("valid fixture");
        let root = fixture_root("valid-bar-webfs-upas.nix");
        let webfs = submap(submap(&root, "services"), "webfs");
        validate_webfs(webfs).expect("valid webfs");
        let audio = submap(submap(&root, "services"), "audio");
        validate_audio_mux(audio).expect("valid audio.mux");
    }

    #[test]
    fn invalid_bar_pos_fixture_reports_documented_code() {
        let path = repo_root().join("gates/nixcfg/fixtures/invalid-bar-pos.nix");
        let err = crate::evaluate_node_config(
            &StdFsLoader,
            path.to_str().expect("fixture path"),
            "x86_64",
        )
        .expect_err("invalid bar position must fail");
        assert_eq!(err.schema_code(), Some("E_DESKTOP_BAR_POS"), "{err}");
    }

    #[test]
    fn invalid_webfs_redirects_fixture_reports_documented_code() {
        let root = fixture_root("invalid-webfs-redirects.nix");
        let webfs = submap(submap(&root, "services"), "webfs");
        let err = validate_webfs(webfs).expect_err("invalid maxRedirects must fail");
        assert_eq!(err.schema_code(), Some("E_WEBFS_REDIRECTS"), "{err}");
    }

    #[test]
    fn audio_mux_sample_rate_and_channels_ranges_are_checked() {
        let root = memory_root("services.audio.mux = { sampleRate = 7999; };");
        let audio = submap(submap(&root, "services"), "audio");
        let err = validate_audio_mux(audio).expect_err("sampleRate below 8000");
        assert_eq!(err.schema_code(), Some("E_AUDIO_SAMPLE_RATE"), "{err}");

        let root = memory_root("services.audio.mux = { sampleRate = 192001; };");
        let audio = submap(submap(&root, "services"), "audio");
        let err = validate_audio_mux(audio).expect_err("sampleRate above 192000");
        assert_eq!(err.schema_code(), Some("E_AUDIO_SAMPLE_RATE"), "{err}");

        let root = memory_root("services.audio.mux = { channels = 9; };");
        let audio = submap(submap(&root, "services"), "audio");
        let err = validate_audio_mux(audio).expect_err("channels above 8");
        assert_eq!(err.schema_code(), Some("E_AUDIO_CHANNELS"), "{err}");
    }
}
