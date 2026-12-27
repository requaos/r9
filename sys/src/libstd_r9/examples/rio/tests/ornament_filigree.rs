//! Filigree theme contract tests: deterministic clothoid growth, elapsed-time
//! quanta, checked occupancy-grid budgets, memory accounting, exterior clipping,
//! finite state, and terminal maturity.

use r9_desktop_config::{OrnamentTheme, PillarFade, PillarLedges, Rgba};
use r9_draw::geom::Rectangle;
use rio::ornament::{
    FiligreeTheme, MAX_CATCH_UP_MS, MAX_FILIGREE_TENDRILS, MAX_GENERATOR_BYTES_PER_WINDOW,
    MAX_OCCUPANCY_GRID_BYTES, MAX_PATH_POINTS_PER_STROKE, MAX_POINTS_PER_WINDOW,
    MAX_PROCEDURAL_QUANTA_PER_TICK, MAX_QUADS_PER_WINDOW, OrnamentOverflow, OrnamentQuad,
    ThemeContext, ThemeGenerator,
};
use rio::window::WinId;

const PRIMARY: Rgba = Rgba {
    r: 0x2C,
    g: 0x35,
    b: 0x3E,
    a: 0xE6,
};
const FILIGREE: Rgba = Rgba {
    r: 0x4E,
    g: 0x5D,
    b: 0x6C,
    a: 0xCC,
};
const ACCENT: Rgba = Rgba {
    r: 0x7A,
    g: 0x64,
    b: 0x3E,
    a: 0xD8,
};

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn screen() -> Rectangle {
    rect(0, 0, 640, 480)
}

fn owner() -> Rectangle {
    rect(120, 100, 380, 300)
}

fn ctx_for<'a>(
    id: WinId,
    outer: Rectangle,
    screen: Rectangle,
) -> ThemeContext<'a> {
    ThemeContext {
        id,
        outer,
        screen,
        theme: OrnamentTheme::Filigree,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway: false,
        ledges: &[],
    }
}

fn assert_valid_quads(quads: &[OrnamentQuad], owner: Rectangle, screen: Rectangle) {
    let owner = owner.canonical();
    let screen = screen.canonical();
    assert!(quads.len() <= MAX_QUADS_PER_WINDOW);
    for (i, q) in quads.iter().enumerate() {
        assert!(!q.rect.is_empty(), "quad {i} is empty");
        assert!(
            q.rect.intersect(owner).is_none(),
            "quad {i} intrudes into owner: {:?} owner {:?}",
            q.rect,
            owner
        );
        assert!(
            screen.contains_rect(q.rect),
            "quad {i} outside screen: {:?} screen {:?}",
            q.rect,
            screen
        );
        assert!(
            matches!(q.color, PRIMARY | FILIGREE | ACCENT),
            "quad {i} has unexpected colour {:?}",
            q.color
        );
    }
}

fn expected_grid_bytes(outer: Rectangle) -> Option<usize> {
    let outer = outer.canonical();
    let w = (outer.max.x as i64 - outer.min.x as i64).checked_add(128)?;
    let h = (outer.max.y as i64 - outer.min.y as i64).checked_add(128)?;
    if w <= 0 || h <= 0 {
        return None;
    }
    let cols = w.checked_add(2)? / 3;
    let rows = h.checked_add(2)? / 3;
    let cells = cols.checked_mul(rows)?;
    let bytes = cells.checked_mul(4)?;
    usize::try_from(bytes).ok()
}

fn snapshot(
    g: &mut FiligreeTheme,
    id: WinId,
    outer: Rectangle,
    scr: Rectangle,
) -> Vec<OrnamentQuad> {
    let ctx = ctx_for(id, outer, scr);
    let mut out = Vec::new();
    g.emit_quads(&ctx, &mut out).unwrap();
    out
}

#[test]
fn deterministic_primitive_sequences_and_canonical_seed() {
    let dts = [
        125u64, 125, 250, 500, 125, 750, 125, 1000, 137, 125, 125, 500, 2000, 125, 125, 125,
    ];
    let replay = |id: WinId, outer: Rectangle, screen: Rectangle| {
        let ctx = ctx_for(id, outer, screen);
        let mut g = FiligreeTheme::new(&ctx).unwrap();
        let mut snaps = vec![snapshot(&mut g, id, outer, screen)];
        for &dt in &dts {
            g.advance(dt, &ctx).unwrap();
            snaps.push(snapshot(&mut g, id, outer, screen));
        }
        snaps
    };

    let a = replay(7, owner(), screen());
    let b = replay(7, owner(), screen());
    assert_eq!(a, b);
    assert!(!a[0].is_empty());
    assert!(a[0].iter().all(|q| q.color == PRIMARY));
    let distinct = a.iter().filter(|snap| **snap != a[0]).count();
    assert!(distinct >= 3, "expected primitive sequence to evolve");
    for snap in &a {
        assert_valid_quads(snap, owner(), screen());
    }

    // Inverted outer input canonicalizes to the same seed and geometry.
    let inverted = rect(380, 300, 120, 100);
    let inv_ctx = ctx_for(7, inverted, screen());
    let mut inv_gen = FiligreeTheme::new(&inv_ctx).unwrap();
    let mut inv_snaps = vec![snapshot(&mut inv_gen, 7, inverted, screen())];
    for &dt in &dts {
        inv_gen.advance(dt, &inv_ctx).unwrap();
        inv_snaps.push(snapshot(&mut inv_gen, 7, inverted, screen()));
    }
    assert_eq!(a, inv_snaps);

    // Different window IDs seed different growth.
    let other = replay(8, owner(), screen());
    assert_ne!(a.last(), other.last());
}

#[test]
fn six_primary_stems_buds_and_depth_colors() {
    let ctx = ctx_for(7, owner(), screen());
    let mut g = FiligreeTheme::new(&ctx).unwrap();
    assert!(!g.is_mature());
    assert!(!g.has_eligible_sway());
    assert_eq!(g.tendril_count(), 6);
    assert_eq!(g.point_count(), 6);
    assert_eq!(g.max_stroke_points(), 1);
    assert!(g.state_is_finite());

    let initial = snapshot(&mut g, 7, owner(), screen());
    assert_eq!(initial.iter().filter(|q| q.color == PRIMARY).count(), initial.len());
    assert!(!initial.is_empty());
    assert_valid_quads(&initial, owner(), screen());

    let mut saw_primary = false;
    let mut saw_fillegree = false;
    let mut saw_accent = false;
    let mut max_tendrils = g.tendril_count();
    let mut spawned_bud = false;
    let mut matured = false;
    for _ in 0..400 {
        g.advance(125, &ctx).unwrap();
        let quads = snapshot(&mut g, 7, owner(), screen());
        assert_valid_quads(&quads, owner(), screen());
        for q in &quads {
            match q.color {
                PRIMARY => saw_primary = true,
                FILIGREE => saw_fillegree = true,
                ACCENT => saw_accent = true,
                _ => {}
            }
        }
        let count = g.tendril_count();
        max_tendrils = max_tendrils.max(count);
        if count > 6 {
            spawned_bud = true;
        }
        assert!(count <= MAX_FILIGREE_TENDRILS);
        assert!(g.point_count() <= MAX_POINTS_PER_WINDOW);
        assert!(g.max_stroke_points() <= MAX_PATH_POINTS_PER_STROKE);
        assert!(g.state_is_finite());
        if g.is_mature() {
            matured = true;
            break;
        }
    }
    assert!(matured, "filigree must terminate");
    assert!(spawned_bud, "primary stems should spawn buds");
    assert!(max_tendrils > 6 && max_tendrils <= MAX_FILIGREE_TENDRILS);
    assert!(saw_primary, "primary depth color missing");
    assert!(saw_fillegree, "depth-1 filigree color missing");
    assert!(saw_accent, "depth-2 finial accent color missing");

    let final_quads = snapshot(&mut g, 7, owner(), screen());
    assert!(!final_quads.is_empty());
    assert_valid_quads(&final_quads, owner(), screen());
}

#[test]
fn dt_independent_intrinsic_speed_and_quantum_remainder() {
    // 1000 ms in one call matches eight 125 ms calls.
    let ctx = ctx_for(7, owner(), screen());
    let mut one = FiligreeTheme::new(&ctx).unwrap();
    let mut many = FiligreeTheme::new(&ctx).unwrap();
    one.advance(1000, &ctx).unwrap();
    for _ in 0..8 {
        many.advance(125, &ctx).unwrap();
    }
    assert_eq!(
        snapshot(&mut one, 7, owner(), screen()),
        snapshot(&mut many, 7, owner(), screen())
    );
    assert_eq!(one.tendril_count(), many.tendril_count());
    assert_eq!(one.point_count(), many.point_count());

    // 2000 ms matches sixteen 125 ms calls.
    let mut one_long = FiligreeTheme::new(&ctx).unwrap();
    let mut sixteen = FiligreeTheme::new(&ctx).unwrap();
    one_long.advance(125 * MAX_PROCEDURAL_QUANTA_PER_TICK as u64, &ctx).unwrap();
    for _ in 0..MAX_PROCEDURAL_QUANTA_PER_TICK {
        sixteen.advance(125, &ctx).unwrap();
    }
    assert_eq!(
        snapshot(&mut one_long, 7, owner(), screen()),
        snapshot(&mut sixteen, 7, owner(), screen())
    );

    // Sub-quantum time accumulates in the remainder.
    let mut a = FiligreeTheme::new(&ctx).unwrap();
    let mut b = FiligreeTheme::new(&ctx).unwrap();
    let mut c = FiligreeTheme::new(&ctx).unwrap();
    let initial = snapshot(&mut a, 7, owner(), screen());
    a.advance(100, &ctx).unwrap();
    assert_eq!(snapshot(&mut a, 7, owner(), screen()), initial);
    a.advance(25, &ctx).unwrap();
    b.advance(125, &ctx).unwrap();
    assert_eq!(
        snapshot(&mut a, 7, owner(), screen()),
        snapshot(&mut b, 7, owner(), screen())
    );
    // 137 ms leaves 12 ms remainder; finishing the 113 ms quantum matches 250 ms.
    let mut d = FiligreeTheme::new(&ctx).unwrap();
    let mut e = FiligreeTheme::new(&ctx).unwrap();
    d.advance(137, &ctx).unwrap();
    e.advance(125, &ctx).unwrap();
    e.advance(12, &ctx).unwrap();
    assert_eq!(
        snapshot(&mut d, 7, owner(), screen()),
        snapshot(&mut e, 7, owner(), screen())
    );
    d.advance(113, &ctx).unwrap();
    e.advance(113, &ctx).unwrap();
    c.advance(250, &ctx).unwrap();
    assert_eq!(
        snapshot(&mut d, 7, owner(), screen()),
        snapshot(&mut e, 7, owner(), screen())
    );
    assert_eq!(
        snapshot(&mut d, 7, owner(), screen()),
        snapshot(&mut c, 7, owner(), screen())
    );
}

#[test]
fn catch_up_is_bounded_and_excess_late_quanta_are_discarded() {
    assert_eq!(
        MAX_PROCEDURAL_QUANTA_PER_TICK as u64 * 125,
        MAX_CATCH_UP_MS
    );
    let ctx = ctx_for(7, owner(), screen());
    let mut clamped = FiligreeTheme::new(&ctx).unwrap();
    let mut huge = FiligreeTheme::new(&ctx).unwrap();
    let mut sixteen = FiligreeTheme::new(&ctx).unwrap();
    clamped.advance(MAX_CATCH_UP_MS, &ctx).unwrap();
    huge.advance(MAX_CATCH_UP_MS * 3 + 40_000, &ctx).unwrap();
    for _ in 0..MAX_PROCEDURAL_QUANTA_PER_TICK {
        sixteen.advance(125, &ctx).unwrap();
    }
    let clamped_quads = snapshot(&mut clamped, 7, owner(), screen());
    assert_eq!(
        clamped_quads,
        snapshot(&mut huge, 7, owner(), screen())
    );
    assert_eq!(
        clamped_quads,
        snapshot(&mut sixteen, 7, owner(), screen())
    );

    // Retained sub-quantum remainder advances on the next call; the clamped
    // peer with zero remainder does not receive an extra quantum.
    let mut with_remainder = FiligreeTheme::new(&ctx).unwrap();
    let mut no_remainder = FiligreeTheme::new(&ctx).unwrap();
    with_remainder.advance(100, &ctx).unwrap();
    with_remainder.advance(MAX_CATCH_UP_MS, &ctx).unwrap();
    no_remainder.advance(MAX_CATCH_UP_MS, &ctx).unwrap();
    assert_eq!(
        snapshot(&mut with_remainder, 7, owner(), screen()),
        snapshot(&mut no_remainder, 7, owner(), screen())
    );
    with_remainder.advance(25, &ctx).unwrap();
    no_remainder.advance(25, &ctx).unwrap();
    assert_ne!(
        snapshot(&mut with_remainder, 7, owner(), screen()),
        snapshot(&mut no_remainder, 7, owner(), screen())
    );
}

#[test]
fn grid_dimension_overflow_and_over_budget_reject_before_allocation() {
    let big_screen = rect(0, 0, 3000, 3000);
    let over = rect(0, 0, 2000, 1500);
    let ctx = ctx_for(1, over, big_screen);
    assert_eq!(
        FiligreeTheme::resource_request(&ctx),
        Err(OrnamentOverflow::GridBudget)
    );
    assert_eq!(
        FiligreeTheme::new(&ctx).err(),
        Some(OrnamentOverflow::GridBudget)
    );
    let expected = expected_grid_bytes(over).unwrap();
    assert_eq!(expected, 1_542_120);

    // Boundary around the 262144-cell / 1 MiB caps.
    let accepted = rect(50, 50, 1450, 1450);
    let accepted_ctx = ctx_for(1, accepted, rect(0, 0, 1600, 1600));
    let req = FiligreeTheme::resource_request(&accepted_ctx).unwrap();
    assert_eq!(req.grid_bytes, expected_grid_bytes(accepted).unwrap());
    assert_eq!(req.grid_bytes, 1_040_400);
    assert!(req.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES);
    assert!(FiligreeTheme::new(&accepted_ctx).is_ok());

    let rejected = rect(50, 50, 1460, 1460);
    let rejected_ctx = ctx_for(1, rejected, rect(0, 0, 1600, 1600));
    assert_eq!(
        FiligreeTheme::resource_request(&rejected_ctx),
        Err(OrnamentOverflow::GridBudget)
    );
    assert_eq!(
        FiligreeTheme::new(&rejected_ctx).err(),
        Some(OrnamentOverflow::GridBudget)
    );

    // Extreme i32 bounds use checked i64 geometry and never panic.
    let extremes = [
        rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
        rect(i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        rect(i32::MIN, 0, i32::MAX, 100),
        rect(0, i32::MIN, 100, i32::MAX),
        rect(i32::MIN, i32::MIN, i32::MIN + 400, i32::MIN + 400),
        rect(i32::MAX - 400, i32::MAX - 400, i32::MAX, i32::MAX),
    ];
    let full_screen = rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
    for outer in extremes {
        let c = ctx_for(2, outer, full_screen);
        match FiligreeTheme::resource_request(&c) {
            Err(OrnamentOverflow::GridBudget) | Err(OrnamentOverflow::InvalidGeometry) => {}
            Ok(req) => {
                assert!(req.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES);
                let mut edge_g = FiligreeTheme::new(&c).unwrap();
                assert!(edge_g.allocated_bytes() <= req.bytes);
                assert_eq!(edge_g.grid_bytes(), req.grid_bytes);
                edge_g.advance(250, &c).unwrap();
                let mut out = Vec::new();
                let _ = edge_g.emit_quads(&c, &mut out);
            }
            other => panic!("unexpected request result {other:?}"),
        }
        assert!(matches!(
            FiligreeTheme::new(&c),
            Err(OrnamentOverflow::GridBudget) | Err(OrnamentOverflow::InvalidGeometry) | Ok(_)
        ));
    }
}

#[test]
fn grid_bytes_and_allocated_memory_stay_within_request_and_caps() {
    let cases = [
        (rect(10, 10, 10, 10), rect(0, 0, 640, 480)),
        (rect(100, 100, 180, 160), rect(0, 0, 640, 480)),
        (owner(), screen()),
        (rect(20, 20, 520, 320), rect(0, 0, 640, 480)),
        (rect(50, 50, 1450, 1450), rect(0, 0, 1600, 1600)),
    ];
    for (outer, scr) in cases {
        let ctx = ctx_for(11, outer, scr);
        let req = FiligreeTheme::resource_request(&ctx).unwrap();
        assert_eq!(req.grid_bytes, expected_grid_bytes(outer).unwrap());
        assert!(req.grid_bytes > 0);
        assert!(req.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES);
        assert!(req.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);
        let mut g = FiligreeTheme::new(&ctx).unwrap();
        assert_eq!(g.grid_bytes(), req.grid_bytes);
        assert!(g.grid_bytes() <= req.grid_bytes);
        assert!(g.allocated_bytes() >= g.grid_bytes());
        assert!(g.allocated_bytes() <= req.bytes);
        for _ in 0..64 {
            g.advance(125, &ctx).unwrap();
            assert!(g.grid_bytes() == req.grid_bytes);
            assert!(g.allocated_bytes() <= req.bytes);
            assert!(g.tendril_count() <= MAX_FILIGREE_TENDRILS);
            assert!(g.point_count() <= MAX_POINTS_PER_WINDOW);
            assert!(g.max_stroke_points() <= MAX_PATH_POINTS_PER_STROKE);
        }
        let mut out = Vec::new();
        if outer.max.x <= 520 {
            g.emit_quads(&ctx, &mut out).unwrap();
            assert_valid_quads(&out, outer, scr);
        }
    }
}

#[test]
fn tiny_and_empty_windows_are_terminal_immediately() {
    for outer in [
        rect(10, 10, 10, 10),
        rect(10, 10, 33, 200),
        rect(10, 10, 200, 33),
        rect(50, 50, 73, 73),
    ] {
        let ctx = ctx_for(3, outer, screen());
        let req = FiligreeTheme::resource_request(&ctx).unwrap();
        let mut g = FiligreeTheme::new(&ctx).unwrap();
        assert!(g.is_mature());
        assert!(!g.has_eligible_sway());
        assert_eq!(g.tendril_count(), 0);
        assert_eq!(g.point_count(), 0);
        assert_eq!(g.grid_bytes(), req.grid_bytes);
        assert!(g.allocated_bytes() <= req.bytes);
        assert!(snapshot(&mut g, 3, outer, screen()).is_empty());
        g.advance(2000, &ctx).unwrap();
        assert!(snapshot(&mut g, 3, outer, screen()).is_empty());
        assert!(g.is_mature());
    }
}

#[test]
fn clipped_and_disjoint_screens_never_intrude() {
    let clipped_outer = rect(600, 100, 700, 300);
    let scr = screen();
    let ctx = ctx_for(5, clipped_outer, scr);
    let mut g = FiligreeTheme::new(&ctx).unwrap();
    let mut saw_quads = false;
    for _ in 0..80 {
        g.advance(125, &ctx).unwrap();
        let quads = snapshot(&mut g, 5, clipped_outer, scr);
        assert_valid_quads(&quads, clipped_outer, scr);
        saw_quads |= !quads.is_empty();
    }
    assert!(saw_quads);

    // Empty and disjoint screens are no-ops with no panic.
    for empty_screen in [rect(0, 0, 0, 0), rect(0, 0, 10, 10)] {
        let ctx = ctx_for(5, owner(), empty_screen);
        let mut g = FiligreeTheme::new(&ctx).unwrap();
        g.advance(125, &ctx).unwrap();
        let quads = snapshot(&mut g, 5, owner(), empty_screen);
        assert!(quads.is_empty());
        for _ in 0..40 {
            g.advance(125, &ctx).unwrap();
            let quads = snapshot(&mut g, 5, owner(), empty_screen);
            assert!(quads.is_empty());
        }
    }

    let disjoint = rect(1000, 1000, 1100, 1100);
    let ctx = ctx_for(5, owner(), disjoint);
    let mut g = FiligreeTheme::new(&ctx).unwrap();
    g.advance(125, &ctx).unwrap();
    assert!(snapshot(&mut g, 5, owner(), disjoint).is_empty());
}

#[test]
fn maturity_is_terminal_and_keeps_finite_bounded_state() {
    let cases = [
        (owner(), screen()),
        (rect(20, 20, 620, 80), screen()),
        (rect(520, 300, 700, 450), screen()),
        (rect(160, 120, 440, 360), rect(0, 0, 640, 480)),
    ];
    for (outer, scr) in cases {
        let ctx = ctx_for(9, outer, scr);
        let req = FiligreeTheme::resource_request(&ctx).unwrap();
        let mut g = FiligreeTheme::new(&ctx).unwrap();
        assert!(!g.is_mature());
        let mut matured = false;
        for _ in 0..400 {
            g.advance(125, &ctx).unwrap();
            let quads = snapshot(&mut g, 9, outer, scr);
            assert_valid_quads(&quads, outer, scr);
            assert!(g.state_is_finite());
            assert!(g.tendril_count() <= MAX_FILIGREE_TENDRILS);
            assert!(g.point_count() <= MAX_POINTS_PER_WINDOW);
            assert!(g.max_stroke_points() <= MAX_PATH_POINTS_PER_STROKE);
            assert!(g.allocated_bytes() <= req.bytes);
            assert_eq_grid(&g, req.grid_bytes);
            if g.is_mature() {
                matured = true;
                break;
            }
        }
        assert!(matured, "generator did not mature for {:?}", outer);
        let quads = snapshot(&mut g, 9, outer, scr);
        assert!(!quads.is_empty());
        assert_valid_quads(&quads, outer, scr);
        let alloc = g.allocated_bytes();
        g.advance(125, &ctx).unwrap();
        g.advance(MAX_CATCH_UP_MS, &ctx).unwrap();
        assert_eq!(snapshot(&mut g, 9, outer, scr), quads);
        assert_eq!(g.allocated_bytes(), alloc);
        assert!(g.is_mature());
        assert!(!g.has_eligible_sway());
        assert!(g.state_is_finite());
    }
}

fn assert_eq_grid(g: &FiligreeTheme, expected: usize) {
    assert_eq!(g.grid_bytes(), expected);
}
