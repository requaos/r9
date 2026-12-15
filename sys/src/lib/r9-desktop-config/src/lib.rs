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

pub use binding::{parse_list, BindingSyntaxError, Buttons, Modifiers, MouseBinding, Trigger, MAX_BINDINGS};
pub use codec::{decode, encode, CodecError, DesktopFile, LaunchMeta, MAX_FILE_BYTES, WIRE_VERSION};
pub use color::{ColorError, ColorRole, Rgba};
pub use error::{DesktopError, ErrorCode};
pub use resolve::{
    resolve, FontSpec, InputSpec, Palette, ResolvedDesktop, ShadowSpec, WallpaperSpec,
};
pub use settings::{
    validate, validate_guest_path, Background, ColorValue, DesktopSettings, DropShadow, Effects, Fit, FontSource, FontWeight, MouseInput,
    Preset, RawDesktopSettings, RawScrollStep, Scroll, ScrollStep, Shell, ShellFont, Theme,
};
