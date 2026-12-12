//! Host tests for the `r9-gpui` rio compositor and vdbar.

use std::cell::Cell;
use std::rc::Rc;

use r9_draw::{Color, Rectangle};
use r9_gpui::scene::ScenePrimitive;
use r9_gpui::{SoftwareScenePresenter, SoftwareSurface};
use rio::gpui_compositor::{GpuiCompositor, VDBAR_H};
use rio::window::{FOCUS_BORDER, WindowManager};

fn manager() -> WindowManager {
    let mut wm = WindowManager::new(Rectangle::from_coords(0, 0, 1280, 800));
    wm.alloc_window("acme", "-r 40 40 640 500");
    wm.alloc_window("chat-rs", "-r 400 220 900 680");
    wm
}

#[test]
fn scene_draws_windows_borders_focus_and_the_vdbar() {
    let mut wm = manager();
    let focused = wm.focused().unwrap();
    let compositor = GpuiCompositor::new(wm.screen());
    let frame = compositor.build_frame(&wm);
    assert_eq!(frame.stats.windows, 2);
    assert!(frame.scene.len() >= 8);
    assert_eq!(compositor.vdbar_rect().dy(), VDBAR_H);
    assert!(!compositor.vdbar_rect().is_empty());
    assert!(!GpuiCompositor::vdbar_slots(&wm.vdesk).is_empty());

    let focused_border = Color(FOCUS_BORDER);
    let mut saw_focus = false;
    for primitive in frame.scene.primitives() {
        if let ScenePrimitive::Quad(quad) = primitive
            && quad.bounds == wm.window(focused).unwrap().rect
        {
            saw_focus |= quad.border == focused_border;
        }
    }
    assert!(saw_focus);
    wm.focus_and_raise(1);
    let frame = compositor.build_frame(&wm);
    for primitive in frame.scene.primitives() {
        if let ScenePrimitive::Quad(quad) = primitive
            && quad.bounds == wm.window(wm.focused().unwrap()).unwrap().rect
        {
            assert_eq!(quad.border, focused_border);
        }
    }
}

#[test]
fn external_venus_surfaces_keep_their_gpu_resource_id() {
    let mut wm = manager();
    wm.window_mut(2).unwrap().bind_gpu(0xDEAD_BEEF, 640, 480);
    let compositor = GpuiCompositor::new(wm.screen());
    let frame = compositor.build_frame(&wm);
    assert_eq!(frame.gpu_surfaces.len(), 1);
    let surface = frame.gpu_surfaces[0];
    assert_eq!(surface.window_id, 2);
    assert_eq!(surface.gpu_res_id, 0xDEAD_BEEF);
    assert_eq!(surface.width, 640);
    assert_eq!(surface.height, 480);
    assert_eq!(surface.dest, wm.window(2).unwrap().content_rect());
    assert_eq!(frame.stats.gpu_surfaces, 1);
}

#[test]
fn vdbar_marks_the_active_desktop_and_window_count() {
    let mut wm = manager();
    wm.execute_vdesk_script("new local dev\n").unwrap();
    wm.execute_vdesk_script("focus 2\n").unwrap();
    wm.window_mut(1).unwrap().vdesk_id = 1;
    let slots = GpuiCompositor::vdbar_slots(&wm.vdesk);
    assert_eq!(slots.len(), 2);
    assert!(slots.iter().any(|slot| slot.active && slot.id == 2));
    assert!(slots.iter().any(|slot| slot.windows > 0));
}

#[test]
fn composing_through_a_presenter_clears_damage() {
    #[derive(Default)]
    struct Surface {
        fills: Cell<usize>,
    }

    impl SoftwareSurface for Surface {
        fn fill_rect(&self, rect: Rectangle, _color: Color) -> std::io::Result<()> {
            assert!(!rect.is_empty());
            self.fills.set(self.fills.get() + 1);
            Ok(())
        }

        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut wm = manager();
    let surface = Rc::new(Surface::default());
    let mut presenter =
        SoftwareScenePresenter::new(surface.clone() as Rc<dyn SoftwareSurface>, 1280, 800);
    let compositor = GpuiCompositor::new(wm.screen());
    let (frame, composed) = compositor.compose(&mut wm, &mut presenter).unwrap();
    assert!(frame.software);
    assert!(frame.primitives > 0);
    assert!(composed.stats.damaged > 0);
    assert!(wm.windows().values().all(|window| !window.dirty));
    assert!(surface.fills.get() > 0);
}
