#![forbid(unsafe_code)]

//! The `r9-gpui` compositor for `rio`.
//!
//! Window borders, focus highlight, the `vdbar` virtual-desktop strip and
//! the desktop are emitted as one [`Scene`].  Externally bound `#G`
//! surfaces keep their `gpu_res_id` in [`GpuSurface`] for the host-blit
//! path; the compositor never copies guest pixels.

use r9_draw::{Color, Rectangle};
use r9_gpui::scene::{Quad, Scene, ScenePrimitive};
use r9_gpui::{PresentedFrame, PresenterError, ScenePresenter};

use crate::vdesk::VdeskManager;
use crate::window::{
    BODY_COLOR, DESKTOP_COLOR, FOCUS_BORDER, IDLE_BORDER, TITLE_COLOR, WinId, WindowManager,
};
use crate::wsys::CompositorStats;

/// The virtual desktop bar height.
pub const VDBAR_H: i32 = 26;
/// The bar background.
pub const VDBAR_BG: u32 = 0x1F29_38FF;
/// The active desktop tab.
pub const VDBAR_ACTIVE: u32 = 0x2E7D_32FF;
/// The inactive desktop tab.
pub const VDBAR_TAB: u32 = 0x3B4A_5FFF;
/// The external-surface placeholder fill.
pub const GPU_SURFACE_BG: u32 = 0x2A2A_2AFF;

/// One externally rendered `#G` surface composited above the scene.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct GpuSurface {
    /// The `rio` window id.
    pub window_id: WinId,
    /// The VirtIO-GPU Venus resource to blit.
    pub gpu_res_id: u32,
    /// The destination rectangle in window coordinates.
    pub dest: Rectangle,
    /// The resource width.
    pub width: u32,
    /// The resource height.
    pub height: u32,
}

/// One composed frame: scene primitives plus the host-blit pass-through.
#[derive(Clone, Debug)]
pub struct GpuiFrame {
    /// The scene to submit.
    pub scene: Scene,
    /// External surfaces to sample by resource id.
    pub gpu_surfaces: Vec<GpuSurface>,
    /// Per-pass counters.
    pub stats: CompositorStats,
}

/// One desktop tab parsed from `/dev/wsys/vdesk`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VdbarSlot {
    /// The slot id.
    pub id: u32,
    /// The tab label.
    pub label: String,
    /// Whether the slot is current.
    pub active: bool,
    /// The window count shown in the tab.
    pub windows: usize,
}

/// A `rio` compositor over `r9-gpui` scenes.
#[derive(Clone, Debug)]
pub struct GpuiCompositor {
    screen: Rectangle,
}

impl GpuiCompositor {
    /// Compose for a screen.
    pub fn new(screen: Rectangle) -> Self {
        Self { screen: screen.canonical() }
    }

    /// The screen rectangle.
    pub fn screen(&self) -> Rectangle {
        self.screen
    }

    /// The vdbar strip.
    pub fn vdbar_rect(&self) -> Rectangle {
        Rectangle::from_coords(
            self.screen.min.x,
            (self.screen.max.y - VDBAR_H).max(self.screen.min.y),
            self.screen.max.x,
            self.screen.max.y,
        )
    }

    /// Parse the virtual-desktop table into bar tabs.
    pub fn vdbar_slots(vdesk: &VdeskManager) -> Vec<VdbarSlot> {
        let table = vdesk.format_vdesk_table();
        let mut slots = Vec::new();
        for line in table.lines() {
            let mut words = line.split_whitespace();
            let Some(id) = words.next().and_then(|value| value.parse::<u32>().ok()) else {
                continue;
            };
            let _kind = words.next();
            let active = words.next() == Some("*");
            let windows = words.next().and_then(|value| value.parse().ok()).unwrap_or(0);
            let _target = words.next();
            let label = words.collect::<Vec<_>>().join(" ");
            slots.push(VdbarSlot { id, label, active, windows });
        }
        slots
    }

    /// Build one scene and its external-surface descriptors.
    pub fn build_frame(&self, wm: &WindowManager) -> GpuiFrame {
        let mut scene = Scene::new(self.screen);
        scene.push(ScenePrimitive::Quad(Quad::new(self.screen, Color(DESKTOP_COLOR))));
        let mut stats = CompositorStats::default();
        let mut gpu_surfaces = Vec::new();

        for id in wm.visible_windows() {
            let Some(window) = wm.window(id) else { continue };
            let border = if window.current { FOCUS_BORDER } else { IDLE_BORDER };
            let width = if window.current { 4.0 } else { 2.0 };
            scene.push(ScenePrimitive::Quad(
                Quad::new(window.rect, Color(border)).with_border(Color(border), [width; 4]),
            ));
            scene.push(ScenePrimitive::Quad(Quad::new(window.titlebar_rect(), Color(TITLE_COLOR))));
            if window.has_gpu() {
                stats.gpu_surfaces += 1;
                scene.push(ScenePrimitive::Quad(Quad::new(
                    window.content_rect(),
                    Color(GPU_SURFACE_BG),
                )));
                gpu_surfaces.push(GpuSurface {
                    window_id: id,
                    gpu_res_id: window.gpu_res_id.unwrap_or(0),
                    dest: window.content_rect(),
                    width: window.gpu_width,
                    height: window.gpu_height,
                });
            } else {
                scene.push(ScenePrimitive::Quad(Quad::new(
                    window.content_rect(),
                    Color(BODY_COLOR),
                )));
            }
            let label_rect = Rectangle::from_coords(
                window.titlebar_rect().min.x + 8,
                window.titlebar_rect().min.y + 8,
                window.titlebar_rect().max.x - 8,
                window.titlebar_rect().min.y + 12,
            );
            scene.push(ScenePrimitive::Quad(Quad::new(
                label_rect,
                if window.current { Color(0x0F76_6EFF) } else { Color(0x6474_8BFF) },
            )));
            if window.dirty {
                stats.damaged += 1;
            }
            stats.windows += 1;
        }

        self.push_vdbar(&mut scene, &wm.vdesk);
        GpuiFrame { scene, gpu_surfaces, stats }
    }

    /// Just the scene, for callers that do not need the pass-through table.
    pub fn build_scene(&self, wm: &WindowManager) -> Scene {
        self.build_frame(wm).scene
    }

    /// Just the host-blit descriptors.
    pub fn gpu_surfaces(&self, wm: &WindowManager) -> Vec<GpuSurface> {
        self.build_frame(wm).gpu_surfaces
    }

    fn push_vdbar(&self, scene: &mut Scene, vdesk: &VdeskManager) {
        let bar = self.vdbar_rect();
        if bar.is_empty() {
            return;
        }
        scene.push(ScenePrimitive::Quad(Quad::new(bar, Color(VDBAR_BG))));
        let slots = Self::vdbar_slots(vdesk);
        if slots.is_empty() {
            return;
        }
        let width = (bar.dx() / slots.len() as i32).max(72);
        for (index, slot) in slots.iter().enumerate() {
            let x = bar.min.x + index as i32 * width;
            let tab = Rectangle::from_coords(
                x + 4,
                bar.min.y + 4,
                (x + width - 4).min(bar.max.x),
                bar.max.y - 4,
            );
            if tab.is_empty() {
                break;
            }
            scene.push(ScenePrimitive::Quad(
                Quad::new(tab, Color(if slot.active { VDBAR_ACTIVE } else { VDBAR_TAB }))
                    .with_radius([4.0; 4]),
            ));
            let label_width = (slot.label.chars().count() * 6)
                .min((tab.dx() - 20).max(0) as usize)
                .max(10) as i32;
            scene.push(ScenePrimitive::Quad(Quad::new(
                Rectangle::from_coords(
                    tab.min.x + 8,
                    tab.min.y + 8,
                    tab.min.x + 8 + label_width,
                    tab.min.y + 12,
                ),
                Color(0xFFFF_FFFF),
            )));
            if slot.windows > 0 {
                let badge = Rectangle::from_coords(
                    tab.max.x - 16,
                    tab.min.y + 6,
                    tab.max.x - 6,
                    tab.min.y + 16,
                );
                scene.push(ScenePrimitive::Quad(Quad::new(badge, Color(0x0B12_20FF))));
            }
        }
    }

    /// Render a frame and clear the windows' damage bits on success.
    pub fn compose(
        &self,
        wm: &mut WindowManager,
        presenter: &mut dyn ScenePresenter,
    ) -> Result<(PresentedFrame, GpuiFrame), PresenterError> {
        presenter.resize(self.screen.dx().max(1) as u32, self.screen.dy().max(1) as u32)?;
        let frame = self.build_frame(wm);
        let presented = presenter.render(&frame.scene)?;
        for window in wm.windows_mut() {
            window.dirty = false;
        }
        Ok((presented, frame))
    }
}
