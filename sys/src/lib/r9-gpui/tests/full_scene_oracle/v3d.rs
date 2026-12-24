//! V3D device-packet oracle and a host mock V3D device.
//!
//! The packet oracle decodes the clear word in the RCL and the ordered draw
//! records/clip windows in the BCL. It never pretends to execute V3D QPU
//! shaders or claim physical GPU output.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::rc::Rc;

use r9_draw::{Color, Rectangle};
use r9_gpui::{PresenterError, V3dBo, V3dDevice, V3dDeviceInfo, V3dSubmit};

use crate::full_scene_oracle::OracleKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum V3dMockEvent {
    WriteBo(u32),
    Submit(u64),
    Wait(u64),
    Flip(bool),
}

#[derive(Default)]
pub struct V3dMockState {
    pub next_id: u32,
    pub mem: HashMap<u32, Vec<u8>>,
    pub sizes: HashMap<u32, u32>,
    pub gpu_vas: HashMap<u32, u32>,
    pub allocs: Vec<(u32, u32)>,
    pub frees: Vec<u32>,
    pub submits: Vec<V3dSubmit>,
    pub flips: Vec<bool>,
    pub waited: Vec<u64>,
    pub next_fence: u64,
    pub fail_submit: bool,
    pub reset_calls: u32,
    pub record_writes: bool,
    pub writes: Vec<(u32, u32, Vec<u8>)>,
    pub events: Vec<V3dMockEvent>,
}

pub struct MockV3dDevice {
    pub state: Rc<RefCell<V3dMockState>>,
    pub info: V3dDeviceInfo,
}

fn io_error(message: impl Into<String>) -> PresenterError {
    PresenterError::Io(io::Error::other(message.into()))
}

impl MockV3dDevice {
    pub fn new() -> (Self, Rc<RefCell<V3dMockState>>) {
        let state = Rc::new(RefCell::new(V3dMockState::default()));
        let info = V3dDeviceInfo {
            width: 1280,
            height: 720,
            pitch: 5120,
            front_gpu_va: 0x2000_0000,
            back_gpu_va: Some(0x2016_8000),
        };
        (Self { state: Rc::clone(&state), info }, state)
    }

    pub fn gpu_va_for_id(id: u32) -> u32 {
        0x1000_0000 + id * 0x0100_0000
    }
}

impl V3dDevice for MockV3dDevice {
    fn info(&mut self) -> Result<V3dDeviceInfo, PresenterError> {
        Ok(self.info)
    }

    fn alloc_bo(&mut self, size: u32, align: u32) -> Result<V3dBo, PresenterError> {
        let mut state = self.state.borrow_mut();
        state.allocs.push((size, align));
        state.next_id += 1;
        let id = state.next_id;
        let gpu_va = Self::gpu_va_for_id(id);
        state.mem.insert(id, vec![0u8; size as usize]);
        state.sizes.insert(id, size);
        state.gpu_vas.insert(id, gpu_va);
        Ok(V3dBo { id, gpu_va, size })
    }

    fn free_bo(&mut self, bo: &V3dBo) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        if state.mem.remove(&bo.id).is_none() {
            return Err(io_error("mock v3d: free unknown BO"));
        }
        state.sizes.remove(&bo.id);
        state.gpu_vas.remove(&bo.id);
        state.frees.push(bo.id);
        Ok(())
    }

    fn write_bo(&mut self, bo: &V3dBo, offset: u32, data: &[u8]) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        state.events.push(V3dMockEvent::WriteBo(bo.id));
        if state.record_writes {
            state.writes.push((bo.id, offset, data.to_vec()));
        }
        let mem = state
            .mem
            .get_mut(&bo.id)
            .ok_or_else(|| io_error("mock v3d: write missing BO"))?;
        let start = offset as usize;
        let end = start + data.len();
        if end > mem.len() {
            return Err(io_error("mock v3d: BO write out of range"));
        }
        mem[start..end].copy_from_slice(data);
        Ok(())
    }

    fn read_bo(&mut self, bo: &V3dBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError> {
        let state = self.state.borrow();
        let mem = state
            .mem
            .get(&bo.id)
            .ok_or_else(|| io_error("mock v3d: read missing BO"))?;
        let start = offset as usize;
        let end = start + out.len();
        if end > mem.len() {
            return Err(io_error("mock v3d: BO read out of range"));
        }
        out.copy_from_slice(&mem[start..end]);
        Ok(())
    }

    fn submit(&mut self, submit: &V3dSubmit) -> Result<u64, PresenterError> {
        let mut state = self.state.borrow_mut();
        if state.fail_submit {
            return Err(io_error("mock v3d: submitted BO failure"));
        }
        for bo in &submit.write_bos {
            if !state.mem.contains_key(&bo.id) {
                return Err(io_error("mock v3d: unknown submitted BO"));
            }
        }
        state.next_fence += 1;
        let fence = state.next_fence;
        state.submits.push(submit.clone());
        state.events.push(V3dMockEvent::Submit(fence));
        Ok(fence)
    }

    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        state.waited.push(fence);
        state.events.push(V3dMockEvent::Wait(fence));
        Ok(())
    }

    fn flip(&mut self, back: bool) -> Result<(), PresenterError> {
        let mut state = self.state.borrow_mut();
        state.flips.push(back);
        state.events.push(V3dMockEvent::Flip(back));
        Ok(())
    }

    fn reset(&mut self) -> Result<(), PresenterError> {
        self.state.borrow_mut().reset_calls += 1;
        Ok(())
    }
}

fn read_bits(bytes: &[u8], start: usize, count: usize) -> u64 {
    let mut value = 0u64;
    for i in 0..count {
        let bit = start + i;
        let b = (bytes[bit / 8] >> (bit % 8)) & 1;
        value |= (b as u64) << i;
    }
    value
}

fn packet_len(op: u8) -> Option<usize> {
    match op {
        0 | 1 | 4 | 5 | 6 | 13 | 18 | 19 | 26 | 27 | 97 | 99 | 125 => Some(1),
        21 | 25 | 56 | 71 | 83 | 119 | 126 => Some(2),
        23 => Some(3),
        36 | 96 | 124 => Some(4),
        16 | 17 | 54 | 64 | 84 | 87 | 91 | 92 | 98 | 100 | 104 | 105 | 123 => Some(5),
        20 | 86 | 107 | 108 | 109 | 110 | 111 | 120 | 121 | 122 => Some(9),
        29 | 30 => Some(13),
        2 | 8 => None,
        _ => None,
    }
}

fn walk_packets(bytes: &[u8]) -> Vec<(usize, u8)> {
    let mut packets = Vec::new();
    let mut offset = 0usize;
    while offset < bytes.len() {
        let op = bytes[offset];
        let len = packet_len(op)
            .unwrap_or_else(|| panic!("unknown V3D packet opcode {op:#04x} at {offset}"));
        assert!(
            offset + len <= bytes.len(),
            "truncated V3D packet {op:#04x} at {offset} (len {len}, total {})",
            bytes.len()
        );
        packets.push((offset, op));
        offset += len;
    }
    packets
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum V3dShaderKind {
    Solid,
    Mono,
    Poly,
}

impl V3dShaderKind {
    pub fn for_oracle(kind: OracleKind) -> Self {
        match kind {
            OracleKind::Quad | OracleKind::Shadow | OracleKind::Underline => Self::Solid,
            OracleKind::Mono => Self::Mono,
            OracleKind::Poly => Self::Poly,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V3dDraw {
    pub clip: Rectangle,
    pub blending: bool,
    pub shader_state_va: u32,
    pub vertex_count: u32,
    pub primitive_mode: u8,
}

/// Decode the BCL packet stream into its ordered draw records with clip
/// windows and blend state.
pub fn parse_bcl(bytes: &[u8]) -> Vec<V3dDraw> {
    let mut draws = Vec::new();
    let mut clip = Rectangle::default();
    let mut blending = false;
    let mut shader_state_va = 0u32;
    for (offset, op) in walk_packets(bytes) {
        let packet = &bytes[offset..];
        match op {
            107 => {
                let left = read_bits(&packet[..9], 8, 16) as u16;
                let bottom = read_bits(&packet[..9], 24, 16) as u16;
                let width = read_bits(&packet[..9], 40, 16) as u16;
                let height = read_bits(&packet[..9], 56, 16) as u16;
                clip = Rectangle::from_coords(
                    left as i32,
                    bottom as i32,
                    left as i32 + width as i32,
                    bottom as i32 + height as i32,
                );
            }
            96 => {
                blending = read_bits(&packet[..4], 27, 1) != 0;
            }
            64 => {
                shader_state_va = (read_bits(&packet[..5], 13, 27) << 5) as u32;
            }
            36 => {
                let primitive_mode = read_bits(&packet[..10], 8, 8) as u8;
                let vertex_count = read_bits(&packet[..10], 16, 32) as u32;
                draws.push(V3dDraw {
                    clip,
                    blending,
                    shader_state_va,
                    vertex_count,
                    primitive_mode,
                });
            }
            _ => {}
        }
    }
    draws
}

/// Decode the RCL clear colour word from the tile-rendering-mode clear packet.
pub fn rcl_clear_color(bytes: &[u8]) -> Option<u32> {
    for (offset, op) in walk_packets(bytes) {
        if op != 121 {
            continue;
        }
        let packet = &bytes[offset..offset + 9];
        if read_bits(packet, 8, 4) == 3 {
            return Some(read_bits(packet, 16, 32) as u32);
        }
    }
    None
}

pub fn clear_word(color: Color) -> u32 {
    u32::from(color.r())
        | (u32::from(color.g()) << 8)
        | (u32::from(color.b()) << 16)
        | (u32::from(color.a()) << 24)
}

fn find_bo(state: &V3dMockState, va: u32) -> Option<(u32, u32)> {
    for (&id, mem) in &state.mem {
        let base = state
            .gpu_vas
            .get(&id)
            .copied()
            .unwrap_or_else(|| MockV3dDevice::gpu_va_for_id(id));
        let end = base.saturating_add(mem.len() as u32);
        if va >= base && va < end {
            return Some((id, base));
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct V3dDecodedDraw {
    pub draw: V3dDraw,
    pub shader: V3dShaderKind,
    pub solid_color: Option<Color>,
}

fn decode_draw(state: &V3dMockState, draw: &V3dDraw) -> V3dDecodedDraw {
    let (data_id, data_base) = find_bo(state, draw.shader_state_va)
        .unwrap_or_else(|| panic!("no BO contains shader state VA {:#x}", draw.shader_state_va));
    let data = &state.mem[&data_id];
    let record_off = (draw.shader_state_va - data_base) as usize;
    assert!(record_off + 36 <= data.len(), "truncated shader state record");
    let record = &data[record_off..record_off + 36];
    let code_va = (read_bits(record, 99, 29) << 3) as u32;
    let (_code_id, code_base) = find_bo(state, code_va)
        .unwrap_or_else(|| panic!("no code BO contains fragment shader VA {code_va:#x}"));
    let shader = match code_va - code_base {
        512 => V3dShaderKind::Solid,
        1024 => V3dShaderKind::Mono,
        2048 => V3dShaderKind::Poly,
        other => panic!("unexpected V3D fragment shader code offset {other}"),
    };
    let solid_color = if shader == V3dShaderKind::Solid {
        let uniform_va = read_bits(record, 128, 32) as u32;
        let uniform_off = (uniform_va - data_base) as usize;
        let read_f32 = |index: usize| -> f32 {
            let at = uniform_off + index * 4;
            f32::from_bits(u32::from_le_bytes(data[at..at + 4].try_into().unwrap()))
        };
        let to_u8 = |value: f32| (value * 255.0).round().clamp(0.0, 255.0) as u8;
        Some(Color::rgba(
            to_u8(read_f32(0)),
            to_u8(read_f32(1)),
            to_u8(read_f32(2)),
            to_u8(read_f32(3)),
        ))
    } else {
        None
    };
    V3dDecodedDraw { draw: draw.clone(), shader, solid_color }
}

pub fn draw_stream(state: &V3dMockState, submit_index: usize) -> Vec<V3dDecodedDraw> {
    let submit = state
        .submits
        .get(submit_index)
        .unwrap_or_else(|| panic!("no V3D submit {submit_index}"));
    let bcl = submit.bcl.expect("V3D submit has no BCL");
    let bytes = &state.mem[&bcl.bo.id][..bcl.end as usize];
    let draws = parse_bcl(bytes);
    draws.iter().map(|draw| decode_draw(state, draw)).collect()
}

pub fn clear_word_for_submit(state: &V3dMockState, submit_index: usize) -> Option<u32> {
    let submit = state
        .submits
        .get(submit_index)
        .unwrap_or_else(|| panic!("no V3D submit {submit_index}"));
    let bytes = &state.mem[&submit.rcl.bo.id][..submit.rcl.end as usize];
    rcl_clear_color(bytes)
}
