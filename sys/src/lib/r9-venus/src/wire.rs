//! The Venus (`capset 4`) command-stream encoder.
//!
//! Every command begins with the Venus 8-byte header
//! `[cmd_type, cmd_flags]` (little-endian); payload layouts are the
//! subset `r9-gpui` needs, documented beside each builder.  The buffer is
//! bounded at 64 KiB (the kernel's `SUBMIT_3D` limit) and every length is
//! checked before a byte is appended.
//!
//! `vkCmdCopyBufferToImage` and `vkCmdPipelineBarrier` follow the standard
//! Venus wire layout from virglrenderer 1.3.0 (`ca50e008863837e094747a69974dde3ae148aeaa`),
//! whose bundled venus-protocol generator is
//! `git-9fa07f3cf7810df293abe0ff6a96032192f960d3`; the Mesa 26.x encoder
//! `VN_CMD_ENQUEUE(vkCmdCopyBufferToImage, ...)` uses venus-protocol
//! `v1.1.3` (`ca19b6358d7cc491bc3e4de76f04c6700876a8fa`) and emits the same
//! words.  The command type is the standard
//! `VK_COMMAND_TYPE_vkCmdCopyBufferToImage_EXT` (`115`), with the full
//! `VkBufferImageCopy` region array (`bufferOffset`, row/image dimensions,
//! subresource, destination offset/extent) and destination image layout.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use crate::VenusError;
use crate::context::GpuResId;
use crate::protocol::ImageBarrier;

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
pub const VN_CMD_CMD_COPY_BUFFER_TO_IMAGE: u32 = 115;
pub const VN_CMD_CMD_PUSH_CONSTANTS: u32 = 107;
pub const VN_CMD_CMD_PIPELINE_BARRIER: u32 = 126;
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

/// `VkOffset3D` as the Venus command stream encodes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VkOffset3D {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

/// `VkExtent3D` as the Venus command stream encodes it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VkExtent3D {
    pub width: u32,
    pub height: u32,
    pub depth: u32,
}

/// `VkImageSubresourceLayers`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VkImageSubresourceLayers {
    pub aspect_mask: u32,
    pub mip_level: u32,
    pub base_array_layer: u32,
    pub layer_count: u32,
}

impl VkImageSubresourceLayers {
    /// The colour subresource of a single-mip, single-layer 2D image.
    pub const fn color_2d() -> Self {
        Self { aspect_mask: 1, mip_level: 0, base_array_layer: 0, layer_count: 1 }
    }
}

/// One `VkBufferImageCopy` region.
///
/// `buffer_row_length` and `buffer_image_height` are in texels/rows; a
/// tightly packed region sets them to `image_extent.width` and
/// `image_extent.height`.  A zero value also means tightly packed in
/// Vulkan, but explicit dimensions make the staging layout auditable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferImageCopy {
    pub buffer_offset: u64,
    pub buffer_row_length: u32,
    pub buffer_image_height: u32,
    pub image_subresource: VkImageSubresourceLayers,
    pub image_offset: VkOffset3D,
    pub image_extent: VkExtent3D,
}

impl BufferImageCopy {
    /// A tightly packed, single-mip, single-layer 2D colour copy region.
    pub const fn tightly_packed(
        buffer_offset: u64,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Self {
        Self {
            buffer_offset,
            buffer_row_length: width,
            buffer_image_height: height,
            image_subresource: VkImageSubresourceLayers::color_2d(),
            image_offset: VkOffset3D { x, y, z: 0 },
            image_extent: VkExtent3D { width, height, depth: 1 },
        }
    }

    /// Refuse regions that cannot be represented by the wire fields or
    /// that would extend past the destination image offset space.
    pub fn validate(&self) -> Result<(), VenusError> {
        let extent = self.image_extent;
        let offset = self.image_offset;
        let subresource = self.image_subresource;
        if extent.width == 0 || extent.height == 0 || extent.depth == 0 {
            return Err(VenusError::OutOfBounds);
        }
        if offset.x < 0 || offset.y < 0 || offset.z < 0 {
            return Err(VenusError::OutOfBounds);
        }
        let x_end = i64::from(offset.x) + i64::from(extent.width);
        let y_end = i64::from(offset.y) + i64::from(extent.height);
        if x_end > i64::from(i32::MAX) || y_end > i64::from(i32::MAX) {
            return Err(VenusError::OutOfBounds);
        }
        if subresource.aspect_mask == 0 || subresource.layer_count == 0 {
            return Err(VenusError::OutOfBounds);
        }
        if self.buffer_row_length != 0 && self.buffer_row_length < extent.width {
            return Err(VenusError::OutOfBounds);
        }
        if self.buffer_image_height != 0 && self.buffer_image_height < extent.height {
            return Err(VenusError::OutOfBounds);
        }
        // Even a 1-byte texel format needs this many bytes through the last row;
        // a source range that overflows u64 cannot be encoded as a valid copy.
        let row_texels = if self.buffer_row_length == 0 {
            u64::from(extent.width)
        } else {
            u64::from(self.buffer_row_length)
        };
        let last_row =
            u64::from(extent.height - 1).checked_mul(row_texels).ok_or(VenusError::OutOfBounds)?;
        let min_bytes =
            last_row.checked_add(u64::from(extent.width)).ok_or(VenusError::OutOfBounds)?;
        if self.buffer_offset.checked_add(min_bytes).is_none() {
            return Err(VenusError::OutOfBounds);
        }
        Ok(())
    }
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

    fn begin_with_payload(
        &mut self,
        cmd_type: u32,
        payload_bytes: usize,
    ) -> Result<(), VenusError> {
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

    /// `vkCmdCopyBufferToImage` with one or more explicit regions.
    ///
    /// Wire payload: `commandBuffer:u64`, `srcBuffer:u64`, `dstImage:u64`,
    /// `dstImageLayout:u32`, `regionCount:u32`, region array size `u64`,
    /// then each region: `bufferOffset:u64`, `bufferRowLength:u32`,
    /// `bufferImageHeight:u32`, `imageSubresource` (aspect, mip, base layer,
    /// layer count), `imageOffset` (x, y, z) and `imageExtent` (w, h, d).
    pub fn cmd_copy_buffer_to_image_regions(
        &mut self,
        command_buffer: u64,
        buffer: u64,
        image: u64,
        dst_image_layout: u32,
        regions: &[BufferImageCopy],
    ) -> Result<(), VenusError> {
        if regions.is_empty() {
            return Err(VenusError::OutOfBounds);
        }
        for region in regions {
            region.validate()?;
        }
        let region_count = u32::try_from(regions.len()).map_err(|_| VenusError::OutOfBounds)?;
        let payload = regions
            .len()
            .checked_mul(56)
            .and_then(|n| n.checked_add(40))
            .ok_or(VenusError::OutOfBounds)?;
        self.begin_with_payload(VN_CMD_CMD_COPY_BUFFER_TO_IMAGE, payload)?;
        self.put_u64(command_buffer);
        self.put_u64(buffer);
        self.put_u64(image);
        self.put_u32(dst_image_layout);
        self.put_u32(region_count);
        self.put_u64(u64::from(region_count));
        for region in regions {
            self.put_u64(region.buffer_offset);
            self.put_u32(region.buffer_row_length);
            self.put_u32(region.buffer_image_height);
            self.put_u32(region.image_subresource.aspect_mask);
            self.put_u32(region.image_subresource.mip_level);
            self.put_u32(region.image_subresource.base_array_layer);
            self.put_u32(region.image_subresource.layer_count);
            self.put_i32(region.image_offset.x);
            self.put_i32(region.image_offset.y);
            self.put_i32(region.image_offset.z);
            self.put_u32(region.image_extent.width);
            self.put_u32(region.image_extent.height);
            self.put_u32(region.image_extent.depth);
        }
        Ok(())
    }

    /// Region-copy builder alias for [`Self::cmd_copy_buffer_to_image_regions`].
    pub fn cmd_copy_buffer_to_image(
        &mut self,
        command_buffer: u64,
        buffer: u64,
        image: u64,
        dst_image_layout: u32,
        regions: &[BufferImageCopy],
    ) -> Result<(), VenusError> {
        self.cmd_copy_buffer_to_image_regions(
            command_buffer,
            buffer,
            image,
            dst_image_layout,
            regions,
        )
    }

    /// One tightly packed full/rect region convenience wrapper.
    #[allow(clippy::too_many_arguments)]
    pub fn cmd_copy_buffer_to_image_region(
        &mut self,
        command_buffer: u64,
        buffer: u64,
        image: u64,
        dst_image_layout: u32,
        buffer_offset: u64,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> Result<(), VenusError> {
        let region = BufferImageCopy::tightly_packed(buffer_offset, x, y, width, height);
        self.cmd_copy_buffer_to_image_regions(
            command_buffer,
            buffer,
            image,
            dst_image_layout,
            &[region],
        )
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

    /// `vkCmdPipelineBarrier` with image barriers only (single-mip,
    /// single-layer colour subresource, queue families ignored).
    pub fn cmd_pipeline_barrier(
        &mut self,
        command_buffer: u64,
        src_stage: u32,
        dst_stage: u32,
        barriers: &[ImageBarrier],
    ) -> Result<(), VenusError> {
        let count = u32::try_from(barriers.len()).map_err(|_| VenusError::OutOfBounds)?;
        let payload = barriers
            .len()
            .checked_mul(64)
            .and_then(|n| n.checked_add(56))
            .ok_or(VenusError::OutOfBounds)?;
        self.begin_with_payload(VN_CMD_CMD_PIPELINE_BARRIER, payload)?;
        self.put_u64(command_buffer);
        self.put_u32(src_stage);
        self.put_u32(dst_stage);
        self.put_u32(0);
        self.put_u32(0);
        self.put_u64(0);
        self.put_u32(0);
        self.put_u64(0);
        self.put_u32(count);
        self.put_u64(u64::from(count));
        for barrier in barriers {
            self.put_i32(45);
            self.put_u64(0);
            self.put_u32(barrier.src_access);
            self.put_u32(barrier.dst_access);
            self.put_u32(barrier.old_layout);
            self.put_u32(barrier.new_layout);
            self.put_u32(u32::MAX);
            self.put_u32(u32::MAX);
            self.put_u64(barrier.image);
            self.put_u32(1);
            self.put_u32(0);
            self.put_u32(1);
            self.put_u32(0);
            self.put_u32(1);
        }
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
