//! Mouse-binding grammar (design §2 "Binding grammar").

use crate::error::{DesktopError, ErrorCode};
use core::fmt;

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

    /// Numeric target form, e.g. `button1+button3`.
    pub fn target_string(self) -> String {
        join(self.0 & Buttons::MASK, &TARGET_TOKENS)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Trigger {
    pub modifiers: Modifiers,
    /// Physical buttons, nonzero.
    pub buttons: Buttons,
}

impl Trigger {
    /// The finite trigger set shared with Nix, in `Ord` order.
    pub const ALL: [Trigger; MAX_BINDINGS] = {
        let mut out = [Trigger { modifiers: Modifiers(0), buttons: Buttons(1) }; MAX_BINDINGS];
        let mut i = 0;
        while i < MAX_BINDINGS {
            out[i] = Trigger {
                modifiers: Modifiers((i / 7) as u8),
                buttons: Buttons((i % 7 + 1) as u8),
            };
            i += 1;
        }
        out
    };
}

impl fmt::Display for Trigger {
    /// Canonical trigger text, e.g. `ctrl+alt+left+right`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let bits = (self.modifiers.0 & Modifiers::MASK) | (self.buttons.0 & Buttons::MASK) << 4;
        f.write_str(&join(bits, &TRIGGER_TOKENS))
    }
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

impl fmt::Display for BindingSyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BindingSyntaxError::MissingEquals => f.write_str("expected trigger=target"),
            BindingSyntaxError::UnknownToken(t) => write!(f, "unknown token {t:?}"),
            BindingSyntaxError::RepeatedToken(t) => write!(f, "repeated token {t:?}"),
            BindingSyntaxError::NonCanonicalOrder => f.write_str("tokens out of canonical order"),
            BindingSyntaxError::NoButton => f.write_str("trigger has no mouse button"),
            BindingSyntaxError::EmptyTarget => f.write_str("empty target"),
            BindingSyntaxError::WheelToken => f.write_str("wheel tokens cannot be bound"),
        }
    }
}

const TRIGGER_TOKENS: [&str; 7] = ["ctrl", "alt", "shift", "meta", "left", "middle", "right"];
const TARGET_TOKENS: [&str; 3] = ["button1", "button2", "button3"];
const ALIASES: [(&str, u8); 6] =
    [("middle", 2), ("exec", 2), ("plumb", 4), ("cut", 3), ("snarf", 3), ("paste", 5)];
const WHEEL_TOKENS: [&str; 10] = [
    "wheel",
    "wheelup",
    "wheeldown",
    "wheelleft",
    "wheelright",
    "scroll",
    "scrollup",
    "scrolldown",
    "button4",
    "button5",
];

impl MouseBinding {
    /// Parses one rule.  Lowercase, no whitespace, canonical token order:
    /// `[ctrl+][alt+][shift+][meta+]{left,middle,right}=target` where target
    /// is `button1[+button2][+button3]` (numeric order) or an alias
    /// `middle|exec` (2), `plumb` (3), `cut|snarf` (1+2), `paste` (1+3).
    pub fn parse(raw: &str) -> Result<Self, BindingSyntaxError> {
        let (trigger, target) = raw.split_once('=').ok_or(BindingSyntaxError::MissingEquals)?;
        if trigger.is_empty() {
            return Err(BindingSyntaxError::NoButton);
        }
        let bits = tokens(trigger, &TRIGGER_TOKENS)?;
        if bits >> 4 == 0 {
            return Err(BindingSyntaxError::NoButton);
        }
        if target.is_empty() {
            return Err(BindingSyntaxError::EmptyTarget);
        }
        let target = match ALIASES.iter().find(|(name, _)| *name == target) {
            Some((_, mask)) => *mask,
            None => tokens(target, &TARGET_TOKENS)?,
        };
        Ok(MouseBinding {
            raw: raw.to_string(),
            trigger: Trigger {
                modifiers: Modifiers(bits & Modifiers::MASK),
                buttons: Buttons(bits >> 4),
            },
            target: Buttons(target),
        })
    }

    /// `trigger=target` with the target in numeric `buttonN` form.
    pub fn canonical(&self) -> String {
        format!("{}={}", self.trigger, self.target.target_string())
    }
}

// Bit i of the result is set for `names[i]`.
fn tokens(side: &str, names: &[&str]) -> Result<u8, BindingSyntaxError> {
    let mut seen = 0u8;
    let mut last = None;
    for tok in side.split('+') {
        if WHEEL_TOKENS.contains(&tok) {
            return Err(BindingSyntaxError::WheelToken);
        }
        let rank = names
            .iter()
            .position(|n| *n == tok)
            .ok_or_else(|| BindingSyntaxError::UnknownToken(tok.to_string()))?;
        if seen & (1 << rank) != 0 {
            return Err(BindingSyntaxError::RepeatedToken(tok.to_string()));
        }
        if last.is_some_and(|l| rank < l) {
            return Err(BindingSyntaxError::NonCanonicalOrder);
        }
        seen |= 1 << rank;
        last = Some(rank);
    }
    Ok(seen)
}

fn join(bits: u8, names: &[&str]) -> String {
    let parts: Vec<&str> =
        names.iter().enumerate().filter(|(i, _)| bits & (1 << i) != 0).map(|(_, n)| *n).collect();
    parts.join("+")
}

/// Validates a merged list: syntax per index, then duplicate/conflicting
/// triggers (reported at the later index), then count.
pub fn parse_list(raw: &[String]) -> Result<Vec<MouseBinding>, DesktopError> {
    let mut out = Vec::with_capacity(raw.len());
    for (i, s) in raw.iter().enumerate() {
        let binding = MouseBinding::parse(s).map_err(|e| DesktopError {
            code: ErrorCode::Binding,
            path: format!("input.mouse.bindings[{i}]"),
            detail: format!("{s:?}: {e}"),
        })?;
        out.push(binding);
    }
    let mut first = [None; MAX_BINDINGS];
    for (j, b) in out.iter().enumerate() {
        let slot =
            &mut first[b.trigger.modifiers.0 as usize * 7 + b.trigger.buttons.0 as usize - 1];
        if let Some(i) = slot.replace(j) {
            return Err(DesktopError {
                code: ErrorCode::BindingConflict,
                path: format!("input.mouse.bindings[{j}]"),
                detail: format!("trigger {} already bound at index {i}", b.trigger),
            });
        }
    }
    if out.len() > MAX_BINDINGS {
        return Err(DesktopError {
            code: ErrorCode::Binding,
            path: "input.mouse.bindings".into(),
            detail: format!("{} bindings exceed the limit of {MAX_BINDINGS}", out.len()),
        });
    }
    Ok(out)
}
