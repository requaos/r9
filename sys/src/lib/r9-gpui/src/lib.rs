//! Plan r9 `gpui::Platform` foundation.
//!
//! The crate is a safe (zero `unsafe`) integration layer over [`r9_draw`]
//! (`/dev/draw`, 49-byte `/dev/mouse`, raw UTF-8 `/dev/cons`, `/dev/snarf`)
//! and [`r9_venus`] (`#G` blobs, Venus command buffers and fences).
//!
//! The central invariant is the render seam: [`R9Platform`] accepts an
//! optional [`GpuWindowFactory`].  With one, each [`R9Window`] stages its
//! scene into a host-mappable `GpuBlob` and publishes the target resource
//! through `/dev/wsys/<id>/wctl`; without one, or when the first Venus
//! submission fails, the same scene is drawn through `r9_draw::Display`.
//! Applications therefore never branch on `#G` availability.

#![forbid(unsafe_code)]

pub mod atlas;
pub mod display;
pub mod event;
pub mod geometry;
pub mod gpu;
pub mod keymap;
pub mod platform;
pub mod presenter;
pub mod scene;
pub mod software;
pub mod sync;
pub mod window;
pub mod wsys;

/// Re-export the Plan 9 watcher used by editor and config reload paths.
pub use notify_r9 as notify;

pub use atlas::{AtlasError, AtlasKind, AtlasRect, AtlasTile, AtlasUpload, GlyphAtlas, GlyphKey};
pub use display::{DisplayId, PlatformDisplay, R9Display};
pub use event::{
    Chord, ChordEvent, ChordTracker, ClickDetector, EventLoop, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PlatformEvent, ScrollDelta, ScrollWheelEvent, TouchPhase,
};
pub use geometry::{Bounds, Pixels, Point, Size, px};
pub use gpu::{VenusScenePresenter, VenusWindowFactory};
pub use keymap::{KeyDownEvent, KeyUpEvent, Keystroke, Modifiers};
pub use platform::{ClipboardItem, GpuStatus, Platform, R9Platform, WindowOptions};
pub use presenter::{GpuWindowFactory, PresentedFrame, PresenterError, ScenePresenter};
pub use scene::{
    DrawCall, MonochromeSprite, PolychromeSprite, PrimitiveKind, Quad, Scene, SceneBatcher,
    SceneError, ScenePipelines, ScenePrimitive, Shadow, Underline, VenusFrame,
};
pub use software::{SoftwareScenePresenter, SoftwareSurface};
pub use sync::{R9Semaphore, Rendezvous, WakeHandle};
pub use window::{PlatformWindow, R9Window, WindowRenderPath};
pub use wsys::{
    FsWsysBackend, WindowRequest, WsysBackend, WsysHandle, bind_gpu_command, resize_command,
};
