mod support;

use std::cell::RefCell;
use std::rc::Rc;

use r9_draw::{Color, Display, RGBA32, Rectangle};
use r9_gpui::{
    AtlasKind, AtlasRect, AtlasTile, MonochromeSprite, Scene, ScenePresenter, ScenePrimitive,
    SoftwareScenePresenter, SoftwareSurface,
};
use support::MockDraw;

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

fn tile(width: u32, height: u32) -> AtlasTile {
    AtlasTile { kind: AtlasKind::Monochrome, rect: AtlasRect::new(1, 1, width, height), image: 1 }
}

#[test]
fn software_presenter_draws_glyph_mask_runs_instead_of_a_solid_block() {
    let fills = Rc::new(Fills::default());
    let mut presenter = SoftwareScenePresenter::new(fills.clone(), 64, 64);
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 64, 64));
    let mask = vec![255, 0, 255, 0, 255, 0];
    scene.push(ScenePrimitive::MonochromeSprite(
        MonochromeSprite::new(Rectangle::from_coords(10, 20, 13, 22), tile(3, 2), Color::WHITE)
            .with_mask(mask),
    ));
    presenter.render(&scene).expect("render");
    assert_eq!(
        fills.0.borrow().clone(),
        vec![
            (Rectangle::from_coords(10, 20, 11, 21), Color::WHITE),
            (Rectangle::from_coords(12, 20, 13, 21), Color::WHITE),
            (Rectangle::from_coords(11, 21, 12, 22), Color::WHITE),
        ]
    );
}

#[test]
fn software_presenter_clips_glyph_mask_runs_to_the_sprite_clip() {
    let fills = Rc::new(Fills::default());
    let mut presenter = SoftwareScenePresenter::new(fills.clone(), 64, 64);
    let mut scene = Scene::new(Rectangle::from_coords(0, 0, 64, 64));
    let mut sprite =
        MonochromeSprite::new(Rectangle::from_coords(10, 20, 13, 22), tile(3, 2), Color::WHITE)
            .with_mask(vec![255, 0, 255, 0, 255, 0]);
    sprite.clip = Rectangle::from_coords(11, 20, 13, 22);
    scene.push(ScenePrimitive::MonochromeSprite(sprite));
    presenter.render(&scene).expect("render");
    assert_eq!(
        fills.0.borrow().clone(),
        vec![
            (Rectangle::from_coords(12, 20, 13, 21), Color::WHITE),
            (Rectangle::from_coords(11, 21, 12, 22), Color::WHITE),
        ]
    );
}

#[test]
fn software_surface_translates_scene_rects_to_the_window_screen_origin() {
    let draw = MockDraw::new();
    let display = Display::new(draw.clone(), Rectangle::from_coords(10, 20, 90, 80), RGBA32);
    // First fill allocates the colour tile and opaque mask; the next is one draw packet.
    display.fill_rect(Rectangle::from_coords(0, 0, 1, 1), Color::WHITE).expect("warm");
    display.flush().expect("flush warm");
    let before = draw.bytes().len();
    display.fill_rect(Rectangle::from_coords(0, 0, 5, 5), Color::WHITE).expect("fill");
    display.flush().expect("flush fill");
    let bytes = draw.bytes();
    let packet = &bytes[before..];
    assert!(packet.len() >= 45, "one draw packet, got {}", packet.len());
    let at = |offset: usize| i32::from_le_bytes(packet[offset..offset + 4].try_into().unwrap());
    assert_eq!((at(13), at(17), at(21), at(25)), (10, 20, 15, 25));
}
