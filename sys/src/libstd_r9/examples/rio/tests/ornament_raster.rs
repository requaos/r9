//! Rasterizer contract tests: exterior-only geometry, screen clipping,
//! canonicalization, translucent ordering, validation, and quad budgets.

use r9_desktop_config::Rgba;
use r9_draw::geom::Rectangle;
use rio::ornament::math::Vec2;
use rio::ornament::{
    MAX_PATH_POINTS_PER_STROKE, MAX_QUADS_PER_WINDOW, OrnamentOverflow, OrnamentQuad,
    push_rect, push_tapered_path,
};

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn area(r: Rectangle) -> i64 {
    let r = r.canonical();
    let w = r.max.x as i64 - r.min.x as i64;
    let h = r.max.y as i64 - r.min.y as i64;
    if w <= 0 || h <= 0 { 0 } else { w * h }
}

fn assert_exterior_and_clipped(quads: &[OrnamentQuad], owner: Rectangle, screen: Rectangle) {
    let owner = owner.canonical();
    let screen = screen.canonical();
    for (i, q) in quads.iter().enumerate() {
        assert!(!q.rect.is_empty(), "quad {i} empty");
        assert!(
            q.rect.intersect(owner).is_none(),
            "quad {i} intersects owner: {:?} owner {:?}",
            q.rect,
            owner
        );
        assert!(
            screen.contains_rect(q.rect),
            "quad {i} outside screen: {:?} screen {:?}",
            q.rect,
            screen
        );
    }
}

fn assert_non_overlapping(quads: &[OrnamentQuad]) {
    for (i, q) in quads.iter().enumerate() {
        for (j, other) in quads.iter().enumerate().skip(i + 1) {
            assert!(
                q.rect.intersect(other.rect).is_none(),
                "quads {i} and {j} overlap"
            );
        }
    }
}

#[test]
fn push_rect_is_exterior_for_every_owner_position_and_screen_edge() {
    let screen = rect(0, 0, 640, 480);
    let owners = [
        rect(120, 100, 380, 300),
        rect(0, 0, 160, 120),
        rect(480, 360, 640, 480),
        rect(0, 200, 100, 280),
        rect(540, 0, 640, 100),
        rect(-40, -30, 60, 50),
    ];
    for owner in owners {
        // Expanded rectangle overlapping all sides.
        let big = rect(owner.min.x - 20, owner.min.y - 20, owner.max.x + 20, owner.max.y + 20);
        let mut out = Vec::new();
        push_rect(owner, screen, big, Rgba::rgb(10, 20, 30), &mut out).unwrap();
        assert_exterior_and_clipped(&out, owner, screen);
        assert!(!out.is_empty());
        let clipped = big.canonical().intersect(screen).unwrap();
        let overlap = clipped
            .intersect(owner.canonical())
            .map(area)
            .unwrap_or(0);
        assert_non_overlapping(&out);
        let covered: i64 = out.iter().map(|q| area(q.rect)).sum();
        assert_eq!(covered, area(clipped) - overlap);
    }
}

#[test]
fn push_rect_band_order_is_deterministic_top_bottom_left_right() {
    let screen = rect(0, 0, 640, 480);
    let owner = rect(100, 100, 200, 200);
    let src = rect(80, 80, 220, 220);
    let color = Rgba::rgb(9, 8, 7);
    let mut out = Vec::new();
    push_rect(owner, screen, src, color, &mut out).unwrap();
    assert_eq!(
        out.iter().map(|q| q.rect).collect::<Vec<_>>(),
        vec![
            rect(80, 80, 220, 100),   // top
            rect(80, 200, 220, 220),  // bottom
            rect(80, 100, 100, 200),  // left
            rect(200, 100, 220, 200), // right
        ]
    );
    assert!(out.iter().all(|q| q.color == color));
    let mut again = Vec::new();
    push_rect(owner, screen, src, color, &mut again).unwrap();
    assert_eq!(out, again);
}

#[test]
fn push_rect_canonicalizes_and_ignores_degenerate_or_offscreen() {
    let screen = rect(0, 0, 200, 150);
    let owner = rect(100, 60, 160, 110);
    let color = Rgba::rgb(1, 2, 3);

    let mut out = Vec::new();
    // Inverted input is canonicalized.
    push_rect(owner, screen, rect(80, 40, 20, 10), color, &mut out).unwrap();
    assert_eq!(
        out,
        vec![OrnamentQuad {
            rect: rect(20, 10, 80, 40),
            color
        }]
    );

    // Degenerate and empty inputs are no-ops.
    let mut empty = Vec::new();
    push_rect(owner, screen, rect(10, 10, 10, 40), color, &mut empty).unwrap();
    push_rect(owner, screen, rect(10, 10, 40, 10), color, &mut empty).unwrap();
    push_rect(owner, screen, rect(-50, -50, -10, -10), color, &mut empty).unwrap();
    push_rect(owner, rect(0, 0, 0, 0), rect(10, 10, 20, 20), color, &mut empty).unwrap();
    push_rect(owner, screen, rect(300, 200, 400, 300), color, &mut empty).unwrap();
    assert!(empty.is_empty());

    // Empty owner leaves the clipped rectangle intact as one quad.
    let mut no_owner = Vec::new();
    push_rect(rect(5, 5, 5, 5), screen, rect(-10, 20, 30, 40), color, &mut no_owner).unwrap();
    assert_eq!(
        no_owner,
        vec![OrnamentQuad {
            rect: rect(0, 20, 30, 40),
            color
        }]
    );

    // Fully exterior rectangle is one un-split quad.
    let mut exterior = Vec::new();
    push_rect(owner, screen, rect(0, 0, 20, 20), color, &mut exterior).unwrap();
    assert_eq!(
        exterior,
        vec![OrnamentQuad {
            rect: rect(0, 0, 20, 20),
            color
        }]
    );
}

#[test]
fn push_rect_preserves_overlapping_translucent_order_and_colors() {
    let screen = rect(0, 0, 200, 200);
    let owner = rect(60, 60, 140, 140);
    let c1 = Rgba { r: 255, g: 0, b: 0, a: 128 };
    let c2 = Rgba { r: 0, g: 0, b: 255, a: 100 };
    let mut out = Vec::new();
    push_rect(owner, screen, rect(10, 10, 50, 50), c1, &mut out).unwrap();
    push_rect(owner, screen, rect(30, 30, 55, 55), c2, &mut out).unwrap();
    assert_eq!(
        out,
        vec![
            OrnamentQuad {
                rect: rect(10, 10, 50, 50),
                color: c1
            },
            OrnamentQuad {
                rect: rect(30, 30, 55, 55),
                color: c2
            },
        ]
    );
    assert_exterior_and_clipped(&out, owner, screen);
}

#[test]
fn push_rect_budget_overflow_is_atomic_and_bounded() {
    let screen = rect(0, 0, 640, 480);
    let owner = rect(100, 100, 300, 300);
    let color = Rgba::rgb(4, 5, 6);
    let filler = OrnamentQuad {
        rect: rect(0, 0, 1, 1),
        color,
    };
    let mut out = vec![filler; MAX_QUADS_PER_WINDOW - 1];
    // Four-band rectangle cannot fit in the remaining single slot.
    let err = push_rect(owner, screen, rect(90, 90, 310, 310), color, &mut out);
    assert_eq!(err, Err(OrnamentOverflow::QuadBudget));
    assert_eq!(out.len(), MAX_QUADS_PER_WINDOW - 1);
    // One-band rectangle fits exactly.
    push_rect(owner, screen, rect(0, 0, 10, 10), color, &mut out).unwrap();
    assert_eq!(out.len(), MAX_QUADS_PER_WINDOW);
    // Now everything overflows with no mutation.
    let err = push_rect(owner, screen, rect(0, 0, 10, 10), color, &mut out);
    assert_eq!(err, Err(OrnamentOverflow::QuadBudget));
    assert_eq!(out.len(), MAX_QUADS_PER_WINDOW);
}

#[test]
fn push_tapered_path_rejects_invalid_inputs() {
    let screen = rect(0, 0, 200, 200);
    let owner = rect(50, 50, 150, 150);
    let mut out = Vec::new();
    let c = Rgba::rgb(1, 1, 1);

    let nan_pts = [Vec2::new(f32::NAN, 10.0), Vec2::new(20.0, 10.0)];
    assert_eq!(
        push_tapered_path(owner, screen, &nan_pts, &[2.0, 2.0], c, &mut out),
        Err(OrnamentOverflow::InvalidGeometry)
    );
    let inf_pts = [Vec2::new(0.0, 10.0), Vec2::new(20.0, f32::INFINITY)];
    assert_eq!(
        push_tapered_path(owner, screen, &inf_pts, &[2.0, 2.0], c, &mut out),
        Err(OrnamentOverflow::InvalidGeometry)
    );
    let pts = [Vec2::new(0.0, 10.0), Vec2::new(20.0, 10.0)];
    assert_eq!(
        push_tapered_path(owner, screen, &pts, &[2.0, f32::NAN], c, &mut out),
        Err(OrnamentOverflow::InvalidGeometry)
    );
    assert_eq!(
        push_tapered_path(owner, screen, &pts, &[2.0, f32::INFINITY], c, &mut out),
        Err(OrnamentOverflow::InvalidGeometry)
    );
    assert_eq!(
        push_tapered_path(owner, screen, &pts, &[2.0, -1.0], c, &mut out),
        Err(OrnamentOverflow::InvalidGeometry)
    );
    assert_eq!(
        push_tapered_path(owner, screen, &pts, &[2.0], c, &mut out),
        Err(OrnamentOverflow::InvalidGeometry)
    );
    let mut too_many = Vec::new();
    for i in 0..=MAX_PATH_POINTS_PER_STROKE {
        too_many.push(Vec2::new(i as f32, 10.0));
    }
    let widths = vec![1.0f32; too_many.len()];
    assert_eq!(
        push_tapered_path(owner, screen, &too_many, &widths, c, &mut out),
        Err(OrnamentOverflow::PointBudget)
    );
    assert!(out.is_empty());

    // Fewer than two points is an empty no-op once inputs validate.
    assert_eq!(
        push_tapered_path(owner, screen, &[Vec2::new(10.0, 10.0)], &[2.0], c, &mut out),
        Ok(())
    );
    assert_eq!(push_tapered_path(owner, screen, &[], &[], c, &mut out), Ok(()));
    assert!(out.is_empty());
}

#[test]
fn push_tapered_path_clips_exterior_and_screen_for_edges_and_scales() {
    let screen = rect(0, 0, 640, 480);
    let owner = rect(200, 150, 400, 300);
    let c = Rgba::rgb(120, 80, 40);

    // Horizontal line crossing the owner splits into left/right exterior pieces.
    let mut out = Vec::new();
    let pts = [Vec2::new(-100.0, 220.0), Vec2::new(900.0, 220.0)];
    push_tapered_path(owner, screen, &pts, &[8.0, 8.0], c, &mut out).unwrap();
    assert!(!out.is_empty());
    assert_exterior_and_clipped(&out, owner, screen);
    assert!(out.iter().any(|q| q.rect.max.x <= owner.min.x));
    assert!(out.iter().any(|q| q.rect.min.x >= owner.max.x));

    // Diagonal line crossing the owner stays exterior and inside the screen.
    let mut diag = Vec::new();
    let pts = [Vec2::new(-50.0, -20.0), Vec2::new(700.0, 520.0)];
    push_tapered_path(owner, screen, &pts, &[6.0, 2.0], c, &mut diag).unwrap();
    assert!(!diag.is_empty());
    assert_exterior_and_clipped(&diag, owner, screen);

    // Path wholly inside the owner emits nothing.
    let mut inside = Vec::new();
    let pts = [Vec2::new(240.0, 200.0), Vec2::new(300.0, 250.0)];
    push_tapered_path(owner, screen, &pts, &[12.0, 12.0], c, &mut inside).unwrap();
    assert!(inside.is_empty());

    // Huge width fills screen exterior minus owner without panicking/overflow.
    let mut huge = Vec::new();
    let pts = [Vec2::new(-10_000.0, 100.0), Vec2::new(10_000.0, 100.0)];
    push_tapered_path(owner, screen, &pts, &[1.0e9, 1.0e9], c, &mut huge).unwrap();
    assert!(!huge.is_empty());
    assert!(huge.len() <= MAX_QUADS_PER_WINDOW);
    assert_exterior_and_clipped(&huge, owner, screen);

    // Tiny width is safe and clipped.
    let mut tiny = Vec::new();
    let pts = [Vec2::new(10.0, 10.0), Vec2::new(40.0, 10.0)];
    push_tapered_path(owner, screen, &pts, &[0.0001, 0.0001], c, &mut tiny).unwrap();
    assert!(!tiny.is_empty());
    assert_exterior_and_clipped(&tiny, owner, screen);

    // Huge coordinates crossing the screen stay bounded and clipped.
    let mut far = Vec::new();
    let pts = [Vec2::new(-1.0e12, 240.0), Vec2::new(1.0e12, 240.0)];
    push_tapered_path(owner, screen, &pts, &[4.0, 4.0], c, &mut far).unwrap();
    assert!(!far.is_empty());
    assert!(far.len() <= MAX_QUADS_PER_WINDOW);
    assert_exterior_and_clipped(&far, owner, screen);

    // Off-screen path emits nothing.
    let mut off = Vec::new();
    let pts = [Vec2::new(-500.0, -500.0), Vec2::new(-450.0, -450.0)];
    push_tapered_path(owner, screen, &pts, &[4.0, 4.0], c, &mut off).unwrap();
    assert!(off.is_empty());
}

#[test]
fn push_tapered_path_budget_overflow_rolls_back_output() {
    let screen = rect(0, 0, 640, 480);
    let owner = rect(150, 100, 450, 320);
    let c = Rgba::rgb(30, 40, 50);
    let mut out = vec![OrnamentQuad {
        rect: rect(1, 2, 3, 4),
        color: c,
    }];
    let before = out.clone();
    let mut pts = Vec::new();
    for i in 0..MAX_PATH_POINTS_PER_STROKE {
        let x = if i % 2 == 0 { 0.0 } else { 220.0 };
        let y = if i % 2 == 0 { 0.0 } else { 180.0 };
        pts.push(Vec2::new(x + (i / 2) as f32, y));
    }
    let widths = vec![4.0f32; pts.len()];
    let res = push_tapered_path(owner, screen, &pts, &widths, c, &mut out);
    assert_eq!(res, Err(OrnamentOverflow::QuadBudget));
    assert_eq!(out, before);
    assert!(out.len() <= MAX_QUADS_PER_WINDOW);
}

#[test]
fn push_tapered_path_is_deterministic_and_preserves_call_order() {
    let screen = rect(0, 0, 640, 480);
    let owner = rect(200, 150, 400, 300);
    let c1 = Rgba { r: 200, g: 100, b: 50, a: 160 };
    let c2 = Rgba { r: 50, g: 100, b: 200, a: 110 };
    let pts1 = [Vec2::new(20.0, 100.0), Vec2::new(120.0, 140.0), Vec2::new(260.0, 250.0)];
    let w1 = [3.0, 5.0, 2.0];
    let pts2 = [Vec2::new(300.0, 120.0), Vec2::new(500.0, 140.0)];
    let w2 = [4.0, 4.0];
    let mut a = Vec::new();
    push_tapered_path(owner, screen, &pts1, &w1, c1, &mut a).unwrap();
    let prefix = a.len();
    push_tapered_path(owner, screen, &pts2, &w2, c2, &mut a).unwrap();
    assert!(prefix > 0);
    assert!(a[..prefix].iter().all(|q| q.color == c1));
    assert!(a[prefix..].iter().all(|q| q.color == c2));
    assert_exterior_and_clipped(&a, owner, screen);
    let mut b = Vec::new();
    push_tapered_path(owner, screen, &pts1, &w1, c1, &mut b).unwrap();
    push_tapered_path(owner, screen, &pts2, &w2, c2, &mut b).unwrap();
    assert_eq!(a, b);
}
