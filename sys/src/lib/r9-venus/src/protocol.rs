//! The Venus wire protocol as virglrenderer 1.3.0 decodes it, for the
//! commands GFX-05 sends without a ring: a command-stream writer
//! ([`Cs`]) and the reply stream's reader ([`read_replies`]).
//!
//! Every command is `[u32 cmd_type][u32 cmd_flags][args]`, u32-packed and
//! little-endian: a u64 follows a u32 with no padding, and a command has no
//! length — the host reads exactly what its decoder for that type reads, so
//! a writer that adds or misses a word is fatal to the whole context.
//! Pointers are a `u64` (0 for NULL, 1 for present), arrays a `u64` count
//! then their elements, and strings a `u64` length with the NUL, the bytes
//! padded to four.  A `pNext` chain is depth-first: `1, sType` for each
//! struct in order, one `0`, then the bodies from the last to the first.
//! Every object id is the writer's own: nonzero, and unique among the
//! context's live objects (`venus-protocol/vn_protocol_renderer_*.h`,
//! `vkr_context.h`).
//!
//! Each command is written with what its reply looks like ([`Shape`]), so
//! [`read_replies`] walks a reply stream without being told the commands
//! again.  The host's own decoders and reply encoders, run over a stream
//! this module wrote, are the test: `target/gates/gpu/14-02-T7/oracle/`.
//!
//! [`wire`](crate::wire) is the tree's older sketch of this protocol, with
//! command numbers of its own; its `vkCmdCopyBufferToImage` and
//! `vkCmdPipelineBarrier` builders now share the standard layout below.
//!
//! `vkCmdCopyBufferToImage` serialization is pinned to virglrenderer 1.3.0
//! (`ca50e008863837e094747a69974dde3ae148aeaa`) and its generated
//! venus-protocol (`git-9fa07f3cf7810df293abe0ff6a96032192f960d3`), verified
//! against venus-protocol `v1.1.3` (`ca19b6358d7cc491bc3e4de76f04c6700876a8fa`)
//! used by Mesa (`80b500ce96678ba025c26a8e80e5eef0956897f2`).

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use core::fmt;

pub use crate::wire::{BufferImageCopy, VkExtent3D, VkImageSubresourceLayers, VkOffset3D};

/// One submission's bound: the kernel wraps at most this much in one
/// `SUBMIT_3D`, and the host takes at most 4 MiB.
pub const MAX_SUBMIT: usize = 64 * 1024;

/// `VK_COMMAND_GENERATE_REPLY_BIT_EXT`: the command writes its reply.
pub const GENERATE_REPLY: u32 = 1;

/// `VK_SUCCESS`.
pub const SUCCESS: i32 = 0;
/// `VK_INCOMPLETE`: an enumeration had more to give than room for.
pub const INCOMPLETE: i32 = 5;
/// `VK_MAX_MEMORY_TYPES` and `VK_MAX_MEMORY_HEAPS`: the sizes the host
/// reads and writes the memory properties' arrays at.
pub const MAX_MEMORY_TYPES: usize = 32;
pub const MAX_MEMORY_HEAPS: usize = 16;

// `VK_COMMAND_TYPE_vkXxx_EXT`, `vn_protocol_renderer_defines.h`.
pub mod cmd {
    pub const CREATE_INSTANCE: u32 = 0;
    pub const DESTROY_INSTANCE: u32 = 1;
    pub const ENUMERATE_PHYSICAL_DEVICES: u32 = 2;
    pub const GET_PHYSICAL_DEVICE_MEMORY_PROPERTIES: u32 = 8;
    pub const CREATE_DEVICE: u32 = 11;
    pub const DESTROY_DEVICE: u32 = 12;
    pub const QUEUE_SUBMIT: u32 = 18;
    pub const ALLOCATE_MEMORY: u32 = 21;
    pub const FREE_MEMORY: u32 = 22;
    pub const BIND_BUFFER_MEMORY: u32 = 28;
    pub const BIND_IMAGE_MEMORY: u32 = 29;
    pub const GET_BUFFER_MEMORY_REQUIREMENTS: u32 = 30;
    pub const GET_IMAGE_MEMORY_REQUIREMENTS: u32 = 31;
    pub const CREATE_FENCE: u32 = 35;
    pub const DESTROY_FENCE: u32 = 36;
    pub const WAIT_FOR_FENCES: u32 = 39;
    pub const CREATE_BUFFER: u32 = 50;
    pub const DESTROY_BUFFER: u32 = 51;
    pub const CREATE_IMAGE: u32 = 54;
    pub const DESTROY_IMAGE: u32 = 55;
    pub const CREATE_IMAGE_VIEW: u32 = 57;
    pub const DESTROY_IMAGE_VIEW: u32 = 58;
    pub const CREATE_SHADER_MODULE: u32 = 59;
    pub const DESTROY_SHADER_MODULE: u32 = 60;
    pub const CREATE_GRAPHICS_PIPELINES: u32 = 65;
    pub const DESTROY_PIPELINE: u32 = 67;
    pub const CREATE_PIPELINE_LAYOUT: u32 = 68;
    pub const DESTROY_PIPELINE_LAYOUT: u32 = 69;
    pub const CREATE_COMMAND_POOL: u32 = 85;
    pub const DESTROY_COMMAND_POOL: u32 = 86;
    pub const ALLOCATE_COMMAND_BUFFERS: u32 = 88;
    pub const BEGIN_COMMAND_BUFFER: u32 = 90;
    pub const END_COMMAND_BUFFER: u32 = 91;
    pub const CMD_BIND_PIPELINE: u32 = 93;
    pub const CMD_SET_VIEWPORT: u32 = 94;
    pub const CMD_SET_SCISSOR: u32 = 95;
    pub const CMD_DRAW: u32 = 106;
    pub const CMD_COPY_BUFFER_TO_IMAGE: u32 = 115;
    pub const CMD_COPY_IMAGE_TO_BUFFER: u32 = 116;
    pub const CMD_PIPELINE_BARRIER: u32 = 126;
    pub const GET_DEVICE_QUEUE2: u32 = 155;
    pub const SET_REPLY_COMMAND_STREAM_MESA: u32 = 178;
    pub const SEEK_REPLY_COMMAND_STREAM_MESA: u32 = 179;
    pub const CMD_BEGIN_RENDERING: u32 = 213;
    pub const CMD_END_RENDERING: u32 = 214;
}

// `VK_STRUCTURE_TYPE_xxx`, `vulkan_core.h`, and the MESA structs the
// protocol adds.
pub mod stype {
    pub const APPLICATION_INFO: i32 = 0;
    pub const INSTANCE_CREATE_INFO: i32 = 1;
    pub const DEVICE_QUEUE_CREATE_INFO: i32 = 2;
    pub const DEVICE_CREATE_INFO: i32 = 3;
    pub const SUBMIT_INFO: i32 = 4;
    pub const MEMORY_ALLOCATE_INFO: i32 = 5;
    pub const FENCE_CREATE_INFO: i32 = 8;
    pub const BUFFER_CREATE_INFO: i32 = 12;
    pub const IMAGE_CREATE_INFO: i32 = 14;
    pub const IMAGE_VIEW_CREATE_INFO: i32 = 15;
    pub const SHADER_MODULE_CREATE_INFO: i32 = 16;
    pub const PIPELINE_SHADER_STAGE_CREATE_INFO: i32 = 18;
    pub const PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO: i32 = 19;
    pub const PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO: i32 = 20;
    pub const PIPELINE_VIEWPORT_STATE_CREATE_INFO: i32 = 22;
    pub const PIPELINE_RASTERIZATION_STATE_CREATE_INFO: i32 = 23;
    pub const PIPELINE_MULTISAMPLE_STATE_CREATE_INFO: i32 = 24;
    pub const PIPELINE_COLOR_BLEND_STATE_CREATE_INFO: i32 = 26;
    pub const PIPELINE_DYNAMIC_STATE_CREATE_INFO: i32 = 27;
    pub const GRAPHICS_PIPELINE_CREATE_INFO: i32 = 28;
    pub const PIPELINE_LAYOUT_CREATE_INFO: i32 = 30;
    pub const COMMAND_POOL_CREATE_INFO: i32 = 39;
    pub const COMMAND_BUFFER_ALLOCATE_INFO: i32 = 40;
    pub const COMMAND_BUFFER_BEGIN_INFO: i32 = 42;
    pub const IMAGE_MEMORY_BARRIER: i32 = 45;
    pub const DEVICE_QUEUE_INFO_2: i32 = 1000145003;
    pub const RENDERING_INFO: i32 = 1000044000;
    pub const RENDERING_ATTACHMENT_INFO: i32 = 1000044001;
    pub const PIPELINE_RENDERING_CREATE_INFO: i32 = 1000044002;
    pub const PHYSICAL_DEVICE_DYNAMIC_RENDERING_FEATURES: i32 = 1000044003;
    pub const DEVICE_QUEUE_TIMELINE_INFO_MESA: i32 = 1000384005;
}

// The Vulkan values GFX-05 names, `vulkan_core.h`.
pub mod vk {
    pub const QUEUE_FAMILY_IGNORED: u32 = u32::MAX;
    pub const IMAGE_TYPE_2D: u32 = 1;
    pub const SAMPLE_COUNT_1: u32 = 1;
    pub const IMAGE_TILING_OPTIMAL: u32 = 0;
    pub const SHARING_MODE_EXCLUSIVE: u32 = 0;
    pub const IMAGE_LAYOUT_UNDEFINED: u32 = 0;
    pub const IMAGE_LAYOUT_GENERAL: u32 = 1;
    pub const IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL: u32 = 2;
    pub const IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL: u32 = 5;
    pub const IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL: u32 = 6;
    pub const IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL: u32 = 7;
    pub const IMAGE_VIEW_TYPE_2D: u32 = 1;
    pub const ASPECT_COLOR: u32 = 1;
    pub const COMPONENT_SWIZZLE_IDENTITY: u32 = 0;
    pub const FORMAT_UNDEFINED: u32 = 0;
    pub const R8G8B8A8_UNORM: u32 = 37;
    pub const B8G8R8A8_UNORM: u32 = 44;
    /// `VK_BUFFER_USAGE_TRANSFER_SRC_BIT`.
    pub const BUFFER_USAGE_TRANSFER_SRC: u32 = 1 << 0;
    /// `VK_BUFFER_USAGE_TRANSFER_DST_BIT`.
    pub const BUFFER_USAGE_TRANSFER_DST: u32 = 1 << 1;
    /// `VK_IMAGE_USAGE_TRANSFER_DST_BIT`.
    pub const IMAGE_USAGE_TRANSFER_DST: u32 = 1 << 1;
    /// `VK_IMAGE_USAGE_SAMPLED_BIT`.
    pub const IMAGE_USAGE_SAMPLED: u32 = 1 << 2;
    /// `VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT`.
    pub const IMAGE_USAGE_COLOR_ATTACHMENT: u32 = 1 << 4;
    pub const IMAGE_USAGE_TRANSFER_SRC: u32 = 1 << 0;
    pub const ACCESS_SHADER_READ: u32 = 1 << 5;
    pub const ACCESS_COLOR_ATTACHMENT_WRITE: u32 = 1 << 8;
    pub const ACCESS_TRANSFER_READ: u32 = 1 << 11;
    pub const ACCESS_TRANSFER_WRITE: u32 = 1 << 12;
    pub const ACCESS_MEMORY_WRITE: u32 = 1 << 16;
    pub const PIPELINE_STAGE_FRAGMENT_SHADER: u32 = 1 << 7;
    pub const PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT: u32 = 1 << 10;
    pub const PIPELINE_STAGE_TRANSFER: u32 = 1 << 12;
    pub const PIPELINE_STAGE_TOP_OF_PIPE: u32 = 1 << 0;
    pub const PIPELINE_BIND_POINT_GRAPHICS: u32 = 0;
    pub const PRIMITIVE_TOPOLOGY_TRIANGLE_LIST: u32 = 3;
    pub const POLYGON_MODE_FILL: u32 = 0;
    pub const CULL_MODE_NONE: u32 = 0;
    pub const FRONT_FACE_COUNTER_CLOCKWISE: u32 = 0;
    pub const ATTACHMENT_LOAD_OP_CLEAR: u32 = 1;
    pub const ATTACHMENT_STORE_OP_STORE: u32 = 0;
    pub const RESOLVE_MODE_NONE: u32 = 0;
    /// `VK_COLOR_COMPONENT_R_BIT | _G | _B | _A`: the blend state's write
    /// mask when a draw is to reach the attachment.
    pub const COLOR_COMPONENT_RGBA: u32 = 0xf;
    pub const DYNAMIC_STATE_VIEWPORT: u32 = 0;
    pub const DYNAMIC_STATE_SCISSOR: u32 = 1;
    pub const SHADER_STAGE_VERTEX: u32 = 1;
    pub const SHADER_STAGE_FRAGMENT: u32 = 16;
    pub const QUEUE_FAMILY_IGNORED_I32: i32 = -1;
    pub const MEMORY_PROPERTY_DEVICE_LOCAL: u32 = 1 << 0;
    pub const MEMORY_PROPERTY_HOST_VISIBLE: u32 = 1 << 1;
    pub const MEMORY_PROPERTY_HOST_COHERENT: u32 = 1 << 2;
    pub const API_VERSION_1_1: u32 = (1 << 22) | (1 << 12);
    pub const API_VERSION_1_3: u32 = (1 << 22) | (3 << 12);
}

/// What a command writes to the reply stream (`vn_encode_vkXxx_reply`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// Nothing was asked.
    None,
    /// The command's type alone: a command that returns nothing.
    Unit,
    /// The type and the `VkResult`.
    Result,
    /// The type, the result, a present pointer and the object's id.
    Create,
    /// `vkEnumeratePhysicalDevices`: the type, the result, a present
    /// pointer, a `u32` count and the ids.
    Enumerate,
    /// `vkAllocateCommandBuffers`, `vkCreateGraphicsPipelines`: the type,
    /// the result, a count and the ids.
    Ids,
    /// `vkGetDeviceQueue2`: the type, a present pointer and the queue's id.
    Queue,
    /// `vkGetPhysicalDeviceMemoryProperties`: the type, a present pointer
    /// and the structure.
    MemoryProperties,
    /// `vkGetBufferMemoryRequirements`, `vkGetImageMemoryRequirements`: the
    /// type, a present pointer and the three fields.
    Requirements,
}

/// What went wrong writing or reading a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtocolError {
    /// A stream over the submission's bound.
    TooLong,
    /// A count that does not fit the wire's `u64`... or a length that is
    /// not a whole number of words.
    BadLength,
    /// A reply of another type than the command that was asked about.
    WrongReply { cmd_type: u32, got: u32 },
    /// A reply stream that ends before its last reply.
    Short,
    /// A count word that is not what the command's shape says.
    BadCount { cmd_type: u32, want: u64, got: u64 },
    /// A command field is outside the values its wire layout can encode.
    InvalidArgument,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::TooLong => f.write_str("venus: the command stream is over 64 KiB"),
            ProtocolError::BadLength => f.write_str("venus: a length is not a whole word"),
            ProtocolError::WrongReply { cmd_type, got } => {
                write!(f, "venus: command {cmd_type} got a reply of type {got}")
            }
            ProtocolError::Short => f.write_str("venus: the reply stream ends early"),
            ProtocolError::BadCount { cmd_type, want, got } => {
                write!(f, "venus: command {cmd_type} replied {got} where {want} was sent")
            }
            ProtocolError::InvalidArgument => f.write_str("venus: invalid command argument"),
        }
    }
}

/// A command-stream writer.  The commands' boundaries and reply shapes are
/// kept, so the reply stream is read against what was sent.
/// One command's place in a stream: its type, what its reply looks like,
/// where it starts, and how many elements its out-array holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mark {
    cmd_type: u32,
    shape: Shape,
    at: usize,
    out: usize,
}

#[derive(Clone, Debug)]
pub struct Cs {
    buf: Vec<u8>,
    marks: Vec<Mark>,
}

impl Default for Cs {
    fn default() -> Self {
        Self::new()
    }
}

/// A rectangle, as `VkRect2D`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A viewport, as `VkViewport`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub min_depth: f32,
    pub max_depth: f32,
}

/// `VkImageCreateInfo`, for a single-mip, single-layer 2D colour image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageCreateInfo {
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub usage: u32,
}

/// `VkPipelineRenderingCreateInfo`: the attachment formats a pipeline
/// built without a render pass draws into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderingFormat {
    pub color_format: u32,
}

/// One shader stage of a graphics pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShaderStage {
    /// `VK_SHADER_STAGE_VERTEX_BIT` or `VK_SHADER_STAGE_FRAGMENT_BIT`.
    pub stage: u32,
    pub module: u64,
}

/// `VkImageMemoryBarrier`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageBarrier {
    pub src_access: u32,
    pub dst_access: u32,
    pub old_layout: u32,
    pub new_layout: u32,
    pub image: u64,
}

/// `vkCmdCopyImageToBuffer` of one whole 2D image into a buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageToBuffer {
    pub image: u64,
    pub src_layout: u32,
    pub buffer: u64,
    pub buffer_offset: u64,
    pub width: u32,
    pub height: u32,
}

/// `VkRenderingInfo` for one colour attachment and no depth.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rendering {
    pub area: Rect,
    pub image_view: u64,
    pub image_layout: u32,
    pub clear: [f32; 4],
}

/// A graphics pipeline with two stages and everything else fixed: no
/// vertex input, a triangle list, one viewport and scissor set at record
/// time, no culling, one sample, no blending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphicsPipeline {
    pub layout: u64,
    pub vertex: ShaderStage,
    pub fragment: ShaderStage,
    pub color_format: u32,
}

/// One struct of a `pNext` chain: its `sType` and the writer of its body.
pub type PnextEntry<'a> = (i32, &'a dyn Fn(&mut Cs));

impl Cs {
    pub fn new() -> Self {
        Cs { buf: Vec::with_capacity(4096), marks: Vec::new() }
    }

    // -- the words ---------------------------------------------------------

    /// Begin a command and say what its reply looks like.
    pub fn begin(&mut self, cmd_type: u32, shape: Shape) {
        self.marks.push(Mark { cmd_type, shape, at: self.buf.len(), out: 0 });
        self.u32(cmd_type);
        self.u32(if shape == Shape::None { 0 } else { GENERATE_REPLY });
    }

    pub fn u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn i32(&mut self, value: i32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub fn f32(&mut self, value: f32) {
        self.buf.extend_from_slice(&value.to_bits().to_le_bytes());
    }

    pub fn flag(&mut self, on: bool) {
        self.u32(u32::from(on));
    }

    /// The `u64` count before an array's elements.
    pub fn count(&mut self, n: usize) -> Result<(), ProtocolError> {
        self.u64(u64::try_from(n).map_err(|_| ProtocolError::BadLength)?);
        Ok(())
    }

    /// An optional pointer: 0, or 1 and what follows it.
    pub fn ptr(&mut self, present: bool) {
        self.u64(u64::from(present));
    }

    /// An object handle: its id.
    pub fn id(&mut self, id: u64) {
        self.u64(id);
    }

    /// A string: 0 for NULL, else its length with the NUL and its bytes
    /// padded to four.
    pub fn string(&mut self, text: &str) -> Result<(), ProtocolError> {
        self.count(text.len() + 1)?;
        self.buf.extend_from_slice(text.as_bytes());
        self.buf.push(0);
        self.pad();
        Ok(())
    }

    /// A `pNext` chain: each struct's `1, sType`, the chain's end, then the
    /// bodies from the last to the first — the order the host reads them.
    pub fn pnext(&mut self, structs: &[PnextEntry<'_>]) {
        for (stype, _) in structs {
            self.ptr(true);
            self.i32(*stype);
        }
        self.ptr(false);
        for (_, body) in structs.iter().rev() {
            body(self);
        }
    }

    fn pad(&mut self) {
        while !self.buf.len().is_multiple_of(4) {
            self.buf.push(0);
        }
    }

    /// The last command begun asks for `n` array elements back.
    fn out(&mut self, n: usize) {
        if let Some(mark) = self.marks.last_mut() {
            mark.out = n;
        }
    }

    /// A `u32` array's count word, and nothing else when it is empty.
    fn u32s(&mut self, words: &[u32]) -> Result<(), ProtocolError> {
        self.count(words.len())?;
        for word in words {
            self.u32(*word);
        }
        Ok(())
    }

    // -- the words of the transport ---------------------------------------

    /// `vkSetReplyCommandStreamMESA`: where the replies go, in a blob of
    /// the host's own shared memory.
    pub fn set_reply_stream(&mut self, resource: u32, offset: u64, size: u64) {
        self.begin(cmd::SET_REPLY_COMMAND_STREAM_MESA, Shape::Unit);
        self.ptr(true);
        self.u32(resource);
        self.u64(offset);
        self.u64(size);
    }

    // -- instance and device ----------------------------------------------

    /// `vkCreateInstance`: no layers, no extensions.
    pub fn create_instance(&mut self, application: &str, api_version: u32, instance: u64) {
        self.begin(cmd::CREATE_INSTANCE, Shape::Create);
        self.ptr(true);
        self.i32(stype::INSTANCE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.ptr(true);
        self.i32(stype::APPLICATION_INFO);
        self.pnext(&[]);
        let _ = self.string(application);
        self.u32(0);
        self.ptr(false);
        self.u32(0);
        self.u32(api_version);
        self.u32(0);
        let _ = self.count(0);
        self.u32(0);
        let _ = self.count(0);
        self.ptr(false);
        self.ptr(true);
        self.id(instance);
    }

    /// `vkEnumeratePhysicalDevices`: one call, `ids` the writer chose for
    /// the physical devices, in the host's order, with room for as many as
    /// `ids` holds.  A host with more answers [`INCOMPLETE`] and fills the
    /// room; the reply's count says how many it gave.
    pub fn enumerate_physical_devices(
        &mut self,
        instance: u64,
        ids: &[u64],
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::ENUMERATE_PHYSICAL_DEVICES, Shape::Enumerate);
        self.out(ids.len());
        self.id(instance);
        self.ptr(true);
        self.u32(ids.len() as u32);
        self.count(ids.len())?;
        for id in ids {
            self.id(*id);
        }
        Ok(())
    }

    /// `vkGetPhysicalDeviceMemoryProperties`.
    pub fn get_physical_device_memory_properties(&mut self, physical_device: u64) {
        self.begin(cmd::GET_PHYSICAL_DEVICE_MEMORY_PROPERTIES, Shape::MemoryProperties);
        self.id(physical_device);
        self.ptr(true);
        // The out-struct's two arrays at their full sizes, each element
        // left for the host to fill.
        let _ = self.count(MAX_MEMORY_TYPES);
        let _ = self.count(MAX_MEMORY_HEAPS);
    }

    /// `vkCreateDevice` with one queue of family 0, no layers, the
    /// extensions named, and dynamic rendering's feature when asked.
    pub fn create_device(
        &mut self,
        physical_device: u64,
        device: u64,
        extensions: &[&str],
        dynamic_rendering: bool,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CREATE_DEVICE, Shape::Create);
        self.id(physical_device);
        self.ptr(true);
        self.i32(stype::DEVICE_CREATE_INFO);
        if dynamic_rendering {
            self.pnext(&[(stype::PHYSICAL_DEVICE_DYNAMIC_RENDERING_FEATURES, &|cs: &mut Cs| {
                cs.flag(true)
            })]);
        } else {
            self.pnext(&[]);
        }
        self.u32(0);
        self.u32(1);
        self.count(1)?;
        // An array's elements follow bare: no pointer word.
        self.i32(stype::DEVICE_QUEUE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(0);
        self.u32(1);
        self.count(1)?;
        self.f32(1.0);
        self.u32(0);
        self.count(0)?;
        self.u32(extensions.len() as u32);
        self.count(extensions.len())?;
        for name in extensions {
            self.string(name)?;
        }
        self.ptr(false);
        self.ptr(false);
        self.ptr(true);
        self.id(device);
        Ok(())
    }

    /// `vkGetDeviceQueue2` for queue `index` of family 0, on the ring
    /// `ring` (1..63, its own).
    pub fn get_device_queue2(&mut self, device: u64, index: u32, ring: u32, queue: u64) {
        self.begin(cmd::GET_DEVICE_QUEUE2, Shape::Queue);
        self.id(device);
        self.ptr(true);
        self.i32(stype::DEVICE_QUEUE_INFO_2);
        self.pnext(&[(stype::DEVICE_QUEUE_TIMELINE_INFO_MESA, &|cs: &mut Cs| cs.u32(ring))]);
        self.u32(0);
        self.u32(0);
        self.u32(index);
        self.ptr(true);
        self.id(queue);
    }

    // -- memory, buffers and images ---------------------------------------

    /// `vkCreateBuffer`, exclusive to the family.
    pub fn create_buffer(
        &mut self,
        device: u64,
        buffer: u64,
        size: u64,
        usage: u32,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CREATE_BUFFER, Shape::Create);
        self.id(device);
        self.ptr(true);
        self.i32(stype::BUFFER_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u64(size);
        self.u32(usage);
        self.u32(vk::SHARING_MODE_EXCLUSIVE);
        self.u32(0);
        self.count(0)?;
        self.ptr(false);
        self.ptr(true);
        self.id(buffer);
        Ok(())
    }

    /// `vkAllocateMemory` of `size` bytes on memory type `memory_type`,
    /// with nothing in its `pNext`.
    pub fn allocate_memory(
        &mut self,
        device: u64,
        memory: u64,
        size: u64,
        memory_type: u32,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::ALLOCATE_MEMORY, Shape::Create);
        self.id(device);
        self.ptr(true);
        self.i32(stype::MEMORY_ALLOCATE_INFO);
        self.pnext(&[]);
        self.u64(size);
        self.u32(memory_type);
        self.ptr(false);
        self.ptr(true);
        self.id(memory);
        Ok(())
    }

    pub fn bind_buffer_memory(&mut self, device: u64, buffer: u64, memory: u64, offset: u64) {
        self.begin(cmd::BIND_BUFFER_MEMORY, Shape::Result);
        self.id(device);
        self.id(buffer);
        self.id(memory);
        self.u64(offset);
    }

    /// `vkGetBufferMemoryRequirements`.
    pub fn get_buffer_memory_requirements(&mut self, device: u64, buffer: u64) {
        self.begin(cmd::GET_BUFFER_MEMORY_REQUIREMENTS, Shape::Requirements);
        self.id(device);
        self.id(buffer);
        self.ptr(true);
    }

    /// `vkGetImageMemoryRequirements`.
    pub fn get_image_memory_requirements(&mut self, device: u64, image: u64) {
        self.begin(cmd::GET_IMAGE_MEMORY_REQUIREMENTS, Shape::Requirements);
        self.id(device);
        self.id(image);
        self.ptr(true);
    }

    pub fn create_image(
        &mut self,
        device: u64,
        image: u64,
        info: &ImageCreateInfo,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CREATE_IMAGE, Shape::Create);
        self.id(device);
        self.ptr(true);
        self.i32(stype::IMAGE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(vk::IMAGE_TYPE_2D);
        self.u32(info.format);
        self.u32(info.width);
        self.u32(info.height);
        self.u32(1);
        self.u32(1);
        self.u32(1);
        self.u32(vk::SAMPLE_COUNT_1);
        self.u32(vk::IMAGE_TILING_OPTIMAL);
        self.u32(info.usage);
        self.u32(vk::SHARING_MODE_EXCLUSIVE);
        self.u32(0);
        self.count(0)?;
        self.u32(vk::IMAGE_LAYOUT_UNDEFINED);
        self.ptr(false);
        self.ptr(true);
        self.id(image);
        Ok(())
    }

    pub fn bind_image_memory(&mut self, device: u64, image: u64, memory: u64, offset: u64) {
        self.begin(cmd::BIND_IMAGE_MEMORY, Shape::Result);
        self.id(device);
        self.id(image);
        self.id(memory);
        self.u64(offset);
    }

    /// `vkCreateImageView` of the whole image as a 2D colour target, its
    /// components as they are.
    pub fn create_image_view(&mut self, device: u64, view: u64, image: u64, format: u32) {
        self.begin(cmd::CREATE_IMAGE_VIEW, Shape::Create);
        self.id(device);
        self.ptr(true);
        self.i32(stype::IMAGE_VIEW_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.id(image);
        self.u32(vk::IMAGE_VIEW_TYPE_2D);
        self.u32(format);
        for _ in 0..4 {
            self.u32(vk::COMPONENT_SWIZZLE_IDENTITY);
        }
        self.u32(vk::ASPECT_COLOR);
        self.u32(0);
        self.u32(1);
        self.u32(0);
        self.u32(1);
        self.ptr(false);
        self.ptr(true);
        self.id(view);
    }

    // -- shaders and pipelines --------------------------------------------

    /// `vkCreateShaderModule` of SPIR-V words.
    pub fn create_shader_module(
        &mut self,
        device: u64,
        module: u64,
        spirv: &[u32],
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CREATE_SHADER_MODULE, Shape::Create);
        self.id(device);
        self.ptr(true);
        self.i32(stype::SHADER_MODULE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u64(spirv.len() as u64 * 4);
        self.count(spirv.len())?;
        for word in spirv {
            self.u32(*word);
        }
        self.ptr(false);
        self.ptr(true);
        self.id(module);
        Ok(())
    }

    /// `vkCreatePipelineLayout` with no set layouts and no push constants.
    pub fn create_pipeline_layout(
        &mut self,
        device: u64,
        layout: u64,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CREATE_PIPELINE_LAYOUT, Shape::Create);
        self.id(device);
        self.ptr(true);
        self.i32(stype::PIPELINE_LAYOUT_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(0);
        self.count(0)?;
        self.u32(0);
        self.count(0)?;
        self.ptr(false);
        self.ptr(true);
        self.id(layout);
        Ok(())
    }

    /// `vkCreateGraphicsPipelines` of one pipeline built for dynamic
    /// rendering.
    pub fn create_graphics_pipeline(
        &mut self,
        device: u64,
        pipeline: u64,
        info: &GraphicsPipeline,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CREATE_GRAPHICS_PIPELINES, Shape::Ids);
        self.out(1);
        self.id(device);
        self.id(0);
        self.u32(1);
        self.count(1)?;
        self.i32(stype::GRAPHICS_PIPELINE_CREATE_INFO);
        self.pnext(&[(stype::PIPELINE_RENDERING_CREATE_INFO, &|cs: &mut Cs| {
            cs.u32(0);
            cs.u32(1);
            let _ = cs.count(1);
            cs.u32(info.color_format);
            cs.u32(vk::FORMAT_UNDEFINED);
            cs.u32(vk::FORMAT_UNDEFINED);
        })]);
        self.u32(0);
        let stages = [info.vertex, info.fragment];
        self.u32(stages.len() as u32);
        self.count(stages.len())?;
        for stage in &stages {
            self.i32(stype::PIPELINE_SHADER_STAGE_CREATE_INFO);
            self.pnext(&[]);
            self.u32(0);
            self.u32(stage.stage);
            self.id(stage.module);
            self.string("main")?;
            self.ptr(false);
        }
        self.ptr(true);
        self.i32(stype::PIPELINE_VERTEX_INPUT_STATE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(0);
        self.count(0)?;
        self.u32(0);
        self.count(0)?;
        self.ptr(true);
        self.i32(stype::PIPELINE_INPUT_ASSEMBLY_STATE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(vk::PRIMITIVE_TOPOLOGY_TRIANGLE_LIST);
        self.flag(false);
        self.ptr(false);
        self.ptr(true);
        self.i32(stype::PIPELINE_VIEWPORT_STATE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(1);
        self.count(0)?;
        self.u32(1);
        self.count(0)?;
        self.ptr(true);
        self.i32(stype::PIPELINE_RASTERIZATION_STATE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.flag(false);
        self.flag(false);
        self.u32(vk::POLYGON_MODE_FILL);
        self.u32(vk::CULL_MODE_NONE);
        self.u32(vk::FRONT_FACE_COUNTER_CLOCKWISE);
        self.flag(false);
        self.f32(0.0);
        self.f32(0.0);
        self.f32(0.0);
        self.f32(1.0);
        self.ptr(true);
        self.i32(stype::PIPELINE_MULTISAMPLE_STATE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(vk::SAMPLE_COUNT_1);
        self.flag(false);
        self.f32(1.0);
        self.count(0)?;
        self.flag(false);
        self.flag(false);
        self.ptr(false);
        self.ptr(true);
        self.i32(stype::PIPELINE_COLOR_BLEND_STATE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.flag(false);
        self.u32(0);
        self.u32(1);
        self.count(1)?;
        // `VkPipelineColorBlendAttachmentState`: no blending, and — its
        // eighth word — every colour component written.
        for _ in 0..7 {
            self.u32(0);
        }
        self.u32(vk::COLOR_COMPONENT_RGBA);
        self.count(4)?;
        for _ in 0..4 {
            self.f32(0.0);
        }
        self.ptr(true);
        self.i32(stype::PIPELINE_DYNAMIC_STATE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(2);
        self.u32s(&[vk::DYNAMIC_STATE_VIEWPORT, vk::DYNAMIC_STATE_SCISSOR])?;
        self.id(info.layout);
        self.id(0);
        self.u32(0);
        self.id(0);
        self.i32(-1);
        self.ptr(false);
        self.count(1)?;
        self.id(pipeline);
        Ok(())
    }

    // -- command buffers and fences ---------------------------------------

    pub fn create_command_pool(
        &mut self,
        device: u64,
        pool: u64,
        family: u32,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CREATE_COMMAND_POOL, Shape::Create);
        self.id(device);
        self.ptr(true);
        self.i32(stype::COMMAND_POOL_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.u32(family);
        self.ptr(false);
        self.ptr(true);
        self.id(pool);
        Ok(())
    }

    /// `vkAllocateCommandBuffers` of primary buffers.
    pub fn allocate_command_buffers(
        &mut self,
        device: u64,
        pool: u64,
        ids: &[u64],
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::ALLOCATE_COMMAND_BUFFERS, Shape::Ids);
        self.out(ids.len());
        self.id(device);
        self.ptr(true);
        self.i32(stype::COMMAND_BUFFER_ALLOCATE_INFO);
        self.pnext(&[]);
        self.id(pool);
        self.u32(0);
        self.u32(ids.len() as u32);
        self.count(ids.len())?;
        for id in ids {
            self.id(*id);
        }
        Ok(())
    }

    pub fn create_fence(&mut self, device: u64, fence: u64) -> Result<(), ProtocolError> {
        self.begin(cmd::CREATE_FENCE, Shape::Create);
        self.id(device);
        self.ptr(true);
        self.i32(stype::FENCE_CREATE_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.ptr(false);
        self.ptr(true);
        self.id(fence);
        Ok(())
    }

    pub fn begin_command_buffer(&mut self, command_buffer: u64, one_time: bool) {
        self.begin(cmd::BEGIN_COMMAND_BUFFER, Shape::Result);
        self.id(command_buffer);
        self.ptr(true);
        self.i32(stype::COMMAND_BUFFER_BEGIN_INFO);
        self.pnext(&[]);
        self.flag(one_time);
        self.ptr(false);
    }

    pub fn end_command_buffer(&mut self, command_buffer: u64) {
        self.begin(cmd::END_COMMAND_BUFFER, Shape::Result);
        self.id(command_buffer);
    }

    // -- what a command buffer records ------------------------------------

    /// `vkCmdPipelineBarrier` with image barriers only, across the
    /// families ignored.
    pub fn cmd_pipeline_barrier(
        &mut self,
        command_buffer: u64,
        src_stage: u32,
        dst_stage: u32,
        barriers: &[ImageBarrier],
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CMD_PIPELINE_BARRIER, Shape::Unit);
        self.id(command_buffer);
        self.u32(src_stage);
        self.u32(dst_stage);
        self.u32(0);
        self.u32(0);
        self.count(0)?;
        self.u32(0);
        self.count(0)?;
        self.u32(barriers.len() as u32);
        self.count(barriers.len())?;
        for barrier in barriers {
            self.i32(stype::IMAGE_MEMORY_BARRIER);
            self.ptr(false);
            self.u32(barrier.src_access);
            self.u32(barrier.dst_access);
            self.u32(barrier.old_layout);
            self.u32(barrier.new_layout);
            self.u32(vk::QUEUE_FAMILY_IGNORED);
            self.u32(vk::QUEUE_FAMILY_IGNORED);
            self.id(barrier.image);
            self.u32(vk::ASPECT_COLOR);
            self.u32(0);
            self.u32(1);
            self.u32(0);
            self.u32(1);
        }
        Ok(())
    }

    pub fn cmd_begin_rendering(
        &mut self,
        command_buffer: u64,
        rendering: &Rendering,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CMD_BEGIN_RENDERING, Shape::Unit);
        self.id(command_buffer);
        self.ptr(true);
        self.i32(stype::RENDERING_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.i32(rendering.area.x);
        self.i32(rendering.area.y);
        self.u32(rendering.area.width);
        self.u32(rendering.area.height);
        self.u32(1);
        self.u32(0);
        self.u32(1);
        self.count(1)?;
        self.i32(stype::RENDERING_ATTACHMENT_INFO);
        self.ptr(false);
        self.id(rendering.image_view);
        self.u32(rendering.image_layout);
        self.u32(vk::RESOLVE_MODE_NONE);
        self.id(0);
        self.u32(vk::IMAGE_LAYOUT_UNDEFINED);
        self.u32(vk::ATTACHMENT_LOAD_OP_CLEAR);
        self.u32(vk::ATTACHMENT_STORE_OP_STORE);
        // The clear value is two tagged unions: a colour, of floats.
        self.u32(0);
        self.u32(0);
        self.count(4)?;
        for component in &rendering.clear {
            self.f32(*component);
        }
        self.ptr(false);
        self.ptr(false);
        Ok(())
    }

    pub fn cmd_end_rendering(&mut self, command_buffer: u64) {
        self.begin(cmd::CMD_END_RENDERING, Shape::Unit);
        self.id(command_buffer);
    }

    pub fn cmd_bind_pipeline(&mut self, command_buffer: u64, pipeline: u64) {
        self.begin(cmd::CMD_BIND_PIPELINE, Shape::Unit);
        self.id(command_buffer);
        self.u32(vk::PIPELINE_BIND_POINT_GRAPHICS);
        self.id(pipeline);
    }

    pub fn cmd_set_viewport(
        &mut self,
        command_buffer: u64,
        viewport: &Viewport,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CMD_SET_VIEWPORT, Shape::Unit);
        self.id(command_buffer);
        self.u32(0);
        self.u32(1);
        self.count(1)?;
        self.f32(viewport.x);
        self.f32(viewport.y);
        self.f32(viewport.width);
        self.f32(viewport.height);
        self.f32(viewport.min_depth);
        self.f32(viewport.max_depth);
        Ok(())
    }

    pub fn cmd_set_scissor(
        &mut self,
        command_buffer: u64,
        rect: Rect,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CMD_SET_SCISSOR, Shape::Unit);
        self.id(command_buffer);
        self.u32(0);
        self.u32(1);
        self.count(1)?;
        self.i32(rect.x);
        self.i32(rect.y);
        self.u32(rect.width);
        self.u32(rect.height);
        Ok(())
    }

    pub fn cmd_draw(&mut self, command_buffer: u64, vertices: u32) {
        self.begin(cmd::CMD_DRAW, Shape::Unit);
        self.id(command_buffer);
        self.u32(vertices);
        self.u32(1);
        self.u32(0);
        self.u32(0);
    }

    /// `vkCmdCopyBufferToImage` with one or more standard
    /// `VkBufferImageCopy` regions.
    pub fn cmd_copy_buffer_to_image_regions(
        &mut self,
        command_buffer: u64,
        buffer: u64,
        image: u64,
        dst_image_layout: u32,
        regions: &[BufferImageCopy],
    ) -> Result<(), ProtocolError> {
        if regions.is_empty() {
            return Err(ProtocolError::InvalidArgument);
        }
        for region in regions {
            region.validate().map_err(|_| ProtocolError::InvalidArgument)?;
        }
        let region_count =
            u32::try_from(regions.len()).map_err(|_| ProtocolError::InvalidArgument)?;
        self.begin(cmd::CMD_COPY_BUFFER_TO_IMAGE, Shape::None);
        self.id(command_buffer);
        self.id(buffer);
        self.id(image);
        self.u32(dst_image_layout);
        self.u32(region_count);
        self.count(regions.len())?;
        for region in regions {
            self.u64(region.buffer_offset);
            self.u32(region.buffer_row_length);
            self.u32(region.buffer_image_height);
            self.u32(region.image_subresource.aspect_mask);
            self.u32(region.image_subresource.mip_level);
            self.u32(region.image_subresource.base_array_layer);
            self.u32(region.image_subresource.layer_count);
            self.i32(region.image_offset.x);
            self.i32(region.image_offset.y);
            self.i32(region.image_offset.z);
            self.u32(region.image_extent.width);
            self.u32(region.image_extent.height);
            self.u32(region.image_extent.depth);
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
    ) -> Result<(), ProtocolError> {
        self.cmd_copy_buffer_to_image_regions(
            command_buffer,
            buffer,
            image,
            dst_image_layout,
            regions,
        )
    }

    pub fn cmd_copy_image_to_buffer(
        &mut self,
        command_buffer: u64,
        copy: &ImageToBuffer,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::CMD_COPY_IMAGE_TO_BUFFER, Shape::Unit);
        self.id(command_buffer);
        self.id(copy.image);
        self.u32(copy.src_layout);
        self.id(copy.buffer);
        self.u32(1);
        self.count(1)?;
        self.u64(copy.buffer_offset);
        // Tightly packed: the buffer's rows are the image's.
        self.u32(0);
        self.u32(0);
        self.u32(vk::ASPECT_COLOR);
        self.u32(0);
        self.u32(0);
        self.u32(1);
        self.i32(0);
        self.i32(0);
        self.i32(0);
        self.u32(copy.width);
        self.u32(copy.height);
        self.u32(1);
        Ok(())
    }

    // -- submission and waiting -------------------------------------------

    /// `vkQueueSubmit` of the command buffers, one submit, with the fence
    /// signalled (0 for none).
    pub fn queue_submit(
        &mut self,
        queue: u64,
        command_buffers: &[u64],
        fence: u64,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::QUEUE_SUBMIT, Shape::Result);
        self.id(queue);
        self.u32(1);
        self.count(1)?;
        self.i32(stype::SUBMIT_INFO);
        self.pnext(&[]);
        self.u32(0);
        self.count(0)?;
        self.count(0)?;
        self.u32(command_buffers.len() as u32);
        self.count(command_buffers.len())?;
        for command_buffer in command_buffers {
            self.id(*command_buffer);
        }
        self.u32(0);
        self.count(0)?;
        self.id(fence);
        Ok(())
    }

    /// `vkWaitForFences` for all of them, for `timeout` nanoseconds
    /// (`u64::MAX` never times out).
    pub fn wait_for_fences(
        &mut self,
        device: u64,
        fences: &[u64],
        timeout: u64,
    ) -> Result<(), ProtocolError> {
        self.begin(cmd::WAIT_FOR_FENCES, Shape::Result);
        self.id(device);
        self.u32(fences.len() as u32);
        self.count(fences.len())?;
        for fence in fences {
            self.id(*fence);
        }
        self.flag(true);
        self.u64(timeout);
        Ok(())
    }

    // -- destruction ------------------------------------------------------

    /// The destroys of one object a device owns: `device`, the object, no
    /// allocator.
    pub fn destroy(&mut self, cmd_type: u32, device: u64, object: u64) {
        self.begin(cmd_type, Shape::Unit);
        self.id(device);
        self.id(object);
        self.ptr(false);
    }

    pub fn destroy_instance(&mut self, instance: u64) {
        self.begin(cmd::DESTROY_INSTANCE, Shape::Unit);
        self.id(instance);
        self.ptr(false);
    }

    pub fn destroy_device(&mut self, device: u64) {
        self.begin(cmd::DESTROY_DEVICE, Shape::Unit);
        self.id(device);
        self.ptr(false);
    }

    // -- the stream -------------------------------------------------------

    /// The stream, once whole.
    pub fn as_bytes(&self) -> Result<&[u8], ProtocolError> {
        if self.buf.is_empty() || !self.buf.len().is_multiple_of(4) {
            return Err(ProtocolError::BadLength);
        }
        if self.buf.len() > MAX_SUBMIT {
            return Err(ProtocolError::TooLong);
        }
        Ok(&self.buf)
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.marks.clear();
    }

    /// Each command's type, reply shape and length.
    pub fn commands(&self) -> Vec<(u32, Shape, usize)> {
        self.marks
            .iter()
            .enumerate()
            .map(|(i, mark)| {
                let end = self.marks.get(i + 1).map_or(self.buf.len(), |next| next.at);
                (mark.cmd_type, mark.shape, end - mark.at)
            })
            .collect()
    }

    /// The most the replies of this stream take: every command's fixed
    /// part, and each out-array as large as it was asked to be.  What the
    /// host writes is never more, so a load of this many bytes holds it.
    pub fn reply_len(&self) -> usize {
        self.marks
            .iter()
            .filter(|mark| mark.shape != Shape::None)
            .map(|mark| {
                4 + match mark.shape {
                    Shape::None | Shape::Unit => 0,
                    Shape::Result => 4,
                    Shape::Create => 4 + 8 + 8,
                    Shape::Queue => 8 + 8,
                    Shape::Ids => 4 + 8 + 8 * mark.out,
                    Shape::Enumerate => 4 + 8 + 4 + 8 + 8 * mark.out,
                    Shape::MemoryProperties => {
                        8 + 4 + 8 + MAX_MEMORY_TYPES * 8 + 4 + 8 + MAX_MEMORY_HEAPS * 12
                    }
                    Shape::Requirements => 8 + 8 + 8 + 4,
                }
            })
            .sum()
    }
}

/// One memory type as the host reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryType {
    pub property_flags: u32,
    pub heap_index: u32,
}

/// One memory heap as the host reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryHeap {
    pub size: u64,
    pub flags: u32,
}

/// `VkMemoryRequirements` as a reply carries it: what a buffer or an image
/// needs of the memory bound to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Requirements {
    pub size: u64,
    pub alignment: u64,
    pub memory_type_bits: u32,
}

impl Requirements {
    /// Whether the device lets memory type `memory_type` hold this object.
    pub fn allows(&self, memory_type: u32) -> bool {
        self.memory_type_bits & (1 << memory_type) != 0
    }
}

/// `VkPhysicalDeviceMemoryProperties` as a reply carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryProperties {
    pub memory_types: Vec<MemoryType>,
    pub memory_heaps: Vec<MemoryHeap>,
}

impl MemoryProperties {
    /// The first type holding every flag in `wanted`, if the device has one.
    pub fn find_type(&self, wanted: u32) -> Option<u32> {
        self.memory_types
            .iter()
            .position(|ty| ty.property_flags & wanted == wanted)
            .map(|index| index as u32)
    }
}

/// One command's reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub cmd_type: u32,
    /// The `VkResult` where the command has one.
    pub ret: Option<i32>,
    /// The id a create, or `vkGetDeviceQueue2`, returned.
    pub id: Option<u64>,
    /// The ids an array out-parameter returned.
    pub ids: Vec<u64>,
    /// `vkEnumeratePhysicalDevices`' count.
    pub count: Option<u32>,
    /// `vkGetPhysicalDeviceMemoryProperties`' answer.
    pub memory: Option<MemoryProperties>,
    /// `vkGetBufferMemoryRequirements`' and `vkGetImageMemoryRequirements`'
    /// answer.
    pub requirements: Option<Requirements>,
}

impl Reply {
    /// Whether the command succeeded.
    pub fn is_ok(&self) -> bool {
        self.ret.is_none_or(|ret| ret == SUCCESS)
    }
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], ProtocolError> {
        let end = self.at.checked_add(n).ok_or(ProtocolError::Short)?;
        let out = self.bytes.get(self.at..end).ok_or(ProtocolError::Short)?;
        self.at = end;
        Ok(out)
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4")))
    }

    fn i32(&mut self) -> Result<i32, ProtocolError> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().expect("4")))
    }

    fn u64(&mut self) -> Result<u64, ProtocolError> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8")))
    }

    /// A present pointer: the reply has it or is not this command's.
    fn present(&mut self, cmd_type: u32) -> Result<(), ProtocolError> {
        match self.u64()? {
            0 => Err(ProtocolError::WrongReply { cmd_type, got: 0 }),
            _ => Ok(()),
        }
    }

    fn ids(&mut self, count: u64) -> Result<Vec<u64>, ProtocolError> {
        let mut ids = Vec::with_capacity(count.min(1024) as usize);
        for _ in 0..count {
            ids.push(self.u64()?);
        }
        Ok(ids)
    }
}

/// Read the replies of every command of `cs` that asked for one, in their
/// order, from the start of `bytes`.
pub fn read_replies(cs: &Cs, bytes: &[u8]) -> Result<Vec<Reply>, ProtocolError> {
    let mut cur = Cursor { bytes, at: 0 };
    let mut replies = Vec::new();
    for mark in &cs.marks {
        let (cmd_type, shape) = (mark.cmd_type, mark.shape);
        if shape == Shape::None {
            continue;
        }
        let got = cur.u32()?;
        if got != cmd_type {
            return Err(ProtocolError::WrongReply { cmd_type, got });
        }
        let mut reply = Reply {
            cmd_type,
            ret: None,
            id: None,
            ids: Vec::new(),
            count: None,
            memory: None,
            requirements: None,
        };
        match shape {
            Shape::None | Shape::Unit => {}
            Shape::Result => reply.ret = Some(cur.i32()?),
            Shape::Create => {
                reply.ret = Some(cur.i32()?);
                cur.present(cmd_type)?;
                reply.id = Some(cur.u64()?);
            }
            Shape::Queue => {
                cur.present(cmd_type)?;
                reply.id = Some(cur.u64()?);
            }
            Shape::Requirements => {
                cur.present(cmd_type)?;
                reply.requirements = Some(Requirements {
                    size: cur.u64()?,
                    alignment: cur.u64()?,
                    memory_type_bits: cur.u32()?,
                });
            }
            Shape::Ids => {
                reply.ret = Some(cur.i32()?);
                let count = cur.u64()?;
                reply.ids = cur.ids(count)?;
            }
            Shape::Enumerate => {
                reply.ret = Some(cur.i32()?);
                cur.present(cmd_type)?;
                let count = cur.u32()?;
                let size = cur.u64()?;
                if u64::from(count) != size {
                    return Err(ProtocolError::BadCount {
                        cmd_type,
                        want: u64::from(count),
                        got: size,
                    });
                }
                reply.count = Some(count);
                reply.ids = cur.ids(size)?;
            }
            Shape::MemoryProperties => {
                cur.present(cmd_type)?;
                let types = cur.u32()?;
                let mut memory =
                    MemoryProperties { memory_types: Vec::new(), memory_heaps: Vec::new() };
                let size = cur.u64()?;
                if size != MAX_MEMORY_TYPES as u64 {
                    return Err(ProtocolError::BadCount {
                        cmd_type,
                        want: MAX_MEMORY_TYPES as u64,
                        got: size,
                    });
                }
                for _ in 0..size {
                    memory
                        .memory_types
                        .push(MemoryType { property_flags: cur.u32()?, heap_index: cur.u32()? });
                }
                let heaps = cur.u32()?;
                let size = cur.u64()?;
                if size != MAX_MEMORY_HEAPS as u64 {
                    return Err(ProtocolError::BadCount {
                        cmd_type,
                        want: MAX_MEMORY_HEAPS as u64,
                        got: size,
                    });
                }
                for _ in 0..size {
                    memory.memory_heaps.push(MemoryHeap { size: cur.u64()?, flags: cur.u32()? });
                }
                memory.memory_types.truncate(types.min(MAX_MEMORY_TYPES as u32) as usize);
                memory.memory_heaps.truncate(heaps.min(MAX_MEMORY_HEAPS as u32) as usize);
                reply.memory = Some(memory);
            }
        }
        replies.push(reply);
    }
    Ok(replies)
}
