//! Coded semantic invariants, identical to the host Nix assertion codes.

use core::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    Path,
    Fit,
    Color,
    Preset,
    Border,
    Radius,
    MenuLayout,
    Bevel,
    Shadow,
    Opacity,
    FontSource,
    FontMetrics,
    FontWeight,
    Binding,
    BindingConflict,
    ChordTiming,
    Scroll,
    OrnamentTiming,
    OrnamentTheme,
    OrnamentPillar,
    StartupWindow,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Path => "E_DESKTOP_PATH",
            ErrorCode::Fit => "E_DESKTOP_FIT",
            ErrorCode::Color => "E_DESKTOP_COLOR",
            ErrorCode::Preset => "E_DESKTOP_PRESET",
            ErrorCode::Border => "E_DESKTOP_BORDER",
            ErrorCode::Radius => "E_DESKTOP_RADIUS",
            ErrorCode::MenuLayout => "E_DESKTOP_MENU_LAYOUT",
            ErrorCode::Bevel => "E_DESKTOP_BEVEL",
            ErrorCode::Shadow => "E_DESKTOP_SHADOW",
            ErrorCode::Opacity => "E_DESKTOP_OPACITY",
            ErrorCode::FontSource => "E_DESKTOP_FONT_SOURCE",
            ErrorCode::FontMetrics => "E_DESKTOP_FONT_METRICS",
            ErrorCode::FontWeight => "E_DESKTOP_FONT_WEIGHT",
            ErrorCode::Binding => "E_DESKTOP_BINDING",
            ErrorCode::BindingConflict => "E_DESKTOP_BINDING_CONFLICT",
            ErrorCode::ChordTiming => "E_DESKTOP_CHORD_TIMING",
            ErrorCode::Scroll => "E_DESKTOP_SCROLL",
            ErrorCode::OrnamentTiming => "E_DESKTOP_ORNAMENT_TIMING",
            ErrorCode::OrnamentTheme => "E_DESKTOP_ORNAMENT_THEME",
            ErrorCode::OrnamentPillar => "E_DESKTOP_ORNAMENT_PILLAR",
            ErrorCode::StartupWindow => "E_DESKTOP_STARTUP_WINDOW",
        }
    }
}

/// First failed invariant.  `path` is relative to `services.desktop`, e.g.
/// `theme.colors.cursor` or `input.mouse.bindings[3]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopError {
    pub code: ErrorCode,
    pub path: String,
    pub detail: String,
}

impl DesktopError {
    pub fn code(&self) -> &'static str {
        self.code.as_str()
    }
}

impl fmt::Display for DesktopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] services.desktop.{}: {}", self.code.as_str(), self.path, self.detail)
    }
}

impl std::error::Error for DesktopError {}
