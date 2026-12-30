//! USB HID host driver core for xHCI — covers generic USB keyboards/mice,
//! 1-level USB 2.0/3.0 hubs (required behind Raspberry Pi 4B's VL805 internal
//! VLI hub), and composite Logitech Unifying receivers (`046d:c52b`, e.g.
//! Logitech K400+ keyboard + trackpad + media buttons).

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use port::Result;
use crate::xhci::{
    AddressDeviceCommandTrb, BootKeyboard, COMPLETION_SHORT_PACKET, COMPLETION_SUCCESS,
    CommandCompletionEventTrb, ConfigDescriptor, ConfigureEndpointCommandTrb, DataStageTrb,
    Descriptor, DeviceDescriptor, DisableSlotCommandTrb, DmaBuf, EnableSlotCommandTrb,
    EndpointTransferType, EvaluateContextCommandTrb, EventRing, HID_MOUSE_BTN_LEFT,
    HID_MOUSE_BTN_MIDDLE, HID_MOUSE_BTN_RIGHT, InitConfig, InterfaceDescriptor, NormalTrb,
    PORTSC_CCS, PORTSC_CSC, PORTSC_PEC, PORTSC_PED, PORTSC_PRC, PortSpeed, SetupDataStage,
    SetupStageTrb, StatusStageTrb, Trb, TrbFlags, TrbRing, USB_DESC_CONFIGURATION,
    USB_DESC_DEVICE, USB_DESC_HID_REPORT, Xhci, XhciDma, XhciRegs, walk_descriptors,
};

pub const USB_CLASS_HID: u8 = 0x03;
pub const USB_CLASS_HUB: u8 = 0x09;
pub const USB_SUBCLASS_BOOT: u8 = 0x01;
pub const USB_PROTO_KEYBOARD: u8 = 0x01;
pub const USB_PROTO_MOUSE: u8 = 0x02;

pub const LOGITECH_VENDOR_ID: u16 = 0x046D;
pub const LOGITECH_UNIFYING_PID: u16 = 0xC52B;
pub const LOGITECH_UNIFYING_ALT_PID: u16 = 0xC532;
pub const LOGITECH_NANO_PID: u16 = 0xC52F;

/// Standard USB / HID / Hub setup request codes.
pub const USB_REQ_GET_STATUS: u8 = 0x00;
pub const USB_REQ_CLEAR_FEATURE: u8 = 0x01;
pub const USB_REQ_SET_FEATURE: u8 = 0x03;
pub const USB_REQ_GET_DESCRIPTOR: u8 = 0x06;
pub const USB_REQ_SET_CONFIGURATION: u8 = 0x09;
pub const HID_REQ_SET_IDLE: u8 = 0x0A;
pub const HID_REQ_SET_PROTOCOL: u8 = 0x0B;

pub const HID_PROTOCOL_BOOT: u16 = 0;
pub const HID_PROTOCOL_REPORT: u16 = 1;

pub const HUB_DESC_TYPE_USB2: u8 = 0x29;
pub const HUB_DESC_TYPE_USB3: u8 = 0x2A;
pub const HUB_PORT_FEATURE_RESET: u16 = 4;
pub const HUB_PORT_FEATURE_POWER: u16 = 8;
pub const HUB_PORT_FEATURE_C_CONNECTION: u16 = 16;
pub const HUB_PORT_FEATURE_C_ENABLE: u16 = 17;
pub const HUB_PORT_FEATURE_C_SUSPEND: u16 = 18;
pub const HUB_PORT_FEATURE_C_OVER_CURRENT: u16 = 19;
pub const HUB_PORT_FEATURE_C_RESET: u16 = 20;
pub const HUB_PORT_STATUS_CONNECTION: u16 = 1 << 0;
pub const HUB_PORT_STATUS_ENABLE: u16 = 1 << 1;
pub const HUB_PORT_STATUS_RESET: u16 = 1 << 4;
pub const HUB_PORT_STATUS_LOW_SPEED: u16 = 1 << 9;
pub const HUB_PORT_STATUS_HIGH_SPEED: u16 = 1 << 10;

/// Modifier bitmask positions in a USB HID Boot Keyboard report byte 0.
pub const MOD_LCTRL: u8 = 1 << 0;
pub const MOD_LSHIFT: u8 = 1 << 1;
pub const MOD_LALT: u8 = 1 << 2;
pub const MOD_LGUI: u8 = 1 << 3;
pub const MOD_RCTRL: u8 = 1 << 4;
pub const MOD_RSHIFT: u8 = 1 << 5;
pub const MOD_RALT: u8 = 1 << 6;
pub const MOD_RGUI: u8 = 1 << 7;

/// Plan 9 / `devdraw` mouse modifier bits (matching `virtio::MOD_*` and `rio::pointer::Modifiers`).
pub const R9_MOD_CTRL: u8 = 1 << 0;
pub const R9_MOD_ALT: u8 = 1 << 1;
pub const R9_MOD_SHIFT: u8 = 1 << 2;
pub const R9_MOD_META: u8 = 1 << 3;

/// Convert USB HID boot-keyboard modifier byte (`L/R Ctrl, Shift, Alt, GUI`)
/// into `devdraw::push_mouse`'s 4-bit Plan r9 modifier mask.
pub const fn hid_modifiers_to_r9(hid_mods: u8) -> u8 {
    let mut out = 0u8;
    if hid_mods & (MOD_LCTRL | MOD_RCTRL) != 0 {
        out |= R9_MOD_CTRL;
    }
    if hid_mods & (MOD_LALT | MOD_RALT) != 0 {
        out |= R9_MOD_ALT;
    }
    if hid_mods & (MOD_LSHIFT | MOD_RSHIFT) != 0 {
        out |= R9_MOD_SHIFT;
    }
    if hid_mods & (MOD_LGUI | MOD_RGUI) != 0 {
        out |= R9_MOD_META;
    }
    out
}

/// Plan 9 mouse button mask bits (matching `devdraw` / `virtio-input`).
pub const P9_BTN_LEFT: i32 = 1 << 0;
pub const P9_BTN_MIDDLE: i32 = 1 << 1;
pub const P9_BTN_RIGHT: i32 = 1 << 2;
pub const P9_BTN_WHEEL_UP: i32 = 1 << 3;
pub const P9_BTN_WHEEL_DOWN: i32 = 1 << 4;

/// Logitech K400+ / Unifying HID Consumer Control media buttons (Report ID 0x03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    Mute,
    VolumeUp,
    VolumeDown,
    PlayPause,
    NextTrack,
    PrevTrack,
    Home,
    Other(u16),
}

impl MediaKey {
    pub fn from_consumer_usage(usage: u16) -> Option<Self> {
        match usage {
            0x0000 => None,
            0x00E2 => Some(Self::Mute),
            0x00E9 => Some(Self::VolumeUp),
            0x00EA => Some(Self::VolumeDown),
            0x00CD => Some(Self::PlayPause),
            0x00B5 => Some(Self::NextTrack),
            0x00B6 => Some(Self::PrevTrack),
            0x0223 => Some(Self::Home),
            other => Some(Self::Other(other)),
        }
    }
}

/// Decoded relative pointer report (Boot Mouse or Logitech K400+ Report ID 0x02).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PointerDelta {
    /// Plan 9 button mask (bit 0 = left, bit 1 = middle, bit 2 = right).
    pub buttons: i32,
    pub dx: i16,
    pub dy: i16,
    pub wheel: i8,
    pub pan: i8,
}

/// Screen-clamped absolute cursor sample ready for `port::devdraw::push_mouse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseSample {
    pub x: i32,
    pub y: i32,
    pub buttons: i32,
    pub mods: u8,
}

/// Decoded report from a mouse/trackpad/media interface (Logitech Unifying Interface 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HidPointerEvent {
    Pointer(PointerDelta),
    Media(MediaKey),
    None,
}

/// Convert USB HID mouse button bits (`0=L, 1=R, 2=M`) to Plan 9 mask (`0=L, 1=M, 2=R`).
pub const fn hid_buttons_to_plan9(hid_buttons: u8) -> i32 {
    let mut p9 = 0;
    if hid_buttons & HID_MOUSE_BTN_LEFT != 0 {
        p9 |= P9_BTN_LEFT;
    }
    if hid_buttons & HID_MOUSE_BTN_MIDDLE != 0 {
        p9 |= P9_BTN_MIDDLE;
    }
    if hid_buttons & HID_MOUSE_BTN_RIGHT != 0 {
        p9 |= P9_BTN_RIGHT;
    }
    p9
}

fn sign_extend_12(raw: u16) -> i16 {
    let v = raw & 0x0FFF;
    if v & 0x0800 != 0 { (v | 0xF000) as i16 } else { v as i16 }
}

/// Decode a Logitech Unifying Interface 1 report (Report Protocol):
/// - Report ID `0x02`: 12-bit signed X/Y trackpad/mouse (`[0x02, btns, x_lo, y_lo|x_hi, y_hi, wheel, pan]`)
/// - Report ID `0x03`: 16-bit Consumer Control media usage (`[0x03, usage_lo, usage_hi, ...]`)
/// Also accepts standard 3/4-byte Boot Mouse reports when `report_protocol == false`.
pub fn decode_pointer_report(bytes: &[u8], report_protocol: bool) -> Result<HidPointerEvent> {
    if bytes.is_empty() {
        return Ok(HidPointerEvent::None);
    }
    if report_protocol {
        match bytes[0] {
            0x02 => {
                if bytes.len() < 6 {
                    return Err("usb-hid: short logitech mouse report");
                }
                let buttons = hid_buttons_to_plan9(bytes[1]);
                let x_raw = u16::from(bytes[2]) | ((u16::from(bytes[3]) & 0x0F) << 8);
                let y_raw = (u16::from(bytes[3]) >> 4) | (u16::from(bytes[4]) << 4);
                let wheel = bytes[5] as i8;
                let pan = bytes.get(6).copied().unwrap_or(0) as i8;
                Ok(HidPointerEvent::Pointer(PointerDelta {
                    buttons,
                    dx: sign_extend_12(x_raw),
                    dy: sign_extend_12(y_raw),
                    wheel,
                    pan,
                }))
            }
            0x03 => {
                if bytes.len() < 3 {
                    return Err("usb-hid: short consumer report");
                }
                let usage = u16::from_le_bytes([bytes[1], bytes[2]]);
                Ok(match MediaKey::from_consumer_usage(usage) {
                    Some(k) => HidPointerEvent::Media(k),
                    None => HidPointerEvent::None,
                })
            }
            _ => Ok(HidPointerEvent::None),
        }
    } else {
        if bytes.len() < 3 {
            return Err("usb-hid: short boot mouse report");
        }
        let buttons = hid_buttons_to_plan9(bytes[0]);
        let dx = i16::from(bytes[1] as i8);
        let dy = i16::from(bytes[2] as i8);
        let wheel = bytes.get(3).copied().unwrap_or(0) as i8;
        Ok(HidPointerEvent::Pointer(PointerDelta { buttons, dx, dy, wheel, pan: 0 }))
    }
}

/// Bit layout of the standard pointer fields in a HID Report Protocol report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseReportLayout {
    /// Report ID byte prefixed to each report, when the descriptor uses IDs.
    pub report_id: Option<u8>,
    pub button_offset: u16,
    pub button_bits: u8,
    pub x_offset: u16,
    pub x_bits: u8,
    pub y_offset: u16,
    pub y_bits: u8,
    pub wheel_offset: Option<u16>,
    pub wheel_bits: u8,
    pub pan_offset: Option<u16>,
    pub pan_bits: u8,
}

impl MouseReportLayout {
    /// Standard 3/4-byte relative mouse report `[buttons, dx, dy, (wheel)]`.
    pub const fn fallback() -> Self {
        Self {
            report_id: None,
            button_offset: 0,
            button_bits: 8,
            x_offset: 8,
            x_bits: 8,
            y_offset: 16,
            y_bits: 8,
            wheel_offset: Some(24),
            wheel_bits: 8,
            pan_offset: None,
            pan_bits: 0,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct MouseLayoutBuilder {
    report_id: Option<u8>,
    button: Option<(u16, u8)>,
    x: Option<(u16, u8)>,
    y: Option<(u16, u8)>,
    wheel: Option<(u16, u8)>,
    pan: Option<(u16, u8)>,
}

impl MouseLayoutBuilder {
    fn finish(self) -> Option<MouseReportLayout> {
        let (button_offset, button_bits) = self.button?;
        let (x_offset, x_bits) = self.x?;
        let (y_offset, y_bits) = self.y?;
        Some(MouseReportLayout {
            report_id: self.report_id,
            button_offset,
            button_bits,
            x_offset,
            x_bits,
            y_offset,
            y_bits,
            wheel_offset: self.wheel.map(|v| v.0),
            wheel_bits: self.wheel.map_or(0, |v| v.1),
            pan_offset: self.pan.map(|v| v.0),
            pan_bits: self.pan.map_or(0, |v| v.1),
        })
    }

}

#[derive(Clone, Copy, Default)]
struct HidGlobalState {
    report_size: u32,
    report_count: u32,
    report_id: Option<u8>,
    usage_page: u16,
}

fn hid_item_value(data: &[u8]) -> u32 {
    let mut val = 0u32;
    for (i, &b) in data.iter().take(4).enumerate() {
        val |= u32::from(b) << (i * 8);
    }
    val
}

fn resolved_usage(value: u32, size: u8, usage_page: u16) -> u32 {
    if size == 4 {
        value
    } else {
        (u32::from(usage_page) << 16) | (value & 0xFFFF)
    }
}

/// Parse a HID Report Descriptor (`GET_DESCRIPTOR(0x22)`) and extract the
/// pointer report's button/X/Y/wheel bit offsets.
pub fn parse_mouse_report_descriptor(bytes: &[u8]) -> Option<MouseReportLayout> {
    let mut global = HidGlobalState::default();
    let mut stack: Vec<HidGlobalState> = Vec::new();
    let mut usages: Vec<u32> = Vec::new();
    let mut usage_min: Option<u32> = None;
    let mut usage_max: Option<u32> = None;
    let mut bit_offset = 0u32;
    let mut current = MouseLayoutBuilder::default();
    let mut candidates: Vec<MouseReportLayout> = Vec::new();
    let mut at = 0usize;

    while at < bytes.len() {
        let prefix = bytes[at];
        if prefix == 0 {
            break;
        }
        at += 1;
        if prefix == 0xFE {
            if at + 2 > bytes.len() {
                break;
            }
            let size = usize::from(bytes[at]);
            at += 2;
            if at + size > bytes.len() {
                break;
            }
            at += size;
            continue;
        }
        let size_code = prefix & 0x3;
        let size = match size_code {
            0 => 0,
            1 => 1,
            2 => 2,
            _ => 4,
        };
        let item_type = (prefix >> 2) & 0x3;
        let tag = prefix >> 4;
        if at + usize::from(size) > bytes.len() {
            break;
        }
        let data = &bytes[at..at + usize::from(size)];
        at += usize::from(size);
        let value = hid_item_value(data);

        match item_type {
            0 => {
                // Main item: Input/Output/Feature/Collection/End Collection.
                if tag == 0x8 {
                    let constant = value & 0x1 != 0;
                    let variable = value & 0x2 != 0;
                    let bits = global.report_size.saturating_mul(global.report_count);
                    if !constant && variable && global.report_size > 0 && global.report_count > 0 {
                        let field_size = global.report_size.min(32) as u8;
                        for i in 0..global.report_count {
                            let usage = if let Some(&u) = usages.get(i as usize) {
                                u
                            } else if !usages.is_empty() {
                                *usages.last().unwrap_or(&0)
                            } else if let (Some(min), Some(max)) = (usage_min, usage_max) {
                                let u = min.saturating_add(i);
                                if u <= max { u } else { break }
                            } else {
                                break;
                            };
                            let page = (usage >> 16) as u16;
                            let usage_id = usage & 0xFFFF;
                            let field_bit = bit_offset
                                .saturating_add(i.saturating_mul(global.report_size));
                            let offset = u16::try_from(field_bit).unwrap_or(u16::MAX);
                            match (page, usage_id) {
                                (0x09, _) => {
                                    if current.button.is_none() {
                                        current.button = Some((
                                            u16::try_from(bit_offset).unwrap_or(u16::MAX),
                                            bits.min(32) as u8,
                                        ));
                                        break;
                                    }
                                }
                                (0x01, 0x30) if current.x.is_none() => {
                                    current.x = Some((offset, field_size));
                                }
                                (0x01, 0x31) if current.y.is_none() => {
                                    current.y = Some((offset, field_size));
                                }
                                (0x01, 0x38) if current.wheel.is_none() => {
                                    current.wheel = Some((offset, field_size));
                                }
                                (0x0C, 0x0238) if current.pan.is_none() => {
                                    current.pan = Some((offset, field_size));
                                }
                                _ => {}
                            }
                        }
                    }
                    bit_offset = bit_offset.saturating_add(bits);
                }
                usages.clear();
                usage_min = None;
                usage_max = None;
            }
            1 => match tag {
                0x0 => global.usage_page = value as u16,
                0x7 => global.report_size = value,
                0x8 => {
                    let id = value as u8;
                    if let Some(layout) = core::mem::take(&mut current).finish() {
                        candidates.push(layout);
                    }
                    global.report_id = Some(id);
                    current = MouseLayoutBuilder { report_id: Some(id), ..Default::default() };
                    bit_offset = 0;
                }
                0x9 => global.report_count = value,
                0xA => stack.push(global),
                0xB => {
                    if let Some(prev) = stack.pop() {
                        global = prev;
                    }
                }
                _ => {}
            },
            2 => match tag {
                0x0 => usages.push(resolved_usage(value, size, global.usage_page)),
                0x1 => usage_min = Some(resolved_usage(value, size, global.usage_page)),
                0x2 => usage_max = Some(resolved_usage(value, size, global.usage_page)),
                _ => {}
            },
            _ => {}
        }
    }
    if let Some(layout) = core::mem::take(&mut current).finish() {
        candidates.push(layout);
    }
    candidates
        .iter()
        .find(|layout| layout.wheel_offset.is_some())
        .or_else(|| candidates.first())
        .copied()
}

fn extract_hid_bits(bytes: &[u8], bit_offset: u16, bits: u8) -> Option<u32> {
    if bits == 0 {
        return Some(0);
    }
    if bits > 32 {
        return None;
    }
    let start = usize::from(bit_offset);
    let count = usize::from(bits);
    if start.checked_add(count)? > bytes.len().checked_mul(8)? {
        return None;
    }
    let mut value = 0u32;
    for i in 0..count {
        let bit_at = start + i;
        let byte = bytes[bit_at / 8];
        if byte & (1 << (bit_at % 8)) != 0 {
            value |= 1u32 << i;
        }
    }
    Some(value)
}

fn extract_hid_signed(bytes: &[u8], bit_offset: u16, bits: u8) -> Option<i32> {
    let value = extract_hid_bits(bytes, bit_offset, bits)?;
    if bits == 0 {
        return Some(0);
    }
    if bits < 32 && value & (1u32 << (bits - 1)) != 0 {
        Some((value | (!0u32 << bits)) as i32)
    } else {
        Some(value as i32)
    }
}

/// Decode a HID Report Protocol mouse report using descriptor-derived offsets.
pub fn decode_mouse_report(
    bytes: &[u8],
    layout: &MouseReportLayout,
) -> Result<HidPointerEvent> {
    if bytes.is_empty() {
        return Ok(HidPointerEvent::None);
    }
    let payload = match layout.report_id {
        Some(id) => {
            if bytes[0] != id {
                return Ok(HidPointerEvent::None);
            }
            &bytes[1..]
        }
        None => bytes,
    };
    if payload.is_empty() {
        return Ok(HidPointerEvent::None);
    }
    let raw_buttons = extract_hid_bits(payload, layout.button_offset, layout.button_bits)
        .ok_or("usb-hid: short mouse report")?;
    let buttons = hid_buttons_to_plan9(raw_buttons as u8);
    let dx = extract_hid_signed(payload, layout.x_offset, layout.x_bits)
        .ok_or("usb-hid: short mouse report")?;
    let dy = extract_hid_signed(payload, layout.y_offset, layout.y_bits)
        .ok_or("usb-hid: short mouse report")?;
    let wheel = layout
        .wheel_offset
        .and_then(|offset| extract_hid_signed(payload, offset, layout.wheel_bits))
        .unwrap_or(0);
    let pan = layout
        .pan_offset
        .and_then(|offset| extract_hid_signed(payload, offset, layout.pan_bits))
        .unwrap_or(0);
    Ok(HidPointerEvent::Pointer(PointerDelta {
        buttons,
        dx: dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
        dy: dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
        wheel: wheel.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8,
        pan: pan.clamp(i32::from(i8::MIN), i32::from(i8::MAX)) as i8,
    }))
}

/// Translate a USB HID Usage Page 0x07 keycode + modifier byte to a Plan 9 char.
pub fn hid_usage_to_char(usage: u8, modifiers: u8) -> Option<char> {
    let shift = modifiers & (MOD_LSHIFT | MOD_RSHIFT) != 0;
    let ctrl = modifiers & (MOD_LCTRL | MOD_RCTRL) != 0;

    let ch = match usage {
        0x04..=0x1D => {
            let base = b'a' + (usage - 0x04);
            if ctrl {
                return Some(((base & 0x1F) as u8) as char);
            }
            (if shift { base.to_ascii_uppercase() } else { base }) as char
        }
        0x1E..=0x27 => {
            const PLAIN: &[u8; 10] = b"1234567890";
            const SHIFTED: &[u8; 10] = b"!@#$%^&*()";
            let idx = usize::from(usage - 0x1E);
            (if shift { SHIFTED[idx] } else { PLAIN[idx] }) as char
        }
        0x28 => '\n',
        0x29 => '\x1B',
        0x2A => '\x08',
        0x2B => '\t',
        0x2C => ' ',
        0x2D => if shift { '_' } else { '-' },
        0x2E => if shift { '+' } else { '=' },
        0x2F => {
            if ctrl {
                '\x1B'
            } else if shift {
                '{'
            } else {
                '['
            }
        }
        0x30 => if shift { '}' } else { ']' },
        0x31 | 0x32 => if shift { '|' } else { '\\' },
        0x33 => if shift { ':' } else { ';' },
        0x34 => if shift { '"' } else { '\'' },
        0x35 => if shift { '~' } else { '`' },
        0x36 => if shift { '<' } else { ',' },
        0x37 => if shift { '>' } else { '.' },
        0x38 => if shift { '?' } else { '/' },
        0x49 => '\u{F014}', // Plan 9 Kins
        0x4A => '\u{F00D}', // Plan 9 Khome
        0x4B => '\u{F00F}', // Plan 9 Kpgup
        0x4C => '\x7F',     // Delete
        0x4D => '\u{F018}', // Plan 9 Kend
        0x4E => '\u{F013}', // Plan 9 Kpgdown
        0x4F => '\u{F012}', // Plan 9 Kright
        0x50 => '\u{F011}', // Plan 9 Kleft
        0x51 => '\u{F800}', // Plan 9 Kdown
        0x52 => '\u{F00E}', // Plan 9 Kup
        _ => return None,
    };
    Some(ch)
}

/// Relative-to-absolute screen cursor accumulator for trackpads and mice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorState {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub buttons: i32,
    pub mods: u8,
}

impl Default for CursorState {
    fn default() -> Self {
        Self::new(1280, 720)
    }
}

impl CursorState {
    pub fn new(width: u32, height: u32) -> Self {
        let w = (width.max(1)) as i32;
        let h = (height.max(1)) as i32;
        Self { x: w / 2, y: h / 2, width: w, height: h, buttons: 0, mods: 0 }
    }

    pub fn set_screen(&mut self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            self.width = width as i32;
            self.height = height as i32;
            self.x = self.x.clamp(0, self.width - 1);
            self.y = self.y.clamp(0, self.height - 1);
        }
    }

    /// Apply a pointer delta and emit 1 (or 2 when wheel scroll pulses) Plan 9 mouse samples.
    pub fn apply(&mut self, delta: PointerDelta, out: &mut Vec<MouseSample>) {
        self.x = (self.x + i32::from(delta.dx)).clamp(0, self.width - 1);
        self.y = (self.y + i32::from(delta.dy)).clamp(0, self.height - 1);
        self.buttons = delta.buttons;

        if delta.wheel != 0 {
            let wheel_bit = if delta.wheel > 0 { P9_BTN_WHEEL_UP } else { P9_BTN_WHEEL_DOWN };
            out.push(MouseSample {
                x: self.x,
                y: self.y,
                buttons: self.buttons | wheel_bit,
                mods: self.mods,
            });
        }
        out.push(MouseSample { x: self.x, y: self.y, buttons: self.buttons, mods: self.mods });
    }
}

// ---------------------------------------------------------------------------
// Composite HID Interface Discovery (supports Logitech Unifying 046d:c52b)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HidRole {
    Keyboard,
    Mouse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidInterfaceBinding {
    pub interface_num: u8,
    pub role: HidRole,
    pub ep_num: u8,
    pub max_packet_size: u16,
    pub interval: u8,
    /// Mice stay in Report Protocol so standard 4-byte reports keep the wheel
    /// byte (Boot Protocol omits it); Logitech Unifying needs both trackpad
    /// 12-bit XY (ID 0x02) and K400+ media keys (ID 0x03).
    pub use_report_protocol: bool,
}

pub fn is_logitech_unifying(vendor_id: u16, product_id: u16) -> bool {
    vendor_id == LOGITECH_VENDOR_ID
        && matches!(
            product_id,
            LOGITECH_UNIFYING_PID | LOGITECH_UNIFYING_ALT_PID | LOGITECH_NANO_PID
        )
}

/// Scan a raw USB Configuration Descriptor blob and extract all HID Keyboard
/// and Mouse/Trackpad Interrupt-IN interfaces (supporting composite receivers
/// like the Logitech K400+ Unifying receiver `046d:c52b`).
pub fn discover_hid_interfaces(
    vendor_id: u16,
    product_id: u16,
    config_blob: &[u8],
) -> Result<(u8, Vec<HidInterfaceBinding>)> {
    let mut config_value = 1u8;
    let mut cur_iface: Option<InterfaceDescriptor> = None;
    let mut bindings = Vec::new();
    let _ = (vendor_id, product_id);

    for item in walk_descriptors(config_blob) {
        match item? {
            Descriptor::Configuration(cfg) => {
                config_value = cfg.b_configuration_value;
            }
            Descriptor::Interface(iface) => {
                cur_iface = Some(iface);
            }
            Descriptor::Endpoint(ep) => {
                let Some(iface) = cur_iface else { continue };
                if iface.b_interface_class != USB_CLASS_HID
                    || !ep.direction_in()
                    || ep.transfer_type() != EndpointTransferType::Interrupt
                {
                    continue;
                }
                let role = match (iface.b_interface_subclass, iface.b_interface_protocol) {
                    (USB_SUBCLASS_BOOT, USB_PROTO_KEYBOARD) => HidRole::Keyboard,
                    (USB_SUBCLASS_BOOT, USB_PROTO_MOUSE) => HidRole::Mouse,
                    _ => continue,
                };
                if bindings.iter().any(|b: &HidInterfaceBinding| b.interface_num == iface.b_interface_number)
                {
                    continue;
                }
                bindings.push(HidInterfaceBinding {
                    interface_num: iface.b_interface_number,
                    role,
                    ep_num: ep.endpoint_number(),
                    max_packet_size: ep.max_packet_size().max(3),
                    interval: ep.b_interval.max(1),
                    use_report_protocol: role == HidRole::Mouse,
                });
            }
            Descriptor::Device(_) | Descriptor::Other { .. } => {}
        }
    }
    Ok((config_value, bindings))
}

// ---------------------------------------------------------------------------
// xHCI Input Context Builders (32B / 64B contexts + Hub Route String / TT)
// ---------------------------------------------------------------------------

/// Topology of a USB device attached either directly to a root port or 1 hop
/// downstream of a USB Hub (such as Pi 4B's VL805 internal VLI USB 2.0 hub).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsbRoute {
    pub root_port: u8,
    /// Downstream hub port (0 when directly attached to root hub).
    pub hub_port: u8,
    /// xHCI Slot ID of parent High-Speed hub (0 when directly attached or High/Super speed).
    pub tt_hub_slot_id: u8,
    pub speed: PortSpeed,
}

impl UsbRoute {
    pub const fn root(root_port: u8, speed: PortSpeed) -> Self {
        Self { root_port, hub_port: 0, tt_hub_slot_id: 0, speed }
    }

    pub const fn behind_hub(
        root_port: u8,
        hub_port: u8,
        tt_hub_slot_id: u8,
        speed: PortSpeed,
    ) -> Self {
        Self { root_port, hub_port, tt_hub_slot_id, speed }
    }

    pub const fn route_string(self) -> u32 {
        (self.hub_port as u32) & 0xF
    }

    pub const fn ep0_max_packet_size(self) -> u16 {
        match self.speed {
            PortSpeed::Low => 8,
            PortSpeed::Full | PortSpeed::High => 64,
            PortSpeed::Super | PortSpeed::SuperPlus => 512,
            PortSpeed::Undefined => 8,
        }
    }
}

/// Convert USB 2.0 `bInterval` (ms for FS/LS, exponent for HS/SS) to xHCI
/// Endpoint Context Interval (`125 µs * 2^interval`).
pub fn xhci_interrupt_interval(speed: PortSpeed, b_interval: u8) -> u8 {
    let b = b_interval.max(1);
    match speed {
        PortSpeed::High | PortSpeed::Super | PortSpeed::SuperPlus => (b - 1).min(15),
        PortSpeed::Low | PortSpeed::Full | PortSpeed::Undefined => {
            // b ms = b * 8 microframes; pick floor(log2(b * 8)) in [3..=10].
            let microframes = u32::from(b) * 8;
            let mut exp = 3u8;
            while exp < 10 && (1u32 << (exp + 1)) <= microframes {
                exp += 1;
            }
            exp
        }
    }
}

/// xHCI Device Context Index (DCI) for an IN endpoint (`1..=15` -> `3, 5, ..., 31`).
pub const fn xhci_dci_in(ep_num: u8) -> u8 {
    ep_num * 2 + 1
}

/// Populate an xHCI Input Context buffer for `AddressDevice` (Slot + EP0).
pub fn write_address_device_context(
    dma: &mut impl XhciDma,
    ctx_id: usize,
    ctx_size: usize,
    route: UsbRoute,
    ep0_ring_phys: u64,
    ep0_mps: u16,
    is_hub: bool,
    hub_ports: u8,
) {
    // Zero Input Control (idx 0), Slot (idx 1), EP0 (idx 2).
    for w in 0..(ctx_size * 3 / 4) {
        dma.write32(ctx_id, w * 4, 0);
    }
    // Input Control Context: Add Slot (bit 0) + EP0 (bit 1).
    dma.write32(ctx_id, 4, (1 << 0) | (1 << 1));

    // Slot Context (index 1).
    let slot_off = ctx_size;
    let mut sc0 = (1u32 << 27) // Context Entries = 1 (EP0)
        | ((u32::from(route.speed.code()) & 0xF) << 20)
        | (route.route_string() & 0xF_FFFF);
    if is_hub {
        sc0 |= 1 << 26; // Hub flag
    }
    let mut sc1 = u32::from(route.root_port) << 16;
    if is_hub {
        sc1 |= u32::from(hub_ports) << 24;
    }
    let mut sc2 = 0u32;
    if route.tt_hub_slot_id != 0
        && matches!(route.speed, PortSpeed::Low | PortSpeed::Full)
    {
        sc2 |= u32::from(route.tt_hub_slot_id) | (u32::from(route.hub_port) << 8);
    }
    dma.write32(ctx_id, slot_off, sc0);
    dma.write32(ctx_id, slot_off + 4, sc1);
    dma.write32(ctx_id, slot_off + 8, sc2);

    // EP0 Context (index 2): Control Bidirectional (EP Type = 4), CErr = 3.
    let ep0_off = ctx_size * 2;
    let ep1 = (3u32 << 1) | (4u32 << 3) | (u32::from(ep0_mps) << 16);
    dma.write32(ctx_id, ep0_off + 4, ep1);
    dma.write64(ctx_id, ep0_off + 8, (ep0_ring_phys & !0xF) | 1); // DCS = 1
    dma.write32(ctx_id, ep0_off + 16, 8); // Average TRB length = 8
}

/// Populate an xHCI Input Context buffer for `EvaluateContext` updating EP0 MaxPacketSize.
pub fn write_evaluate_ep0_mps_context(
    dma: &mut impl XhciDma,
    ctx_id: usize,
    ctx_size: usize,
    ep0_mps: u16,
) {
    for w in 0..(ctx_size * 3 / 4) {
        dma.write32(ctx_id, w * 4, 0);
    }
    // Input Control Context: Evaluate EP0 only (bit 1).
    dma.write32(ctx_id, 4, 1u32 << 1);
    let ep0_off = ctx_size * 2;
    let ep1 = (3u32 << 1) | (4u32 << 3) | (u32::from(ep0_mps) << 16);
    dma.write32(ctx_id, ep0_off + 4, ep1);
    dma.write32(ctx_id, ep0_off + 16, 8);
}

/// Populate an xHCI Input Context buffer for `ConfigureEndpoint` marking a USB Hub slot.
/// Per xHCI §4.6.6, A1 (EP0) is always 0 for `ConfigureEndpoint`.
#[allow(clippy::too_many_arguments)]
pub fn write_configure_hub_context(
    dma: &mut impl XhciDma,
    ctx_id: usize,
    ctx_size: usize,
    route: UsbRoute,
    hub_ports: u8,
    ttt: u8,
    int_ep: Option<(u8, u64, u16, u8)>,
) {
    let ctx_entries = int_ep.map_or(1, |(dci, _, _, _)| dci.max(1));
    let total_ctxs = usize::from(ctx_entries) + 2;
    for w in 0..(ctx_size * total_ctxs / 4) {
        dma.write32(ctx_id, w * 4, 0);
    }
    let mut add_flags = 1u32 << 0; // Slot Context (A1/EP0 stays 0)
    if let Some((dci, _, _, _)) = int_ep {
        add_flags |= 1u32 << dci;
    }
    dma.write32(ctx_id, 4, add_flags);

    let slot_off = ctx_size;
    let sc0 = (u32::from(ctx_entries) << 27)
        | (1u32 << 26) // Hub flag
        | ((u32::from(route.speed.code()) & 0xF) << 20)
        | (route.route_string() & 0xF_FFFF);
    let sc1 = (u32::from(hub_ports) << 24) | (u32::from(route.root_port) << 16);
    let sc2 = if matches!(route.speed, PortSpeed::High) {
        (u32::from(ttt) & 0x3) << 16
    } else {
        0
    };
    dma.write32(ctx_id, slot_off, sc0);
    dma.write32(ctx_id, slot_off + 4, sc1);
    dma.write32(ctx_id, slot_off + 8, sc2);

    if let Some((dci, ring_phys, mps, interval)) = int_ep {
        let ep_off = ctx_size * (usize::from(dci) + 1);
        let ep0 = u32::from(xhci_interrupt_interval(route.speed, interval)) << 16;
        let ep1 = (3u32 << 1) | (7u32 << 3) | (u32::from(mps) << 16);
        let ep4 = u32::from(mps) | (u32::from(mps) << 16);
        dma.write32(ctx_id, ep_off, ep0);
        dma.write32(ctx_id, ep_off + 4, ep1);
        dma.write64(ctx_id, ep_off + 8, (ring_phys & !0xF) | 1);
        dma.write32(ctx_id, ep_off + 16, ep4);
    }
}

/// Populate an xHCI Input Context buffer for `ConfigureEndpoint` adding an Interrupt-IN endpoint.
#[allow(clippy::too_many_arguments)]
pub fn write_configure_int_in_context(
    dma: &mut impl XhciDma,
    ctx_id: usize,
    ctx_size: usize,
    route: UsbRoute,
    dci: u8,
    ring_phys: u64,
    mps: u16,
    interval: u8,
) {
    write_configure_int_in_context_entries(
        dma, ctx_id, ctx_size, route, dci, dci, ring_phys, mps, interval,
    );
}

#[allow(clippy::too_many_arguments)]
fn write_configure_int_in_context_entries(
    dma: &mut impl XhciDma,
    ctx_id: usize,
    ctx_size: usize,
    route: UsbRoute,
    dci: u8,
    context_entries: u8,
    ring_phys: u64,
    mps: u16,
    interval: u8,
) {
    let entries = context_entries.max(dci);
    let total_ctxs = usize::from(dci) + 2;
    for w in 0..(ctx_size * total_ctxs / 4) {
        dma.write32(ctx_id, w * 4, 0);
    }
    // Input Control Context: Add Slot (bit 0) + target DCI.
    dma.write32(ctx_id, 4, (1u32 << 0) | (1u32 << dci));

    // Slot Context (index 1): Context Entries = max(previous, dci).
    let slot_off = ctx_size;
    let sc0 = (u32::from(entries) << 27)
        | ((u32::from(route.speed.code()) & 0xF) << 20)
        | (route.route_string() & 0xF_FFFF);
    let sc1 = u32::from(route.root_port) << 16;
    let mut sc2 = 0u32;
    if route.tt_hub_slot_id != 0
        && matches!(route.speed, PortSpeed::Low | PortSpeed::Full)
    {
        sc2 |= u32::from(route.tt_hub_slot_id) | (u32::from(route.hub_port) << 8);
    }
    dma.write32(ctx_id, slot_off, sc0);
    dma.write32(ctx_id, slot_off + 4, sc1);
    dma.write32(ctx_id, slot_off + 8, sc2);

    // Target Endpoint Context (index dci + 1): Interrupt IN (EP Type = 7), CErr = 3.
    let ep_off = ctx_size * (usize::from(dci) + 1);
    let ep0 = u32::from(xhci_interrupt_interval(route.speed, interval)) << 16;
    let ep1 = (3u32 << 1) | (7u32 << 3) | (u32::from(mps) << 16);
    let ep4 = u32::from(mps) | (u32::from(mps) << 16); // Avg TRB len + Max ESIT Payload Lo
    dma.write32(ctx_id, ep_off, ep0);
    dma.write32(ctx_id, ep_off + 4, ep1);
    dma.write64(ctx_id, ep_off + 8, (ring_phys & !0xF) | 1);
    dma.write32(ctx_id, ep_off + 16, ep4);
}

// ---------------------------------------------------------------------------
// Live xHCI HID Host Manager (Root Ports + 1-Level Hubs + Composite K400+)
// ---------------------------------------------------------------------------

struct ActiveHidEndpoint {
    slot_id: u8,
    dci: u8,
    role: HidRole,
    report_protocol: bool,
    mouse_layout: Option<MouseReportLayout>,
    mps: u16,
    ring: TrbRing,
    data_buf: DmaBuf,
    kbd: BootKeyboard,
}

struct ActiveHub {
    slot_id: u8,
    route: UsbRoute,
    nports: u8,
    ep0_ring: TrbRing,
    ctrl_buf: DmaBuf,
    status_dci: u8,
    status_ring: TrbRing,
    status_buf: DmaBuf,
    status_mps: u16,
    status_armed: bool,
    /// Active xHCI slot ID per 1-based downstream port (`0` = empty).
    port_slots: [u8; 8],
    /// Bitmask of 1-based downstream hub ports (`1 << hp`) needing hot-plug service.
    dirty_ports: u16,
}

fn noop_delay(_us: u32) {}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HidEnumStats {
    pub root_connected: usize,
    pub hubs_found: usize,
    pub devices_probed: usize,
    pub endpoints: usize,
    pub last_cc: u8,
    pub last_err: Option<&'static str>,
    /// Raw PORTSC after the connected root port was enabled (bring-up).
    pub root_post: u32,
    /// Device descriptor fields of the last probed device (bring-up).
    pub dev_vid: u16,
    pub dev_pid: u16,
    pub dev_class: u8,
    /// Configuration descriptor walk of the last probed device (bring-up).
    pub cfg_total: u16,
    pub iface_count: u8,
    pub ep_count: u8,
    pub bindings: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HidIntrStats {
    pub events: u64,
    pub ok: u64,
    pub errors: u64,
    pub last_cc: u8,
    pub last_role: u8,
    pub last_xfer: usize,
    pub rearm_errors: u64,
    pub kbd_reports: u64,
    pub mouse_reports: u64,
}

/// High-level xHCI USB HID host supporting direct and hub-attached keyboards,
/// mice, Logitech K400+ Unifying receivers (`046d:c52b`), and live hot-plugging.
pub struct XhciHidHost<'a, R: XhciRegs, D: XhciDma> {
    xhci: Xhci<'a, R, D>,
    cmd_ring: TrbRing,
    event_ring: EventRing,
    dcbaa: DmaBuf,
    ctx_size: usize,
    delay_us: fn(u32),
    enum_stats: HidEnumStats,
    intr_stats: HidIntrStats,
    hubs: Vec<ActiveHub>,
    endpoints: Vec<ActiveHidEndpoint>,
    root_slots: [u8; 32],
    dirty_root_ports: u32,
    kbd_bytes: VecDeque<u8>,
    media_events: VecDeque<MediaKey>,
    cursor: CursorState,
}

impl<'a, R: XhciRegs, D: XhciDma> XhciHidHost<'a, R, D> {
    pub fn init(regs: &'a R, dma: &'a mut D) -> Result<Self> {
        let mut xhci = Xhci::new(regs, dma);
        let cfg = InitConfig::default();
        let info = xhci.init(&cfg)?;
        let ctx_size = usize::from(xhci.caps().context_size);
        Ok(Self {
            xhci,
            cmd_ring: info.cmd_ring,
            event_ring: info.event_ring,
            dcbaa: info.dcbaa,
            ctx_size,
            delay_us: noop_delay,
            enum_stats: HidEnumStats::default(),
            intr_stats: HidIntrStats::default(),
            hubs: Vec::new(),
            endpoints: Vec::new(),
            root_slots: [0u8; 32],
            dirty_root_ports: 0,
            kbd_bytes: VecDeque::new(),
            media_events: VecDeque::new(),
            cursor: CursorState::default(),
        })
    }

    pub fn set_delay_us(&mut self, delay_us: fn(u32)) {
        self.delay_us = delay_us;
    }

    pub fn enum_stats(&self) -> HidEnumStats {
        self.enum_stats
    }

    pub fn intr_stats(&self) -> HidIntrStats {
        self.intr_stats
    }

    pub fn active_endpoint_count(&self) -> usize {
        self.endpoints.len()
    }

    /// Set Port Power on every root port so VBUS is enabled before probing
    /// connection status (xHCI port power is controller-owned on DWC3).
    pub fn power_root_ports(&mut self) {
        let max_ports = self.xhci.caps().max_ports;
        for port in 1..=max_ports {
            let _ = self.xhci.port_power(port, true);
        }
    }

    /// Raw PORTSC values for the root ports (bring-up diagnostics).
    pub fn root_port_status(&self) -> Vec<u32> {
        let max_ports = self.xhci.caps().max_ports;
        (1..=max_ports).map(|port| self.xhci.read_portsc(port).unwrap_or(0)).collect()
    }

    pub fn hotplug_pending(&self) -> bool {
        self.dirty_root_ports != 0 || self.hubs.iter().any(|h| h.dirty_ports != 0)
    }

    pub fn set_screen(&mut self, width: u32, height: u32) {
        self.cursor.set_screen(width, height);
    }

    pub fn kbd_pending(&self) -> bool {
        !self.kbd_bytes.is_empty()
    }

    pub fn pop_kbd_bytes(&mut self, out: &mut [u8]) -> usize {
        let mut n = 0;
        while n < out.len() {
            let Some(b) = self.kbd_bytes.pop_front() else { break };
            out[n] = b;
            n += 1;
        }
        n
    }

    pub fn pop_media_key(&mut self) -> Option<MediaKey> {
        self.media_events.pop_front()
    }

    /// Scan all root ports, enumerate connected USB hubs (1 level deep, as on
    /// Pi 4B's VL805 internal VLI hub), and bind all HID Keyboard/Mouse endpoints.
    pub fn enumerate_hid_devices(&mut self) -> usize {
        self.enum_stats = HidEnumStats::default();
        let max_ports = self.xhci.caps().max_ports;
        for port in 1..=max_ports {
            let Ok(portsc) = self.xhci.read_portsc(port) else { continue };
            let _ = self.xhci.clear_port_change_bits(port, PORTSC_CSC | PORTSC_PEC | PORTSC_PRC);
            if portsc & PORTSC_CCS == 0 {
                continue;
            }
            self.enum_stats.root_connected += 1;
            let post = if portsc & PORTSC_PED != 0 {
                portsc
            } else {
                match self.xhci.port_enable(port) {
                    Ok(p) => {
                        (self.delay_us)(50_000);
                        p
                    }
                    Err(e) => {
                        self.enum_stats.last_err = Some(e);
                        continue;
                    }
                }
            };
            self.enum_stats.root_post = post;
            let speed = PortSpeed::from_portsc(post);
            match self.probe_device(UsbRoute::root(port, speed), true) {
                Ok(slot_id) => {
                    if usize::from(port) <= self.root_slots.len() {
                        self.root_slots[usize::from(port) - 1] = slot_id;
                    }
                }
                Err(e) => {
                    self.enum_stats.last_err = Some(e);
                }
            }
        }
        self.enum_stats.endpoints = self.endpoints.len();
        self.endpoints.len()
    }

    fn make_setup(
        bm_request_type: u8,
        b_request: u8,
        w_value: u16,
        w_index: u16,
        w_length: u16,
        trt: SetupDataStage,
    ) -> SetupStageTrb {
        SetupStageTrb {
            bm_request_type,
            b_request,
            w_value,
            w_index,
            w_length,
            transfer_length: 8,
            trt,
            flags: TrbFlags::IDT,
        }
    }

    fn run_command(&mut self, cmd: Trb) -> Result<CommandCompletionEventTrb> {
        let cmd_type = cmd.trb_type();
        self.xhci.submit_command(&mut self.cmd_ring, &cmd)?;
        for _ in 0..64 {
            let event = match self.xhci.wait_event(&mut self.event_ring) {
                Ok(event) => event,
                Err(e) => {
                    port::println!(
                        "usb-hid: command type={cmd_type} wait failed: {e} sts={:#x} cmd={:#x} portsc={:#x} deq={} cyc={}",
                        self.xhci.usbsts(),
                        self.xhci.usbcmd(),
                        self.xhci.read_portsc(1).unwrap_or(0),
                        self.event_ring.dequeue,
                        self.event_ring.cycle
                    );
                    return Err(e);
                }
            };
            match event {
                Trb::CommandCompletionEvent(ev) => {
                    if ev.completion_code == COMPLETION_SUCCESS {
                        return Ok(ev);
                    }
                    port::println!(
                        "usb-hid: command type={cmd_type} slot={} failed cc={}",
                        ev.slot_id,
                        ev.completion_code
                    );
                    self.enum_stats.last_cc = ev.completion_code;
                    return Err("usb-hid: xhci command failed");
                }
                _ => continue,
            }
        }
        port::println!("usb-hid: command type={cmd_type} completion timeout");
        Err("usb-hid: command completion timeout")
    }

    fn wait_transfer(&mut self, slot_id: u8) -> Result<()> {
        for _ in 0..64 {
            let event = match self.xhci.wait_event(&mut self.event_ring) {
                Ok(event) => event,
                Err(e) => {
                    port::println!(
                        "usb-hid: transfer slot={slot_id} wait failed: {e} sts={:#x} cmd={:#x} portsc={:#x} deq={} cyc={}",
                        self.xhci.usbsts(),
                        self.xhci.usbcmd(),
                        self.xhci.read_portsc(1).unwrap_or(0),
                        self.event_ring.dequeue,
                        self.event_ring.cycle
                    );
                    return Err(e);
                }
            };
            match event {
                Trb::TransferEvent(ev) if ev.slot_id == slot_id => {
                    if ev.completion_code == COMPLETION_SUCCESS
                        || ev.completion_code == COMPLETION_SHORT_PACKET
                    {
                        return Ok(());
                    }
                    port::println!(
                        "usb-hid: transfer slot={slot_id} failed cc={}",
                        ev.completion_code
                    );
                    self.enum_stats.last_cc = ev.completion_code;
                    return Err("usb-hid: control transfer error");
                }
                _ => continue,
            }
        }
        port::println!("usb-hid: transfer slot={slot_id} completion timeout");
        Err("usb-hid: transfer timeout")
    }

    fn control_transfer(
        &mut self,
        slot_id: u8,
        ep0_ring: &mut TrbRing,
        setup: SetupStageTrb,
        data_buf: Option<&DmaBuf>,
        dir_in: bool,
    ) -> Result<()> {
        let status = StatusStageTrb {
            direction_in: !(dir_in && setup.w_length > 0),
            flags: TrbFlags::IOC,
        };
        if let Some(buf) = data_buf
            && setup.w_length > 0
        {
            let data = DataStageTrb {
                buffer: buf.phys,
                length: u32::from(setup.w_length),
                td_size: 0,
                direction_in: dir_in,
                flags: TrbFlags::NONE,
            };
            self.xhci.submit_transfer(
                ep0_ring,
                &[Trb::SetupStage(setup), Trb::DataStage(data), Trb::StatusStage(status)],
                slot_id,
                1,
            )?;
        } else {
            self.xhci.submit_transfer(
                ep0_ring,
                &[Trb::SetupStage(setup), Trb::StatusStage(status)],
                slot_id,
                1,
            )?;
        }
        let result = self.wait_transfer(slot_id);
        if let Err(e) = result {
            port::println!(
                "usb-hid: ctrl slot={slot_id} setup={:02x?} wlen={} in={} failed: {e}",
                [
                    setup.bm_request_type,
                    setup.b_request,
                    setup.w_value as u8,
                    (setup.w_value >> 8) as u8,
                    setup.w_index as u8,
                    (setup.w_index >> 8) as u8,
                    setup.w_length as u8,
                    (setup.w_length >> 8) as u8,
                ],
                setup.w_length,
                dir_in
            );
        }
        result
    }

    fn probe_device(&mut self, route: UsbRoute, recurse_hub: bool) -> Result<u8> {
        let enable_ev =
            self.run_command(Trb::EnableSlotCommand(EnableSlotCommandTrb { flags: TrbFlags::NONE }))?;
        let slot_id = enable_ev.slot_id;
        if slot_id == 0 {
            return Err("usb-hid: invalid slot id");
        }

        let dev_ctx = self.xhci.dma_mut().alloc(self.ctx_size * 32, 64)?;
        let input_ctx = self.xhci.dma_mut().alloc(self.ctx_size * 33, 64)?;
        let mut ep0_ring = self.xhci.alloc_trb_ring(32)?;
        self.xhci.dma_mut().write64(self.dcbaa.id, usize::from(slot_id) * 8, dev_ctx.phys);
        self.xhci.dma_mut().sync_for_device(self.dcbaa.phys, self.dcbaa.len);

        write_address_device_context(
            self.xhci.dma_mut(),
            input_ctx.id,
            self.ctx_size,
            route,
            ep0_ring.buf.phys,
            route.ep0_max_packet_size(),
            false,
            0,
        );
        self.xhci.dma_mut().sync_for_device(input_ctx.phys, input_ctx.len);
        let add = self.xhci.dma_mut().read32(input_ctx.id, 4);
        let sc0 = self.xhci.dma_mut().read32(input_ctx.id, self.ctx_size);
        let sc1 = self.xhci.dma_mut().read32(input_ctx.id, self.ctx_size + 4);
        let sc2 = self.xhci.dma_mut().read32(input_ctx.id, self.ctx_size + 8);
        let ep1 = self.xhci.dma_mut().read32(input_ctx.id, self.ctx_size * 2 + 4);
        let deq = self.xhci.dma_mut().read64(input_ctx.id, self.ctx_size * 2 + 8);
        let tx = self.xhci.dma_mut().read32(input_ctx.id, self.ctx_size * 2 + 16);
        let dcbaa_entry = self.xhci.dma_mut().read64(self.dcbaa.id, usize::from(slot_id) * 8);
        port::println!(
            "usb-hid: address slot={slot_id} port={} speed={:?} mps={} ctx={} in={:#x} dev={:#x} ep0={:#x} add={add:#x} sc={sc0:#x}/{sc1:#x}/{sc2:#x} ep1={ep1:#x} deq={deq:#x} tx={tx:#x} dcbaa={dcbaa_entry:#x}",
            route.root_port,
            route.speed,
            route.ep0_max_packet_size(),
            self.ctx_size,
            input_ctx.phys,
            dev_ctx.phys,
            ep0_ring.buf.phys
        );
        self.run_command(Trb::AddressDeviceCommand(AddressDeviceCommandTrb {
            input_context: input_ctx.phys,
            bsr: false,
            flags: TrbFlags::NONE.with_slot(slot_id),
        }))?;
        (self.delay_us)(10_000); // USB 2.0 §9.2.6.3 SetAddress recovery interval

        let ctrl_buf = self.xhci.dma_mut().alloc(512, 64)?;
        // Per xHCI §4.3: Full-Speed devices may use bMaxPacketSize0 of 8/16/32/64;
        // fetch 8 bytes first and update EP0 via EvaluateContext if < 64.
        if matches!(route.speed, PortSpeed::Full) {
            let get_dev8 = Self::make_setup(
                0x80,
                USB_REQ_GET_DESCRIPTOR,
                u16::from(USB_DESC_DEVICE) << 8,
                0,
                8,
                SetupDataStage::In,
            );
            self.control_transfer(slot_id, &mut ep0_ring, get_dev8, Some(&ctrl_buf), true)?;
            self.xhci.dma_mut().sync_for_cpu(ctrl_buf.phys, 8);
            let mut dev8 = [0u8; 8];
            self.xhci.dma_mut().read_bytes(ctrl_buf.id, 0, &mut dev8);
            let actual_mps0 = u16::from(dev8[7]);
            if matches!(actual_mps0, 8 | 16 | 32) {
                write_evaluate_ep0_mps_context(
                    self.xhci.dma_mut(),
                    input_ctx.id,
                    self.ctx_size,
                    actual_mps0,
                );
                self.xhci.dma_mut().sync_for_device(input_ctx.phys, input_ctx.len);
                let _ = self.run_command(Trb::EvaluateContextCommand(EvaluateContextCommandTrb {
                    input_context: input_ctx.phys,
                    flags: TrbFlags::NONE.with_slot(slot_id),
                }));
            }
        }

        let get_dev = Self::make_setup(
            0x80,
            USB_REQ_GET_DESCRIPTOR,
            u16::from(USB_DESC_DEVICE) << 8,
            0,
            18,
            SetupDataStage::In,
        );
        self.control_transfer(slot_id, &mut ep0_ring, get_dev, Some(&ctrl_buf), true)?;
        self.xhci.dma_mut().sync_for_cpu(ctrl_buf.phys, 18);
        let mut raw_dev = [0u8; 18];
        self.xhci.dma_mut().read_bytes(ctrl_buf.id, 0, &mut raw_dev);
        let dev_desc = DeviceDescriptor::parse(&raw_dev)?;
        self.enum_stats.devices_probed += 1;
        self.enum_stats.dev_vid = dev_desc.id_vendor;
        self.enum_stats.dev_pid = dev_desc.id_product;
        self.enum_stats.dev_class = dev_desc.b_device_class;

        // Read full Configuration 0 descriptor.
        let get_cfg_hdr = Self::make_setup(
            0x80,
            USB_REQ_GET_DESCRIPTOR,
            u16::from(USB_DESC_CONFIGURATION) << 8,
            0,
            9,
            SetupDataStage::In,
        );
        self.control_transfer(slot_id, &mut ep0_ring, get_cfg_hdr, Some(&ctrl_buf), true)?;
        self.xhci.dma_mut().sync_for_cpu(ctrl_buf.phys, 9);
        let mut raw_cfg_hdr = [0u8; 9];
        self.xhci.dma_mut().read_bytes(ctrl_buf.id, 0, &mut raw_cfg_hdr);
        let cfg_hdr = ConfigDescriptor::parse(&raw_cfg_hdr)?;
        let total_len = usize::from(cfg_hdr.w_total_length).min(512);
        let get_cfg_all = Self::make_setup(
            0x80,
            USB_REQ_GET_DESCRIPTOR,
            u16::from(USB_DESC_CONFIGURATION) << 8,
            0,
            total_len as u16,
            SetupDataStage::In,
        );
        self.control_transfer(slot_id, &mut ep0_ring, get_cfg_all, Some(&ctrl_buf), true)?;
        self.xhci.dma_mut().sync_for_cpu(ctrl_buf.phys, total_len);
        let mut cfg_blob = alloc::vec![0u8; total_len];
        self.xhci.dma_mut().read_bytes(ctrl_buf.id, 0, &mut cfg_blob);
        self.enum_stats.cfg_total = total_len as u16;
        let mut iface_count = 0u8;
        let mut ep_count = 0u8;
        for item in walk_descriptors(&cfg_blob).flatten() {
            match item {
                Descriptor::Interface(_) => iface_count = iface_count.saturating_add(1),
                Descriptor::Endpoint(_) => ep_count = ep_count.saturating_add(1),
                _ => {}
            }
        }
        self.enum_stats.iface_count = iface_count;
        self.enum_stats.ep_count = ep_count;

        let set_cfg = Self::make_setup(
            0x00,
            USB_REQ_SET_CONFIGURATION,
            u16::from(cfg_hdr.b_configuration_value),
            0,
            0,
            SetupDataStage::NoData,
        );
        self.control_transfer(slot_id, &mut ep0_ring, set_cfg, None, false)?;

        // Hub branch: enumerate 1 hop of downstream ports (VL805 internal VLI hub).
        if dev_desc.b_device_class == USB_CLASS_HUB && recurse_hub {
            self.enum_stats.hubs_found += 1;
            let desc_type = if matches!(route.speed, PortSpeed::Super | PortSpeed::SuperPlus) {
                HUB_DESC_TYPE_USB3
            } else {
                HUB_DESC_TYPE_USB2
            };
            let get_hub = Self::make_setup(
                0xA0,
                USB_REQ_GET_DESCRIPTOR,
                u16::from(desc_type) << 8,
                0,
                9,
                SetupDataStage::In,
            );
            if self.control_transfer(slot_id, &mut ep0_ring, get_hub, Some(&ctrl_buf), true).is_ok()
            {
                self.xhci.dma_mut().sync_for_cpu(ctrl_buf.phys, 9);
                let mut hub_raw = [0u8; 9];
                self.xhci.dma_mut().read_bytes(ctrl_buf.id, 0, &mut hub_raw);
                let nports = hub_raw[2].min(8);
                let ttt = (hub_raw[3] >> 5) & 0x3;
                let pwr_on_us = u32::from(hub_raw[5]).saturating_mul(2_000).saturating_add(20_000).max(100_000);
                // Find the hub's status-change Interrupt-IN endpoint so ConfigureEndpoint
                // has a valid endpoint context alongside Slot (with A1/EP0 = 0), and keep
                // its ring so live hot-plugging can watch downstream port-change bitmaps.
                let mut hub_int_ep = None;
                let mut hub_status_ep: Option<(u8, TrbRing, u16)> = None;
                for item in walk_descriptors(&cfg_blob).flatten() {
                    if let Descriptor::Endpoint(ep) = item
                        && ep.direction_in()
                        && ep.transfer_type() == EndpointTransferType::Interrupt
                    {
                        if let Ok(ring) = self.xhci.alloc_trb_ring(16) {
                            let dci = xhci_dci_in(ep.endpoint_number());
                            let mps = ep.max_packet_size().max(1);
                            hub_int_ep = Some((
                                dci,
                                ring.buf.phys,
                                mps,
                                ep.b_interval.max(1),
                            ));
                            hub_status_ep = Some((dci, ring, mps));
                        }
                        break;
                    }
                }
                write_configure_hub_context(
                    self.xhci.dma_mut(),
                    input_ctx.id,
                    self.ctx_size,
                    route,
                    nports,
                    ttt,
                    hub_int_ep,
                );
                self.xhci.dma_mut().sync_for_device(input_ctx.phys, input_ctx.len);
                if let Err(e) = self.run_command(Trb::ConfigureEndpointCommand(
                    ConfigureEndpointCommandTrb {
                        input_context: input_ctx.phys,
                        deconfigure: false,
                        flags: TrbFlags::NONE.with_slot(slot_id),
                    },
                )) {
                    self.enum_stats.last_err = Some(e);
                }

                for hp in 1..=nports {
                    let pwr = Self::make_setup(
                        0x23,
                        USB_REQ_SET_FEATURE,
                        HUB_PORT_FEATURE_POWER,
                        u16::from(hp),
                        0,
                        SetupDataStage::NoData,
                    );
                    let _ = self.control_transfer(slot_id, &mut ep0_ring, pwr, None, false);
                }
                (self.delay_us)(pwr_on_us);
                let mut port_slots = [0u8; 8];
                for hp in 1..=nports {
                    let Some(child_speed) = self.reset_hub_port(slot_id, &mut ep0_ring, &ctrl_buf, hp)
                    else {
                        self.clear_hub_port_changes(slot_id, &mut ep0_ring, hp);
                        continue;
                    };
                    let tt_slot = if matches!(route.speed, PortSpeed::High)
                        && matches!(child_speed, PortSpeed::Low | PortSpeed::Full)
                    {
                        slot_id
                    } else {
                        0
                    };
                    let child_route = UsbRoute::behind_hub(route.root_port, hp, tt_slot, child_speed);
                    match self.probe_device(child_route, false) {
                        Ok(child_slot) => {
                            if usize::from(hp) <= port_slots.len() {
                                port_slots[usize::from(hp) - 1] = child_slot;
                            }
                        }
                        Err(e) => {
                            self.enum_stats.last_err = Some(e);
                        }
                    }
                    self.clear_hub_port_changes(slot_id, &mut ep0_ring, hp);
                }
                if let Some((status_dci, status_ring, status_mps)) = hub_status_ep
                    && let Ok(status_buf) =
                        self.xhci.dma_mut().alloc(usize::from(status_mps).max(8), 64)
                {
                    let mut hub = ActiveHub {
                        slot_id,
                        route,
                        nports,
                        ep0_ring,
                        ctrl_buf,
                        status_dci,
                        status_ring,
                        status_buf,
                        status_mps,
                        status_armed: false,
                        port_slots,
                        dirty_ports: 0,
                    };
                    if self.arm_hub_status(&mut hub).is_ok() {
                        hub.status_armed = true;
                    }
                    self.hubs.push(hub);
                }
            }
            return Ok(slot_id);
        }

        // HID branch: discover Keyboard & Mouse/Trackpad interfaces (Logitech K400+ has both).
        let unifying = is_logitech_unifying(dev_desc.id_vendor, dev_desc.id_product);
        let (_, bindings) = discover_hid_interfaces(dev_desc.id_vendor, dev_desc.id_product, &cfg_blob)?;
        self.enum_stats.bindings = bindings.len() as u8;
        let mut max_dci = 1u8;
        for b in bindings {
            let proto = if b.use_report_protocol { HID_PROTOCOL_REPORT } else { HID_PROTOCOL_BOOT };
            let set_proto = Self::make_setup(
                0x21,
                HID_REQ_SET_PROTOCOL,
                proto,
                u16::from(b.interface_num),
                0,
                SetupDataStage::NoData,
            );
            let _ = self.control_transfer(slot_id, &mut ep0_ring, set_proto, None, false);
            let set_idle = Self::make_setup(
                0x21,
                HID_REQ_SET_IDLE,
                0,
                u16::from(b.interface_num),
                0,
                SetupDataStage::NoData,
            );
            let _ = self.control_transfer(slot_id, &mut ep0_ring, set_idle, None, false);

            let mouse_layout = if b.role == HidRole::Mouse && !unifying {
                Some(
                    self.fetch_mouse_layout(slot_id, &mut ep0_ring, &ctrl_buf, b.interface_num)
                        .unwrap_or_else(MouseReportLayout::fallback),
                )
            } else {
                None
            };

            let dci = xhci_dci_in(b.ep_num);
            max_dci = max_dci.max(dci);
            let ring = self.xhci.alloc_trb_ring(16)?;
            let data_buf = self.xhci.dma_mut().alloc(usize::from(b.max_packet_size).max(16), 64)?;
            write_configure_int_in_context_entries(
                self.xhci.dma_mut(),
                input_ctx.id,
                self.ctx_size,
                route,
                dci,
                max_dci,
                ring.buf.phys,
                b.max_packet_size,
                b.interval,
            );
            self.xhci.dma_mut().sync_for_device(input_ctx.phys, input_ctx.len);
            if self
                .run_command(Trb::ConfigureEndpointCommand(ConfigureEndpointCommandTrb {
                    input_context: input_ctx.phys,
                    deconfigure: false,
                    flags: TrbFlags::NONE.with_slot(slot_id),
                }))
                .is_ok()
            {
                let mut ep = ActiveHidEndpoint {
                    slot_id,
                    dci,
                    role: b.role,
                    report_protocol: b.use_report_protocol,
                    mouse_layout,
                    mps: b.max_packet_size,
                    ring,
                    data_buf,
                    kbd: BootKeyboard::new(),
                };
                self.arm_interrupt_in(&mut ep)?;
                self.endpoints.push(ep);
            }
        }
        Ok(slot_id)
    }

    fn fetch_mouse_layout(
        &mut self,
        slot_id: u8,
        ep0_ring: &mut TrbRing,
        ctrl_buf: &DmaBuf,
        interface_num: u8,
    ) -> Option<MouseReportLayout> {
        let len = ctrl_buf.len.min(512);
        if len < 64 {
            return None;
        }
        let zeros = alloc::vec![0u8; len];
        self.xhci.dma_mut().write_bytes(ctrl_buf.id, 0, &zeros);
        self.xhci.dma_mut().sync_for_device(ctrl_buf.phys, len);
        let get_report = Self::make_setup(
            0x81,
            USB_REQ_GET_DESCRIPTOR,
            u16::from(USB_DESC_HID_REPORT) << 8,
            u16::from(interface_num),
            len as u16,
            SetupDataStage::In,
        );
        self.control_transfer(slot_id, ep0_ring, get_report, Some(ctrl_buf), true).ok()?;
        self.xhci.dma_mut().sync_for_cpu(ctrl_buf.phys, len);
        let mut raw = alloc::vec![0u8; len];
        self.xhci.dma_mut().read_bytes(ctrl_buf.id, 0, &mut raw);
        parse_mouse_report_descriptor(&raw)
    }

    fn clear_hub_port_changes(&mut self, hub_slot: u8, ep0_ring: &mut TrbRing, port: u8) {
        for feat in [
            HUB_PORT_FEATURE_C_CONNECTION,
            HUB_PORT_FEATURE_C_ENABLE,
            HUB_PORT_FEATURE_C_SUSPEND,
            HUB_PORT_FEATURE_C_OVER_CURRENT,
            HUB_PORT_FEATURE_C_RESET,
        ] {
            let clr = Self::make_setup(
                0x23,
                USB_REQ_CLEAR_FEATURE,
                feat,
                u16::from(port),
                0,
                SetupDataStage::NoData,
            );
            let _ = self.control_transfer(hub_slot, ep0_ring, clr, None, false);
        }
    }

    fn arm_hub_status(&mut self, hub: &mut ActiveHub) -> Result<()> {
        let trb = NormalTrb {
            buffer: hub.status_buf.phys,
            length: u32::from(hub.status_mps),
            td_size: 0,
            flags: TrbFlags::IOC | TrbFlags::ISP,
        };
        self.xhci.submit_transfer(&mut hub.status_ring, &[Trb::Normal(trb)], hub.slot_id, hub.status_dci)
    }

    /// Tear down all HID endpoints belonging to `slot_id` and issue `DisableSlot`.
    /// Returns the number of endpoints removed.
    fn disable_slot(&mut self, slot_id: u8) -> usize {
        if slot_id == 0 {
            return 0;
        }
        let before = self.endpoints.len();
        self.endpoints.retain(|ep| ep.slot_id != slot_id);
        let removed = before - self.endpoints.len();
        let _ = self.run_command(Trb::DisableSlotCommand(DisableSlotCommandTrb {
            flags: TrbFlags::NONE.with_slot(slot_id),
        }));
        self.xhci.dma_mut().write64(self.dcbaa.id, usize::from(slot_id) * 8, 0);
        self.xhci.dma_mut().sync_for_device(self.dcbaa.phys, self.dcbaa.len);
        removed
    }

    /// Service any pending root-port or hub-port hot-plug changes outside IRQ context.
    /// Returns `(added_endpoints, removed_endpoints)`.
    pub fn service_hotplug(&mut self) -> (usize, usize) {
        let mut added = 0usize;
        let mut removed = 0usize;

        // 1. Downstream hub ports (e.g. Raspberry Pi 4B's 4 physical USB-A ports).
        let mut hubs = core::mem::take(&mut self.hubs);
        for hub in &mut hubs {
            let dirty = hub.dirty_ports;
            if dirty == 0 && hub.status_armed {
                continue;
            }
            hub.dirty_ports = 0;
            for hp in 1..=hub.nports {
                if dirty & (1u16 << hp) == 0 {
                    continue;
                }
                let get_st = Self::make_setup(
                    0xA3,
                    USB_REQ_GET_STATUS,
                    0,
                    u16::from(hp),
                    4,
                    SetupDataStage::In,
                );
                let connected = if self
                    .control_transfer(hub.slot_id, &mut hub.ep0_ring, get_st, Some(&hub.ctrl_buf), true)
                    .is_ok()
                {
                    self.xhci.dma_mut().sync_for_cpu(hub.ctrl_buf.phys, 4);
                    let mut raw = [0u8; 4];
                    self.xhci.dma_mut().read_bytes(hub.ctrl_buf.id, 0, &mut raw);
                    let status = u16::from_le_bytes([raw[0], raw[1]]);
                    status & HUB_PORT_STATUS_CONNECTION != 0
                } else {
                    false
                };
                self.clear_hub_port_changes(hub.slot_id, &mut hub.ep0_ring, hp);

                let slot_idx = usize::from(hp) - 1;
                if slot_idx < hub.port_slots.len() && hub.port_slots[slot_idx] != 0 {
                    let old_slot = hub.port_slots[slot_idx];
                    hub.port_slots[slot_idx] = 0;
                    removed += self.disable_slot(old_slot);
                }

                if connected {
                    // USB 2.0 §7.1.7.3 attachment debounce (TATTDB >= 100 ms).
                    (self.delay_us)(100_000);
                    if let Some(child_speed) =
                        self.reset_hub_port(hub.slot_id, &mut hub.ep0_ring, &hub.ctrl_buf, hp)
                    {
                        let tt_slot = if matches!(hub.route.speed, PortSpeed::High)
                            && matches!(child_speed, PortSpeed::Low | PortSpeed::Full)
                        {
                            hub.slot_id
                        } else {
                            0
                        };
                        let child_route =
                            UsbRoute::behind_hub(hub.route.root_port, hp, tt_slot, child_speed);
                        let eps_before = self.endpoints.len();
                        if let Ok(new_slot) = self.probe_device(child_route, false) {
                            if slot_idx < hub.port_slots.len() {
                                hub.port_slots[slot_idx] = new_slot;
                            }
                            added += self.endpoints.len().saturating_sub(eps_before);
                        }
                    }
                    self.clear_hub_port_changes(hub.slot_id, &mut hub.ep0_ring, hp);
                }
            }
            if !hub.status_armed && self.arm_hub_status(hub).is_ok() {
                hub.status_armed = true;
            }
        }
        self.hubs = hubs;

        // 2. Root-hub ports (USB 3.0 ports 2..5 on VL805 or direct ports on other boards).
        let dirty_roots = self.dirty_root_ports;
        self.dirty_root_ports = 0;
        let max_ports = self.xhci.caps().max_ports.min(31);
        for port in 1..=max_ports {
            if dirty_roots & (1u32 << port) == 0 {
                continue;
            }
            let Ok(portsc) = self.xhci.read_portsc(port) else { continue };
            let _ = self.xhci.clear_port_change_bits(port, PORTSC_CSC | PORTSC_PEC | PORTSC_PRC);
            let is_active_hub = self.hubs.iter().any(|h| h.route.root_port == port);
            if is_active_hub && portsc & PORTSC_CCS != 0 {
                continue;
            }
            let ridx = usize::from(port) - 1;
            if self.root_slots[ridx] != 0 {
                let old_slot = self.root_slots[ridx];
                self.root_slots[ridx] = 0;
                removed += self.disable_slot(old_slot);
            }
            if portsc & PORTSC_CCS != 0 {
                (self.delay_us)(100_000);
                let post = if portsc & PORTSC_PED != 0 {
                    portsc
                } else {
                    match self.xhci.port_enable(port) {
                        Ok(p) => {
                            (self.delay_us)(10_000);
                            p
                        }
                        Err(_) => continue,
                    }
                };
                let speed = PortSpeed::from_portsc(post);
                let eps_before = self.endpoints.len();
                if let Ok(new_slot) = self.probe_device(UsbRoute::root(port, speed), true) {
                    self.root_slots[ridx] = new_slot;
                    added += self.endpoints.len().saturating_sub(eps_before);
                }
            }
        }

        (added, removed)
    }

    fn reset_hub_port(
        &mut self,
        hub_slot: u8,
        ep0_ring: &mut TrbRing,
        buf: &DmaBuf,
        port: u8,
    ) -> Option<PortSpeed> {
        let get_st =
            Self::make_setup(0xA3, USB_REQ_GET_STATUS, 0, u16::from(port), 4, SetupDataStage::In);
        self.control_transfer(hub_slot, ep0_ring, get_st, Some(buf), true).ok()?;
        self.xhci.dma_mut().sync_for_cpu(buf.phys, 4);
        let mut raw = [0u8; 4];
        self.xhci.dma_mut().read_bytes(buf.id, 0, &mut raw);
        let status = u16::from_le_bytes([raw[0], raw[1]]);
        if status & HUB_PORT_STATUS_CONNECTION == 0 {
            return None;
        }
        let rst = Self::make_setup(
            0x23,
            USB_REQ_SET_FEATURE,
            HUB_PORT_FEATURE_RESET,
            u16::from(port),
            0,
            SetupDataStage::NoData,
        );
        self.control_transfer(hub_slot, ep0_ring, rst, None, false).ok()?;
        (self.delay_us)(20_000);
        for _ in 0..64 {
            self.control_transfer(hub_slot, ep0_ring, get_st, Some(buf), true).ok()?;
            self.xhci.dma_mut().sync_for_cpu(buf.phys, 4);
            self.xhci.dma_mut().read_bytes(buf.id, 0, &mut raw);
            let st = u16::from_le_bytes([raw[0], raw[1]]);
            if st & HUB_PORT_STATUS_RESET == 0 && st & HUB_PORT_STATUS_ENABLE != 0 {
                for feat in [HUB_PORT_FEATURE_C_CONNECTION, HUB_PORT_FEATURE_C_RESET] {
                    let clr = Self::make_setup(
                        0x23,
                        USB_REQ_CLEAR_FEATURE,
                        feat,
                        u16::from(port),
                        0,
                        SetupDataStage::NoData,
                    );
                    let _ = self.control_transfer(hub_slot, ep0_ring, clr, None, false);
                }
                (self.delay_us)(10_000);
                return Some(if st & HUB_PORT_STATUS_LOW_SPEED != 0 {
                    PortSpeed::Low
                } else if st & HUB_PORT_STATUS_HIGH_SPEED != 0 {
                    PortSpeed::High
                } else {
                    PortSpeed::Full
                });
            }
            (self.delay_us)(2_000);
        }
        None
    }

    fn arm_interrupt_in(&mut self, ep: &mut ActiveHidEndpoint) -> Result<()> {
        let trb = NormalTrb {
            buffer: ep.data_buf.phys,
            length: u32::from(ep.mps),
            td_size: 0,
            flags: TrbFlags::IOC | TrbFlags::ISP,
        };
        self.xhci.submit_transfer(&mut ep.ring, &[Trb::Normal(trb)], ep.slot_id, ep.dci)
    }

    /// Non-blocking poll of pending xHCI Transfer and Port Status Change Events;
    /// appends decoded keyboard UTF-8 bytes internally, emits clamped mouse samples,
    /// and flags any root/hub port hot-plug events for `service_hotplug()`.
    pub fn poll(&mut self, mouse_out: &mut Vec<MouseSample>) {
        for _ in 0..32 {
            let Ok(Some(ev)) = self.xhci.next_event(&mut self.event_ring) else {
                break;
            };
            match ev {
                Trb::PortStatusChangeEvent(psc) => {
                    if psc.port_id >= 1 && psc.port_id < 32 {
                        self.dirty_root_ports |= 1u32 << psc.port_id;
                    }
                    continue;
                }
                Trb::TransferEvent(te) => {
                    // Check active hubs' Interrupt-IN status-change endpoints first.
                    if let Some(hidx) = self.hubs.iter().position(|h| {
                        h.slot_id == te.slot_id
                            && te.trb_pointer >= h.status_ring.buf.phys
                            && te.trb_pointer < h.status_ring.buf.phys + h.status_ring.buf.len as u64
                    }) {
                        self.hubs[hidx].status_armed = false;
                        if te.completion_code == COMPLETION_SUCCESS
                            || te.completion_code == COMPLETION_SHORT_PACKET
                        {
                            let mut bitmap = [0u8; 2];
                            let len = usize::from(self.hubs[hidx].status_mps).min(bitmap.len());
                            let phys = self.hubs[hidx].status_buf.phys;
                            let id = self.hubs[hidx].status_buf.id;
                            self.xhci.dma_mut().sync_for_cpu(phys, len);
                            self.xhci.dma_mut().read_bytes(id, 0, &mut bitmap[..len]);
                            let mask = u16::from_le_bytes(bitmap) & 0x01FE; // bits 1..=8
                            if mask != 0 {
                                self.hubs[hidx].dirty_ports |= mask;
                            } else {
                                // Spurious zero bitmap: immediately re-arm.
                                let mut hub = self.hubs.swap_remove(hidx);
                                if self.arm_hub_status(&mut hub).is_ok() {
                                    hub.status_armed = true;
                                }
                                self.hubs.push(hub);
                            }
                        }
                        continue;
                    }

                    let Some(idx) = self.endpoints.iter().position(|ep| {
                        ep.slot_id == te.slot_id
                            && te.trb_pointer >= ep.ring.buf.phys
                            && te.trb_pointer < ep.ring.buf.phys + ep.ring.buf.len as u64
                    }) else {
                        continue;
                    };
                    let mut raw = [0u8; 64];
                    let mps = usize::from(self.endpoints[idx].mps).min(raw.len());
                    let phys = self.endpoints[idx].data_buf.phys;
                    let buf_id = self.endpoints[idx].data_buf.id;
                    let ok = te.completion_code == COMPLETION_SUCCESS
                        || te.completion_code == COMPLETION_SHORT_PACKET;
                    self.intr_stats.events = self.intr_stats.events.saturating_add(1);
                    self.intr_stats.last_cc = te.completion_code;
                    self.intr_stats.last_role = match self.endpoints[idx].role {
                        HidRole::Keyboard => 1,
                        HidRole::Mouse => 2,
                    };
                    if ok {
                        let xferred = mps.saturating_sub(te.length as usize).min(mps);
                        self.intr_stats.ok = self.intr_stats.ok.saturating_add(1);
                        self.intr_stats.last_xfer = xferred;
                        self.xhci.dma_mut().sync_for_cpu(phys, mps);
                        self.xhci.dma_mut().read_bytes(buf_id, 0, &mut raw[..mps]);
                        let slice = if xferred > 0 { &raw[..xferred] } else { &raw[..mps] };
                        let role = self.endpoints[idx].role;
                        let report_proto = self.endpoints[idx].report_protocol;
                        let mouse_layout = self.endpoints[idx].mouse_layout;
                        match role {
                            HidRole::Keyboard => {
                                self.intr_stats.kbd_reports =
                                    self.intr_stats.kbd_reports.saturating_add(1);
                                if let Ok(delta) = self.endpoints[idx].kbd.update(slice) {
                                    self.cursor.mods = hid_modifiers_to_r9(delta.modifiers);
                                    for &usage in delta.pressed.as_slice() {
                                        if let Some(ch) = hid_usage_to_char(usage, delta.modifiers) {
                                            let mut enc = [0u8; 4];
                                            let s = ch.encode_utf8(&mut enc);
                                            for &b in s.as_bytes() {
                                                self.kbd_bytes.push_back(b);
                                            }
                                        }
                                    }
                                }
                            }
                            HidRole::Mouse => {
                                self.intr_stats.mouse_reports =
                                    self.intr_stats.mouse_reports.saturating_add(1);
                                let decoded = match mouse_layout {
                                    Some(layout) => decode_mouse_report(slice, &layout),
                                    None => decode_pointer_report(slice, report_proto),
                                };
                                if let Ok(ev) = decoded {
                                    match ev {
                                        HidPointerEvent::Pointer(p) => {
                                            self.cursor.apply(p, mouse_out)
                                        }
                                        HidPointerEvent::Media(m) => self.media_events.push_back(m),
                                        HidPointerEvent::None => {}
                                    }
                                }
                            }
                        }
                        // Re-arm interrupt-IN transfer for the next report (skip on error
                        // so a disconnected device doesn't storm the event ring).
                        let mut ep = self.endpoints.swap_remove(idx);
                        if self.arm_interrupt_in(&mut ep).is_err() {
                            self.intr_stats.rearm_errors =
                                self.intr_stats.rearm_errors.saturating_add(1);
                        }
                        self.endpoints.push(ep);
                    } else {
                        self.intr_stats.errors = self.intr_stats.errors.saturating_add(1);
                    }
                }
                _ => continue,
            }
        }
    }
}
