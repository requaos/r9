//! Versioned `svc/desktop.cfg` text codec (design §3.2, `CONTRACT.md`).

use crate::color::ColorRole;
use crate::settings::{
    DesktopSettings, RawDesktopSettings, RawScrollStep, validate, validate_fallback_paths,
};
use crate::startup::{GeometryValue, StartupWindow, validate_startup_windows};
use core::fmt;

pub const WIRE_VERSION: u32 = 1;
pub const MAX_FILE_BYTES: usize = 64 * 1024;

/// Pre-existing launch metadata; reload never replays launches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchMeta {
    pub vdbar: bool,
    pub workspaces: u32,
    pub autolaunch: Vec<String>,
    pub startup_windows: Vec<StartupWindow>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopFile {
    pub launch: LaunchMeta,
    pub settings: DesktopSettings,
    /// True when decoded from a headerless pre-v1 file.
    pub legacy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    TooLarge,
    InvalidUtf8,
    CarriageReturn,
    UnsupportedVersion(String),
    MissingEquals {
        line: usize,
    },
    BadEscape {
        line: usize,
    },
    UnknownKey {
        line: usize,
        key: String,
    },
    DuplicateKey {
        line: usize,
        key: String,
    },
    MissingKey(&'static str),
    BadValue {
        line: usize,
        key: String,
    },
    /// Decoded values failed `settings::validate`.
    Invalid(crate::DesktopError),
    /// `legacy: true` on encode with non-default settings.
    LegacyCustomized,
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecError::TooLarge => write!(f, "desktop.cfg exceeds {MAX_FILE_BYTES} bytes"),
            CodecError::InvalidUtf8 => f.write_str("desktop.cfg is not UTF-8"),
            CodecError::CarriageReturn => f.write_str("desktop.cfg contains CR"),
            CodecError::UnsupportedVersion(v) => write!(f, "unsupported desktop.cfg version {v:?}"),
            CodecError::MissingEquals { line } => write!(f, "line {line}: expected key=value"),
            CodecError::BadEscape { line } => write!(f, "line {line}: malformed %HH escape"),
            CodecError::UnknownKey { line, key } => write!(f, "line {line}: unknown key {key:?}"),
            CodecError::DuplicateKey { line, key } => {
                write!(f, "line {line}: duplicate key {key:?}")
            }
            CodecError::MissingKey(key) => write!(f, "missing key {key:?}"),
            CodecError::BadValue { line, key } => write!(f, "line {line}: bad value for {key:?}"),
            CodecError::Invalid(e) => write!(f, "{e}"),
            CodecError::LegacyCustomized => {
                f.write_str("a legacy desktop.cfg cannot carry customization")
            }
        }
    }
}

impl std::error::Error for CodecError {}

/// Dotted wire keys of the fixed scalar leaves, bytewise sorted, and whether
/// each may be omitted (null, or optional keys at their defaults).
const FIXED_KEYS: [(&str, bool); 47] = [
    ("background.color", true),
    ("background.fit", false),
    ("background.image", true),
    ("effects.dropShadow.color", false),
    ("effects.dropShadow.enable", false),
    ("effects.dropShadow.offsetX", false),
    ("effects.dropShadow.offsetY", false),
    ("effects.dropShadow.opacity", false),
    ("effects.dropShadow.radius", false),
    ("effects.dropShadow.spread", false),
    ("effects.windowOpacity.focused", false),
    ("effects.windowOpacity.unfocused", false),
    ("input.mouse.chordSlopPx", false),
    ("input.mouse.chordWindowMs", false),
    ("input.scroll.followsPointer", false),
    ("input.scroll.invert", false),
    ("input.scroll.linesPerStep", false),
    ("input.scroll.wheel.enable", true),
    ("ornaments.defaultTheme", true),
    ("ornaments.dwellDelayMs", true),
    ("ornaments.enable", true),
    ("ornaments.growthTickMs", true),
    ("ornaments.pillarFade", true),
    ("ornaments.pillarLedges", true),
    ("ornaments.vineSway", true),
    ("shell.font.antialias", false),
    ("shell.font.family", false),
    ("shell.font.lineSpacing", false),
    ("shell.font.padding", false),
    ("shell.font.path", true),
    ("shell.font.scale", false),
    ("shell.font.size", false),
    ("shell.font.source", false),
    ("shell.font.weight", false),
    ("shell.trueColor", true),
    ("theme.borderWidth", false),
    ("theme.menu.cornerRadius", true),
    ("theme.menu.itemBevel.enable", true),
    ("theme.menu.itemBevel.thickness", true),
    ("theme.menu.itemCornerRadius", true),
    ("theme.menu.itemGap", true),
    ("theme.menu.itemInset", true),
    ("theme.preset", false),
    ("theme.scrollbar.thumbCornerRadius", true),
    ("theme.scrollbar.trackCornerRadius", true),
    ("theme.window.bevel.enable", true),
    ("theme.window.cornerRadius", true),
];

/// `theme.colors.<key>` in `ColorRole::ALL` order.
const COLOR_KEYS: [&str; ColorRole::COUNT] = [
    "theme.colors.desktop",
    "theme.colors.windowBg",
    "theme.colors.windowBgUnfocused",
    "theme.colors.windowFg",
    "theme.colors.cursor",
    "theme.colors.focusBorder",
    "theme.colors.idleBorder",
    "theme.colors.scrollBg",
    "theme.colors.scrollThumb",
    "theme.colors.scrollRule",
    "theme.colors.menuBg",
    "theme.colors.menuItemBg",
    "theme.colors.menuBorder",
    "theme.colors.menuHover",
    "theme.colors.menuText",
    "theme.colors.menuHoverText",
    "theme.colors.sweep",
    "theme.colors.selectionBg",
    "theme.colors.selectionFg",
    "theme.colors.pointerFill",
    "theme.colors.pointerOutline",
    "theme.colors.titleBg",
    "theme.colors.titleFocused",
    "theme.colors.titleIdle",
    "theme.colors.gpuPlaceholder",
    "theme.colors.vdbarBg",
    "theme.colors.vdbarActive",
    "theme.colors.vdbarTab",
    "theme.colors.vdbarText",
    "theme.colors.vdbarBadge",
];

const BINDINGS_KEY: &str = "input.mouse.bindings";
const FALLBACK_PATHS_KEY: &str = "shell.font.fallbackPaths";
const STARTUP_WINDOW_KEY: &str = "startupWindow";
const STARTUP_WINDOW_FIELDS: [&str; 7] =
    ["command", "x", "y", "width", "height", "label", "workspace"];

fn needs_escape(b: u8) -> bool {
    b == b'%' || b < 0x20 || b == 0x7F
}

fn needs_escape_field(b: u8) -> bool {
    b == b'%' || b <= 0x20 || b == 0x7F
}

fn escape_field(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() && needs_escape_field(c as u8) {
            out.push_str(&format!("%{:02X}", c as u8));
        } else {
            out.push(c);
        }
    }
    out
}

fn unescape_field(v: &str) -> Result<String, ()> {
    let bytes = v.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            let hi = bytes.get(i + 1).copied().and_then(hex_digit);
            let lo = bytes.get(i + 2).copied().and_then(hex_digit);
            match (hi, lo) {
                (Some(hi), Some(lo)) if needs_escape_field(hi << 4 | lo) => {
                    out.push(hi << 4 | lo);
                }
                _ => return Err(()),
            }
            i += 3;
        } else if needs_escape_field(b) {
            return Err(());
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() && needs_escape(c as u8) {
            out.push_str(&format!("%{:02X}", c as u8));
        } else {
            out.push(c);
        }
    }
    out
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// Only canonical escapes (uppercase, of a byte that must be escaped) are accepted.
fn unescape(v: &str, line: usize, key: &str) -> Result<String, CodecError> {
    let bytes = v.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            let hi = bytes.get(i + 1).copied().and_then(hex_digit);
            let lo = bytes.get(i + 2).copied().and_then(hex_digit);
            match (hi, lo) {
                (Some(hi), Some(lo)) if needs_escape(hi << 4 | lo) => out.push(hi << 4 | lo),
                _ => return Err(CodecError::BadEscape { line }),
            }
            i += 3;
        } else if needs_escape(b) {
            return Err(CodecError::BadValue { line, key: key.to_string() });
        } else {
            out.push(b);
            i += 1;
        }
    }
    // Escapes only produce ASCII, so the result stays valid UTF-8.
    String::from_utf8(out).map_err(|_| CodecError::InvalidUtf8)
}

fn parse_int(v: &str) -> Option<i64> {
    let digits = v.strip_prefix('-').unwrap_or(v);
    let canonical = v == "0"
        || (!digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit())
            && !digits.starts_with('0'));
    if canonical { v.parse().ok() } else { None }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

enum Wire {
    Bool(bool),
    Int(i64),
    Str(String),
}

fn scalars(r: &RawDesktopSettings, settings: &DesktopSettings) -> Vec<(&'static str, Wire)> {
    use Wire::{Bool, Int, Str};
    let mut out = Vec::new();
    let mut opt = |key: &'static str, v: &Option<String>| {
        if let Some(v) = v {
            out.push((key, Str(v.clone())));
        }
    };
    opt("background.color", &r.background_color);
    opt("background.image", &r.background_image);
    opt("shell.font.path", &r.font_path);
    if !r.scroll_wheel_enable {
        out.push(("input.scroll.wheel.enable", Bool(false)));
    }
    if !settings.shell.true_color {
        out.push(("shell.trueColor", Bool(false)));
    }
    if r.ornaments_default_theme != "by-label" {
        out.push(("ornaments.defaultTheme", Str(r.ornaments_default_theme.clone())));
    }
    if r.ornaments_dwell_delay_ms != 10000 {
        out.push(("ornaments.dwellDelayMs", Int(r.ornaments_dwell_delay_ms)));
    }
    if r.ornaments_enable {
        out.push(("ornaments.enable", Bool(true)));
    }
    if r.ornaments_growth_tick_ms != 125 {
        out.push(("ornaments.growthTickMs", Int(r.ornaments_growth_tick_ms)));
    }
    if r.ornaments_pillar_fade != "bayer-dither" {
        out.push(("ornaments.pillarFade", Str(r.ornaments_pillar_fade.clone())));
    }
    if r.ornaments_pillar_ledges != "windows" {
        out.push(("ornaments.pillarLedges", Str(r.ornaments_pillar_ledges.clone())));
    }
    if r.ornaments_vine_sway {
        out.push(("ornaments.vineSway", Bool(true)));
    }
    if r.theme_window_corner_radius != 0 {
        out.push(("theme.window.cornerRadius", Int(r.theme_window_corner_radius)));
    }
    if r.theme_window_bevel_enable {
        out.push(("theme.window.bevel.enable", Bool(true)));
    }
    if r.theme_menu_corner_radius != 0 {
        out.push(("theme.menu.cornerRadius", Int(r.theme_menu_corner_radius)));
    }
    if r.theme_menu_item_corner_radius != 0 {
        out.push(("theme.menu.itemCornerRadius", Int(r.theme_menu_item_corner_radius)));
    }
    if r.theme_menu_item_gap != 0 {
        out.push(("theme.menu.itemGap", Int(r.theme_menu_item_gap)));
    }
    if r.theme_menu_item_inset != 0 {
        out.push(("theme.menu.itemInset", Int(r.theme_menu_item_inset)));
    }
    if r.theme_menu_item_bevel_enable {
        out.push(("theme.menu.itemBevel.enable", Bool(true)));
    }
    if r.theme_menu_item_bevel_thickness != 1 {
        out.push(("theme.menu.itemBevel.thickness", Int(r.theme_menu_item_bevel_thickness)));
    }
    if r.theme_scrollbar_track_corner_radius != 0 {
        out.push(("theme.scrollbar.trackCornerRadius", Int(r.theme_scrollbar_track_corner_radius)));
    }
    if r.theme_scrollbar_thumb_corner_radius != 0 {
        out.push(("theme.scrollbar.thumbCornerRadius", Int(r.theme_scrollbar_thumb_corner_radius)));
    }
    out.extend([
        ("background.fit", Str(r.background_fit.clone())),
        ("effects.dropShadow.color", Str(r.shadow_color.clone())),
        ("effects.dropShadow.enable", Bool(r.shadow_enable)),
        ("effects.dropShadow.offsetX", Int(r.shadow_offset_x)),
        ("effects.dropShadow.offsetY", Int(r.shadow_offset_y)),
        ("effects.dropShadow.opacity", Int(r.shadow_opacity)),
        ("effects.dropShadow.radius", Int(r.shadow_radius)),
        ("effects.dropShadow.spread", Int(r.shadow_spread)),
        ("effects.windowOpacity.focused", Int(r.opacity_focused)),
        ("effects.windowOpacity.unfocused", Int(r.opacity_unfocused)),
        ("input.mouse.chordSlopPx", Int(r.chord_slop_px)),
        ("input.mouse.chordWindowMs", Int(r.chord_window_ms)),
        ("input.scroll.followsPointer", Bool(r.scroll_follows_pointer)),
        ("input.scroll.invert", Bool(r.scroll_invert)),
        (
            "input.scroll.linesPerStep",
            match &r.scroll_lines_per_step {
                RawScrollStep::Int(n) => Int(*n),
                RawScrollStep::Str(s) => Str(s.clone()),
            },
        ),
        ("shell.font.antialias", Bool(r.font_antialias)),
        ("shell.font.family", Str(r.font_family.clone())),
        ("shell.font.lineSpacing", Int(r.font_line_spacing)),
        ("shell.font.padding", Int(r.font_padding)),
        ("shell.font.scale", Int(r.font_scale)),
        ("shell.font.size", Int(r.font_size)),
        ("shell.font.source", Str(r.font_source.clone())),
        ("shell.font.weight", Str(r.font_weight.clone())),
        ("theme.borderWidth", Int(r.theme_border_width)),
        ("theme.preset", Str(r.theme_preset.clone())),
    ]);
    for (role, v) in &r.theme_colors {
        out.push((COLOR_KEYS[*role as usize], Str(v.clone())));
    }
    out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    out
}

fn finish(text: String) -> Result<Vec<u8>, CodecError> {
    if text.len() > MAX_FILE_BYTES {
        return Err(CodecError::TooLarge);
    }
    Ok(text.into_bytes())
}

fn launch_header(launch: &LaunchMeta) -> String {
    format!("vdbar={}\nworkspaces={}\n", launch.vdbar, launch.workspaces)
}

fn encode_geometry(value: &GeometryValue) -> String {
    match value {
        GeometryValue::Px(n) => n.to_string(),
        GeometryValue::Text(text) => escape_field(text),
    }
}

fn encode_startup_window(window: &StartupWindow) -> String {
    let label = window.label.as_deref().map(escape_field).unwrap_or_default();
    format!(
        "{STARTUP_WINDOW_KEY}=command={} x={} y={} width={} height={} label={} workspace={}",
        escape_field(&window.command),
        encode_geometry(&window.x),
        encode_geometry(&window.y),
        encode_geometry(&window.width),
        encode_geometry(&window.height),
        label,
        window.workspace,
    )
}

fn decode_geometry(v: &str) -> Result<GeometryValue, ()> {
    if let Some(n) = parse_int(v) {
        Ok(GeometryValue::Px(n))
    } else {
        Ok(GeometryValue::Text(unescape_field(v)?))
    }
}

fn decode_startup_window(v: &str, line: usize) -> Result<StartupWindow, CodecError> {
    let bad = || CodecError::BadValue { line, key: STARTUP_WINDOW_KEY.into() };
    let fields: Vec<&str> = v.split(' ').collect();
    if fields.len() != STARTUP_WINDOW_FIELDS.len() {
        return Err(bad());
    }
    let mut values = [""; 7];
    for ((expected, field), slot) in
        STARTUP_WINDOW_FIELDS.iter().zip(fields.iter()).zip(values.iter_mut())
    {
        let (key, value) = field.split_once('=').ok_or_else(bad)?;
        if key != *expected {
            return Err(bad());
        }
        *slot = value;
    }
    let command = unescape_field(values[0]).map_err(|_| bad())?;
    let x = decode_geometry(values[1]).map_err(|_| bad())?;
    let y = decode_geometry(values[2]).map_err(|_| bad())?;
    let width = decode_geometry(values[3]).map_err(|_| bad())?;
    let height = decode_geometry(values[4]).map_err(|_| bad())?;
    let label = if values[5].is_empty() {
        None
    } else {
        Some(unescape_field(values[5]).map_err(|_| bad())?)
    };
    let workspace = parse_int(values[6]).ok_or_else(bad)?;
    Ok(StartupWindow { command, x, y, width, height, label, workspace })
}

/// Deterministic bytes; same input → same output on every host.  A
/// `legacy` file is written in the exact headerless pre-v1 form.
pub fn encode(file: &DesktopFile) -> Result<Vec<u8>, CodecError> {
    if file.legacy {
        if file.settings != DesktopSettings::default()
            || !file.launch.startup_windows.is_empty()
        {
            return Err(CodecError::LegacyCustomized);
        }
        let mut text = launch_header(&file.launch);
        for (i, app) in file.launch.autolaunch.iter().enumerate() {
            if app.bytes().any(|b| b < 0x20 || b == 0x7F) {
                return Err(CodecError::BadValue { line: 3 + i, key: "autolaunch".into() });
            }
            text.push_str(&format!("autolaunch={app}\n"));
        }
        return finish(text);
    }
    let raw = file.settings.to_raw();
    validate(&raw).map_err(CodecError::Invalid)?;
    validate_fallback_paths(&file.settings.shell.font.fallback_paths)
        .map_err(CodecError::Invalid)?;
    validate_startup_windows(&file.launch.startup_windows).map_err(CodecError::Invalid)?;
    let mut text = format!("version={WIRE_VERSION}\n");
    text.push_str(&launch_header(&file.launch));
    for app in &file.launch.autolaunch {
        text.push_str(&format!("autolaunch={}\n", escape(app)));
    }
    for window in &file.launch.startup_windows {
        text.push_str(&encode_startup_window(window));
        text.push('\n');
    }
    for (key, value) in scalars(&raw, &file.settings) {
        let value = match value {
            Wire::Bool(b) => b.to_string(),
            Wire::Int(n) => n.to_string(),
            Wire::Str(s) => escape(&s),
        };
        text.push_str(&format!("{key}={value}\n"));
    }
    for b in &raw.mouse_bindings {
        text.push_str(&format!("{BINDINGS_KEY}={}\n", escape(b)));
    }
    for p in &file.settings.shell.font.fallback_paths {
        text.push_str(&format!("{FALLBACK_PATHS_KEY}={}\n", escape(p)));
    }
    finish(text)
}

fn static_key(key: &str) -> Option<&'static str> {
    FIXED_KEYS.iter().map(|(k, _)| *k).chain(COLOR_KEYS).find(|k| *k == key)
}

fn apply(
    r: &mut RawDesktopSettings,
    key: &'static str,
    v: &str,
    line: usize,
) -> Result<(), CodecError> {
    let bad = || CodecError::BadValue { line, key: key.to_string() };
    let string = || unescape(v, line, key);
    let int = || parse_int(v).ok_or_else(bad);
    let boolean = || parse_bool(v).ok_or_else(bad);
    match key {
        "background.color" => r.background_color = Some(string()?),
        "background.fit" => r.background_fit = string()?,
        "background.image" => r.background_image = Some(string()?),
        "effects.dropShadow.color" => r.shadow_color = string()?,
        "effects.dropShadow.enable" => r.shadow_enable = boolean()?,
        "effects.dropShadow.offsetX" => r.shadow_offset_x = int()?,
        "effects.dropShadow.offsetY" => r.shadow_offset_y = int()?,
        "effects.dropShadow.opacity" => r.shadow_opacity = int()?,
        "effects.dropShadow.radius" => r.shadow_radius = int()?,
        "effects.dropShadow.spread" => r.shadow_spread = int()?,
        "effects.windowOpacity.focused" => r.opacity_focused = int()?,
        "effects.windowOpacity.unfocused" => r.opacity_unfocused = int()?,
        "input.mouse.chordSlopPx" => r.chord_slop_px = int()?,
        "input.mouse.chordWindowMs" => r.chord_window_ms = int()?,
        "input.scroll.followsPointer" => r.scroll_follows_pointer = boolean()?,
        "input.scroll.invert" => r.scroll_invert = boolean()?,
        "input.scroll.linesPerStep" => {
            r.scroll_lines_per_step = match parse_int(v) {
                Some(n) => RawScrollStep::Int(n),
                None => RawScrollStep::Str(string()?),
            }
        }
        "input.scroll.wheel.enable" => r.scroll_wheel_enable = boolean()?,
        "ornaments.defaultTheme" => r.ornaments_default_theme = string()?,
        "ornaments.dwellDelayMs" => r.ornaments_dwell_delay_ms = int()?,
        "ornaments.enable" => r.ornaments_enable = boolean()?,
        "ornaments.growthTickMs" => r.ornaments_growth_tick_ms = int()?,
        "ornaments.pillarFade" => r.ornaments_pillar_fade = string()?,
        "ornaments.pillarLedges" => r.ornaments_pillar_ledges = string()?,
        "ornaments.vineSway" => r.ornaments_vine_sway = boolean()?,
        "shell.font.antialias" => r.font_antialias = boolean()?,
        "shell.font.family" => r.font_family = string()?,
        "shell.font.lineSpacing" => r.font_line_spacing = int()?,
        "shell.font.padding" => r.font_padding = int()?,
        "shell.font.path" => r.font_path = Some(string()?),
        "shell.font.scale" => r.font_scale = int()?,
        "shell.font.size" => r.font_size = int()?,
        "shell.font.source" => r.font_source = string()?,
        "shell.font.weight" => r.font_weight = string()?,
        "theme.borderWidth" => r.theme_border_width = int()?,
        "theme.window.cornerRadius" => r.theme_window_corner_radius = int()?,
        "theme.window.bevel.enable" => r.theme_window_bevel_enable = boolean()?,
        "theme.menu.cornerRadius" => r.theme_menu_corner_radius = int()?,
        "theme.menu.itemCornerRadius" => r.theme_menu_item_corner_radius = int()?,
        "theme.menu.itemGap" => r.theme_menu_item_gap = int()?,
        "theme.menu.itemInset" => r.theme_menu_item_inset = int()?,
        "theme.menu.itemBevel.enable" => r.theme_menu_item_bevel_enable = boolean()?,
        "theme.menu.itemBevel.thickness" => r.theme_menu_item_bevel_thickness = int()?,
        "theme.scrollbar.trackCornerRadius" => r.theme_scrollbar_track_corner_radius = int()?,
        "theme.scrollbar.thumbCornerRadius" => r.theme_scrollbar_thumb_corner_radius = int()?,
        "theme.preset" => r.theme_preset = string()?,
        color => {
            let i = COLOR_KEYS
                .iter()
                .position(|k| *k == color)
                .expect("static_key returned a colour key");
            r.theme_colors.insert(ColorRole::ALL[i], string()?);
        }
    }
    Ok(())
}

pub fn decode(bytes: &[u8]) -> Result<DesktopFile, CodecError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(CodecError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| CodecError::InvalidUtf8)?;
    if text.contains('\r') {
        return Err(CodecError::CarriageReturn);
    }
    let lines: Vec<&str> = if text.is_empty() {
        Vec::new()
    } else {
        text.strip_suffix('\n').unwrap_or(text).split('\n').collect()
    };
    let legacy = match lines.first().and_then(|l| l.strip_prefix("version=")) {
        Some(v) if v == WIRE_VERSION.to_string() => false,
        Some(v) => return Err(CodecError::UnsupportedVersion(v.to_string())),
        None => true,
    };

    let mut vdbar = None;
    let mut workspaces = None;
    let mut autolaunch = Vec::new();
    let mut startup_windows = Vec::new();
    // Omittable leaves start at their defaults (null, wheel on), bindings empty; required scalars are checked below.
    let mut raw = RawDesktopSettings::default();
    let mut seen = std::collections::BTreeSet::new();
    let mut fallback_paths: Vec<String> = Vec::new();
    let mut true_color: Option<bool> = None;

    for (idx, l) in lines.iter().enumerate().skip(usize::from(!legacy)) {
        let line = idx + 1;
        let (key, v) = l.split_once('=').ok_or(CodecError::MissingEquals { line })?;
        let bad = || CodecError::BadValue { line, key: key.to_string() };
        let dup = || CodecError::DuplicateKey { line, key: key.to_string() };
        match key {
            "vdbar" => {
                if vdbar.replace(parse_bool(v).ok_or_else(bad)?).is_some() {
                    return Err(dup());
                }
            }
            "workspaces" => {
                let n = parse_int(v).and_then(|n| u32::try_from(n).ok()).ok_or_else(bad)?;
                if workspaces.replace(n).is_some() {
                    return Err(dup());
                }
            }
            "autolaunch" if legacy => {
                if v.bytes().any(|b| b < 0x20 || b == 0x7F) {
                    return Err(bad());
                }
                autolaunch.push(v.to_string());
            }
            "autolaunch" => autolaunch.push(unescape(v, line, key)?),
            "version" if !legacy => return Err(dup()),
            _ if legacy => return Err(CodecError::UnknownKey { line, key: key.to_string() }),
            STARTUP_WINDOW_KEY => {
                startup_windows.push(decode_startup_window(v, line)?);
            }
            BINDINGS_KEY => raw.mouse_bindings.push(unescape(v, line, key)?),
            FALLBACK_PATHS_KEY => fallback_paths.push(unescape(v, line, key)?),
            "shell.trueColor" if !legacy => {
                let value = parse_bool(v).ok_or_else(bad)?;
                if !seen.insert("shell.trueColor") {
                    return Err(dup());
                }
                true_color = Some(value);
            }
            _ => {
                let key = static_key(key)
                    .ok_or_else(|| CodecError::UnknownKey { line, key: key.to_string() })?;
                if !seen.insert(key) {
                    return Err(dup());
                }
                apply(&mut raw, key, v, line)?;
            }
        }
    }

    let vdbar = vdbar.ok_or(CodecError::MissingKey("vdbar"))?;
    let workspaces = workspaces.ok_or(CodecError::MissingKey("workspaces"))?;
    if let Some((key, _)) =
        FIXED_KEYS.iter().find(|(k, omittable)| !omittable && !legacy && !seen.contains(k))
    {
        return Err(CodecError::MissingKey(key));
    }
    if !legacy {
        #[cfg(feature = "shell-ext")]
        {
            raw.font_fallback_paths = fallback_paths.clone();
            raw.true_color = true_color.unwrap_or(true);
        }
    }
    let mut settings = if legacy {
        DesktopSettings::default()
    } else {
        validate(&raw).map_err(CodecError::Invalid)?
    };
    if !legacy {
        #[cfg(not(feature = "shell-ext"))]
        validate_fallback_paths(&fallback_paths).map_err(CodecError::Invalid)?;
        settings.shell.font.fallback_paths = fallback_paths;
        settings.shell.true_color = true_color.unwrap_or(true);
        validate_startup_windows(&startup_windows).map_err(CodecError::Invalid)?;
    }
    Ok(DesktopFile {
        launch: LaunchMeta { vdbar, workspaces, autolaunch, startup_windows },
        settings,
        legacy,
    })
}
