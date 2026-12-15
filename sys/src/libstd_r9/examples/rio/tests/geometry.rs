//! One window geometry policy: classic parity with today's desktop/window
//! math, every border width, degenerate rects and hit testing.

use r9_draw::geom::{Point, Rectangle};
use rio::desktop::{ResizeCorner, window_inner_rect};
use rio::geometry::{CORNER_GRAB, SCROLL_W, WindowGeometry, WindowHit};
use rio::window::{MIN_WIN_H, MIN_WIN_W, TITLEBAR_PX, WindowManager};

fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

// Verbatim copies of today's private desktop.rs helpers (BORDER_PX = 4).
fn old_scroll(outer: Rectangle) -> Rectangle {
    let inner = window_inner_rect(outer);
    r(inner.min.x, inner.min.y, (inner.min.x + 12).min(inner.max.x), inner.max.y)
}

fn old_text(outer: Rectangle) -> Rectangle {
    let inner = window_inner_rect(outer);
    let x0 = (inner.min.x + 12 + 1).min(inner.max.x);
    r(x0, inner.min.y, inner.max.x, inner.max.y)
}

#[derive(Debug, PartialEq)]
enum OldHit {
    Corner(ResizeCorner),
    Edge,
    Inside,
}

fn old_classify(rect: Rectangle, pt: Point) -> OldHit {
    let (grab, corner) = (4 + 3, 18);
    let near_left = pt.x - rect.min.x < grab;
    let near_right = rect.max.x - pt.x <= grab;
    let near_top = pt.y - rect.min.y < grab;
    let near_bottom = rect.max.y - pt.y <= grab;
    if !(near_left || near_right || near_top || near_bottom) {
        return OldHit::Inside;
    }
    let c_left = pt.x - rect.min.x < corner;
    let c_right = rect.max.x - pt.x <= corner;
    let c_top = pt.y - rect.min.y < corner;
    let c_bottom = rect.max.y - pt.y <= corner;
    if c_left && c_top {
        OldHit::Corner(ResizeCorner::NW)
    } else if c_right && c_top {
        OldHit::Corner(ResizeCorner::NE)
    } else if c_left && c_bottom {
        OldHit::Corner(ResizeCorner::SW)
    } else if c_right && c_bottom {
        OldHit::Corner(ResizeCorner::SE)
    } else {
        OldHit::Edge
    }
}

fn old_resize(orig: Rectangle, corner: ResizeCorner, dx: i32, dy: i32) -> Rectangle {
    match corner {
        ResizeCorner::SE => r(
            orig.min.x,
            orig.min.y,
            (orig.max.x + dx).max(orig.min.x + MIN_WIN_W),
            (orig.max.y + dy).max(orig.min.y + MIN_WIN_H),
        ),
        ResizeCorner::NE => r(
            orig.min.x,
            (orig.min.y + dy).min(orig.max.y - MIN_WIN_H),
            (orig.max.x + dx).max(orig.min.x + MIN_WIN_W),
            orig.max.y,
        ),
        ResizeCorner::SW => r(
            (orig.min.x + dx).min(orig.max.x - MIN_WIN_W),
            orig.min.y,
            orig.max.x,
            (orig.max.y + dy).max(orig.min.y + MIN_WIN_H),
        ),
        ResizeCorner::NW => r(
            (orig.min.x + dx).min(orig.max.x - MIN_WIN_W),
            (orig.min.y + dy).min(orig.max.y - MIN_WIN_H),
            orig.max.x,
            orig.max.y,
        ),
    }
}

fn inside_or_on(outer: Rectangle, inner: Rectangle) -> bool {
    inner.min.x >= outer.min.x
        && inner.min.y >= outer.min.y
        && inner.max.x <= outer.max.x
        && inner.max.y <= outer.max.y
        && inner.min.x <= inner.max.x
        && inner.min.y <= inner.max.y
}

fn area(x: Rectangle) -> i64 {
    if x.is_empty() { 0 } else { x.dx() as i64 * x.dy() as i64 }
}

fn overlap(a: Rectangle, b: Rectangle) -> bool {
    a.intersect(b).is_some_and(|i| !i.is_empty())
}

/// Border strips, titlebar and content tile `outer` exactly once.
fn assert_partition(g: &WindowGeometry) {
    let mut parts: Vec<Rectangle> = g.border_strips().to_vec();
    parts.extend(g.titlebar());
    parts.push(g.content());
    for (i, &a) in parts.iter().enumerate() {
        assert!(inside_or_on(g.outer(), a), "{a:?} escapes {:?}", g.outer());
        for &b in &parts[i + 1..] {
            assert!(!overlap(a, b), "{a:?} overlaps {b:?}");
        }
    }
    assert_eq!(parts.iter().map(|&p| area(p)).sum::<i64>(), area(g.outer()));
}

#[test]
fn classic_reproduces_desktop_inner_scroll_and_text_rects() {
    for &(w, h) in &[(8, 8), (9, 13), (20, 20), (120, 80), (317, 211), (1280, 800)] {
        for &(x, y) in &[(0, 0), (37, -5), (-100, 400)] {
            let outer = r(x, y, x + w, y + h);
            let g = WindowGeometry::new(outer, 4, false);
            assert_eq!(g.inner(), window_inner_rect(outer), "{outer:?}");
            assert_eq!(g.content(), window_inner_rect(outer));
            assert_eq!(g.scroll(), old_scroll(outer), "{outer:?}");
            assert_eq!(g.text(), old_text(outer), "{outer:?}");
            assert_eq!(g.titlebar(), None);
            let inner = window_inner_rect(outer);
            assert_eq!(g.publish(), Some(inner).filter(|i| !i.is_empty()));
        }
    }
}

#[test]
fn classic_scroll_rule_sits_right_of_the_strip() {
    let g = WindowGeometry::new(r(0, 0, 200, 100), 4, false);
    assert_eq!(g.scroll(), r(4, 4, 4 + SCROLL_W, 96));
    assert_eq!(g.scroll_rule(), Some(r(4 + SCROLL_W, 4, 4 + SCROLL_W + 1, 96)));
    assert_eq!(g.text(), r(4 + SCROLL_W + 1, 4, 196, 96));
    let narrow = WindowGeometry::new(r(0, 0, 8 + SCROLL_W, 50), 4, false);
    assert_eq!(narrow.scroll_rule(), None);
}

#[test]
fn titlebar_variant_matches_window_rs() {
    let mut wm = WindowManager::new(r(0, 0, 1280, 800));
    for spec in ["-r 10 20 400 300", "-r 0 0 120 80", "-r 100 100 1000 700"] {
        let id = wm.alloc_window("t", spec);
        let w = wm.window(id).unwrap();
        let g = WindowGeometry::new(w.rect, 4, true);
        assert_eq!(g.titlebar(), Some(w.titlebar_rect()), "{spec}");
        assert_eq!(g.content(), w.content_rect(), "{spec}");
        assert_eq!(g.publish(), Some(w.content_rect()));
        assert_eq!(g.titlebar().unwrap().dy(), TITLEBAR_PX);
        assert_partition(&g);
    }
}

#[test]
fn border_widths_0_1_4_16() {
    let outer = r(10, 20, 210, 170);
    for b in [0u32, 1, 4, 16] {
        let bi = b as i32;
        for titled in [false, true] {
            let g = WindowGeometry::new(outer, b, titled);
            assert_eq!(g.border_width(), bi);
            assert_eq!(g.inner(), r(10 + bi, 20 + bi, 210 - bi, 170 - bi));
            assert_eq!(g.grab_width(), bi + 3);
            assert_eq!(g.corner_grab(), CORNER_GRAB.max(bi + 3));
            let strips = g.border_strips();
            if b == 0 {
                assert!(strips.iter().all(|s| s.is_empty()), "{strips:?}");
                assert!(!g.has_border());
            } else {
                assert!(g.has_border());
                assert_eq!(strips[0], r(10, 20, 210, 20 + bi));
                assert_eq!(strips[1], r(10, 170 - bi, 210, 170));
                assert_eq!(strips[2], r(10, 20 + bi, 10 + bi, 170 - bi));
                assert_eq!(strips[3], r(210 - bi, 20 + bi, 210, 170 - bi));
            }
            let content = g.content();
            if titled {
                assert_eq!(g.titlebar(), Some(r(10 + bi, 20 + bi, 210 - bi, 20 + bi + TITLEBAR_PX)));
                assert_eq!(content.min.y, 20 + bi + TITLEBAR_PX);
            } else {
                assert_eq!(content, g.inner());
            }
            assert_eq!(g.scroll(), r(content.min.x, content.min.y, content.min.x + SCROLL_W, content.max.y));
            assert_eq!(g.text().min.x, content.min.x + SCROLL_W + 1);
            assert_partition(&g);
        }
    }
}

#[test]
fn tiny_windows_clip_inside_the_outer_rect() {
    for &(w, h) in &[(0, 0), (1, 1), (2, 3), (5, 5), (7, 8), (12, 30), (31, 31)] {
        for b in [0u32, 1, 4, 16] {
            for titled in [false, true] {
                let outer = r(50, 60, 50 + w, 60 + h);
                let g = WindowGeometry::new(outer, b, titled);
                for part in [g.inner(), g.content(), g.scroll(), g.text()]
                    .into_iter()
                    .chain(g.titlebar())
                    .chain(g.scroll_rule())
                    .chain(g.border_strips())
                {
                    assert!(inside_or_on(outer, part), "{w}x{h} b{b} {part:?}");
                    assert!(part.dx() >= 0 && part.dy() >= 0);
                }
                if 2 * b as i32 >= w.min(h) && b > 0 {
                    assert!(g.content().is_empty(), "{w}x{h} b{b}");
                    assert_eq!(g.publish(), None);
                }
                assert_partition(&g);
            }
        }
    }
}

#[test]
fn smaller_than_borders_is_all_border() {
    let outer = r(0, 0, 1, 1);
    let g = WindowGeometry::new(outer, 4, false);
    assert!(g.content().is_empty());
    assert_eq!(g.publish(), None);
    assert_eq!(g.hit(Point::new(0, 0)), WindowHit::Corner(ResizeCorner::NW));
    assert_eq!(g.hit(Point::new(1, 1)), WindowHit::Outside);
}

#[test]
fn inverted_rects_are_canonicalised_never_negative() {
    let g = WindowGeometry::new(r(200, 150, 10, 20), 4, true);
    assert_eq!(g.outer(), r(10, 20, 200, 150));
    assert_eq!(g, WindowGeometry::new(r(10, 20, 200, 150), 4, true));
    let flat = WindowGeometry::new(r(30, 30, 30, -10), 16, false);
    assert_eq!(flat.outer(), r(30, -10, 30, 30));
    assert!(flat.content().is_empty());
    assert!(flat.content().dx() >= 0 && flat.content().dy() >= 0);
    assert_eq!(flat.hit(Point::new(30, 0)), WindowHit::Outside);
}

#[test]
fn huge_border_width_saturates() {
    let g = WindowGeometry::new(r(0, 0, 100, 100), u32::MAX, true);
    assert!(g.content().is_empty());
    assert!(g.grab_width() > 0);
    assert_partition(&g);
}

#[test]
fn classic_hit_test_matches_old_classifier_everywhere() {
    for outer in [r(100, 100, 400, 300), r(0, 0, 120, 80), r(5, 5, 30, 30)] {
        let g = WindowGeometry::new(outer, 4, false);
        for y in outer.min.y - 2..outer.max.y + 2 {
            for x in outer.min.x - 2..outer.max.x + 2 {
                let pt = Point::new(x, y);
                let got = g.hit(pt);
                if !outer.contains(pt) {
                    assert_eq!(got, WindowHit::Outside, "{pt:?}");
                    continue;
                }
                match old_classify(outer, pt) {
                    OldHit::Corner(c) => assert_eq!(got, WindowHit::Corner(c), "{pt:?}"),
                    OldHit::Edge => assert_eq!(got, WindowHit::Edge, "{pt:?}"),
                    OldHit::Inside => {
                        assert!(got.is_interior(), "{pt:?} {got:?}");
                        let want = if old_scroll(outer).contains(pt) {
                            WindowHit::Scrollbar
                        } else {
                            WindowHit::Content
                        };
                        assert_eq!(got, want, "{pt:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn hit_edges_and_corners_for_several_widths() {
    let outer = r(0, 0, 300, 200);
    for b in [0u32, 1, 4, 16] {
        let g = WindowGeometry::new(outer, b, true);
        let grab = b as i32 + 3;
        let c = g.corner_grab();
        assert_eq!(g.hit(Point::new(0, 0)), WindowHit::Corner(ResizeCorner::NW));
        assert_eq!(g.hit(Point::new(299, 0)), WindowHit::Corner(ResizeCorner::NE));
        assert_eq!(g.hit(Point::new(0, 199)), WindowHit::Corner(ResizeCorner::SW));
        assert_eq!(g.hit(Point::new(299, 199)), WindowHit::Corner(ResizeCorner::SE));
        assert_eq!(g.hit(Point::new(c - 1, 0)), WindowHit::Corner(ResizeCorner::NW));
        assert_eq!(g.hit(Point::new(c, 0)), WindowHit::Edge);
        assert_eq!(g.hit(Point::new(150, grab - 1)), WindowHit::Edge);
        assert_eq!(g.hit(Point::new(0, 100)), WindowHit::Edge);
        assert_eq!(g.hit(Point::new(grab - 1, 100)), WindowHit::Edge);
        assert_eq!(g.hit(Point::new(300 - grab, 100)), WindowHit::Edge);
        assert_eq!(g.hit(Point::new(150, 200 - grab)), WindowHit::Edge);
        // First interior column/row past the grab band.
        assert_eq!(g.hit(Point::new(150, grab)), WindowHit::Titlebar, "b{b}");
        assert_eq!(g.hit(Point::new(300 - grab - 1, 100)), WindowHit::Content);
        let sb = g.scroll();
        assert_eq!(g.hit(Point::new(sb.max.x - 1, 100)), WindowHit::Scrollbar, "b{b}");
        assert_eq!(g.hit(Point::new(150, g.content().min.y + 1)), WindowHit::Content);
        assert_eq!(g.hit(Point::new(-1, 100)), WindowHit::Outside);
        assert_eq!(g.hit(Point::new(300, 100)), WindowHit::Outside);
        assert_eq!(g.hit(Point::new(150, 200)), WindowHit::Outside);
    }
}

#[test]
fn grab_band_is_usable_at_border_zero() {
    let g = WindowGeometry::new(r(0, 0, 100, 100), 0, false);
    assert_eq!(g.grab_width(), 3);
    assert_eq!(g.hit(Point::new(1, 50)), WindowHit::Edge);
    assert_eq!(g.hit(Point::new(97, 50)), WindowHit::Edge);
    assert_eq!(g.hit(Point::new(3, 50)), WindowHit::Scrollbar);
}

#[test]
fn classic_resize_and_minimum_match_desktop() {
    let orig = r(100, 100, 400, 300);
    let g = WindowGeometry::new(orig, 4, false);
    assert_eq!(g.min_size(), (MIN_WIN_W, MIN_WIN_H));
    for corner in [ResizeCorner::NW, ResizeCorner::NE, ResizeCorner::SW, ResizeCorner::SE] {
        for (dx, dy) in [(0, 0), (40, 25), (-40, -25), (500, 500), (-500, -500)] {
            assert_eq!(g.resize(corner, dx, dy), old_resize(orig, corner, dx, dy), "{corner:?} {dx},{dy}");
        }
    }
}

#[test]
fn minimum_grows_to_keep_text_visible_at_wide_borders() {
    let g = WindowGeometry::new(r(0, 0, 400, 400), 80, true);
    let (w, h) = g.min_size();
    assert_eq!(w, 2 * 80 + SCROLL_W + 2);
    assert_eq!(h, 2 * 80 + TITLEBAR_PX + 1);
    let shrunk = WindowGeometry::new(g.resize(ResizeCorner::SE, -1000, -1000), 80, true);
    assert_eq!((shrunk.outer().dx(), shrunk.outer().dy()), (w, h));
    assert!(!shrunk.text().is_empty());
    assert!(!shrunk.content().is_empty());
}
