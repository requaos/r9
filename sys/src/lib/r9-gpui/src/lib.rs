//! Plan r9 `gpui::Platform` foundation.
//!
//! [`r9_draw`] provides drawing and input; [`r9_venus`] provides `#G`
//! blobs, command buffers and fences.
//!
//! [`R9Window`] uses software rendering when no [`GpuWindowFactory`] is
//! available or GPU presenter creation fails. A GPU resize or render error
//! also switches the window to software, retrying a failed render with the
//! same scene. Errors publishing a rendered frame to `wctl` propagate.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod atlas;
pub mod composition;
pub mod display;
pub mod event;
pub mod frame;
pub mod geometry;
pub mod gpu;
pub mod keymap;
pub mod mali;
pub mod platform;
pub mod presenter;
pub mod scene;
pub mod software;
pub mod sync;
pub mod text;
pub mod theme;
pub mod v3d;
pub mod window;
pub mod wsys;

/// Re-export the Plan 9 watcher used by editor and config reload paths.
pub use notify_r9 as notify;

pub use atlas::{
    AtlasError, AtlasKind, AtlasRect, AtlasStats, AtlasTile, AtlasUpload, GlyphAtlas, GlyphKey,
    SharedGlyphAtlas,
};
pub use composition::{
    ComposedFrame, CompositionLayer, CompositionModel, CompositionStats, CompositionTracker,
    CompositionTrackerStats, CursorImage, CursorPlacement, DamageAccumulator, DamagePolicy,
    DamageStats, FrameScheduler, FrameSchedulerStats, FrameSwapchain, FrameTicket, SoftwareCursor,
    SwapchainError, SwapchainFence, SwapchainSlot, SwapchainSlotState, SweepOverlay, compose_model,
    composite_cursor_rgba, merge_damage_rects, sweep_strips,
};
pub use display::{DisplayId, PlatformDisplay, R9Display};
pub use event::{
    Chord, ChordEvent, ChordTracker, ClickDetector, EventLoop, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformEvent, ScrollDelta, ScrollLines, ScrollWheelEvent,
    TouchPhase,
};
pub use frame::{
    FrameError, FrameLayout, FrameLayoutSource, FramePhase, FramePipeline, FramePipelineError,
    FramePipelineStats, Hitbox, LayoutContent, LayoutHitbox, LayoutLayer, LayoutText, Paint,
    PhaseLogEntry, Prepaint, PrepaintFrame, PrepaintStats, TextPlacement,
};
pub use geometry::{Bounds, Pixels, Point, Size, px};
pub use gpu::{VenusScenePresenter, VenusWindowFactory};
pub use keymap::{KeyDownEvent, KeyUpEvent, Keystroke, Modifiers};
pub use mali::namespace::{MaliNamespaceIo, NamespaceMaliDevice};
pub use mali::pipeline::{
    MALI_JOB_HEADER_WORDS, MALI_JOB_MAGIC, MALI_JOB_VERSION, MALI_OP_DRAW_SOLID,
    MALI_OP_DRAW_TEXTURED, MALI_OP_END, MALI_OP_SET_BLEND, MALI_OP_SET_PIPELINE,
    MALI_OP_SET_SCISSOR, MALI_PIPELINE_TABLE_MAGIC, MALI_PIPELINES, MALI_TEXTURE_MONO,
    MALI_TEXTURE_POLY, MaliBlendFactor, MaliBlendState, MaliFrameSlots, MaliJob,
    MaliPipelineDescriptor, MaliPipelineKind, MaliTextureFormat, compile_scene, pack_color,
    pipeline_table_bytes,
};
pub use mali::presenter::{
    MaliBo, MaliDevice, MaliDeviceInfo, MaliPresenter, MaliPresenterConfig, MaliPresenterStats,
    MaliStats, MaliSubmit, MaliTargetOwnership, MaliWaitMode, MaliWindowFactory, mali_available,
};
pub use platform::{ClipboardItem, GpuStatus, Platform, R9Platform, WindowOptions};
pub use presenter::{
    GpuWindowFactory, Presentation, PresentedFrame, PresenterError, ScenePresenter,
};
pub use scene::{
    DrawCall, MonochromeSprite, PolychromeSprite, PrimitiveKind, Quad, Scene, SceneBatcher,
    SceneError, ScenePipelines, ScenePrimitive, Shadow, Underline, VenusFrame,
};
pub use software::{SoftwareScenePresenter, SoftwareSurface};
pub use sync::{R9Semaphore, Rendezvous, WakeHandle};
pub use v3d::namespace::{NamespaceV3dDevice, V3dMapping, V3dNamespaceIo};
pub use v3d::presenter::{
    V3dBo, V3dDevice, V3dDeviceInfo, V3dJobBo, V3dPresenter, V3dPresenterStats, V3dStats,
    V3dSubmit, V3dWindowFactory,
};
pub use window::{PlatformWindow, R9Window, WindowRenderPath};
pub use wsys::{
    FsWsysBackend, WindowRequest, WsysBackend, WsysHandle, bind_gpu_command, resize_command,
};
