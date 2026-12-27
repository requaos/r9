//! Pillars theme contracts: reference column layout, two-stage growth,
//! fade modes, ledge resolution/revalidation, resources, and exterior clipping.

use r9_desktop_config::{OrnamentTheme, PillarFade, PillarLedges, Rgba};
use r9_draw::geom::Rectangle;
use rio::ornament::math::with_alpha;
use rio::ornament::{
    MAX_GENERATOR_BYTES_PER_WINDOW, MAX_PILLAR_COLUMNS_PER_WINDOW, MAX_QUADS_PER_WINDOW,
    OrnamentOverflow, OrnamentQuad, PillarsTheme, ThemeContext, ThemeGenerator,
};

const HIGHLIGHT: Rgba = Rgba::rgb(0xEE, 0xEC, 0xE4);
const LIT: Rgba = Rgba::rgb(0xD8, 0xD4, 0xC8);
const MID: Rgba = Rgba::rgb(0xBA, 0xB5, 0xA6);
const FLUTE: Rgba = Rgba::rgb(0x8E, 0x89, 0x7C);
const SHADOW: Rgba = Rgba::rgb(0x6C, 0x68, 0x5D);

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn screen() -> Rectangle {
    rect(0, 0, 640, 480)
}

fn ctx<'a>(
    outer: Rectangle,
    screen: Rectangle,
    fade: PillarFade,
    mode: PillarLedges,
    ledges: &'a [Rectangle],
) -> ThemeContext<'a> {
    ThemeContext {
        id: 1,
        outer,
        screen,
        theme: OrnamentTheme::Pillars,
        pillar_ledges: mode,
        pillar_fade: fade,
        vine_sway: false,
        ledges,
    }
}

fn emit(theme: &mut PillarsTheme, ctx: &ThemeContext<'_>) -> Vec<OrnamentQuad> {
    let mut out = Vec::new();
    theme.emit_quads(ctx, &mut out).expect("emit ok");
    out
}

fn advance(theme: &mut PillarsTheme, ctx: &ThemeContext<'_>, dt_ms: u64) {
    theme.advance(dt_ms, ctx).expect("advance ok");
}

fn assert_exterior_and_clipped(quads: &[OrnamentQuad], owner: Rectangle, screen: Rectangle) {
    let owner = owner.canonical();
    let screen = screen.canonical();
    assert!(quads.len() <= MAX_QUADS_PER_WINDOW);
    for (i, q) in quads.iter().enumerate() {
        assert!(!q.rect.is_empty(), "quad {i} empty");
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
    }
}

fn smooth_ctx<'a>(
    outer: Rectangle,
    screen: Rectangle,
    mode: PillarLedges,
    ledges: &'a [Rectangle],
) -> ThemeContext<'a> {
    ctx(outer, screen, PillarFade::SmoothAlpha, mode, ledges)
}

#[test]
fn mature_geometry_matches_reference_bands_colors_and_spacing() {
    let owner = rect(100, 100, 560, 300);
    let screen = screen();
    let c = smooth_ctx(owner, screen, PillarLedges::ScreenBottom, &[]);
    let mut theme = PillarsTheme::new(&c).unwrap();
    advance(&mut theme, &c, 6_300);
    assert!(theme.is_mature());
    let quads = emit(&mut theme, &c);
    assert_exterior_and_clipped(&quads, owner, screen);
    assert_eq!(quads.len(), 3 * 15);

    // Left corner pilaster at cx = 110, top_y = 300, screen bottom = 480.
    let expected_left = [
        OrnamentQuad { rect: rect(103, 300, 115, 302), color: LIT },
        OrnamentQuad { rect: rect(115, 300, 117, 302), color: SHADOW },
        OrnamentQuad { rect: rect(104, 302, 114, 304), color: MID },
        OrnamentQuad { rect: rect(114, 302, 116, 304), color: SHADOW },
        OrnamentQuad { rect: rect(105, 304, 113, 305), color: SHADOW },
        OrnamentQuad { rect: rect(113, 304, 115, 305), color: SHADOW },
        OrnamentQuad { rect: rect(104, 475, 114, 477), color: LIT },
        OrnamentQuad { rect: rect(114, 475, 116, 477), color: SHADOW },
        OrnamentQuad { rect: rect(103, 477, 115, 480), color: MID },
        OrnamentQuad { rect: rect(115, 477, 117, 480), color: SHADOW },
        OrnamentQuad { rect: rect(105, 305, 107, 475), color: HIGHLIGHT },
        OrnamentQuad { rect: rect(107, 305, 109, 475), color: FLUTE },
        OrnamentQuad { rect: rect(109, 305, 111, 475), color: LIT },
        OrnamentQuad { rect: rect(111, 305, 113, 475), color: FLUTE },
        OrnamentQuad { rect: rect(113, 305, 115, 475), color: SHADOW },
    ];
    assert_eq!(&quads[..15], &expected_left);

    // Three columns: corners at 110/550 and intermediate shaft at 330.
    let first_x: Vec<i32> = quads.iter().step_by(15).map(|q| q.rect.min.x).collect();
    assert_eq!(first_x, vec![103, 323, 543]);
    assert_eq!(quads[15].rect, rect(323, 300, 335, 302));

    // A 700px-wide window has five columns at the reference spacing.
    let wide = rect(100, 100, 800, 300);
    let wide_screen = rect(0, 0, 900, 480);
    let wc = smooth_ctx(wide, wide_screen, PillarLedges::ScreenBottom, &[]);
    let mut wt = PillarsTheme::new(&wc).unwrap();
    advance(&mut wt, &wc, 6_300);
    let wq = emit(&mut wt, &wc);
    assert_eq!(wq.len(), 5 * 15);
    let wide_x: Vec<i32> = wq.iter().step_by(15).map(|q| q.rect.min.x).collect();
    assert_eq!(wide_x, vec![103, 273, 443, 613, 783]);

    // Deterministic replay at the same logical time is byte-identical.
    let mut replay = PillarsTheme::new(&c).unwrap();
    advance(&mut replay, &c, 6_300);
    assert_eq!(emit(&mut replay, &c), quads);

    // Width below 36 has no columns and is immediately mature.
    let tiny = rect(100, 100, 135, 300);
    let tc = smooth_ctx(tiny, screen, PillarLedges::ScreenBottom, &[]);
    let mut tt = PillarsTheme::new(&tc).unwrap();
    assert!(tt.is_mature());
    assert!(emit(&mut tt, &tc).is_empty());
}

#[test]
fn two_stage_crystallization_capital_then_shaft() {
    let owner = rect(100, 100, 360, 300);
    let screen = screen();
    let c = smooth_ctx(owner, screen, PillarLedges::ScreenBottom, &[]);
    let mut theme = PillarsTheme::new(&c).unwrap();
    assert!(!theme.is_mature());

    // 1000ms => progress 0.18: capital/plinth alpha 0.45, no shaft.
    advance(&mut theme, &c, 1_000);
    let cap_alpha = 0.18f32 / 0.40;
    assert!(cap_alpha > 0.0 && cap_alpha < 1.0);
    let cap_quads = emit(&mut theme, &c);
    assert_eq!(cap_quads.len(), 2 * 10);
    assert!(
        cap_quads.iter().all(|q| q.rect.max.y <= 305 || q.rect.min.y >= 475),
        "only capital and plinth bands exist before shaft threshold"
    );
    for q in &cap_quads {
        assert_eq_faded(q.color, cap_alpha);
    }
    assert_exterior_and_clipped(&cap_quads, owner, screen);

    // 3000ms => progress 0.54: capitals opaque, shaft alpha ~0.3867.
    advance(&mut theme, &c, 2_000);
    let shaft_alpha = (0.54f32 - 0.25) / 0.75;
    let mid_quads = emit(&mut theme, &c);
    assert_eq!(mid_quads.len(), 2 * 15);
    let shaft_region: Vec<_> =
        mid_quads.iter().filter(|q| q.rect.min.y == 305 && q.rect.max.y == 475).collect();
    assert_eq!(shaft_region.len(), 2 * 5);
    for q in &shaft_region {
        assert_eq_faded(q.color, shaft_alpha);
        assert!(q.color.a > 0 && q.color.a < 255);
    }
    let cap_region: Vec<_> =
        mid_quads.iter().filter(|q| q.rect.max.y <= 305 || q.rect.min.y >= 475).collect();
    assert_eq!(cap_region.len(), 2 * 10);
    assert!(cap_region.iter().all(|q| q.color.a == 255));

    // Fully mature is opaque and includes all 15 primitives per column.
    advance(&mut theme, &c, 3_000);
    assert!(theme.is_mature());
    let final_quads = emit(&mut theme, &c);
    assert_eq!(final_quads.len(), 2 * 15);
    assert!(final_quads.iter().all(|q| q.color.a == 255));
}

fn assert_eq_faded(color: Rgba, alpha: f32) {
    let expected = with_alpha(Rgba { a: 255, ..color }, alpha);
    assert_eq!(color.a, expected.a, "alpha mismatch for {color:?} at {alpha}");
    assert_eq!(color.r, expected.r);
    assert_eq!(color.g, expected.g);
    assert_eq!(color.b, expected.b);
}

#[test]
fn elapsed_growth_is_dt_independent_and_structural_maturity() {
    let owner = rect(100, 100, 560, 300);
    let screen = screen();
    let c = smooth_ctx(owner, screen, PillarLedges::ScreenBottom, &[]);

    // Same total elapsed time with different tick cadences is identical.
    let mut one = PillarsTheme::new(&c).unwrap();
    advance(&mut one, &c, 3_000);
    let mut many = PillarsTheme::new(&c).unwrap();
    for _ in 0..24 {
        advance(&mut many, &c, 125);
    }
    assert_eq!(emit(&mut one, &c), emit(&mut many, &c));
    assert!(!one.is_mature());
    assert!(!many.is_mature());
    assert!(!one.has_eligible_sway());

    // Interior shaft delay 0.12 delays completion; corners finish earlier.
    let mut theme = PillarsTheme::new(&c).unwrap();
    advance(&mut theme, &c, 6_000);
    assert!(!theme.is_mature(), "interior shaft still has 0.12 delay");
    let almost = emit(&mut theme, &c);
    assert_exterior_and_clipped(&almost, owner, screen);
    advance(&mut theme, &c, 223);
    assert!(theme.is_mature());
    assert_eq!(theme.grid_bytes(), 0);
    let matured = emit(&mut theme, &c);
    advance(&mut theme, &c, 10_000);
    assert!(theme.is_mature());
    assert_eq!(emit(&mut theme, &c), matured);

    // Single large advance reaches the same mature state.
    let mut single = PillarsTheme::new(&c).unwrap();
    advance(&mut single, &c, 6_223);
    assert!(single.is_mature());
    assert_eq!(emit(&mut single, &c), matured);

    // Saturation-safe for enormous dt.
    let mut huge = PillarsTheme::new(&c).unwrap();
    advance(&mut huge, &c, u64::MAX);
    assert!(huge.is_mature());
    assert_eq!(emit(&mut huge, &c), matured);

    // Every column resets independently on landing changes; allocation stable.
    let lower = [rect(80, 430, 400, 520)];
    let wc = smooth_ctx(owner, screen, PillarLedges::Windows, &lower);
    let mut synced = PillarsTheme::new(&wc).unwrap();
    let alloc = synced.allocated_bytes();
    advance(&mut synced, &wc, 6_300);
    assert!(synced.is_mature());
    let moved = [rect(80, 460, 400, 520)];
    let mc = smooth_ctx(owner, screen, PillarLedges::Windows, &moved);
    assert!(synced.sync_environment(&mc).unwrap());
    assert_eq!(synced.allocated_bytes(), alloc);
    assert!(!synced.is_mature());
    advance(&mut synced, &mc, 6_300);
    assert!(synced.is_mature());
    assert_eq!(synced.allocated_bytes(), alloc);
}

#[test]
fn fade_modes_differ_when_partial_and_converge_when_opaque() {
    let owner = rect(100, 100, 560, 300);
    let screen = screen();
    let bc = ctx(owner, screen, PillarFade::BayerDither, PillarLedges::ScreenBottom, &[]);
    let sc = smooth_ctx(owner, screen, PillarLedges::ScreenBottom, &[]);
    let mut bayer = PillarsTheme::new(&bc).unwrap();
    let mut smooth = PillarsTheme::new(&sc).unwrap();

    // Creation/reset emits non-empty exterior seed art for both fades.
    let bayer_seed = emit(&mut bayer, &bc);
    let smooth_seed = emit(&mut smooth, &sc);
    assert!(!bayer_seed.is_empty());
    assert!(!smooth_seed.is_empty());
    assert_exterior_and_clipped(&bayer_seed, owner, screen);
    assert_exterior_and_clipped(&smooth_seed, owner, screen);
    assert!(bayer_seed.iter().all(|q| q.color.a == 255));

    advance(&mut bayer, &bc, 1_125);
    advance(&mut smooth, &sc, 1_125);
    let bquads = emit(&mut bayer, &bc);
    let squads = emit(&mut smooth, &sc);
    assert_ne!(bquads, squads);
    assert_exterior_and_clipped(&bquads, owner, screen);
    assert_exterior_and_clipped(&squads, owner, screen);
    assert!(bquads.iter().all(|q| q.color.a == 255));
    assert!(bquads.iter().all(|q| q.rect.min.y == q.rect.max.y - 1));
    assert!(squads.iter().all(|q| q.color.a > 0 && q.color.a < 255));

    // Partial shaft: both modes remain exterior/screen-clipped and distinct.
    advance(&mut bayer, &bc, 2_000);
    advance(&mut smooth, &sc, 2_000);
    let bmid = emit(&mut bayer, &bc);
    let smid = emit(&mut smooth, &sc);
    assert_ne!(bmid, smid);
    assert!(bmid.iter().all(|q| q.color.a == 255));
    assert_exterior_and_clipped(&bmid, owner, screen);
    assert_exterior_and_clipped(&smid, owner, screen);

    // Opaque maturity is identical for both fade styles.
    advance(&mut bayer, &bc, 4_000);
    advance(&mut smooth, &sc, 4_000);
    assert!(bayer.is_mature() && smooth.is_mature());
    let bfull = emit(&mut bayer, &bc);
    let sfull = emit(&mut smooth, &sc);
    assert_eq!(bfull, sfull);
    assert!(bfull.iter().all(|q| q.color.a == 255));
}

#[test]
fn landing_modes_and_window_ledge_conditions() {
    let owner = rect(100, 100, 360, 300);
    let screen = rect(0, 0, 800, 600);
    let lower = [rect(80, 430, 400, 520)];

    // ScreenBottom lands on screen.max.y and ignores ledges.
    let sc = smooth_ctx(owner, screen, PillarLedges::ScreenBottom, &lower);
    let mut st = PillarsTheme::new(&sc).unwrap();
    advance(&mut st, &sc, 6_300);
    let sq = emit(&mut st, &sc);
    assert!(sq.iter().any(|q| q.rect == rect(103, 597, 115, 600)));
    assert!(sq.iter().all(|q| q.rect.max.y <= 600));
    assert_exterior_and_clipped(&sq, owner, screen);

    // Windows lands on the nearest aligned stationary lower ledge.
    let wc = smooth_ctx(owner, screen, PillarLedges::Windows, &lower);
    let mut wt = PillarsTheme::new(&wc).unwrap();
    advance(&mut wt, &wc, 6_300);
    let wq = emit(&mut wt, &wc);
    assert!(wq.iter().any(|q| q.rect == rect(103, 427, 115, 430)));
    assert!(wq.iter().all(|q| q.rect.max.y <= 430));
    assert_exterior_and_clipped(&wq, owner, screen);

    // Boundary drop 16 is accepted; drop 15 is ignored.
    let edge_ok = [rect(80, 316, 400, 520)];
    let ec = smooth_ctx(owner, screen, PillarLedges::Windows, &edge_ok);
    let mut et = PillarsTheme::new(&ec).unwrap();
    advance(&mut et, &ec, 6_300);
    let eq = emit(&mut et, &ec);
    assert!(eq.iter().any(|q| q.rect == rect(103, 313, 115, 316)));
    assert!(eq.iter().all(|q| q.rect.max.y <= 316));

    let edge_short = [rect(80, 315, 400, 520)];
    let sh = smooth_ctx(owner, screen, PillarLedges::Windows, &edge_short);
    let mut sht = PillarsTheme::new(&sh).unwrap();
    advance(&mut sht, &sh, 6_300);
    let shq = emit(&mut sht, &sh);
    assert!(shq.iter().any(|q| q.rect.max.y == 600));
    assert!(shq.iter().all(|q| q.rect.max.y != 315));

    // Overlapping/above owner, below-screen, and empty ledges are ignored.
    let ignored = [
        rect(80, 280, 400, 360),
        rect(80, 300, 400, 360),
        rect(80, 600, 400, 650),
        rect(80, 430, 80, 520),
    ];
    let ic = smooth_ctx(owner, screen, PillarLedges::Windows, &ignored);
    let mut it = PillarsTheme::new(&ic).unwrap();
    advance(&mut it, &ic, 6_300);
    let iq = emit(&mut it, &ic);
    assert!(iq.iter().any(|q| q.rect.max.y == 600));

    // Nearest eligible ledge wins regardless of list order.
    let ledges = [rect(80, 470, 400, 520), rect(80, 430, 400, 480), rect(80, 350, 400, 370)];
    let nc = smooth_ctx(owner, screen, PillarLedges::Windows, &ledges);
    let mut nt = PillarsTheme::new(&nc).unwrap();
    advance(&mut nt, &nc, 6_300);
    let nq = emit(&mut nt, &nc);
    assert!(nq.iter().any(|q| q.rect.max.y == 350));
    assert!(nq.iter().all(|q| q.rect.max.y <= 350));

    // Ledge x alignment requires center_x - 6 >= min.x and center_x + 6 <= max.x.
    // Only the right column (cx = 350) is covered by x = 344..356.
    let right_only = [rect(344, 430, 356, 520)];
    let rc = smooth_ctx(owner, screen, PillarLedges::Windows, &right_only);
    let mut rt = PillarsTheme::new(&rc).unwrap();
    advance(&mut rt, &rc, 6_300);
    let rq = emit(&mut rt, &rc);
    assert!(rq.iter().any(|q| q.rect.max.y == 430));
    assert!(rq.iter().any(|q| q.rect.max.y == 600));

    // One pixel short on the right edge fails alignment for the right column.
    let short_right = [rect(344, 430, 355, 520)];
    let src = smooth_ctx(owner, screen, PillarLedges::Windows, &short_right);
    let mut srt = PillarsTheme::new(&src).unwrap();
    advance(&mut srt, &src, 6_300);
    let srq = emit(&mut srt, &src);
    assert!(srq.iter().any(|q| q.rect.max.y == 600));
    assert!(srq.iter().all(|q| q.rect.max.y <= 600));
    assert!(srq.iter().all(|q| q.rect.max.y != 430));
}

#[test]
fn sync_environment_resets_changed_landings_and_preserves_no_change() {
    let owner = rect(100, 100, 360, 300);
    let screen = rect(0, 0, 800, 600);
    let lower_a = [rect(80, 430, 400, 520)];
    let lower_b = [rect(80, 460, 400, 520)];

    let ca = smooth_ctx(owner, screen, PillarLedges::Windows, &lower_a);
    let mut theme = PillarsTheme::new(&ca).unwrap();
    advance(&mut theme, &ca, 6_300);
    assert!(theme.is_mature());
    let full_a = emit(&mut theme, &ca);
    let bounds_a = theme.bounds();
    let alloc = theme.allocated_bytes();

    // Unchanged environment and x-only ledge moves preserve state.
    assert!(!theme.sync_environment(&ca).unwrap());
    assert!(theme.is_mature());
    assert_eq!(emit(&mut theme, &ca), full_a);
    assert_eq!(theme.bounds(), bounds_a);
    let lower_x = [rect(82, 430, 400, 520)];
    let cx = smooth_ctx(owner, screen, PillarLedges::Windows, &lower_x);
    assert!(!theme.sync_environment(&cx).unwrap());
    assert!(theme.is_mature());
    assert_eq!(emit(&mut theme, &cx), full_a);
    assert_eq!(theme.allocated_bytes(), alloc);

    // Moving the supporting ledge down resets progress and maturity.
    let cb = smooth_ctx(owner, screen, PillarLedges::Windows, &lower_b);
    assert!(theme.sync_environment(&cb).unwrap());
    assert!(!theme.is_mature());
    let reset = emit(&mut theme, &cb);
    assert!(!reset.is_empty());
    assert_ne_quads(&reset, &full_a);
    assert!(reset.iter().all(|q| q.rect.max.y <= 460));
    assert_exterior_and_clipped(&reset, owner, screen);

    // A fresh generator reset to the same landing emits identical seed primitives.
    let mut fresh = PillarsTheme::new(&cb).unwrap();
    assert_eq!(emit(&mut fresh, &cb), reset);

    // Resetting mid-growth returns that column to progress zero exactly.
    advance(&mut theme, &cb, 3_000);
    let lower_c = [rect(80, 480, 400, 520)];
    let cc = smooth_ctx(owner, screen, PillarLedges::Windows, &lower_c);
    assert!(theme.sync_environment(&cc).unwrap());
    let reset_c = emit(&mut theme, &cc);
    let mut fresh_c = PillarsTheme::new(&cc).unwrap();
    assert_eq!(emit(&mut fresh_c, &cc), reset_c);
    assert!(reset_c.iter().all(|q| q.rect.max.y <= 480));
    advance(&mut theme, &cc, 6_300);
    assert!(theme.is_mature());

    // Removing the ledge (hide/close/off-workspace in the manager) falls back
    // to screen bottom and marks geometry dirty.
    let empty: [Rectangle; 0] = [];
    let ce = smooth_ctx(owner, screen, PillarLedges::Windows, &empty);
    assert!(theme.sync_environment(&ce).unwrap());
    assert!(!theme.is_mature());
    advance(&mut theme, &ce, 6_300);
    let full_bottom = emit(&mut theme, &ce);
    assert!(full_bottom.iter().any(|q| q.rect.max.y == 600));
    assert_exterior_and_clipped(&full_bottom, owner, screen);

    // Re-adding a lower ledge in windows mode lands back on it.
    let cadd = smooth_ctx(owner, screen, PillarLedges::Windows, &lower_c);
    assert!(theme.sync_environment(&cadd).unwrap());
    assert!(!theme.is_mature());
    advance(&mut theme, &cadd, 6_300);
    let added = emit(&mut theme, &cadd);
    assert!(added.iter().any(|q| q.rect.max.y == 480));
    assert!(added.iter().all(|q| q.rect.max.y <= 480));

    // Mode changes recompute landings from the current context.
    let cs = smooth_ctx(owner, screen, PillarLedges::ScreenBottom, &lower_c);
    assert!(theme.sync_environment(&cs).unwrap());
    assert!(!theme.is_mature());
    advance(&mut theme, &cs, 6_300);
    let sb = emit(&mut theme, &cs);
    assert!(sb.iter().any(|q| q.rect.max.y == 600));

    // Screen-bottom ignores ledge changes (no change) but tracks screen resize.
    assert!(!theme.sync_environment(&cs).unwrap());
    let csx = smooth_ctx(owner, screen, PillarLedges::ScreenBottom, &lower_x);
    assert!(!theme.sync_environment(&csx).unwrap());
    assert!(theme.is_mature());
    let bigger = rect(0, 0, 800, 650);
    let cbig = smooth_ctx(owner, bigger, PillarLedges::ScreenBottom, &[]);
    assert!(theme.sync_environment(&cbig).unwrap());
    assert!(!theme.is_mature());
    advance(&mut theme, &cbig, 6_300);
    let tall = emit(&mut theme, &cbig);
    assert!(tall.iter().any(|q| q.rect.max.y == 650));
    assert_exterior_and_clipped(&tall, owner, bigger);

    // Switching back to windows mode with a lower ledge changes landing again.
    let cw = smooth_ctx(owner, bigger, PillarLedges::Windows, &lower_b);
    assert!(theme.sync_environment(&cw).unwrap());
    assert!(!theme.is_mature());
    advance(&mut theme, &cw, 6_300);
    let win = emit(&mut theme, &cw);
    assert!(win.iter().any(|q| q.rect.max.y == 460));
    assert!(win.iter().all(|q| q.rect.max.y <= 460));
}

fn assert_ne_quads(a: &[OrnamentQuad], b: &[OrnamentQuad]) {
    assert_ne!(a, b);
}

#[test]
fn sync_resets_only_columns_whose_landing_changed() {
    let owner = rect(100, 100, 360, 300);
    let screen = rect(0, 0, 800, 600);
    let both = [rect(80, 430, 400, 520)];
    let cboth = smooth_ctx(owner, screen, PillarLedges::Windows, &both);
    let mut theme = PillarsTheme::new(&cboth).unwrap();
    advance(&mut theme, &cboth, 6_300);
    assert!(theme.is_mature());

    // Right column (cx = 350) keeps its landing; left column (cx = 110)
    // loses its ledge and falls to the screen bottom.
    let right = [rect(300, 430, 400, 520)];
    let cr = smooth_ctx(owner, screen, PillarLedges::Windows, &right);
    assert!(theme.sync_environment(&cr).unwrap());
    assert!(!theme.is_mature());
    advance(&mut theme, &cr, 1_000);
    let quads = emit(&mut theme, &cr);
    assert_exterior_and_clipped(&quads, owner, screen);
    // Left column is only at progress 0.18: capital/plinth only, landing 600.
    assert!(quads.iter().any(|q| q.rect == rect(103, 597, 115, 600)));
    assert!(
        !quads.iter().any(|q| q.rect.min.x >= 103 && q.rect.max.x <= 117 && q.rect.min.y == 305),
        "reset left column has no shaft yet"
    );
    // Right column stayed mature: opaque shaft to landing 430.
    assert!(quads.iter().any(|q| q.rect == rect(345, 305, 347, 425) && q.color == HIGHLIGHT));
    assert!(quads.iter().any(|q| q.rect == rect(343, 427, 355, 430) && q.color == MID));
}

#[test]
fn column_cap_and_resource_accounting_reject_before_allocation() {
    let screen = rect(0, 0, 20_000, 2_000);

    // At the cap: 64 columns fits (12084px); one more pixel yields 65 and rejects.
    let max_cols = MAX_PILLAR_COLUMNS_PER_WINDOW as i32;
    let max_ok_width = max_cols * 190 - 76;
    assert_eq!(max_ok_width, 12_084);
    let max_ok = rect(100, 100, 100 + max_ok_width, 300);
    let cok = smooth_ctx(max_ok, screen, PillarLedges::ScreenBottom, &[]);
    let req = PillarsTheme::resource_request(&cok).unwrap();
    assert_eq!(req.grid_bytes, 0);
    assert!(req.bytes > core::mem::size_of::<PillarsTheme>());
    assert!(req.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);
    let theme = PillarsTheme::new(&cok).unwrap();
    assert!(theme.allocated_bytes() <= req.bytes);
    assert_eq!(theme.grid_bytes(), 0);
    assert!(!theme.is_mature());
    assert_eq!(theme.bounds().unwrap().min.y, 300);
    assert_eq!(theme.bounds().unwrap().max.y, 2_000);

    let too_wide = rect(100, 100, 100 + max_ok_width + 1, 300);
    let cbad = smooth_ctx(too_wide, screen, PillarLedges::ScreenBottom, &[]);
    assert_eq!(PillarsTheme::resource_request(&cbad), Err(OrnamentOverflow::CollectionBudget));
    assert!(matches!(PillarsTheme::new(&cbad), Err(OrnamentOverflow::CollectionBudget)));

    // Extreme widths reject with the same bounded error without panicking.
    let huge = rect(0, 0, i32::MAX, 100);
    let ch = smooth_ctx(huge, screen, PillarLedges::ScreenBottom, &[]);
    assert_eq!(PillarsTheme::resource_request(&ch), Err(OrnamentOverflow::CollectionBudget));
    assert!(matches!(PillarsTheme::new(&ch), Err(OrnamentOverflow::CollectionBudget)));

    // Accounted bytes cover fixed overhead plus reserved column capacity.
    for width in [0, 1, 35, 36, 260, 460, 2_000, 12_000] {
        let outer = rect(100, 100, 100 + width, 300);
        let c = smooth_ctx(outer, screen, PillarLedges::ScreenBottom, &[]);
        let request = PillarsTheme::resource_request(&c).unwrap();
        let mut theme = PillarsTheme::new(&c).unwrap();
        assert!(
            theme.allocated_bytes() <= request.bytes,
            "width {width}: allocated {} > request {}",
            theme.allocated_bytes(),
            request.bytes
        );
        assert_eq!(request.grid_bytes, 0);
        assert_eq!(theme.grid_bytes(), 0);
        assert!(request.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);
        let before = theme.allocated_bytes();
        advance(&mut theme, &c, 500);
        let _ = emit(&mut theme, &c);
        assert_eq!(theme.allocated_bytes(), before);
    }
}

#[test]
fn geometry_is_exterior_screen_clipped_and_safe_at_edges() {
    let screen = rect(0, 0, 640, 480);
    let owners = [
        rect(100, 100, 560, 300),
        rect(-80, 100, 380, 300),
        rect(400, 100, 840, 300),
        rect(-200, 100, 700, 300),
        rect(100, -50, 560, 300),
        rect(100, 350, 560, 480),
        rect(100, 500, 560, 600),
        rect(0, 0, 640, 480),
    ];
    for owner in owners {
        for fade in [PillarFade::SmoothAlpha, PillarFade::BayerDither] {
            let c = ctx(owner, screen, fade, PillarLedges::ScreenBottom, &[]);
            let mut theme = PillarsTheme::new(&c).unwrap();
            let seed = emit(&mut theme, &c);
            assert_exterior_and_clipped(&seed, owner, screen);
            for dt in [1_125u64, 2_000, 3_200] {
                advance(&mut theme, &c, dt);
                let quads = emit(&mut theme, &c);
                assert_exterior_and_clipped(&quads, owner, screen);
                let replay = emit(&mut theme, &c);
                assert_eq!(quads, replay);
            }
        }
    }

    // Tiny/empty/canonicalized windows never panic and stay valid.
    for outer in [
        rect(50, 50, 50, 50),
        rect(100, 100, 100, 300),
        rect(100, 100, 135, 300),
        rect(100, 100, 136, 300),
        rect(100, 100, 136, 101),
        rect(50, 50, 10, 10),
    ] {
        for fade in [PillarFade::SmoothAlpha, PillarFade::BayerDither] {
            let c = ctx(outer, screen, fade, PillarLedges::ScreenBottom, &[]);
            let request = PillarsTheme::resource_request(&c).unwrap();
            let mut theme = PillarsTheme::new(&c).unwrap();
            assert!(theme.allocated_bytes() <= request.bytes);
            for dt in [0u64, 125, 1_000, 10_000] {
                advance(&mut theme, &c, dt);
                let quads = emit(&mut theme, &c);
                assert_exterior_and_clipped(&quads, outer.canonical(), screen);
            }
        }
    }

    // Empty screen clips to nothing without panic.
    let owner = rect(100, 100, 560, 300);
    let empty_screen = rect(0, 0, 0, 0);
    let c = ctx(owner, empty_screen, PillarFade::BayerDither, PillarLedges::ScreenBottom, &[]);
    let mut theme = PillarsTheme::new(&c).unwrap();
    advance(&mut theme, &c, 3_000);
    assert!(emit(&mut theme, &c).is_empty());

    // Vertical coordinate overflow is rejected rather than panicking.
    let bad_y = rect(100, i32::MAX - 2, 200, i32::MAX);
    let cy = smooth_ctx(bad_y, screen, PillarLedges::ScreenBottom, &[]);
    assert_eq!(PillarsTheme::resource_request(&cy), Err(OrnamentOverflow::CollectionBudget));
    assert_eq!(PillarsTheme::new(&cy).err(), Some(OrnamentOverflow::CollectionBudget));
}

#[test]
fn quad_budget_overflow_propagates_and_stays_bounded() {
    let owner = rect(100, 100, 360, 300);
    let screen = screen();
    let c = smooth_ctx(owner, screen, PillarLedges::ScreenBottom, &[]);
    let mut theme = PillarsTheme::new(&c).unwrap();
    advance(&mut theme, &c, 6_300);
    let filler = OrnamentQuad { rect: rect(0, 0, 1, 1), color: Rgba::rgb(1, 2, 3) };
    let mut out = vec![filler; MAX_QUADS_PER_WINDOW - 2];
    let err = theme.emit_quads(&c, &mut out);
    assert_eq!(err, Err(OrnamentOverflow::QuadBudget));
    assert!(out.len() <= MAX_QUADS_PER_WINDOW);

    // A tall partial Bayer shaft exceeds the per-window budget explicitly.
    let tall = rect(0, 0, 640, 10_000);
    let owner_small = rect(100, 100, 360, 300);
    let bc = ctx(owner_small, tall, PillarFade::BayerDither, PillarLedges::ScreenBottom, &[]);
    let mut bt = PillarsTheme::new(&bc).unwrap();
    advance(&mut bt, &bc, 1_500);
    let mut bout = Vec::new();
    let res = bt.emit_quads(&bc, &mut bout);
    assert_eq!(res, Err(OrnamentOverflow::QuadBudget));
    assert!(bout.len() <= MAX_QUADS_PER_WINDOW);
}
