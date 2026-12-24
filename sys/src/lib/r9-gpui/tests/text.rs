//! Shared text painter: font selection/defaults, metrics, glyph generation
//! invalidation and sprite emission.

use std::rc::Rc;

use r9_desktop_config::{FontSpec, FontWeight, ResolvedDesktop};
use r9_draw::{Color, Rectangle};
use r9_font::UiFont;
use r9_gpui::atlas::GlyphAtlas;
use r9_gpui::scene::{Scene, ScenePrimitive};
use r9_gpui::text::{CELL_H, CELL_W, GLYPH_H, GLYPH_W, TextPainter};
use r9_gpui::theme::Theme;

const NERD_FONTS: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../../../xtask/fixtures/fonts/nerd");

fn bounds() -> Rectangle {
    Rectangle::from_coords(0, 0, 400, 80)
}

fn hack_spec(size: u32) -> FontSpec {
    FontSpec::Ttf {
        path: format!("{NERD_FONTS}/HackNerdFontMono-Regular.ttf"),
        fallback_paths: vec![format!("{NERD_FONTS}/DejaVuSansMNerdFontMono-Regular.ttf")],
        scale: 2,
        size,
        line_spacing: 2,
        padding: 6,
        weight: FontWeight::Normal,
        antialias: true,
    }
}

fn theme_with_font(font: FontSpec) -> Theme {
    let mut resolved = ResolvedDesktop::default();
    resolved.font = font;
    Theme::from_resolved(&resolved)
}

fn sprites(scene: &Scene) -> Vec<&r9_gpui::scene::MonochromeSprite> {
    scene
        .primitives()
        .iter()
        .filter_map(|primitive| match primitive {
            ScenePrimitive::MonochromeSprite(sprite) => Some(sprite),
            _ => None,
        })
        .collect()
}

#[test]
fn painter_emits_monochrome_sprites_not_placeholder_quads() {
    let font = Rc::new(UiFont::from_paths(&["/no/such/font.ttf".to_string()], 16.0, true));
    let painter = TextPainter::with_font(GlyphAtlas::with_size(1, 2, 1024, 1024), font);
    let mut scene = Scene::new(bounds());
    painter.begin_frame();
    let clip = Rectangle::from_coords(0, 0, 200, 40);
    painter.draw_text(&mut scene, clip, 2, 2, "Aa1", Color::WHITE, 1);
    let glyphs = sprites(&scene);
    assert_eq!(glyphs.len(), 3);
    for sprite in &glyphs {
        assert!(sprite.mask.len() >= (GLYPH_W * GLYPH_H) as usize);
        assert!(sprite.mask.iter().any(|&byte| byte != 0), "blank glyph mask");
    }
    assert!(scene.primitives().iter().all(|p| !matches!(p, ScenePrimitive::Quad(_))));
    assert!(painter.visible_text().contains("Aa1"));
    assert!(painter.atlas_pending() > 0);
}

#[test]
fn ttf_painter_uses_cell_masks_and_hack_descenders() {
    let font = Rc::new(UiFont::from_paths(
        &[
            format!("{NERD_FONTS}/HackNerdFontMono-Regular.ttf"),
            format!("{NERD_FONTS}/DejaVuSansMNerdFontMono-Regular.ttf"),
        ],
        14.5,
        true,
    ));
    assert!(font.has_ttf(), "Hack Nerd Font Mono fixture did not load");
    let painter = TextPainter::with_font(GlyphAtlas::with_size(1, 2, 1024, 1024), font);
    let cell_w = painter.cell_width(1);
    let cell_h = painter.cell_height(1);
    assert!(cell_w > 0 && cell_h > 0);
    let mut scene = Scene::new(bounds());
    painter.begin_frame();
    let clip = Rectangle::from_coords(0, 0, 200, 40);
    painter.draw_text(&mut scene, clip, 2, 2, "pg", Color::WHITE, 1);
    let glyphs = sprites(&scene);
    assert_eq!(glyphs.len(), 2);
    for sprite in &glyphs {
        assert_eq!(sprite.mask.len(), (cell_w * cell_h) as usize);
        assert!(sprite.mask.iter().any(|&byte| byte != 0), "blank glyph mask");
    }
    let g = glyphs[1];
    let bottom_lit = ((cell_h / 2) as usize..cell_h as usize)
        .any(|row| (0..cell_w as usize).any(|col| g.mask[row * cell_w as usize + col] != 0));
    assert!(bottom_lit, "g has no descender pixels in the bottom rows");
}

#[test]
fn default_metrics_preserve_installer_look_and_scale_with_font_spec() {
    // Empty path list forces the deterministic bitmap metric path at the
    // baseline native size and 1.0× scale.
    let font = Rc::new(UiFont::from_paths(&[], 14.5, true));
    let painter = TextPainter::with_font(GlyphAtlas::with_size(1, 2, 1024, 1024), font);
    assert_eq!(painter.cell_width(1), CELL_W);
    assert_eq!(painter.cell_height(1), CELL_H);
    assert_eq!(painter.cell_width(2), 11);
    assert_eq!(painter.cell_height(2), 19);
    assert_eq!(painter.line_height(1), CELL_H + 2);
    assert_eq!(painter.text_width("abc", 1), 24);
    assert_eq!(painter.truncate_to_width("abcdef", 24, 1), "ab…");

    // Baseline shell.font.scale = 2 is 1.0×; larger scale/size grows metrics.
    let base = theme_with_font(FontSpec::Builtin {
        scale: 2,
        size: 0,
        line_spacing: 2,
        padding: 6,
        weight: FontWeight::Normal,
        antialias: false,
    });
    let large = theme_with_font(FontSpec::Builtin {
        scale: 5,
        size: 0,
        line_spacing: 2,
        padding: 6,
        weight: FontWeight::Normal,
        antialias: false,
    });
    let painter = TextPainter::new();
    painter.ensure_font(&base);
    assert_eq!(painter.font().font_scale(), 1.0);
    let base_w = painter.cell_width(1);
    painter.ensure_font(&large);
    assert!(painter.font().font_scale() > 1.0);
    assert!(painter.cell_width(1) > base_w);
}

#[test]
fn glyph_generation_invalidates_cache_and_atlas_on_font_change() {
    let theme_a = theme_with_font(hack_spec(16));
    let theme_b = theme_with_font(hack_spec(22));
    let painter = TextPainter::new();
    painter.ensure_font(&theme_a);
    let generation_a = painter.font_generation();
    assert_eq!(painter.font_key(), Some(theme_a.font.clone()));
    assert!(painter.font().has_ttf());

    let clip = Rectangle::from_coords(0, 0, 200, 40);
    let mut scene = Scene::new(bounds());
    painter.draw_text(&mut scene, clip, 2, 2, "A", Color::WHITE, 1);
    assert!(painter.atlas_pending() > 0);
    assert!(painter.atlas_len() > 0);

    // Same key: no rebuild, no generation bump, cached glyph reuse.
    painter.ensure_font(&theme_a);
    assert_eq!(painter.font_generation(), generation_a);
    let pending = painter.atlas_pending();
    let mut scene2 = Scene::new(bounds());
    painter.draw_text(&mut scene2, clip, 2, 2, "A", Color::WHITE, 1);
    assert_eq!(painter.atlas_pending(), pending);
    assert_eq!(sprites(&scene2).len(), 1);

    // Changed font: generation bumps, glyph cache clears, atlas plane resets.
    painter.ensure_font(&theme_b);
    let generation_b = painter.font_generation();
    assert!(generation_b > generation_a);
    assert_eq!(painter.font_key(), Some(theme_b.font.clone()));
    assert_eq!(painter.atlas_pending(), 0);
    assert_eq!(painter.atlas_len(), 0);

    let mut scene3 = Scene::new(bounds());
    painter.draw_text(&mut scene3, clip, 2, 2, "A", Color::WHITE, 1);
    assert!(painter.atlas_pending() > 0, "new generation re-rasterizes");
    assert_eq!(sprites(&scene3).len(), 1);
}

#[test]
fn set_resolved_font_rebuilds_only_when_spec_changes() {
    let mut resolved = ResolvedDesktop::default();
    resolved.font = hack_spec(16);
    let painter = TextPainter::new();
    painter.set_resolved_font(&resolved);
    let first = painter.font_generation();
    assert_eq!(painter.font_key(), Some(resolved.font.clone()));
    painter.set_resolved_font(&resolved);
    assert_eq!(painter.font_generation(), first);
    resolved.font = hack_spec(20);
    painter.set_resolved_font(&resolved);
    assert!(painter.font_generation() > first);
    assert_eq!(painter.font_key(), Some(resolved.font.clone()));
}

#[test]
fn draw_in_rect_and_wrap_use_instance_metrics() {
    let font = Rc::new(UiFont::from_paths(&[], 14.5, true));
    let painter = TextPainter::with_font(GlyphAtlas::with_size(1, 2, 1024, 1024), font);
    let mut scene = Scene::new(bounds());
    painter.begin_frame();
    let rect = Rectangle::from_coords(0, 0, 80, 20);
    painter.draw_in_rect(&mut scene, rect, "hello", Color::WHITE, 1, 4);
    assert_eq!(sprites(&scene).len(), 5);
    let end = painter.draw_text(&mut scene, rect, 0, 0, "abc", Color::WHITE, 1);
    assert_eq!(end, 3 * painter.cell_width(1));

    let mut wrapped = Scene::new(bounds());
    painter.draw_wrapped(
        &mut wrapped,
        Rectangle::from_coords(0, 0, 40, 60),
        "one two three four",
        Color::WHITE,
        1,
        0,
    );
    assert!(!sprites(&wrapped).is_empty());
    assert!(painter.visible_text().contains("hello"));
}
