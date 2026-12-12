#![allow(dead_code)]

use r9_waybridge::rio_bridge::{MockRioHost, RioEvent, Waybridge};
use r9_waybridge::wl_wire::{self, Arg, ArgType, Interface, RawMessage, WireError, shm_format};

pub const DISPLAY: u32 = 1;
pub const REGISTRY: u32 = 2;
pub const COMPOSITOR: u32 = 3;
pub const WM_BASE: u32 = 4;
pub const SEAT: u32 = 5;
pub const SHM: u32 = 6;
pub const SURFACE: u32 = 7;
pub const XDG_SURFACE: u32 = 8;
pub const TOPLEVEL: u32 = 9;
pub const POOL: u32 = 10;
pub const BUFFER: u32 = 11;
pub const DATA_MANAGER: u32 = 12;
pub const DATA_DEVICE: u32 = 13;
pub const POINTER: u32 = 14;
pub const KEYBOARD: u32 = 15;

pub struct Harness {
    pub bridge: Waybridge<MockRioHost>,
    pub width: u32,
    pub height: u32,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

impl Harness {
    pub fn new() -> Self {
        Self::with_buffer(200, 150, shm_format::ARGB8888)
    }

    pub fn with_buffer(width: u32, height: u32, format: u32) -> Self {
        let mut harness = Self { bridge: Waybridge::new(MockRioHost::new()), width, height };
        harness.bootstrap(width, height, format);
        harness.bridge.take_out();
        harness
    }

    fn bootstrap(&mut self, width: u32, height: u32, format: u32) {
        self.send(DISPLAY, Interface::WlDisplay, 1, &[Arg::NewId(REGISTRY)]);
        self.bind(1, "wl_compositor", COMPOSITOR, 4);
        self.bind(2, "wl_shm", SHM, 1);
        self.bind(3, "wl_seat", SEAT, 7);
        self.bind(4, "xdg_wm_base", WM_BASE, 3);
        self.bind(5, "wl_data_device_manager", DATA_MANAGER, 3);
        self.send(COMPOSITOR, Interface::WlCompositor, 0, &[Arg::NewId(SURFACE)]);
        self.send(
            WM_BASE,
            Interface::XdgWmBase,
            2,
            &[Arg::NewId(XDG_SURFACE), Arg::Object(SURFACE)],
        );
        self.send(XDG_SURFACE, Interface::XdgSurface, 1, &[Arg::NewId(TOPLEVEL)]);
        self.set_title("Firefox");
        self.send(SEAT, Interface::WlSeat, 0, &[Arg::NewId(POINTER)]);
        self.send(SEAT, Interface::WlSeat, 1, &[Arg::NewId(KEYBOARD)]);
        self.send(
            DATA_MANAGER,
            Interface::WlDataDeviceManager,
            1,
            &[Arg::NewId(DATA_DEVICE), Arg::Object(SEAT)],
        );
        let pool_bytes =
            i32::try_from(width.saturating_mul(height).saturating_mul(4)).unwrap_or(i32::MAX);
        self.send(SHM, Interface::WlShm, 0, &[Arg::NewId(POOL), Arg::Fd(0), Arg::Int(pool_bytes)]);
        self.send(
            POOL,
            Interface::WlShmPool,
            0,
            &[
                Arg::NewId(BUFFER),
                Arg::Int(0),
                Arg::Int(i32::try_from(width).unwrap_or(i32::MAX)),
                Arg::Int(i32::try_from(height).unwrap_or(i32::MAX)),
                Arg::Int(i32::try_from(width.saturating_mul(4)).unwrap_or(i32::MAX)),
                Arg::Uint(format),
            ],
        );
    }

    fn bind(&mut self, name: u32, interface: &str, id: u32, version: u32) {
        self.send(
            REGISTRY,
            Interface::WlRegistry,
            0,
            &[
                Arg::Uint(name),
                Arg::String(interface.to_owned()),
                Arg::Uint(version),
                Arg::NewId(id),
            ],
        );
    }

    pub fn send(&mut self, object: u32, interface: Interface, opcode: u16, args: &[Arg]) {
        let frame = wl_wire::encode_request(object, interface, opcode, args).unwrap();
        self.bridge.handle_frame(&frame).unwrap();
    }

    pub fn try_send(
        &mut self,
        object: u32,
        interface: Interface,
        opcode: u16,
        args: &[Arg],
    ) -> Result<(), String> {
        let frame = wl_wire::encode_request(object, interface, opcode, args).unwrap();
        self.bridge.handle_frame(&frame).map_err(|err| err.to_string())
    }

    pub fn set_title(&mut self, title: &str) {
        self.send(TOPLEVEL, Interface::XdgToplevel, 2, &[Arg::String(title.to_owned())]);
    }

    pub fn set_app_id(&mut self, app_id: &str) {
        self.send(TOPLEVEL, Interface::XdgToplevel, 3, &[Arg::String(app_id.to_owned())]);
    }

    pub fn map(&mut self) {
        self.send(
            SURFACE,
            Interface::WlSurface,
            1,
            &[Arg::Object(BUFFER), Arg::Int(0), Arg::Int(0)],
        );
        self.send(
            SURFACE,
            Interface::WlSurface,
            9,
            &[
                Arg::Int(0),
                Arg::Int(0),
                Arg::Int(i32::try_from(self.width).unwrap_or(i32::MAX)),
                Arg::Int(i32::try_from(self.height).unwrap_or(i32::MAX)),
            ],
        );
        self.send(SURFACE, Interface::WlSurface, 6, &[]);
    }

    pub fn commit_empty(&mut self) {
        self.send(SURFACE, Interface::WlSurface, 6, &[]);
    }

    pub fn attach(&mut self) {
        self.send(
            SURFACE,
            Interface::WlSurface,
            1,
            &[Arg::Object(BUFFER), Arg::Int(0), Arg::Int(0)],
        );
    }

    pub fn commit(&mut self) {
        self.send(SURFACE, Interface::WlSurface, 6, &[]);
    }

    pub fn set_shm(&mut self, bytes: Vec<u8>) {
        self.bridge.set_shm_pool_data(POOL, bytes);
    }

    pub fn inject(&mut self, event: RioEvent) {
        self.bridge.host_mut().inject(event);
    }

    pub fn pump(&mut self) -> usize {
        self.bridge.pump_host().unwrap()
    }

    pub fn take(&mut self) -> Vec<Vec<u8>> {
        self.bridge.take_out()
    }

    pub fn wctl(&self) -> Vec<String> {
        self.bridge.host().wctl_log().iter().map(|record| record.command.clone()).collect()
    }

    pub fn destroy_toplevel(&mut self) {
        self.send(TOPLEVEL, Interface::XdgToplevel, 0, &[]);
    }

    pub fn destroy_surface(&mut self) {
        self.send(SURFACE, Interface::WlSurface, 0, &[]);
    }
}

pub fn decode_event(frame: &[u8], interface: Interface, opcode: u16) -> (u32, Vec<Arg>) {
    let (raw, consumed) = wl_wire::parse_frame(frame).unwrap();
    assert_eq!(consumed, frame.len());
    assert_eq!(raw.opcode, opcode);
    let signature = interface.event(opcode).unwrap().signature;
    let args = wl_wire::decode_args(raw.payload, signature).unwrap();
    (raw.object_id, args)
}

pub fn frames_with(frame: &[Vec<u8>], interface: Interface, opcode: u16) -> Vec<Vec<u8>> {
    frame
        .iter()
        .filter(|candidate| {
            wl_wire::parse_frame(candidate)
                .map(|(raw, _)| {
                    raw.opcode == opcode
                        && interface_of(raw.object_id) == Some(interface)
                        && signature_matches(raw, interface, opcode)
                })
                .unwrap_or(false)
        })
        .cloned()
        .collect()
}

fn interface_of(id: u32) -> Option<Interface> {
    Some(match id {
        DISPLAY => Interface::WlDisplay,
        REGISTRY => Interface::WlRegistry,
        COMPOSITOR => Interface::WlCompositor,
        WM_BASE => Interface::XdgWmBase,
        SEAT => Interface::WlSeat,
        SHM => Interface::WlShm,
        SURFACE => Interface::WlSurface,
        XDG_SURFACE => Interface::XdgSurface,
        TOPLEVEL => Interface::XdgToplevel,
        POOL => Interface::WlShmPool,
        BUFFER => Interface::WlBuffer,
        DATA_MANAGER => Interface::WlDataDeviceManager,
        DATA_DEVICE => Interface::WlDataDevice,
        POINTER => Interface::WlPointer,
        KEYBOARD => Interface::WlKeyboard,
        30 | 31 => Interface::WlCallback,
        id if id >= 0xffff_0000 => Interface::WlDataOffer,
        _ => return None,
    })
}

fn signature_matches(raw: RawMessage<'_>, interface: Interface, opcode: u16) -> bool {
    interface.event(opcode).is_some()
        && wl_wire::decode_args(raw.payload, interface.event(opcode).unwrap().signature).is_ok()
}

pub fn parse_u32(arg: &Arg) -> u32 {
    arg.as_u32().unwrap()
}

pub fn parse_i32(arg: &Arg) -> i32 {
    arg.as_i32().unwrap()
}

pub fn parse_str(arg: &Arg) -> String {
    arg.as_str().unwrap().to_owned()
}

pub fn parse_array_u32(arg: &Arg) -> Vec<u32> {
    arg.as_bytes()
        .unwrap()
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

pub fn arg_types(signature: &[ArgType]) -> usize {
    signature.len()
}

pub fn wire_error(frame: &[u8]) -> WireError {
    wl_wire::parse_frame(frame).unwrap_err()
}
