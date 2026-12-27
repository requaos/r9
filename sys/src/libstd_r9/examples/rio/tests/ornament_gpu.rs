//! O4 host full-scene oracle tests for V3D/Mali ornament quads.
//!
//! Host evidence only: in-memory `r9_gpui::SoftwareSurface` oracle and CPU
//! `Compositor::paint_ornament_quads` comparison; no physical hardware claim.

use std::cell::RefCell;
use std::rc::Rc;

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::Rgba;
use r9_draw::geom::Rectangle;
use r9_draw::Color;
use r9_gpui::atlas::{AtlasKind, AtlasRect, AtlasTile};
use r9_gpui::scene::{PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow};
use r9_gpui::theme::to_draw_color;
use r9_gpui::{ScenePresenter, SoftwareScenePresenter, SoftwareSurface};
use rio::desktop::ornament_scene_quads;
use rio::effects::Compositor;
use rio::ornament::OrnamentQuad;

struct OracleSurface {
    width: u32,
    height: u32,
    pixels: RefCell<Vec<u8>>,
    fills: RefCell<Vec<(Rectangle, Color)>>,
}

impl OracleSurface {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: RefCell::new(vec![0; (width as usize) * (height as usize) * 4]),
            fills: RefCell::new(Vec::new()),
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        self.pixels.borrow().clone()
    }

    fn fills(&self) -> Vec<(Rectangle, Color)> {
        self.fills.borrow().clone()
    }
}

fn blend_channel(src: u8, dst: u8, alpha: u32, inv: u32) -> u8 {
    ((u32::from(src) * alpha + u32::from(dst) * inv + 127) / 255) as u8
}

fn source_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let sa = u32::from(src[3]);
    let da = u32::from(dst[3]);
    if sa == 0 {
        return dst;
    }
    if sa == 255 || da == 0 {
        return src;
    }
    let inv = 255 - sa;
    if da == 255 {
        return [
            blend_channel(src[0], dst[0], sa, inv),
            blend_channel(src[1], dst[1], sa, inv),
            blend_channel(src[2], dst[2], sa, inv),
            255,
        ];
    }
    let out_a = (sa * 255 + da * inv + 127) / 255;
    let mix = |s: u8, d: u8| -> u8 {
        ((u32::from(s) * sa * 255 + u32::from(d) * da * inv + 127 * out_a) / (255 * out_a)) as u8
    };
    [
        mix(src[0], dst[0]),
        mix(src[1], dst[1]),
        mix(src[2], dst[2]),
        out_a as u8,
    ]
}

impl SoftwareSurface for OracleSurface {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> std::io::Result<()> {
        self.fills.borrow_mut().push((rect, color));
        let screen = Rectangle::from_coords(0, 0, self.width as i32, self.height as i32);
        let Some(rect) = rect.canonical().intersect(screen) else {
            return Ok(());
        };
        if rect.is_empty() || color.a() == 0 {
            return Ok(());
        }
        let mut pixels = self.pixels.borrow_mut();
        let src = [color.r(), color.g(), color.b(), color.a()];
        for y in rect.min.y..rect.max.y {
            for x in rect.min.x..rect.max.x {
                let off = ((y as usize) * (self.width as usize) + x as usize) * 4;
                let dst = [pixels[off], pixels[off + 1], pixels[off + 2], pixels[off + 3]];
                let out = source_over(dst, src);
                pixels[off..off + 4].copy_from_slice(&out);
            }
        }
        Ok(())
    }

    fn flush(&self) -> std::io::Result<()> {
        Ok(())
    }
}

fn render_software(scene: &Scene, width: u32, height: u32) -> (Vec<u8>, Vec<(Rectangle, Color)>) {
    let surface = Rc::new(OracleSurface::new(width, height));
    let mut presenter = SoftwareScenePresenter::new(
        surface.clone() as Rc<dyn SoftwareSurface>,
        width,
        height,
    );
    let frame = presenter.render(scene).expect("software presenter renders scene");
    assert_eq!(frame.primitives, scene.len());
    assert_eq!(frame.draw_calls, scene.len());
    assert!(frame.software);
    (surface.snapshot(), surface.fills())
}

fn cpu_ornament_pixels(screen: Rectangle, background: Rgba, quads: &[OrnamentQuad]) -> Vec<u8> {
    assert_eq!(screen.min.x, 0);
    assert_eq!(screen.min.y, 0);
    let width = screen.dx() as u32;
    let height = screen.dy() as u32;
    let mut frame = Image::filled(
        width,
        height,
        Px::rgba(background.r, background.g, background.b, background.a),
    );
    let mut compositor = Compositor::new();
    compositor.paint_ornament_quads(&mut frame, screen, quads);
    let mut out = Vec::with_capacity(frame.pixels.len() * 4);
    for px in &frame.pixels {
        out.extend_from_slice(&[px.r, px.g, px.b, px.a]);
    }
    out
}

fn scene_with_quads(screen: Rectangle, background: Rgba, quads: &[OrnamentQuad]) -> Scene {
    let mut scene = Scene::new(screen);
    scene.background = to_draw_color(background);
    for quad in ornament_scene_quads(quads, screen) {
        scene.push(ScenePrimitive::Quad(quad));
    }
    scene
}

fn assert_frame_eq(expected: &[u8], actual: &[u8], width: u32) {
    assert_eq!(expected.len(), actual.len());
    for (i, (want, got)) in expected.iter().zip(actual).enumerate() {
        if want != got {
            let pixel = i / 4;
            let x = pixel as u32 % width;
            let y = pixel as u32 / width;
            let off = pixel * 4;
            panic!(
                "pixel ({x},{y}) mismatch: expected {:?}, got {:?}",
                &expected[off..off + 4],
                &actual[off..off + 4]
            );
        }
    }
}

fn pixel_at(pixels: &[u8], width: u32, x: usize, y: usize) -> [u8; 4] {
    let off = (y * width as usize + x) * 4;
    [pixels[off], pixels[off + 1], pixels[off + 2], pixels[off + 3]]
}

fn classify_primitive(primitive: &ScenePrimitive) -> &'static str {
    match primitive {
        ScenePrimitive::Quad(_) => "quad",
        ScenePrimitive::Shadow(_) => "shadow",
        ScenePrimitive::MonochromeSprite(_) => "monochrome_sprite",
        ScenePrimitive::PolychromeSprite(_) => "polychrome_sprite",
        ScenePrimitive::Underline(_) => "underline",
    }
}

#[test]
fn ornament_scene_quads_preserve_fields_order_clip_and_straight_alpha_without_radius_or_border() {
    let screen = Rectangle::from_coords(0, 0, 64, 48);
    let reversed_screen = Rectangle::from_coords(64, 48, 0, 0);
    let quads = [
        OrnamentQuad {
            rect: Rectangle::from_coords(1, 2, 5, 7),
            color: Rgba { r: 0x11, g: 0x22, b: 0x33, a: 0xFF },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(5, 4, 12, 9),
            color: Rgba { r: 0xAA, g: 0xBB, b: 0xCC, a: 0x80 },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(5, 4, 12, 9),
            color: Rgba { r: 0x01, g: 0x02, b: 0x03, a: 0x40 },
        },
    ];
    let emitted = ornament_scene_quads(&quads, screen);
    assert_eq!(emitted, ornament_scene_quads(&quads, reversed_screen));
    assert_eq!(emitted, ornament_scene_quads(&quads, screen));
    assert_eq!(emitted.len(), quads.len());

    for (raw, quad) in quads.iter().zip(&emitted) {
        assert_eq!(quad.bounds, raw.rect);
        assert_eq!(quad.clip, screen);
        assert_eq!(quad.background, to_draw_color(raw.color));
        assert_eq!(quad.border, Color::TRANSPARENT);
        assert_eq!(quad.corner_radii, [0.0; 4]);
        assert_eq!(quad.border_widths, [0.0; 4]);
    }
    assert_eq!(emitted[1].background, Color(0xAABB_CC80));
    assert_eq!(emitted[1].background.a(), 0x80);
    assert!(ornament_scene_quads(&[], screen).is_empty());
}

#[test]
fn complete_scene_orders_shadow_ornaments_border_body_and_gui_per_window() {
    let screen = Rectangle::from_coords(0, 0, 64, 48);
    let background = Rgba { r: 16, g: 24, b: 32, a: 0xFF };
    let lower_quads = [
        OrnamentQuad {
            rect: Rectangle::from_coords(1, 6, 5, 10),
            color: Rgba { r: 220, g: 180, b: 60, a: 0xFF },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(2, 8, 5, 14),
            color: Rgba { r: 60, g: 140, b: 220, a: 128 },
        },
    ];
    let upper_quads = [
        OrnamentQuad {
            rect: Rectangle::from_coords(4, 12, 20, 14),
            color: Rgba { r: 250, g: 250, b: 250, a: 160 },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(16, 15, 20, 20),
            color: Rgba { r: 10, g: 30, b: 20, a: 0xFF },
        },
    ];
    let mut scene = Scene::new(screen);
    scene.background = to_draw_color(background);

    let mut lower_shadow = Shadow::new(
        Rectangle::from_coords(4, 4, 20, 20),
        to_draw_color(Rgba { r: 0, g: 0, b: 0, a: 96 }),
        3.0,
    );
    lower_shadow.clip = screen;
    scene.push(ScenePrimitive::Shadow(lower_shadow.clone()));
    for quad in ornament_scene_quads(&lower_quads, screen) {
        scene.push(ScenePrimitive::Quad(quad));
    }
    let lower_border = Quad::new(Rectangle::from_coords(6, 5, 18, 18), Color::rgba(180, 180, 180, 255))
        .with_radius([2.0; 4]);
    scene.push(ScenePrimitive::Quad(lower_border.clone()));
    let lower_body = Quad::new(
        Rectangle::from_coords(7, 6, 17, 17),
        Color::rgba(30, 70, 110, 255),
    );
    scene.push(ScenePrimitive::Quad(lower_body.clone()));

    let mut upper_shadow = Shadow::new(
        Rectangle::from_coords(18, 7, 62, 45),
        to_draw_color(Rgba { r: 0, g: 0, b: 0, a: 80 }),
        3.0,
    );
    upper_shadow.clip = screen;
    scene.push(ScenePrimitive::Shadow(upper_shadow.clone()));
    for quad in ornament_scene_quads(&upper_quads, screen) {
        scene.push(ScenePrimitive::Quad(quad));
    }
    let upper_border = Quad::new(
        Rectangle::from_coords(20, 8, 60, 44),
        Color::rgba(180, 180, 180, 255),
    );
    scene.push(ScenePrimitive::Quad(upper_border.clone()));
    let upper_body = Quad::new(
        Rectangle::from_coords(21, 9, 59, 43),
        Color::rgba(60, 40, 90, 255),
    );
    scene.push(ScenePrimitive::Quad(upper_body.clone()));
    let tile = AtlasTile {
        kind: AtlasKind::Polychrome,
        rect: AtlasRect::new(0, 0, 4, 4),
        image: 1,
    };
    let publish = Rectangle::from_coords(22, 10, 58, 42);
    let mut sprite = PolychromeSprite::new(publish, tile);
    sprite.clip = publish;
    scene.push(ScenePrimitive::PolychromeSprite(sprite));

    let primitives = scene.primitives();
    assert_eq!(primitives.len(), 11);
    assert_eq!(primitives[0], ScenePrimitive::Shadow(lower_shadow.clone()));
    for (i, quad) in ornament_scene_quads(&lower_quads, screen).into_iter().enumerate() {
        assert_eq!(primitives[1 + i], ScenePrimitive::Quad(quad));
    }
    assert_eq!(primitives[3], ScenePrimitive::Quad(lower_border.clone()));
    assert_eq!(primitives[4], ScenePrimitive::Quad(lower_body.clone()));
    assert_eq!(primitives[5], ScenePrimitive::Shadow(upper_shadow.clone()));
    for (i, quad) in ornament_scene_quads(&upper_quads, screen).into_iter().enumerate() {
        assert_eq!(primitives[6 + i], ScenePrimitive::Quad(quad));
    }
    assert_eq!(primitives[8], ScenePrimitive::Quad(upper_border.clone()));
    assert_eq!(primitives[9], ScenePrimitive::Quad(upper_body.clone()));
    assert!(matches!(primitives[10], ScenePrimitive::PolychromeSprite(_)));

    let kinds: Vec<&str> = primitives.iter().map(classify_primitive).collect();
    assert_eq!(kinds.iter().filter(|kind| **kind == "shadow").count(), 2);
    assert_eq!(kinds.iter().filter(|kind| **kind == "quad").count(), 8);
    assert_eq!(kinds.iter().filter(|kind| **kind == "polychrome_sprite").count(), 1);

    let (_, fills) = render_software(&scene, 64, 48);
    assert_eq!(fills.len(), 12);
    assert_eq!(fills[0], (screen, scene.background));
    assert!(matches!(primitives[0], ScenePrimitive::Shadow(_)));
    assert_eq!(fills[1], (lower_shadow.bounds, lower_shadow.color));
    assert_eq!(fills[2], (lower_quads[0].rect, to_draw_color(lower_quads[0].color)));
    assert_eq!(fills[3], (lower_quads[1].rect, to_draw_color(lower_quads[1].color)));
    assert_eq!(fills[4], (lower_border.bounds, lower_border.background));
    assert_eq!(fills[5], (lower_body.bounds, lower_body.background));
    assert_eq!(fills[6], (upper_shadow.bounds, upper_shadow.color));
    assert_eq!(fills[7], (upper_quads[0].rect, to_draw_color(upper_quads[0].color)));
    assert_eq!(fills[8], (upper_quads[1].rect, to_draw_color(upper_quads[1].color)));
    assert_eq!(fills[9], (upper_border.bounds, upper_border.background));
    assert_eq!(fills[10], (upper_body.bounds, upper_body.background));
    assert_eq!(fills[11], (publish, Color::WHITE));
}

#[test]
fn software_oracle_matches_cpu_canonical_pixels_for_opaque_and_overlapping_translucent_quads() {
    let screen = Rectangle::from_coords(0, 0, 24, 16);
    let background = Rgba { r: 32, g: 48, b: 64, a: 0xFF };
    let quads = [
        OrnamentQuad {
            rect: Rectangle::from_coords(2, 2, 12, 10),
            color: Rgba { r: 200, g: 50, b: 20, a: 0xFF },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(5, 5, 15, 13),
            color: Rgba { r: 40, g: 150, b: 180, a: 0x80 },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(8, 3, 18, 8),
            color: Rgba { r: 240, g: 64, b: 128, a: 0x60 },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(10, 4, 16, 7),
            color: Rgba { r: 16, g: 224, b: 48, a: 0x37 },
        },
    ];
    let scene = scene_with_quads(screen, background, &quads);
    let (pixels, fills) = render_software(&scene, 24, 16);
    let cpu = cpu_ornament_pixels(screen, background, &quads);
    assert_frame_eq(&cpu, &pixels, 24);
    assert_eq!(fills.len(), 5);
    assert_eq!(fills[0], (screen, scene.background));
    for (i, quad) in quads.iter().enumerate() {
        assert_eq!(fills[1 + i], (quad.rect, to_draw_color(quad.color)));
    }

    assert_eq!(pixel_at(&pixels, 24, 0, 0), [32, 48, 64, 255]);
    assert_eq!(pixel_at(&pixels, 24, 3, 3), [200, 50, 20, 255]);
    assert_eq!(pixel_at(&pixels, 24, 6, 12), [36, 99, 122, 255]);
    assert_eq!(pixel_at(&pixels, 24, 6, 6), [120, 100, 100, 255]);
    assert_eq!(pixel_at(&pixels, 24, 13, 7), [113, 86, 124, 255]);
    assert_eq!(pixel_at(&pixels, 24, 16, 4), [110, 54, 88, 255]);
    assert_eq!(pixel_at(&pixels, 24, 12, 4), [90, 91, 79, 255]);
    assert_eq!(pixel_at(&pixels, 24, 11, 5), [133, 116, 97, 255]);
    assert_eq!(pixel_at(&pixels, 24, 10, 4), [172, 91, 58, 255]);
    assert_eq!(pixel_at(&pixels, 24, 13, 5), [92, 116, 108, 255]);
}

#[test]
fn overlapping_translucent_order_swap_matches_cpu_and_changes_pixels() {
    let screen = Rectangle::from_coords(0, 0, 12, 8);
    let background = Rgba { r: 32, g: 48, b: 64, a: 0xFF };
    let first = OrnamentQuad {
        rect: Rectangle::from_coords(2, 1, 10, 7),
        color: Rgba { r: 240, g: 64, b: 128, a: 0x60 },
    };
    let second = OrnamentQuad {
        rect: Rectangle::from_coords(4, 2, 11, 6),
        color: Rgba { r: 16, g: 224, b: 48, a: 0x37 },
    };
    let forward_quads = [first.clone(), second.clone()];
    let swapped_quads = [second.clone(), first.clone()];
    let forward = scene_with_quads(screen, background, &forward_quads);
    let swapped = scene_with_quads(screen, background, &swapped_quads);

    let (forward_pixels, forward_fills) = render_software(&forward, 12, 8);
    let (swapped_pixels, swapped_fills) = render_software(&swapped, 12, 8);
    assert_frame_eq(
        &cpu_ornament_pixels(screen, background, &forward_quads),
        &forward_pixels,
        12,
    );
    assert_frame_eq(
        &cpu_ornament_pixels(screen, background, &swapped_quads),
        &swapped_pixels,
        12,
    );

    assert_eq!(forward_fills[1].0, first.rect);
    assert_eq!(forward_fills[2].0, second.rect);
    assert_eq!(swapped_fills[1].0, second.rect);
    assert_eq!(swapped_fills[2].0, first.rect);
    assert_eq!(pixel_at(&forward_pixels, 12, 5, 3), [90, 91, 79, 255]);
    assert_eq!(pixel_at(&swapped_pixels, 12, 5, 3), [108, 78, 86, 255]);
    assert_ne!(forward_pixels, swapped_pixels);
}

#[test]
fn software_oracle_and_cpu_crop_quads_to_screen_and_skip_off_screen() {
    let width = 20;
    let height = 14;
    let screen = Rectangle::from_coords(0, 0, width, height);
    let background = Rgba { r: 10, g: 20, b: 30, a: 0xFF };
    let quads = [
        OrnamentQuad {
            rect: Rectangle::from_coords(-4, -3, 6, 5),
            color: Rgba { r: 200, g: 100, b: 50, a: 0xFF },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(14, 10, 30, 25),
            color: Rgba { r: 80, g: 160, b: 240, a: 0x80 },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(-2, 6, 25, 9),
            color: Rgba { r: 240, g: 200, b: 80, a: 0x64 },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(25, 0, 30, 5),
            color: Rgba { r: 255, g: 0, b: 0, a: 0xFF },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(-10, -10, -2, -2),
            color: Rgba { r: 0, g: 255, b: 0, a: 0xFF },
        },
        OrnamentQuad {
            rect: Rectangle::from_coords(20, 14, 22, 16),
            color: Rgba { r: 0, g: 0, b: 255, a: 0xFF },
        },
    ];
    let scene = scene_with_quads(screen, background, &quads);
    assert_eq!(scene.len(), quads.len());
    let (pixels, fills) = render_software(&scene, width as u32, height as u32);
    let cpu = cpu_ornament_pixels(screen, background, &quads);
    assert_frame_eq(&cpu, &pixels, width as u32);
    assert_eq!(
        fills,
        [
            (screen, scene.background),
            (Rectangle::from_coords(0, 0, 6, 5), to_draw_color(quads[0].color)),
            (Rectangle::from_coords(14, 10, 20, 14), to_draw_color(quads[1].color)),
            (Rectangle::from_coords(0, 6, 20, 9), to_draw_color(quads[2].color)),
        ]
    );

    assert_eq!(pixel_at(&pixels, width as u32, 0, 0), [200, 100, 50, 255]);
    assert_eq!(pixel_at(&pixels, width as u32, 19, 13), [45, 90, 135, 255]);
    assert_eq!(pixel_at(&pixels, width as u32, 0, 7), [100, 91, 50, 255]);
    assert_eq!(pixel_at(&pixels, width as u32, 5, 10), [10, 20, 30, 255]);
    assert_eq!(pixel_at(&pixels, width as u32, 13, 13), [10, 20, 30, 255]);
}

#[test]
fn ornament_quads_emit_only_expected_scene_primitives() {
    let screen = Rectangle::from_coords(0, 0, 16, 12);
    let quads = [OrnamentQuad {
        rect: Rectangle::from_coords(2, 3, 6, 8),
        color: Rgba { r: 10, g: 20, b: 30, a: 0xFF },
    }];
    let scene = scene_with_quads(screen, Rgba { r: 1, g: 2, b: 3, a: 0xFF }, &quads);
    assert_eq!(scene.len(), 1);
    assert_eq!(classify_primitive(&scene.primitives()[0]), "quad");
    let mut keeper = scene;
    let mut shadow = Shadow::new(
        Rectangle::from_coords(1, 1, 4, 4),
        to_draw_color(Rgba { r: 0, g: 0, b: 0, a: 64 }),
        2.0,
    );
    shadow.clip = screen;
    keeper.push(ScenePrimitive::Shadow(shadow));
    let tile = AtlasTile {
        kind: AtlasKind::Monochrome,
        rect: AtlasRect::new(0, 0, 2, 2),
        image: 2,
    };
    keeper.push(ScenePrimitive::PolychromeSprite(PolychromeSprite::new(
        Rectangle::from_coords(4, 4, 8, 8),
        tile,
    )));
    let kinds: Vec<&str> = keeper.primitives().iter().map(classify_primitive).collect();
    assert_eq!(kinds, ["quad", "shadow", "polychrome_sprite"]);
}
