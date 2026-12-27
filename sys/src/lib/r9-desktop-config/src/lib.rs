//! Declarative desktop customization contract shared by `r9-nixcfg`,
//! `r9-rebuild` and `rio`.  See `CONTRACT.md` and
//! `docs/r9-declarative-desktop-plan.md` §2–§5.

#![forbid(unsafe_code)]

pub mod active;
pub mod binding;
pub mod codec;
pub mod color;
pub mod error;
pub mod resolve;
pub mod settings;
pub mod startup;

pub use active::{CONFIG_ENV, DEFAULT_ROOT, load_active_resolved, load_resolved_at_root};
pub use binding::{
    BindingSyntaxError, Buttons, MAX_BINDINGS, Modifiers, MouseBinding, Trigger, parse_list,
};
pub use codec::{
    CodecError, DesktopFile, LaunchMeta, MAX_FILE_BYTES, WIRE_VERSION, decode, encode,
};
pub use color::{ColorError, ColorRole, Rgba};
pub use error::{DesktopError, ErrorCode};
pub use resolve::{
    FontSpec, InputSpec, Palette, ResolvedDesktop, ShadowSpec, WallpaperSpec, resolve,
};
pub use settings::{
    Background, ColorValue, DesktopSettings, DropShadow, Effects, Fit, FontSource, FontWeight,
    MouseInput, OrnamentTheme, Ornaments, PillarFade, PillarLedges, Preset, RawDesktopSettings,
    RawScrollStep, Scroll, ScrollStep, Shell, ShellFont, Theme, validate, validate_guest_path,
};
pub use startup::{
    GeometryValue, MAX_GEOMETRY_OFFSET, MAX_STARTUP_COMMAND_BYTES, MAX_STARTUP_LABEL_BYTES,
    MAX_STARTUP_WINDOWS, StartupWindow, validate_startup_windows,
};
