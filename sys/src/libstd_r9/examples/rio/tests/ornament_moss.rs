//! Moss theme contract tests: deterministic growth stages, elapsed-time
//! quanta, fungi/vines, sway policy, exterior clipping, and resource bounds.

use std::collections::BTreeSet;

use r9_desktop_config::{OrnamentTheme, Ornaments, PillarFade, PillarLedges, Rgba};
use r9_draw::geom::Rectangle;
use rio::ornament::math::REFERENCE_QUANTUM_MS;
use rio::ornament::moss::MossTheme;
use rio::ornament::{
    MAX_CATCH_UP_MS, MAX_GENERATOR_BYTES_PER_WINDOW, MAX_MUSHROOMS_PER_WINDOW,
    MAX_PROCEDURAL_QUANTA_PER_TICK, MAX_QUADS_PER_WINDOW, MAX_VINES_PER_WINDOW, OrnamentOverflow,
    OrnamentQuad, OrnamentWindowSnapshot, RioOrnamentManager, ThemeContext, ThemeGenerator,
    quads_bounds,
};
use rio::window::WinId;

const MOSS_SHADOW: Rgba = Rgba::rgb(0x27, 0x46, 0x26);
const MOSS_MID: Rgba = Rgba::rgb(0x46, 0x74, 0x39);
const LICHEN_TIP: Rgba = Rgba::rgb(0x7B, 0xA8, 0x58);
const STEM_CREAM: Rgba = Rgba::rgb(0xE8, 0xDF, 0xC8);
const CAP_RUST: Rgba = Rgba::rgb(0xB9, 0x47, 0x34);
const CAP_OCHRE: Rgba = Rgba::rgb(0xC6, 0x86, 0x36);
const SPOT_IVORY: Rgba = Rgba::rgb(0xFA, 0xF5, 0xE6);

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn screen() -> Rectangle {
    rect(0, 0, 640, 480)
}

fn owner() -> Rectangle {
    rect(120, 100, 380, 300)
}

fn ctx<'a>(
    id: WinId,
    outer: Rectangle,
    screen_rect: Rectangle,
    vine_sway: bool,
) -> ThemeContext<'a> {
    ThemeContext {
        id,
        outer,
        screen: screen_rect,
        theme: OrnamentTheme::Moss,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway,
        ledges: &[],
    }
}

fn emit(g: &mut MossTheme, c: &ThemeContext<'_>) -> Vec<OrnamentQuad> {
    let mut out = Vec::new();
    g.emit_quads(c, &mut out).unwrap();
    out
}

fn advance(g: &mut MossTheme, c: &ThemeContext<'_>, ms: u64) {
    g.advance(ms, c).unwrap();
}

fn advance_quanta(g: &mut MossTheme, c: &ThemeContext<'_>, quanta: u32) {
    for _ in 0..quanta {
        g.advance(REFERENCE_QUANTUM_MS, c).unwrap();
    }
}

fn drive_schedule(c: &ThemeContext<'_>, schedule: &[u64]) -> Vec<OrnamentQuad> {
    let mut g = MossTheme::new(c).unwrap();
    for &dt in schedule {
        g.advance(dt, c).unwrap();
    }
    emit(&mut g, c)
}

fn run_until_mature(
    g: &mut MossTheme,
    c: &ThemeContext<'_>,
    max_quanta: u32,
) -> Option<u32> {
    for q in 1..=max_quanta {
        g.advance(REFERENCE_QUANTUM_MS, c).unwrap();
        if g.is_mature() {
            return Some(q);
        }
    }
    None
}

fn is_mushroom_color(color: Rgba) -> bool {
    color == STEM_CREAM
        || color == CAP_RUST
        || color == CAP_OCHRE
        || color == SPOT_IVORY
}

fn is_moss_color(color: Rgba) -> bool {
    color == MOSS_SHADOW || color == MOSS_MID || color == LICHEN_TIP
}

fn assert_valid_quads(quads: &[OrnamentQuad], outer: Rectangle, screen_rect: Rectangle) {
    let owner = outer.canonical();
    let screen = screen_rect.canonical();
    assert!(quads.len() <= MAX_QUADS_PER_WINDOW);
    for (i, q) in quads.iter().enumerate() {
        assert!(!q.rect.is_empty(), "quad {i} is empty");
        assert!(
            q.rect.intersect(owner).is_none(),
            "quad {i} {:?} intersects owner {:?}",
            q.rect,
            owner
        );
        assert!(
            screen.contains_rect(q.rect),
            "quad {i} {:?} outside screen {:?}",
            q.rect,
            screen
        );
        assert_eq!(q.color.a, 0xFF, "quad {i} must be opaque");
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct SpriteShape {
    count: usize,
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
}

impl SpriteShape {
    fn width(self) -> i32 {
        self.max_x - self.min_x
    }

    fn height(self) -> i32 {
        self.max_y - self.min_y
    }
}

fn mushroom_shapes(quads: &[OrnamentQuad]) -> Vec<SpriteShape> {
    let mut pixels: Vec<(i32, i32)> = quads
        .iter()
        .filter(|q| is_mushroom_color(q.color))
        .map(|q| (q.rect.min.x, q.rect.min.y))
        .collect();
    let mut shapes = Vec::new();
    while let Some(start) = pixels.pop() {
        let mut stack = vec![start];
        let mut shape = SpriteShape {
            count: 0,
            min_x: start.0,
            max_x: start.0 + 1,
            min_y: start.1,
            max_y: start.1 + 1,
        };
        while let Some((x, y)) = stack.pop() {
            shape.count += 1;
            shape.min_x = shape.min_x.min(x);
            shape.max_x = shape.max_x.max(x + 1);
            shape.min_y = shape.min_y.min(y);
            shape.max_y = shape.max_y.max(y + 1);
            for (nx, ny) in [(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)] {
                if let Some(i) = pixels.iter().position(|&(px, py)| px == nx && py == ny) {
                    let next = pixels.remove(i);
                    stack.push(next);
                }
            }
        }
        shapes.push(shape);
    }
    shapes.sort_by_key(|s| (s.min_y, s.min_x, s.count));
    shapes
}

fn mushroom_pixel_count(quads: &[OrnamentQuad]) -> usize {
    quads
        .iter()
        .filter(|q| is_mushroom_color(q.color))
        .count()
}

fn top_moss_columns(quads: &[OrnamentQuad], outer: Rectangle) -> usize {
    let mut cols = BTreeSet::new();
    for q in quads {
        if q.rect.max.y <= outer.min.y && is_moss_color(q.color) {
            for x in q.rect.min.x..q.rect.max.x {
                cols.insert(x);
            }
        }
    }
    cols.len()
}

fn has_side_moss(quads: &[OrnamentQuad], outer: Rectangle) -> bool {
    quads.iter().any(|q| {
        is_moss_color(q.color)
            && q.rect.min.y >= outer.min.y
            && q.rect.max.y <= outer.max.y
            && (q.rect.max.x <= outer.min.x || q.rect.min.x >= outer.max.x)
    })
}

fn bottom_quads(quads: &[OrnamentQuad], outer: Rectangle) -> Vec<&OrnamentQuad> {
    quads
        .iter()
        .filter(|q| q.rect.min.y >= outer.max.y)
        .collect()
}

fn moss_config(vine_sway: bool) -> Ornaments {
    Ornaments {
        enable: true,
        dwell_delay_ms: 0,
        growth_tick_ms: 125,
        default_theme: OrnamentTheme::Moss,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway,
    }
}

fn initial_quads(id: WinId, outer: Rectangle, screen_rect: Rectangle) -> Vec<OrnamentQuad> {
    let c = ctx(id, outer, screen_rect, false);
    let mut g = MossTheme::new(&c).unwrap();
    emit(&mut g, &c)
}

#[test]
fn deterministic_primitive_sequences_at_representative_timestamps() {
    let scr = screen();
    let outer = owner();
    let c = ctx(7, outer, scr, false);
    let mut g = MossTheme::new(&c).unwrap();

    let initial = emit(&mut g, &c);
    assert_eq!(
        initial,
        vec![
            OrnamentQuad {
                rect: rect(163, 99, 164, 100),
                color: LICHEN_TIP,
            },
            OrnamentQuad {
                rect: rect(212, 99, 213, 100),
                color: LICHEN_TIP,
            },
            OrnamentQuad {
                rect: rect(230, 99, 231, 100),
                color: LICHEN_TIP,
            },
        ]
    );
    assert_valid_quads(&initial, outer, scr);

    let checkpoints = [
        (
            16u32,
            14usize,
            rect(163, 99, 164, 100),
            MOSS_SHADOW,
            rect(375, 300, 376, 301),
            LICHEN_TIP,
            false,
        ),
        (
            80,
            162,
            rect(162, 99, 163, 100),
            LICHEN_TIP,
            rect(378, 337, 379, 338),
            LICHEN_TIP,
            false,
        ),
        (
            500,
            348,
            rect(132, 99, 269, 100),
            MOSS_SHADOW,
            rect(377, 342, 378, 343),
            LICHEN_TIP,
            false,
        ),
        (
            1722,
            735,
            rect(120, 99, 351, 100),
            MOSS_SHADOW,
            rect(377, 342, 378, 343),
            LICHEN_TIP,
            true,
        ),
    ];

    let mut current_q = 0u32;
    for (target_q, expect_len, first_rect, first_color, last_rect, last_color, mature) in
        checkpoints
    {
        advance_quanta(&mut g, &c, target_q - current_q);
        current_q = target_q;
        let quads = emit(&mut g, &c);
        assert_eq_sequence_summary(
            &quads,
            expect_len,
            first_rect,
            first_color,
            last_rect,
            last_color,
        );
        assert_eq!(g.is_mature(), mature);
        assert_valid_quads(&quads, outer, scr);

        let mut fresh = MossTheme::new(&c).unwrap();
        advance_quanta(&mut fresh, &c, target_q);
        assert_eq!(emit(&mut fresh, &c), quads, "fresh replay at q={target_q}");
    }
}

fn assert_eq_sequence_summary(
    quads: &[OrnamentQuad],
    expect_len: usize,
    first_rect: Rectangle,
    first_color: Rgba,
    last_rect: Rectangle,
    last_color: Rgba,
) {
    assert_eq!(quads.len(), expect_len);
    let first = quads.first().expect("non-empty sequence");
    let last = quads.last().expect("non-empty sequence");
    assert_eq!(first.rect, first_rect);
    assert_eq!(first.color, first_color);
    assert_eq!(last.rect, last_rect);
    assert_eq!(last.color, last_color);
}

#[test]
fn growth_stages_top_spread_fungi_and_vines() {
    let scr = screen();
    let outer = owner();
    let c = ctx(7, outer, scr, false);
    let mut g = MossTheme::new(&c).unwrap();
    let mut prev = emit(&mut g, &c);
    assert_valid_quads(&prev, outer, scr);
    assert_eq!(top_moss_columns(&prev, outer), 3);
    assert!(!has_side_moss(&prev, outer));
    assert!(bottom_quads(&prev, outer).is_empty());
    assert_eq!(mushroom_pixel_count(&prev), 0);

    let mut prev_cols = 3usize;
    let mut cols_at_80 = 0usize;
    let mut first_vine_q = None;
    let mut first_mush_q = None;
    let mut first_upgrade_q = None;
    let mut first_side_q = None;
    let mut max_components = 0usize;
    let mut mushroom_only_steps = 0usize;
    let mut mushroom_only_spawns = 0usize;
    let mut mushroom_only_upgrades = 0usize;
    let mut saw_spotted_upgrade = false;
    let mut mature_q = 0u32;

    for q in 1..=5000u32 {
        advance(&mut g, &c, REFERENCE_QUANTUM_MS);
        let out = emit(&mut g, &c);
        assert_valid_quads_each_q(&out, outer, scr, q);

        let cols = top_moss_columns(&out, outer);
        assert!(cols >= prev_cols, "top coverage shrank at q={q}");
        prev_cols = cols;
        if q == 80 {
            cols_at_80 = cols;
        }

        if first_side_q.is_none() && has_side_moss(&out, outer) {
            first_side_q = Some(q);
        }

        let bottom_exists = !bottom_quads(&out, outer).is_empty();
        if bottom_exists && first_vine_q.is_none() {
            first_vine_q = Some(q);
        }
        if q < 16 {
            assert!(!bottom_exists, "vine appeared before tick 16 at q={q}");
        }

        let prev_shapes = mushroom_shapes(&prev);
        let next_shapes = mushroom_shapes(&out);
        let prev_pixels = mushroom_pixel_count(&prev);
        let next_pixels = mushroom_pixel_count(&out);
        let comps = next_shapes.len();
        max_components = max_components.max(comps);
        assert!(comps <= 7);
        assert!(comps <= MAX_MUSHROOMS_PER_WINDOW);

        if q < 6 {
            assert_eq!(next_pixels, 0, "mushrooms appeared before tick 6");
        }
        if next_pixels != prev_pixels {
            assert!(
                q % 6 == 0 || q % 6 == 1,
                "unexpected mushroom mutation at q={q}"
            );
        }
        if first_mush_q.is_none() && prev_pixels == 0 && next_pixels > 0 {
            first_mush_q = Some(q);
            assert_eq!(q % 6, 0);
            assert_eq!(next_shapes.len(), 1);
            let shape = next_shapes[0];
            assert_eq!(shape.count, 5);
            assert_eq!((shape.width(), shape.height()), (3, 3));
        }
        if first_upgrade_q.is_none()
            && prev_pixels > 0
            && next_pixels == prev_pixels + 19
            && next_shapes.len() == prev_shapes.len()
        {
            first_upgrade_q = Some(q);
            assert_eq!(q % 6, 1);
            if next_shapes
                .iter()
                .any(|s| s.count == 24 && s.width() == 7 && s.height() == 6)
            {
                saw_spotted_upgrade = true;
            }
        }
        if out != prev {
            let only_mush = prev
                .iter()
                .filter(|q| !is_mushroom_color(q.color))
                .eq(out.iter().filter(|q| !is_mushroom_color(q.color)));
            if only_mush && next_shapes.len() != prev_shapes.len() {
                mushroom_only_steps += 1;
                if next_pixels == prev_pixels + 5
                    && next_shapes.len() == prev_shapes.len() + 1
                {
                    mushroom_only_spawns += 1;
                }
            }
            if only_mush
                && next_pixels == prev_pixels + 19
                && next_shapes.len() == prev_shapes.len()
            {
                mushroom_only_upgrades += 1;
            }
        }

        if g.is_mature() {
            mature_q = q;
            assert_eq!(comps, 7);
            assert!(top_moss_columns(&out, outer) >= (260usize * 9) / 10);
            assert!(g.has_eligible_sway());

            let leaves: Vec<_> = out
                .iter()
                .filter(|q| {
                    q.rect.min.y >= outer.max.y && q.rect.dx() == 2 && q.rect.dy() == 1
                })
                .collect();
            assert!(!leaves.is_empty(), "vines must have 2x1 leaf pixels");
            for leaf in leaves {
                let dy = leaf.rect.min.y - outer.max.y;
                assert!(dy >= 4 && dy % 6 == 0);
                assert_eq!(leaf.color, LICHEN_TIP);
            }
            let stems = out
                .iter()
                .filter(|q| {
                    q.rect.min.y >= outer.max.y && q.rect.dx() == 1 && q.rect.dy() == 1
                })
                .count();
            assert!(stems > 0);
            let vine_roots = out
                .iter()
                .filter(|q| {
                    q.rect.min.y == outer.max.y && q.rect.dx() == 1 && q.rect.dy() == 1
                })
                .count();
            assert!(vine_roots >= 1);
            assert!(vine_roots <= 4);
            assert!(vine_roots <= MAX_VINES_PER_WINDOW);
            break;
        }
        prev = out;
    }

    assert!(mature_q > 80, "moss matured too early at q={mature_q}");
    assert_eq_thresholds(
        first_vine_q,
        first_mush_q,
        first_upgrade_q,
        first_side_q,
        cols_at_80,
        max_components,
    );
    assert!(saw_spotted_upgrade, "pinhead must upgrade to spotted cap");
    assert!(mushroom_only_steps >= 1);
    assert!(mushroom_only_spawns >= 1);
    assert!(mushroom_only_upgrades >= 1);
}

fn assert_valid_quads_each_q(quads: &[OrnamentQuad], outer: Rectangle, scr: Rectangle, q: u32) {
    let owner = outer.canonical();
    let screen = scr.canonical();
    for quad in quads {
        assert!(!quad.rect.is_empty(), "empty quad at q={q}");
        assert!(
            quad.rect.intersect(owner).is_none(),
            "interior intrusion at q={q}: {:?}",
            quad.rect
        );
        assert!(screen.contains_rect(quad.rect), "clipped at q={q}");
        assert_eq!(quad.color.a, 0xFF);
    }
}

fn assert_eq_thresholds(
    first_vine_q: Option<u32>,
    first_mush_q: Option<u32>,
    first_upgrade_q: Option<u32>,
    first_side_q: Option<u32>,
    cols_at_80: usize,
    max_components: usize,
) {
    assert_eq!(first_vine_q, Some(16));
    let spawn = first_mush_q.expect("mushroom spawn");
    assert!(spawn >= 6 && spawn.is_multiple_of(6));
    assert_eq!(first_upgrade_q, Some(spawn + 7));
    let side = first_side_q.expect("side moss");
    assert!(side > 16 && side < 1722);
    assert!(cols_at_80 > 3);
    assert_eq!(max_components, 7);
}

#[test]
fn shelf_fungi_spawn_and_grow_on_side_moss() {
    let scr = rect(0, 0, 1000, 800);
    let outer = rect(200, 150, 280, 320);
    let c = ctx(30, outer, scr, false);
    let mut g = MossTheme::new(&c).unwrap();
    let mut saw_shelf = false;
    for _ in 1..=5000u32 {
        advance(&mut g, &c, REFERENCE_QUANTUM_MS);
        let out = emit(&mut g, &c);
        assert_valid_quads(&out, outer, scr);
        let shapes = mushroom_shapes(&out);
        assert!(shapes.len() <= 7 && shapes.len() <= MAX_MUSHROOMS_PER_WINDOW);
        let shelf_pixels: Vec<_> = out
            .iter()
            .filter(|q| {
                is_mushroom_color(q.color)
                    && (q.rect.max.x <= outer.min.x || q.rect.min.x >= outer.max.x)
                    && q.rect.min.y >= outer.min.y
                    && q.rect.max.y <= outer.max.y
            })
            .collect();
        if !shelf_pixels.is_empty() {
            let shelf_shape = shapes
                .iter()
                .find(|s| {
                    s.max_x <= outer.min.x
                        || s.min_x >= outer.max.x
                })
                .copied()
                .expect("side mushroom shape");
            assert_eq!(shelf_shape.count, 13);
            assert_eq!((shelf_shape.width(), shelf_shape.height()), (5, 4));
            assert!(shelf_pixels.iter().any(|q| q.color == CAP_OCHRE));
            saw_shelf = true;
            break;
        }
        if g.is_mature() {
            break;
        }
    }
    assert!(saw_shelf, "side moss should spawn a shelf fungus");
}

#[test]
fn manager_tracks_every_visual_mutation_including_mushroom_only() {
    let scr = screen();
    let outer = owner();
    let mut mgr = RioOrnamentManager::with_config(moss_config(false));
    let base = 1_000_000u64;
    let snaps = [OrnamentWindowSnapshot {
        id: 7,
        outer,
        z_position: 0,
        label: "plain",
        interacting: false,
    }];
    let update = mgr.reconcile(&snaps, scr, base);
    assert!(!update.visual_changed);
    let update = mgr.tick(base, scr);
    assert!(update.visual_changed);
    assert_eq!(mgr.visual_revision(), 1);
    let c = ctx(7, outer, scr, false);
    let mut raw = MossTheme::new(&c).unwrap();
    let mut raw_prev = emit(&mut raw, &c);
    assert_eq!(mgr.quads_for_window(7), raw_prev.as_slice());

    let mut rev = mgr.visual_revision();
    let mut mushroom_only_spawns = 0usize;
    let mut mushroom_only_upgrades = 0usize;
    let mut matured_q = 0u32;

    for q in 1..=5000u32 {
        let now = base + (q as u64) * REFERENCE_QUANTUM_MS;
        let update = mgr.tick(now, scr);
        raw.advance(REFERENCE_QUANTUM_MS, &c).unwrap();
        let raw_now = emit(&mut raw, &c);
        assert_eq!(
            mgr.quads_for_window(7),
            raw_now.as_slice(),
            "manager quads diverged at q={q}"
        );
        let changed = raw_now != raw_prev;
        assert_eq!(update.visual_changed, changed, "visual_changed at q={q}");
        if changed {
            let bounds = update.scheduling_bounds.expect("changed tick has bounds");
            let visible = quads_bounds(&raw_now, scr).unwrap();
            assert!(bounds.contains_rect(visible));
            rev += 1;
            assert_eq!(mgr.visual_revision(), rev);
            let only_mush = raw_prev
                .iter()
                .filter(|q| !is_mushroom_color(q.color))
                .eq(raw_now.iter().filter(|q| !is_mushroom_color(q.color)));
            if only_mush {
                let prev_shapes = mushroom_shapes(&raw_prev);
                let next_shapes = mushroom_shapes(&raw_now);
                let prev_pixels = mushroom_pixel_count(&raw_prev);
                let next_pixels = mushroom_pixel_count(&raw_now);
                if next_pixels == prev_pixels + 5
                    && next_shapes.len() == prev_shapes.len() + 1
                {
                    mushroom_only_spawns += 1;
                }
                if next_pixels == prev_pixels + 19
                    && next_shapes.len() == prev_shapes.len()
                {
                    mushroom_only_upgrades += 1;
                }
            }
        } else {
            assert_eq!(mgr.visual_revision(), rev);
        }
        raw_prev = raw_now;
        if mgr.next_deadline().is_none() {
            assert!(raw.is_mature());
            matured_q = q;
            break;
        }
    }
    assert!(matured_q > 80);
    assert!(mushroom_only_spawns >= 1, "fungus-only spawn must schedule");
    assert!(
        mushroom_only_upgrades >= 1,
        "fungus-only upgrade must schedule"
    );
    assert_eq!(mgr.next_deadline(), None);

    let rev_mature = mgr.visual_revision();
    let quads_mature = mgr.quads_for_window(7).to_vec();
    let update = mgr.tick(base + 10_000_000, scr);
    assert!(!update.visual_changed);
    assert_eq!(mgr.visual_revision(), rev_mature);
    assert_eq!(mgr.quads_for_window(7), quads_mature.as_slice());
    assert_eq!(mgr.next_deadline(), None);
}

#[test]
fn elapsed_time_conversion_and_quantum_boundaries() {
    let scr = screen();
    let outer = owner();
    let c = ctx(7, outer, scr, false);
    let mut g = MossTheme::new(&c).unwrap();
    let q0 = emit(&mut g, &c);

    // 124 ms stays in the accumulated remainder; the next 1 ms crosses one quantum.
    advance(&mut g, &c, 124);
    assert_eq!(emit(&mut g, &c), q0);
    advance(&mut g, &c, 1);
    let after_125 = emit(&mut g, &c);
    let fresh_125 = drive_schedule(&c, &[REFERENCE_QUANTUM_MS]);
    assert_eq!(after_125, fresh_125);

    // Four 125 ms quanta equal one 500 ms advance and multiple chunkings.
    let four_fine = drive_schedule(&c, &[125, 125, 125, 125]);
    let one_500 = drive_schedule(&c, &[500]);
    let split_500 = drive_schedule(&c, &[300, 200]);
    assert_eq!(four_fine, one_500);
    assert_eq!(split_500, one_500);
    assert_ne!(one_500, q0);

    // A 100 ms remainder emits unchanged until the boundary.
    let remainder = drive_schedule(&c, &[100]);
    assert_eq!(remainder, q0);

    // Reference cadence: 500 ms equals four quanta; 2000 ms equals sixteen.
    let q500 = drive_schedule(&c, &[500]);
    let q125x4 = drive_schedule(&c, &[125, 125, 125, 125]);
    assert_eq!(q500, q125x4);
    let q2000 = drive_schedule(&c, &[2000]);
    let q125x16 = drive_schedule(&c, &[REFERENCE_QUANTUM_MS; 16]);
    assert_eq!(q2000, q125x16);
    assert_eq!(MAX_PROCEDURAL_QUANTA_PER_TICK, 16);
}

#[test]
fn dt_equivalence_catch_up_bound_remainder_and_huge_dt_cap() {
    let scr = screen();
    let outer = owner();
    let c = ctx(7, outer, scr, false);

    let q10s_fine = drive_schedule(&c, &[125; 80]);
    let q10s_wide = drive_schedule(&c, &[2000; 5]);
    let q10s_mixed = drive_schedule(&c, &[1500, 1500, 2000, 2000, 1500, 1500]);
    assert!(!q10s_fine.is_empty());
    assert_eq!(q10s_fine, q10s_wide);
    assert_eq!(q10s_fine, q10s_mixed);

    // Same elapsed time after maturity with sway enabled remains dt-independent.
    let c_sway = ctx(7, outer, scr, true);
    let elapsed = 1722u64 * REFERENCE_QUANTUM_MS;
    let fine = vec![REFERENCE_QUANTUM_MS; (elapsed / REFERENCE_QUANTUM_MS) as usize];
    assert_eq!(fine.len(), 1722);
    let mut coarse = Vec::new();
    let mut remaining = elapsed;
    while remaining > 0 {
        let dt = remaining.min(MAX_CATCH_UP_MS);
        coarse.push(dt);
        remaining -= dt;
    }
    let q_fine = drive_schedule(&c_sway, &fine);
    let q_coarse = drive_schedule(&c_sway, &coarse);
    assert_eq!(q_fine, q_coarse);
    assert_eq!(MAX_CATCH_UP_MS, 2000);

    // Huge dt is clamped to 2000 ms = 16 quanta.
    let q_cap = drive_schedule(&c, &[MAX_CATCH_UP_MS]);
    let q_cap_fine = drive_schedule(&c, &[125; 16]);
    assert_eq!(q_cap, q_cap_fine);
    assert_eq!(drive_schedule(&c, &[100_000_000]), q_cap);
    assert_eq!(drive_schedule(&c, &[u64::MAX]), q_cap);
    let q_huge_then_step = drive_schedule(&c, &[u64::MAX, REFERENCE_QUANTUM_MS]);
    let q_seventeen = drive_schedule(&c, &[125; 17]);
    assert_eq!(q_huge_then_step, q_seventeen);
    assert_ne!(q_cap_fine, q_seventeen);

    // Sub-quantum remainder survives catch-up; excess whole quanta are discarded.
    let q_rem = drive_schedule(&c, &[100, 2000, 25]);
    assert_eq!(q_rem, q_seventeen);
    assert_ne!(q_rem, q_cap_fine);
    let q_rem_huge = drive_schedule(&c, &[100, u64::MAX, 25]);
    assert_eq!(q_rem_huge, q_seventeen);
    let q_rem_124 = drive_schedule(&c, &[124, MAX_CATCH_UP_MS, 1]);
    assert_eq!(q_rem_124, q_seventeen);

    // Mature sway clock also uses the clamped dt.
    let mut g_huge = MossTheme::new(&c_sway).unwrap();
    let mut g_ref = MossTheme::new(&c_sway).unwrap();
    for _ in 0..1722 {
        g_huge.advance(REFERENCE_QUANTUM_MS, &c_sway).unwrap();
        g_ref.advance(REFERENCE_QUANTUM_MS, &c_sway).unwrap();
    }
    assert!(g_huge.is_mature());
    g_huge.advance(u64::MAX, &c_sway).unwrap();
    g_ref.advance(MAX_CATCH_UP_MS, &c_sway).unwrap();
    assert_eq!(emit(&mut g_huge, &c_sway), emit(&mut g_ref, &c_sway));
}

#[test]
fn sway_disabled_mature_quads_static_and_no_sway_without_vines() {
    let scr = screen();
    let outer = owner();
    let c_false = ctx(7, outer, scr, false);
    let mut g = MossTheme::new(&c_false).unwrap();
    let mature_q = run_until_mature(&mut g, &c_false, 5000).expect("moss must mature");
    assert!(mature_q > 80);
    assert!(g.has_eligible_sway());
    let static_quads = emit(&mut g, &c_false);
    assert_valid_quads(&static_quads, outer, scr);
    for _ in 0..10 {
        advance(&mut g, &c_false, REFERENCE_QUANTUM_MS);
        assert_eq!(emit(&mut g, &c_false), static_quads);
    }

    // Narrow windows create no vines, so has_eligible_sway stays false even when
    // the context enables sway.
    let narrow = rect(120, 100, 136, 180);
    let cn_false = ctx(7, narrow, scr, false);
    let cn_true = ctx(7, narrow, scr, true);
    let mut gn = MossTheme::new(&cn_false).unwrap();
    let narrow_q =
        run_until_mature(&mut gn, &cn_false, 5000).expect("narrow moss must mature");
    assert!(narrow_q > 80);
    assert!(!gn.has_eligible_sway());
    let narrow_static = emit(&mut gn, &cn_false);
    assert_eq!(emit(&mut gn, &cn_true), narrow_static);
    for _ in 0..8 {
        advance(&mut gn, &cn_true, REFERENCE_QUANTUM_MS);
        assert_eq!(emit(&mut gn, &cn_true), narrow_static);
    }
    assert_valid_quads(&narrow_static, narrow, scr);

    // Width under 8 matures immediately with no art and no sway.
    let tiny = rect(120, 100, 125, 180);
    let ct = ctx(7, tiny, scr, true);
    let mut gt = MossTheme::new(&ct).unwrap();
    assert!(gt.is_mature());
    assert!(!gt.has_eligible_sway());
    assert!(emit(&mut gt, &ct).is_empty());
    advance(&mut gt, &ct, 500);
    assert!(emit(&mut gt, &ct).is_empty());
}

#[test]
fn sway_true_requires_eligible_vines_and_updates_after_maturity() {
    let scr = screen();
    let outer = owner();
    let c_false = ctx(7, outer, scr, false);
    let c_true = ctx(7, outer, scr, true);
    let mut g = MossTheme::new(&c_false).unwrap();

    advance_quanta(&mut g, &c_false, 100);
    let growth_false = emit(&mut g, &c_false);
    let growth_true = emit(&mut g, &c_true);
    assert_eq!(growth_false, growth_true);
    assert!(!g.is_mature());
    assert!(!g.has_eligible_sway());
    assert!(growth_false
        .iter()
        .any(|q| q.rect.min.y >= outer.max.y));

    let mut q = 100u32;
    while !g.is_mature() && q < 5000 {
        advance(&mut g, &c_false, REFERENCE_QUANTUM_MS);
        q += 1;
    }
    assert!(g.is_mature());
    assert!(g.has_eligible_sway());
    let static_quads = emit(&mut g, &c_false);
    assert_valid_quads(&static_quads, outer, scr);

    let mut out_true = Vec::new();
    let mut saw_changed = false;
    for _ in 0..32 {
        out_true = emit(&mut g, &c_true);
        if out_true != static_quads {
            saw_changed = true;
            break;
        }
        advance(&mut g, &c_true, REFERENCE_QUANTUM_MS);
    }
    assert!(saw_changed, "enabled sway must change mature vine quads");

    let non_bottom_true: Vec<_> = out_true
        .iter()
        .filter(|q| q.rect.min.y < outer.max.y)
        .cloned()
        .collect();
    let non_bottom_static: Vec<_> = static_quads
        .iter()
        .filter(|q| q.rect.min.y < outer.max.y)
        .cloned()
        .collect();
    assert_eq!(non_bottom_true, non_bottom_static);

    let tb = bottom_quads(&out_true, outer);
    let sb = bottom_quads(&static_quads, outer);
    assert_eq!(tb.len(), sb.len());
    let mut shifted = false;
    for (t, s) in tb.iter().zip(sb.iter()) {
        assert_eq!(t.rect.min.y, s.rect.min.y);
        assert_eq!(t.rect.dx(), s.rect.dx());
        assert_eq!(t.rect.dy(), s.rect.dy());
        assert_eq!(t.color, s.color);
        let dx = t.rect.min.x - s.rect.min.x;
        assert!(dx.abs() <= 1);
        if dx != 0 {
            shifted = true;
        }
    }
    assert!(shifted);

    // The sway clock advances with dt after maturity, changing later output.
    let before = emit(&mut g, &c_true);
    let mut later_changed = false;
    for _ in 0..8 {
        advance(&mut g, &c_true, REFERENCE_QUANTUM_MS);
        let after = emit(&mut g, &c_true);
        if after != before {
            later_changed = true;
            break;
        }
    }
    assert!(later_changed);
    assert_eq!(emit(&mut g, &c_false), static_quads);
}

#[test]
fn manager_static_maturity_removes_deadlines_and_sway_toggle_is_clean() {
    let scr = screen();
    let outer = owner();
    let base = 2_000_000u64;
    let mut cfg = moss_config(false);
    cfg.growth_tick_ms = 2000;
    let mut mgr = RioOrnamentManager::with_config(cfg.clone());
    let snaps = [OrnamentWindowSnapshot {
        id: 7,
        outer,
        z_position: 0,
        label: "plain",
        interacting: false,
    }];
    mgr.reconcile(&snaps, scr, base);
    let mut now = base;
    let mut matured_now = base;
    let mut mature_quads = Vec::new();
    for _ in 0..300 {
        let Some(deadline) = mgr.next_deadline() else {
            break;
        };
        now = deadline.max(now);
        mgr.tick(now, scr);
        if mgr.next_deadline().is_none() {
            matured_now = now;
            mature_quads = mgr.quads_for_window(7).to_vec();
            break;
        }
    }
    assert!(!mature_quads.is_empty(), "moss must mature and emit art");
    assert_valid_quads(&mature_quads, outer, scr);
    assert_eq!(mgr.next_deadline(), None);
    let rev = mgr.visual_revision();
    let update = mgr.tick(matured_now + 100_000, scr);
    assert!(!update.visual_changed);
    assert_eq!(mgr.visual_revision(), rev);
    assert_eq!(mgr.quads_for_window(7), mature_quads.as_slice());
    assert_eq!(mgr.next_deadline(), None);

    let mut sway_cfg = cfg.clone();
    sway_cfg.vine_sway = true;
    mgr.configure(&sway_cfg, matured_now);
    assert_eq!(mgr.next_deadline(), Some(matured_now + 2000));
    let rev_sway = mgr.visual_revision();
    let sway_quads = mgr.quads_for_window(7).to_vec();
    assert_valid_quads(&sway_quads, outer, scr);
    let deadline = mgr.next_deadline().unwrap();
    let update = mgr.tick(deadline, scr);
    assert_eq!(mgr.next_deadline(), Some(deadline + 2000));
    if update.visual_changed {
        assert_eq!(mgr.visual_revision(), rev_sway + 1);
    } else {
        assert_eq!(mgr.visual_revision(), rev_sway);
    }
    assert_valid_quads(mgr.quads_for_window(7), outer, scr);

    let mut off_cfg = cfg.clone();
    off_cfg.vine_sway = false;
    mgr.configure(&off_cfg, deadline + 2000);
    assert_eq!(mgr.next_deadline(), None);
    assert_eq!(mgr.quads_for_window(7), mature_quads.as_slice());
    let rev_off = mgr.visual_revision();
    let update = mgr.tick(deadline + 100_000, scr);
    assert!(!update.visual_changed);
    assert_eq!(mgr.visual_revision(), rev_off);
    assert_eq!(mgr.next_deadline(), None);
}

#[test]
fn emitted_geometry_is_exterior_and_clipped_across_stages_edges_and_sway() {
    let full = screen();
    let cases = [
        (owner(), full),
        (rect(-20, -15, 80, 70), full),
        (rect(560, 400, 660, 500), full),
        (rect(-30, -25, 120, 100), full),
        (rect(700, 560, 860, 700), full),
        (rect(10, 10, 140, 110), rect(10, 10, 140, 110)),
    ];
    for (case_idx, (outer, scr)) in cases.iter().copied().enumerate() {
        let c_false = ctx(7, outer, scr, false);
        let c_true = ctx(7, outer, scr, true);
        let mut g = MossTheme::new(&c_false).unwrap();
        let expect_empty = outer == scr
            || outer.min.x >= scr.max.x
            || outer.min.y >= scr.max.y
            || outer.max.x <= scr.min.x
            || outer.max.y <= scr.min.y;
        let mut q = 0u32;
        for target in [0u32, 1, 15, 16, 80] {
            if target > q {
                advance_quanta(&mut g, &c_false, target - q);
                q = target;
            }
            let out = emit(&mut g, &c_false);
            assert_valid_quads(&out, outer, scr);
            if expect_empty {
                assert!(out.is_empty(), "case {case_idx} should be fully clipped");
            }
        }
        let mut guard = 0u32;
        while !g.is_mature() && guard < 5000 {
            advance(&mut g, &c_false, REFERENCE_QUANTUM_MS);
            guard += 1;
        }
        assert!(g.is_mature(), "case {case_idx} did not mature in time");
        let out = emit(&mut g, &c_false);
        assert_valid_quads(&out, outer, scr);
        if expect_empty {
            assert!(out.is_empty());
        }
        for _ in 0..5 {
            advance(&mut g, &c_true, REFERENCE_QUANTUM_MS);
            let swayed = emit(&mut g, &c_true);
            assert_valid_quads(&swayed, outer, scr);
            if expect_empty {
                assert!(swayed.is_empty());
            }
        }
    }
}

#[test]
fn resource_bounds_are_checked_before_allocation_and_accounted() {
    let big_screen = rect(0, 0, 20_000, 10_000);
    let c_exact = ctx(7, rect(0, 10, 16_380, 12), big_screen, false);
    let req = MossTheme::resource_request(&c_exact).unwrap();
    assert_eq!(req.grid_bytes, 0);
    assert!(req.bytes >= core::mem::size_of::<MossTheme>());
    assert!(req.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);
    let g = MossTheme::new(&c_exact).unwrap();
    assert_alloc_bounded(&g, req.bytes);

    let c_h = ctx(7, rect(0, 0, 100, 8_142), big_screen, false);
    let req_h = MossTheme::resource_request(&c_h).unwrap();
    assert!(req_h.bytes <= MAX_GENERATOR_BYTES_PER_WINDOW);
    let gh = MossTheme::new(&c_h).unwrap();
    assert_alloc_bounded(&gh, req_h.bytes);

    for outer in [
        rect(0, 10, 16_381, 12),
        rect(0, 0, 100, 8_143),
        rect(0, 0, 100_000, 100_000),
    ] {
        let c = ctx(7, outer, big_screen, false);
        assert_eq!(
            MossTheme::resource_request(&c),
            Err(OrnamentOverflow::CollectionBudget)
        );
        assert_eq!(
            MossTheme::new(&c).err(),
            Some(OrnamentOverflow::CollectionBudget)
        );
    }

    for outer in [
        rect(10, 10, 10, 20),
        rect(10, 10, 20, 10),
        rect(20, 10, 10, 20),
        rect(10, 20, 20, 10),
        rect(i32::MIN, i32::MIN, i32::MAX, i32::MAX),
    ] {
        let c = ctx(7, outer, big_screen, false);
        assert_eq!(
            MossTheme::resource_request(&c),
            Err(OrnamentOverflow::CollectionBudget)
        );
        assert_eq!(
            MossTheme::new(&c).err(),
            Some(OrnamentOverflow::CollectionBudget)
        );
    }

    // Valid tiny geometry at extreme coordinates must stay safe and clipped.
    let edge = rect(i32::MAX - 8, i32::MAX - 8, i32::MAX, i32::MAX);
    let c_edge = ctx(7, edge, screen(), false);
    let req_edge = MossTheme::resource_request(&c_edge).unwrap();
    let mut g_edge = MossTheme::new(&c_edge).unwrap();
    assert_alloc_bounded(&g_edge, req_edge.bytes);
    assert!(emit(&mut g_edge, &c_edge).is_empty());

    for outer in [owner(), rect(120, 100, 136, 180), rect(10, 10, 110, 90)] {
        let c = ctx(7, outer, screen(), false);
        let req = MossTheme::resource_request(&c).unwrap();
        assert_alloc_bounded(&MossTheme::new(&c).unwrap(), req.bytes);
        let other_id = ctx(99, outer, screen(), false);
        assert_eq!(MossTheme::resource_request(&other_id).unwrap(), req);
    }
}

fn assert_alloc_bounded(g: &MossTheme, request_bytes: usize) {
    assert!(g.allocated_bytes() >= core::mem::size_of::<MossTheme>());
    assert!(g.allocated_bytes() <= request_bytes);
    assert_eq!(g.grid_bytes(), 0);
}

#[test]
fn seed_differs_by_window_id_and_rect() {
    let scr = screen();
    let id7 = initial_quads(7, owner(), scr);
    let id7_again = initial_quads(7, owner(), scr);
    let id8 = initial_quads(8, owner(), scr);
    assert_eq!(id7, id7_again);
    assert_ne!(id7, id8);
    assert_valid_quads(&id7, owner(), scr);

    let shifted = rect(200, 150, 460, 350);
    let shifted_quads = initial_quads(7, shifted, scr);
    assert_valid_quads(&shifted_quads, shifted, scr);
    let relative = |quads: &[OrnamentQuad], outer: Rectangle| -> Vec<i32> {
        let mut xs: Vec<i32> = quads
            .iter()
            .filter(|q| q.rect.max.y <= outer.min.y && is_moss_color(q.color))
            .flat_map(|q| q.rect.min.x..q.rect.max.x)
            .map(|x| x - outer.min.x)
            .collect();
        xs.sort_unstable();
        xs
    };
    assert_ne_seed_offsets(
        &relative(&id7, owner()),
        &relative(&shifted_quads, shifted),
    );
}

fn assert_ne_seed_offsets(a: &[i32], b: &[i32]) {
    assert!(!a.is_empty() && !b.is_empty());
    assert_ne!(a, b);
}
