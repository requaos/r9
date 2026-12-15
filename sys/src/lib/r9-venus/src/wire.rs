//! The Venus (`capset 4`) command-stream encoder.
//!
//! Every command begins with the Venus 8-byte header
//! `[cmd_type, cmd_flags]` (little-endian); payload layouts are the
//! subset `r9-gpui` needs, documented beside each builder.  The buffer is
//! bounded at 64 KiB (the kernel's `SUBMIT_3D` limit) and every length is
//! checked before a byte is appended.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use crate::VenusError;
use crate::context::GpuResId;

/// The Venus capability-set id.
pub const VENUS_CAPSET_ID: u32 = 4;
/// The Venus command header: `cmd_type`, `cmd_flags`.
pub const VN_CMD_HEADER_LEN: usize = 8;
/// One submission's bound (matches the kernel's `MAX_SUBMIT_BYTES`).
pub const MAX_CMD_BUF: usize = 64 * 1024;

pub const VN_CMD_CREATE_SHADER_MODULE: u32 = 39;
pub const VN_CMD_DESTROY_SHADER_MODULE: u32 = 40;
pub const VN_CMD_CREATE_GRAPHICS_PIPELINES: u32 = 45;
pub const VN_CMD_QUEUE_SUBMIT: u32 = 71;
pub const VN_CMD_BEGIN_COMMAND_BUFFER: u32 = 75;
pub const VN_CMD_END_COMMAND_BUFFER: u32 = 76;
pub const VN_CMD_CMD_BIND_PIPELINE: u32 = 78;
pub const VN_CMD_CMD_SET_VIEWPORT: u32 = 79;
pub const VN_CMD_CMD_SET_SCISSOR: u32 = 80;
pub const VN_CMD_CMD_BIND_DESCRIPTOR_SETS: u32 = 88;
pub const VN_CMD_CMD_DRAW: u32 = 91;
pub const VN_CMD_CMD_COPY_BUFFER_TO_IMAGE: u32 = 101;
pub const VN_CMD_CMD_PUSH_CONSTANTS: u32 = 107;
pub const VN_CMD_CMD_PIPELINE_BARRIER: u32 = 108;
pub const VN_CMD_CMD_BEGIN_RENDERING: u32 = 261;
pub const VN_CMD_CMD_END_RENDERING: u32 = 262;
/// r9's blob-binding extension: `obj_id`, `gpu_res_id`, `offset`, `size`.
pub const VN_CMD_BIND_IMAGE_MEMORY_BLOB_R9: u32 = 0x7900_0001;

/// The command types this encoder emits.
pub const KNOWN_COMMANDS: &[u32] = &[
    VN_CMD_CREATE_SHADER_MODULE,
    VN_CMD_DESTROY_SHADER_MODULE,
    VN_CMD_CREATE_GRAPHICS_PIPELINES,
    VN_CMD_QUEUE_SUBMIT,
    VN_CMD_BEGIN_COMMAND_BUFFER,
    VN_CMD_END_COMMAND_BUFFER,
    VN_CMD_CMD_BIND_PIPELINE,
    VN_CMD_CMD_SET_VIEWPORT,
    VN_CMD_CMD_SET_SCISSOR,
    VN_CMD_CMD_BIND_DESCRIPTOR_SETS,
    VN_CMD_CMD_DRAW,
    VN_CMD_CMD_COPY_BUFFER_TO_IMAGE,
    VN_CMD_CMD_PUSH_CONSTANTS,
    VN_CMD_CMD_PIPELINE_BARRIER,
    VN_CMD_CMD_BEGIN_RENDERING,
    VN_CMD_CMD_END_RENDERING,
    VN_CMD_BIND_IMAGE_MEMORY_BLOB_R9,
];

pub fn is_known_command(cmd_type: u32) -> bool {
    KNOWN_COMMANDS.contains(&cmd_type)
}

/// A command header decoded from a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VenusCmdHeader {
    pub cmd_type: u32,
    pub flags: u32,
}

/// Decode the first header, refusing a short or oversized buffer.
pub fn parse_header(bytes: &[u8]) -> Result<VenusCmdHeader, VenusError> {
    if bytes.len() < VN_CMD_HEADER_LEN {
        return Err(VenusError::OutOfBounds);
    }
    if bytes.len() > MAX_CMD_BUF {
        return Err(VenusError::OutOfBounds);
    }
    if !bytes.len().is_multiple_of(4) {
        return Err(VenusError::InvalidHeader);
    }
    let cmd_type = u32::from_le_bytes(bytes[0..4].try_into().expect("4"));
    if !is_known_command(cmd_type) {
        return Err(VenusError::InvalidHeader);
    }
    Ok(VenusCmdHeader { cmd_type, flags: u32::from_le_bytes(bytes[4..8].try_into().expect("4")) })
}

/// Validate a whole stream's envelope.  Command payload lengths are the
/// builders' business; the kernel only needs the submission bound and a
/// known first command.
pub fn validate_stream(bytes: &[u8]) -> Result<(), VenusError> {
    if bytes.is_empty() || bytes.len() > MAX_CMD_BUF || !bytes.len().is_multiple_of(4) {
        return Err(VenusError::OutOfBounds);
    }
    let _ = parse_header(bytes)?;
    Ok(())
}

/// A Vulkan format subset used by GPUI atlases and render targets.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VkFormat {
    R8Unorm = 9,
    R8G8B8A8Unorm = 37,
    B8G8R8A8Unorm = 44,
    B8G8R8A8Srgb = 50,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VkExtent2D {
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VkRect2D {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The 4-byte-aligned Venus command-stream builder.
#[derive(Clone, Debug)]
pub struct VenusCmdBuf {
    buf: Vec<u8>,
    commands: usize,
}

impl Default for VenusCmdBuf {
    fn default() -> Self {
        Self::with_capacity(16 * 1024)
    }
}

impl VenusCmdBuf {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self { buf: Vec::with_capacity(capacity.min(MAX_CMD_BUF)), commands: 0 }
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.commands = 0;
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn command_count(&self) -> usize {
        self.commands
    }

    /// Finish with an envelope check.
    pub fn finish(&self) -> Result<&[u8], VenusError> {
        validate_stream(&self.buf)?;
        Ok(&self.buf)
    }

    fn begin_with_payload(&mut self, cmd_type: u32, payload_bytes: usize) -> Result<(), VenusError> {
        if !is_known_command(cmd_type) {
            return Err(VenusError::InvalidHeader);
        }
        let total = VN_CMD_HEADER_LEN
            .checked_add(payload_bytes)
            .and_then(|n| self.buf.len().checked_add(n))
            .ok_or(VenusError::OutOfBounds)?;
        if total > MAX_CMD_BUF {
            return Err(VenusError::OutOfBounds);
        }
        self.put_u32(cmd_type);
        self.put_u32(0);
        self.commands += 1;
        Ok(())
    }

    pub fn put_u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn put_i32(&mut self, value: i32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn put_u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn put_f32(&mut self, value: f32) {
        self.buf.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    pub fn put_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// `CREATE_SHADER_MODULE`: `module_id:u64`, `word_count:u32`, SPIR-V words.
    pub fn create_shader_module(
        &mut self,
        module_id: u64,
        spirv: &[u32],
    ) -> Result<(), VenusError> {
        let payload = spirv
            .len()
            .checked_mul(4)
            .and_then(|n| n.checked_add(8 + 4))
            .ok_or(VenusError::OutOfBounds)?;
        let word_count = u32::try_from(spirv.len()).map_err(|_| VenusError::OutOfBounds)?;
        self.begin_with_payload(VN_CMD_CREATE_SHADER_MODULE, payload)?;
        self.put_u64(module_id);
        self.put_u32(word_count);
        for word in spirv {
            self.put_u32(*word);
        }
        Ok(())
    }

    /// `DESTROY_SHADER_MODULE`: `module_id:u64`.
    pub fn destroy_shader_module(&mut self, module_id: u64) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_DESTROY_SHADER_MODULE, 8)?;
        self.put_u64(module_id);
        Ok(())
    }

    /// `CREATE_GRAPHICS_PIPELINES`: `pipeline_id:u64`, `stage_count:u32`.
    pub fn create_graphics_pipeline(
        &mut self,
        pipeline_id: u64,
        stage_count: u32,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CREATE_GRAPHICS_PIPELINES, 12)?;
        self.put_u64(pipeline_id);
        self.put_u32(stage_count);
        Ok(())
    }

    /// r9's blob binding: `obj_id:u64`, `gpu_res_id:u32`, `offset:u64`,
    /// `size:u64`.
    pub fn bind_blob(
        &mut self,
        obj_id: u64,
        gpu_res_id: GpuResId,
        offset: u64,
        size: u64,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_BIND_IMAGE_MEMORY_BLOB_R9, 32)?;
        self.put_u64(obj_id);
        self.put_u32(gpu_res_id);
        self.put_u32(0);
        self.put_u64(offset);
        self.put_u64(size);
        Ok(())
    }

    pub fn begin_command_buffer(&mut self, command_buffer: u64) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_BEGIN_COMMAND_BUFFER, 8)?;
        self.put_u64(command_buffer);
        Ok(())
    }

    pub fn end_command_buffer(&mut self, command_buffer: u64) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_END_COMMAND_BUFFER, 8)?;
        self.put_u64(command_buffer);
        Ok(())
    }

    pub fn cmd_bind_pipeline(
        &mut self,
        command_buffer: u64,
        pipeline: u64,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_BIND_PIPELINE, 16)?;
        self.put_u64(command_buffer);
        self.put_u64(pipeline);
        Ok(())
    }

    pub fn cmd_set_viewport(
        &mut self,
        command_buffer: u64,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_SET_VIEWPORT, 24)?;
        self.put_u64(command_buffer);
        self.put_f32(x);
        self.put_f32(y);
        self.put_f32(width);
        self.put_f32(height);
        Ok(())
    }

    pub fn cmd_set_scissor(
        &mut self,
        command_buffer: u64,
        rect: VkRect2D,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_SET_SCISSOR, 24)?;
        self.put_u64(command_buffer);
        self.put_i32(rect.x);
        self.put_i32(rect.y);
        self.put_u32(rect.width);
        self.put_u32(rect.height);
        Ok(())
    }

    pub fn cmd_bind_descriptor_sets(
        &mut self,
        command_buffer: u64,
        layout: u64,
        first_set: u32,
        set_count: u32,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_BIND_DESCRIPTOR_SETS, 24)?;
        self.put_u64(command_buffer);
        self.put_u64(layout);
        self.put_u32(first_set);
        self.put_u32(set_count);
        Ok(())
    }

    pub fn cmd_draw(
        &mut self,
        command_buffer: u64,
        vertex_count: u32,
        instance_count: u32,
        first_vertex: u32,
        first_instance: u32,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_DRAW, 24)?;
        self.put_u64(command_buffer);
        self.put_u32(vertex_count);
        self.put_u32(instance_count);
        self.put_u32(first_vertex);
        self.put_u32(first_instance);
        Ok(())
    }

    pub fn cmd_copy_buffer_to_image(
        &mut self,
        command_buffer: u64,
        buffer: u64,
        image: u64,
        extent: VkExtent2D,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_COPY_BUFFER_TO_IMAGE, 32)?;
        self.put_u64(command_buffer);
        self.put_u64(buffer);
        self.put_u64(image);
        self.put_u32(extent.width);
        self.put_u32(extent.height);
        Ok(())
    }

    pub fn cmd_push_constants(
        &mut self,
        command_buffer: u64,
        layout: u64,
        stage_flags: u32,
        offset: u32,
        data: &[u8],
    ) -> Result<(), VenusError> {
        if !data.len().is_multiple_of(4) {
            return Err(VenusError::OutOfBounds);
        }
        let data_len = u32::try_from(data.len()).map_err(|_| VenusError::OutOfBounds)?;
        let payload = 28usize.checked_add(data.len()).ok_or(VenusError::OutOfBounds)?;
        self.begin_with_payload(VN_CMD_CMD_PUSH_CONSTANTS, payload)?;
        self.put_u64(command_buffer);
        self.put_u64(layout);
        self.put_u32(stage_flags);
        self.put_u32(offset);
        self.put_u32(data_len);
        self.put_bytes(data);
        Ok(())
    }

    pub fn cmd_pipeline_barrier(
        &mut self,
        command_buffer: u64,
        src_stage: u32,
        dst_stage: u32,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_PIPELINE_BARRIER, 16)?;
        self.put_u64(command_buffer);
        self.put_u32(src_stage);
        self.put_u32(dst_stage);
        Ok(())
    }

    pub fn cmd_begin_rendering(
        &mut self,
        command_buffer: u64,
        extent: VkExtent2D,
        color_resource: GpuResId,
    ) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_BEGIN_RENDERING, 20)?;
        self.put_u64(command_buffer);
        self.put_u32(extent.width);
        self.put_u32(extent.height);
        self.put_u32(color_resource);
        Ok(())
    }

    pub fn cmd_end_rendering(&mut self, command_buffer: u64) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_CMD_END_RENDERING, 8)?;
        self.put_u64(command_buffer);
        Ok(())
    }

    pub fn queue_submit(&mut self, queue: u64, fence: u64) -> Result<(), VenusError> {
        self.begin_with_payload(VN_CMD_QUEUE_SUBMIT, 16)?;
        self.put_u64(queue);
        self.put_u64(fence);
        Ok(())
    }
}
