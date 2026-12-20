//! GFX-05's plan: the batches a run sends, and the check on the frame.
//!
//! Five batches, each one submission of the wire protocol
//! ([`r9_venus::protocol`]): the instance, its physical device and the
//! memory types; the device with the frame's buffer and image, and what the
//! device says each needs of its memory; the two memories — sized as the
//! device asked — and everything else a frame needs; the frame — a triangle
//! into an image, the image copied into a host-visible memory, submitted and
//! waited for inside the submission; and the teardown.  Between the third
//! and the fourth the kernel is asked to export that memory as a blob, and
//! after the fourth the frame's bytes are read back from it and checked.
//! Each method appends its commands to the batch the client began.  The
//! same plan is what the host tests run through the host's own decoders.

#![forbid(unsafe_code)]

use std::vec::Vec;

use r9_venus::protocol::{
    Cs, GraphicsPipeline, ImageBarrier, ImageCreateInfo, ImageToBuffer, ProtocolError, Rect,
    Rendering, Reply, Requirements, ShaderStage, Viewport, cmd, vk,
};

/// The frame's side, in pixels.
pub const DEFAULT_SIDE: u32 = 128;

/// The largest side: the readback is `4 · side²` bytes, and the host
/// memory aperture holds what it holds.
pub const MAX_SIDE: u32 = 256;

/// What the frame is cleared to: a dark blue, opaque.
pub const CLEAR: [f32; 4] = [0.0, 0.0, 0.25, 1.0];

/// The three vertices' colours, as the shaders carry them.
pub const VERTICES: [[f32; 3]; 3] = [[1.0, 0.2, 0.2], [0.2, 1.0, 0.3], [0.2, 0.2, 1.0]];

const VERTEX: &[u8] = include_bytes!("shaders/triangle.vert.spv");
const FRAGMENT: &[u8] = include_bytes!("shaders/triangle.frag.spv");

/// The image's colour format, and with it the order of a pixel's bytes in
/// the readback blob: `B8G8R8A8_UNORM`, the one scanout format both
/// architectures' desktop kernels bind (T5), a word in memory B, G, R, A.
/// The kernel draws the blob's bytes as they are.  (The portable x86_64
/// kernel's scanout reads A, B, G, R: a draw there swaps red and blue.)
pub const COLOUR_FORMAT: u32 = vk::B8G8R8A8_UNORM;

/// A colour as the scanout's four bytes: B, G, R, A.
pub fn to_bytes(colour: [f32; 4]) -> [u8; 4] {
    let [r, g, b, a] = colour.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
    [b, g, r, a]
}

/// How many physical devices one enumeration has room for.  The frame's
/// device is the host's first; a host with more answers `VK_INCOMPLETE`.
pub const PHYSICAL_DEVICE_ROOM: usize = 8;

/// The object ids, as a run numbers them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ids {
    pub instance: u64,
    /// The frame's physical device: the host's first.
    pub physical_device: u64,
    /// Room for the host's other physical devices, which the frame does
    /// not use.
    pub other_physical_devices: [u64; PHYSICAL_DEVICE_ROOM - 1],
    pub device: u64,
    pub queue: u64,
    pub buffer: u64,
    pub memory: u64,
    pub image: u64,
    pub image_memory: u64,
    pub view: u64,
    pub vertex: u64,
    pub fragment: u64,
    pub layout: u64,
    pub pipeline: u64,
    pub pool: u64,
    pub command_buffer: u64,
    pub fence: u64,
}

impl Ids {
    /// Number them from `next`, in the order they are created.
    pub fn number(mut next: impl FnMut() -> u64) -> Self {
        Ids {
            instance: next(),
            physical_device: next(),
            other_physical_devices: [(); PHYSICAL_DEVICE_ROOM - 1].map(|_| next()),
            device: next(),
            queue: next(),
            buffer: next(),
            memory: next(),
            image: next(),
            image_memory: next(),
            view: next(),
            vertex: next(),
            fragment: next(),
            layout: next(),
            pipeline: next(),
            pool: next(),
            command_buffer: next(),
            fence: next(),
        }
    }

    /// The ids one enumeration offers: the frame's device first.
    pub fn physical_devices(&self) -> [u64; PHYSICAL_DEVICE_ROOM] {
        let mut ids = [self.physical_device; PHYSICAL_DEVICE_ROOM];
        ids[1..].copy_from_slice(&self.other_physical_devices);
        ids
    }
}

/// The plan of one run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub ids: Ids,
    /// The frame's side, in pixels.
    pub side: u32,
}

/// What the device says the frame's buffer and image need of the memories
/// bound to them — Vulkan asks that each be allocated this much, whatever
/// its pixels alone would take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Needs {
    pub buffer: Requirements,
    pub image: Requirements,
}

impl Needs {
    /// The two answers, as the second batch's replies carry them: the
    /// buffer's first, the image's second, and nothing else asked.
    pub fn from_replies(replies: &[Reply]) -> Result<Self, String> {
        let mut asked = replies.iter().filter(|reply| reply.requirements.is_some());
        let missing = || {
            "the buffer's and the image's memory requirements did not come back, in that order"
                .to_owned()
        };
        let (buffer, image) = match (asked.next(), asked.next()) {
            (
                Some(Reply {
                    cmd_type: cmd::GET_BUFFER_MEMORY_REQUIREMENTS,
                    requirements: Some(buffer),
                    ..
                }),
                Some(Reply {
                    cmd_type: cmd::GET_IMAGE_MEMORY_REQUIREMENTS,
                    requirements: Some(image),
                    ..
                }),
            ) => (*buffer, *image),
            _ => return Err(missing()),
        };
        if asked.next().is_some() {
            return Err(missing());
        }
        Ok(Needs { buffer, image })
    }
}

impl Plan {
    pub fn new(ids: Ids, side: u32) -> Result<Self, String> {
        if side == 0 || side > MAX_SIDE {
            return Err(format!("a side of {side}: want 1 to {MAX_SIDE}"));
        }
        Ok(Plan { ids, side })
    }

    /// The frame's bytes: `side · side · 4`.
    pub fn bytes(&self) -> u64 {
        u64::from(self.side) * u64::from(self.side) * 4
    }

    fn spirv(bytes: &[u8]) -> Vec<u32> {
        bytes.chunks_exact(4).map(|word| u32::from_le_bytes(word.try_into().expect("4"))).collect()
    }

    /// The first batch: the instance, its physical devices — the frame's is
    /// the first — and the memory types.
    pub fn first(&self, cs: &mut Cs) -> Result<(), ProtocolError> {
        cs.create_instance("gfx05", vk::API_VERSION_1_1, self.ids.instance);
        cs.enumerate_physical_devices(self.ids.instance, &self.ids.physical_devices())?;
        cs.get_physical_device_memory_properties(self.ids.physical_device);
        Ok(())
    }

    /// The second: the device, the frame's buffer and image, and what the
    /// device says each needs of its memory.
    pub fn device_objects(&self, cs: &mut Cs) -> Result<(), ProtocolError> {
        let ids = self.ids;
        cs.create_device(ids.physical_device, ids.device, &["VK_KHR_dynamic_rendering"], true)?;
        cs.get_device_queue2(ids.device, 0, 1, ids.queue);
        cs.create_buffer(ids.device, ids.buffer, self.bytes(), vk::BUFFER_USAGE_TRANSFER_DST)?;
        cs.create_image(
            ids.device,
            ids.image,
            &ImageCreateInfo {
                format: COLOUR_FORMAT,
                width: self.side,
                height: self.side,
                usage: vk::IMAGE_USAGE_COLOR_ATTACHMENT | vk::IMAGE_USAGE_TRANSFER_SRC,
            },
        )?;
        cs.get_buffer_memory_requirements(ids.device, ids.buffer);
        cs.get_image_memory_requirements(ids.device, ids.image);
        Ok(())
    }

    /// The third: the two memories, each as large as the device asked, and
    /// everything else the frame needs.
    pub fn memory_objects(
        &self,
        cs: &mut Cs,
        memory_type: u32,
        needs: Needs,
    ) -> Result<(), ProtocolError> {
        let ids = self.ids;
        cs.allocate_memory(ids.device, ids.memory, needs.buffer.size, memory_type)?;
        cs.bind_buffer_memory(ids.device, ids.buffer, ids.memory, 0);
        cs.allocate_memory(ids.device, ids.image_memory, needs.image.size, memory_type)?;
        cs.bind_image_memory(ids.device, ids.image, ids.image_memory, 0);
        cs.create_image_view(ids.device, ids.view, ids.image, COLOUR_FORMAT);
        cs.create_shader_module(ids.device, ids.vertex, &Self::spirv(VERTEX))?;
        cs.create_shader_module(ids.device, ids.fragment, &Self::spirv(FRAGMENT))?;
        cs.create_pipeline_layout(ids.device, ids.layout)?;
        cs.create_graphics_pipeline(
            ids.device,
            ids.pipeline,
            &GraphicsPipeline {
                layout: ids.layout,
                vertex: ShaderStage { stage: vk::SHADER_STAGE_VERTEX, module: ids.vertex },
                fragment: ShaderStage { stage: vk::SHADER_STAGE_FRAGMENT, module: ids.fragment },
                color_format: COLOUR_FORMAT,
            },
        )?;
        cs.create_command_pool(ids.device, ids.pool, 0)?;
        cs.allocate_command_buffers(ids.device, ids.pool, &[ids.command_buffer])?;
        cs.create_fence(ids.device, ids.fence)?;
        Ok(())
    }

    /// The fourth: the frame, submitted and waited for inside the submission.
    pub fn frame(&self, cs: &mut Cs) -> Result<(), ProtocolError> {
        let ids = self.ids;
        let side = self.side;
        let whole = Rect { x: 0, y: 0, width: side, height: side };
        cs.begin_command_buffer(ids.command_buffer, true);
        cs.cmd_pipeline_barrier(
            ids.command_buffer,
            vk::PIPELINE_STAGE_TOP_OF_PIPE,
            vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT,
            &[ImageBarrier {
                src_access: 0,
                dst_access: vk::ACCESS_COLOR_ATTACHMENT_WRITE,
                old_layout: vk::IMAGE_LAYOUT_UNDEFINED,
                new_layout: vk::IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                image: ids.image,
            }],
        )?;
        cs.cmd_begin_rendering(
            ids.command_buffer,
            &Rendering {
                area: whole,
                image_view: ids.view,
                image_layout: vk::IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                clear: CLEAR,
            },
        )?;
        cs.cmd_bind_pipeline(ids.command_buffer, ids.pipeline);
        cs.cmd_set_viewport(
            ids.command_buffer,
            &Viewport {
                x: 0.0,
                y: 0.0,
                width: side as f32,
                height: side as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            },
        )?;
        cs.cmd_set_scissor(ids.command_buffer, whole)?;
        cs.cmd_draw(ids.command_buffer, 3);
        cs.cmd_end_rendering(ids.command_buffer);
        cs.cmd_pipeline_barrier(
            ids.command_buffer,
            vk::PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT,
            vk::PIPELINE_STAGE_TRANSFER,
            &[ImageBarrier {
                src_access: vk::ACCESS_COLOR_ATTACHMENT_WRITE,
                dst_access: vk::ACCESS_TRANSFER_READ,
                old_layout: vk::IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
                new_layout: vk::IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                image: ids.image,
            }],
        )?;
        cs.cmd_copy_image_to_buffer(
            ids.command_buffer,
            &ImageToBuffer {
                image: ids.image,
                src_layout: vk::IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                buffer: ids.buffer,
                buffer_offset: 0,
                width: side,
                height: side,
            },
        )?;
        cs.end_command_buffer(ids.command_buffer);
        cs.queue_submit(ids.queue, &[ids.command_buffer], ids.fence)?;
        cs.wait_for_fences(ids.device, &[ids.fence], u64::MAX)
    }

    /// The fifth: everything destroyed, in the order Vulkan asks for.
    pub fn teardown(&self, cs: &mut Cs) {
        let ids = self.ids;
        cs.destroy(cmd::DESTROY_FENCE, ids.device, ids.fence);
        cs.destroy(cmd::DESTROY_COMMAND_POOL, ids.device, ids.pool);
        cs.destroy(cmd::DESTROY_PIPELINE, ids.device, ids.pipeline);
        cs.destroy(cmd::DESTROY_PIPELINE_LAYOUT, ids.device, ids.layout);
        cs.destroy(cmd::DESTROY_SHADER_MODULE, ids.device, ids.vertex);
        cs.destroy(cmd::DESTROY_SHADER_MODULE, ids.device, ids.fragment);
        cs.destroy(cmd::DESTROY_IMAGE_VIEW, ids.device, ids.view);
        cs.destroy(cmd::DESTROY_IMAGE, ids.device, ids.image);
        cs.destroy(cmd::DESTROY_BUFFER, ids.device, ids.buffer);
        cs.destroy(cmd::FREE_MEMORY, ids.device, ids.memory);
        cs.destroy(cmd::FREE_MEMORY, ids.device, ids.image_memory);
        cs.destroy_device(ids.device);
        cs.destroy_instance(ids.instance);
    }

    /// One pixel of the readback, as the scanout reads its four bytes.
    pub fn pixel(&self, pixels: &[u8], x: u32, y: u32) -> [u8; 4] {
        let at = (y * self.side + x) as usize * 4;
        pixels[at..at + 4].try_into().expect("a pixel")
    }

    /// Whether the frame is the triangle: the corner is the clear colour,
    /// and the centre the three vertices' average — the triangle stands
    /// about the centre, so its centroid is the centre pixel.  What is
    /// read back is returned for the run to print.
    pub fn check(&self, pixels: &[u8]) -> Result<[String; 3], String> {
        if pixels.len() != self.bytes() as usize {
            return Err(format!("{} bytes read back, the frame is {}", pixels.len(), self.bytes()));
        }
        let clear = to_bytes(CLEAR);
        let sum = |i: usize| (VERTICES[0][i] + VERTICES[1][i] + VERTICES[2][i]) / 3.0;
        let centre = to_bytes([sum(0), sum(1), sum(2), 1.0]);
        let (corner, middle) =
            (self.pixel(pixels, 0, 0), self.pixel(pixels, self.side / 2, self.side / 2));
        let hex = |p: [u8; 4]| format!("{:02x} {:02x} {:02x} {:02x}", p[0], p[1], p[2], p[3]);
        let near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 8);
        if !near(corner, clear) {
            return Err(format!(
                "the corner pixel is {}, the clear colour {}",
                hex(corner),
                hex(clear)
            ));
        }
        if !near(middle, centre) {
            return Err(format!(
                "the centre pixel is {}, the triangle's {}",
                hex(middle),
                hex(centre)
            ));
        }
        Ok([
            format!("the corner pixel is {} (the clear colour)", hex(corner)),
            format!("the centre pixel is {} (the three vertices' average)", hex(middle)),
            format!("{} bytes read back", pixels.len()),
        ])
    }
}
