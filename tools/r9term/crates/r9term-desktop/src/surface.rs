//! wgpu Metal/Vulkan presentation and a headless mirror for tests.

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

use r9term_draw::devdraw_srv::{FramePresenter, Rect};
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::host::DesktopEvent;

/// wgpu's texture upload row alignment.
pub const COPY_BYTES_PER_ROW_ALIGNMENT: usize = 256;

/// One complete or incremental desktop frame.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Frame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Tightly packed RGBA8 pixels.
    pub rgba: Vec<u8>,
    /// The rectangles the producer changed.
    pub dirty: Vec<Rect>,
    /// Monotonic publish generation.
    pub generation: u64,
}

/// The cross-thread frame slot between DevDraw and the event loop.
pub struct FrameMailbox {
    state: Mutex<MailboxState>,
    proxy: Mutex<Option<EventLoopProxy<DesktopEvent>>>,
}

struct MailboxState {
    frame: Frame,
    pending: bool,
}

impl Default for FrameMailbox {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameMailbox {
    /// An empty mailbox.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(MailboxState { frame: Frame::default(), pending: false }),
            proxy: Mutex::new(None),
        }
    }

    /// Install the event-loop proxy used for damage wakeups.
    pub fn set_proxy(&self, proxy: EventLoopProxy<DesktopEvent>) {
        *self.proxy.lock().unwrap_or_else(|error| error.into_inner()) = Some(proxy);
    }

    /// Send one event to the window loop, if a proxy is installed.
    pub fn notify(&self, event: DesktopEvent) {
        if let Some(proxy) = self.proxy.lock().unwrap_or_else(|error| error.into_inner()).as_ref() {
            let _ = proxy.send_event(event);
        }
    }

    /// Publish a frame and request a redraw.
    pub fn publish(&self, width: u32, height: u32, rgba: &[u8], dirty: &[Rect]) {
        let needed = width as usize * height as usize * 4;
        if width == 0 || height == 0 || rgba.len() < needed {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.frame.width = width;
        state.frame.height = height;
        state.frame.rgba.clear();
        state.frame.rgba.extend_from_slice(&rgba[..needed]);
        state.frame.dirty.clear();
        state.frame.dirty.extend_from_slice(dirty);
        state.frame.generation = state.frame.generation.saturating_add(1);
        state.pending = true;
        drop(state);
        self.notify(DesktopEvent::Damage);
    }

    /// Take the pending frame, if a producer published one.
    pub fn take(&self) -> Option<Frame> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.pending {
            return None;
        }
        state.pending = false;
        Some(std::mem::take(&mut state.frame))
    }

    /// The latest frame without clearing it.
    pub fn snapshot(&self) -> Frame {
        self.state.lock().unwrap_or_else(|error| error.into_inner()).frame.clone()
    }
}

/// A wgpu presenter error.
#[derive(Debug)]
pub enum PresenterError {
    /// The window could not back a surface.
    SurfaceUnavailable,
    /// No adapter matched the surface.
    NoAdapter,
    /// The device could not be created.
    NoDevice,
    /// The surface format was missing.
    NoFormat,
}

impl std::fmt::Display for PresenterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SurfaceUnavailable => "could not create a wgpu surface",
            Self::NoAdapter => "no wgpu adapter supports the surface",
            Self::NoDevice => "wgpu device creation failed",
            Self::NoFormat => "the surface exposed no texture format",
        })
    }
}

impl std::error::Error for PresenterError {}

const FULLSCREEN_BLIT_WGSL: &str = r#"
struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    let x = f32((vid << 1u) & 2u);
    let y = f32(vid & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@group(0) @binding(0) var screen_tex: texture_2d<f32>;
@group(0) @binding(1) var screen_smp: sampler;

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    return textureSample(screen_tex, screen_smp, in.uv);
}
"#;

/// The live Metal/Vulkan swapchain.
pub struct DesktopSurface {
    _instance: wgpu::Instance,
    _window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    screen: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    staging: Vec<u8>,
}

impl DesktopSurface {
    /// Bind a window and build the blit pipeline.
    pub fn new(window: Arc<Window>, width: u32, height: u32) -> Result<Self, PresenterError> {
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::all(),
            ..Default::default()
        });
        let surface = instance
            .create_surface(window.clone())
            .map_err(|_| PresenterError::SurfaceUnavailable)?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))
        .ok_or(PresenterError::NoAdapter)?;
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("r9term-desktop-device"),
                required_features: wgpu::Features::empty(),
                required_limits: adapter.limits(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            },
            None,
        ))
        .map_err(|_| PresenterError::NoDevice)?;

        let capabilities = surface.get_capabilities(&adapter);
        let format = capabilities
            .formats
            .iter()
            .copied()
            .find(|format| format.is_srgb())
            .or_else(|| capabilities.formats.first().copied())
            .ok_or(PresenterError::NoFormat)?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: width.max(1),
            height: height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: capabilities.alpha_modes[0],
            view_formats: Vec::new(),
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("r9term-screen-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("r9term-nearest"),
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let screen = create_screen_texture(&device, config.width, config.height, format);
        let bind_group = create_bind_group(&device, &layout, &screen, &sampler);
        let pipeline = create_pipeline(&device, &layout, format);

        Ok(Self {
            _instance: instance,
            _window: window,
            surface,
            device,
            queue,
            config,
            pipeline,
            layout,
            sampler,
            screen,
            bind_group,
            staging: Vec::new(),
        })
    }

    /// The configured swapchain size.
    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Reconfigure after a window resize or scale-factor change.
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.config.width, self.config.height) {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
        self.screen = create_screen_texture(&self.device, width, height, self.config.format);
        self.bind_group =
            create_bind_group(&self.device, &self.layout, &self.screen, &self.sampler);
    }

    /// Upload one RGBA frame and blit it to the swapchain.
    pub fn present(&mut self, width: u32, height: u32, rgba: &[u8]) {
        let source_row = width as usize * 4;
        let width = width.min(self.config.width);
        let height = height.min(self.config.height);
        if width == 0 || height == 0 {
            return;
        }
        let needed = source_row * height as usize;
        if rgba.len() < needed {
            return;
        }
        let row = width as usize * 4;
        let padded = (row + COPY_BYTES_PER_ROW_ALIGNMENT - 1) & !(COPY_BYTES_PER_ROW_ALIGNMENT - 1);
        let staged = padded * height as usize;
        if self.staging.len() < staged {
            self.staging.resize(staged, 0);
        }
        for y in 0..height as usize {
            let src = y * source_row;
            let dst = y * padded;
            self.staging[dst..dst + row].copy_from_slice(&rgba[src..src + row]);
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.screen,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.staging[..staged],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );

        let frame = match self.surface.get_current_texture() {
            Ok(frame) => frame,
            Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                self.surface.configure(&self.device, &self.config);
                return;
            }
            Err(_) => return,
        };
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("r9term-desktop-enc"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("r9term-desktop-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit(std::iter::once(encoder.finish()));
        frame.present();
    }
}

fn create_screen_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    surface_format: wgpu::TextureFormat,
) -> wgpu::Texture {
    let format = if surface_format.is_srgb() {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("r9term-screen"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn create_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    texture: &wgpu::Texture,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("r9term-screen-bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

fn create_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("r9term-blit"),
        source: wgpu::ShaderSource::Wgsl(FULLSCREEN_BLIT_WGSL.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("r9term-blit-pl"),
        bind_group_layouts: &[layout],
        push_constant_ranges: &[],
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("r9term-blit-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    })
}

/// A CPU mirror used for headless tests and as the offscreen fallback.
#[derive(Debug)]
pub struct HeadlessSurface {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    dirty: Vec<Rect>,
    presented: Vec<Rect>,
    frames: u64,
}

impl Default for HeadlessSurface {
    fn default() -> Self {
        Self::new(1, 1)
    }
}

impl HeadlessSurface {
    /// A zeroed mirror.
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
            dirty: Vec::new(),
            presented: Vec::new(),
            frames: 0,
        }
    }

    /// The mirror size.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The RGBA pixels.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The rectangles presented by the last flush.
    pub fn last_dirty(&self) -> &[Rect] {
        &self.presented
    }

    /// The presentation count.
    pub fn frame_count(&self) -> u64 {
        self.frames
    }

    fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.width, self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        self.pixels = vec![0; width as usize * height as usize * 4];
        self.dirty.clear();
        self.presented.clear();
    }
}

impl FramePresenter for HeadlessSurface {
    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    ) {
        if screen_width == 0 || screen_height == 0 {
            return;
        }
        let expected = screen_width as usize * screen_height as usize * 4;
        if screen_rgba.len() < expected {
            return;
        }
        self.resize(screen_width, screen_height);
        let bounds = Rect::from_coords(0, 0, screen_width as i32, screen_height as i32);
        for rect in dirty_rects {
            let Some(clipped) = rect.intersect(bounds) else { continue };
            let row_bytes = clipped.dx() as usize * 4;
            let src_stride = screen_width as usize * 4;
            let dst_stride = self.width as usize * 4;
            for row in 0..clipped.dy() as usize {
                let src = (clipped.min.y as usize + row) * src_stride + clipped.min.x as usize * 4;
                let dst = (clipped.min.y as usize + row) * dst_stride + clipped.min.x as usize * 4;
                self.pixels[dst..dst + row_bytes]
                    .copy_from_slice(&screen_rgba[src..src + row_bytes]);
            }
            self.dirty.push(clipped);
        }
        self.frames = self.frames.saturating_add(1);
        self.presented = std::mem::take(&mut self.dirty);
    }
}

/// A `FramePresenter` that caches a full raster and feeds the mailbox.
pub struct MailboxPresenter {
    mailbox: Arc<FrameMailbox>,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl MailboxPresenter {
    /// Wrap one mailbox.
    pub fn new(mailbox: Arc<FrameMailbox>) -> Self {
        Self { mailbox, width: 0, height: 0, rgba: Vec::new() }
    }
}

impl FramePresenter for MailboxPresenter {
    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    ) {
        if screen_width == 0 || screen_height == 0 {
            return;
        }
        let expected = screen_width as usize * screen_height as usize * 4;
        if screen_rgba.len() < expected {
            return;
        }
        if (screen_width, screen_height) != (self.width, self.height) {
            self.width = screen_width;
            self.height = screen_height;
            self.rgba = vec![0; expected];
        }
        let bounds = Rect::from_coords(0, 0, screen_width as i32, screen_height as i32);
        for rect in dirty_rects {
            let Some(clipped) = rect.intersect(bounds) else { continue };
            let row_bytes = clipped.dx() as usize * 4;
            let stride = screen_width as usize * 4;
            for row in 0..clipped.dy() as usize {
                let src = (clipped.min.y as usize + row) * stride + clipped.min.x as usize * 4;
                let dst = src;
                self.rgba[dst..dst + row_bytes].copy_from_slice(&screen_rgba[src..src + row_bytes]);
            }
        }
        self.mailbox.publish(self.width, self.height, &self.rgba, dirty_rects);
    }
}

/// A one-shot channel-backed presenter for headless round-trip tests.
pub type PresentedFrame = (u32, u32, Vec<u8>, Vec<Rect>);

pub struct ChannelPresenter {
    sender: Mutex<Option<std::sync::mpsc::Sender<PresentedFrame>>>,
}

impl ChannelPresenter {
    /// Build a presenter and its receiving half.
    pub fn pair() -> (Self, std::sync::mpsc::Receiver<PresentedFrame>) {
        let (sender, receiver) = channel();
        (Self { sender: Mutex::new(Some(sender)) }, receiver)
    }
}

impl FramePresenter for ChannelPresenter {
    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    ) {
        let Some(sender) = self.sender.lock().unwrap_or_else(|error| error.into_inner()).take()
        else {
            return;
        };
        let _ =
            sender.send((screen_width, screen_height, screen_rgba.to_vec(), dirty_rects.to_vec()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9term_draw::devdraw_srv::DevDrawServer;

    fn alloc(server: &mut DevDrawServer, id: u32, width: i32, height: i32) {
        let mut packet = vec![0u8; 51];
        packet[0] = b'b';
        packet[1..5].copy_from_slice(&id.to_le_bytes());
        // a8b8g8r8 stores R,G,B,A bytes, so the raster loads unchanged.
        packet[10..14].copy_from_slice(&r9term_draw::devdraw_srv::ABGR32.to_le_bytes());
        packet[23..27].copy_from_slice(&width.to_le_bytes());
        packet[27..31].copy_from_slice(&height.to_le_bytes());
        packet[39..43].copy_from_slice(&width.to_le_bytes());
        packet[43..47].copy_from_slice(&height.to_le_bytes());
        packet[47..51].copy_from_slice(&0x1020_3040u32.to_le_bytes());
        server.apply(&packet).unwrap();
    }

    fn load(server: &mut DevDrawServer, id: u32, width: i32, height: i32, pixels: &[u8]) {
        let mut packet = Vec::with_capacity(21 + pixels.len());
        packet.resize(21, 0);
        packet[0] = b'y';
        packet[1..5].copy_from_slice(&id.to_le_bytes());
        packet[13..17].copy_from_slice(&width.to_le_bytes());
        packet[17..21].copy_from_slice(&height.to_le_bytes());
        packet.extend_from_slice(pixels);
        server.apply(&packet).unwrap();
    }

    #[test]
    fn devdraw_pixels_round_trip_through_the_headless_surface() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 3, 2);
        assert_eq!(server.image(1).unwrap().pixels.len(), 3 * 2 * 4);
        let mut pixels = vec![0u8; 3 * 2 * 4];
        for (index, byte) in pixels.iter_mut().enumerate() {
            *byte = (index * 7) as u8;
        }
        load(&mut server, 1, 3, 2, &pixels);
        let mut surface = HeadlessSurface::new(1, 1);
        server.present_to(&mut surface, 1).unwrap();
        assert_eq!(surface.size(), (3, 2));
        assert_eq!(surface.pixels(), &pixels[..]);
        assert_eq!(surface.frame_count(), 1);
        assert_eq!(surface.last_dirty(), &[Rect::from_coords(0, 0, 3, 2)]);
    }

    #[test]
    fn mailbox_publishes_only_complete_frames() {
        let mailbox = FrameMailbox::new();
        mailbox.publish(2, 2, &[1, 2, 3], &[]);
        assert!(mailbox.take().is_none());
        let mut pixels = vec![0u8; 2 * 2 * 4];
        for (index, byte) in pixels.iter_mut().enumerate() {
            *byte = index as u8;
        }
        mailbox.publish(2, 2, &pixels, &[Rect::from_coords(0, 0, 2, 2)]);
        let frame = mailbox.take().expect("published");
        assert_eq!((frame.width, frame.height), (2, 2));
        assert_eq!(frame.rgba, pixels);
        assert_eq!(frame.generation, 1);
        assert!(mailbox.take().is_none());
    }

    #[test]
    fn mailbox_presenter_caches_partial_damage() {
        let mailbox = Arc::new(FrameMailbox::new());
        let mut presenter = MailboxPresenter::new(mailbox.clone());
        let mut screen = vec![0u8; 4 * 3 * 4];
        for (index, byte) in screen.iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        presenter.present_dirty_rects(&screen, 4, 3, &[Rect::from_coords(1, 1, 3, 3)]);
        let frame = mailbox.take().expect("published");
        let stride = 4 * 4;
        let row = stride + 4;
        assert_eq!(&frame.rgba[row..row + 8], &screen[row..row + 8]);
        assert_eq!(&frame.rgba[..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn screen_image_id_picks_the_largest_rgba_image() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 4, 2, 2);
        alloc(&mut server, 7, 8, 8);
        assert_eq!(server.screen_image_id(), Some(7));
    }
}
