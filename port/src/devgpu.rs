//! devgpu — the synthetic `#G` VirtIO-GPU Venus device core.
//! `/dev/gpu` serves `clone` and `<ctx>/{ctl,cmd,blob,fence,state.bin}`.
//! `clone` allocates a Venus context and every control-queue
//! packet is built, bounds-checked and stamped here.  Userland never
//! supplies a VirtIO header, a context id or a resource id: it writes
//! opaque Venus command bytes to `<ctx>/cmd` (the kernel wraps them in a
//! `SUBMIT_3D` packet), decimal blob requests to `<ctx>/blob`, and fence
//! verbs to `<ctx>/fence`.
//!
//! The hardware side is a [`GpuBackend`] seam.  The host tests drive the
//! whole state machine through an in-memory mock; the live path is
//! `virtio::VirtioGpuBackend` (the synchronous controlq over split
//! virtqueue 0) published by the arch PCI bind, with `devdraw`'s 2D
//! scanout when the host offers no Venus feature bits.  [`publish_live`]
//! installs it as `#G` and hooks `#i`'s flush.
//!
//! The qid path is
//! `((ctx_id & 0x00FF_FFFF) << 8) | (node_type & 0xFF)`, and the kernel
//! owns the context and resource id spaces (`clone` and blob allocation
//! assign them monotonically).

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::Result;
use crate::chan::EXT_OBINARY;
use crate::ras::{RasEvent, RasEventKind, RasSeverity};
use crate::dat::{Chan, OMASK, ORDWR, OEXEC, OREAD, OWRITE, Qid};
use crate::mcslock::{Lock, LockNode};
use crate::migration_wire::{
    GRES_FLAG_3D_PIPE, GRES_FLAG_BLOB, GRES_FLAG_HOST_VISIBLE, GRES_FLAG_MUTABLE_VRAM,
    GRES_FLAG_RIO_SURFACE, GRES_FLAG_VENTI_SCORE, GpuResourceDesc, GpuStateHeader,
    MAX_GPU_RESOURCES,
};

/// The device-table index this core takes in namec's `#G` arm.
pub use crate::dat::DEV_GPU;

const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

/// The node byte of the qid formula.
pub const NODE_ROOT: u8 = 0x00;
pub const NODE_CLONE: u8 = 0x01;
pub const NODE_CTXDIR: u8 = 0x02;
pub const NODE_CTL: u8 = 0x03;
pub const NODE_CMD: u8 = 0x04;
pub const NODE_BLOB: u8 = 0x05;
pub const NODE_FENCE: u8 = 0x06;
/// The synthetic `R9GPUST1` migration snapshot.
pub const NODE_STATE_BIN: u8 = 0x07;

/// Native V3D device namespace nodes under `/v3d`.
pub const NODE_V3D: u8 = 0x20;
pub const NODE_V3D_CTL: u8 = 0x21;
pub const NODE_V3D_INFO: u8 = 0x22;
pub const NODE_V3D_FENCE: u8 = 0x23;
pub const NODE_V3D_STATS: u8 = 0x24;

/// Mali namespace nodes under `/mali`.  The 0x30 range is disjoint from
/// the Venus (0x00..0x07) and V3D (0x20..0x24) node bytes, so a context id
/// alone can never alias another device's node.
pub const NODE_MALI: u8 = 0x30;
pub const NODE_MALI_CLONE: u8 = 0x31;
pub const NODE_MALI_DISPLAY: u8 = 0x32;
pub const NODE_MALI_DISPLAY_MODE: u8 = 0x33;
pub const NODE_MALI_DISPLAY_EDID: u8 = 0x34;
pub const NODE_MALI_DISPLAY_PRESENT: u8 = 0x35;
pub const NODE_MALI_DISPLAY_DAMAGE: u8 = 0x36;
pub const NODE_MALI_DISPLAY_RELEASE: u8 = 0x3d;
pub const NODE_MALI_CTXDIR: u8 = 0x37;
pub const NODE_MALI_CTL: u8 = 0x38;
pub const NODE_MALI_CMD: u8 = 0x39;
pub const NODE_MALI_BLOB: u8 = 0x3a;
pub const NODE_MALI_FENCE: u8 = 0x3b;
pub const NODE_MALI_STATS: u8 = 0x3c;

/// Compute-only NPU namespace nodes under `/npu`.  There is deliberately no
/// display, scanout or presentation node in this range.
pub const NODE_NPU: u8 = 0x50;
pub const NODE_NPU_CLONE: u8 = 0x51;
pub const NODE_NPU_CTXDIR: u8 = 0x52;
pub const NODE_NPU_CTL: u8 = 0x53;
pub const NODE_NPU_INFO: u8 = 0x54;
pub const NODE_NPU_MODEL: u8 = 0x55;
pub const NODE_NPU_TENSOR: u8 = 0x56;
pub const NODE_NPU_SUBMIT: u8 = 0x57;
pub const NODE_NPU_FENCE: u8 = 0x58;
pub const NODE_NPU_STATS: u8 = 0x59;

/// Pack the 24-bit context id above the node byte.
pub const fn qid_path(ctx_id: u32, node_type: u8) -> u64 {
    (((ctx_id & 0x00FF_FFFF) as u64) << 8) | ((node_type as u64) & 0xFF)
}

/// The context id packed into a qid path.
pub const fn qid_ctx(path: u64) -> u32 {
    ((path >> 8) & 0x00FF_FFFF) as u32
}

/// The node type packed into a qid path.
pub const fn qid_node(path: u64) -> u8 {
    (path & 0xFF) as u8
}

// ---------------------------------------------------------------------------
// VirtIO-GPU feature negotiation and capsets
// ---------------------------------------------------------------------------

/// `VIRTIO_GPU_F_VIRGL`.
pub const VIRTIO_GPU_F_VIRGL: u32 = 0;
/// `VIRTIO_GPU_F_RESOURCE_BLOB`.
pub const VIRTIO_GPU_F_RESOURCE_BLOB: u32 = 3;
/// `VIRTIO_GPU_F_CONTEXT_INIT`.
pub const VIRTIO_GPU_F_CONTEXT_INIT: u32 = 4;

/// `VIRTIO_GPU_CAPSET_VENUS`.
pub const VIRTIO_GPU_CAPSET_VENUS: u32 = 4;

/// The three bits this core requires.
pub const REQUIRED_FEATURES: u64 = (1 << VIRTIO_GPU_F_VIRGL)
    | (1 << VIRTIO_GPU_F_RESOURCE_BLOB)
    | (1 << VIRTIO_GPU_F_CONTEXT_INIT);

/// The accepted device feature word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuFeatures(u64);

impl GpuFeatures {
    /// The raw negotiated feature word.
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// A word as the device offered it (the 2D fallback path).
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Whether one feature bit is present.
    pub const fn has(self, bit: u32) -> bool {
        self.0 & (1 << bit) != 0
    }

    /// Whether every Venus bit this core needs is present.
    pub const fn venus(self) -> bool {
        self.0 & REQUIRED_FEATURES == REQUIRED_FEATURES
    }
}

/// The host's answer to `GET_CAPSET_INFO`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapsetInfo {
    pub index: u32,
    pub capset_id: u32,
    pub max_version: u32,
    pub max_size: u32,
}

/// Check that the device offers VIRGL, RESOURCE_BLOB and CONTEXT_INIT.
pub fn negotiate_features(device: u64) -> Result<GpuFeatures> {
    let missing = REQUIRED_FEATURES & !device;
    if missing != 0 {
        return Err("devgpu: required VirtIO-GPU feature missing");
    }
    Ok(GpuFeatures(device))
}

/// The capset query bound: a device that offers no useful answer inside
/// sixteen indices does not offer Venus.
pub const MAX_CAPSETS: u32 = 16;

/// Find the Venus (`capset_id = 4`) capability set.
pub fn select_venus_capset<B: GpuBackend + ?Sized>(backend: &mut B) -> Result<CapsetInfo> {
    for index in 0..MAX_CAPSETS {
        let Some(info) = backend.capset_info(index)? else {
            break;
        };
        if info.capset_id == VIRTIO_GPU_CAPSET_VENUS {
            return Ok(info);
        }
        // QEMU answers an index past its last capset with zeros (the ids
        // start at 1): there is nothing further to read.
        if info.capset_id == 0 {
            break;
        }
    }
    Err("devgpu: Venus capset 4 not offered")
}

// ---------------------------------------------------------------------------
// Control-queue wire format
// ---------------------------------------------------------------------------

pub const DEFAULT_SCANOUT_WIDTH: u32 = 1024;
pub const DEFAULT_SCANOUT_HEIGHT: u32 = 768;
pub const MIN_SCANOUT_WIDTH: u32 = 64;
pub const MIN_SCANOUT_HEIGHT: u32 = 64;
pub const MAX_SCANOUT_WIDTH: u32 = 3840;
pub const MAX_SCANOUT_HEIGHT: u32 = 2160;

pub fn clamp_scanout_size(width: u32, height: u32) -> (u32, u32) {
    (
        width.clamp(MIN_SCANOUT_WIDTH, MAX_SCANOUT_WIDTH),
        height.clamp(MIN_SCANOUT_HEIGHT, MAX_SCANOUT_HEIGHT),
    )
}

pub fn parse_scanout_size(text: &str) -> Option<(u32, u32)> {
    let (width, height) = text.split_once(['x', 'X'])?;
    if width.is_empty() || height.is_empty() || height.contains(['x', 'X']) {
        return None;
    }
    let width = width.parse().ok()?;
    let height = height.parse().ok()?;
    (width > 0 && height > 0).then_some((width, height))
}

pub const VIRTIO_GPU_CMD_GET_DISPLAY_INFO: u32 = 0x0100;
pub const VIRTIO_GPU_CMD_RESOURCE_CREATE_2D: u32 = 0x0101;
pub const VIRTIO_GPU_CMD_RESOURCE_UNREF: u32 = 0x0102;
pub const VIRTIO_GPU_CMD_SET_SCANOUT: u32 = 0x0103;
pub const VIRTIO_GPU_CMD_RESOURCE_FLUSH: u32 = 0x0104;
pub const VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D: u32 = 0x0105;
pub const VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING: u32 = 0x0106;
pub const VIRTIO_GPU_CMD_RESOURCE_DETACH_BACKING: u32 = 0x0107;
pub const VIRTIO_GPU_CMD_GET_CAPSET_INFO: u32 = 0x0108;
pub const VIRTIO_GPU_CMD_GET_CAPSET: u32 = 0x0109;
pub const VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB: u32 = 0x010c;
pub const VIRTIO_GPU_CMD_CTX_CREATE: u32 = 0x0200;
pub const VIRTIO_GPU_CMD_CTX_DESTROY: u32 = 0x0201;
pub const VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE: u32 = 0x0202;
pub const VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE: u32 = 0x0203;
pub const VIRTIO_GPU_CMD_RESOURCE_CREATE_3D: u32 = 0x0204;
pub const VIRTIO_GPU_CMD_TRANSFER_TO_HOST_3D: u32 = 0x0205;
pub const VIRTIO_GPU_CMD_TRANSFER_FROM_HOST_3D: u32 = 0x0206;
pub const VIRTIO_GPU_CMD_SUBMIT_3D: u32 = 0x0207;
pub const VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB: u32 = 0x0208;
pub const VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB: u32 = 0x0209;

pub const VIRTIO_GPU_RESP_OK_NODATA: u32 = 0x1100;
pub const VIRTIO_GPU_RESP_OK_DISPLAY_INFO: u32 = 0x1101;
pub const VIRTIO_GPU_RESP_OK_CAPSET_INFO: u32 = 0x1102;
/// `RESOURCE_MAP_BLOB`'s answer: `struct virtio_gpu_resp_map_info`.
pub const VIRTIO_GPU_RESP_OK_MAP_INFO: u32 = 0x1106;
/// The cache type a map's `map_info` names in its low nibble: the type the
/// guest should map the blob's range of the aperture with.
pub const VIRTIO_GPU_MAP_CACHE_MASK: u32 = 0x0f;
pub const VIRTIO_GPU_MAP_CACHE_NONE: u32 = 0x00;
pub const VIRTIO_GPU_MAP_CACHE_CACHED: u32 = 0x01;
pub const VIRTIO_GPU_MAP_CACHE_UNCACHED: u32 = 0x02;
pub const VIRTIO_GPU_MAP_CACHE_WC: u32 = 0x03;

pub const VIRTIO_GPU_RESP_ERR_UNSPEC: u32 = 0x1200;
pub const VIRTIO_GPU_RESP_ERR_OUT_OF_MEMORY: u32 = 0x1201;
pub const VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID: u32 = 0x1203;
pub const VIRTIO_GPU_RESP_ERR_INVALID_CONTEXT_ID: u32 = 0x1204;
pub const VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER: u32 = 0x1205;

/// `VIRTIO_GPU_FORMAT_A8B8G8R8_UNORM`: the byte order of a Plan 9
/// `0xRRGGBBAA` word in memory on the little-endian targets (A, B, G, R).
/// Both of QEMU's devices take it and present a drawn colour as drawn
/// (the software device through a screendump, the gl device through a GL
/// window; measured 2026-12-18).  virglrenderer's GLES table on the Darwin
/// venue refuses it, where aarch64's `DesktopGpu` binds `B8G8R8A8`.
pub const VIRTIO_GPU_FORMAT_A8B8G8R8_UNORM: u32 = 121;

pub const VIRTIO_GPU_BLOB_MEM_GUEST: u32 = 1;
pub const VIRTIO_GPU_BLOB_MEM_HOST3D: u32 = 2;
pub const VIRTIO_GPU_BLOB_MEM_HOST3D_GUEST: u32 = 3;
pub const VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE: u32 = 1;
pub const VIRTIO_GPU_BLOB_FLAG_USE_SHAREABLE: u32 = 2;
/// `VIRTIO_GPU_FLAG_FENCE`: the controlq header carries a fence to retire.
pub const VIRTIO_GPU_FLAG_FENCE: u32 = 1;
/// `VIRTIO_GPU_FLAG_INFO_RING_IDX`: the header's last word is the index of
/// the context's ring the fence retires on (0: the ringless timeline).
pub const VIRTIO_GPU_FLAG_INFO_RING_IDX: u32 = 2;

/// `struct virtio_gpu_ctrl_hdr` (little-endian on the wire).
pub const CTRL_HDR_LEN: usize = 24;
/// The largest Venus submission the kernel wraps in one `SUBMIT_3D`.
pub const MAX_SUBMIT_BYTES: usize = 64 * 1024;
/// The most one `load` on the blob node reads: one reply.
pub const MAX_BLOB_LOAD: usize = 64 * 1024;
/// The largest single blob request (256 MiB).
pub const MAX_BLOB_BYTES: u64 = 256 * 1024 * 1024;
pub const BLOB_ALIGN: u64 = 4096;
/// Context and resource bounds (the id spaces are monotonic, never reused).
pub const MAX_CONTEXTS: usize = 256;
pub const MAX_RESOURCES_PER_CTX: usize = 1024;

/// One decoded control header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CtrlHdr {
    pub typ: u32,
    pub flags: u32,
    pub fence_id: u64,
    pub ctx_id: u32,
    pub padding: u32,
}

fn put_u32(buf: &mut Vec<u8>, value: u32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_u64(buf: &mut Vec<u8>, value: u64) {
    buf.extend_from_slice(&value.to_le_bytes());
}

fn put_rect(buf: &mut Vec<u8>, rect: GpuRect) {
    put_u32(buf, rect.x);
    put_u32(buf, rect.y);
    put_u32(buf, rect.width);
    put_u32(buf, rect.height);
}

/// A rectangle in VirtIO-GPU's unsigned wire coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GpuRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl GpuRect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }
}

/// The common header every control command carries.  The kernel is the
/// only writer of `ctx_id` and `fence_id`.
pub fn ctrl_hdr(cmd_type: u32, flags: u32, fence_id: u64, ctx_id: u32) -> [u8; CTRL_HDR_LEN] {
    let mut buf = [0u8; CTRL_HDR_LEN];
    buf[0..4].copy_from_slice(&cmd_type.to_le_bytes());
    buf[4..8].copy_from_slice(&flags.to_le_bytes());
    buf[8..16].copy_from_slice(&fence_id.to_le_bytes());
    buf[16..20].copy_from_slice(&ctx_id.to_le_bytes());
    buf
}

fn packet(cmd_type: u32, ctx_id: u32, fence_id: u64) -> Vec<u8> {
    Vec::from(ctrl_hdr(cmd_type, 0, fence_id, ctx_id))
}

/// Decode a control header with explicit bounds checks.
pub fn decode_ctrl_hdr(buf: &[u8]) -> Result<CtrlHdr> {
    if buf.len() < CTRL_HDR_LEN {
        return Err("devgpu: short control header");
    }
    Ok(CtrlHdr {
        typ: u32::from_le_bytes(buf[0..4].try_into().expect("4")),
        flags: u32::from_le_bytes(buf[4..8].try_into().expect("4")),
        fence_id: u64::from_le_bytes(buf[8..16].try_into().expect("8")),
        ctx_id: u32::from_le_bytes(buf[16..20].try_into().expect("4")),
        padding: u32::from_le_bytes(buf[20..24].try_into().expect("4")),
    })
}

/// `CTX_CREATE` with a NUL-terminated debug name no longer than 64 bytes.
pub fn encode_ctx_create(ctx_id: u32, name: &str, context_init: u32) -> Result<Vec<u8>> {
    if name.len() + 1 > 64 {
        return Err("devgpu: context debug name too long");
    }
    let mut buf = packet(VIRTIO_GPU_CMD_CTX_CREATE, ctx_id, 0);
    put_u32(&mut buf, (name.len() + 1) as u32);
    put_u32(&mut buf, context_init);
    let mut debug = [0u8; 64];
    debug[..name.len()].copy_from_slice(name.as_bytes());
    buf.extend_from_slice(&debug);
    Ok(buf)
}

/// Decode `CTX_CREATE` (also used by the mock backend).
pub fn decode_ctx_create(buf: &[u8]) -> Result<(CtrlHdr, u32, &str)> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_CTX_CREATE {
        return Err("devgpu: not a CTX_CREATE");
    }
    if buf.len() < CTRL_HDR_LEN + 8 + 64 {
        return Err("devgpu: short CTX_CREATE");
    }
    let nlen = u32::from_le_bytes(buf[24..28].try_into().expect("4")) as usize;
    if nlen > 64 {
        return Err("devgpu: bad context debug name length");
    }
    let name = core::str::from_utf8(&buf[32..32 + nlen.saturating_sub(1)])
        .map_err(|_| "devgpu: context name is not UTF-8")?;
    Ok((hdr, u32::from_le_bytes(buf[28..32].try_into().expect("4")), name))
}

/// `CTX_DESTROY` (header only).
pub fn encode_ctx_destroy(ctx_id: u32) -> Vec<u8> {
    packet(VIRTIO_GPU_CMD_CTX_DESTROY, ctx_id, 0)
}

/// `CTX_ATTACH_RESOURCE`.
pub fn encode_ctx_attach_resource(ctx_id: u32, resource_id: u32) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE, ctx_id, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    buf
}

/// Decode `CTX_ATTACH_RESOURCE`.
pub fn decode_ctx_attach_resource(buf: &[u8]) -> Result<(CtrlHdr, u32)> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_CTX_ATTACH_RESOURCE
        && hdr.typ != VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE
    {
        return Err("devgpu: not a CTX_ATTACH/DETACH_RESOURCE");
    }
    if buf.len() < CTRL_HDR_LEN + 8 {
        return Err("devgpu: short CTX_ATTACH_RESOURCE");
    }
    Ok((hdr, u32::from_le_bytes(buf[24..28].try_into().expect("4"))))
}

/// `CTX_DETACH_RESOURCE`.
pub fn encode_ctx_detach_resource(ctx_id: u32, resource_id: u32) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_CTX_DETACH_RESOURCE, ctx_id, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    buf
}

/// `RESOURCE_UNREF`.
pub fn encode_resource_unref(ctx_id: u32, resource_id: u32) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_RESOURCE_UNREF, ctx_id, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    buf
}

/// Decode `RESOURCE_UNREF`.
pub fn decode_resource_unref(buf: &[u8]) -> Result<(CtrlHdr, u32)> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_RESOURCE_UNREF {
        return Err("devgpu: not a RESOURCE_UNREF");
    }
    if buf.len() < CTRL_HDR_LEN + 8 {
        return Err("devgpu: short RESOURCE_UNREF");
    }
    Ok((hdr, u32::from_le_bytes(buf[24..28].try_into().expect("4"))))
}

/// One `RESOURCE_CREATE_BLOB` request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreateBlob {
    pub ctx_id: u32,
    pub resource_id: u32,
    pub blob_mem: u32,
    pub blob_flags: u32,
    pub blob_id: u64,
    pub size: u64,
}

/// `RESOURCE_CREATE_BLOB`.
pub fn encode_resource_create_blob(
    ctx_id: u32,
    resource_id: u32,
    size: u64,
    blob_mem: u32,
    blob_flags: u32,
    blob_id: u64,
) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB, ctx_id, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, blob_mem);
    put_u32(&mut buf, blob_flags);
    put_u32(&mut buf, 0);
    put_u64(&mut buf, blob_id);
    put_u64(&mut buf, size);
    buf
}

/// Decode `RESOURCE_CREATE_BLOB`.
pub fn decode_resource_create_blob(buf: &[u8]) -> Result<CreateBlob> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_RESOURCE_CREATE_BLOB {
        return Err("devgpu: not a RESOURCE_CREATE_BLOB");
    }
    if buf.len() < CTRL_HDR_LEN + 32 {
        return Err("devgpu: short RESOURCE_CREATE_BLOB");
    }
    Ok(CreateBlob {
        ctx_id: hdr.ctx_id,
        resource_id: u32::from_le_bytes(buf[24..28].try_into().expect("4")),
        blob_mem: u32::from_le_bytes(buf[28..32].try_into().expect("4")),
        blob_flags: u32::from_le_bytes(buf[32..36].try_into().expect("4")),
        blob_id: u64::from_le_bytes(buf[40..48].try_into().expect("8")),
        size: u64::from_le_bytes(buf[48..56].try_into().expect("8")),
    })
}

/// A blob mapped into the device's host memory aperture by
/// `RESOURCE_MAP_BLOB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlobMap {
    /// Where the blob sits in the aperture.
    pub offset: u64,
    pub len: u64,
    /// The device's `map_info`: the low nibble is the cache type the
    /// guest should map it with (`VIRTIO_GPU_MAP_CACHE_*`).  The kernel's
    /// own reach is the arch's mapping of the aperture, not this.
    pub cache: u32,
}

/// `RESOURCE_MAP_BLOB`: `struct virtio_gpu_resource_map_blob` — the
/// header, the resource id, a padding word, the offset (40 bytes).
pub fn encode_resource_map_blob(resource_id: u32, offset: u64) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_RESOURCE_MAP_BLOB, 0, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    put_u64(&mut buf, offset);
    buf
}

/// The map's reply: `struct virtio_gpu_resp_map_info` (the header, the
/// cache type, a padding word) — its type must be `RESP_OK_MAP_INFO`.
pub fn decode_map_info_resp(buf: &[u8]) -> Result<u32> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_RESP_OK_MAP_INFO {
        return Err("devgpu: not a map info response");
    }
    if buf.len() < CTRL_HDR_LEN + 8 {
        return Err("devgpu: short map info response");
    }
    Ok(u32::from_le_bytes(buf[24..28].try_into().expect("4")))
}

/// `RESOURCE_UNMAP_BLOB`: the header, the resource id and a padding word
/// (32 bytes).
pub fn encode_resource_unmap_blob(resource_id: u32) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_RESOURCE_UNMAP_BLOB, 0, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    buf
}

/// `SUBMIT_3D`: the kernel's header, then the opaque Venus stream.  The
/// header is fenced on its context (`FLAG_FENCE | FLAG_INFO_RING_IDX`, ring
/// 0): the device answers when the host has executed the stream, not when
/// it has taken it.  An unfenced submission is answered as soon as the
/// device has it — and a host that renders in another process (QEMU's
/// render server) has then only forwarded it, which leaves userland no
/// moment at which a reply stream is whole.
pub fn encode_submit_3d(ctx_id: u32, fence_id: u64, cmds: &[u8]) -> Result<Vec<u8>> {
    if cmds.is_empty() || cmds.len() > MAX_SUBMIT_BYTES {
        return Err("devgpu: bad submission length");
    }
    let mut buf = Vec::from(ctrl_hdr(
        VIRTIO_GPU_CMD_SUBMIT_3D,
        VIRTIO_GPU_FLAG_FENCE | VIRTIO_GPU_FLAG_INFO_RING_IDX,
        fence_id,
        ctx_id,
    ));
    put_u32(&mut buf, cmds.len() as u32);
    put_u32(&mut buf, 0);
    buf.extend_from_slice(cmds);
    Ok(buf)
}

/// `SUBMIT_3D` with `VIRTIO_GPU_FLAG_FENCE` drains the controlq on freeze.
pub fn encode_submit_3d_fence(ctx_id: u32, fence_id: u64, cmds: &[u8]) -> Result<Vec<u8>> {
    if cmds.is_empty() || cmds.len() > MAX_SUBMIT_BYTES {
        return Err("devgpu: bad submission length");
    }
    let mut buf = packet(VIRTIO_GPU_CMD_SUBMIT_3D, ctx_id, fence_id);
    buf[4..8].copy_from_slice(&VIRTIO_GPU_FLAG_FENCE.to_le_bytes());
    put_u32(&mut buf, cmds.len() as u32);
    put_u32(&mut buf, 0);
    buf.extend_from_slice(cmds);
    Ok(buf)
}

/// Decode `SUBMIT_3D` and return its payload slice.
pub fn decode_submit_3d(buf: &[u8]) -> Result<(CtrlHdr, &[u8])> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_SUBMIT_3D {
        return Err("devgpu: not a SUBMIT_3D");
    }
    if buf.len() < CTRL_HDR_LEN + 8 {
        return Err("devgpu: short SUBMIT_3D");
    }
    let size = u32::from_le_bytes(buf[24..28].try_into().expect("4")) as usize;
    if size == 0 || size > MAX_SUBMIT_BYTES || buf.len() < CTRL_HDR_LEN + 8 + size {
        return Err("devgpu: bad SUBMIT_3D size");
    }
    Ok((hdr, &buf[CTRL_HDR_LEN + 8..CTRL_HDR_LEN + 8 + size]))
}

/// `TRANSFER_TO_HOST_2D`.
pub fn encode_transfer_to_host_2d(
    ctx_id: u32,
    resource_id: u32,
    offset: u64,
    rect: GpuRect,
) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D, ctx_id, 0);
    // The 2D form is hdr, the rect, the resource offset, then the id
    // (virtio_gpu.h's struct virtio_gpu_transfer_to_host_2d — no box; the
    // box is virglrenderer's internal shape).
    put_rect(&mut buf, rect);
    put_u64(&mut buf, offset);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    buf
}

/// Decode `TRANSFER_TO_HOST_2D` (offset, resource, rect).
pub fn decode_transfer_to_host_2d(buf: &[u8]) -> Result<(CtrlHdr, u64, u32, GpuRect)> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D {
        return Err("devgpu: not a TRANSFER_TO_HOST_2D");
    }
    if buf.len() < CTRL_HDR_LEN + 32 {
        return Err("devgpu: short TRANSFER_TO_HOST_2D");
    }
    Ok((
        hdr,
        u64::from_le_bytes(buf[40..48].try_into().expect("8")),
        u32::from_le_bytes(buf[48..52].try_into().expect("4")),
        GpuRect::new(
            u32::from_le_bytes(buf[24..28].try_into().expect("4")),
            u32::from_le_bytes(buf[28..32].try_into().expect("4")),
            u32::from_le_bytes(buf[32..36].try_into().expect("4")),
            u32::from_le_bytes(buf[36..40].try_into().expect("4")),
        ),
    ))
}

/// `RESOURCE_FLUSH`.
pub fn encode_resource_flush(ctx_id: u32, resource_id: u32, rect: GpuRect) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_RESOURCE_FLUSH, ctx_id, 0);
    put_rect(&mut buf, rect);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    buf
}

/// Decode `RESOURCE_FLUSH`.
pub fn decode_resource_flush(buf: &[u8]) -> Result<(CtrlHdr, u32, GpuRect)> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_RESOURCE_FLUSH {
        return Err("devgpu: not a RESOURCE_FLUSH");
    }
    if buf.len() < CTRL_HDR_LEN + 24 {
        return Err("devgpu: short RESOURCE_FLUSH");
    }
    Ok((
        hdr,
        u32::from_le_bytes(buf[40..44].try_into().expect("4")),
        GpuRect::new(
            u32::from_le_bytes(buf[24..28].try_into().expect("4")),
            u32::from_le_bytes(buf[28..32].try_into().expect("4")),
            u32::from_le_bytes(buf[32..36].try_into().expect("4")),
            u32::from_le_bytes(buf[36..40].try_into().expect("4")),
        ),
    ))
}

/// `RESOURCE_CREATE_2D`: a scanout or staging surface of `format`,
/// `width × height`.
pub fn encode_resource_create_2d(
    ctx_id: u32,
    resource_id: u32,
    format: u32,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_RESOURCE_CREATE_2D, ctx_id, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, format);
    put_u32(&mut buf, width);
    put_u32(&mut buf, height);
    buf
}

/// One `RESOURCE_CREATE_2D` request (also the mock backend's decoder).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Create2d {
    pub ctx_id: u32,
    pub resource_id: u32,
    pub format: u32,
    pub width: u32,
    pub height: u32,
}

/// Decode `RESOURCE_CREATE_2D`.
pub fn decode_resource_create_2d(buf: &[u8]) -> Result<Create2d> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_RESOURCE_CREATE_2D {
        return Err("devgpu: not a RESOURCE_CREATE_2D");
    }
    if buf.len() < CTRL_HDR_LEN + 16 {
        return Err("devgpu: short RESOURCE_CREATE_2D");
    }
    Ok(Create2d {
        ctx_id: hdr.ctx_id,
        resource_id: u32::from_le_bytes(buf[24..28].try_into().expect("4")),
        format: u32::from_le_bytes(buf[28..32].try_into().expect("4")),
        width: u32::from_le_bytes(buf[32..36].try_into().expect("4")),
        height: u32::from_le_bytes(buf[36..40].try_into().expect("4")),
    })
}

/// `RESOURCE_ATTACH_BACKING`: the guest pages a 2D resource DMA-reads.
pub fn encode_resource_attach_backing(
    ctx_id: u32,
    resource_id: u32,
    entries: &[(u64, u32)],
) -> Result<Vec<u8>> {
    if entries.is_empty() || entries.len() > u32::MAX as usize {
        return Err("devgpu: attach backing needs 1..=u32::MAX entries");
    }
    let mut buf = packet(VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING, ctx_id, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, entries.len() as u32);
    for &(addr, length) in entries {
        put_u64(&mut buf, addr);
        put_u32(&mut buf, length);
        put_u32(&mut buf, 0);
    }
    Ok(buf)
}

/// One `RESOURCE_ATTACH_BACKING` request: the resource and its guest
/// pages.
pub struct AttachBacking {
    pub ctx_id: u32,
    pub resource_id: u32,
    pub entries: Vec<(u64, u32)>,
}

/// Decode `RESOURCE_ATTACH_BACKING` (the resource id, the entries).
pub fn decode_resource_attach_backing(buf: &[u8]) -> Result<AttachBacking> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING {
        return Err("devgpu: not a RESOURCE_ATTACH_BACKING");
    }
    if buf.len() < CTRL_HDR_LEN + 8 {
        return Err("devgpu: short RESOURCE_ATTACH_BACKING");
    }
    let resource = u32::from_le_bytes(buf[24..28].try_into().expect("4"));
    let count = u32::from_le_bytes(buf[28..32].try_into().expect("4")) as usize;
    let Some(need) = count.checked_mul(16).and_then(|bytes| (CTRL_HDR_LEN + 8).checked_add(bytes))
    else {
        return Err("devgpu: bad RESOURCE_ATTACH_BACKING entry count");
    };
    if count == 0 || buf.len() < need {
        return Err("devgpu: bad RESOURCE_ATTACH_BACKING entry count");
    }
    let mut entries = Vec::with_capacity(count);
    for n in 0..count {
        let at = CTRL_HDR_LEN + 8 + n * 16;
        entries.push((
            u64::from_le_bytes(buf[at..at + 8].try_into().expect("8")),
            u32::from_le_bytes(buf[at + 8..at + 12].try_into().expect("4")),
        ));
    }
    Ok(AttachBacking { ctx_id: hdr.ctx_id, resource_id: resource, entries })
}

/// `RESOURCE_DETACH_BACKING`.
pub fn encode_resource_detach_backing(ctx_id: u32, resource_id: u32) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_RESOURCE_DETACH_BACKING, ctx_id, 0);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    buf
}

/// `SET_SCANOUT`: bind `resource_id` to scanout `scanout_id`.
pub fn encode_set_scanout(
    ctx_id: u32,
    rect: GpuRect,
    scanout_id: u32,
    resource_id: u32,
) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_SET_SCANOUT, ctx_id, 0);
    put_rect(&mut buf, rect);
    put_u32(&mut buf, scanout_id);
    put_u32(&mut buf, resource_id);
    buf
}

/// Decode `SET_SCANOUT`.
pub fn decode_set_scanout(buf: &[u8]) -> Result<(CtrlHdr, GpuRect, u32, u32)> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_CMD_SET_SCANOUT {
        return Err("devgpu: not a SET_SCANOUT");
    }
    if buf.len() < CTRL_HDR_LEN + 24 {
        return Err("devgpu: short SET_SCANOUT");
    }
    Ok((
        hdr,
        GpuRect::new(
            u32::from_le_bytes(buf[24..28].try_into().expect("4")),
            u32::from_le_bytes(buf[28..32].try_into().expect("4")),
            u32::from_le_bytes(buf[32..36].try_into().expect("4")),
            u32::from_le_bytes(buf[36..40].try_into().expect("4")),
        ),
        u32::from_le_bytes(buf[40..44].try_into().expect("4")),
        u32::from_le_bytes(buf[44..48].try_into().expect("4")),
    ))
}

/// The named words a control response's error type maps to.
pub fn response_error(typ: u32) -> Result<()> {
    match typ {
        VIRTIO_GPU_RESP_OK_NODATA
        | VIRTIO_GPU_RESP_OK_DISPLAY_INFO
        | VIRTIO_GPU_RESP_OK_CAPSET_INFO
        | VIRTIO_GPU_RESP_OK_MAP_INFO => Ok(()),
        VIRTIO_GPU_RESP_ERR_OUT_OF_MEMORY => Err("devgpu: device out of memory"),
        VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID => Err("devgpu: invalid resource id"),
        VIRTIO_GPU_RESP_ERR_INVALID_CONTEXT_ID => Err("devgpu: invalid context id"),
        VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER => Err("devgpu: invalid parameter"),
        _ => Err("devgpu: device reported an unspecified error"),
    }
}

/// `GET_DISPLAY_INFO` (header only).
pub fn encode_get_display_info(ctx_id: u32) -> Vec<u8> {
    packet(VIRTIO_GPU_CMD_GET_DISPLAY_INFO, ctx_id, 0)
}

/// `GET_CAPSET_INFO`.
pub fn encode_get_capset_info(ctx_id: u32, index: u32) -> Vec<u8> {
    let mut buf = packet(VIRTIO_GPU_CMD_GET_CAPSET_INFO, ctx_id, 0);
    put_u32(&mut buf, index);
    put_u32(&mut buf, 0);
    buf
}

/// Decode a `RESP_OK_CAPSET_INFO` reply to the `GET_CAPSET_INFO` for
/// `index`: `struct virtio_gpu_resp_capset_info`, the header then
/// `capset_id`, `max_version`, `max_size` and a padding word — 40 bytes.
/// The reply carries no index of its own, and QEMU answers an index past
/// its last capset with the same type and zeros.
pub fn decode_capset_info_resp(index: u32, buf: &[u8]) -> Result<CapsetInfo> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_RESP_OK_CAPSET_INFO {
        return Err("devgpu: not a capset info response");
    }
    if buf.len() < CTRL_HDR_LEN + 16 {
        return Err("devgpu: short capset info response");
    }
    Ok(CapsetInfo {
        index,
        capset_id: u32::from_le_bytes(buf[24..28].try_into().expect("4")),
        max_version: u32::from_le_bytes(buf[28..32].try_into().expect("4")),
        max_size: u32::from_le_bytes(buf[32..36].try_into().expect("4")),
    })
}

/// One scanout's mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayMode {
    pub rect: GpuRect,
    pub enabled: u32,
    pub flags: u32,
}

pub fn initial_scanout_size(modes: &[DisplayMode], requested: Option<(u32, u32)>) -> (u32, u32) {
    if let Some(size) = requested {
        return clamp_scanout_size(size.0, size.1);
    }
    modes
        .first()
        .filter(|mode| mode.rect.width != 0 && mode.rect.height != 0)
        .map(|mode| clamp_scanout_size(mode.rect.width, mode.rect.height))
        .unwrap_or((DEFAULT_SCANOUT_WIDTH, DEFAULT_SCANOUT_HEIGHT))
}

/// Decode a `RESP_OK_DISPLAY_INFO` reply (16 scanouts, 24 bytes each).
pub fn decode_display_info_resp(buf: &[u8]) -> Result<Vec<DisplayMode>> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_RESP_OK_DISPLAY_INFO {
        return Err("devgpu: not a display info response");
    }
    if buf.len() < CTRL_HDR_LEN + 16 * 24 {
        return Err("devgpu: short display info response");
    }
    let mut modes = Vec::with_capacity(16);
    for n in 0..16 {
        let at = CTRL_HDR_LEN + n * 24;
        modes.push(DisplayMode {
            rect: GpuRect::new(
                u32::from_le_bytes(buf[at..at + 4].try_into().expect("4")),
                u32::from_le_bytes(buf[at + 4..at + 8].try_into().expect("4")),
                u32::from_le_bytes(buf[at + 8..at + 12].try_into().expect("4")),
                u32::from_le_bytes(buf[at + 12..at + 16].try_into().expect("4")),
            ),
            enabled: u32::from_le_bytes(buf[at + 16..at + 20].try_into().expect("4")),
            flags: u32::from_le_bytes(buf[at + 20..at + 24].try_into().expect("4")),
        });
    }
    Ok(modes)
}

// ---------------------------------------------------------------------------
// Native V3D backend seam and `/v3d` namespace
// ---------------------------------------------------------------------------

/// The scanout geometry and GPU addresses of the live HDMI framebuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeV3dInfo {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub front_gpu_va: u32,
    pub back_gpu_va: Option<u32>,
}

/// One native V3D buffer object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeV3dBo {
    pub slot: u32,
    pub gpu_va: u32,
    pub size: u32,
}

/// One native V3D BCL/RCL submission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeV3dSubmit {
    pub bcl: Option<(u32, u32)>,
    pub rcl: (u32, u32),
    pub target_gpu_va: u32,
    pub tile_alloc_gpu_va: u32,
    pub tile_alloc_size: u32,
    /// BOs the CPU wrote for this submission (cache cleaned before GPU use).
    pub write_bos: Vec<u32>,
    /// True when the request carried a `write` token, even with zero slots.
    /// False preserves the legacy sync-all behavior.
    pub write_list: bool,
}

/// Native V3D runtime utilization and recovery counters exported by
/// `#G/v3d/stats`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct NativeV3dStats {
    pub attempted: u64,
    pub completed: u64,
    pub failed: u64,
    pub busy_ns: u64,
    pub bin_ns: u64,
    pub render_ns: u64,
    pub resets: u32,
    pub overflows: u32,
    pub faults: u32,
    pub timeouts: u32,
    pub recoveries: u32,
    pub recover_failed: u32,
}

/// Deterministic placeholder local node identity for GPU RAS events.
pub const GPU_RAS_SOURCE_NODE_ID: [u8; 16] = *b"r9.dev.gpu.node\0";
/// First recoverable GPU fault count that raises a warning event.
pub const GPU_RAS_WARN_FAULT_COUNT: u32 = 1;
/// Recoverable GPU fault count that raises a critical event.
pub const GPU_RAS_CRITICAL_FAULT_COUNT: u32 = 8;

/// Sticky/counter-threshold monitor for native V3D fault counters.
///
/// Spec §6.1 has no dedicated GPU kind; recoverable GPU fault counters map
/// to `CorrectableMemory` (kind 2), with `recover_failed` and the critical
/// fault threshold raised to `Critical`.  Repeated polls at the same level
/// emit nothing; a counter reset re-arms the thresholds.
pub struct GpuFaultRas {
    source_node_id: [u8; 16],
    affected_id: u32,
    warn_threshold: u32,
    critical_threshold: u32,
    next_seq: u64,
    last_faults: u32,
    last_recover_failed: u32,
    level: u8,
}

impl GpuFaultRas {
    /// Build a monitor for `affected_id` with explicit thresholds.
    pub const fn new(
        source_node_id: [u8; 16],
        affected_id: u32,
        warn_threshold: u32,
        critical_threshold: u32,
    ) -> GpuFaultRas {
        let critical_threshold =
            if critical_threshold < warn_threshold { warn_threshold } else { critical_threshold };
        GpuFaultRas {
            source_node_id,
            affected_id,
            warn_threshold,
            critical_threshold,
            next_seq: 1,
            last_faults: 0,
            last_recover_failed: 0,
            level: 0,
        }
    }

    /// Observe one stats snapshot; returns a new event only when the
    /// severity level rises above the previously reported level.
    pub fn observe(&mut self, stats: &NativeV3dStats) -> Option<RasEvent> {
        if stats.faults < self.last_faults
            || stats.recover_failed < self.last_recover_failed
        {
            self.level = 0;
        }
        self.last_faults = stats.faults;
        self.last_recover_failed = stats.recover_failed;
        let desired = if stats.recover_failed > 0 || stats.faults >= self.critical_threshold {
            2
        } else if stats.faults >= self.warn_threshold {
            1
        } else {
            0
        };
        if desired <= self.level {
            return None;
        }
        self.level = desired;
        let event = RasEvent {
            event_kind: RasEventKind::CorrectableMemory,
            severity: if desired >= 2 { RasSeverity::Critical } else { RasSeverity::Warning },
            affected_id: self.affected_id,
            source_node_id: self.source_node_id,
            event_seq: self.next_seq,
            timestamp_ns: 0,
            eta_ns: u64::MAX,
            pid: u32::MAX,
            proc_gen: 0,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        Some(event)
    }
}

/// The arch-provided native V3D device behind `#G/v3d`.
pub trait NativeV3dBackend {
    fn info(&mut self) -> Result<NativeV3dInfo>;
    fn alloc_bo(&mut self, size: u32, align: u32) -> Result<NativeV3dBo>;
    fn free_bo(&mut self, slot: u32) -> Result<()>;
    fn write_bo(&mut self, slot: u32, offset: u32, data: &[u8]) -> Result<()>;
    fn read_bo(&mut self, slot: u32, offset: u32, out: &mut [u8]) -> Result<()>;
    fn sync_bo(&mut self, slot: u32) -> Result<()>;
    fn submit(&mut self, submit: &NativeV3dSubmit) -> Result<u64>;
    /// Submit a compute-shader dispatch with the seven CSD config words.
    fn submit_csd(&mut self, _cfgs: [u32; 7]) -> Result<u64> {
        Err("devgpu: native CSD submit not supported")
    }
    fn fence_completed(&mut self, fence: u64) -> Result<bool>;
    fn wait_fence(&mut self, fence: u64) -> Result<()>;
    fn flip(&mut self, back: bool) -> Result<()>;
    /// The shared segment backing a BO for `segattach_fd` (`v3d-bo-<slot>`).
    fn bo_segment(&mut self, _slot: u32) -> Option<crate::attach::SharedId> {
        None
    }
    fn reset(&mut self) -> Result<()> {
        Err("devgpu: native reset not supported")
    }
    /// Run the on-demand textured/alpha-blended draw self-test.
    fn selftest(&mut self) -> Result<()> {
        Err("devgpu: native selftest not supported")
    }
    fn stats(&mut self) -> NativeV3dStats {
        NativeV3dStats::default()
    }
}

struct NativeLive {
    /// Taken out while a blocking fence wait releases `LIVE_NATIVE` so a
    /// sleeping syscall never holds the MCS lock across a scheduler switch.
    backend: Option<alloc::boxed::Box<dyn NativeV3dBackend>>,
    replies: VecDeque<Vec<u8>>,
    last_fence: u64,
    completed_fence: u64,
    ras_faults: GpuFaultRas,
}

const NATIVE_BACKEND_BUSY: &str = "devgpu: native V3D device busy waiting for a fence";

static LIVE_NATIVE: Lock<Option<NativeLive>> = Lock::new("devgpu-native", None);

/// Publish the native V3D backend once.
pub fn publish_native_v3d(backend: alloc::boxed::Box<dyn NativeV3dBackend>) -> Result<()> {
    let node = LockNode::new();
    let mut guard = LIVE_NATIVE.lock(&node);
    if guard.is_some() {
        return Err("devgpu: native V3D backend published twice");
    }
    *guard = Some(NativeLive {
        backend: Some(backend),
        replies: VecDeque::new(),
        last_fence: 0,
        completed_fence: 0,
        ras_faults: GpuFaultRas::new(
            GPU_RAS_SOURCE_NODE_ID,
            NODE_V3D_STATS as u32,
            GPU_RAS_WARN_FAULT_COUNT,
            GPU_RAS_CRITICAL_FAULT_COUNT,
        ),
    });
    Ok(())
}

/// Whether a native V3D backend is published.
pub fn native_v3d_bound() -> bool {
    let node = LockNode::new();
    LIVE_NATIVE.lock(&node).is_some()
}

fn native_live<R>(f: impl FnOnce(&mut NativeLive) -> Result<R>) -> Result<R> {
    let node = LockNode::new();
    let mut guard = LIVE_NATIVE.lock(&node);
    let Some(live) = guard.as_mut() else {
        return Err("devgpu: no native V3D device");
    };
    f(live)
}

fn is_native_node(node: u8) -> bool {
    matches!(node, NODE_V3D | NODE_V3D_CTL | NODE_V3D_INFO | NODE_V3D_FENCE | NODE_V3D_STATS)
}

fn native_walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    let node = qid_node(c.qid.path);
    let (path, typ) = match node {
        NODE_V3D => {
            let child = match name {
                b"ctl" => NODE_V3D_CTL,
                b"info" => NODE_V3D_INFO,
                b"fence" => NODE_V3D_FENCE,
                b"stats" => NODE_V3D_STATS,
                _ => return Err("devgpu: no such file"),
            };
            (qid_path(0, child), QTFILE)
        }
        _ => return Err("devgpu: not a directory"),
    };
    let mut nc = Chan::new(DEV_GPU, Qid { path, vers: 0, typ }, 0);
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    Ok(nc)
}

fn native_root_chan() -> Chan {
    let mut c =
        Chan::new(DEV_GPU, Qid { path: qid_path(0, NODE_ROOT), vers: 0, typ: QTDIR }, 0);
    c.path = Vec::from(&b"#G"[..]);
    c
}

fn native_open(c: &Chan, mode: u32) -> Result<Chan> {
    let node = qid_node(c.qid.path);
    let access = mode & OMASK;
    match node {
        NODE_V3D_INFO | NODE_V3D_STATS => {
            if access != OREAD && access != ORDWR {
                return Err("devgpu: info opens OREAD or ORDWR");
            }
        }
        NODE_V3D_CTL | NODE_V3D_FENCE => {
            if access != OREAD && access != ORDWR {
                return Err("devgpu: v3d node opens OREAD or ORDWR");
            }
        }
        _ => return Err("devgpu: not a file"),
    }
    let mut nc = c.dup();
    nc.mode = mode;
    Ok(nc)
}

pub(crate) fn parse_hex_bytes(text: &str) -> Result<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 2 != 0 {
        return Err("devgpu: hex payload has odd length");
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0]).ok_or("devgpu: bad hex digit")?;
        let lo = hex_nibble(pair[1]).ok_or("devgpu: bad hex digit")?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

pub(crate) fn format_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2 + 1);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s.push('\n');
    s
}

fn parse_write_list(
    words: &mut core::str::SplitAsciiWhitespace<'_>,
) -> Result<(bool, Vec<u32>)> {
    let Some(first) = words.next() else {
        return Ok((false, Vec::new()));
    };
    if first != "write" {
        return Err("devgpu: trailing v3d submit argument");
    }
    let mut slots = Vec::new();
    for word in words.by_ref() {
        let slot = parse_dec_u32(word.as_bytes()).ok_or("devgpu: bad v3d write slot")?;
        slots.push(slot);
    }
    Ok((true, slots))
}

fn native_ctl_write(live: &mut NativeLive, buf: &[u8]) -> Result<()> {
    let backend = live.backend.as_mut().ok_or(NATIVE_BACKEND_BUSY)?;
    let text = core::str::from_utf8(buf).map_err(|_| "devgpu: v3d ctl is text")?;
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        let Some(verb) = words.next() else { continue };
        match verb {
            "alloc" => {
                let size = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d alloc takes a size")?;
                let align = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .unwrap_or(64);
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d alloc argument");
                }
                let bo = backend.alloc_bo(size, align)?;
                live.replies.push_back(
                    alloc::format!("{} {} {}\n", bo.slot, bo.gpu_va, bo.size).into_bytes(),
                );
            }
            "free" => {
                let slot = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d free takes a slot")?;
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d free argument");
                }
                backend.free_bo(slot)?;
            }
            "write" => {
                let slot = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d write takes a slot")?;
                let offset = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d write takes an offset")?;
                let hex = words.next().ok_or("devgpu: v3d write takes hex bytes")?;
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d write argument");
                }
                let bytes = parse_hex_bytes(hex)?;
                backend.write_bo(slot, offset, &bytes)?;
            }
            "read" => {
                let slot = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d read takes a slot")?;
                let offset = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d read takes an offset")?;
                let len = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d read takes a length")?;
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d read argument");
                }
                if len > 16 * 1024 * 1024 {
                    return Err("devgpu: v3d read too large");
                }
                let mut out = alloc::vec![0u8; len as usize];
                backend.read_bo(slot, offset, &mut out)?;
                live.replies.push_back(format_hex(&out).into_bytes());
            }
            "sync" => {
                let slot = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d sync takes a slot")?;
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d sync argument");
                }
                backend.sync_bo(slot)?;
            }
            "submit" => {
                let bcl_slot = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit takes bcl slot")?;
                let bcl_end = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit takes bcl end")?;
                let rcl_slot = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit takes rcl slot")?;
                let rcl_end = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit takes rcl end")?;
                let target = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit takes target gpu va")?;
                let tile_alloc_gpu_va = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit takes tile alloc gpu va")?;
                let tile_alloc_size = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit takes tile alloc size")?;
                let (write_list, write_bos) = parse_write_list(&mut words)?;
                let fence = backend.submit(&NativeV3dSubmit {
                    bcl: Some((bcl_slot, bcl_end)),
                    rcl: (rcl_slot, rcl_end),
                    target_gpu_va: target,
                    tile_alloc_gpu_va,
                    tile_alloc_size,
                    write_bos,
                    write_list,
                })?;
                live.last_fence = fence;
                live.replies.push_back(alloc::format!("{fence}\n").into_bytes());
            }
            "submit-rcl" => {
                let rcl_slot = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit-rcl takes rcl slot")?;
                let rcl_end = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit-rcl takes rcl end")?;
                let target = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d submit-rcl takes target gpu va")?;
                let (write_list, write_bos) = parse_write_list(&mut words)?;
                let fence = backend.submit(&NativeV3dSubmit {
                    bcl: None,
                    rcl: (rcl_slot, rcl_end),
                    target_gpu_va: target,
                    tile_alloc_gpu_va: 0,
                    tile_alloc_size: 0,
                    write_bos,
                    write_list,
                })?;
                live.last_fence = fence;
                live.replies.push_back(alloc::format!("{fence}\n").into_bytes());
            }
            "submit-csd" => {
                let mut cfgs = [0u32; 7];
                for slot in &mut cfgs {
                    *slot = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: v3d submit-csd takes seven config words")?;
                }
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d submit-csd argument");
                }
                let fence = backend.submit_csd(cfgs)?;
                live.last_fence = fence;
                live.replies.push_back(alloc::format!("{fence}\n").into_bytes());
            }
            "flip" => {
                let back = words
                    .next()
                    .and_then(|w| parse_dec_u32(w.as_bytes()))
                    .ok_or("devgpu: v3d flip takes 0 or 1")?;
                if back > 1 || words.next().is_some() {
                    return Err("devgpu: v3d flip takes 0 or 1");
                }
                backend.flip(back == 1)?;
            }
            "reset" => {
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d reset argument");
                }
                backend.reset()?;
            }
            "selftest" => {
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d selftest argument");
                }
                backend.selftest()?;
            }
            _ => return Err("devgpu: unknown v3d ctl verb"),
        }
    }
    Ok(())
}

fn native_read(live: &mut NativeLive, node: u8, buf: &mut [u8]) -> Result<Vec<u8>> {
    let backend = live.backend.as_mut().ok_or(NATIVE_BACKEND_BUSY)?;
    match node {
        NODE_V3D_INFO => {
            let info = backend.info()?;
            let back = info.back_gpu_va.map_or(0, |va| va as u64);
            Ok(alloc::format!(
                "v3d 4.2 width {} height {} pitch {} front {} back {}\n",
                info.width,
                info.height,
                info.pitch,
                info.front_gpu_va,
                back
            )
            .into_bytes())
        }
        NODE_V3D_FENCE => {
            while live.completed_fence < live.last_fence
                && backend.fence_completed(live.completed_fence + 1)?
            {
                live.completed_fence += 1;
            }
            Ok(alloc::format!("{} {}\n", live.completed_fence, live.last_fence).into_bytes())
        }
        NODE_V3D_STATS => {
            let st = backend.stats();
            if let Some(event) = live.ras_faults.observe(&st) {
                let _ = crate::ras::publish_local_event(event);
            }
            Ok(alloc::format!(
                "attempted {} completed {} failed {} busy_ns {} bin_ns {} render_ns {} resets {} overflows {} faults {} timeouts {} recoveries {} recover_failed {}\n",
                st.attempted,
                st.completed,
                st.failed,
                st.busy_ns,
                st.bin_ns,
                st.render_ns,
                st.resets,
                st.overflows,
                st.faults,
                st.timeouts,
                st.recoveries,
                st.recover_failed,
            )
            .into_bytes())
        }
        NODE_V3D_CTL => {
            let Some(reply) = live.replies.front() else {
                return Err("devgpu: no v3d reply pending");
            };
            let mut out = reply.clone();
            live.replies.pop_front();
            if out.len() > buf.len() {
                // Leave the tail queued for the next read.
                let rest = out.split_off(buf.len());
                live.replies.push_front(rest);
            }
            Ok(out)
        }
        _ => Err("devgpu: node is not readable"),
    }
}

fn native_fence_write(buf: &[u8]) -> Result<()> {
    let text = core::str::from_utf8(buf).map_err(|_| "devgpu: v3d fence is text")?;
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        let Some(verb) = words.next() else { continue };
        match verb {
            "wait" => {
                let fence = match words.next() {
                    Some(w) => parse_dec_u64(w.as_bytes()).ok_or("devgpu: bad fence id")?,
                    None => native_live(|live| Ok(live.last_fence))?,
                };
                if words.next().is_some() {
                    return Err("devgpu: trailing fence wait argument");
                }
                native_wait_fence(fence)?;
            }
            "reset" => {
                if words.next().is_some() {
                    return Err("devgpu: trailing v3d fence reset argument");
                }
                native_live(|live| {
                    live.backend.as_mut().ok_or(NATIVE_BACKEND_BUSY)?.reset()
                })?;
            }
            _ => return Err("devgpu: unknown v3d fence verb"),
        }
    }
    Ok(())
}

fn native_wait_fence(fence: u64) -> Result<()> {
    // Release LIVE_NATIVE across the blocking wait: the backend sleep/wake
    // path must not hold an MCS lock while the process is descheduled.
    let mut backend = {
        let node = LockNode::new();
        let mut guard = LIVE_NATIVE.lock(&node);
        let live = guard.as_mut().ok_or("devgpu: no native V3D device")?;
        live.backend.take().ok_or(NATIVE_BACKEND_BUSY)?
    };
    let result = backend.wait_fence(fence);
    let node = LockNode::new();
    let mut guard = LIVE_NATIVE.lock(&node);
    if let Some(live) = guard.as_mut() {
        if result.is_ok() && fence > live.completed_fence {
            live.completed_fence = fence;
        }
        live.backend = Some(backend);
    }
    result
}

/// The shared segment behind a native V3D BO slot.
pub fn native_bo_segment(slot: u32) -> Option<crate::attach::SharedId> {
    let node = LockNode::new();
    let mut guard = LIVE_NATIVE.lock(&node);
    guard.as_mut()?.backend.as_mut()?.bo_segment(slot)
}

// ---------------------------------------------------------------------------
// Mali namespace (`#G/mali`) and rendering/display backend seams
// ---------------------------------------------------------------------------

pub const MAX_MALI_CONTEXTS: usize = 64;
pub const MAX_MALI_BLOBS_PER_CTX: usize = 128;
pub const MAX_MALI_BLOB_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_MALI_COMMAND_BYTES: usize = 64 * 1024;
pub const MAX_MALI_READ_BYTES: usize = 64 * 1024;
pub const MAX_MALI_REPLIES: usize = 128;
pub const MALI_BLOB_ALIGN: u64 = 4096;
const MALI_DISPLAY_MAX_DIM: u32 = 16_384;

const MALI_BACKEND_NOT_BOUND: &str = "devgpu: Mali backend not bound";
const MALI_DISPLAY_NOT_BOUND: &str = "devgpu: Mali display backend not bound";
const MALI_NOT_IMPLEMENTED: &str = "devgpu: Mali backend not implemented";
const MALI_DISPLAY_NOT_IMPLEMENTED: &str = "devgpu: Mali display backend not implemented";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaliInfo {
    pub gpu_id: u32,
    pub cores: u32,
    pub csf_version: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaliStats {
    pub submitted: u64,
    pub completed: u64,
    pub failed: u64,
    pub resets: u32,
    pub faults: u32,
    pub drains: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaliRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaliDisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MaliPresent {
    pub slot: u32,
    pub fence: u64,
}

/// Rendering/compute backend seam for `#G/mali`.  No hardware implementation
/// lives in the portable core; P2 publishes one once.
pub trait MaliBackend {
    fn info(&mut self) -> Result<MaliInfo> {
        Err(MALI_NOT_IMPLEMENTED)
    }
    fn stats(&mut self) -> MaliStats {
        MaliStats::default()
    }
    fn alloc_blob(&mut self, _ctx_id: u32, _slot: u32, _size: u64) -> Result<()> {
        Err(MALI_NOT_IMPLEMENTED)
    }
    fn free_blob(&mut self, _ctx_id: u32, _slot: u32) -> Result<()> {
        Err(MALI_NOT_IMPLEMENTED)
    }
    fn write_blob(&mut self, _ctx_id: u32, _slot: u32, _offset: u64, _data: &[u8]) -> Result<()> {
        Err(MALI_NOT_IMPLEMENTED)
    }
    fn read_blob(&mut self, _ctx_id: u32, _slot: u32, _offset: u64, _out: &mut [u8]) -> Result<()> {
        Err(MALI_NOT_IMPLEMENTED)
    }
    fn submit(&mut self, _ctx_id: u32, _fence: u64, _cmd: &[u8]) -> Result<()> {
        Err(MALI_NOT_IMPLEMENTED)
    }
    fn fence_completed(&mut self, _ctx_id: u32, _fence: u64) -> Result<bool> {
        Err(MALI_NOT_IMPLEMENTED)
    }
    fn wait_fence(&mut self, _ctx_id: u32, _fence: u64) -> Result<()> {
        Err(MALI_NOT_IMPLEMENTED)
    }
    /// Last-close cleanup seam: cancel/drain work before device resources go.
    fn drain_context(&mut self, _ctx_id: u32) -> Result<()> {
        Ok(())
    }
}

/// Presentation backend seam for `#G/mali/display`.  It is deliberately
/// separate from the rendering backend so a render context can never touch
/// presentation state, and it never touches SimpleFB.
pub trait MaliDisplayBackend {
    fn mode(&mut self) -> Result<MaliDisplayMode> {
        Err(MALI_DISPLAY_NOT_IMPLEMENTED)
    }
    fn edid(&mut self) -> Result<Vec<u8>> {
        Err(MALI_DISPLAY_NOT_IMPLEMENTED)
    }
    fn present(&mut self, _request: &MaliPresent) -> Result<()> {
        Err(MALI_DISPLAY_NOT_IMPLEMENTED)
    }
    fn damage(&mut self, _rect: MaliRect) -> Result<()> {
        Err(MALI_DISPLAY_NOT_IMPLEMENTED)
    }
    /// Wait until the display has released the presented buffer carrying
    /// `fence` (scanout no longer owns it).  The default fails closed: a GPU
    /// completion fence alone is not display release.
    fn wait_release(&mut self, _fence: u64) -> Result<()> {
        Err(MALI_DISPLAY_NOT_IMPLEMENTED)
    }
}

struct MaliContext {
    id: u32,
    refs: usize,
    owner: crate::devperm::OwnerMeta,
    blobs: BTreeMap<u32, u64>,
    pending: Vec<u8>,
    next_fence: u64,
    last_fence: u64,
    completed_fence: u64,
    blob_replies: VecDeque<Vec<u8>>,
}

impl MaliContext {
    fn new(id: u32, owner: crate::devperm::OwnerMeta) -> Self {
        Self {
            id,
            refs: 1,
            owner,
            blobs: BTreeMap::new(),
            pending: Vec::new(),
            next_fence: 1,
            last_fence: 0,
            completed_fence: 0,
            blob_replies: VecDeque::new(),
        }
    }
}

fn mali_ctx_node(node: u8) -> bool {
    matches!(
        node,
        NODE_MALI_CLONE
            | NODE_MALI_CTL
            | NODE_MALI_CMD
            | NODE_MALI_BLOB
            | NODE_MALI_FENCE
            | NODE_MALI_STATS
    )
}

fn mali_display_node(node: u8) -> bool {
    matches!(
        node,
        NODE_MALI_DISPLAY_MODE
            | NODE_MALI_DISPLAY_EDID
            | NODE_MALI_DISPLAY_PRESENT
            | NODE_MALI_DISPLAY_DAMAGE
            | NODE_MALI_DISPLAY_RELEASE
    )
}

fn child_chan(c: &Chan, name: &[u8], path: u64, typ: u8) -> Chan {
    let mut nc = Chan::new(DEV_GPU, Qid { path, vers: 0, typ }, 0);
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    nc
}

fn copy_window_bytes(c: &mut Chan, buf: &mut [u8], eff_offset: u64, bytes: &[u8]) -> Result<u64> {
    let Ok(start) = usize::try_from(eff_offset) else {
        return Ok(0);
    };
    if start >= bytes.len() {
        return Ok(0);
    }
    let n = core::cmp::min(buf.len(), bytes.len() - start);
    buf[..n].copy_from_slice(&bytes[start..start + n]);
    c.offset = eff_offset.saturating_add(n as u64);
    Ok(n as u64)
}

fn copy_reply(
    c: &mut Chan,
    replies: &mut VecDeque<Vec<u8>>,
    buf: &mut [u8],
    eff_offset: u64,
) -> Result<u64> {
    let Some(reply) = replies.front() else {
        return Err("devgpu: no reply pending");
    };
    let start = usize::try_from(eff_offset).unwrap_or(usize::MAX);
    if start >= reply.len() {
        replies.pop_front();
        c.offset = 0;
        return Ok(0);
    }
    let n = core::cmp::min(buf.len(), reply.len() - start);
    buf[..n].copy_from_slice(&reply[start..start + n]);
    if start + n == reply.len() {
        replies.pop_front();
        c.offset = 0;
    } else {
        c.offset = eff_offset.saturating_add(n as u64);
    }
    Ok(n as u64)
}

/// The Mali namespace state: per-open owner-checked contexts plus publish-once
/// rendering and display backend seams.
pub struct MaliDevice {
    backend: Option<Box<dyn MaliBackend>>,
    display: Option<Box<dyn MaliDisplayBackend>>,
    contexts: BTreeMap<u32, MaliContext>,
    next_ctx_id: u32,
}

impl MaliDevice {
    pub const fn new() -> Self {
        Self { backend: None, display: None, contexts: BTreeMap::new(), next_ctx_id: 1 }
    }

    pub fn publish_backend(&mut self, backend: Box<dyn MaliBackend>) -> Result<()> {
        if self.backend.is_some() {
            return Err("devgpu: Mali backend published twice");
        }
        self.backend = Some(backend);
        Ok(())
    }

    pub fn publish_display(&mut self, display: Box<dyn MaliDisplayBackend>) -> Result<()> {
        if self.display.is_some() {
            return Err("devgpu: Mali display backend published twice");
        }
        self.display = Some(display);
        Ok(())
    }

    pub fn bound(&self) -> bool {
        self.backend.is_some()
    }

    pub fn display_bound(&self) -> bool {
        self.display.is_some()
    }

    pub fn context_ids(&self) -> Vec<u32> {
        self.contexts.keys().copied().collect()
    }

    pub fn context_count(&self) -> usize {
        self.contexts.len()
    }

    fn check_ctx(&self, ctx_id: u32, mode: u32) -> Result<&MaliContext> {
        let ctx = self.contexts.get(&ctx_id).ok_or("devgpu: no such context")?;
        let caller = crate::devperm::Caller::current();
        crate::devperm::check_open(&caller, &ctx.owner, mode, false)?;
        Ok(ctx)
    }

    fn alloc_context(&mut self, owner: crate::devperm::OwnerMeta) -> Result<u32> {
        if self.contexts.len() >= MAX_MALI_CONTEXTS {
            return Err("devgpu: too many Mali contexts");
        }
        let id = self.next_ctx_id;
        if id > 0x00FF_FFFF {
            return Err("devgpu: Mali context id space exhausted");
        }
        self.next_ctx_id += 1;
        self.contexts.insert(id, MaliContext::new(id, owner));
        Ok(id)
    }

    fn listing(&self, node: u8, ctx_id: u32) -> Result<Vec<u8>> {
        let mut listing = Vec::new();
        match node {
            NODE_MALI => {
                append_stat_record(&mut listing, b"clone", qid_path(0, NODE_MALI_CLONE), QTFILE)?;
                append_stat_record(
                    &mut listing,
                    b"display",
                    qid_path(0, NODE_MALI_DISPLAY),
                    QTDIR,
                )?;
                for id in self.context_ids() {
                    append_stat_record(
                        &mut listing,
                        &dec_name(id),
                        qid_path(id, NODE_MALI_CTXDIR),
                        QTDIR,
                    )?;
                }
            }
            NODE_MALI_DISPLAY => {
                for (name, child) in [
                    (b"mode".as_slice(), NODE_MALI_DISPLAY_MODE),
                    (b"edid".as_slice(), NODE_MALI_DISPLAY_EDID),
                    (b"present".as_slice(), NODE_MALI_DISPLAY_PRESENT),
                    (b"damage".as_slice(), NODE_MALI_DISPLAY_DAMAGE),
                    (b"release".as_slice(), NODE_MALI_DISPLAY_RELEASE),
                ] {
                    append_stat_record(&mut listing, name, qid_path(0, child), QTFILE)?;
                }
            }
            NODE_MALI_CTXDIR => {
                self.check_ctx(ctx_id, OREAD)?;
                for (name, child) in [
                    (b"ctl".as_slice(), NODE_MALI_CTL),
                    (b"cmd".as_slice(), NODE_MALI_CMD),
                    (b"blob".as_slice(), NODE_MALI_BLOB),
                    (b"fence".as_slice(), NODE_MALI_FENCE),
                    (b"stats".as_slice(), NODE_MALI_STATS),
                ] {
                    append_stat_record(&mut listing, name, qid_path(ctx_id, child), QTFILE)?;
                }
            }
            _ => return Err("devgpu: file is not readable"),
        }
        Ok(listing)
    }

    pub fn walk(&self, c: &Chan, name: &[u8]) -> Result<Chan> {
        if c.qid.typ != QTDIR {
            return Err("devgpu: not a directory");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devgpu: walk takes a single name component");
        }
        let node = qid_node(c.qid.path);
        let (path, typ) = match node {
            NODE_MALI => {
                if name == b"clone" {
                    (qid_path(0, NODE_MALI_CLONE), QTFILE)
                } else if name == b"display" {
                    (qid_path(0, NODE_MALI_DISPLAY), QTDIR)
                } else {
                    let Some(ctx_id) = parse_dec_u32(name) else {
                        return Err("devgpu: no such file");
                    };
                    if !self.contexts.contains_key(&ctx_id) {
                        return Err("devgpu: no such context");
                    }
                    self.check_ctx(ctx_id, OREAD)?;
                    (qid_path(ctx_id, NODE_MALI_CTXDIR), QTDIR)
                }
            }
            NODE_MALI_DISPLAY => {
                let child = match name {
                    b"mode" => NODE_MALI_DISPLAY_MODE,
                    b"edid" => NODE_MALI_DISPLAY_EDID,
                    b"present" => NODE_MALI_DISPLAY_PRESENT,
                    b"damage" => NODE_MALI_DISPLAY_DAMAGE,
                    b"release" => NODE_MALI_DISPLAY_RELEASE,
                    _ => return Err("devgpu: no such file"),
                };
                (qid_path(0, child), QTFILE)
            }
            NODE_MALI_CTXDIR => {
                let ctx_id = qid_ctx(c.qid.path);
                self.check_ctx(ctx_id, OREAD)?;
                let child = match name {
                    b"ctl" => NODE_MALI_CTL,
                    b"cmd" => NODE_MALI_CMD,
                    b"blob" => NODE_MALI_BLOB,
                    b"fence" => NODE_MALI_FENCE,
                    b"stats" => NODE_MALI_STATS,
                    _ => return Err("devgpu: no such file"),
                };
                (qid_path(ctx_id, child), QTFILE)
            }
            _ => return Err("devgpu: not a directory"),
        };
        Ok(child_chan(c, name, path, typ))
    }

    pub fn open(&mut self, c: &Chan, mode: u32) -> Result<Chan> {
        let node = qid_node(c.qid.path);
        let access = mode & OMASK;
        if c.qid.typ == QTDIR {
            match node {
                NODE_MALI | NODE_MALI_DISPLAY => {}
                NODE_MALI_CTXDIR => {
                    self.check_ctx(qid_ctx(c.qid.path), OREAD)?;
                }
                _ => return Err("devgpu: not a directory"),
            }
            return if access == OREAD {
                Ok(c.dup())
            } else {
                Err("devgpu: directory is read-only")
            };
        }
        let caller = crate::devperm::Caller::current();
        if node == NODE_MALI_CLONE {
            if access != OREAD && access != ORDWR {
                return Err("devgpu: Mali clone opens OREAD or ORDWR");
            }
            crate::devperm::require_capability_when_bound(&caller, "gpu")?;
            let owner = crate::devperm::OwnerMeta::from_caller(&caller, 0o660);
            let id = self.alloc_context(owner)?;
            let mut nc = c.dup();
            nc.qid = Qid { path: qid_path(id, NODE_MALI_CLONE), vers: 0, typ: QTFILE };
            nc.mode = mode;
            return Ok(nc);
        }
        if mali_display_node(node) {
            if access == OEXEC {
                return Err("devgpu: bad Mali display open mode");
            }
            let mut nc = c.dup();
            nc.mode = mode;
            return Ok(nc);
        }
        if mali_ctx_node(node) {
            let ctx_id = qid_ctx(c.qid.path);
            self.check_ctx(ctx_id, mode)?;
            match node {
                NODE_MALI_CMD => {
                    if access != OWRITE && access != ORDWR {
                        return Err("devgpu: Mali cmd opens OWRITE or ORDWR");
                    }
                }
                NODE_MALI_CTL | NODE_MALI_BLOB | NODE_MALI_FENCE | NODE_MALI_STATS => {
                    if access != OREAD && access != ORDWR {
                        return Err("devgpu: Mali file opens OREAD or ORDWR");
                    }
                }
                _ => return Err("devgpu: not a file"),
            }
            if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
                ctx.refs += 1;
            }
            let mut nc = c.dup();
            nc.mode = mode;
            return Ok(nc);
        }
        Err("devgpu: not a file")
    }

    pub fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        let node = qid_node(c.qid.path);
        let ctx_id = qid_ctx(c.qid.path);
        if c.qid.typ == QTDIR {
            let listing = self.listing(node, ctx_id)?;
            let n = read_window(&listing, buf, eff_offset);
            c.offset = eff_offset.saturating_add(n);
            return Ok(n);
        }
        if node == NODE_MALI_CLONE {
            self.check_ctx(ctx_id, OREAD)?;
            return copy_window_bytes(c, buf, eff_offset, &format_text(ctx_id));
        }
        if mali_display_node(node) {
            if self.display.is_none() {
                return Err(MALI_DISPLAY_NOT_BOUND);
            }
            let bytes = match node {
                NODE_MALI_DISPLAY_MODE => {
                    let mode = self.display.as_mut().ok_or(MALI_DISPLAY_NOT_BOUND)?.mode()?;
                    format!("mode {}x{}@{}\n", mode.width, mode.height, mode.refresh_hz)
                        .into_bytes()
                }
                NODE_MALI_DISPLAY_EDID => {
                    let edid = self.display.as_mut().ok_or(MALI_DISPLAY_NOT_BOUND)?.edid()?;
                    format_hex(&edid).into_bytes()
                }
                _ => return Err("devgpu: file is not readable"),
            };
            return copy_window_bytes(c, buf, eff_offset, &bytes);
        }
        let bytes = match node {
            NODE_MALI_CTL => {
                self.check_ctx(ctx_id, OREAD)?;
                let ctx = self.contexts.get(&ctx_id).ok_or("devgpu: no such context")?;
                let mut s = String::new();
                s.push_str("ctx ");
                push_dec(&mut s, ctx.id as u64);
                s.push_str(" blobs ");
                push_dec(&mut s, ctx.blobs.len() as u64);
                s.push_str(" last ");
                push_dec(&mut s, ctx.last_fence);
                s.push_str(" completed ");
                push_dec(&mut s, ctx.completed_fence);
                s.push_str(if self.backend.is_some() { " bound 1" } else { " bound 0" });
                s.push('\n');
                s.into_bytes()
            }
            NODE_MALI_STATS => {
                self.check_ctx(ctx_id, OREAD)?;
                let backend = self.backend.as_mut().ok_or(MALI_BACKEND_NOT_BOUND)?;
                let st = backend.stats();
                format!(
                    "submitted {} completed {} failed {} resets {} faults {} drains {}\n",
                    st.submitted, st.completed, st.failed, st.resets, st.faults, st.drains
                )
                .into_bytes()
            }
            NODE_MALI_BLOB => {
                self.check_ctx(ctx_id, OREAD)?;
                let ctx = self.contexts.get_mut(&ctx_id).ok_or("devgpu: no such context")?;
                return copy_reply(c, &mut ctx.blob_replies, buf, eff_offset);
            }
            NODE_MALI_FENCE => {
                self.check_ctx(ctx_id, OREAD)?;
                let MaliDevice { backend, contexts, .. } = self;
                let ctx = contexts.get_mut(&ctx_id).ok_or("devgpu: no such context")?;
                let backend = backend.as_mut().ok_or(MALI_BACKEND_NOT_BOUND)?;
                while ctx.completed_fence < ctx.last_fence
                    && backend.fence_completed(ctx_id, ctx.completed_fence + 1)?
                {
                    ctx.completed_fence += 1;
                }
                format!("{} {}\n", ctx.completed_fence, ctx.last_fence).into_bytes()
            }
            _ => return Err("devgpu: file is not readable"),
        };
        copy_window_bytes(c, buf, eff_offset, &bytes)
    }

    pub fn write(&mut self, c: &mut Chan, buf: &[u8], _offset: u64) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let ctx_id = qid_ctx(c.qid.path);
        if mali_display_node(node) {
            if self.display.is_none() {
                return Err(MALI_DISPLAY_NOT_BOUND);
            }
            match node {
                NODE_MALI_DISPLAY_PRESENT => {
                    let text = core::str::from_utf8(buf)
                        .map_err(|_| "devgpu: Mali present request is text")?;
                    let mut words = text.split_ascii_whitespace();
                    if words.next() != Some("present") {
                        return Err("devgpu: Mali present takes a slot and fence");
                    }
                    let slot = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: Mali present takes a slot and fence")?;
                    let fence = words
                        .next()
                        .and_then(|w| parse_dec_u64(w.as_bytes()))
                        .ok_or("devgpu: Mali present takes a slot and fence")?;
                    if words.next().is_some() {
                        return Err("devgpu: trailing Mali present argument");
                    }
                    self.display
                        .as_mut()
                        .ok_or(MALI_DISPLAY_NOT_BOUND)?
                        .present(&MaliPresent { slot, fence })?;
                    return Ok(buf.len() as u64);
                }
                NODE_MALI_DISPLAY_RELEASE => {
                    let text = core::str::from_utf8(buf)
                        .map_err(|_| "devgpu: Mali release request is text")?;
                    let mut words = text.split_ascii_whitespace();
                    if words.next() != Some("wait") {
                        return Err("devgpu: Mali release wait takes a fence");
                    }
                    let fence = words
                        .next()
                        .and_then(|w| parse_dec_u64(w.as_bytes()))
                        .ok_or("devgpu: Mali release wait takes a fence")?;
                    if fence == 0 || words.next().is_some() {
                        return Err("devgpu: Mali release wait takes a fence");
                    }
                    self.display
                        .as_mut()
                        .ok_or(MALI_DISPLAY_NOT_BOUND)?
                        .wait_release(fence)?;
                    return Ok(buf.len() as u64);
                }
                NODE_MALI_DISPLAY_DAMAGE => {
                    let text = core::str::from_utf8(buf)
                        .map_err(|_| "devgpu: Mali damage request is text")?;
                    let mut words = text.split_ascii_whitespace();
                    if words.next() != Some("damage") {
                        return Err("devgpu: Mali damage takes four coordinates");
                    }
                    let mut vals = [0u32; 4];
                    for v in &mut vals {
                        *v = words
                            .next()
                            .and_then(|w| parse_dec_u32(w.as_bytes()))
                            .ok_or("devgpu: Mali damage takes four coordinates")?;
                    }
                    if words.next().is_some() {
                        return Err("devgpu: trailing Mali damage argument");
                    }
                    let rect = MaliRect { x: vals[0], y: vals[1], width: vals[2], height: vals[3] };
                    if rect.width == 0
                        || rect.height == 0
                        || rect.width > MALI_DISPLAY_MAX_DIM
                        || rect.height > MALI_DISPLAY_MAX_DIM
                    {
                        return Err("devgpu: bad Mali damage rectangle");
                    }
                    self.display.as_mut().ok_or(MALI_DISPLAY_NOT_BOUND)?.damage(rect)?;
                    return Ok(buf.len() as u64);
                }
                _ => return Err("devgpu: Mali display node is read-only"),
            }
        }
        match node {
            NODE_MALI_CMD => {
                self.check_ctx(ctx_id, OWRITE)?;
                self.backend.as_mut().ok_or(MALI_BACKEND_NOT_BOUND)?;
                if buf.is_empty() || buf.len() > MAX_MALI_COMMAND_BYTES {
                    return Err("devgpu: bad Mali command length");
                }
                if !buf.len().is_multiple_of(4) {
                    return Err("devgpu: Mali command is not 4-byte aligned");
                }
                let ctx = self.contexts.get_mut(&ctx_id).ok_or("devgpu: no such context")?;
                if ctx.pending.len() + buf.len() > MAX_MALI_COMMAND_BYTES {
                    return Err("devgpu: Mali command buffer full");
                }
                ctx.pending.extend_from_slice(buf);
                Ok(buf.len() as u64)
            }
            NODE_MALI_CTL => {
                self.check_ctx(ctx_id, OWRITE)?;
                let text =
                    core::str::from_utf8(buf).map_err(|_| "devgpu: Mali ctl is not UTF-8 text")?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    let Some(verb) = words.next() else { continue };
                    match verb {
                        "close" => {
                            if words.next().is_some() {
                                return Err("devgpu: trailing Mali close argument");
                            }
                        }
                        "drain" => {
                            if words.next().is_some() {
                                return Err("devgpu: trailing Mali drain argument");
                            }
                            let backend = self.backend.as_mut().ok_or(MALI_BACKEND_NOT_BOUND)?;
                            backend.drain_context(ctx_id)?;
                        }
                        _ => return Err("devgpu: unknown Mali ctl verb"),
                    }
                }
                Ok(buf.len() as u64)
            }
            NODE_MALI_BLOB => {
                self.check_ctx(ctx_id, OWRITE)?;
                let text =
                    core::str::from_utf8(buf).map_err(|_| "devgpu: Mali blob requests are text")?;
                let MaliDevice { backend, contexts, .. } = self;
                let ctx = contexts.get_mut(&ctx_id).ok_or("devgpu: no such context")?;
                let backend = backend.as_mut().ok_or(MALI_BACKEND_NOT_BOUND)?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    let Some(verb) = words.next() else { continue };
                    match verb {
                        "alloc" => {
                            let slot = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devgpu: Mali blob alloc takes a slot and size")?;
                            let size = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devgpu: Mali blob alloc takes a slot and size")?;
                            if slot == 0 || words.next().is_some() {
                                return Err("devgpu: Mali blob alloc takes a slot and size");
                            }
                            if size == 0 || size > MAX_MALI_BLOB_BYTES {
                                return Err("devgpu: Mali blob size out of range");
                            }
                            let aligned = size
                                .checked_add(MALI_BLOB_ALIGN - 1)
                                .ok_or("devgpu: Mali blob size overflow")?
                                & !(MALI_BLOB_ALIGN - 1);
                            if aligned > MAX_MALI_BLOB_BYTES {
                                return Err("devgpu: Mali blob size out of range");
                            }
                            if ctx.blobs.contains_key(&slot) {
                                return Err("devgpu: Mali blob slot in use");
                            }
                            if ctx.blobs.len() >= MAX_MALI_BLOBS_PER_CTX {
                                return Err("devgpu: too many Mali blobs");
                            }
                            if ctx.blob_replies.len() >= MAX_MALI_REPLIES {
                                return Err("devgpu: Mali blob reply queue full");
                            }
                            backend.alloc_blob(ctx_id, slot, aligned)?;
                            ctx.blobs.insert(slot, aligned);
                            ctx.blob_replies.push_back(format!("{slot} {aligned}\n").into_bytes());
                        }
                        "free" => {
                            let slot = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devgpu: Mali blob free takes a slot")?;
                            if words.next().is_some() {
                                return Err("devgpu: trailing Mali blob free argument");
                            }
                            if !ctx.blobs.contains_key(&slot) {
                                return Err("devgpu: blob is not owned by this context");
                            }
                            backend.free_blob(ctx_id, slot)?;
                            ctx.blobs.remove(&slot);
                        }
                        "write" => {
                            let slot = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devgpu: Mali blob write takes slot, offset and hex")?;
                            let offset = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devgpu: Mali blob write takes slot, offset and hex")?;
                            let hex = words
                                .next()
                                .ok_or("devgpu: Mali blob write takes slot, offset and hex")?;
                            if words.next().is_some() {
                                return Err("devgpu: trailing Mali blob write argument");
                            }
                            let data = parse_hex_bytes(hex)?;
                            let Some(&size) = ctx.blobs.get(&slot) else {
                                return Err("devgpu: blob is not owned by this context");
                            };
                            let end = offset
                                .checked_add(data.len() as u64)
                                .ok_or("devgpu: the store is outside the blob")?;
                            if end > size {
                                return Err("devgpu: the store is outside the blob");
                            }
                            backend.write_blob(ctx_id, slot, offset, &data)?;
                        }
                        "read" => {
                            let slot = words
                                .next()
                                .and_then(|w| parse_dec_u32(w.as_bytes()))
                                .ok_or("devgpu: Mali blob read takes slot, offset and length")?;
                            let offset = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devgpu: Mali blob read takes slot, offset and length")?;
                            let len = words
                                .next()
                                .and_then(|w| parse_dec_u64(w.as_bytes()))
                                .ok_or("devgpu: Mali blob read takes slot, offset and length")?;
                            if words.next().is_some() {
                                return Err("devgpu: trailing Mali blob read argument");
                            }
                            if len == 0 || len > MAX_MALI_READ_BYTES as u64 {
                                return Err("devgpu: Mali blob read length out of range");
                            }
                            let Some(&size) = ctx.blobs.get(&slot) else {
                                return Err("devgpu: blob is not owned by this context");
                            };
                            let end = offset
                                .checked_add(len)
                                .ok_or("devgpu: the store is outside the blob")?;
                            if end > size {
                                return Err("devgpu: the store is outside the blob");
                            }
                            if ctx.blob_replies.len() >= MAX_MALI_REPLIES {
                                return Err("devgpu: Mali blob reply queue full");
                            }
                            let mut out = alloc::vec![0u8; len as usize];
                            backend.read_blob(ctx_id, slot, offset, &mut out)?;
                            ctx.blob_replies.push_back(format_hex(&out).into_bytes());
                        }
                        _ => return Err("devgpu: unknown Mali blob verb"),
                    }
                }
                Ok(buf.len() as u64)
            }
            NODE_MALI_FENCE => {
                self.check_ctx(ctx_id, OWRITE)?;
                let text = core::str::from_utf8(buf)
                    .map_err(|_| "devgpu: Mali fence requests are text")?;
                let MaliDevice { backend, contexts, .. } = self;
                let ctx = contexts.get_mut(&ctx_id).ok_or("devgpu: no such context")?;
                let backend = backend.as_mut().ok_or(MALI_BACKEND_NOT_BOUND)?;
                for line in text.lines() {
                    let mut words = line.split_ascii_whitespace();
                    let Some(verb) = words.next() else { continue };
                    match verb {
                        "emit" => {
                            if words.next().is_some() {
                                return Err("devgpu: trailing Mali fence emit argument");
                            }
                            let pending = core::mem::take(&mut ctx.pending);
                            if pending.is_empty() {
                                return Err("devgpu: no Mali commands queued");
                            }
                            let fence = ctx.next_fence;
                            let next = fence
                                .checked_add(1)
                                .ok_or("devgpu: Mali fence id space exhausted")?;
                            if let Err(e) = backend.submit(ctx_id, fence, &pending) {
                                ctx.pending = pending;
                                return Err(e);
                            }
                            ctx.next_fence = next;
                            ctx.last_fence = fence;
                            if backend.fence_completed(ctx_id, fence)? {
                                ctx.completed_fence = ctx.completed_fence.max(fence);
                            }
                        }
                        "wait" => {
                            let target = match words.next() {
                                Some(w) => parse_dec_u64(w.as_bytes())
                                    .ok_or("devgpu: bad Mali fence id")?,
                                None => ctx.last_fence,
                            };
                            if words.next().is_some() {
                                return Err("devgpu: trailing Mali fence wait argument");
                            }
                            if target == 0 || target > ctx.last_fence {
                                return Err("devgpu: fence has not been emitted");
                            }
                            backend.wait_fence(ctx_id, target)?;
                            ctx.completed_fence = ctx.completed_fence.max(target);
                        }
                        _ => return Err("devgpu: unknown Mali fence verb"),
                    }
                }
                Ok(buf.len() as u64)
            }
            _ => Err("devgpu: file is not writable"),
        }
    }

    pub fn close(&mut self, c: &Chan) {
        let node = qid_node(c.qid.path);
        if !mali_ctx_node(node) {
            return;
        }
        let ctx_id = qid_ctx(c.qid.path);
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return;
        };
        ctx.refs = ctx.refs.saturating_sub(1);
        if ctx.refs != 0 {
            return;
        }
        let Some(ctx) = self.contexts.remove(&ctx_id) else {
            return;
        };
        if let Some(backend) = self.backend.as_mut() {
            let backend: &mut dyn MaliBackend = &mut **backend;
            let _ = backend.drain_context(ctx_id);
            for &slot in ctx.blobs.keys() {
                let _ = backend.free_blob(ctx_id, slot);
            }
        }
    }

    pub fn ref_open(&mut self, path: u64) {
        let node = qid_node(path);
        if mali_ctx_node(node)
            && let Some(ctx) = self.contexts.get_mut(&qid_ctx(path))
        {
            ctx.refs += 1;
        }
    }

    pub fn stat(&self, c: &Chan, sb: &mut [u8]) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let dir = c.qid.typ == QTDIR;
        let name: &[u8] = match node {
            NODE_MALI => b"mali",
            NODE_MALI_CLONE => b"clone",
            NODE_MALI_DISPLAY => b"display",
            NODE_MALI_DISPLAY_MODE => b"mode",
            NODE_MALI_DISPLAY_EDID => b"edid",
            NODE_MALI_DISPLAY_PRESENT => b"present",
            NODE_MALI_DISPLAY_DAMAGE => b"damage",
            NODE_MALI_DISPLAY_RELEASE => b"release",
            NODE_MALI_CTXDIR => b".",
            NODE_MALI_CTL => b"ctl",
            NODE_MALI_CMD => b"cmd",
            NODE_MALI_BLOB => b"blob",
            NODE_MALI_FENCE => b"fence",
            NODE_MALI_STATS => b"stats",
            _ => return Err("devgpu: stat of unknown file"),
        };
        if mali_ctx_node(node) || node == NODE_MALI_CTXDIR {
            self.check_ctx(qid_ctx(c.qid.path), OREAD)?;
        }
        let mode = if dir { 0x8000_0000 | 0o555 } else { 0o666 };
        let typ = if dir { QTDIR } else { QTFILE };
        write_stat_record(sb, name, c.qid.path, typ, mode, c.qid.vers)
    }
}

static LIVE_MALI: Lock<MaliDevice> = Lock::new("devmali", MaliDevice::new());
static DEFERRED_MALI_REFS: crate::fdgrp::RefQueue = crate::fdgrp::RefQueue::new("malirefs");

/// Publish the Mali rendering backend once.
pub fn publish_mali(backend: alloc::boxed::Box<dyn MaliBackend>) -> Result<()> {
    let node = LockNode::new();
    let mut guard = LIVE_MALI.lock(&node);
    guard.publish_backend(backend)
}

/// Publish the Mali display backend once.
pub fn publish_mali_display(display: alloc::boxed::Box<dyn MaliDisplayBackend>) -> Result<()> {
    let node = LockNode::new();
    let mut guard = LIVE_MALI.lock(&node);
    guard.publish_display(display)
}

/// Whether a Mali rendering backend is published.
pub fn mali_bound() -> bool {
    let node = LockNode::new();
    LIVE_MALI.lock(&node).bound()
}

/// Whether a Mali display backend is published.
pub fn mali_display_bound() -> bool {
    let node = LockNode::new();
    LIVE_MALI.lock(&node).display_bound()
}

fn mali_device<R>(f: impl FnOnce(&mut MaliDevice) -> Result<R>) -> Result<R> {
    let node = LockNode::new();
    let mut guard = LIVE_MALI.lock(&node);
    DEFERRED_MALI_REFS.apply(|path| guard.ref_open(path));
    f(&mut guard)
}

// ---------------------------------------------------------------------------
// The backend seam
// ---------------------------------------------------------------------------

/// The control-queue operations the `#G` core needs.  `submit_control`
/// takes a complete, kernel-built packet; the real implementation posts
/// it on the VirtIO controlq and returns the device's response bytes.
pub trait GpuBackend {
    /// The device feature word.
    fn features(&self) -> u64;
    /// `GET_CAPSET_INFO` for one index (`None` when the index is past the
    /// device's capset count).
    fn capset_info(&mut self, index: u32) -> Result<Option<CapsetInfo>>;
    /// Post one control packet and return its response.
    fn submit_control(&mut self, packet: &[u8]) -> Result<Vec<u8>>;
    /// Whether a submitted fence has retired.
    fn fence_completed(&mut self, ctx_id: u32, fence_id: u64) -> Result<bool>;
    /// Whether the readback ([`readback`]) can present: the device has a
    /// 2D scanout and a host memory aperture a blob is visible through.
    fn supports_host_blit(&self) -> bool {
        false
    }
    /// Wait until the device has answered every submission made so far.
    /// A blob is read only after this.  An answer says the device took
    /// the commands, not that the GPU has finished them: a copy's
    /// completion is the stream's own wait, inside what was submitted
    /// (read in virglrenderer 1.3.0's `vkr_context_submit_cmd`, which
    /// dispatches in the caller; not yet measured on the device).
    fn submissions_answered(&mut self) -> Result<()> {
        Ok(())
    }
    /// The device's host memory aperture, in bytes — `None` when it has
    /// none, and then no blob can be made visible to the guest.
    fn hostmem_size(&self) -> Option<u64> {
        None
    }
    /// `RESOURCE_MAP_BLOB`: make the blob visible to the guest at `offset`
    /// in the aperture, `len` bytes of it.
    fn map_blob(&mut self, _resource_id: u32, _offset: u64, _len: u64) -> Result<BlobMap> {
        Err("devgpu: the device has no host memory aperture")
    }
    /// `RESOURCE_UNMAP_BLOB`: the blob leaves the aperture and stays alive.
    fn unmap_blob(&mut self, _resource_id: u32) -> Result<()> {
        Err("devgpu: the device has no host memory aperture")
    }
    /// Store into a mapped blob through the kernel's own mapping of the
    /// aperture (volatile: the memory is the device's).
    fn blob_write(&mut self, _resource_id: u32, _at: u64, _bytes: &[u8]) -> Result<()> {
        Err("devgpu: the device has no host memory aperture")
    }
    /// Load from a mapped blob, as [`blob_write`](Self::blob_write) stores.
    fn blob_read(&mut self, _resource_id: u32, _at: u64, _out: &mut [u8]) -> Result<()> {
        Err("devgpu: the device has no host memory aperture")
    }
    /// `GET_DISPLAY_INFO`: the device's 16 scanout modes.  The default
    /// posts the kernel-built packet and decodes the reply, so every
    /// backend answers it.
    fn display_info(&mut self) -> Result<Vec<DisplayMode>> {
        let reply = self.submit_control(&encode_get_display_info(0))?;
        decode_display_info_resp(&reply)
    }
    /// Copy a complete `Framebuffer2D` to the bound 2D scanout and flush
    /// it.  Every presentation replaces the full in-bounds frame.  The 2D
    /// fallback backend implements this; a Venus-only backend leaves the
    /// refusal.
    fn scanout_flush(&mut self, _fb: &crate::devdraw::Framebuffer2D) -> Result<()> {
        Err("devgpu: no 2D scanout")
    }
    /// Present the complete in-bounds frame on the bound 2D scanout.
    ///
    /// The `dirty` rectangle is a scheduling/diagnostic hint only: every
    /// implementation copies and presents the complete frame, ignoring the
    /// hint.  Kept for compatibility with devdraw's flush hook.
    fn scanout_flush_rect(
        &mut self,
        fb: &crate::devdraw::Framebuffer2D,
        _dirty: Option<crate::devdraw::Rect>,
    ) -> Result<()> {
        self.scanout_flush(fb)
    }
    /// Lay one row of pixel bytes into the 2D scanout's backing, in the
    /// scanout's own format, starting at pixel (`x`, `y`) — as many pixels
    /// as the slice holds bytes divided by four.  This is the host-blit /
    /// readback composition seam, not the devdraw presentation path.
    /// [`scanout_show`](Self::scanout_show) hands what was laid in to the
    /// display.
    fn scanout_store(&mut self, _x: u32, _y: u32, _bytes: &[u8]) -> Result<()> {
        Err("devgpu: no 2D scanout")
    }
    /// Read a row of the 2D scanout's backing back, as
    /// [`scanout_store`](Self::scanout_store) lays it in.
    fn scanout_load(&mut self, _x: u32, _y: u32, _out: &mut [u8]) -> Result<()> {
        Err("devgpu: no 2D scanout")
    }
    /// Hand a rectangle of the 2D scanout's backing to the display for the
    /// host-blit/readback path: it presents the copied source rectangle,
    /// not a partial frame presentation.  Devdraw presentation always
    /// calls [`scanout_flush`](Self::scanout_flush) /
    /// [`scanout_flush_rect`](Self::scanout_flush_rect) with the complete
    /// frame.
    fn scanout_show(&mut self, _rect: GpuRect) -> Result<()> {
        Err("devgpu: no 2D scanout")
    }
    /// Whether the device offers the Venus feature bits.
    fn venus(&self) -> bool {
        self.features() & REQUIRED_FEATURES == REQUIRED_FEATURES
    }
    /// The 2D scanout's size, when the backend flushed one.
    fn scanout_size(&self) -> Option<(u32, u32)> {
        None
    }
    /// The 2D scanout resource id, when the backend bound one.
    fn scanout_resource(&self) -> Option<u32> {
        None
    }
    /// Poll (or force) a host display change and replace the 2D scanout.
    fn resize_scanout(&mut self, _force: bool) -> Result<Option<(u32, u32, u32)>> {
        Ok(None)
    }
}

impl<T: GpuBackend + ?Sized> GpuBackend for alloc::boxed::Box<T> {
    fn features(&self) -> u64 {
        (**self).features()
    }
    fn capset_info(&mut self, index: u32) -> Result<Option<CapsetInfo>> {
        (**self).capset_info(index)
    }
    fn submit_control(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        (**self).submit_control(packet)
    }
    fn fence_completed(&mut self, ctx_id: u32, fence_id: u64) -> Result<bool> {
        (**self).fence_completed(ctx_id, fence_id)
    }
    fn supports_host_blit(&self) -> bool {
        (**self).supports_host_blit()
    }
    fn submissions_answered(&mut self) -> Result<()> {
        (**self).submissions_answered()
    }
    fn hostmem_size(&self) -> Option<u64> {
        (**self).hostmem_size()
    }
    fn map_blob(&mut self, resource_id: u32, offset: u64, len: u64) -> Result<BlobMap> {
        (**self).map_blob(resource_id, offset, len)
    }
    fn unmap_blob(&mut self, resource_id: u32) -> Result<()> {
        (**self).unmap_blob(resource_id)
    }
    fn blob_write(&mut self, resource_id: u32, at: u64, bytes: &[u8]) -> Result<()> {
        (**self).blob_write(resource_id, at, bytes)
    }
    fn blob_read(&mut self, resource_id: u32, at: u64, out: &mut [u8]) -> Result<()> {
        (**self).blob_read(resource_id, at, out)
    }
    fn display_info(&mut self) -> Result<Vec<DisplayMode>> {
        (**self).display_info()
    }
    fn scanout_flush(&mut self, fb: &crate::devdraw::Framebuffer2D) -> Result<()> {
        (**self).scanout_flush(fb)
    }
    fn scanout_flush_rect(
        &mut self,
        fb: &crate::devdraw::Framebuffer2D,
        dirty: Option<crate::devdraw::Rect>,
    ) -> Result<()> {
        (**self).scanout_flush_rect(fb, dirty)
    }
    fn scanout_store(&mut self, x: u32, y: u32, bytes: &[u8]) -> Result<()> {
        (**self).scanout_store(x, y, bytes)
    }
    fn scanout_load(&mut self, x: u32, y: u32, out: &mut [u8]) -> Result<()> {
        (**self).scanout_load(x, y, out)
    }
    fn scanout_show(&mut self, rect: GpuRect) -> Result<()> {
        (**self).scanout_show(rect)
    }
    fn venus(&self) -> bool {
        (**self).venus()
    }
    fn scanout_size(&self) -> Option<(u32, u32)> {
        (**self).scanout_size()
    }
    fn scanout_resource(&self) -> Option<u32> {
        (**self).scanout_resource()
    }
    fn resize_scanout(&mut self, force: bool) -> Result<Option<(u32, u32, u32)>> {
        (**self).resize_scanout(force)
    }
}

/// The readback (plan 14-02, D-05b): a rectangle of the mapped blob `src`
/// — the bytes a Venus stream copied into it — drawn into the 2D scanout
/// with its top-left pixel at (`dst_x`, `dst_y`).  The blob is the source
/// image: `stride` bytes to a row, the image's top-left pixel at offset
/// 0, four bytes to a pixel in the scanout's own format, so a row is a
/// copy and no byte is swapped.  The rectangle is checked against the
/// blob before a row is read, and what would leave the scanout is clipped.
///
/// The device must have answered every submission before a row is read
/// ([`GpuBackend::submissions_answered`]).  What the bytes then are is
/// the stream's to say: the Venus host dispatches a submission's commands
/// in the caller and answers then (virglrenderer 1.3.0,
/// `vkr_context_submit_cmd`), so a copy is complete only when the stream
/// carried its own wait inside the submission.
///
/// Returns the rectangle that was shown (`None` when the clip left
/// nothing, and then the scanout is not touched).
pub fn readback<B: GpuBackend + ?Sized>(
    backend: &mut B,
    src: u32,
    src_rect: GpuRect,
    stride: u32,
    dst_x: u32,
    dst_y: u32,
    blob_len: u64,
) -> Result<Option<GpuRect>> {
    readback_rows(backend, src, src_rect, stride, Some((dst_x, dst_y)), blob_len, None)
}

/// [`readback`], and the rectangle's rows into `rows` when one is given:
/// the whole rectangle, top row first, `4 × width` bytes a row in the
/// scanout's memory order — the part the scanout's edge takes away too,
/// and when nothing of it lands inside the scanout at all.  The blob is
/// read once, for the scanout and the caller together.
///
/// `dst` is the destination's place in the 2D scanout when the destination
/// IS the scanout's resource (`Some((x, y))`); `None` for a destination
/// image that is not the scanout — then the rows go only to `rows` and the
/// scanout is left alone.
#[allow(clippy::too_many_arguments)]
pub fn readback_rows<B: GpuBackend + ?Sized>(
    backend: &mut B,
    src: u32,
    src_rect: GpuRect,
    stride: u32,
    dst: Option<(u32, u32)>,
    blob_len: u64,
    mut rows: Option<&mut alloc::vec::Vec<u8>>,
) -> Result<Option<GpuRect>> {
    if src_rect.width == 0 || src_rect.height == 0 {
        return Err("devgpu: empty readback rectangle");
    }
    let row_bytes = u64::from(src_rect.width) * 4;
    if u64::from(stride) < row_bytes {
        return Err("devgpu: the stride is narrower than the rectangle");
    }
    let last_row = u64::from(src_rect.y) + u64::from(src_rect.height - 1);
    let Some(last_byte) = last_row
        .checked_mul(u64::from(stride))
        .and_then(|at| at.checked_add(u64::from(src_rect.x) * 4 + row_bytes))
    else {
        return Err("devgpu: the rectangle is outside the blob");
    };
    if last_byte > blob_len {
        return Err("devgpu: the rectangle is outside the blob");
    }
    // What lands inside the scanout: only a destination that is the
    // scanout's resource; from the rectangle's top-left pixel as far as the
    // scanout's right and bottom edges.
    let size = backend.scanout_size();
    let shown = dst.and_then(|(dst_x, dst_y)| {
        size.and_then(|(scan_w, scan_h)| {
            let inside =
                |at: u32, len: u32, scan: u32| if at >= scan { 0 } else { len.min(scan - at) };
            let w = inside(dst_x, src_rect.width, scan_w);
            let h = inside(dst_y, src_rect.height, scan_h);
            (w != 0 && h != 0).then(|| GpuRect::new(dst_x, dst_y, w, h))
        })
    });
    if shown.is_none() && rows.is_none() {
        if size.is_none() {
            return Err("devgpu: no 2D scanout");
        }
        return Ok(None);
    }
    backend.submissions_answered()?;
    let stride = u64::from(stride);
    let first_x = u64::from(src_rect.x);
    let first_y = u64::from(src_rect.y);
    // A caller taking rows reads the whole rectangle; the scanout alone
    // reads only what lands inside it.
    let (read_w, read_h) = if rows.is_some() {
        (src_rect.width, src_rect.height)
    } else {
        shown.map_or((src_rect.width, src_rect.height), |rect| (rect.width, rect.height))
    };
    let mut row = alloc::vec![0u8; read_w as usize * 4];
    for y in 0..read_h {
        let at = (first_y + u64::from(y)) * stride + first_x * 4;
        backend.blob_read(src, at, &mut row)?;
        if let Some(out) = rows.as_mut() {
            out.extend_from_slice(&row);
        }
        if let Some(rect) = shown
            && y < rect.height
        {
            let (dst_x, dst_y) = dst.expect("a shown rectangle has a destination");
            backend.scanout_store(dst_x, dst_y + y, &row[..rect.width as usize * 4])?;
        }
    }
    if let Some(rect) = shown {
        backend.scanout_show(rect)?;
    }
    Ok(shown)
}

/// The backing offset of a 2D scanout's row: the scanout is
/// `scanout_width` pixels of four bytes to a row in a backing of
/// `backing_len` bytes; the row starts at pixel (`x`, `y`) and is `len`
/// bytes long, and must end inside its own row and inside the backing.
pub fn scanout_row_offset(
    scanout_width: u32,
    backing_len: usize,
    x: u32,
    y: u32,
    len: usize,
) -> Result<usize> {
    let outside = Err("devgpu: the row is outside the scanout");
    let (Ok(row), Ok(col)) = (usize::try_from(y), usize::try_from(x)) else {
        return outside;
    };
    let stride =
        (scanout_width as usize).checked_mul(4).ok_or("devgpu: scanout stride overflows")?;
    let Some(col_bytes) = col.checked_mul(4) else {
        return outside;
    };
    let Some(offset) = row.checked_mul(stride).and_then(|first| first.checked_add(col_bytes))
    else {
        return outside;
    };
    let Some(row_end) = row.checked_add(1).and_then(|next| next.checked_mul(stride)) else {
        return outside;
    };
    match offset.checked_add(len).filter(|end| *end <= row_end && *end <= backing_len) {
        Some(_) => Ok(offset),
        None => outside,
    }
}

/// Where a transfer of `rect` starts in a 2D scanout's backing — the
/// first byte of its top row — once the rectangle is proved to lie inside
/// the `width`x`height` scanout and its `backing_len` bytes.
pub fn scanout_rect_offset(
    width: u32,
    height: u32,
    backing_len: usize,
    rect: GpuRect,
) -> Result<u64> {
    if rect.width == 0 || rect.height == 0 {
        return Err("devgpu: empty scanout rectangle");
    }
    let (x, y, w, h) =
        (u64::from(rect.x), u64::from(rect.y), u64::from(rect.width), u64::from(rect.height));
    if x + w > u64::from(width) || y + h > u64::from(height) {
        return Err("devgpu: the rectangle is outside the scanout");
    }
    let row_bytes = usize::try_from(w * 4).map_err(|_| "devgpu: the rectangle is too wide")?;
    let last =
        u32::try_from(y + h - 1).map_err(|_| "devgpu: the rectangle is outside the scanout")?;
    let first = scanout_row_offset(width, backing_len, rect.x, rect.y, row_bytes)?;
    scanout_row_offset(width, backing_len, rect.x, last, row_bytes)?;
    Ok(first as u64)
}

/// The exact backing byte range a successful transfer of `rect` covers:
/// from the first byte of its top row to the end of its last row.  The
/// range includes inter-row padding when the rectangle is narrower than
/// the scanout, and ends before any trailing row padding.
pub fn scanout_rect_bytes(
    scanout_width: u32,
    scanout_height: u32,
    backing_len: usize,
    rect: GpuRect,
) -> Result<core::ops::Range<usize>> {
    let first = scanout_rect_offset(scanout_width, scanout_height, backing_len, rect)?;
    let first =
        usize::try_from(first).map_err(|_| "devgpu: the rectangle is outside the scanout")?;
    let stride = (scanout_width as usize)
        .checked_mul(4)
        .ok_or("devgpu: scanout stride overflows")?;
    let row_bytes = (rect.width as usize)
        .checked_mul(4)
        .ok_or("devgpu: the rectangle is too wide")?;
    let rows_between = (rect.height as usize)
        .checked_sub(1)
        .ok_or("devgpu: empty scanout rectangle")?;
    let last = first
        .checked_add(
            rows_between
                .checked_mul(stride)
                .ok_or("devgpu: scanout byte range overflows")?,
        )
        .and_then(|at| at.checked_add(row_bytes))
        .ok_or("devgpu: scanout byte range overflows")?;
    if last > backing_len {
        return Err("devgpu: the rectangle is outside the scanout");
    }
    Ok(first..last)
}

/// The complete in-bounds rectangle of `fb` on a `width` x `height`
/// scanout.  `None` when either dimension clips the frame to zero pixels.
pub fn scanout_frame_rect(
    width: u32,
    height: u32,
    fb: &crate::devdraw::Framebuffer2D,
) -> Option<GpuRect> {
    let w = width.min(fb.width());
    let h = height.min(fb.height());
    (w != 0 && h != 0).then(|| GpuRect::new(0, 0, w, h))
}

/// A complete-frame scanout presentation: the full in-bounds rectangle and
/// the exact byte range (`start..end`, end exclusive) it covers in the
/// scanout backing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanoutFrame {
    pub rect: GpuRect,
    pub bytes: core::ops::Range<usize>,
}

/// Write the complete in-bounds frame to a 2D scanout backing.
///
/// Every presentation is a full-frame replacement: the whole frame, clipped
/// only to the scanout and source dimensions, is converted row by row into
/// B8G8R8A8 bytes (Plan 9's `0xRRGGBBAA` word as B, G, R, A) and handed to
/// `write_row` at the exact backing offset of each row.  Stride padding and
/// rows outside the clipped frame are left untouched.  `dirty` is accepted
/// only as devdraw's scheduling/diagnostic hint and never narrows the write.
/// Returns the full rectangle and presented byte range, or `None` when the
/// frame clips to zero pixels.
pub fn flush_scanout_frame(
    scanout_width: u32,
    scanout_height: u32,
    backing_len: usize,
    fb: &crate::devdraw::Framebuffer2D,
    _dirty: Option<crate::devdraw::Rect>,
    mut write_row: impl FnMut(usize, &[u8]),
) -> Result<Option<ScanoutFrame>> {
    let Some(rect) = scanout_frame_rect(scanout_width, scanout_height, fb) else {
        return Ok(None);
    };
    let bytes = scanout_rect_bytes(scanout_width, scanout_height, backing_len, rect)?;
    let stride = (scanout_width as usize)
        .checked_mul(4)
        .ok_or("devgpu: scanout stride overflows")?;
    let px_width = rect.width as usize;
    let row_len = px_width.checked_mul(4).ok_or("devgpu: the row is too wide")?;
    let fb_width = fb.width() as usize;
    let pixels = fb.pixels();
    let mut row = alloc::vec![0u8; row_len];
    for y in 0..rect.height as usize {
        let offset = bytes
            .start
            .checked_add(y.checked_mul(stride).ok_or("devgpu: scanout byte range overflows")?)
            .ok_or("devgpu: scanout byte range overflows")?;
        if offset
            .checked_add(row_len)
            .is_none_or(|end| end > bytes.end)
        {
            return Err("devgpu: the row is outside the scanout");
        }
        let src_start = y.checked_mul(fb_width).ok_or("devgpu: scanout source overflows")?;
        let src_end =
            src_start.checked_add(px_width).ok_or("devgpu: scanout source overflows")?;
        let src = pixels.get(src_start..src_end).ok_or("devgpu: framebuffer is too small")?;
        for (dst, &pixel) in row.chunks_exact_mut(4).zip(src.iter()) {
            // Plan 9's 0xRRGGBBAA word as B,G,R,A bytes.
            dst.copy_from_slice(&pixel.rotate_right(8).to_le_bytes());
        }
        write_row(offset, &row);
    }
    Ok(Some(ScanoutFrame { rect, bytes }))
}

/// What a blob is for; maps to `blob_mem`/`blob_flags`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobUsage {
    /// Host-mappable coherent staging (`USE_MAPPABLE`) for Venus
    /// command/instance buffers.
    HostMappableStaging,
    /// Shareable device-local render target (`USE_SHAREABLE`).
    DeviceRenderTarget,
    /// A host-visible `VkDeviceMemory` the context's stream allocated,
    /// exported as a blob (`USE_MAPPABLE`): what the stream copies into
    /// and the kernel reads back.
    HostVisibleMemory,
}

impl BlobUsage {
    const fn blob_mem(self) -> u32 {
        VIRTIO_GPU_BLOB_MEM_HOST3D
    }

    const fn blob_flags(self) -> u32 {
        match self {
            BlobUsage::HostMappableStaging | BlobUsage::HostVisibleMemory => {
                VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE
            }
            BlobUsage::DeviceRenderTarget => VIRTIO_GPU_BLOB_FLAG_USE_SHAREABLE,
        }
    }

    /// The `blob_id` the device is asked for, given userland's slot hint.
    /// The Venus host (virglrenderer 1.3.0, `vkr_context_create_resource`)
    /// makes a blob of its own shared memory when `blob_id` is 0 and the
    /// flags are exactly `USE_MAPPABLE`; any other id must name a
    /// `VkDeviceMemory` the context's stream created, or the blob is
    /// refused (measured 2026-12-18: `ERR_UNSPEC`, "Operation not
    /// permitted", for the slot number this used to send).  A staging
    /// blob is the former.  A render target's id, and a host-visible
    /// memory's, is userland's hint, which on that host has to be the
    /// Vulkan object's.
    const fn blob_id(self, slot_hint: u32) -> u64 {
        match self {
            BlobUsage::HostMappableStaging => 0,
            BlobUsage::DeviceRenderTarget | BlobUsage::HostVisibleMemory => slot_hint as u64,
        }
    }
}

/// A kernel-allocated blob, with the metadata userland needs for the
/// five-argument `segattach_fd` (class `gpu-blob-<ctx>-<slot>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlobInfo {
    pub ctx_id: u32,
    pub gpu_res_id: u32,
    pub slot_id: u32,
    pub size: u64,
    pub usage: BlobUsage,
    /// The shared segment userland maps with `segattach "gpu-blob-…"`:
    /// guest pages the kernel allocates — not the blob's host memory.
    /// None when the arch has no ring hooks (host tests) or the blob is
    /// device-local.
    pub segment: Option<crate::attach::SharedId>,
    /// Where the blob sits in the device's host memory aperture: a
    /// host-mappable blob on a device that has an aperture, and only
    /// while it is mapped.  That memory is reached through the kernel's
    /// mapping of the aperture; no user mapping of it exists yet.
    pub map: Option<BlobMap>,
}

impl BlobInfo {
    /// Whether the size is a whole number of pages.
    pub const fn page_aligned(&self) -> bool {
        self.size != 0 && self.size.is_multiple_of(BLOB_ALIGN)
    }

    /// The `segattach_fd` class name userland maps this blob with.
    pub fn segment_class(&self) -> String {
        format!("gpu-blob-{}-{}", self.ctx_id, self.slot_id)
    }
}

/// What [`GpuDevice::blob_map_selftest`] measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlobSelftest {
    /// The size of each blob, in bytes.
    pub blob_bytes: u64,
    /// The device's `map_info` for the first blob.
    pub cache: u32,
    /// The first blob's offset before and after its unmapped interval.
    pub from: u64,
    pub to: u64,
}

/// What [`GpuDevice::readback_selftest`] drew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadbackSelftest {
    /// The image the blob held, in pixels.
    pub image: (u32, u32),
    /// The blob's bytes.
    pub blob_bytes: u64,
    pub draws: [ReadbackDraw; 3],
}

/// One rectangle read back: `src` in the image, and the pixel its top-left
/// one landed on in the scanout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadbackDraw {
    pub src: GpuRect,
    pub dst: (u32, u32),
}

// ---------------------------------------------------------------------------
// Migration state, `state.bin` and the resource remapper
// ---------------------------------------------------------------------------

/// How many controlq barrier polls a freeze performs before giving up.
pub const FENCE_DRAIN_POLLS: usize = 1024;

/// The `#G` context migration lifecycle.
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum GpuCtxMigState {
    Running = 0,
    Freezing = 1,
    Frozen = 2,
}

impl GpuCtxMigState {
    /// The `ctl` status spelling.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Freezing => "freezing",
            Self::Frozen => "frozen",
        }
    }
}

/// The deterministic `old_res_id -> new_res_id` table installed on a
/// destination context.  Unknown ids pass through unchanged, so a
/// non-migrated context pays nothing beyond an empty-map check.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GpuResRemapTable {
    old_to_new: BTreeMap<u32, u32>,
}

impl GpuResRemapTable {
    pub fn new() -> Self {
        Self { old_to_new: BTreeMap::new() }
    }

    /// Install one translation.  Zero is never a valid resource id.
    pub fn insert(&mut self, old_res_id: u32, new_res_id: u32) -> Result<()> {
        if old_res_id == 0 || new_res_id == 0 {
            return Err("devgpu: invalid resource id");
        }
        self.old_to_new.insert(old_res_id, new_res_id);
        Ok(())
    }

    /// Translate a client resource id; absent entries are identity.
    pub fn resolve(&self, client_res_id: u32) -> u32 {
        if self.old_to_new.is_empty() {
            return client_res_id;
        }
        self.old_to_new.get(&client_res_id).copied().unwrap_or(client_res_id)
    }

    pub fn get(&self, old_res_id: u32) -> Option<u32> {
        self.old_to_new.get(&old_res_id).copied()
    }

    pub fn len(&self) -> usize {
        self.old_to_new.len()
    }

    pub fn is_empty(&self) -> bool {
        self.old_to_new.is_empty()
    }

    pub fn clear(&mut self) {
        self.old_to_new.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = (&u32, &u32)> {
        self.old_to_new.iter()
    }
}

/// One resource as it appears in `state.bin`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackedGpuResource {
    pub res_id: u32,
    pub blob_mem_type: u16,
    pub is_blob: bool,
    pub is_host_visible: bool,
    pub byte_size: u64,
    pub blob_id: u64,
    pub wsys_surface_id: u32,
    pub immutable_venti_score: Option<[u8; 32]>,
}

impl TrackedGpuResource {
    /// Render the canonical 64-byte `GpuResourceDesc`.
    pub fn to_wire_desc(&self) -> GpuResourceDesc {
        let mut flags = if self.is_blob { GRES_FLAG_BLOB } else { GRES_FLAG_3D_PIPE };
        if self.is_host_visible {
            flags |= GRES_FLAG_HOST_VISIBLE;
        }
        if self.wsys_surface_id != 0 {
            flags |= GRES_FLAG_RIO_SURFACE;
        }
        let venti_score = match self.immutable_venti_score {
            Some(score) => {
                flags |= GRES_FLAG_VENTI_SCORE;
                score
            }
            None => {
                if self.is_blob {
                    flags |= GRES_FLAG_MUTABLE_VRAM;
                }
                [0u8; 32]
            }
        };
        GpuResourceDesc {
            res_id: self.res_id,
            blob_mem_type: self.blob_mem_type,
            flags,
            byte_size: self.byte_size,
            blob_id: self.blob_id,
            wsys_surface_id: self.wsys_surface_id,
            venti_score,
        }
    }
}

/// Per-context migration tracker: lifecycle, fence watermark, resource
/// descriptors and the destination remap table.
#[derive(Clone, Debug)]
pub struct GpuCtxMigTracker {
    pub state: GpuCtxMigState,
    pub replay_shm_seg_idx: u16,
    pub negotiated_features: u64,
    pub next_fence_id: u64,
    pub resources: BTreeMap<u32, TrackedGpuResource>,
    pub remap: GpuResRemapTable,
}

impl GpuCtxMigTracker {
    pub fn new(negotiated_features: u64) -> Self {
        Self {
            state: GpuCtxMigState::Running,
            replay_shm_seg_idx: 0,
            negotiated_features,
            next_fence_id: 1,
            resources: BTreeMap::new(),
            remap: GpuResRemapTable::new(),
        }
    }

    /// Translate a client resource id through the post-migration table.
    #[inline]
    pub fn resolve_res_id(&self, client_res_id: u32) -> u32 {
        self.remap.resolve(client_res_id)
    }

    /// The tracked descriptor for a client id (resolved through `remap`).
    pub fn resource(&self, client_res_id: u32) -> Option<&TrackedGpuResource> {
        self.resources.get(&self.resolve_res_id(client_res_id))
    }

    /// Mark a blob immutable and backed by the verified Venti score.
    pub fn tag_resource_venti_immutable(
        &mut self,
        client_res_id: u32,
        score: [u8; 32],
    ) -> Result<()> {
        if score == [0u8; 32] {
            return Err("devgpu: venti score must be non-zero");
        }
        let actual_id = self.resolve_res_id(client_res_id);
        let res = self.resources.get_mut(&actual_id).ok_or("devgpu: no such resource")?;
        if !res.is_blob {
            return Err("devgpu: only blob resources can be Venti-tagged");
        }
        res.immutable_venti_score = Some(score);
        Ok(())
    }

    /// Record that the blob backs `rio` window `wsys_surface_id`.
    pub fn bind_wsys_surface(&mut self, client_res_id: u32, wsys_surface_id: u32) -> Result<()> {
        if wsys_surface_id == 0 {
            return Err("devgpu: invalid wsys surface id");
        }
        let actual_id = self.resolve_res_id(client_res_id);
        let res = self.resources.get_mut(&actual_id).ok_or("devgpu: no such resource")?;
        if !res.is_blob {
            return Err("devgpu: only blob resources can back a wsys surface");
        }
        res.wsys_surface_id = wsys_surface_id;
        Ok(())
    }

    /// Enforce write-immutability on Venti-tagged VRAM blobs.
    #[inline]
    pub fn check_blob_writable(&self, client_res_id: u32) -> Result<u32> {
        if self.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let actual_id = self.resolve_res_id(client_res_id);
        let res = self.resources.get(&actual_id).ok_or("devgpu: no such resource")?;
        if res.immutable_venti_score.is_some() {
            return Err("devgpu: venti-backed blob is read-only");
        }
        Ok(actual_id)
    }

    /// Install one destination translation while frozen.  The target must
    /// already be a resource this context owns, so a remap can never name a
    /// host resource from another context.
    pub fn install_remap(&mut self, old_res_id: u32, new_res_id: u32) -> Result<()> {
        if self.state != GpuCtxMigState::Frozen {
            return Err("devgpu: remap requires a frozen context");
        }
        if !self.resources.contains_key(&new_res_id) {
            return Err("devgpu: remap target is not owned by this context");
        }
        self.remap.insert(old_res_id, new_res_id)
    }

    /// Seed the fence counter from `state.bin` without ever going backwards.
    pub fn seed_fence_monotonic(&mut self, incoming_next_fence: u64) -> Result<()> {
        if self.state != GpuCtxMigState::Frozen {
            return Err("devgpu: setfence requires a frozen context");
        }
        if incoming_next_fence == 0 || incoming_next_fence == u64::MAX {
            return Err("devgpu: invalid fence id");
        }
        if incoming_next_fence > self.next_fence_id {
            self.next_fence_id = incoming_next_fence;
        }
        Ok(())
    }

    /// Serialize `state.bin` once the context is frozen.
    pub fn serialize_state_bin(&self, ctx_id: u32) -> Result<Vec<u8>> {
        if self.state != GpuCtxMigState::Frozen {
            return Err("devgpu: state.bin requires a frozen context");
        }
        if self.resources.len() > MAX_GPU_RESOURCES as usize {
            return Err("devgpu: too many resources for state.bin");
        }

        let hdr = GpuStateHeader {
            ctx_id,
            capset_id: VIRTIO_GPU_CAPSET_VENUS,
            virtio_feature_mask: self.negotiated_features,
            next_fence_id: self.next_fence_id,
            resource_count: self.resources.len() as u32,
            replay_shm_seg_idx: self.replay_shm_seg_idx,
        };
        let total_len = GpuStateHeader::LEN + self.resources.len() * GpuResourceDesc::LEN;
        let mut out = alloc::vec![0u8; total_len];
        hdr.encode(&mut out[..GpuStateHeader::LEN])
            .map_err(|_| "devgpu: state.bin header encode failed")?;
        for (index, res) in self.resources.values().enumerate() {
            let desc = res.to_wire_desc();
            let off = GpuStateHeader::LEN + index * GpuResourceDesc::LEN;
            desc.encode(&mut out[off..off + GpuResourceDesc::LEN])
                .map_err(|_| "devgpu: state.bin descriptor encode failed")?;
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// The context state machine
// ---------------------------------------------------------------------------

struct Context {
    id: u32,
    refs: usize,
    owner: crate::devperm::OwnerMeta,
    resources: BTreeMap<u32, BlobInfo>,
    pending: Vec<u8>,
    next_fence: u64,
    last_fence: u64,
    completed_fence: u64,
    blob_replies: VecDeque<Vec<u8>>,
    initialized: bool,
    mig: GpuCtxMigTracker,
}

impl Context {
    fn new(id: u32, negotiated_features: u64, owner: crate::devperm::OwnerMeta) -> Self {
        Self {
            id,
            refs: 1,
            owner,
            resources: BTreeMap::new(),
            pending: Vec::new(),
            next_fence: 1,
            last_fence: 0,
            completed_fence: 0,
            blob_replies: VecDeque::new(),
            initialized: false,
            mig: GpuCtxMigTracker::new(negotiated_features),
        }
    }

    fn owns(&self, resource_id: u32) -> bool {
        self.resources.contains_key(&resource_id)
    }
}

/// The synthetic `#G` device.
pub struct GpuDevice<B: GpuBackend> {
    backend: B,
    features: GpuFeatures,
    capset: CapsetInfo,
    /// Whether the device offers Venus (VIRGL + BLOB + CONTEXT_INIT and
    /// capset 4).  A software `virtio-gpu-pci` offers none: the tree then
    /// serves clone/ctl/fence and refuses Venus-only nodes, and `#i`'s 2D
    /// scanout carries the drawing.
    venus: bool,
    contexts: BTreeMap<u32, Context>,
    next_ctx_id: u32,
    /// The next resource's id: EVEN, from 2.  The device holds one
    /// resource table for every caller, and answers a second resource
    /// under an id it holds `ERR_INVALID_RESOURCE_ID` — on 2026-12-18 the
    /// first blob was numbered 1, the 2D scanout's resource (QEMU
    /// 11.1.2).  The scanouts keep the odd ids (the portable backend's
    /// one is 1, aarch64's step by two); these take the even ones.  Never
    /// reused.
    next_resource_id: u32,
    next_slot_id: u32,
    /// The host memory aperture's allocated ranges: offset → bytes.  The
    /// backend checks each map against the device; this only keeps the
    /// kernel's own blobs apart.
    hostmem_used: BTreeMap<u64, u64>,
}

impl<B: GpuBackend> GpuDevice<B> {
    /// Probe features and the Venus capset, then serve an empty tree.
    pub fn new(mut backend: B) -> Result<Self> {
        let features = negotiate_features(backend.features())?;
        let capset = select_venus_capset(&mut backend)?;
        Ok(Self {
            backend,
            features,
            capset,
            venus: true,
            contexts: BTreeMap::new(),
            next_ctx_id: 1,
            next_resource_id: 2,
            next_slot_id: 1,
            hostmem_used: BTreeMap::new(),
        })
    }

    /// The 2D fallback: accept the device's feature word as offered and
    /// serve the control tree without Venus.  `clone` makes a local
    /// context (no `CTX_CREATE`), `cmd` and `blob` refuse, `ctl` reports
    /// the scanout, and `fence` still answers.
    pub fn new_2d(backend: B) -> Self {
        let features = GpuFeatures::from_raw(backend.features());
        Self {
            backend,
            features,
            capset: CapsetInfo { index: 0, capset_id: 0, max_version: 0, max_size: 0 },
            venus: false,
            contexts: BTreeMap::new(),
            next_ctx_id: 1,
            next_resource_id: 2,
            next_slot_id: 1,
            hostmem_used: BTreeMap::new(),
        }
    }

    /// The device's host memory aperture, in bytes (`None`: no blob can
    /// be made visible to the guest).
    pub fn hostmem_size(&self) -> Option<u64> {
        self.backend.hostmem_size()
    }

    /// The lowest page-aligned offset in the aperture with `len` bytes
    /// free, `None` when it does not fit.
    fn hostmem_alloc(&self, len: u64) -> Option<u64> {
        let total = self.backend.hostmem_size()?;
        let mut at = 0u64;
        for (&offset, &used) in &self.hostmem_used {
            // Ranges are kept sorted by offset: the first gap that fits is
            // the lowest one.
            if offset >= at.saturating_add(len) {
                break;
            }
            at = offset.saturating_add(used);
        }
        (at.is_multiple_of(BLOB_ALIGN) && at.saturating_add(len) <= total).then_some(at)
    }

    pub fn features(&self) -> GpuFeatures {
        self.features
    }

    pub fn venus(&self) -> bool {
        self.venus
    }

    pub fn capset(&self) -> CapsetInfo {
        self.capset
    }

    pub fn context_count(&self) -> usize {
        self.contexts.len()
    }

    pub fn context_ids(&self) -> Vec<u32> {
        self.contexts.keys().copied().collect()
    }

    pub fn owned_resources(&self, ctx_id: u32) -> Option<Vec<u32>> {
        self.contexts.get(&ctx_id).map(|c| c.resources.keys().copied().collect())
    }

    pub fn last_fence(&self, ctx_id: u32) -> Option<u64> {
        self.contexts.get(&ctx_id).map(|c| c.last_fence)
    }

    pub fn completed_fence(&self, ctx_id: u32) -> Option<u64> {
        self.contexts.get(&ctx_id).map(|c| c.completed_fence)
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// The size of the mapped blob `resource_id` when the caller may use
    /// its owning context: devdraw's hook knows a drawn image only by its
    /// resource, never by a context the caller does not own.
    pub fn mapped_blob_len(&self, resource_id: u32) -> Option<u64> {
        self.mapped_blob_len_for(&crate::devperm::Caller::current(), resource_id)
    }

    fn mapped_blob_len_for(
        &self,
        caller: &crate::devperm::Caller,
        resource_id: u32,
    ) -> Option<u64> {
        for ctx in self.contexts.values() {
            let Some(blob) = ctx.resources.get(&resource_id) else { continue };
            if blob.map.is_none() {
                continue;
            }
            if crate::devperm::check_open(caller, &ctx.owner, OREAD, false).is_ok() {
                return Some(blob.size);
            }
        }
        None
    }

    // -- tree ---------------------------------------------------------------

    /// The `#G` root.
    pub fn attach(&self) -> Chan {
        let mut c =
            Chan::new(DEV_GPU, Qid { path: qid_path(0, NODE_ROOT), vers: 0, typ: QTDIR }, 0);
        c.path = Vec::from(&b"#G"[..]);
        c
    }

    /// Walk one component.  Numeric names at the root open an existing
    /// context directory; each context exposes ctl/cmd/blob/fence/state.bin.
    pub fn walk(&self, c: &Chan, name: &[u8]) -> Result<Chan> {
        if c.qid.typ != QTDIR {
            return Err("devgpu: not a directory");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devgpu: walk takes a single name component");
        }
        let (path, typ) = match qid_node(c.qid.path) {
            NODE_ROOT => {
                if name == b"clone" {
                    (qid_path(0, NODE_CLONE), QTFILE)
                } else if name == b"mali" {
                    (qid_path(0, NODE_MALI), QTDIR)
                } else if name == b"npu" {
                    (qid_path(0, NODE_NPU), QTDIR)
                } else {
                    let Some(ctx_id) = parse_dec_u32(name) else {
                        return Err("devgpu: no such file");
                    };
                    if !self.contexts.contains_key(&ctx_id) {
                        return Err("devgpu: no such context");
                    }
                    (qid_path(ctx_id, NODE_CTXDIR), QTDIR)
                }
            }
            NODE_CTXDIR => {
                let ctx_id = qid_ctx(c.qid.path);
                if !self.contexts.contains_key(&ctx_id) {
                    return Err("devgpu: no such context");
                }
                let node = match name {
                    b"ctl" => NODE_CTL,
                    b"cmd" => NODE_CMD,
                    b"blob" => NODE_BLOB,
                    b"fence" => NODE_FENCE,
                    b"state.bin" => NODE_STATE_BIN,
                    _ => return Err("devgpu: no such file"),
                };
                (qid_path(ctx_id, node), QTFILE)
            }
            _ => return Err("devgpu: not a directory"),
        };
        let mut nc = Chan::new(DEV_GPU, Qid { path, vers: 0, typ }, 0);
        nc.path = c.path.clone();
        nc.path.push(b'/');
        nc.path.extend_from_slice(name);
        Ok(nc)
    }

    /// Open a walked chan.  Opening `clone` allocates the context here,
    /// so every later qid in the tree carries its id.
    pub fn open(&mut self, c: &Chan, mode: u32) -> Result<Chan> {
        self.open_ext(c, mode, 0)
    }

    /// Open a walked chan with the `9P2000.aead` extension mask.
    /// `state.bin` is the only node that requires `EXT_OBINARY`.
    pub fn open_ext(&mut self, c: &Chan, mode: u32, ext: u16) -> Result<Chan> {
        let node = qid_node(c.qid.path);
        let access = mode & OMASK;
        if c.qid.typ == QTDIR {
            return if access == OREAD {
                Ok(c.dup())
            } else {
                Err("devgpu: directory is read-only")
            };
        }
        let caller = crate::devperm::Caller::current();
        if node == NODE_CLONE {
            if access != OREAD && access != ORDWR {
                return Err("devgpu: clone opens OREAD or ORDWR");
            }
            crate::devperm::require_capability_when_bound(&caller, "gpu")?;
            let owner = crate::devperm::OwnerMeta::from_caller(&caller, 0o660);
            let ctx_id = self.alloc_context(owner)?;
            if self.venus {
                let packet = encode_ctx_create(ctx_id, "r9-venus", VIRTIO_GPU_CAPSET_VENUS)?;
                if let Err(e) = self.backend.submit_control(&packet) {
                    self.contexts.remove(&ctx_id);
                    return Err(e);
                }
            }
            let mut nc = c.dup();
            nc.qid = Qid { path: qid_path(ctx_id, NODE_CLONE), vers: 0, typ: QTFILE };
            nc.mode = mode;
            return Ok(nc);
        }
        let ctx_id = qid_ctx(c.qid.path);
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        match node {
            NODE_CMD => {
                crate::devperm::check_open(&caller, &ctx.owner, mode, false)?;
                if access != OWRITE && access != ORDWR {
                    return Err("devgpu: cmd opens OWRITE or ORDWR");
                }
            }
            NODE_BLOB | NODE_FENCE | NODE_CTL => {
                crate::devperm::check_open(&caller, &ctx.owner, mode, false)?;
                if access != OREAD && access != ORDWR {
                    return Err("devgpu: file opens OREAD or ORDWR");
                }
            }
            NODE_STATE_BIN => {
                crate::devperm::check_open(&caller, &ctx.owner, mode, true)?;
                if ext & EXT_OBINARY == 0 {
                    return Err("devgpu: state.bin requires EXT_OBINARY");
                }
                if access != OREAD {
                    return Err("devgpu: state.bin opens OREAD");
                }
                if ctx.mig.state != GpuCtxMigState::Frozen {
                    return Err("devgpu: state.bin requires a frozen context");
                }
            }
            _ => return Err("devgpu: not a file"),
        }
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.refs += 1;
        }
        let mut nc = c.dup();
        nc.mode = mode;
        Ok(nc)
    }

    fn alloc_context(&mut self, owner: crate::devperm::OwnerMeta) -> Result<u32> {
        if self.contexts.len() >= MAX_CONTEXTS {
            return Err("devgpu: too many contexts");
        }
        let id = self.next_ctx_id;
        if id > 0x00FF_FFFF {
            return Err("devgpu: context id space exhausted");
        }
        self.next_ctx_id += 1;
        self.contexts.insert(id, Context::new(id, self.features.raw(), owner));
        Ok(id)
    }

    // -- reads --------------------------------------------------------------

    pub fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        let node = qid_node(c.qid.path);
        let ctx_id = qid_ctx(c.qid.path);
        if c.qid.typ == QTDIR {
            let listing = match node {
                NODE_ROOT => {
                    let mut listing = Vec::new();
                    append_stat_record(&mut listing, b"mali", qid_path(0, NODE_MALI), QTDIR)?;
                    append_stat_record(&mut listing, b"npu", qid_path(0, NODE_NPU), QTDIR)?;
                    append_stat_record(&mut listing, b"clone", qid_path(0, NODE_CLONE), QTFILE)?;
                    for id in self.context_ids() {
                        append_stat_record(
                            &mut listing,
                            &dec_name(id),
                            qid_path(id, NODE_CTXDIR),
                            QTDIR,
                        )?;
                    }
                    listing
                }
                NODE_CTXDIR => {
                    if !self.contexts.contains_key(&ctx_id) {
                        return Err("devgpu: no such context");
                    }
                    let mut listing = Vec::new();
                    for (name, child) in [
                        (b"ctl".as_slice(), NODE_CTL),
                        (b"cmd".as_slice(), NODE_CMD),
                        (b"blob".as_slice(), NODE_BLOB),
                        (b"fence".as_slice(), NODE_FENCE),
                        (b"state.bin".as_slice(), NODE_STATE_BIN),
                    ] {
                        append_stat_record(
                            &mut listing,
                            name,
                            qid_path(ctx_id, child),
                            QTFILE,
                        )?;
                    }
                    listing
                }
                _ => return Err("devgpu: file is not readable"),
            };
            let n = read_window(&listing, buf, eff_offset);
            c.offset = eff_offset.saturating_add(n);
            return Ok(n);
        }
        let bytes = match node {
            NODE_CLONE => {
                let Some(_) = self.contexts.get(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
                format_text(ctx_id)
            }
            NODE_CTL => {
                let (id, resources, last, completed, state) = {
                    let Some(ctx) = self.contexts.get(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    (
                        ctx.id,
                        ctx.resources.len(),
                        ctx.last_fence,
                        ctx.completed_fence,
                        ctx.mig.state.label(),
                    )
                };
                let mut s = String::new();
                s.push_str("ctx ");
                push_dec(&mut s, id as u64);
                s.push_str(" resources ");
                push_dec(&mut s, resources as u64);
                s.push_str(" last ");
                push_dec(&mut s, last);
                s.push_str(" completed ");
                push_dec(&mut s, completed);
                s.push_str(" state ");
                s.push_str(state);
                s.push_str(" mode ");
                s.push_str(if self.venus { "venus" } else { "2d" });
                if let Ok(modes) = self.backend.display_info()
                    && let Some(mode) = modes.iter().find(|mode| mode.enabled != 0)
                {
                    s.push_str(" display ");
                    push_dec(&mut s, mode.rect.width as u64);
                    s.push('x');
                    push_dec(&mut s, mode.rect.height as u64);
                }
                s.push('\n');
                s.into_bytes()
            }
            NODE_STATE_BIN => {
                let Some(ctx) = self.contexts.get(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
                ctx.mig.serialize_state_bin(ctx_id)?
            }
            NODE_BLOB => {
                let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
                let Some(reply) = ctx.blob_replies.front() else {
                    return Err("devgpu: no blob reply pending");
                };
                let Ok(start) = usize::try_from(eff_offset) else {
                    ctx.blob_replies.pop_front();
                    c.offset = 0;
                    return Ok(0);
                };
                if start >= reply.len() {
                    ctx.blob_replies.pop_front();
                    c.offset = 0;
                    return Ok(0);
                }
                let n = core::cmp::min(buf.len(), reply.len() - start);
                buf[..n].copy_from_slice(&reply[start..start + n]);
                if start + n == reply.len() {
                    ctx.blob_replies.pop_front();
                    c.offset = 0;
                } else {
                    c.offset = eff_offset.saturating_add(n as u64);
                }
                return Ok(n as u64);
            }
            NODE_FENCE => {
                self.poll_fence(ctx_id)?;
                let Some(ctx) = self.contexts.get(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
                let mut s = String::new();
                push_dec(&mut s, ctx.completed_fence);
                s.push(' ');
                push_dec(&mut s, ctx.last_fence);
                s.push('\n');
                s.into_bytes()
            }
            _ => return Err("devgpu: file is not readable"),
        };
        let Ok(start) = usize::try_from(eff_offset) else {
            return Ok(0);
        };
        if start >= bytes.len() {
            return Ok(0);
        }
        let n = core::cmp::min(buf.len(), bytes.len() - start);
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        c.offset = eff_offset.saturating_add(n as u64);
        Ok(n as u64)
    }

    // -- writes -------------------------------------------------------------

    pub fn write(&mut self, c: &mut Chan, buf: &[u8], _offset: u64) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let ctx_id = qid_ctx(c.qid.path);
        match node {
            NODE_CMD => {
                if !self.venus {
                    return Err("devgpu: cmd requires Venus");
                }
                let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
                if ctx.mig.state != GpuCtxMigState::Running {
                    return Err("devgpu: context frozen");
                }
                validate_submit_payload(buf)?;
                if ctx.pending.len() + buf.len() > MAX_SUBMIT_BYTES {
                    return Err("devgpu: command buffer full");
                }
                ctx.pending.extend_from_slice(buf);
                Ok(buf.len() as u64)
            }
            NODE_CTL => {
                self.ctl_write(ctx_id, buf)?;
                Ok(buf.len() as u64)
            }
            NODE_BLOB => {
                if !self.venus {
                    return Err("devgpu: blob requires Venus");
                }
                self.blob_write(c, ctx_id, buf)?;
                Ok(buf.len() as u64)
            }
            NODE_FENCE => {
                self.fence_write(ctx_id, buf)?;
                // A request (`emit`, `wait <n>`): its answer is the node's
                // next read, from the start — as a blob request's is.  A
                // client reads `completed last` after every one of them
                // through one open file.
                c.offset = 0;
                Ok(buf.len() as u64)
            }
            _ => Err("devgpu: file is not writable"),
        }
    }

    fn ctl_write(&mut self, ctx_id: u32, buf: &[u8]) -> Result<()> {
        let text = core::str::from_utf8(buf).map_err(|_| "devgpu: ctl is not UTF-8 text")?;
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let Some(verb) = words.next() else { continue };
            match verb {
                "init" => {
                    let spec = line.trim_start_matches("init").trim();
                    if spec != "capset=venus" {
                        return Err("devgpu: only capset=venus is supported");
                    }
                    let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    ctx.initialized = true;
                }
                "close" => {}
                "freeze" => {
                    if words.next().is_some() {
                        return Err("devgpu: trailing freeze argument");
                    }
                    self.freeze_context(ctx_id)?;
                }
                "thaw" | "unfreeze" => {
                    if words.next().is_some() {
                        return Err("devgpu: trailing thaw argument");
                    }
                    self.thaw_context(ctx_id)?;
                }
                "tag-venti" | "tagventi" => {
                    let res = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: tag-venti takes a resource id and 64-hex score")?;
                    let hex = words
                        .next()
                        .ok_or("devgpu: tag-venti takes a resource id and 64-hex score")?;
                    if words.next().is_some() {
                        return Err("devgpu: trailing tag-venti argument");
                    }
                    let score =
                        parse_hex_32(hex).ok_or("devgpu: venti score must be 64 hex digits")?;
                    let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    ctx.mig.tag_resource_venti_immutable(res, score)?;
                }
                "bind-wsys" | "bindwsys" => {
                    let res = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: bind-wsys takes a resource id and surface id")?;
                    let surface = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: bind-wsys takes a resource id and surface id")?;
                    if words.next().is_some() {
                        return Err("devgpu: trailing bind-wsys argument");
                    }
                    let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    ctx.mig.bind_wsys_surface(res, surface)?;
                }
                "setfence" => {
                    let next = words
                        .next()
                        .and_then(|w| parse_dec_u64(w.as_bytes()))
                        .ok_or("devgpu: setfence takes a fence id")?;
                    if words.next().is_some() {
                        return Err("devgpu: trailing setfence argument");
                    }
                    let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    ctx.mig.seed_fence_monotonic(next)?;
                    ctx.next_fence = ctx.next_fence.max(ctx.mig.next_fence_id);
                    let watermark = next.saturating_sub(1);
                    ctx.last_fence = ctx.last_fence.max(watermark);
                    ctx.completed_fence = ctx.completed_fence.max(watermark);
                }
                "remap" => {
                    let old = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: remap takes an old and new resource id")?;
                    let new = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: remap takes an old and new resource id")?;
                    if words.next().is_some() {
                        return Err("devgpu: trailing remap argument");
                    }
                    let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    ctx.mig.install_remap(old, new)?;
                }
                "blit" => {
                    let args: Vec<u32> = words
                        .map(|w| parse_dec_u32(w.as_bytes()))
                        .collect::<Option<Vec<_>>>()
                        .ok_or("devgpu: blit takes eight decimal arguments")?;
                    if args.len() != 8 {
                        return Err("devgpu: blit takes eight decimal arguments");
                    }
                    self.host_blit(ctx_id, args)?;
                }
                _ => return Err("devgpu: unknown ctl verb"),
            }
        }
        Ok(())
    }

    /// Freeze a context: gate new submissions, submit a barrier fence that
    /// carries any queued commands, and wait for the backend to retire it.
    pub fn freeze_context(&mut self, ctx_id: u32) -> Result<()> {
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context is not running");
        }
        ctx.mig.state = GpuCtxMigState::Freezing;
        if let Err(e) = self.drain_ctx_fences(ctx_id) {
            if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
                ctx.mig.state = GpuCtxMigState::Running;
            }
            return Err(e);
        }
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        ctx.mig.state = GpuCtxMigState::Frozen;
        Ok(())
    }

    /// Resume normal submissions after a rollback or a completed cutover.
    pub fn thaw_context(&mut self, ctx_id: u32) -> Result<()> {
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        ctx.mig.state = GpuCtxMigState::Running;
        Ok(())
    }

    fn drain_ctx_fences(&mut self, ctx_id: u32) -> Result<()> {
        let (pending, barrier) = {
            let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                return Err("devgpu: no such context");
            };
            let fence = ctx.next_fence;
            let next = fence.checked_add(1).ok_or("devgpu: fence id space exhausted")?;
            let pending = core::mem::take(&mut ctx.pending);
            ctx.next_fence = next;
            ctx.last_fence = fence;
            ctx.mig.next_fence_id = ctx.next_fence;
            (pending, fence)
        };
        let nop = [0u8; 4];
        let payload: &[u8] = if pending.is_empty() { &nop } else { &pending };
        let packet = encode_submit_3d_fence(ctx_id, barrier, payload)?;
        self.backend.submit_control(&packet)?;
        for _ in 0..FENCE_DRAIN_POLLS {
            if self.backend.fence_completed(ctx_id, barrier)? {
                if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
                    ctx.completed_fence = barrier;
                }
                return Ok(());
            }
        }
        Err("devgpu: barrier fence did not retire")
    }

    /// The context's migration tracker (frozen fence watermark, resource
    /// descriptors and remap table).
    pub fn mig_tracker(&self, ctx_id: u32) -> Option<&GpuCtxMigTracker> {
        self.contexts.get(&ctx_id).map(|ctx| &ctx.mig)
    }

    pub fn mig_tracker_mut(&mut self, ctx_id: u32) -> Option<&mut GpuCtxMigTracker> {
        self.contexts.get_mut(&ctx_id).map(|ctx| &mut ctx.mig)
    }

    /// `ctl: blit <blob> <x> <y> <w> <h> <scanout-x> <scanout-y> <stride>`:
    /// the readback of a rectangle of a host-mappable blob the context
    /// owns and has mapped.  A blob that is not mapped, or a rectangle
    /// outside it, is refused before the scanout is touched.
    fn host_blit(&mut self, ctx_id: u32, args: Vec<u32>) -> Result<()> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let src = ctx.mig.resolve_res_id(args[0]);
        let blob_len = match ctx.resources.get(&src) {
            Some(blob) if blob.map.is_some() => blob.size,
            Some(_) => return Err("devgpu: the blob is not mapped"),
            None => return Err("devgpu: resource is not owned by this context"),
        };
        let [_, x, y, width, height, dst_x, dst_y, stride] = args[..] else {
            return Err("devgpu: blit takes eight decimal arguments");
        };
        let src_rect = GpuRect::new(x, y, width, height);
        readback(&mut self.backend, src, src_rect, stride, dst_x, dst_y, blob_len).map(|_| ())
    }

    fn blob_write(&mut self, c: &mut Chan, ctx_id: u32, buf: &[u8]) -> Result<()> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let text = core::str::from_utf8(buf).map_err(|_| "devgpu: blob requests are text")?;
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let Some(verb) = words.next() else { continue };
            match verb {
                "alloc" => {
                    let slot = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: alloc takes a slot id")?;
                    let size = words
                        .next()
                        .and_then(|w| parse_dec_u64(w.as_bytes()))
                        .ok_or("devgpu: alloc takes a size")?;
                    let mode =
                        words.next().ok_or("devgpu: alloc takes mappable, shareable or export")?;
                    let usage = match mode {
                        "mappable" => BlobUsage::HostMappableStaging,
                        "shareable" => BlobUsage::DeviceRenderTarget,
                        "export" => BlobUsage::HostVisibleMemory,
                        _ => return Err("devgpu: unknown blob usage"),
                    };
                    if words.next().is_some() {
                        return Err("devgpu: trailing blob alloc argument");
                    }
                    if self
                        .contexts
                        .get(&ctx_id)
                        .is_some_and(|ctx| ctx.blob_replies.len() >= MAX_RESOURCES_PER_CTX)
                    {
                        return Err("devgpu: blob reply queue full");
                    }
                    let info = self.alloc_blob(ctx_id, size, usage, Some(slot))?;
                    // The opened blob fd names the staging segment, so the
                    // five-argument `segattach "gpu-blob-…"` maps it.
                    c.ring = info.segment;
                    let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    let mut reply = String::new();
                    push_dec(&mut reply, info.gpu_res_id as u64);
                    reply.push(' ');
                    push_dec(&mut reply, info.size);
                    reply.push(' ');
                    push_dec(&mut reply, info.slot_id as u64);
                    reply.push('\n');
                    ctx.blob_replies.push_back(reply.into_bytes());
                }
                "free" => {
                    let resource = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: free takes a resource id")?;
                    if words.next().is_some() {
                        return Err("devgpu: trailing blob free argument");
                    }
                    self.free_blob(ctx_id, resource)?;
                }
                "load" => {
                    // `load <resource> <at> <len>`: `len` bytes of a mapped
                    // blob the context owns, read from the aperture and
                    // queued on this node as they are, for the next read.
                    let resource = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devgpu: load takes a resource id")?;
                    let at = words
                        .next()
                        .and_then(|w| parse_dec_u64(w.as_bytes()))
                        .ok_or("devgpu: load takes an offset")?;
                    let len = words
                        .next()
                        .and_then(|w| parse_dec_u64(w.as_bytes()))
                        .ok_or("devgpu: load takes a length")?;
                    if words.next().is_some() {
                        return Err("devgpu: trailing blob load argument");
                    }
                    if len == 0 || len > MAX_BLOB_LOAD as u64 {
                        return Err("devgpu: load takes a length from 1 to 65536 bytes");
                    }
                    if self
                        .contexts
                        .get(&ctx_id)
                        .is_some_and(|ctx| ctx.blob_replies.len() >= MAX_RESOURCES_PER_CTX)
                    {
                        return Err("devgpu: blob reply queue full");
                    }
                    let mut bytes = alloc::vec![0u8; len as usize];
                    self.blob_load(ctx_id, resource, at, &mut bytes)?;
                    let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    ctx.blob_replies.push_back(bytes);
                }
                _ => return Err("devgpu: unknown blob verb"),
            }
        }
        Ok(())
    }

    fn fence_write(&mut self, ctx_id: u32, buf: &[u8]) -> Result<()> {
        let text = core::str::from_utf8(buf).map_err(|_| "devgpu: fence requests are text")?;
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let Some(verb) = words.next() else { continue };
            match verb {
                "emit" => {
                    let _ = self.emit_fence(ctx_id)?;
                }
                "wait" => {
                    let target = words
                        .next()
                        .and_then(|w| parse_dec_u64(w.as_bytes()))
                        .ok_or("devgpu: wait takes a fence id")?;
                    let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                        return Err("devgpu: no such context");
                    };
                    if target > ctx.last_fence {
                        return Err("devgpu: fence has not been emitted");
                    }
                    self.poll_fence(ctx_id)?;
                }
                _ => return Err("devgpu: unknown fence verb"),
            }
        }
        Ok(())
    }

    // -- blob and fence operations -----------------------------------------

    /// Allocate a kernel resource and submit `RESOURCE_CREATE_BLOB` plus
    /// `CTX_ATTACH_RESOURCE`.  `slot` is userland's naming hint; the
    /// resource id itself is always kernel-assigned.
    pub fn alloc_blob(
        &mut self,
        ctx_id: u32,
        size: u64,
        usage: BlobUsage,
        slot: Option<u32>,
    ) -> Result<BlobInfo> {
        if !self.venus {
            return Err("devgpu: blobs require Venus");
        }
        let size = align_up(size)?;
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        if ctx.resources.len() >= MAX_RESOURCES_PER_CTX {
            return Err("devgpu: too many resources");
        }
        // A host-visible memory is the device's object, which userland
        // learned from the stream: it has no id of the kernel's to take.
        if usage == BlobUsage::HostVisibleMemory && slot.is_none_or(|id| id == 0) {
            return Err("devgpu: an exported memory is named by its object id");
        }
        let resource_id = self.next_resource_id;
        if resource_id == 0 {
            return Err("devgpu: resource id space exhausted");
        }
        self.next_resource_id = resource_id.wrapping_add(2);
        if self.next_resource_id == 0 {
            self.next_resource_id = 2;
        }
        let slot_id = match slot {
            Some(0) | None => {
                let id = self.next_slot_id;
                self.next_slot_id = self.next_slot_id.wrapping_add(1).max(1);
                id
            }
            Some(id) => id,
        };
        let create = encode_resource_create_blob(
            ctx_id,
            resource_id,
            size,
            usage.blob_mem(),
            usage.blob_flags(),
            usage.blob_id(slot_id),
        );
        // A host-mappable blob is made visible through the device's host
        // memory aperture: it takes a range there (the kernel hands ranges
        // out, so two blobs never share one) and the device maps it.  A
        // blob the aperture cannot hold is refused before anything is
        // created.  A host-visible memory takes a range the same way: the
        // device exported it because it is mappable.
        let aperture = match usage {
            BlobUsage::HostMappableStaging | BlobUsage::HostVisibleMemory => Some(
                self.hostmem_alloc(size)
                    .ok_or("devgpu: the host memory aperture is full or absent")?,
            ),
            _ => None,
        };
        self.backend.submit_control(&create)?;
        if let Err(e) = self.backend.submit_control(&encode_ctx_attach_resource(ctx_id, resource_id))
        {
            let _ = self.backend.submit_control(&encode_resource_unref(ctx_id, resource_id));
            return Err(e);
        }
        // The device's answer names the cache type the guest should map with.
        let map = match aperture {
            Some(offset) => match self.backend.map_blob(resource_id, offset, size) {
                Ok(map) => {
                    self.hostmem_used.insert(map.offset, size);
                    Some(map)
                }
                Err(e) => {
                    self.discard_blob(ctx_id, resource_id, None);
                    return Err(e);
                }
            },
            None => None,
        };
        // The blob also gets a shared segment of guest pages for the
        // `segattach_fd` contract.  Those are the kernel's frames, not the
        // blob's host memory: what the device holds is the aperture range.
        let segment = match usage {
            BlobUsage::HostMappableStaging if crate::attach::ring_hooks_registered() => {
                match crate::attach::create_ring() {
                    Ok(seg) => Some(seg),
                    Err(e) => {
                        self.discard_blob(ctx_id, resource_id, map);
                        return Err(e);
                    }
                }
            }
            _ => None,
        };
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            if let Some(seg) = segment {
                crate::attach::release_ring(seg);
            }
            self.discard_blob(ctx_id, resource_id, map);
            return Err("devgpu: no such context");
        };
        ctx.resources.insert(
            resource_id,
            BlobInfo { ctx_id, gpu_res_id: resource_id, slot_id, size, usage, segment, map },
        );
        ctx.mig.resources.insert(
            resource_id,
            TrackedGpuResource {
                res_id: resource_id,
                blob_mem_type: VIRTIO_GPU_BLOB_MEM_HOST3D as u16,
                is_blob: true,
                is_host_visible: usage != BlobUsage::DeviceRenderTarget,
                byte_size: size,
                blob_id: slot_id as u64,
                wsys_surface_id: 0,
                immutable_venti_score: None,
            },
        );
        Ok(BlobInfo { ctx_id, gpu_res_id: resource_id, slot_id, size, usage, segment, map })
    }

    /// Map a host-mappable blob the context owns into the host memory
    /// aperture.  A blob that is mapped already is refused, as the device
    /// refuses a second map of one resource.
    pub fn map_blob(&mut self, ctx_id: u32, resource_id: u32) -> Result<BlobMap> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let resource_id = ctx.mig.resolve_res_id(resource_id);
        let Some(blob) = ctx.resources.get(&resource_id) else {
            return Err("devgpu: resource is not owned by this context");
        };
        if blob.map.is_some() {
            return Err("devgpu: the blob is mapped");
        }
        if !matches!(blob.usage, BlobUsage::HostMappableStaging | BlobUsage::HostVisibleMemory) {
            // It was created without the mappable flag: the device's
            // storage may not be reachable at all.
            return Err("devgpu: the blob was not made host-mappable");
        }
        let offset = self
            .hostmem_alloc(blob.size)
            .ok_or("devgpu: the host memory aperture is full or absent")?;
        let map = self.backend.map_blob(resource_id, offset, blob.size)?;
        self.hostmem_used.insert(map.offset, blob.size);
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if let Some(blob) = ctx.resources.get_mut(&resource_id) {
            blob.map = Some(map);
        }
        Ok(map)
    }

    /// Take a mapped blob out of the aperture; the blob itself stays.
    pub fn unmap_blob(&mut self, ctx_id: u32, resource_id: u32) -> Result<()> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let resource_id = ctx.mig.resolve_res_id(resource_id);
        let Some(blob) = ctx.resources.get(&resource_id) else {
            return Err("devgpu: resource is not owned by this context");
        };
        let Some(map) = blob.map else {
            return Err("devgpu: the blob is not mapped");
        };
        self.backend.unmap_blob(resource_id)?;
        self.hostmem_used.remove(&map.offset);
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if let Some(blob) = ctx.resources.get_mut(&resource_id) {
            blob.map = None;
        }
        Ok(())
    }

    /// Store into a mapped blob, at an offset in the blob.
    pub fn blob_store(
        &mut self,
        ctx_id: u32,
        resource_id: u32,
        at: u64,
        bytes: &[u8],
    ) -> Result<()> {
        self.mapped_blob(ctx_id, resource_id, at, bytes.len() as u64)?;
        self.backend.blob_write(resource_id, at, bytes)
    }

    /// Load from a mapped blob, as [`blob_store`](Self::blob_store) stores.
    pub fn blob_load(
        &mut self,
        ctx_id: u32,
        resource_id: u32,
        at: u64,
        out: &mut [u8],
    ) -> Result<()> {
        self.mapped_blob(ctx_id, resource_id, at, out.len() as u64)?;
        self.backend.blob_read(resource_id, at, out)
    }

    /// The ownership and bounds check both blob reads and writes share.
    fn mapped_blob(&self, ctx_id: u32, resource_id: u32, at: u64, len: u64) -> Result<BlobMap> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        let resource_id = ctx.mig.resolve_res_id(resource_id);
        let Some(blob) = ctx.resources.get(&resource_id) else {
            return Err("devgpu: resource is not owned by this context");
        };
        let Some(map) = blob.map else {
            return Err("devgpu: the blob is not mapped");
        };
        if at > blob.size || len > blob.size - at {
            return Err("devgpu: the store is outside the blob");
        }
        Ok(map)
    }

    /// Prove the aperture end to end: two host-mappable blobs take
    /// different patterns through it; one leaves the aperture and a third
    /// blob takes its range without the pattern; the first is mapped again,
    /// elsewhere, and still holds its pattern.  Everything is freed.
    pub fn blob_map_selftest(&mut self, ctx_id: u32) -> Result<BlobSelftest> {
        if self.backend.hostmem_size().is_none() {
            return Err("devgpu: the device has no host memory aperture");
        }
        const SIZE: u64 = 64 * 1024;
        const PROBE: usize = 256;
        let mut live: Vec<u32> = Vec::new();
        let mut pattern_a = [0u8; PROBE];
        for (i, byte) in pattern_a.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(7) ^ 0xa5;
        }
        let pattern_b: Vec<u8> = pattern_a.iter().map(|byte| !byte).collect();
        let mut seen_a = [0u8; PROBE];
        let mut seen = alloc::vec![0u8; PROBE];
        let mut run = || -> Result<BlobSelftest> {
            let a = self.alloc_blob(ctx_id, SIZE, BlobUsage::HostMappableStaging, None)?;
            live.push(a.gpu_res_id);
            let b = self.alloc_blob(ctx_id, SIZE, BlobUsage::HostMappableStaging, None)?;
            live.push(b.gpu_res_id);
            let (Some(map_a), Some(map_b)) = (a.map, b.map) else {
                return Err("devgpu: the blobs were not mapped");
            };
            if map_a.offset == map_b.offset {
                return Err("devgpu: two blobs mapped at one offset");
            }
            self.blob_store(ctx_id, a.gpu_res_id, 0, &pattern_a)?;
            self.blob_store(ctx_id, b.gpu_res_id, 0, &pattern_b)?;
            seen.fill(0);
            self.blob_load(ctx_id, b.gpu_res_id, 0, &mut seen)?;
            if seen != pattern_b {
                return Err("devgpu: the second blob did not read back");
            }
            self.unmap_blob(ctx_id, a.gpu_res_id)?;
            if self.blob_load(ctx_id, a.gpu_res_id, 0, &mut seen).is_ok() {
                return Err("devgpu: an unmapped blob still answered a load");
            }
            seen.fill(0);
            self.blob_load(ctx_id, b.gpu_res_id, 0, &mut seen)?;
            if seen != pattern_b {
                return Err("devgpu: unmapping one blob disturbed the other");
            }
            let c = self.alloc_blob(ctx_id, SIZE, BlobUsage::HostMappableStaging, None)?;
            live.push(c.gpu_res_id);
            let Some(map_c) = c.map else {
                return Err("devgpu: the third blob was not mapped");
            };
            if map_c.offset != map_a.offset {
                return Err("devgpu: the freed range was not reused");
            }
            seen.fill(0);
            self.blob_load(ctx_id, c.gpu_res_id, 0, &mut seen)?;
            if seen == pattern_a {
                return Err("devgpu: an unmapped blob's bytes stayed in its range");
            }
            let again = self.map_blob(ctx_id, a.gpu_res_id)?;
            if again.offset == map_a.offset {
                return Err("devgpu: the remapped blob took a mapped blob's range");
            }
            seen_a.fill(0);
            self.blob_load(ctx_id, a.gpu_res_id, 0, &mut seen_a)?;
            if seen_a != pattern_a {
                return Err("devgpu: the remapped blob lost its pattern");
            }
            Ok(BlobSelftest {
                blob_bytes: SIZE,
                cache: map_a.cache,
                from: map_a.offset,
                to: again.offset,
            })
        };
        let result = run();
        for resource_id in live {
            let _ = self.free_blob(ctx_id, resource_id);
        }
        result
    }

    /// Prove the readback end to end: one mapped blob holds a 128x128
    /// image of two patterns, and three rectangles of it — the first at
    /// the image's origin, the second off it, the third a strip inside the
    /// second — are each drawn into the scanout and read back from the
    /// scanout's backing.  The patterns stay on the display; the blob is
    /// freed.
    pub fn readback_selftest(&mut self, ctx_id: u32) -> Result<ReadbackSelftest> {
        if !self.venus {
            return Err("devgpu: the readback requires the Venus feature set");
        }
        if self.backend.hostmem_size().is_none() {
            return Err("devgpu: the device has no host memory aperture");
        }
        const SIDE: usize = 128;
        const STRIDE: usize = SIDE * 4;
        const DRAWS: [(GpuRect, (u32, u32)); 3] = [
            (GpuRect::new(0, 0, 64, 64), (16, 16)),
            (GpuRect::new(64, 64, 64, 64), (80, 80)),
            (GpuRect::new(96, 96, 32, 16), (144, 144)),
        ];
        // Two patterns in Plan 9's 0xRRGGBBAA word.  The word's outer
        // bytes are 0xFF, so each is opaque under both scanout formats the
        // arches bind (x86_64 reads the bytes A,B,G,R; aarch64 B,G,R,A).
        // Each carries its coordinate's low nibble in the green byte, the
        // one both formats read as green: A its column, everywhere but the
        // bottom-right quadrant; B its row there, over a high green byte —
        // so the two read as different colours under either format (x86_64
        // A red and B yellow; aarch64 A blue and B cyan).
        let mut image = alloc::vec![0u8; STRIDE * SIDE];
        for y in 0..SIDE {
            for x in 0..SIDE {
                let green =
                    if x >= 64 && y >= 64 { 0xF0 | (y as u32 & 0xF) } else { x as u32 & 0xF };
                let pixel = 0xFF00_00FF | (green << 16);
                let at = y * STRIDE + x * 4;
                image[at..at + 4].copy_from_slice(&pixel.to_le_bytes());
            }
        }
        let blob =
            self.alloc_blob(ctx_id, image.len() as u64, BlobUsage::HostMappableStaging, None)?;
        let drawn = self.readback_selftest_draw(ctx_id, blob.gpu_res_id, &image, STRIDE, &DRAWS);
        let _ = self.free_blob(ctx_id, blob.gpu_res_id);
        drawn.map(|draws| ReadbackSelftest {
            image: (SIDE as u32, SIDE as u32),
            blob_bytes: image.len() as u64,
            draws,
        })
    }

    /// The selftest's draws through [`readback`], each read back from the
    /// scanout with [`GpuBackend::scanout_load`] and compared with the image.
    fn readback_selftest_draw(
        &mut self,
        ctx_id: u32,
        resource_id: u32,
        image: &[u8],
        stride: usize,
        draws: &[(GpuRect, (u32, u32)); 3],
    ) -> Result<[ReadbackDraw; 3]> {
        if self.mapped_blob(ctx_id, resource_id, 0, image.len() as u64).is_err() {
            return Err("devgpu: the blob was not mapped");
        }
        self.blob_store(ctx_id, resource_id, 0, image)?;
        let mut seen = [0u8; 64 * 4];
        let mut out = [ReadbackDraw { src: draws[0].0, dst: draws[0].1 }; 3];
        for (out, &(src, dst)) in out.iter_mut().zip(draws) {
            let Some(shown) = readback(
                &mut self.backend,
                resource_id,
                src,
                stride as u32,
                dst.0,
                dst.1,
                image.len() as u64,
            )?
            else {
                return Err("devgpu: the scanout is too small for the readback selftest");
            };
            // What the clip left of the source rectangle: its top-left part.
            let (x, y) = (src.x, src.y);
            for row in 0..shown.height {
                let line = &mut seen[..shown.width as usize * 4];
                self.backend.scanout_load(shown.x, shown.y + row, line)?;
                let at = (y + row) as usize * stride + x as usize * 4;
                if line != &image[at..at + line.len()] {
                    return Err("devgpu: the scanout did not take the readback's pattern");
                }
            }
            *out = ReadbackDraw {
                src: GpuRect::new(x, y, shown.width, shown.height),
                dst: (shown.x, shown.y),
            };
        }
        Ok(out)
    }

    /// Take back a blob the device is not to keep (a failed alloc's
    /// rollback, or a closing context's): a mapped one leaves the aperture
    /// first, then the resource is detached and unref'd.  Nothing here can
    /// be reported, so nothing is; the backend keeps the record of a blob
    /// the device did not confirm unmapped, and so refuses that range
    /// until it is sure.
    fn discard_blob(&mut self, ctx_id: u32, resource_id: u32, map: Option<BlobMap>) {
        if map.is_some() {
            let _ = self.backend.unmap_blob(resource_id);
        }
        let _ = self.backend.submit_control(&encode_ctx_detach_resource(ctx_id, resource_id));
        let _ = self.backend.submit_control(&encode_resource_unref(ctx_id, resource_id));
    }

    /// Release a resource; the context must own it.  A mapped blob leaves
    /// the aperture first.
    pub fn free_blob(&mut self, ctx_id: u32, resource_id: u32) -> Result<()> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let resource_id = ctx.mig.resolve_res_id(resource_id);
        if !ctx.owns(resource_id) {
            return Err("devgpu: resource is not owned by this context");
        }
        // A mapped blob leaves the aperture first: the device's answer
        // releases the range at once, so a later failure below leaves an
        // unmapped blob, not a mapped one the kernel cannot map again.
        let map = ctx.resources.get(&resource_id).and_then(|blob| blob.map);
        if let Some(map) = map {
            self.backend.unmap_blob(resource_id)?;
            self.hostmem_used.remove(&map.offset);
            if let Some(blob) =
                self.contexts.get_mut(&ctx_id).and_then(|ctx| ctx.resources.get_mut(&resource_id))
            {
                blob.map = None;
            }
        }
        self.backend.submit_control(&encode_ctx_detach_resource(ctx_id, resource_id))?;
        self.backend.submit_control(&encode_resource_unref(ctx_id, resource_id))?;
        let segment = if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.resources.remove(&resource_id).and_then(|blob| blob.segment)
        } else {
            None
        };
        if let Some(segment) = segment {
            // A live mapping keeps the segment; the release is a no-op
            // until the last holder's segdetach.
            crate::attach::release_ring(segment);
        }
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.mig.resources.remove(&resource_id);
        }
        Ok(())
    }

    /// Submit Venus bytes with an explicit resource ownership check.  This
    /// is the isolation gate the host tests pin: context A cannot name a
    /// resource context B owns.
    pub fn submit_for_resource(
        &mut self,
        ctx_id: u32,
        resource_id: u32,
        cmds: &[u8],
    ) -> Result<u64> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let resource_id = ctx.mig.resolve_res_id(resource_id);
        if !ctx.owns(resource_id) {
            return Err("devgpu: resource is not owned by this context");
        }
        self.submit_3d(ctx_id, cmds)
    }

    /// Wrap one Venus stream in a kernel-stamped `SUBMIT_3D`.
    pub fn submit_3d(&mut self, ctx_id: u32, cmds: &[u8]) -> Result<u64> {
        if !self.venus {
            return Err("devgpu: Venus submission requires the Venus feature set");
        }
        validate_submit_payload(cmds)?;
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let fence_id = ctx.next_fence;
        let next = fence_id.checked_add(1).ok_or("devgpu: fence id space exhausted")?;
        ctx.next_fence = next;
        ctx.last_fence = fence_id;
        ctx.mig.next_fence_id = ctx.next_fence;
        let packet = encode_submit_3d(ctx_id, fence_id, cmds)?;
        self.backend.submit_control(&packet)?;
        self.poll_fence(ctx_id)?;
        Ok(fence_id)
    }

    fn emit_fence(&mut self, ctx_id: u32) -> Result<u64> {
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if ctx.mig.state != GpuCtxMigState::Running {
            return Err("devgpu: context frozen");
        }
        let fence_id = ctx.next_fence;
        let next = fence_id.checked_add(1).ok_or("devgpu: fence id space exhausted")?;
        let pending = core::mem::take(&mut ctx.pending);
        ctx.next_fence = next;
        ctx.last_fence = fence_id;
        ctx.mig.next_fence_id = ctx.next_fence;
        if !pending.is_empty() {
            let packet = encode_submit_3d(ctx_id, fence_id, &pending)?;
            self.backend.submit_control(&packet)?;
        }
        self.poll_fence(ctx_id)?;
        Ok(fence_id)
    }

    fn poll_fence(&mut self, ctx_id: u32) -> Result<()> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        let last = ctx.last_fence;
        if last == 0 || ctx.completed_fence >= last {
            return Ok(());
        }
        if self.backend.fence_completed(ctx_id, last)?
            && let Some(ctx) = self.contexts.get_mut(&ctx_id)
        {
            ctx.completed_fence = last;
        }
        Ok(())
    }

    // -- close --------------------------------------------------------------

    /// Close one open reference.  The last close unrefs every owned
    /// resource and emits `CTX_DESTROY`.
    pub fn close(&mut self, c: &Chan) {
        let node = qid_node(c.qid.path);
        let ctx_id = qid_ctx(c.qid.path);
        if !matches!(
            node,
            NODE_CLONE | NODE_CTL | NODE_CMD | NODE_BLOB | NODE_FENCE | NODE_STATE_BIN
        ) {
            return;
        }
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return;
        };
        ctx.refs = ctx.refs.saturating_sub(1);
        if ctx.refs != 0 {
            return;
        }
        self.teardown_context(ctx_id);
    }

    /// Close a context by id (the kernel's `close` path in tests).
    pub fn close_context(&mut self, ctx_id: u32) {
        self.teardown_context(ctx_id);
    }

    fn teardown_context(&mut self, ctx_id: u32) {
        let Some(ctx) = self.contexts.remove(&ctx_id) else {
            return;
        };
        for (resource_id, blob) in ctx.resources {
            if self.venus {
                self.discard_blob(ctx_id, resource_id, blob.map);
            }
            if let Some(segment) = blob.segment {
                crate::attach::release_ring(segment);
            }
        }
        if self.venus {
            let _ = self.backend.submit_control(&encode_ctx_destroy(ctx_id));
        }
    }

    /// Bump the context's open count for a dup'd chan (the arch-side
    /// `ref_open` hook; `open` already took one).
    pub fn ref_open(&mut self, path: u64) {
        let node = qid_node(path);
        if matches!(
            node,
            NODE_CLONE | NODE_CTL | NODE_CMD | NODE_BLOB | NODE_FENCE | NODE_STATE_BIN
        ) && let Some(ctx) = self.contexts.get_mut(&qid_ctx(path))
        {
            ctx.refs += 1;
        }
    }

    /// The shared segment backing the blob with this slot id in `ctx_id`
    /// (the `gpu-blob-<ctx>-<slot>` segattach class's lookup).
    pub fn blob_segment(&self, ctx_id: u32, slot_id: u32) -> Option<crate::attach::SharedId> {
        self.contexts
            .get(&ctx_id)?
            .resources
            .values()
            .find(|blob| blob.slot_id == slot_id)
            .and_then(|blob| blob.segment)
    }

    /// The stat(5) record for one node.
    pub fn stat(&self, c: &Chan, sb: &mut [u8]) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let dir = c.qid.typ == QTDIR;
        let name: &[u8] = match node {
            NODE_ROOT => b"#G",
            NODE_CLONE => b"clone",
            NODE_CTXDIR => b".",
            NODE_CTL => b"ctl",
            NODE_CMD => b"cmd",
            NODE_BLOB => b"blob",
            NODE_FENCE => b"fence",
            NODE_STATE_BIN => b"state.bin",
            NODE_MALI => b"mali",
            NODE_NPU => b"npu",
            _ => return Err("devgpu: stat of unknown file"),
        };
        let need = 41 + (2 + name.len()) + 3 * (2 + 6);
        if sb.len() < need {
            return Err("devgpu: stat buffer too small");
        }
        let mode = if dir { 0x8000_0000 | 0o555 } else { 0o666 };
        let mut w = crate::dat::StatWriter::new(sb);
        w.u16(0);
        w.u32(DEV_GPU as u32);
        w.u8(if dir { QTDIR } else { QTFILE });
        w.u32(c.qid.vers);
        w.u64(c.qid.path);
        w.u32(mode);
        w.u32(0);
        w.u32(0);
        w.u64(0);
        w.string(name);
        w.string(b"glenda");
        w.string(b"glenda");
        w.string(b"glenda");
        Ok(w.finish())
    }
}

/// Reject a userland command payload that cannot be a bounded Venus
/// submission.  The bytes are opaque to the kernel — a stream may even
/// begin with a word that also names a VirtIO command — but the kernel
/// always wraps them in its own header, so no payload can replace one.
pub fn validate_submit_payload(bytes: &[u8]) -> Result<()> {
    if bytes.is_empty() {
        return Err("devgpu: empty submission");
    }
    if bytes.len() > MAX_SUBMIT_BYTES {
        return Err("devgpu: submission too large");
    }
    if !bytes.len().is_multiple_of(4) {
        return Err("devgpu: submission is not 4-byte aligned");
    }
    Ok(())
}

fn align_up(size: u64) -> Result<u64> {
    if size == 0 || size > MAX_BLOB_BYTES {
        return Err("devgpu: blob size out of range");
    }
    let aligned =
        size.checked_add(BLOB_ALIGN - 1).ok_or("devgpu: blob size overflow")? & !(BLOB_ALIGN - 1);
    if aligned > MAX_BLOB_BYTES {
        return Err("devgpu: blob size out of range");
    }
    Ok(aligned)
}

fn format_text(value: u32) -> Vec<u8> {
    let mut s = String::new();
    push_dec(&mut s, value as u64);
    s.push('\n');
    s.into_bytes()
}

pub(crate) fn push_dec(s: &mut String, mut value: u64) {
    let mut digits = [0u8; 20];
    let mut n = 0;
    loop {
        digits[n] = b'0' + (value % 10) as u8;
        n += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while n > 0 {
        n -= 1;
        s.push(digits[n] as char);
    }
}

pub(crate) fn parse_dec_u32(bytes: &[u8]) -> Option<u32> {
    parse_dec_u64(bytes).and_then(|v| u32::try_from(v).ok())
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_hex_32(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = (hex_nibble(bytes[index * 2])? << 4) | hex_nibble(bytes[index * 2 + 1])?;
    }
    Some(out)
}

pub(crate) fn parse_dec_u64(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    Some(value)
}

pub(crate) fn write_stat_record(
    sb: &mut [u8],
    name: &[u8],
    path: u64,
    typ: u8,
    mode: u32,
    vers: u32,
) -> Result<u64> {
    let need = 41 + (2 + name.len()) + 3 * (2 + 6);
    if sb.len() < need {
        return Err("devgpu: stat buffer too small");
    }
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0);
    w.u32(DEV_GPU as u32);
    w.u8(typ);
    w.u32(vers);
    w.u64(path);
    w.u32(mode);
    w.u32(0);
    w.u32(0);
    w.u64(0);
    w.string(name);
    w.string(b"glenda");
    w.string(b"glenda");
    w.string(b"glenda");
    Ok(w.finish())
}

pub(crate) fn append_stat_record(
    listing: &mut Vec<u8>,
    name: &[u8],
    path: u64,
    typ: u8,
) -> Result<()> {
    let mode = if typ == QTDIR { 0x8000_0000 | 0o555 } else { 0o666 };
    let need = 41 + (2 + name.len()) + 3 * (2 + 6);
    let start = listing.len();
    listing.resize(start + need, 0);
    write_stat_record(&mut listing[start..], name, path, typ, mode, 0)?;
    Ok(())
}

pub(crate) fn read_window(bytes: &[u8], buf: &mut [u8], eff_offset: u64) -> u64 {
    let Ok(start) = usize::try_from(eff_offset) else {
        return 0;
    };
    if start >= bytes.len() {
        return 0;
    }
    let n = core::cmp::min(buf.len(), bytes.len() - start);
    buf[..n].copy_from_slice(&bytes[start..start + n]);
    n as u64
}

fn dec_name(value: u32) -> Vec<u8> {
    format!("{value}").into_bytes()
}

fn is_mali_node(node: u8) -> bool {
    matches!(
        node,
        NODE_MALI
            | NODE_MALI_CLONE
            | NODE_MALI_DISPLAY
            | NODE_MALI_DISPLAY_MODE
            | NODE_MALI_DISPLAY_EDID
            | NODE_MALI_DISPLAY_PRESENT
            | NODE_MALI_DISPLAY_DAMAGE
            | NODE_MALI_DISPLAY_RELEASE
            | NODE_MALI_CTXDIR
            | NODE_MALI_CTL
            | NODE_MALI_CMD
            | NODE_MALI_BLOB
            | NODE_MALI_FENCE
            | NODE_MALI_STATS
    )
}

fn is_npu_node(node: u8) -> bool {
    matches!(
        node,
        NODE_NPU
            | NODE_NPU_CLONE
            | NODE_NPU_CTXDIR
            | NODE_NPU_CTL
            | NODE_NPU_INFO
            | NODE_NPU_MODEL
            | NODE_NPU_TENSOR
            | NODE_NPU_SUBMIT
            | NODE_NPU_FENCE
            | NODE_NPU_STATS
    )
}

// ---------------------------------------------------------------------------
// The live device: namec's `#G` arms and the devdraw scanout bridge.
// ---------------------------------------------------------------------------

/// The live backend object, type-erased so the portable device core owns
/// it while the arch's VirtIO seams stay on the other side of
/// [`GpuBackend`].
type LiveBackend = alloc::boxed::Box<dyn GpuBackend>;

static LIVE_GPU: Lock<Option<GpuDevice<LiveBackend>>> = Lock::new("devgpu", None);
/// Context bumps from under the fd-group lock: LIVE_GPU is held across
/// backend round trips, so they are queued, not taken under it.
static DEFERRED_REFS: crate::fdgrp::RefQueue = crate::fdgrp::RefQueue::new("gpurefs");

/// Publish the arch's bound backend as the live `#G` (and `#i` scanout)
/// device.  Boot context, once; a second publication is a boot bug.
pub fn publish_live(backend: LiveBackend) -> Result<()> {
    let venus = GpuFeatures::from_raw(backend.features()).venus();
    let device = if venus { GpuDevice::new(backend)? } else { GpuDevice::new_2d(backend) };
    let size = device.backend().scanout_size();
    let resource = device.backend().scanout_resource();
    let venus = device.venus();
    let node = LockNode::new();
    {
        let mut guard = LIVE_GPU.lock(&node);
        if guard.is_some() {
            return Err("devgpu: live backend published twice");
        }
        *guard = Some(device);
    }
    if let Some((width, height)) = size {
        crate::devdraw::publish_screen(width, height, resource);
    }
    if resource.is_some() {
        crate::devdraw::set_scanout_hook(scanout_hook);
    }
    let host_blit = venus && live_bound_host_blit();
    if host_blit {
        crate::devdraw::install_host_blit(alloc::boxed::Box::new(LiveHostBlit));
    }
    Ok(())
}

/// Whether the live backend's host blit is supported.
fn live_bound_host_blit() -> bool {
    let node = LockNode::new();
    let guard = LIVE_GPU.lock(&node);
    guard.as_ref().is_some_and(|device| device.backend().supports_host_blit())
}

/// Whether a live backend is published.
pub fn live_bound() -> bool {
    let node = LockNode::new();
    LIVE_GPU.lock(&node).is_some()
}

fn live_device<R>(f: impl FnOnce(&mut GpuDevice<LiveBackend>) -> Result<R>) -> Result<R> {
    let node = LockNode::new();
    let mut guard = LIVE_GPU.lock(&node);
    let Some(device) = guard.as_mut() else {
        return Err("devgpu: no GPU bound (#G)");
    };
    DEFERRED_REFS.apply(|path| device.ref_open(path));
    f(device)
}

/// Retire and replace a changed host scanout before notifying draw clients.
/// The GPU lock is released before taking the draw lock (the flush path's
/// lock order is draw then GPU).
pub fn poll_resize() -> Result<bool> {
    let resized = live_device(|device| device.backend_mut().resize_scanout(false))?;
    let Some((width, height, resource)) = resized else {
        return Ok(false);
    };
    crate::devdraw::resize_live_screen(width, height, resource);
    Ok(true)
}

/// Whether a live VirtIO `#G` backend is published.
fn live_gpu_bound() -> bool {
    let node = LockNode::new();
    LIVE_GPU.lock(&node).is_some()
}

fn root_listing() -> Result<Vec<u8>> {
    let mut listing = Vec::new();
    append_stat_record(&mut listing, b"mali", qid_path(0, NODE_MALI), QTDIR)?;
    append_stat_record(&mut listing, b"npu", qid_path(0, NODE_NPU), QTDIR)?;
    if native_v3d_bound() {
        append_stat_record(&mut listing, b"v3d", qid_path(0, NODE_V3D), QTDIR)?;
    }
    if live_gpu_bound() {
        let ids = live_device(|device| Ok(device.context_ids()))?;
        append_stat_record(&mut listing, b"clone", qid_path(0, NODE_CLONE), QTFILE)?;
        for id in ids {
            append_stat_record(&mut listing, &dec_name(id), qid_path(id, NODE_CTXDIR), QTDIR)?;
        }
    }
    Ok(listing)
}

/// `#G`'s attach (namec's registry arm).  The scaffolding root exists even
/// when no accelerator backend is bound; `clone`/contexts appear only with
/// the live Venus backend and `v3d` only with the native V3D backend.
pub fn attach() -> Result<Chan> {
    if live_gpu_bound() {
        live_device(|device| Ok(device.attach()))
    } else {
        Ok(native_root_chan())
    }
}

/// One walk component.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    let node = qid_node(c.qid.path);
    if is_native_node(node) {
        return native_walk(c, name);
    }
    if is_mali_node(node) {
        return mali_device(|device| device.walk(c, name));
    }
    if is_npu_node(node) {
        return crate::devnpu::walk(c, name);
    }
    if node == NODE_ROOT {
        if c.qid.typ != QTDIR {
            return Err("devgpu: not a directory");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devgpu: walk takes a single name component");
        }
        if name == b"mali" {
            return Ok(child_chan(c, name, qid_path(0, NODE_MALI), QTDIR));
        }
        if name == b"npu" {
            return Ok(child_chan(c, name, qid_path(0, NODE_NPU), QTDIR));
        }
        if name == b"v3d" && native_v3d_bound() {
            return Ok(child_chan(c, name, qid_path(0, NODE_V3D), QTDIR));
        }
    }
    if !live_gpu_bound() {
        return Err("devgpu: no such file");
    }
    live_device(|device| device.walk(c, name))
}

/// Open a walked node.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let node = qid_node(c.qid.path);
    if is_native_node(node) {
        return native_open(c, mode);
    }
    if is_mali_node(node) {
        return mali_device(|device| device.open(c, mode));
    }
    if is_npu_node(node) {
        return crate::devnpu::open(c, mode);
    }
    if node == NODE_ROOT {
        return if mode & OMASK == OREAD {
            Ok(c.dup())
        } else {
            Err("devgpu: directory is read-only")
        };
    }
    if !live_gpu_bound() {
        return Err("devgpu: no GPU bound (#G)");
    }
    live_device(|device| device.open(c, mode))
}

/// Read a node at an offset.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    let node = qid_node(c.qid.path);
    if is_native_node(node) {
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        if node == NODE_V3D_CTL {
            return native_live(|live| {
                let Some(reply) = live.replies.front() else {
                    return Err("devgpu: no v3d reply pending");
                };
                let start = usize::try_from(eff_offset).unwrap_or(usize::MAX);
                if start >= reply.len() {
                    live.replies.pop_front();
                    c.offset = 0;
                    return Ok(0);
                }
                let n = core::cmp::min(buf.len(), reply.len() - start);
                buf[..n].copy_from_slice(&reply[start..start + n]);
                if start + n == reply.len() {
                    live.replies.pop_front();
                    c.offset = 0;
                } else {
                    c.offset = eff_offset.saturating_add(n as u64);
                }
                Ok(n as u64)
            });
        }
        let bytes = native_live(|live| native_read(live, node, buf))?;
        let start = match usize::try_from(eff_offset) {
            Ok(v) => v,
            Err(_) => return Ok(0),
        };
        if start >= bytes.len() {
            return Ok(0);
        }
        let n = core::cmp::min(buf.len(), bytes.len() - start);
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        c.offset = eff_offset.saturating_add(n as u64);
        return Ok(n as u64);
    }
    if is_mali_node(node) {
        return mali_device(|device| device.read(c, buf, offset));
    }
    if is_npu_node(node) {
        return crate::devnpu::read(c, buf, offset);
    }
    if node == NODE_ROOT {
        if c.qid.typ != QTDIR {
            return Err("devgpu: file is not readable");
        }
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        let listing = root_listing()?;
        let n = read_window(&listing, buf, eff_offset);
        c.offset = eff_offset.saturating_add(n);
        return Ok(n);
    }
    let _ = poll_resize();
    live_device(|device| device.read(c, buf, offset))
}

/// Write a node at an offset.
pub fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    let node = qid_node(c.qid.path);
    if is_native_node(node) {
        match node {
            NODE_V3D_CTL => native_live(|live| native_ctl_write(live, buf))?,
            NODE_V3D_FENCE => {
                native_fence_write(buf)?;
                c.offset = 0;
            }
            _ => return Err("devgpu: file is not writable"),
        }
        return Ok(buf.len() as u64);
    }
    if is_mali_node(node) {
        return mali_device(|device| device.write(c, buf, offset));
    }
    if is_npu_node(node) {
        return crate::devnpu::write(c, buf, offset);
    }
    if node == NODE_ROOT {
        return Err("devgpu: file is not writable");
    }
    let _ = poll_resize();
    live_device(|device| device.write(c, buf, offset))
}

/// Close one open reference.
pub fn close(c: &Chan) {
    let node = qid_node(c.qid.path);
    if is_native_node(node) || node == NODE_ROOT {
        return;
    }
    if is_mali_node(node) {
        let _ = mali_device(|device| {
            device.close(c);
            Ok(())
        });
        return;
    }
    if is_npu_node(node) {
        crate::devnpu::close(c);
        return;
    }
    if !live_gpu_bound() {
        return;
    }
    let _ = live_device(|device| {
        device.close(c);
        Ok(())
    });
}

/// Bump a context's open count for a dup'd chan or an fd op's hold
/// (queued: both run under the fd-group spin lock).
pub fn ref_open(path: u64) {
    let node = qid_node(path);
    if is_native_node(node) {
        return;
    }
    if is_mali_node(node) {
        DEFERRED_MALI_REFS.push(path);
        return;
    }
    if is_npu_node(node) {
        crate::devnpu::ref_open(path);
        return;
    }
    DEFERRED_REFS.push(path);
}

/// Stat a node.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    let node = qid_node(c.qid.path);
    if is_mali_node(node) {
        return mali_device(|device| device.stat(c, sb));
    }
    if is_npu_node(node) {
        return crate::devnpu::stat(c, sb);
    }
    if is_native_node(node) || node == NODE_ROOT {
        let dir = c.qid.typ == QTDIR;
        let name: &[u8] = match node {
            NODE_ROOT => b"#G",
            NODE_V3D => b"v3d",
            NODE_V3D_CTL => b"ctl",
            NODE_V3D_INFO => b"info",
            NODE_V3D_FENCE => b"fence",
            NODE_V3D_STATS => b"stats",
            _ => return Err("devgpu: stat of unknown file"),
        };
        let mode = if dir { 0x8000_0000 | 0o555 } else { 0o666 };
        let typ = if dir { QTDIR } else { QTFILE };
        return write_stat_record(sb, name, c.qid.path, typ, mode, c.qid.vers);
    }
    live_device(|device| device.stat(c, sb))
}

/// The staging segment behind one `gpu-blob-<ctx>-<slot>` class name.
pub fn blob_segment(ctx_id: u32, slot_id: u32) -> Option<crate::attach::SharedId> {
    let node = LockNode::new();
    let guard = LIVE_GPU.lock(&node);
    guard.as_ref()?.blob_segment(ctx_id, slot_id)
}

/// `#i`'s flush hook: copy the client's complete framebuffer to the 2D
/// scanout.  `dirty` is passed along as a scheduling/diagnostic hint only.
fn scanout_hook(
    fb: &crate::devdraw::Framebuffer2D,
    dirty: Option<crate::devdraw::Rect>,
) -> Result<()> {
    live_device(|device| device.backend_mut().scanout_flush_rect(fb, dirty))
}

/// devdraw's hook: the readback of the drawn source through the live
/// backend.  The source image is the blob — its top-left pixel at offset
/// 0, `src_stride` bytes to a row — and the copy's rows go back to
/// devdraw, which puts them into its destination image.  When that
/// destination carries the scanout's resource (a client's screen) they
/// are laid into the scanout here as well; what is read back then stays
/// shown, because the flush that follows sends the image's pixels — the
/// same ones now — for the rectangle.
struct LiveHostBlit;

fn host_blit_inner<B: GpuBackend>(
    device: &mut GpuDevice<B>,
    caller: &crate::devperm::Caller,
    cmd: &crate::devdraw::BlitCmd,
    rows: &mut alloc::vec::Vec<u8>,
) -> Result<()> {
    // The clipped rectangle, in the image's own coordinates.
    let inside = |at: i32, origin: i32| {
        u32::try_from(i64::from(at) - i64::from(origin))
            .map_err(|_| "devgpu: the rectangle is outside the image")
    };
    let src = GpuRect::new(
        inside(cmd.src_rect.min.x, cmd.src_origin.x)?,
        inside(cmd.src_rect.min.y, cmd.src_origin.y)?,
        cmd.src_rect.dx().unsigned_abs(),
        cmd.src_rect.dy().unsigned_abs(),
    );
    // A destination that is a host resource is a place in the scanout; an
    // image with none is not the scanout — its rows go back to devdraw only,
    // and the 2D scanout is left alone.
    let dst = match cmd.dst_res {
        0 => None,
        _ => {
            let dst = |at: i32| {
                u32::try_from(at).map_err(|_| "devgpu: the destination is outside the scanout")
            };
            Some((dst(cmd.dst_point.x)?, dst(cmd.dst_point.y)?))
        }
    };
    if cmd.dst_res != 0 && device.backend().scanout_resource() != Some(cmd.dst_res) {
        return Err("devgpu: the readback's destination is the scanout resource");
    }
    let Some(blob_len) = device.mapped_blob_len_for(caller, cmd.src_res) else {
        return Err("devgpu: the drawn image is not a mapped blob");
    };
    readback_rows(
        device.backend_mut(),
        cmd.src_res,
        src,
        cmd.src_stride,
        dst,
        blob_len,
        Some(rows),
    )
    .map(|_| ())
}

#[cfg(any(test, feature = "test-support"))]
pub fn host_blit_for_test<B: GpuBackend>(
    device: &mut GpuDevice<B>,
    cmd: &crate::devdraw::BlitCmd,
    rows: &mut alloc::vec::Vec<u8>,
) -> Result<()> {
    let caller = crate::devperm::Caller::current();
    host_blit_inner(device, &caller, cmd, rows)
}

impl crate::devdraw::HostBlit for LiveHostBlit {
    fn blit(
        &mut self,
        cmd: &crate::devdraw::BlitCmd,
        rows: &mut alloc::vec::Vec<u8>,
    ) -> Result<()> {
        let caller = crate::devperm::Caller::current();
        live_device(|device| host_blit_inner(device, &caller, cmd, rows))
    }

    fn blob_len(&self, res: u32) -> Option<u64> {
        live_device(|device| Ok(device.mapped_blob_len(res))).ok().flatten()
    }
}

/// The boot gate's `#G` proof: attach, `clone`, and the context's `ctl`
/// (which issues `GET_DISPLAY_INFO` through the live backend), the blob
/// map selftest, the `#i` draw+flush check, and the readback selftest.
/// Boot context, once.
pub fn boot_check() -> Result<()> {
    let (ctx, ctl) = live_device(|device| {
        let root = device.attach();
        let clone = device.walk(&root, b"clone")?;
        let mut clone = device.open(&clone, OREAD)?;
        let mut buf = [0u8; 64];
        let n = device.read(&mut clone, &mut buf, 0)? as usize;
        let text =
            core::str::from_utf8(&buf[..n]).map_err(|_| "devgpu: clone text is not UTF-8")?.trim();
        let ctx: u32 = text.parse().map_err(|_| "devgpu: clone text is not a context id")?;
        let ctxdir = device.walk(&root, text.as_bytes())?;
        let ctl = device.walk(&ctxdir, b"ctl")?;
        let mut ctl = device.open(&ctl, OREAD)?;
        let mut cbuf = [0u8; 512];
        let n = device.read(&mut ctl, &mut cbuf, 0)? as usize;
        let text =
            core::str::from_utf8(&cbuf[..n]).map_err(|_| "devgpu: ctl text is not UTF-8")?.trim();
        Ok((ctx, alloc::string::String::from(text)))
    })?;
    crate::println!("devgpu: #G clone ctx {ctx} ctl \"{ctl}\"");
    // The aperture's proof, on a Venus device that has one: two blobs
    // through it, one unmapped and its range reused, then remapped.  The
    // line is the gate's marker; a device without an aperture cannot map
    // a blob and says so instead.
    let probe = live_device(|device| {
        if !device.venus() {
            return Ok(None);
        }
        Ok(Some((
            device.hostmem_size(),
            device.blob_map_selftest(ctx).map_err(alloc::string::String::from),
        )))
    })?;
    match probe {
        // No Venus, no blobs: a 2D device says nothing.
        None => {}
        Some((None, _)) => {
            crate::println!(
                "devgpu: blob map selftest skipped: the device has no host memory aperture"
            );
        }
        Some((Some(aperture), Ok(seen))) => crate::println!(
            "devgpu: blob map selftest ok ({}-byte blobs in a {aperture}-byte aperture, map_info {:#x}, {:#x} -> {:#x} on remap; pattern kept, freed range clear)",
            seen.blob_bytes,
            seen.cache,
            seen.from,
            seen.to
        ),
        Some((Some(_), Err(why))) => {
            crate::println!("devgpu: blob map selftest FAIL: {why}");
        }
    }
    crate::devdraw::boot_check()?;
    // The readback's proof, last so its patterns stay on the display:
    // two patterns in one blob, three rectangles of them drawn into the
    // scanout and read back from its backing.  (The devdraw check above
    // bound the scanout.)  A device without an aperture cannot map a
    // blob, and the proof's patterns reach +176+160.
    let scope = live_device(|device| {
        if !device.venus() {
            return Ok(None);
        }
        let small = device
            .backend()
            .scanout_size()
            .is_none_or(|(width, height)| width < 176 || height < 160);
        Ok(Some((device.hostmem_size(), small)))
    })?;
    let Some((aperture, small)) = scope else {
        return Ok(());
    };
    if aperture.is_none() {
        crate::println!(
            "devgpu: readback selftest skipped: the device has no host memory aperture"
        );
        return Ok(());
    }
    if small {
        crate::println!("devgpu: readback selftest skipped: the scanout is smaller than 176x160");
        return Ok(());
    }
    let seen =
        live_device(|device| device.readback_selftest(ctx)).map_err(alloc::string::String::from);
    match seen {
        Ok(seen) => crate::println!(
            "devgpu: readback selftest ok (a {}x{} image in one {}-byte blob: {}; each read back from the scanout)",
            seen.image.0,
            seen.image.1,
            seen.blob_bytes,
            seen.draws
                .iter()
                .map(|draw| {
                    alloc::format!(
                        "{}x{} from +{}+{} at scanout +{}+{}",
                        draw.src.width,
                        draw.src.height,
                        draw.src.x,
                        draw.src.y,
                        draw.dst.0,
                        draw.dst.1
                    )
                })
                .collect::<alloc::vec::Vec<_>>()
                .join(", ")
        ),
        Err(why) => {
            crate::println!("devgpu: readback selftest FAIL: {why}");
        }
    }
    Ok(())
}
