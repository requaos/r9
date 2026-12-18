//! The renderer seam shared by the Venus and CPU paths.

use std::fmt;
use std::io;

use r9_venus::{FenceId, GpuResId};

use crate::scene::{Scene, SceneError};

/// What one frame produced.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PresentedFrame {
    pub gpu_res_id: Option<GpuResId>,
    pub width: u32,
    pub height: u32,
    pub fence: Option<FenceId>,
    pub software: bool,
    pub primitives: usize,
    pub draw_calls: usize,
    pub atlas_uploads: usize,
}

impl PresentedFrame {
    pub fn uses_gpu(&self) -> bool {
        self.gpu_res_id.is_some()
    }
}

/// Scene features a backend is verified to render faithfully.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct PresenterCapabilities {
    /// Blurred, clipped [`crate::scene::Shadow`] rather than a solid fill.
    pub shadows: bool,
    /// Sampled [`crate::scene::PolychromeSprite`] texels.
    pub polychrome: bool,
    /// Source-over blending of translucent colours.
    pub alpha: bool,
}

impl PresenterCapabilities {
    pub const NONE: Self = Self { shadows: false, polychrome: false, alpha: false };
    pub const ALL: Self = Self { shadows: true, polychrome: true, alpha: true };

    pub const fn intersect(self, other: Self) -> Self {
        Self {
            shadows: self.shadows && other.shadows,
            polychrome: self.polychrome && other.polychrome,
            alpha: self.alpha && other.alpha,
        }
    }
}

/// A per-window scene sink.
pub trait ScenePresenter {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError>;
    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError>;
    fn uses_gpu(&self) -> bool;

    /// Conservative by default: a backend opts in only once verified.
    fn capabilities(&self) -> PresenterCapabilities {
        PresenterCapabilities::NONE
    }
}

/// A failure before the window manager sees a frame.
#[derive(Debug)]
pub enum PresenterError {
    Scene(SceneError),
    Io(io::Error),
    NoGpu,
}

impl fmt::Display for PresenterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scene(err) => write!(f, "{err}"),
            Self::Io(err) => write!(f, "{err}"),
            Self::NoGpu => f.write_str("#G is unavailable"),
        }
    }
}

impl std::error::Error for PresenterError {}

impl From<SceneError> for PresenterError {
    fn from(err: SceneError) -> Self {
        Self::Scene(err)
    }
}

impl From<r9_venus::VenusError> for PresenterError {
    fn from(err: r9_venus::VenusError) -> Self {
        Self::Scene(SceneError::Venus(err))
    }
}

impl From<io::Error> for PresenterError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// A platform-owned factory that creates a Venus presenter per window.
pub trait GpuWindowFactory {
    fn create(&self, width: u32, height: u32) -> Result<Box<dyn ScenePresenter>, PresenterError>;
}
