//! Mouse-binding grammar (design §2 "Binding grammar").

/// Maximum entries in `input.mouse.bindings` (16 modifier sets × 7 button sets).
pub const MAX_BINDINGS: usize = 112;

/// Bits 0…3 = Ctrl, Alt, Shift, Meta — the same layout as the B1 `mousex`
/// modifier byte.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Modifiers(pub u8);

impl Modifiers {
    pub const NONE: Modifiers = Modifiers(0);
    pub const CTRL: u8 = 1;
    pub const ALT: u8 = 2;
    pub const SHIFT: u8 = 4;
    pub const META: u8 = 8;
    pub const MASK: u8 = 0x0F;
}

/// Plan 9 button mask: bit 0 = left/button1, bit 1 = middle/button2,
/// bit 2 = right/button3.  Valid triggers/targets are 1…7.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Buttons(pub u8);

impl Buttons {
    pub const LEFT: u8 = 1;
    pub const MIDDLE: u8 = 2;
    pub const RIGHT: u8 = 4;
    pub const MASK: u8 = 7;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Trigger {
    pub modifiers: Modifiers,
    /// Physical buttons, nonzero.
    pub buttons: Buttons,
}

/// One parsed `trigger=target` rule; `raw` is the original validated string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MouseBinding {
    pub raw: String,
    pub trigger: Trigger,
    /// Logical buttons, nonzero.
    pub target: Buttons,
}

/// Why a single binding string is malformed (→ `E_DESKTOP_BINDING`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingSyntaxError {
    MissingEquals,
    UnknownToken(String),
    RepeatedToken(String),
    NonCanonicalOrder,
    NoButton,
    EmptyTarget,
    WheelToken,
}

impl MouseBinding {
    /// Parses one rule.  Lowercase, no whitespace, canonical token order:
    /// `[ctrl+][alt+][shift+][meta+]{left,middle,right}=target` where target
    /// is `button1[+button2][+button3]` (numeric order) or an alias
    /// `middle|exec` (2), `plumb` (3), `cut|snarf` (1+2), `paste` (1+3).
    pub fn parse(raw: &str) -> Result<Self, BindingSyntaxError> {
        let _ = raw;
        todo!("A1")
    }
}

/// Validates a merged list: syntax per index, then duplicate/conflicting
/// triggers, then count.  Returns the first failure as `(index, code)`.
pub fn parse_list(raw: &[String]) -> Result<Vec<MouseBinding>, crate::DesktopError> {
    let _ = raw;
    todo!("A1")
}

impl Trigger {
    /// The finite trigger set shared with Nix, in `Ord` order.
    pub const ALL: [Trigger; MAX_BINDINGS] = {
        let mut out = [Trigger { modifiers: Modifiers(0), buttons: Buttons(1) }; MAX_BINDINGS];
        let mut i = 0;
        while i < MAX_BINDINGS {
            out[i] = Trigger { modifiers: Modifiers((i / 7) as u8), buttons: Buttons((i % 7 + 1) as u8) };
            i += 1;
        }
        out
    };
}

impl core::fmt::Display for Trigger {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let _ = f;
        todo!("A1")
    }
}

impl core::fmt::Display for BindingSyntaxError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let _ = f;
        todo!("A1")
    }
}

impl Buttons {
    pub fn target_string(self) -> String {
        todo!("A1")
    }
}

impl MouseBinding {
    pub fn canonical(&self) -> String {
        todo!("A1")
    }
}
