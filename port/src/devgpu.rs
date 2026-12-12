//! devgpu — the synthetic `#G` VirtIO-GPU Venus device core (Phase 14,
//! GFX-02/GFX-03).  The tree is `/dev/gpu/{clone, <ctx>/{ctl,cmd,blob,
//! fence}}`; `clone` allocates a Venus context and every control-queue
//! packet is built, bounds-checked and stamped here.  Userland never
//! supplies a VirtIO header, a context id or a resource id: it writes
//! opaque Venus command bytes to `<ctx>/cmd` (the kernel wraps them in a
//! `SUBMIT_3D` packet), decimal blob requests to `<ctx>/blob`, and fence
//! verbs to `<ctx>/fence`.
//!
//! The hardware side is a [`GpuBackend`] seam.  The host tests drive the
//! whole state machine through an in-memory mock, so this module carries
//! no dependency on `port/src/virtio.rs` and no arch PCI plumbing.  The
//! real backend arrives with the phase-14 PCI/BAR follow-up.
//!
//! The qid path is the roadmap's formula,
//! `((ctx_id & 0x00FF_FFFF) << 8) | (node_type & 0xFF)`, and the kernel
//! owns the context and resource id spaces (`clone` and blob allocation
//! assign them monotonically).

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

extern crate alloc;

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::Result;
use crate::dat::{Chan, OMASK, ORDWR, OREAD, OWRITE, Qid};

/// The device-table index this core will take when namec's `#G` arm is
/// wired by the phase-14 follow-up.  Defined here because the only
/// existing file this plan edits in `port/src` is `lib.rs`.
pub const DEV_GPU: usize = 14;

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

/// The roadmap's qid path packing.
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
// VirtIO-GPU feature negotiation and capsets (GFX-02)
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

    /// Whether one feature bit is present.
    pub const fn has(self, bit: u32) -> bool {
        self.0 & (1 << bit) != 0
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
        if let Some(info) = backend.capset_info(index)?
            && info.capset_id == VIRTIO_GPU_CAPSET_VENUS
        {
            return Ok(info);
        }
    }
    Err("devgpu: Venus capset 4 not offered")
}

// ---------------------------------------------------------------------------
// Control-queue wire format
// ---------------------------------------------------------------------------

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

pub const VIRTIO_GPU_RESP_ERR_UNSPEC: u32 = 0x1200;
pub const VIRTIO_GPU_RESP_ERR_OUT_OF_MEMORY: u32 = 0x1201;
pub const VIRTIO_GPU_RESP_ERR_INVALID_RESOURCE_ID: u32 = 0x1203;
pub const VIRTIO_GPU_RESP_ERR_INVALID_CONTEXT_ID: u32 = 0x1204;
pub const VIRTIO_GPU_RESP_ERR_INVALID_PARAMETER: u32 = 0x1205;

pub const VIRTIO_GPU_BLOB_MEM_GUEST: u32 = 1;
pub const VIRTIO_GPU_BLOB_MEM_HOST3D: u32 = 2;
pub const VIRTIO_GPU_BLOB_MEM_HOST3D_GUEST: u32 = 3;
pub const VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE: u32 = 1;
pub const VIRTIO_GPU_BLOB_FLAG_USE_SHAREABLE: u32 = 2;

/// `struct virtio_gpu_ctrl_hdr` (little-endian on the wire).
pub const CTRL_HDR_LEN: usize = 24;
/// The largest Venus submission the kernel wraps in one `SUBMIT_3D`.
pub const MAX_SUBMIT_BYTES: usize = 64 * 1024;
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

/// `SUBMIT_3D`: the kernel's header, then the opaque Venus stream.
pub fn encode_submit_3d(ctx_id: u32, fence_id: u64, cmds: &[u8]) -> Result<Vec<u8>> {
    if cmds.is_empty() || cmds.len() > MAX_SUBMIT_BYTES {
        return Err("devgpu: bad submission length");
    }
    let mut buf = packet(VIRTIO_GPU_CMD_SUBMIT_3D, ctx_id, fence_id);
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
    put_u64(&mut buf, offset);
    put_u32(&mut buf, resource_id);
    put_u32(&mut buf, 0);
    put_rect(&mut buf, rect);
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
        u64::from_le_bytes(buf[24..32].try_into().expect("8")),
        u32::from_le_bytes(buf[32..36].try_into().expect("4")),
        GpuRect::new(
            u32::from_le_bytes(buf[40..44].try_into().expect("4")),
            u32::from_le_bytes(buf[44..48].try_into().expect("4")),
            u32::from_le_bytes(buf[48..52].try_into().expect("4")),
            u32::from_le_bytes(buf[52..56].try_into().expect("4")),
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

/// Decode a `RESP_OK_CAPSET_INFO` reply.
pub fn decode_capset_info_resp(buf: &[u8]) -> Result<CapsetInfo> {
    let hdr = decode_ctrl_hdr(buf)?;
    if hdr.typ != VIRTIO_GPU_RESP_OK_CAPSET_INFO {
        return Err("devgpu: not a capset info response");
    }
    if buf.len() < CTRL_HDR_LEN + 20 {
        return Err("devgpu: short capset info response");
    }
    Ok(CapsetInfo {
        index: u32::from_le_bytes(buf[24..28].try_into().expect("4")),
        capset_id: u32::from_le_bytes(buf[28..32].try_into().expect("4")),
        max_version: u32::from_le_bytes(buf[32..36].try_into().expect("4")),
        max_size: u32::from_le_bytes(buf[36..40].try_into().expect("4")),
    })
}

/// One scanout's mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayMode {
    pub rect: GpuRect,
    pub enabled: u32,
    pub flags: u32,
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
    /// A host-to-host VRAM copy (the GFX-04 bridge's device half).
    fn host_blit(
        &mut self,
        _ctx_id: u32,
        _src: u32,
        _dst: u32,
        _src_rect: GpuRect,
        _dst_rect: GpuRect,
    ) -> Result<()> {
        Err("devgpu: host blit unsupported")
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
    fn host_blit(
        &mut self,
        ctx_id: u32,
        src: u32,
        dst: u32,
        src_rect: GpuRect,
        dst_rect: GpuRect,
    ) -> Result<()> {
        (**self).host_blit(ctx_id, src, dst, src_rect, dst_rect)
    }
}

/// What a blob is for; maps to `blob_mem`/`blob_flags`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobUsage {
    /// Host-mappable coherent staging (`USE_MAPPABLE`) for Venus
    /// command/instance buffers.
    HostMappableStaging,
    /// Shareable device-local render target (`USE_SHAREABLE`).
    DeviceRenderTarget,
}

impl BlobUsage {
    const fn blob_mem(self) -> u32 {
        VIRTIO_GPU_BLOB_MEM_HOST3D
    }

    const fn blob_flags(self) -> u32 {
        match self {
            BlobUsage::HostMappableStaging => VIRTIO_GPU_BLOB_FLAG_USE_MAPPABLE,
            BlobUsage::DeviceRenderTarget => VIRTIO_GPU_BLOB_FLAG_USE_SHAREABLE,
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

// ---------------------------------------------------------------------------
// The context state machine
// ---------------------------------------------------------------------------

struct Context {
    id: u32,
    refs: usize,
    resources: BTreeMap<u32, BlobInfo>,
    pending: Vec<u8>,
    next_fence: u64,
    last_fence: u64,
    completed_fence: u64,
    blob_replies: VecDeque<Vec<u8>>,
    initialized: bool,
}

impl Context {
    fn new(id: u32) -> Self {
        Self {
            id,
            refs: 1,
            resources: BTreeMap::new(),
            pending: Vec::new(),
            next_fence: 1,
            last_fence: 0,
            completed_fence: 0,
            blob_replies: VecDeque::new(),
            initialized: false,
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
    contexts: BTreeMap<u32, Context>,
    next_ctx_id: u32,
    next_resource_id: u32,
    next_slot_id: u32,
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
            contexts: BTreeMap::new(),
            next_ctx_id: 1,
            next_resource_id: 1,
            next_slot_id: 1,
        })
    }

    pub fn features(&self) -> GpuFeatures {
        self.features
    }

    pub fn capset(&self) -> CapsetInfo {
        self.capset
    }

    pub fn context_count(&self) -> usize {
        self.contexts.len()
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

    // -- tree ---------------------------------------------------------------

    /// The `#G` root.
    pub fn attach(&self) -> Chan {
        let mut c =
            Chan::new(DEV_GPU, Qid { path: qid_path(0, NODE_ROOT), vers: 0, typ: QTDIR }, 0);
        c.path = Vec::from(&b"#G"[..]);
        c
    }

    /// Walk one component.  Numeric names at the root open an existing
    /// context directory; a context directory carries ctl/cmd/blob/fence.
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
        let node = qid_node(c.qid.path);
        let access = mode & OMASK;
        if c.qid.typ == QTDIR {
            return if access == OREAD {
                Ok(c.dup())
            } else {
                Err("devgpu: directory is read-only")
            };
        }
        if node == NODE_CLONE {
            if access != OREAD && access != ORDWR {
                return Err("devgpu: clone opens OREAD or ORDWR");
            }
            let ctx_id = self.alloc_context()?;
            let packet = encode_ctx_create(ctx_id, "r9-venus", VIRTIO_GPU_CAPSET_VENUS)?;
            if let Err(e) = self.backend.submit_control(&packet) {
                self.contexts.remove(&ctx_id);
                return Err(e);
            }
            let mut nc = c.dup();
            nc.qid = Qid { path: qid_path(ctx_id, NODE_CLONE), vers: 0, typ: QTFILE };
            nc.mode = mode;
            return Ok(nc);
        }
        let ctx_id = qid_ctx(c.qid.path);
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        match node {
            NODE_CMD if access == OWRITE || access == ORDWR => {}
            NODE_BLOB | NODE_FENCE | NODE_CTL if access == OREAD || access == ORDWR => {}
            NODE_CMD => return Err("devgpu: cmd opens OWRITE or ORDWR"),
            NODE_BLOB | NODE_FENCE | NODE_CTL => {
                return Err("devgpu: file opens OREAD or ORDWR");
            }
            _ => return Err("devgpu: not a file"),
        }
        ctx.refs += 1;
        let mut nc = c.dup();
        nc.mode = mode;
        Ok(nc)
    }

    fn alloc_context(&mut self) -> Result<u32> {
        if self.contexts.len() >= MAX_CONTEXTS {
            return Err("devgpu: too many contexts");
        }
        let id = self.next_ctx_id;
        if id > 0x00FF_FFFF {
            return Err("devgpu: context id space exhausted");
        }
        self.next_ctx_id += 1;
        self.contexts.insert(id, Context::new(id));
        Ok(id)
    }

    // -- reads --------------------------------------------------------------

    pub fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let ctx_id = qid_ctx(c.qid.path);
        let bytes = match node {
            NODE_CLONE => {
                let Some(_) = self.contexts.get(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
                format_text(ctx_id)
            }
            NODE_CTL => {
                let Some(ctx) = self.contexts.get(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
                let mut s = String::new();
                s.push_str("ctx ");
                push_dec(&mut s, ctx.id as u64);
                s.push_str(" resources ");
                push_dec(&mut s, ctx.resources.len() as u64);
                s.push_str(" last ");
                push_dec(&mut s, ctx.last_fence);
                s.push_str(" completed ");
                push_dec(&mut s, ctx.completed_fence);
                s.push('\n');
                s.into_bytes()
            }
            NODE_BLOB => {
                let start = offset as usize;
                let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
                let Some(reply) = ctx.blob_replies.front() else {
                    return Err("devgpu: no blob reply pending");
                };
                if start >= reply.len() {
                    ctx.blob_replies.pop_front();
                    return Ok(0);
                }
                let n = core::cmp::min(buf.len(), reply.len() - start);
                buf[..n].copy_from_slice(&reply[start..start + n]);
                if start + n == reply.len() {
                    ctx.blob_replies.pop_front();
                }
                c.offset = offset + n as u64;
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
        let start = offset as usize;
        if start >= bytes.len() {
            return Ok(0);
        }
        let n = core::cmp::min(buf.len(), bytes.len() - start);
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        c.offset = offset + n as u64;
        Ok(n as u64)
    }

    // -- writes -------------------------------------------------------------

    pub fn write(&mut self, c: &mut Chan, buf: &[u8], _offset: u64) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let ctx_id = qid_ctx(c.qid.path);
        match node {
            NODE_CMD => {
                validate_submit_payload(buf)?;
                let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
                    return Err("devgpu: no such context");
                };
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
                self.blob_write(ctx_id, buf)?;
                Ok(buf.len() as u64)
            }
            NODE_FENCE => {
                self.fence_write(ctx_id, buf)?;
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
                "blit" => {
                    let args: Vec<u32> = words
                        .map(|w| parse_dec_u32(w.as_bytes()))
                        .collect::<Option<Vec<_>>>()
                        .ok_or("devgpu: blit takes ten decimal arguments")?;
                    if args.len() != 10 {
                        return Err("devgpu: blit takes ten decimal arguments");
                    }
                    self.host_blit(ctx_id, args)?;
                }
                _ => return Err("devgpu: unknown ctl verb"),
            }
        }
        Ok(())
    }

    fn host_blit(&mut self, ctx_id: u32, args: Vec<u32>) -> Result<()> {
        let (src, dst) = (args[0], args[1]);
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if !ctx.owns(src) || !ctx.owns(dst) {
            return Err("devgpu: resource is not owned by this context");
        }
        let src_rect = GpuRect::new(args[2], args[3], args[4], args[5]);
        let dst_rect = GpuRect::new(args[6], args[7], args[8], args[9]);
        self.backend.host_blit(ctx_id, src, dst, src_rect, dst_rect)
    }

    fn blob_write(&mut self, ctx_id: u32, buf: &[u8]) -> Result<()> {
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
                    let mode = words.next().ok_or("devgpu: alloc takes mappable or shareable")?;
                    let usage = match mode {
                        "mappable" => BlobUsage::HostMappableStaging,
                        "shareable" => BlobUsage::DeviceRenderTarget,
                        _ => return Err("devgpu: unknown blob usage"),
                    };
                    if words.next().is_some() {
                        return Err("devgpu: trailing blob alloc argument");
                    }
                    let info = self.alloc_blob(ctx_id, size, usage, Some(slot))?;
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
        let size = align_up(size)?;
        if !self.contexts.contains_key(&ctx_id) {
            return Err("devgpu: no such context");
        }
        if self.contexts[&ctx_id].resources.len() >= MAX_RESOURCES_PER_CTX {
            return Err("devgpu: too many resources");
        }
        let resource_id = self.next_resource_id;
        if resource_id == 0 {
            return Err("devgpu: resource id space exhausted");
        }
        self.next_resource_id = resource_id.wrapping_add(1);
        if self.next_resource_id == 0 {
            self.next_resource_id = 1;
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
            slot_id as u64,
        );
        self.backend.submit_control(&create)?;
        self.backend.submit_control(&encode_ctx_attach_resource(ctx_id, resource_id))?;
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        ctx.resources.insert(
            resource_id,
            BlobInfo { ctx_id, gpu_res_id: resource_id, slot_id, size, usage },
        );
        Ok(BlobInfo { ctx_id, gpu_res_id: resource_id, slot_id, size, usage })
    }

    /// Release a resource; the context must own it.
    pub fn free_blob(&mut self, ctx_id: u32, resource_id: u32) -> Result<()> {
        let Some(ctx) = self.contexts.get(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        if !ctx.owns(resource_id) {
            return Err("devgpu: resource is not owned by this context");
        }
        self.backend.submit_control(&encode_ctx_detach_resource(ctx_id, resource_id))?;
        self.backend.submit_control(&encode_resource_unref(ctx_id, resource_id))?;
        if let Some(ctx) = self.contexts.get_mut(&ctx_id) {
            ctx.resources.remove(&resource_id);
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
        if !ctx.owns(resource_id) {
            return Err("devgpu: resource is not owned by this context");
        }
        self.submit_3d(ctx_id, cmds)
    }

    /// Wrap one Venus stream in a kernel-stamped `SUBMIT_3D`.
    pub fn submit_3d(&mut self, ctx_id: u32, cmds: &[u8]) -> Result<u64> {
        validate_submit_payload(cmds)?;
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        let fence_id = ctx.next_fence;
        ctx.next_fence += 1;
        ctx.last_fence = fence_id;
        let packet = encode_submit_3d(ctx_id, fence_id, cmds)?;
        self.backend.submit_control(&packet)?;
        self.poll_fence(ctx_id)?;
        Ok(fence_id)
    }

    fn emit_fence(&mut self, ctx_id: u32) -> Result<u64> {
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return Err("devgpu: no such context");
        };
        let pending = core::mem::take(&mut ctx.pending);
        let fence_id = ctx.next_fence;
        ctx.next_fence += 1;
        ctx.last_fence = fence_id;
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
        if !matches!(node, NODE_CLONE | NODE_CTL | NODE_CMD | NODE_BLOB | NODE_FENCE) {
            return;
        }
        let Some(ctx) = self.contexts.get_mut(&ctx_id) else {
            return;
        };
        ctx.refs = ctx.refs.saturating_sub(1);
        if ctx.refs != 0 {
            return;
        }
        let resources: Vec<u32> = ctx.resources.keys().copied().collect();
        for resource in resources {
            let _ = self.free_blob(ctx_id, resource);
        }
        let _ = self.backend.submit_control(&encode_ctx_destroy(ctx_id));
        self.contexts.remove(&ctx_id);
    }

    /// Close a context by id (the kernel's `close` path in tests).
    pub fn close_context(&mut self, ctx_id: u32) {
        let resources: Vec<u32> = match self.contexts.get(&ctx_id) {
            Some(ctx) => ctx.resources.keys().copied().collect(),
            None => return,
        };
        for resource in resources {
            let _ = self.free_blob(ctx_id, resource);
        }
        let _ = self.backend.submit_control(&encode_ctx_destroy(ctx_id));
        self.contexts.remove(&ctx_id);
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

fn push_dec(s: &mut String, mut value: u64) {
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

fn parse_dec_u32(bytes: &[u8]) -> Option<u32> {
    parse_dec_u64(bytes).and_then(|v| u32::try_from(v).ok())
}

fn parse_dec_u64(bytes: &[u8]) -> Option<u64> {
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
