//! Presenter capability flags: what a backend renders faithfully.

use std::cell::RefCell;
use std::rc::Rc;

use r9_draw::{Color, Rectangle};
use r9_gpui::presenter::PresenterCapabilities;
use r9_gpui::{ScenePresenter, SoftwareScenePresenter, SoftwareSurface};

#[derive(Default)]
struct Fills(RefCell<Vec<(Rectangle, Color)>>);

impl SoftwareSurface for Fills {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> std::io::Result<()> {
        self.0.borrow_mut().push((rect, color));
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn software_presenter_claims_no_shadow_sprite_or_alpha_support() {
    let presenter = SoftwareScenePresenter::new(Rc::new(Fills::default()), 64, 64);
    assert_eq!(presenter.capabilities(), PresenterCapabilities::NONE);
    let caps = presenter.capabilities();
    assert!(!caps.shadows && !caps.polychrome && !caps.alpha);
}

#[test]
fn capabilities_intersect_field_by_field() {
    let some = PresenterCapabilities { shadows: true, polychrome: false, alpha: true };
    assert_eq!(PresenterCapabilities::ALL.intersect(some), some);
    assert_eq!(some.intersect(PresenterCapabilities::NONE), PresenterCapabilities::NONE);
    assert_eq!(PresenterCapabilities::default(), PresenterCapabilities::NONE);
}
