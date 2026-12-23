//! Pixel oracle for rio's software compositor: opacity layers, drop
//! shadows, shadow cache, damage and display-list ordering.

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{Rgba, ShadowSpec};
use r9_draw::geom::{Point, Rectangle};
use rio::effects::{
    Backdrop, BodyLayer, BodySource, Canvas, Compositor, DisplayList, ShadowCache, WindowLayers,
    damage, px, scale_alpha, shadow_extent, window_extent,
};

fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn shadow(ox: i32, oy: i32, radius: u32, spread: u32, a: u8) -> ShadowSpec {
    ShadowSpec { offset_x: ox, offset_y: oy, radius, spread, color: Rgba { r: 0, g: 0, b: 0, a } }
}

fn wallpaper(w: u32, h: u32) -> Image {
    let mut img = Image::new(w, h);
    for y in 0..h {
        for x in 0..w {
            img.set(x, y, Px::new((x * 5 % 256) as u8, (y * 7 % 256) as u8, 200));
        }
    }
    img
}

// ---- independent reference renderer (naive per-pixel, no running sums) ----

fn ref_over(d: Px, s: Px) -> Px {
    if s.a == 0 {
        return d;
    }
    if s.a == 255 || d.a == 0 {
        return s;
    }
    let sa = s.a as u32;
    let da = d.a as u32 * (255 - sa) / 255;
    let oa = sa + da;
    let mix = |s: u8, d: u8| ((s as u32 * sa + d as u32 * da) / oa) as u8;
    Px::rgba(mix(s.r, d.r), mix(s.g, d.g), mix(s.b, d.b), oa as u8)
}

fn ref_shadow_alpha(win: Rectangle, s: &ShadowSpec, x: i32, y: i32) -> u8 {
    if win.contains(Point::new(x, y)) {
        return 0;
    }
    let sp = s.spread as i32;
    let rad = s.radius as i32;
    let d = (2 * rad + 1) as u32;
    let cov = |x: i32, y: i32| -> u32 {
        let inside = x >= win.min.x - sp + s.offset_x
            && x < win.max.x + sp + s.offset_x
            && y >= win.min.y - sp + s.offset_y
            && y < win.max.y + sp + s.offset_y;
        if inside { 255 } else { 0 }
    };
    let h = |x: i32, y: i32| -> u32 {
        let sum: u32 = (-rad..=rad).map(|i| cov(x + i, y)).sum();
        (sum + d / 2) / d
    };
    let sum: u32 = (-rad..=rad).map(|j| h(x, y + j)).sum();
    let v = (sum + d / 2) / d;
    ((v * s.color.a as u32 + 127) / 255) as u8
}

struct RefWin {
    outer: Rectangle,
    inner: Rectangle,
    border: Px,
    shadow: Option<ShadowSpec>,
    opacity: u8,
    fills: Vec<(Rectangle, Px)>,
}

fn ref_render(
    base: &Image,
    wins: &[RefWin],
    menu: Option<(Rectangle, Px, Px)>,
    pointer: Option<(Point, &Image)>,
) -> Image {
    let mut out = base.clone();
    for y in 0..base.height as i32 {
        for x in 0..base.width as i32 {
            let p = Point::new(x, y);
            let mut c = base.pixel(x as u32, y as u32);
            for w in wins {
                if let Some(s) = &w.shadow {
                    let a = ref_shadow_alpha(w.outer, s, x, y);
                    let sc = px(s.color);
                    c = ref_over(c, sc.with_alpha(a));
                }
                if w.outer.contains(p) && !w.inner.contains(p) {
                    c = ref_over(c, w.border);
                }
                if w.inner.contains(p) && w.opacity > 0 {
                    let mut layer = Px::TRANSPARENT;
                    for (fr, fc) in &w.fills {
                        if fr.contains(p) {
                            layer = ref_over(layer, *fc);
                        }
                    }
                    let a = ((layer.a as u32 * w.opacity as u32 + 50) / 100) as u8;
                    c = ref_over(c, layer.with_alpha(a));
                }
            }
            if let Some((mr, bg, bd)) = menu
                && mr.contains(p)
            {
                let edge = x < mr.min.x + 1 || x >= mr.max.x - 1 || y < mr.min.y + 1 || y >= mr.max.y - 1;
                c = ref_over(c, if edge { bd } else { bg });
            }
            if let Some((at, img)) = pointer {
                let (ix, iy) = (x - at.x, y - at.y);
                if ix >= 0 && iy >= 0 && (ix as u32) < img.width && (iy as u32) < img.height {
                    c = ref_over(c, img.pixel(ix as u32, iy as u32));
                }
            }
            out.set(x as u32, y as u32, c);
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

fn paint_fills(fills: &[(Rectangle, Px)]) -> impl FnMut(&mut Canvas<'_>) + '_ {
    move |cv: &mut Canvas<'_>| {
        for (fr, fc) in fills {
            cv.fill(*fr, *fc);
        }
    }
}

fn render_wins(c: &mut Compositor, base: &Image, wins: &[RefWin]) -> Image {
    let mut frame = Image::new(base.width, base.height);
    let mut painters: Vec<_> = wins.iter().map(|w| paint_fills(&w.fills)).collect();
    let mut list = DisplayList::new(Backdrop::Raster(base));
    for (w, p) in wins.iter().zip(painters.iter_mut()) {
        list.window(WindowLayers {
            outer: w.outer,
            inner: w.inner,
            border: w.border,
            corner_radius: 0,
            bevel: None,
            title: None,
            shadow: w.shadow.clone(),
            body: BodyLayer {
                rect: w.inner,
                opacity: w.opacity,
                corner_radius: 0,
                source: BodySource::Paint(p),
            },
        });
    }
    c.render(&mut frame, list);
    frame
}

fn simple_win(outer: Rectangle, opacity: u8, shadow: Option<ShadowSpec>, body: Px) -> RefWin {
    let inner = outer.inset(1);
    RefWin { outer, inner, border: Px::new(10, 120, 120), shadow, opacity, fills: vec![(inner, body)] }
}

// ---- primitives ----

#[test]
fn scale_alpha_rounds_once() {
    assert_eq!(scale_alpha(255, 50), 128);
    assert_eq!(scale_alpha(255, 100), 255);
    assert_eq!(scale_alpha(255, 0), 0);
    assert_eq!(scale_alpha(1, 50), 1);
    assert_eq!(scale_alpha(1, 49), 0);
    assert_eq!(scale_alpha(200, 85), 170);
    assert_eq!(scale_alpha(255, 250), 255);
}

#[test]
fn fill_replaces_only_when_opaque_and_clips() {
    let mut c = Compositor::new();
    let mut frame = Image::filled(8, 8, Px::new(100, 100, 100));
    {
        let mut cv = c.canvas(&mut frame, r(1, 1, 7, 7));
        cv.fill(r(-4, -4, 3, 3), Px::new(255, 0, 0));
        cv.fill(r(4, 4, 20, 20), Px::rgba(0, 0, 255, 128));
        cv.fill(r(0, 4, 3, 8), Px::rgba(0, 255, 0, 0));
    }
    assert_eq!(frame.pixel(0, 0), Px::new(100, 100, 100));
    assert_eq!(frame.pixel(1, 1), Px::new(255, 0, 0));
    assert_eq!(frame.pixel(2, 2), Px::new(255, 0, 0));
    assert_eq!(frame.pixel(3, 3), Px::new(100, 100, 100));
    let blended = ref_over(Px::new(100, 100, 100), Px::rgba(0, 0, 255, 128));
    assert_eq!(frame.pixel(4, 4), blended);
    assert_eq!(frame.pixel(6, 6), blended);
    assert_eq!(frame.pixel(7, 7), Px::new(100, 100, 100));
    assert_eq!(frame.pixel(1, 5), Px::new(100, 100, 100));
    assert_eq!(c.counters.blends, 9);
}

#[test]
fn text_is_clipped_to_canvas() {
    let mut c = Compositor::new();
    let mut frame = Image::filled(20, 12, Px::WHITE);
    {
        let mut cv = c.canvas(&mut frame, r(2, 2, 6, 9));
        cv.text(1, 1, "HH", 1, Px::BLACK);
    }
    for y in 0..12 {
        for x in 0..20 {
            if !(2..6).contains(&x) || !(2..9).contains(&y) {
                assert_eq!(frame.pixel(x, y), Px::WHITE, "leak at {x},{y}");
            }
        }
    }
    // 'H' column 0 is lit on every row.
    assert_eq!(frame.pixel(1, 1), Px::WHITE);
    assert_eq!(frame.pixel(2, 2), Px::WHITE);
    assert_eq!(frame.pixel(5, 4), Px::BLACK);
}

// ---- full oracle ----

#[test]
fn oracle_wallpaper_shadow_translucent_bodies_menu_pointer() {
    let base = wallpaper(48, 40);
    let s = shadow(2, 3, 2, 1, 128);
    let a_outer = r(4, 4, 24, 20);
    let b_outer = r(14, 10, 36, 30);
    let wins = [
        RefWin {
            outer: a_outer,
            inner: a_outer.inset(2),
            border: Px::rgba(10, 120, 120, 200),
            shadow: Some(s.clone()),
            opacity: 50,
            fills: vec![(a_outer.inset(2), Px::new(250, 30, 30)), (r(8, 8, 14, 12), Px::rgba(0, 0, 0, 100))],
        },
        RefWin {
            outer: b_outer,
            inner: b_outer.inset(1),
            border: Px::new(85, 170, 170),
            shadow: Some(s.clone()),
            opacity: 85,
            fills: vec![(b_outer.inset(1), Px::rgba(240, 240, 255, 230))],
        },
    ];
    let menu_r = r(30, 2, 46, 14);
    let (menu_bg, menu_bd) = (Px::new(234, 255, 234), Px::new(68, 136, 68));
    let mut cursor = Image::filled(3, 3, Px::BLACK);
    cursor.set(2, 2, Px::TRANSPARENT);
    cursor.set(1, 1, Px::rgba(255, 255, 255, 128));
    let at = Point::new(20, 15);

    let mut c = Compositor::new();
    let mut frame = Image::new(48, 40);
    let mut painters: Vec<_> = wins.iter().map(|w| paint_fills(&w.fills)).collect();
    let mut menu_paint = |cv: &mut Canvas<'_>| {
        cv.fill(menu_r, menu_bg);
        cv.frame(menu_r, 1, menu_bd);
    };
    let mut list = DisplayList::new(Backdrop::Raster(&base));
    // Out of phase order on purpose: the list sorts into back-to-front phases.
    list.pointer(at, &cursor);
    list.menu(menu_r, &mut menu_paint);
    for (w, p) in wins.iter().zip(painters.iter_mut()) {
        list.window(WindowLayers {
            outer: w.outer,
            inner: w.inner,
            border: w.border,
            corner_radius: 0,
            bevel: None,
            title: None,
            shadow: w.shadow.clone(),
            body: BodyLayer {
                rect: w.inner,
                opacity: w.opacity,
                corner_radius: 0,
                source: BodySource::Paint(p),
            },
        });
    }
    c.render(&mut frame, list);

    let want = ref_render(&base, &wins, Some((menu_r, menu_bg, menu_bd)), Some((at, &cursor)));
    assert_eq!(diff(&frame, &want), None);

    // Hand-computed: A's opaque red at 50% over wallpaper (5,7,200)*(x,y) at (6,13).
    let wp = base.pixel(6, 13);
    let red = Px::new(250, 30, 30);
    let mix = |s: u8, d: u8| ((s as u32 * 128 + d as u32 * 127) / 255) as u8;
    assert_eq!(frame.pixel(6, 13), Px::new(mix(red.r, wp.r), mix(red.g, wp.g), mix(red.b, wp.b)));
    assert_eq!(frame.pixel(20, 15), Px::BLACK);
    assert_eq!(frame.pixel(30, 2), menu_bd);
    assert_eq!(frame.pixel(31, 3), menu_bg);
    assert_eq!(c.counters.scratch_allocs, 2, "one scratch, grown once for the larger body");
    assert!(c.scratch_capacity() <= 20 * 18);
    assert_eq!(c.counters.shadow_builds, 2, "one uncoloured mask per window size");
}

#[test]
fn focus_swap_opacity_0_50_100() {
    let base = wallpaper(32, 24);
    let outer = r(4, 4, 24, 18);
    let body = Px::new(255, 255, 255);
    let mut c = Compositor::new();
    for p in [0u8, 50, 100] {
        let wins = [simple_win(outer, p, None, body)];
        let before = c.counters;
        let frame = render_wins(&mut c, &base, &wins);
        assert_eq!(diff(&frame, &ref_render(&base, &wins, None, None)), None, "p={p}");
        assert_eq!(frame.pixel(4, 4), Px::new(10, 120, 120), "border kept at p={p}");
        let inside = frame.pixel(10, 10);
        match p {
            0 => assert_eq!(inside, base.pixel(10, 10)),
            50 => assert_ne!(inside, base.pixel(10, 10)),
            _ => {
                assert_eq!(inside, body);
                assert_eq!(c.counters.blends, before.blends);
                assert_eq!(c.counters.direct_bodies, before.direct_bodies + 1);
            }
        }
    }
}

#[test]
fn opaque_fast_path_has_zero_blends_and_zero_scratch() {
    let base = wallpaper(32, 24);
    let mut c = Compositor::new();
    let wins = [simple_win(r(2, 2, 30, 20), 100, None, Px::new(1, 2, 3))];
    let frame = render_wins(&mut c, &base, &wins);
    assert_eq!(diff(&frame, &ref_render(&base, &wins, None, None)), None);
    assert_eq!(c.counters.blends, 0);
    assert_eq!(c.counters.scratch_allocs, 0);
    assert_eq!(c.counters.direct_bodies, 1);
    assert_eq!(c.scratch_capacity(), 0);

    let tile = Image::filled(10, 6, Px::new(9, 9, 9));
    let mut frame = Image::new(32, 24);
    let mut list = DisplayList::new(Backdrop::Solid(Px::new(50, 50, 50)));
    list.window(WindowLayers {
        outer: r(3, 3, 15, 11),
        inner: r(4, 4, 14, 10),
        border: Px::BLACK,
            corner_radius: 0,
            bevel: None,
        title: Some((r(4, 3, 14, 4), Px::new(200, 0, 0))),
        shadow: None,
        body: BodyLayer { rect: r(4, 4, 14, 10), opacity: 100, corner_radius: 0, source: BodySource::Tile(&tile) },
    });
    c.render(&mut frame, list);
    assert_eq!(c.counters.blends, 0);
    assert_eq!(c.counters.scratch_allocs, 0);
    assert_eq!(frame.pixel(5, 3), Px::new(200, 0, 0));
    assert_eq!(frame.pixel(3, 3), Px::BLACK);
    assert_eq!(frame.pixel(4, 4), Px::new(9, 9, 9));
    assert_eq!(frame.pixel(0, 0), Px::new(50, 50, 50));
}

#[test]
fn translucent_tile_body_matches_reference() {
    let base = wallpaper(24, 24);
    let mut tile = Image::filled(10, 10, Px::rgba(0, 200, 0, 255));
    tile.fill_rect(0, 0, 5, 10, Px::rgba(200, 0, 0, 90));
    let mut c = Compositor::new();
    let mut frame = Image::new(24, 24);
    let mut list = DisplayList::new(Backdrop::Raster(&base));
    list.window(WindowLayers {
        outer: r(3, 3, 13, 13),
        inner: r(3, 3, 13, 13),
        border: Px::BLACK,
            corner_radius: 0,
            bevel: None,
        title: None,
        shadow: None,
        body: BodyLayer { rect: r(3, 3, 13, 13), opacity: 60, corner_radius: 0, source: BodySource::Tile(&tile) },
    });
    c.render(&mut frame, list);
    let wins = [RefWin {
        outer: r(3, 3, 13, 13),
        inner: r(3, 3, 13, 13),
        border: Px::BLACK,
        shadow: None,
        opacity: 60,
        fills: vec![(r(3, 3, 8, 13), Px::rgba(200, 0, 0, 90)), (r(8, 3, 13, 13), Px::rgba(0, 200, 0, 255))],
    }];
    assert_eq!(diff(&frame, &ref_render(&base, &wins, None, None)), None);
}

#[test]
fn scratch_is_reused_across_windows_and_frames() {
    let base = wallpaper(40, 30);
    let mut c = Compositor::new();
    let wins = [
        simple_win(r(2, 2, 20, 20), 50, None, Px::WHITE),
        simple_win(r(10, 8, 26, 24), 70, None, Px::BLACK),
    ];
    render_wins(&mut c, &base, &wins);
    assert_eq!(c.counters.scratch_allocs, 1);
    let cap = c.scratch_capacity();
    assert!(cap <= 18 * 18, "scratch is per clipped body, not per screen: {cap}");
    render_wins(&mut c, &base, &wins);
    assert_eq!(c.counters.scratch_allocs, 1);
}

// ---- shadows ----

fn shadow_case(w: u32, h: u32, outer: Rectangle, s: ShadowSpec) {
    let base = wallpaper(w, h);
    let wins = [simple_win(outer, 100, Some(s.clone()), Px::new(250, 250, 250))];
    let mut c = Compositor::new();
    let frame = render_wins(&mut c, &base, &wins);
    assert_eq!(diff(&frame, &ref_render(&base, &wins, None, None)), None, "{s:?} {outer:?}");
}

#[test]
fn shadow_negative_offsets() {
    shadow_case(40, 40, r(12, 12, 28, 26), shadow(-4, -3, 3, 0, 160));
}

#[test]
fn shadow_screen_corner_clipping() {
    shadow_case(30, 30, r(-6, -5, 8, 9), shadow(3, 3, 4, 2, 200));
    shadow_case(30, 30, r(22, 20, 40, 41), shadow(-2, 4, 4, 1, 200));
    shadow_case(30, 30, r(-50, -50, -40, -40), shadow(3, 3, 4, 2, 200));
}

#[test]
fn shadow_radius_zero_is_hard_edge() {
    let s = shadow(3, 2, 0, 0, 120);
    shadow_case(30, 30, r(5, 5, 15, 15), s.clone());
    let mut c = Compositor::new();
    let base = Image::filled(30, 30, Px::WHITE);
    let frame = render_wins(&mut c, &base, &[simple_win(r(5, 5, 15, 15), 100, Some(s.clone()), Px::WHITE)]);
    let dark = ref_over(Px::WHITE, Px::rgba(0, 0, 0, 120));
    assert_eq!(frame.pixel(16, 16), dark);
    assert_eq!(frame.pixel(17, 16), dark);
    assert_eq!(frame.pixel(18, 16), Px::WHITE);
    assert_eq!(frame.pixel(16, 17), Px::WHITE);
}

#[test]
fn shadow_large_radius() {
    shadow_case(64, 64, r(24, 24, 34, 34), shadow(2, 2, 40, 0, 255));
}

#[test]
fn shadow_spread_expands_footprint() {
    let s = shadow(0, 0, 0, 3, 255);
    shadow_case(30, 30, r(8, 8, 16, 16), s.clone());
    let mut c = Compositor::new();
    let base = Image::filled(30, 30, Px::WHITE);
    let frame = render_wins(&mut c, &base, &[simple_win(r(8, 8, 16, 16), 100, Some(s.clone()), Px::WHITE)]);
    assert_eq!(frame.pixel(5, 5), Px::BLACK);
    assert_eq!(frame.pixel(4, 5), Px::WHITE);
    assert_eq!(frame.pixel(18, 18), Px::BLACK);
    assert_eq!(frame.pixel(19, 18), Px::WHITE);
}

#[test]
fn shadow_knockout_keeps_translucent_body_clean() {
    let base = Image::filled(30, 30, Px::WHITE);
    let s = shadow(2, 2, 2, 4, 255);
    let wins = [simple_win(r(6, 6, 20, 20), 50, Some(s.clone()), Px::new(0, 0, 255))];
    let mut c = Compositor::new();
    let frame = render_wins(&mut c, &base, &wins);
    assert_eq!(diff(&frame, &ref_render(&base, &wins, None, None)), None);
    let want = ref_over(Px::WHITE, Px::rgba(0, 0, 255, 128));
    assert_eq!(frame.pixel(18, 18), want, "body must not see its own shadow");
}

#[test]
fn disabled_or_zero_alpha_shadow_allocates_nothing() {
    let base = wallpaper(20, 20);
    let mut c = Compositor::new();
    render_wins(&mut c, &base, &[simple_win(r(2, 2, 10, 10), 100, Some(shadow(2, 2, 4, 1, 0)), Px::WHITE)]);
    render_wins(&mut c, &base, &[simple_win(r(2, 2, 10, 10), 100, None, Px::WHITE)]);
    assert_eq!(c.counters.shadow_builds, 0);
    assert_eq!(c.shadow_cache().bytes(), 0);
    assert_eq!(c.shadow_cache().len(), 0);
}

#[test]
fn moving_and_focusing_hit_the_shadow_cache() {
    let base = wallpaper(40, 40);
    let s = shadow(2, 3, 3, 1, 150);
    let mut c = Compositor::new();
    render_wins(&mut c, &base, &[simple_win(r(4, 4, 20, 20), 100, Some(s.clone()), Px::WHITE)]);
    assert_eq!(c.counters.shadow_builds, 1);
    for (dx, p) in [(3, 100u8), (7, 50), (-2, 0)] {
        let outer = r(4 + dx, 4 + dx, 20 + dx, 20 + dx);
        let wins = [simple_win(outer, p, Some(s.clone()), Px::WHITE)];
        let frame = render_wins(&mut c, &base, &wins);
        assert_eq!(diff(&frame, &ref_render(&base, &wins, None, None)), None);
    }
    assert_eq!(c.counters.shadow_builds, 1, "move/focus must not reblur");
    assert_eq!(c.counters.shadow_hits, 3);
    let wins = [simple_win(r(4, 4, 21, 20), 100, Some(s.clone()), Px::WHITE)];
    render_wins(&mut c, &base, &wins);
    assert_eq!(c.counters.shadow_builds, 2, "resize builds a new mask");
}

#[test]
fn shadow_cache_lru_is_bounded_and_streams_oversized() {
    // (w+2s+2r) × (h+2s+2r): 10x10 win r=1 → 12×12 = 144 bytes.
    let s = shadow(1, 1, 1, 0, 255);
    let mut c = Compositor::with_shadow_budget(330);
    let base = Image::filled(40, 40, Px::WHITE);
    let sizes = [(10, 10), (10, 11), (10, 12)];
    for (w, h) in sizes {
        render_wins(&mut c, &base, &[simple_win(r(5, 5, 5 + w, 5 + h), 100, Some(s.clone()), Px::WHITE)]);
        assert!(c.shadow_cache().bytes() <= 330);
    }
    assert_eq!(c.counters.shadow_builds, 3);
    assert_eq!(c.shadow_cache().len(), 2);
    // (10,11) and (10,12) are resident; the oldest (10,10) was evicted.
    render_wins(&mut c, &base, &[simple_win(r(5, 5, 15, 17), 100, Some(s.clone()), Px::WHITE)]);
    assert_eq!(c.counters.shadow_builds, 3);
    render_wins(&mut c, &base, &[simple_win(r(5, 5, 15, 15), 100, Some(s.clone()), Px::WHITE)]);
    assert_eq!(c.counters.shadow_builds, 4);
    assert!(c.shadow_cache().bytes() <= 330);

    // Oversized: streamed, never cached, pixel-identical to the cached path.
    let big = shadow(-3, 2, 5, 2, 180);
    let wins = [simple_win(r(6, 6, 30, 28), 50, Some(big), Px::new(20, 40, 60))];
    let mut tiny = Compositor::with_shadow_budget(16);
    let base = wallpaper(40, 40);
    let streamed = render_wins(&mut tiny, &base, &wins);
    assert_eq!(tiny.shadow_cache().len(), 0);
    assert_eq!(tiny.shadow_cache().bytes(), 0);
    assert_eq!(tiny.counters.shadow_builds, 1);
    let mut roomy = Compositor::new();
    let cached = render_wins(&mut roomy, &base, &wins);
    assert_eq!(roomy.shadow_cache().len(), 1);
    assert_eq!(diff(&streamed, &cached), None);
    assert_eq!(diff(&streamed, &ref_render(&base, &wins, None, None)), None);
}

#[test]
fn shadow_cache_default_budget_is_16_mib() {
    assert_eq!(ShadowCache::DEFAULT_BUDGET, 16 * 1024 * 1024);
    assert_eq!(ShadowCache::new().budget(), ShadowCache::DEFAULT_BUDGET);
}

// ---- damage ----

#[test]
fn shadow_and_window_extents() {
    let s = shadow(-4, 6, 3, 2, 100);
    let w = r(10, 10, 20, 20);
    assert_eq!(shadow_extent(w, &s), Some(r(10 - 2 - 3 - 4, 10 - 2 - 3 + 6, 20 + 2 + 3 - 4, 20 + 2 + 3 + 6)));
    assert_eq!(shadow_extent(w, &shadow(1, 1, 1, 1, 0)), None);
    assert_eq!(window_extent(w, Some(&s)), r(1, 10, 21, 31));
    assert_eq!(window_extent(w, None), w);
}

#[test]
fn damage_unions_old_and_new_extents_clipped_to_screen() {
    let screen = r(0, 0, 100, 80);
    let s = shadow(2, 2, 2, 0, 100);
    let old = r(10, 10, 30, 30);
    let new = r(40, 20, 60, 40);
    // move
    assert_eq!(damage(screen, Some((old, Some(&s))), Some((new, Some(&s)))), Some(r(10, 10, 64, 44)));
    // hide
    assert_eq!(damage(screen, Some((old, Some(&s))), None), Some(r(10, 10, 34, 34)));
    // raise / focus restyle: same geometry, shadow toggled
    assert_eq!(damage(screen, Some((old, None)), Some((old, Some(&s)))), Some(r(10, 10, 34, 34)));
    // clipped at the screen corner
    assert_eq!(damage(screen, Some((r(-20, -20, 5, 5), Some(&s))), None), Some(r(0, 0, 9, 9)));
    assert_eq!(damage(screen, Some((r(90, 70, 130, 120), None)), None), Some(r(90, 70, 100, 80)));
    // fully off screen or nothing
    assert_eq!(damage(screen, Some((r(-50, -50, -30, -30), Some(&s))), None), None);
    assert_eq!(damage(screen, None, None), None);
}

#[test]
fn damage_clip_renders_only_inside() {
    let base = wallpaper(30, 30);
    let wins = [simple_win(r(4, 4, 20, 20), 50, Some(shadow(2, 2, 2, 0, 200)), Px::WHITE)];
    let mut c = Compositor::new();
    let mut frame = Image::filled(30, 30, Px::rgba(1, 2, 3, 255));
    let mut p = paint_fills(&wins[0].fills);
    let mut list = DisplayList::new(Backdrop::Raster(&base));
    list.window(WindowLayers {
        outer: wins[0].outer,
        inner: wins[0].inner,
        border: wins[0].border,
            corner_radius: 0,
            bevel: None,
        title: None,
        shadow: wins[0].shadow.clone(),
        body: BodyLayer { rect: wins[0].inner, opacity: 50, corner_radius: 0, source: BodySource::Paint(&mut p) },
    });
    let clip = r(10, 10, 24, 24);
    c.render_clipped(&mut frame, clip, list);
    let want = ref_render(&base, &wins, None, None);
    for y in 0..30 {
        for x in 0..30 {
            let expect = if clip.contains(Point::new(x, y)) { want.pixel(x as u32, y as u32) } else { Px::rgba(1, 2, 3, 255) };
            assert_eq!(frame.pixel(x as u32, y as u32), expect, "{x},{y}");
        }
    }
    assert!(c.scratch_capacity() <= 9 * 9);
}
