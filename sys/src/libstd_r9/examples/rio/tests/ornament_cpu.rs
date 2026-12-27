//! CPU ornament quad adapter tests: ordered source-over, canonical +127
//! rounding, clipping, straight-alpha layers, and production API isolation.

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::Rgba;
use r9_draw::geom::{Point, Rectangle};
use rio::desktop::{Surface, SurfaceOp};
use rio::effects::Compositor;
use rio::geometry::rounded_row_span;
use rio::ornament::OrnamentQuad;
use rio::window::WinId;

fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn quad(rect: Rectangle, color: Rgba) -> OrnamentQuad {
    OrnamentQuad { rect, color }
}

fn pxq(c: Rgba) -> Px {
    Px::rgba(c.r, c.g, c.b, c.a)
}

fn ref_over(dst: Px, src: Px) -> Px {
    if src.a == 0 {
        return dst;
    }
    if src.a == 255 || dst.a == 0 {
        return src;
    }
    let sa = src.a as u32;
    let da = dst.a as u32;
    if da == 255 {
        let mix = |s: u8, d: u8| ((s as u32 * sa + d as u32 * (255 - sa) + 127) / 255) as u8;
        Px::rgba(mix(src.r, dst.r), mix(src.g, dst.g), mix(src.b, dst.b), 255)
    } else {
        let out_a = (sa * 255 + da * (255 - sa) + 127) / 255;
        let mix = |s: u8, d: u8| {
            ((s as u32 * sa * 255 + d as u32 * da * (255 - sa) + 127 * out_a) / (255 * out_a)) as u8
        };
        Px::rgba(mix(src.r, dst.r), mix(src.g, dst.g), mix(src.b, dst.b), out_a as u8)
    }
}

fn ref_paint(base: &Image, clip: Rectangle, quads: &[OrnamentQuad]) -> Image {
    let mut out = base.clone();
    let bounds = r(0, 0, out.width as i32, out.height as i32);
    let Some(clip) = clip.intersect(bounds) else { return out };
    for q in quads {
        let src = pxq(q.color);
        if src.a == 0 {
            continue;
        }
        let Some(area) = q.rect.intersect(clip) else { continue };
        for y in area.min.y..area.max.y {
            for x in area.min.x..area.max.x {
                let i = (y * out.width as i32 + x) as usize;
                out.pixels[i] = ref_over(out.pixels[i], src);
            }
        }
    }
    out
}

fn diff(a: &Image, b: &Image) -> Option<(u32, u32, Px, Px)> {
    assert_eq!((a.width, a.height), (b.width, b.height));
    for y in 0..a.height {
        for x in 0..a.width {
            if a.pixel(x, y) != b.pixel(x, y) {
                return Some((x, y, a.pixel(x, y), b.pixel(x, y)));
            }
        }
    }
    None
}

#[test]
fn opaque_quads_replace_zero_alpha_skips_and_fast_path_counts_no_blends() {
    let base = Image::filled(8, 6, Px::rgba(10, 20, 30, 255));
    let quads = [
        quad(r(1, 1, 4, 3), Rgba { r: 200, g: 50, b: 25, a: 255 }),
        quad(r(0, 0, 8, 6), Rgba { r: 0, g: 255, b: 0, a: 0 }),
        quad(r(4, 4, 6, 5), Rgba { r: 9, g: 8, b: 7, a: 255 }),
    ];
    let mut c = Compositor::new();
    let mut frame = base.clone();
    c.paint_ornament_quads(&mut frame, r(0, 0, 8, 6), &quads);
    assert_eq!(diff(&frame, &ref_paint(&base, r(0, 0, 8, 6), &quads)), None);
    assert_eq!(frame.pixel(0, 0), Px::rgba(10, 20, 30, 255));
    assert_eq!(frame.pixel(1, 1), Px::rgba(200, 50, 25, 255));
    assert_eq!(frame.pixel(3, 2), Px::rgba(200, 50, 25, 255));
    assert_eq!(frame.pixel(4, 1), Px::rgba(10, 20, 30, 255));
    assert_eq!(frame.pixel(4, 4), Px::rgba(9, 8, 7, 255));
    assert_eq!(frame.pixel(7, 5), Px::rgba(10, 20, 30, 255));
    assert_eq!(c.counters.blends, 0);
    assert_eq!(c.counters.scratch_allocs, 0);
    assert_eq!(c.scratch_capacity(), 0);
    assert_eq!(c.counters.shadow_builds, 0);
    assert_eq!(c.counters.direct_bodies, 0);
    assert_eq!(c.counters.layered_bodies, 0);
}

#[test]
fn translucent_over_opaque_uses_canonical_plus_127_rounding() {
    let base = Image::filled(4, 3, Px::rgba(0, 7, 128, 255));
    let src = Px::rgba(1, 3, 255, 128);
    let quads = [quad(r(1, 1, 3, 2), Rgba { r: 1, g: 3, b: 255, a: 128 })];
    let mut c = Compositor::new();
    let mut frame = base.clone();
    c.paint_ornament_quads(&mut frame, r(0, 0, 4, 3), &quads);
    // Each channel rounds up where truncation would lose a unit:
    // r: 128/255 -> 1 (trunc 0), g: 1273/255 -> 5 (trunc 4), b: 48896/255 -> 192 (trunc 191).
    let want = Px::rgba(1, 5, 192, 255);
    assert_eq!(frame.pixel(1, 1), want);
    assert_eq!(frame.pixel(2, 1), want);
    assert_eq!(frame.pixel(0, 1), base.pixel(0, 1));
    assert_eq!(frame.pixel(1, 0), base.pixel(1, 0));
    assert_eq!(frame.pixel(1, 2), base.pixel(1, 2));
    assert_ne!(want, base.pixel(1, 1).over(src), "generic truncating over must differ");
    assert_eq!(diff(&frame, &ref_paint(&base, r(0, 0, 4, 3), &quads)), None);
    assert_eq!(c.counters.blends, 2);

    // Edge alphas 1 and 254 also keep output alpha 255 over an opaque destination.
    for alpha in [1u8, 254] {
        let q = [quad(r(0, 0, 2, 1), Rgba { r: 200, g: 100, b: 50, a: alpha })];
        let mut frame = base.clone();
        let mut c = Compositor::new();
        c.paint_ornament_quads(&mut frame, r(0, 0, 4, 3), &q);
        assert_eq!(diff(&frame, &ref_paint(&base, r(0, 0, 4, 3), &q)), None);
        for x in 0..2 {
            assert_eq!(frame.pixel(x, 0).a, 255);
        }
        assert_eq!(c.counters.blends, 2);
    }
}

#[test]
fn repeated_overlapping_translucent_quads_match_reference_and_order_matters() {
    let base = Image::filled(6, 4, Px::rgba(0, 0, 0, 255));
    let src = Rgba { r: 3, g: 7, b: 255, a: 128 };
    let stack = [quad(r(1, 1, 5, 3), src), quad(r(1, 1, 5, 3), src)];
    let mut c = Compositor::new();
    let mut frame = base.clone();
    c.paint_ornament_quads(&mut frame, r(0, 0, 6, 4), &stack);
    // Two +127 steps from opaque black:
    // step 1 gives (2,4,128,255), step 2 gives (3,6,192,255).
    let want = Px::rgba(3, 6, 192, 255);
    for y in 1..3 {
        for x in 1..5 {
            assert_eq!(frame.pixel(x, y), want, "{x},{y}");
        }
    }
    assert_eq!(frame.pixel(0, 0), Px::rgba(0, 0, 0, 255));
    assert_eq!(diff(&frame, &ref_paint(&base, r(0, 0, 6, 4), &stack)), None);
    assert_eq!(c.counters.blends, 2 * 4 * 2);

    let mut reference = base.clone();
    for _ in 0..2 {
        for y in 1..3 {
            for x in 1..5 {
                let i = (y * reference.width as i32 + x) as usize;
                reference.pixels[i] = ref_over(reference.pixels[i], pxq(src));
            }
        }
    }
    assert_eq!(diff(&frame, &reference), None);

    let a = quad(r(0, 0, 4, 4), Rgba { r: 250, g: 10, b: 20, a: 128 });
    let b = quad(r(1, 0, 5, 4), Rgba { r: 20, g: 200, b: 250, a: 100 });
    let order_ab = [a.clone(), b.clone()];
    let order_ba = [b, a];
    let mut c_ab = Compositor::new();
    let mut frame_ab = base.clone();
    c_ab.paint_ornament_quads(&mut frame_ab, r(0, 0, 6, 4), &order_ab);
    let mut c_ba = Compositor::new();
    let mut frame_ba = base.clone();
    c_ba.paint_ornament_quads(&mut frame_ba, r(0, 0, 6, 4), &order_ba);
    assert_eq!(diff(&frame_ab, &ref_paint(&base, r(0, 0, 6, 4), &order_ab)), None);
    assert_eq!(diff(&frame_ba, &ref_paint(&base, r(0, 0, 6, 4), &order_ba)), None);
    assert_ne!(frame_ab.pixel(2, 2), frame_ba.pixel(2, 2), "order must be preserved");
    assert_ne!(
        ref_paint(&base, r(0, 0, 6, 4), &order_ab).pixel(2, 2),
        ref_paint(&base, r(0, 0, 6, 4), &order_ba).pixel(2, 2),
    );
    assert_eq!(frame_ab.pixel(5, 2), base.pixel(5, 2));
    assert_eq!(frame_ba.pixel(5, 2), base.pixel(5, 2));
}

#[test]
fn adapter_clips_to_clip_rectangle_screen_bounds_and_skips_degenerate_or_offscreen() {
    let sentinel = Px::rgba(7, 8, 9, 255);
    let base = Image::filled(10, 8, sentinel);
    let clip = r(2, 1, 8, 6);
    let quads = [
        quad(r(-3, -2, 5, 4), Rgba { r: 255, g: 0, b: 0, a: 255 }),
        quad(r(-20, -20, -10, -10), Rgba::rgb(0, 255, 0)),
        quad(r(20, 20, 30, 30), Rgba::rgb(0, 0, 255)),
        quad(r(4, 4, 4, 6), Rgba::rgb(255, 255, 0)),
        quad(r(4, 4, 7, 4), Rgba::rgb(255, 0, 255)),
        quad(r(7, 5, 3, 2), Rgba::rgb(0, 255, 255)),
        quad(r(4, 3, 9, 7), Rgba { r: 0, g: 128, b: 255, a: 128 }),
    ];
    let mut c = Compositor::new();
    let mut frame = base.clone();
    c.paint_ornament_quads(&mut frame, clip, &quads);
    assert_eq!(diff(&frame, &ref_paint(&base, clip, &quads)), None);
    for y in 0..8 {
        for x in 0..10 {
            let in_red = (0..5).contains(&x) && (0..4).contains(&y);
            let in_translucent = (4..9).contains(&x) && (3..7).contains(&y);
            if !clip.contains(Point::new(x, y)) || !(in_red || in_translucent) {
                assert_eq!(frame.pixel(x as u32, y as u32), sentinel, "leak at {x},{y}");
            }
        }
    }
    assert_eq!(frame.pixel(2, 1), Px::rgba(255, 0, 0, 255));
    assert_eq!(frame.pixel(4, 3), ref_over(Px::rgba(255, 0, 0, 255), Px::rgba(0, 128, 255, 128)));
    assert_eq!(frame.pixel(7, 5), ref_over(sentinel, Px::rgba(0, 128, 255, 128)));
    // Oversized off-screen and zero/negative/extent quads never touch counters.
    let before = c.counters.blends;
    let mut untouched = base.clone();
    c.paint_ornament_quads(
        &mut untouched,
        clip,
        &[
            quad(r(-30, -30, -1, -1), Rgba::rgb(1, 2, 3)),
            quad(r(9, 9, 30, 30), Rgba::rgb(1, 2, 3)),
            quad(r(3, 3, 3, 5), Rgba::rgb(1, 2, 3)),
            quad(r(5, 4, 2, 1), Rgba::rgb(1, 2, 3)),
        ],
    );
    assert_eq!(diff(&untouched, &base), None);
    assert_eq!(c.counters.blends, before);
    // Translucent quad clipped to (4,3)-(8,6): 4 x 3 = 12 pixels.
    assert_eq!(c.counters.blends, 12);
}

#[test]
fn canvas_method_respects_canvas_clip_and_shape_clip() {
    let sentinel = Px::rgba(11, 22, 33, 255);
    let shape = r(3, 2, 9, 8);
    let radius = 2;
    let clip = r(1, 1, 11, 9);
    let quads = [
        quad(r(-5, -5, 20, 20), Rgba { r: 200, g: 10, b: 10, a: 255 }),
        quad(r(3, 2, 9, 8), Rgba { r: 0, g: 0, b: 255, a: 128 }),
    ];
    let mut c = Compositor::new();
    let mut frame = Image::filled(12, 10, sentinel);
    {
        let mut cv = c.canvas(&mut frame, clip);
        cv.set_clip_shape(shape, radius);
        cv.paint_ornament_quads(&quads);
    }
    let mut expected = Image::filled(12, 10, sentinel);
    for y in 0..10 {
        let Some((sx0, sx1)) = rounded_row_span(shape, radius, y) else { continue };
        for x in 0..12 {
            if !(clip.contains(Point::new(x, y)) && x >= sx0 && x < sx1) {
                continue;
            }
            let mut p = expected.pixel(x as u32, y as u32);
            for q in &quads {
                if q.rect.contains(Point::new(x, y)) {
                    p = ref_over(p, pxq(q.color));
                }
            }
            expected.set(x as u32, y as u32, p);
        }
    }
    assert_eq!(diff(&frame, &expected), None);
    assert_eq!(frame.pixel(0, 0), sentinel);
    assert_eq!(frame.pixel(3, 2), sentinel, "rounded corner stays outside shape clip");
    assert_eq!(frame.pixel(6, 4), ref_over(Px::rgba(200, 10, 10, 255), Px::rgba(0, 0, 255, 128)));
    let shape_pixels: u64 = (shape.min.y..shape.max.y)
        .filter_map(|y| rounded_row_span(shape, radius, y))
        .map(|(x0, x1)| (x1 - x0) as u64)
        .sum();
    assert!(shape_pixels < 36, "rounded corners exclude pixels");
    assert_eq!(c.counters.blends, shape_pixels);
}

#[test]
fn transparent_and_partial_destination_preserve_straight_alpha_and_match_reference() {
    let base = Image::filled(5, 3, Px::TRANSPARENT);
    let quads = [
        quad(r(0, 0, 3, 3), Rgba { r: 200, g: 100, b: 50, a: 90 }),
        quad(r(2, 0, 4, 3), Rgba { r: 40, g: 80, b: 120, a: 64 }),
        quad(r(4, 0, 5, 3), Rgba { r: 1, g: 2, b: 3, a: 255 }),
    ];
    let mut c = Compositor::new();
    let mut frame = base.clone();
    c.paint_ornament_quads(&mut frame, r(0, 0, 5, 3), &quads);
    assert_eq!(frame.pixel(0, 0), Px::rgba(200, 100, 50, 90));
    assert_eq!(frame.pixel(1, 1), Px::rgba(200, 100, 50, 90));
    let over_first = ref_over(Px::rgba(200, 100, 50, 90), Px::rgba(40, 80, 120, 64));
    assert!(over_first.a > 64 && over_first.a < 255);
    assert_eq!(frame.pixel(2, 1), over_first);
    assert_eq!(frame.pixel(3, 1), Px::rgba(40, 80, 120, 64));
    assert_eq!(frame.pixel(4, 0), Px::rgba(1, 2, 3, 255));
    assert_eq!(diff(&frame, &ref_paint(&base, r(0, 0, 5, 3), &quads)), None);
    assert_eq!(c.counters.blends, 3 * 3 + 2 * 3);

    let partial = Image::filled(4, 2, Px::rgba(10, 20, 30, 128));
    let partial_quads = [quad(r(0, 0, 4, 2), Rgba { r: 220, g: 130, b: 70, a: 110 })];
    let mut c2 = Compositor::new();
    let mut frame2 = partial.clone();
    c2.paint_ornament_quads(&mut frame2, r(0, 0, 4, 2), &partial_quads);
    // out_a = (110*255 + 128*145 + 127)/255 = 183; channels = 136, 86, 54.
    let want = Px::rgba(136, 86, 54, 183);
    for y in 0..2 {
        for x in 0..4 {
            assert_eq!(frame2.pixel(x, y), want, "{x},{y}");
        }
    }
    assert_eq!(diff(&frame2, &ref_paint(&partial, r(0, 0, 4, 2), &partial_quads)), None);
    assert_eq!(c2.counters.blends, 8);
}

#[test]
fn production_surface_api_is_unchanged_and_adapter_uses_no_surface() {
    struct Probe;
    impl Surface for Probe {
        fn has_gui(&self, _win: WinId) -> bool {
            false
        }
        fn upload(&mut self, _src: &Image, _rect: Rectangle, _blend: bool) -> std::io::Result<()> {
            Ok(())
        }
        fn gui(&mut self, _win: WinId, _rect: Rectangle, _opacity: u8) -> std::io::Result<()> {
            Ok(())
        }
        fn show(&mut self, _rect: Rectangle) -> std::io::Result<()> {
            Ok(())
        }
        fn pointer(&mut self, _at: Point, _image: &Image) -> std::io::Result<()> {
            Ok(())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn op_kind(op: SurfaceOp) -> u8 {
        match op {
            SurfaceOp::Upload { .. } => 0,
            SurfaceOp::Gui { .. } => 1,
            SurfaceOp::Show(_) => 2,
            SurfaceOp::Pointer(_) => 3,
        }
    }

    let mut probe = Probe;
    assert!(!probe.has_gui(0));
    probe.upload(&Image::new(1, 1), r(0, 0, 1, 1), false).unwrap();
    probe.gui(0, r(0, 0, 1, 1), 100).unwrap();
    probe.show(r(0, 0, 1, 1)).unwrap();
    probe.pointer(Point::new(0, 0), &Image::new(1, 1)).unwrap();
    probe.flush().unwrap();
    assert_eq!(op_kind(SurfaceOp::Upload { rect: r(0, 0, 1, 1), blend: false }), 0);
    assert_eq!(op_kind(SurfaceOp::Gui { win: 0, rect: r(0, 0, 1, 1), opacity: 100 }), 1);
    assert_eq!(op_kind(SurfaceOp::Show(r(0, 0, 1, 1))), 2);
    assert_eq!(op_kind(SurfaceOp::Pointer(Point::new(0, 0))), 3);

    let mut c = Compositor::new();
    let mut frame = Image::filled(3, 3, Px::TRANSPARENT);
    c.paint_ornament_quads(&mut frame, r(0, 0, 3, 3), &[quad(r(0, 0, 3, 3), Rgba::rgb(1, 2, 3))]);
    assert_eq!(frame.pixel(1, 1), Px::rgba(1, 2, 3, 255));
    assert_eq!(c.counters.blends, 0);
    assert_eq!(c.counters.scratch_allocs, 0);
}
