//! The `ANativeWindow` presenter.
//!
//! Vulkan is the primary Android backend with OpenGL ES as wgpu's fallback.
//! The software [`SoftwarePresenter`] mirror is always maintained so host
//! tests and background/doze resume work without a GPU.

use r9term_draw::devdraw_srv::{FramePresenter, Rect};

/// wgpu's texture upload row alignment.
pub const COPY_BYTES_PER_ROW_ALIGNMENT: usize = 256;

/// A presenter refusal.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PresenterError {
    /// The window pointer was null or the surface could not be created.
    SurfaceUnavailable,
    /// No Vulkan or GLES adapter matched the surface.
    NoAdapter,
    /// Device creation failed.
    NoDevice,
    /// The requested size was zero.
    BadSize,
}

/// A backend that can accept dirty rectangles and commit a frame.
pub trait PresenterBackend {
    /// Resize and clear the backing store.
    fn resize(&mut self, width: u32, height: u32);
    /// Copy dirty pixels from an RGBA8 raster.
    fn upload_dirty(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    );
    /// Commit the frame.
    fn present(&mut self);
}

/// A headless RGBA8 mirror used by tests, background resume, and GPU fallback.
pub struct SoftwarePresenter {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    dirty: Vec<Rect>,
    presented: Vec<Rect>,
    frames: u64,
}

/// The software/headless backend name used by host callers.
pub type HeadlessPresenter = SoftwarePresenter;

impl Default for SoftwarePresenter {
    fn default() -> Self {
        Self::new(1, 1)
    }
}

impl SoftwarePresenter {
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

    /// The current size.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The RGBA8 raster.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The rectangles consumed by the last presentation.
    pub fn last_dirty(&self) -> &[Rect] {
        &self.presented
    }

    /// The number of presentations.
    pub fn frame_count(&self) -> u64 {
        self.frames
    }

    /// Resize and clear the mirror.
    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if (width, height) == (self.width, self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        self.pixels.clear();
        self.pixels.resize(width as usize * height as usize * 4, 0);
        self.dirty.clear();
        self.presented.clear();
    }

    /// Copy the clipped dirty pixel rows from `screen`.
    pub fn upload_dirty(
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
    }

    /// Commit one frame.
    pub fn present(&mut self) {
        self.presented = std::mem::take(&mut self.dirty);
        self.frames = self.frames.saturating_add(1);
    }

    /// Take the last presented rectangles.
    pub fn take_dirty(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.presented)
    }
}

impl PresenterBackend for SoftwarePresenter {
    fn resize(&mut self, width: u32, height: u32) {
        SoftwarePresenter::resize(self, width, height);
    }

    fn upload_dirty(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    ) {
        SoftwarePresenter::upload_dirty(
            self,
            screen_rgba,
            screen_width,
            screen_height,
            dirty_rects,
        );
    }

    fn present(&mut self) {
        SoftwarePresenter::present(self);
    }
}

/// The Android presenter: a software mirror plus an optional GPU surface.
pub struct WgpuPresenter {
    software: SoftwarePresenter,
    #[cfg(target_os = "android")]
    gpu: Option<GpuState>,
}

impl Default for WgpuPresenter {
    fn default() -> Self {
        Self::new_headless()
    }
}

impl WgpuPresenter {
    /// A presenter with no native window bound.
    pub fn new_headless() -> Self {
        let software = SoftwarePresenter::new(1, 1);
        #[cfg(target_os = "android")]
        {
            Self { software, gpu: None }
        }
        #[cfg(not(target_os = "android"))]
        {
            Self { software }
        }
    }

    /// The software mirror.
    pub fn software(&self) -> &SoftwarePresenter {
        &self.software
    }

    /// Whether a GPU swapchain is bound.
    pub fn is_gpu_active(&self) -> bool {
        #[cfg(target_os = "android")]
        {
            self.gpu.as_ref().is_some_and(GpuState::is_active)
        }
        #[cfg(not(target_os = "android"))]
        {
            false
        }
    }

    /// Bind (or rebind after rotation) an owned Android window.
    #[cfg(target_os = "android")]
    pub fn bind_native_window(
        &mut self,
        window: NativeWindowHandle,
        width: u32,
        height: u32,
        initial_screen_rgba: &[u8],
    ) -> Result<(), PresenterError> {
        if width == 0 || height == 0 {
            return Err(PresenterError::BadSize);
        }
        self.gpu = None;
        let mut gpu = GpuState::new(window, width, height)?;
        gpu.configure(width, height);
        self.gpu = Some(gpu);
        let full = [Rect::from_coords(0, 0, width as i32, height as i32)];
        self.present_dirty_rects(initial_screen_rgba, width, height, &full);
        Ok(())
    }

    /// Unbind the swapchain, keeping the software mirror.
    #[cfg(target_os = "android")]
    pub fn unbind_native_window(&mut self) {
        self.gpu = None;
    }

    /// Reconfigure the swapchain after `surfaceChanged`.
    #[cfg(target_os = "android")]
    pub fn resize_native_window(&mut self, width: u32, height: u32) {
        self.software.resize(width, height);
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.configure(width.max(1), height.max(1));
        }
    }
}

impl FramePresenter for WgpuPresenter {
    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    ) {
        self.software.upload_dirty(screen_rgba, screen_width, screen_height, dirty_rects);
        self.software.present();
        #[cfg(target_os = "android")]
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.present_dirty_rects(screen_rgba, screen_width, screen_height, dirty_rects);
        }
    }
}

#[cfg(target_os = "android")]
mod android_gpu {
    use std::ffi::c_void;
    use std::ptr::NonNull;

    use r9term_draw::devdraw_srv::Rect;
    use raw_window_handle::{
        AndroidDisplayHandle, AndroidNdkWindowHandle, RawDisplayHandle, RawWindowHandle,
    };

    use super::{COPY_BYTES_PER_ROW_ALIGNMENT, PresenterError};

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

    #[repr(C)]
    struct ANativeWindow {
        _private: [u8; 0],
    }

    // SAFETY: the NDK declaration is the Android platform ABI: the JNIEnv and
    // Surface arguments are opaque pointers, and the returned ANativeWindow is
    // refcounted by the platform.
    unsafe extern "C" {
        fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut ANativeWindow;
        fn ANativeWindow_release(window: *mut ANativeWindow);
    }

    /// One owned `ANativeWindow` reference.
    pub struct NativeWindowHandle {
        ptr: NonNull<ANativeWindow>,
    }

    // SAFETY: `ANativeWindow` uses platform-level atomic refcounting and wgpu
    // serializes surface use through the presenter mutex.
    unsafe impl Send for NativeWindowHandle {}

    impl NativeWindowHandle {
        /// Acquire the window behind an `android.view.Surface`.
        ///
        /// # Safety
        ///
        /// `env` must be the live JNIEnv of the calling thread and `surface`
        /// must be a live local `android.view.Surface` reference.  The call
        /// retains its own `ANativeWindow` reference.
        pub unsafe fn from_surface(env: *mut c_void, surface: *mut c_void) -> Option<Self> {
            if env.is_null() || surface.is_null() {
                return None;
            }
            // SAFETY: the caller guarantees both pointers are live JNI values;
            // the returned pointer is an owned refcounted reference.
            let ptr = unsafe { ANativeWindow_fromSurface(env, surface) };
            NonNull::new(ptr).map(|ptr| Self { ptr })
        }

        fn as_ptr(&self) -> *mut c_void {
            self.ptr.as_ptr().cast()
        }
    }

    impl Drop for NativeWindowHandle {
        fn drop(&mut self) {
            // SAFETY: `ptr` is the single reference acquired by
            // `ANativeWindow_fromSurface` and is released exactly once here.
            unsafe { ANativeWindow_release(self.ptr.as_ptr()) };
        }
    }

    struct GpuSurface {
        surface: wgpu::Surface<'static>,
        _window: NativeWindowHandle,
        config: wgpu::SurfaceConfiguration,
        pipeline: wgpu::RenderPipeline,
        screen_texture: wgpu::Texture,
        bind_group: wgpu::BindGroup,
        bind_group_layout: wgpu::BindGroupLayout,
        sampler: wgpu::Sampler,
    }

    pub struct GpuState {
        _instance: wgpu::Instance,
        _adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        surface: Option<GpuSurface>,
        staging: Vec<u8>,
    }

    impl GpuState {
        pub fn is_active(&self) -> bool {
            self.surface.is_some()
        }

        pub fn new(
            window: NativeWindowHandle,
            width: u32,
            height: u32,
        ) -> Result<Self, PresenterError> {
            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
                ..Default::default()
            });
            let raw_ptr =
                NonNull::new(window.as_ptr()).ok_or(PresenterError::SurfaceUnavailable)?;
            let target = wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: RawDisplayHandle::Android(AndroidDisplayHandle::new()),
                raw_window_handle: RawWindowHandle::AndroidNdk(AndroidNdkWindowHandle::new(
                    raw_ptr,
                )),
            };
            // SAFETY: `window` owns a live ANativeWindow reference, is moved
            // into `GpuSurface` below, and outlives every use of `surface`.
            let surface = unsafe { instance.create_surface_unsafe(target) }
                .map_err(|_| PresenterError::SurfaceUnavailable)?;
            let adapter =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                }))
                .ok_or(PresenterError::NoAdapter)?;
            let (device, queue) = pollster::block_on(
                adapter.request_device(
                    &wgpu::DeviceDescriptor {
                        label: Some("r9term-devdraw-device"),
                        required_features: wgpu::Features::empty(),
                        required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                            .using_resolution(adapter.limits()),
                        memory_hints: wgpu::MemoryHints::MemoryUsage,
                    },
                    None,
                ),
            )
            .map_err(|_| PresenterError::NoDevice)?;

            let caps = surface.get_capabilities(&adapter);
            let format = caps
                .formats
                .iter()
                .copied()
                .find(|f| {
                    matches!(
                        f,
                        wgpu::TextureFormat::Rgba8Unorm
                            | wgpu::TextureFormat::Bgra8Unorm
                            | wgpu::TextureFormat::Rgba8UnormSrgb
                            | wgpu::TextureFormat::Bgra8UnormSrgb
                    )
                })
                .unwrap_or(caps.formats[0]);
            let config = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format,
                width: width.max(1),
                height: height.max(1),
                present_mode: wgpu::PresentMode::Fifo,
                alpha_mode: caps.alpha_modes[0],
                view_formats: Vec::new(),
                desired_maximum_frame_latency: 1,
            };
            surface.configure(&device, &config);

            let bind_group_layout =
                device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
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
                label: Some("r9term-nearest-sampler"),
                mag_filter: wgpu::FilterMode::Nearest,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            });
            let screen_texture = create_screen_texture(&device, width, height, format);
            let bind_group =
                create_bind_group(&device, &bind_group_layout, &screen_texture, &sampler);
            let pipeline = create_pipeline(&device, &bind_group_layout, format);

            Ok(Self {
                _instance: instance,
                _adapter: adapter,
                device,
                queue,
                surface: Some(GpuSurface {
                    surface,
                    _window: window,
                    config,
                    pipeline,
                    screen_texture,
                    bind_group,
                    bind_group_layout,
                    sampler,
                }),
                staging: Vec::with_capacity(COPY_BYTES_PER_ROW_ALIGNMENT * 256),
            })
        }

        pub fn configure(&mut self, width: u32, height: u32) {
            let Some(active) = self.surface.as_mut() else { return };
            active.config.width = width.max(1);
            active.config.height = height.max(1);
            active.surface.configure(&self.device, &active.config);
            active.screen_texture = create_screen_texture(
                &self.device,
                active.config.width,
                active.config.height,
                active.config.format,
            );
            active.bind_group = create_bind_group(
                &self.device,
                &active.bind_group_layout,
                &active.screen_texture,
                &active.sampler,
            );
        }

        pub fn present_dirty_rects(
            &mut self,
            screen_rgba: &[u8],
            screen_width: u32,
            screen_height: u32,
            dirty_rects: &[Rect],
        ) {
            let Some(active) = self.surface.as_mut() else { return };
            let bounds = Rect::from_coords(
                0,
                0,
                (screen_width.min(active.config.width)) as i32,
                (screen_height.min(active.config.height)) as i32,
            );
            let src_stride = screen_width as usize * 4;
            if screen_rgba_len(screen_rgba, screen_width, screen_height) && src_stride > 0 {
                for rect in dirty_rects {
                    let Some(clipped) = rect.intersect(bounds) else { continue };
                    let width = clipped.dx() as usize;
                    let height = clipped.dy() as usize;
                    if width == 0 || height == 0 {
                        continue;
                    }
                    let unpadded = width * 4;
                    let padded = (unpadded + COPY_BYTES_PER_ROW_ALIGNMENT - 1)
                        & !(COPY_BYTES_PER_ROW_ALIGNMENT - 1);
                    let needed = padded * height;
                    if self.staging.len() < needed {
                        self.staging.resize(needed, 0);
                    }
                    for row in 0..height {
                        let src = (clipped.min.y as usize + row) * src_stride
                            + clipped.min.x as usize * 4;
                        let dst = row * padded;
                        self.staging[dst..dst + unpadded]
                            .copy_from_slice(&screen_rgba[src..src + unpadded]);
                    }
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &active.screen_texture,
                            mip_level: 0,
                            origin: wgpu::Origin3d {
                                x: clipped.min.x as u32,
                                y: clipped.min.y as u32,
                                z: 0,
                            },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &self.staging[..needed],
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(padded as u32),
                            rows_per_image: Some(height as u32),
                        },
                        wgpu::Extent3d {
                            width: width as u32,
                            height: height as u32,
                            depth_or_array_layers: 1,
                        },
                    );
                }
            }

            let frame = match active.surface.get_current_texture() {
                Ok(frame) => frame,
                Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                    active.surface.configure(&self.device, &active.config);
                    return;
                }
                Err(_) => return,
            };
            let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
            let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("r9term-present-enc"),
            });
            {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("r9term-present-pass"),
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
                pass.set_pipeline(&active.pipeline);
                pass.set_bind_group(0, &active.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            self.queue.submit(std::iter::once(encoder.finish()));
            frame.present();
        }
    }

    impl Drop for GpuState {
        fn drop(&mut self) {
            self.surface = None;
        }
    }

    fn screen_rgba_len(screen: &[u8], width: u32, height: u32) -> bool {
        screen.len() >= width as usize * height as usize * 4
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
            label: Some("r9term-root-screen-rgba"),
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
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
            ],
        })
    }

    fn create_pipeline(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("r9term-blit-wgsl"),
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
}

#[cfg(target_os = "android")]
pub use android_gpu::NativeWindowHandle;

#[cfg(target_os = "android")]
use android_gpu::GpuState;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_mirror_copies_only_the_clipped_dirty_rows() {
        let mut p = SoftwarePresenter::new(4, 3);
        let mut screen = vec![0u8; 4 * 3 * 4];
        for (i, b) in screen.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        p.upload_dirty(&screen, 4, 3, &[Rect::from_coords(1, 1, 3, 3)]);
        p.present();
        assert_eq!(p.frame_count(), 1);
        assert_eq!(p.last_dirty(), &[Rect::from_coords(1, 1, 3, 3)]);
        let row = 4 * 4 + 4;
        assert_eq!(&p.pixels()[row..row + 8], &screen[row..row + 8]);
        assert_eq!(&p.pixels()[..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn dirty_rectangles_are_clipped_to_the_screen() {
        let mut p = SoftwarePresenter::new(2, 2);
        let screen = vec![9u8; 2 * 2 * 4];
        p.upload_dirty(
            &screen,
            2,
            2,
            &[Rect::from_coords(-4, -4, 1, 1), Rect::from_coords(5, 5, 9, 9)],
        );
        p.present();
        assert_eq!(p.last_dirty(), &[Rect::from_coords(0, 0, 1, 1)]);
    }

    #[test]
    fn resize_clears_the_mirror_and_headless_presenter_counts_frames() {
        let mut p = WgpuPresenter::new_headless();
        let screen = vec![0x7Fu8; 8 * 8 * 4];
        p.present_dirty_rects(&screen, 8, 8, &[Rect::from_coords(0, 0, 8, 8)]);
        assert_eq!(p.software().size(), (8, 8));
        assert_eq!(p.software().frame_count(), 1);
        assert!(!p.is_gpu_active());
        p.software.resize(3, 3);
        assert_eq!(p.software().pixels().len(), 36);
    }
}
