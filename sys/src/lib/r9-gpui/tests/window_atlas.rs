#![forbid(unsafe_code)]

mod support;

use std::rc::Rc;

use r9_draw::{Color, Rectangle};
use r9_gpui::atlas::{GlyphAtlas, SharedGlyphAtlas};
use r9_gpui::text::TextPainter;
use r9_gpui::{
    GpuWindowFactory, PresentedFrame, PresenterError, R9Platform, Scene, ScenePresenter,
    SoftwareSurface, WindowOptions, WindowRenderPath,
};
use support::{MockDraw, MockWsys, display_with_draw, test_display};

struct AtlasPresenter {
    atlas: SharedGlyphAtlas,
}

impl ScenePresenter for AtlasPresenter {
    fn resize(&mut self, _width: u32, _height: u32) -> Result<(), PresenterError> {
        Ok(())
    }

    fn render(&mut self, _scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        Err(PresenterError::NoGpu)
    }

    fn uses_gpu(&self) -> bool {
        true
    }

    fn shared_atlas(&self) -> Option<SharedGlyphAtlas> {
        Some(Rc::clone(&self.atlas))
    }
}

struct AtlasFactory {
    atlas: SharedGlyphAtlas,
}

impl GpuWindowFactory for AtlasFactory {
    fn create(
        &self,
        _width: u32,
        _height: u32,
    ) -> Result<Box<dyn ScenePresenter>, PresenterError> {
        Ok(Box::new(AtlasPresenter { atlas: Rc::clone(&self.atlas) }))
    }
}

fn platform_with_factory(atlas: SharedGlyphAtlas) -> R9Platform {
    let surface: Rc<dyn SoftwareSurface> =
        Rc::new(display_with_draw(MockDraw::new(), 80, 60));
    let factory: Rc<dyn GpuWindowFactory> = Rc::new(AtlasFactory { atlas });
    R9Platform::with_parts(
        "atlas",
        Rc::new(MockWsys::new()),
        surface,
        Some(factory),
        test_display(80, 60, 1.0),
    )
}

#[test]
fn window_shared_atlas_reflects_active_presenter_and_survives_fallback() {
    let atlas = GlyphAtlas::shared_with_size(1, 2, 256, 256);
    let platform = platform_with_factory(Rc::clone(&atlas));
    let window = platform.open_window(WindowOptions::new("atlas", 80, 60)).expect("window");

    let active = window.shared_atlas().expect("factory presenter exposes an atlas");
    assert!(Rc::ptr_eq(&active, &atlas));
    assert_eq!(window.render_path(), WindowRenderPath::Venus);
    assert!(window.uses_gpu());

    let painter = TextPainter::with_shared_atlas(active);
    assert!(
        Rc::ptr_eq(&painter.shared_atlas(), &window.shared_atlas().unwrap()),
        "painter must use the window's exact atlas handle"
    );

    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 80, 60));
    scene.background = Color::BLACK;
    painter.begin_frame();
    painter.draw_text(
        &mut scene,
        Rectangle::from_coords(0, 0, 80, 60),
        4,
        4,
        "A",
        Color::WHITE,
        1,
    );
    assert!(atlas.borrow().pending_len() > 0, "glyph upload queued in the shared atlas");
    assert!(atlas.borrow().len() > 0);
    let pending_before = atlas.borrow().pending_len();

    let frame = window.draw(&scene).expect("fallback frame");
    assert!(frame.software);
    assert!(!frame.uses_gpu());
    assert_eq!(window.render_path(), WindowRenderPath::SoftwareFallback);
    assert_eq!(frame.atlas_uploads, pending_before);
    assert_eq!(atlas.borrow().pending_len(), 0, "fallback presenter drained shared uploads");
    assert!(window.last_frame().is_some());

    let after = window.shared_atlas().expect("software fallback kept the atlas handle");
    assert!(Rc::ptr_eq(&after, &atlas), "fallback presenter must install the same handle");
    assert!(
        Rc::ptr_eq(&after, &window.shared_atlas().unwrap()),
        "accessor reflects the now-active software presenter"
    );
    assert!(!window.uses_gpu());
}

#[test]
fn software_only_window_reports_presenter_atlas_absence() {
    let surface: Rc<dyn SoftwareSurface> = Rc::new(display_with_draw(MockDraw::new(), 64, 64));
    let platform = R9Platform::with_parts(
        "software",
        Rc::new(MockWsys::new()),
        surface,
        None,
        test_display(64, 64, 1.0),
    );
    let window = platform.open_window(WindowOptions::new("cpu", 64, 64)).expect("window");
    assert_eq!(window.render_path(), WindowRenderPath::Software);
    assert!(window.shared_atlas().is_none());
}
