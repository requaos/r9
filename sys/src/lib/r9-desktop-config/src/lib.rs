//! Declarative desktop customization contract shared by `r9-nixcfg`,
//! `r9-rebuild` and `rio`.  See `CONTRACT.md` and
//! `docs/r9-declarative-desktop-plan.md` §2–§5.

#![forbid(unsafe_code)]

pub mod binding;
pub mod codec;
pub mod color;
pub mod error;
pub mod resolve;
pub mod settings;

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
    MouseInput, Preset, RawDesktopSettings, RawScrollStep, Scroll, ScrollStep, Shell, ShellFont,
    Theme, validate, validate_guest_path,
};
