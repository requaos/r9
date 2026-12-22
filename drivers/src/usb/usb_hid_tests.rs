use alloc::vec;
use alloc::vec::Vec;

use crate::usb_hid::{
    CursorState, HidPointerEvent, HidRole, LOGITECH_UNIFYING_PID, LOGITECH_VENDOR_ID, MOD_LALT,
    MOD_LCTRL, MOD_LGUI, MOD_LSHIFT, MOD_RALT, MOD_RCTRL, MOD_RGUI, MOD_RSHIFT, MediaKey,
    MouseReportLayout, P9_BTN_LEFT, P9_BTN_MIDDLE, P9_BTN_RIGHT, P9_BTN_WHEEL_DOWN, P9_BTN_WHEEL_UP,
    PointerDelta, R9_MOD_ALT, R9_MOD_CTRL, R9_MOD_META, R9_MOD_SHIFT, USB_CLASS_HID,
    USB_PROTO_KEYBOARD, USB_PROTO_MOUSE, USB_SUBCLASS_BOOT, UsbRoute, decode_mouse_report,
    decode_pointer_report, discover_hid_interfaces, hid_buttons_to_plan9, hid_modifiers_to_r9,
    hid_usage_to_char, parse_mouse_report_descriptor, write_address_device_context,
    write_configure_hub_context, write_configure_int_in_context, xhci_dci_in,
    xhci_interrupt_interval,
};
use crate::xhci::{
    ConfigDescriptor, DisableSlotCommandTrb, DmaBuf, EndpointDescriptor, HID_MOUSE_BTN_LEFT,
    HID_MOUSE_BTN_MIDDLE, HID_MOUSE_BTN_RIGHT, InterfaceDescriptor, PortSpeed, Trb, TrbFlags,
    XhciDma,
};

struct MockDma {
    bufs: Vec<Vec<u8>>,
}

impl MockDma {
    fn new() -> Self {
        Self { bufs: Vec::new() }
    }
}

impl XhciDma for MockDma {
    fn alloc(&mut self, size: usize, _align: usize) -> port::Result<DmaBuf> {
        let id = self.bufs.len();
        self.bufs.push(vec![0u8; size]);
        Ok(DmaBuf { phys: 0x1000_0000 + (id as u64) * 0x1000, id, len: size })
    }

    fn write32(&mut self, id: usize, offset: usize, val: u32) {
        self.bufs[id][offset..offset + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn read32(&self, id: usize, offset: usize) -> u32 {
        u32::from_le_bytes(self.bufs[id][offset..offset + 4].try_into().unwrap())
    }

    fn write64(&mut self, id: usize, offset: usize, val: u64) {
        self.bufs[id][offset..offset + 8].copy_from_slice(&val.to_le_bytes());
    }

    fn read64(&self, id: usize, offset: usize) -> u64 {
        u64::from_le_bytes(self.bufs[id][offset..offset + 8].try_into().unwrap())
    }

    fn write_bytes(&mut self, id: usize, offset: usize, data: &[u8]) {
        self.bufs[id][offset..offset + data.len()].copy_from_slice(data);
    }

    fn read_bytes(&self, id: usize, offset: usize, out: &mut [u8]) {
        out.copy_from_slice(&self.bufs[id][offset..offset + out.len()]);
    }

    fn phys(&self, id: usize) -> u64 {
        0x1000_0000 + (id as u64) * 0x1000
    }

    fn sync_for_device(&mut self, _phys: u64, _len: usize) {}
    fn sync_for_cpu(&mut self, _phys: u64, _len: usize) {}
}

#[test]
fn hid_keyboard_usage_translation_covers_ascii_shift_ctrl_and_plan9_arrows() {
    assert_eq!(hid_usage_to_char(0x04, 0), Some('a'));
    assert_eq!(hid_usage_to_char(0x04, MOD_LSHIFT), Some('A'));
    assert_eq!(hid_usage_to_char(0x06, MOD_LCTRL), Some('\x03')); // Ctrl+C
    assert_eq!(hid_usage_to_char(0x1E, 0), Some('1'));
    assert_eq!(hid_usage_to_char(0x1E, MOD_LSHIFT), Some('!'));
    assert_eq!(hid_usage_to_char(0x28, 0), Some('\n'));
    assert_eq!(hid_usage_to_char(0x2A, 0), Some('\x08'));
    assert_eq!(hid_usage_to_char(0x52, 0), Some('\u{F00E}')); // Plan 9 Kup
    assert_eq!(hid_usage_to_char(0x51, 0), Some('\u{F800}')); // Plan 9 Kdown
    assert_eq!(hid_usage_to_char(0x50, 0), Some('\u{F011}')); // Plan 9 Kleft
    assert_eq!(hid_usage_to_char(0x4F, 0), Some('\u{F012}')); // Plan 9 Kright
}

#[test]
fn hid_modifiers_map_both_left_and_right_to_r9_devdraw_mask() {
    assert_eq!(hid_modifiers_to_r9(MOD_LCTRL), R9_MOD_CTRL);
    assert_eq!(hid_modifiers_to_r9(MOD_RCTRL), R9_MOD_CTRL);
    assert_eq!(hid_modifiers_to_r9(MOD_LALT), R9_MOD_ALT);
    assert_eq!(hid_modifiers_to_r9(MOD_RALT), R9_MOD_ALT);
    assert_eq!(hid_modifiers_to_r9(MOD_LSHIFT), R9_MOD_SHIFT);
    assert_eq!(hid_modifiers_to_r9(MOD_RSHIFT), R9_MOD_SHIFT);
    assert_eq!(hid_modifiers_to_r9(MOD_LGUI), R9_MOD_META);
    assert_eq!(hid_modifiers_to_r9(MOD_RGUI), R9_MOD_META);
    assert_eq!(
        hid_modifiers_to_r9(MOD_RCTRL | MOD_LSHIFT),
        R9_MOD_CTRL | R9_MOD_SHIFT
    );
}

#[test]
fn hid_buttons_remap_right_and_middle_to_plan9_order() {
    assert_eq!(hid_buttons_to_plan9(HID_MOUSE_BTN_LEFT), P9_BTN_LEFT);
    assert_eq!(hid_buttons_to_plan9(HID_MOUSE_BTN_RIGHT), P9_BTN_RIGHT);
    assert_eq!(hid_buttons_to_plan9(HID_MOUSE_BTN_MIDDLE), P9_BTN_MIDDLE);
    assert_eq!(
        hid_buttons_to_plan9(HID_MOUSE_BTN_LEFT | HID_MOUSE_BTN_RIGHT),
        P9_BTN_LEFT | P9_BTN_RIGHT
    );
}

#[test]
fn logitech_k400_report_protocol_decodes_12bit_trackpad_and_media_keys() {
    // Report ID 0x02: left button, dx = -5 (0xFFB), dy = +12 (0x00C), wheel = -1, pan = 2.
    // byte2 = x_lo = 0xFB
    // byte3 = ((y & 0xF) << 4) | ((x >> 8) & 0xF) = (0xC << 4) | 0xF = 0xCF
    // byte4 = (y >> 4) & 0xFF = 0x00
    let trackpad = [0x02u8, HID_MOUSE_BTN_LEFT, 0xFB, 0xCF, 0x00, 0xFF, 0x02];
    assert_eq!(
        decode_pointer_report(&trackpad, true),
        Ok(HidPointerEvent::Pointer(PointerDelta {
            buttons: P9_BTN_LEFT,
            dx: -5,
            dy: 12,
            wheel: -1,
            pan: 2,
        }))
    );

    // Report ID 0x03: Consumer Control Mute (0x00E2), Vol+ (0x00E9), Vol- (0x00EA).
    assert_eq!(
        decode_pointer_report(&[0x03, 0xE2, 0x00], true),
        Ok(HidPointerEvent::Media(MediaKey::Mute))
    );
    assert_eq!(
        decode_pointer_report(&[0x03, 0xE9, 0x00], true),
        Ok(HidPointerEvent::Media(MediaKey::VolumeUp))
    );
    assert_eq!(
        decode_pointer_report(&[0x03, 0xEA, 0x00], true),
        Ok(HidPointerEvent::Media(MediaKey::VolumeDown))
    );
    assert_eq!(decode_pointer_report(&[0x03, 0x00, 0x00], true), Ok(HidPointerEvent::None));
}

fn standard_mouse_descriptor() -> Vec<u8> {
    vec![
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01,
        0x29, 0x05, 0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01,
        0x75, 0x03, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81,
        0x25, 0x7F, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xC0, 0xC0,
    ]
}

#[test]
fn parses_standard_mouse_descriptor_and_decodes_wheel_detents() {
    let layout = parse_mouse_report_descriptor(&standard_mouse_descriptor()).expect("descriptor");
    assert_eq!(layout.report_id, None);
    assert_eq!((layout.button_offset, layout.button_bits), (0, 5));
    assert_eq!((layout.x_offset, layout.x_bits), (8, 8));
    assert_eq!((layout.y_offset, layout.y_bits), (16, 8));
    assert_eq!((layout.wheel_offset, layout.wheel_bits), (Some(24), 8));

    let up = decode_mouse_report(&[0x01, 0x05, 0xFE, 0x01], &layout).unwrap();
    assert_eq!(
        up,
        HidPointerEvent::Pointer(PointerDelta {
            buttons: P9_BTN_LEFT,
            dx: 5,
            dy: -2,
            wheel: 1,
            pan: 0,
        })
    );
    let mut cursor = CursorState::new(100, 80);
    let mut samples = Vec::new();
    let HidPointerEvent::Pointer(delta) = up else { panic!("pointer") };
    cursor.apply(delta, &mut samples);
    assert_eq!(samples.len(), 2);
    assert_eq!(samples[0].buttons, P9_BTN_LEFT | P9_BTN_WHEEL_UP);
    assert_eq!(samples[1].buttons, P9_BTN_LEFT);

    let down = decode_mouse_report(&[0x04, 0x00, 0x00, 0xFF], &layout).unwrap();
    assert_eq!(
        down,
        HidPointerEvent::Pointer(PointerDelta {
            buttons: P9_BTN_MIDDLE,
            dx: 0,
            dy: 0,
            wheel: -1,
            pan: 0,
        })
    );
}

#[test]
fn parses_report_id_and_12bit_mouse_layouts() {
    let mut descriptor = standard_mouse_descriptor();
    let id_at = 10;
    descriptor.splice(id_at..id_at, [0x85, 0x02]);
    let layout = parse_mouse_report_descriptor(&descriptor).expect("report id layout");
    assert_eq!(layout.report_id, Some(0x02));
    assert_eq!(decode_mouse_report(&[0x03, 0x00, 0x00, 0x00, 0x00], &layout).unwrap(), HidPointerEvent::None);
    assert_eq!(
        decode_mouse_report(&[0x02, 0x04, 0xFD, 0x03, 0xFF], &layout).unwrap(),
        HidPointerEvent::Pointer(PointerDelta {
            buttons: P9_BTN_MIDDLE,
            dx: -3,
            dy: 3,
            wheel: -1,
            pan: 0,
        })
    );

    let twelve_bit = [
        0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x95, 0x03,
        0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30,
        0x09, 0x31, 0x75, 0x0C, 0x95, 0x02, 0x81, 0x06, 0x09, 0x38, 0x75, 0x08, 0x95, 0x01,
        0x81, 0x06, 0xC0,
    ];
    let layout = parse_mouse_report_descriptor(&twelve_bit).expect("12-bit layout");
    assert_eq!((layout.x_offset, layout.x_bits), (8, 12));
    assert_eq!((layout.y_offset, layout.y_bits), (20, 12));
    assert_eq!((layout.wheel_offset, layout.wheel_bits), (Some(32), 8));
    let packed = 0x01u64 | (0xFFBu64 << 8) | (0x00Cu64 << 20) | (0xFFu64 << 32);
    let bytes = packed.to_le_bytes();
    assert_eq!(
        decode_mouse_report(&bytes[..5], &layout).unwrap(),
        HidPointerEvent::Pointer(PointerDelta {
            buttons: P9_BTN_LEFT,
            dx: -5,
            dy: 12,
            wheel: -1,
            pan: 0,
        })
    );
}

#[test]
fn mouse_report_fallback_handles_3_and_4_byte_reports() {
    let layout = MouseReportLayout::fallback();
    assert_eq!(
        decode_mouse_report(&[0x01, 0xFE, 0x03], &layout).unwrap(),
        HidPointerEvent::Pointer(PointerDelta {
            buttons: P9_BTN_LEFT,
            dx: -2,
            dy: 3,
            wheel: 0,
            pan: 0,
        })
    );
    assert_eq!(
        decode_mouse_report(&[0x00, 0x02, 0xFF, 0x01], &layout).unwrap(),
        HidPointerEvent::Pointer(PointerDelta {
            buttons: 0,
            dx: 2,
            dy: -1,
            wheel: 1,
            pan: 0,
        })
    );
    assert!(parse_mouse_report_descriptor(&[0x00, 0x00]).is_none());
}

#[test]
fn cursor_state_clamps_to_screen_and_emits_wheel_pulses() {
    let mut cursor = CursorState::new(100, 80);
    let mut samples = Vec::new();
    cursor.apply(PointerDelta { buttons: P9_BTN_LEFT, dx: 200, dy: -200, wheel: 1, pan: 0 }, &mut samples);
    assert_eq!(samples.len(), 2);
    assert_eq!((samples[0].x, samples[0].y, samples[0].buttons), (99, 0, P9_BTN_LEFT | P9_BTN_WHEEL_UP));
    assert_eq!((samples[1].x, samples[1].y, samples[1].buttons), (99, 0, P9_BTN_LEFT));

    samples.clear();
    cursor.apply(PointerDelta { buttons: 0, dx: 0, dy: 5, wheel: -1, pan: 0 }, &mut samples);
    assert_eq!(samples[0].buttons, P9_BTN_WHEEL_DOWN);
    assert_eq!(samples[1].buttons, 0);
}

#[test]
fn discovers_both_keyboard_and_mouse_on_logitech_unifying_composite_descriptor() {
    let mut blob = Vec::new();
    let cfg = ConfigDescriptor {
        b_length: 9,
        b_descriptor_type: 2,
        w_total_length: 9 + (9 + 7) * 3,
        b_num_interfaces: 3,
        b_configuration_value: 1,
        i_configuration: 0,
        bm_attributes: 0xA0,
        b_max_power: 49,
    };
    blob.extend_from_slice(&cfg.to_bytes());
    // Interface 0: Boot Keyboard EP 0x81
    let if0 = InterfaceDescriptor {
        b_length: 9,
        b_descriptor_type: 4,
        b_interface_number: 0,
        b_alternate_setting: 0,
        b_num_endpoints: 1,
        b_interface_class: USB_CLASS_HID,
        b_interface_subclass: USB_SUBCLASS_BOOT,
        b_interface_protocol: USB_PROTO_KEYBOARD,
        i_interface: 0,
    };
    let ep1 = EndpointDescriptor {
        b_length: 7,
        b_descriptor_type: 5,
        b_endpoint_address: 0x81,
        bm_attributes: 0x03,
        w_max_packet_size: 8,
        b_interval: 8,
    };
    blob.extend_from_slice(&if0.to_bytes());
    blob.extend_from_slice(&ep1.to_bytes());
    // Interface 1: Boot Mouse + K400+ Trackpad/Media EP 0x82
    let if1 = InterfaceDescriptor {
        b_interface_number: 1,
        b_interface_protocol: USB_PROTO_MOUSE,
        ..if0
    };
    let ep2 = EndpointDescriptor { b_endpoint_address: 0x82, w_max_packet_size: 8, b_interval: 2, ..ep1 };
    blob.extend_from_slice(&if1.to_bytes());
    blob.extend_from_slice(&ep2.to_bytes());
    // Interface 2: Vendor HID++ (skipped)
    let if2 = InterfaceDescriptor {
        b_interface_number: 2,
        b_interface_subclass: 0,
        b_interface_protocol: 0,
        ..if0
    };
    let ep3 = EndpointDescriptor { b_endpoint_address: 0x83, w_max_packet_size: 32, b_interval: 2, ..ep1 };
    blob.extend_from_slice(&if2.to_bytes());
    blob.extend_from_slice(&ep3.to_bytes());

    let (val, found) =
        discover_hid_interfaces(LOGITECH_VENDOR_ID, LOGITECH_UNIFYING_PID, &blob).unwrap();
    assert_eq!(val, 1);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].role, HidRole::Keyboard);
    assert_eq!(found[0].ep_num, 1);
    assert!(!found[0].use_report_protocol);
    assert_eq!(found[1].role, HidRole::Mouse);
    assert_eq!(found[1].ep_num, 2);
    assert!(found[1].use_report_protocol);
}

#[test]
fn generic_mouse_keeps_report_protocol_for_wheel_byte() {
    let cfg = ConfigDescriptor {
        b_length: 9,
        b_descriptor_type: 2,
        w_total_length: 9 + 9 + 7,
        b_num_interfaces: 1,
        b_configuration_value: 1,
        i_configuration: 0,
        bm_attributes: 0xA0,
        b_max_power: 49,
    };
    let iface = InterfaceDescriptor {
        b_length: 9,
        b_descriptor_type: 4,
        b_interface_number: 0,
        b_alternate_setting: 0,
        b_num_endpoints: 1,
        b_interface_class: USB_CLASS_HID,
        b_interface_subclass: USB_SUBCLASS_BOOT,
        b_interface_protocol: USB_PROTO_MOUSE,
        i_interface: 0,
    };
    let ep = EndpointDescriptor {
        b_length: 7,
        b_descriptor_type: 5,
        b_endpoint_address: 0x81,
        bm_attributes: 0x03,
        w_max_packet_size: 8,
        b_interval: 10,
    };
    let mut blob = Vec::new();
    blob.extend_from_slice(&cfg.to_bytes());
    blob.extend_from_slice(&iface.to_bytes());
    blob.extend_from_slice(&ep.to_bytes());
    let (_, found) = discover_hid_interfaces(0x1234, 0x5678, &blob).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].role, HidRole::Mouse);
    assert!(found[0].use_report_protocol);
}

#[test]
fn xhci_contexts_encode_tt_hub_slot_and_route_for_pi4_usb2_receiver() {
    let mut dma = MockDma::new();
    let ctx = dma.alloc(32 * 33, 64).unwrap();
    let route = UsbRoute::behind_hub(2, 3, 1, PortSpeed::Full);
    write_address_device_context(&mut dma, ctx.id, 32, route, 0x2000_0000, 64, false, 0);
    // Input control adds Slot + EP0.
    assert_eq!(dma.read32(ctx.id, 4), 0x3);
    // Slot Context word 0 carries route string = 3 and Full speed (1).
    let sc0 = dma.read32(ctx.id, 32);
    assert_eq!(sc0 & 0xF, 3);
    assert_eq!((sc0 >> 20) & 0xF, 1);
    // Slot Context word 1 carries root port 2.
    assert_eq!((dma.read32(ctx.id, 36) >> 16) & 0xFF, 2);
    // Slot Context word 2 carries TT Hub Slot ID = 1 and TT Port = 3.
    assert_eq!(dma.read32(ctx.id, 40), 1 | (3 << 8));

    let dci = xhci_dci_in(2);
    assert_eq!(dci, 5);
    assert_eq!(xhci_interrupt_interval(PortSpeed::Full, 8), 6);
    write_configure_int_in_context(&mut dma, ctx.id, 32, route, dci, 0x3000_0000, 8, 8);
    assert_eq!(dma.read32(ctx.id, 4), (1 << 0) | (1 << 5));
    let ep_off = 32 * (usize::from(dci) + 1);
    assert_eq!((dma.read32(ctx.id, ep_off) >> 16) & 0xFF, 6);
    assert_eq!((dma.read32(ctx.id, ep_off + 4) >> 3) & 0x7, 7); // Interrupt IN
}

#[test]
fn hub_configure_context_clears_a1_and_disable_slot_roundtrips() {
    let mut dma = MockDma::new();
    let ctx = dma.alloc(32 * 33, 64).unwrap();
    let hub_route = UsbRoute::root(1, PortSpeed::High);
    write_configure_hub_context(&mut dma, ctx.id, 32, hub_route, 4, 2, Some((3, 0x4000_0000, 1, 12)));
    // Input Control Context: Slot (bit 0) + status-change DCI 3 (bit 3), A1/EP0 must be 0.
    assert_eq!(dma.read32(ctx.id, 4), (1 << 0) | (1 << 3));
    let sc0 = dma.read32(ctx.id, 32);
    assert_eq!((sc0 >> 27) & 0x1F, 3); // Context Entries = 3
    assert_ne!(sc0 & (1 << 26), 0); // Hub flag set
    assert_eq!((dma.read32(ctx.id, 36) >> 24) & 0xFF, 4); // 4 ports
    assert_eq!((dma.read32(ctx.id, 40) >> 16) & 0x3, 2); // TTT = 2

    let trb = Trb::DisableSlotCommand(DisableSlotCommandTrb { flags: TrbFlags::NONE.with_slot(5) });
    let decoded = Trb::from_trb(trb.to_trb()).unwrap();
    assert_eq!(decoded, trb);
}
