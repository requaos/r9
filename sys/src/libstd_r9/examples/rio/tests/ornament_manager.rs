//! Core manager contract tests: lifecycle, dwell/growth/maturity deadlines,
//! revisions, pillar ledge revalidation, config changes, resource admission,
//! diagnostics, and deterministic replay.

use r9_desktop_config::{OrnamentTheme, Ornaments, PillarFade, PillarLedges};
use r9_draw::geom::Rectangle;
use rio::ornament::*;
use rio::window::WinId;

fn screen() -> Rectangle {
    Rectangle::from_coords(0, 0, 640, 480)
}

fn win(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
    Rectangle::from_coords(x0, y0, x1, y1)
}

fn owner() -> Rectangle {
    win(120, 100, 380, 300)
}

fn cfg(theme: OrnamentTheme) -> Ornaments {
    Ornaments {
        enable: true,
        dwell_delay_ms: 1000,
        growth_tick_ms: 125,
        default_theme: theme,
        pillar_ledges: PillarLedges::Windows,
        pillar_fade: PillarFade::BayerDither,
        vine_sway: false,
    }
}

fn snap<'a>(
    id: WinId,
    outer: Rectangle,
    z: u32,
    label: &'a str,
    interacting: bool,
) -> OrnamentWindowSnapshot<'a> {
    OrnamentWindowSnapshot {
        id,
        outer,
        z_position: z,
        label,
        interacting,
    }
}

fn one<'a>(
    id: WinId,
    outer: Rectangle,
    label: &'a str,
    interacting: bool,
) -> [OrnamentWindowSnapshot<'a>; 1] {
    [snap(id, outer, 0, label, interacting)]
}

fn set_one(
    manager: &mut RioOrnamentManager,
    now: u64,
    id: WinId,
    outer: Rectangle,
    label: &str,
    interacting: bool,
) -> OrnamentUpdate {
    manager.reconcile(&one(id, outer, label, interacting), screen(), now)
}

fn assert_valid_quads(quads: &[OrnamentQuad], owner: Rectangle, screen: Rectangle) {
    let owner = owner.canonical();
    let screen = screen.canonical();
    assert!(quads.len() <= MAX_QUADS_PER_WINDOW);
    for q in quads {
        assert!(!q.rect.is_empty());
        assert!(
            q.rect.intersect(owner).is_none(),
            "quad {:?} intrudes into owner {:?}",
            q.rect,
            owner
        );
        assert!(screen.contains_rect(q.rect));
    }
}

fn assert_caps(stats: OrnamentResourceStats) {
    assert!(stats.windows <= MAX_ORNAMENTED_WINDOWS);
    assert!(stats.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert!(stats.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
    assert!(stats.quads <= MAX_QUADS_TOTAL);
}

fn grow_until_no_deadline(
    manager: &mut RioOrnamentManager,
    mut now: u64,
    screen: Rectangle,
    max_ticks: usize,
) -> u64 {
    for _ in 0..max_ticks {
        let Some(deadline) = manager.next_deadline() else {
            return now;
        };
        now = deadline.max(now);
        manager.tick(now, screen);
        if manager.next_deadline().is_none() {
            return now;
        }
    }
    panic!("ornaments did not mature within {max_ticks} ticks");
}

#[test]
fn disabled_defaults_have_no_entries_deadlines_or_art() {
    let mut manager = RioOrnamentManager::new();
    assert!(!manager.config().enable);
    assert_eq!(manager.resource_stats(), OrnamentResourceStats::default());
    assert_eq!(manager.next_deadline(), None);
    assert_eq!(manager.quads_for_window(1), &[]);
    assert_eq!(manager.visual_revision(), 0);

    let update = manager.reconcile(&one(1, owner(), "plain", false), screen(), 5_000);
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(manager.resource_stats(), OrnamentResourceStats::default());
    assert_eq!(manager.next_deadline(), None);
    assert_eq!(manager.visual_revision(), 0);
    assert_eq!(manager.take_diagnostics(), Vec::new());

    let update = manager.tick(9_000, screen());
    assert_eq!(update, OrnamentUpdate::default());
    assert_eq!(manager.resource_stats(), OrnamentResourceStats::default());
    assert_eq!(manager.next_deadline(), None);
    assert_eq!(manager.visual_revision(), 0);
}

#[test]
fn dwell_boundary_creates_generator_at_elapsed_zero_without_artificial_tick() {
    let mut manager = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    let base = 5_000u64;
    let update = set_one(&mut manager, base, 7, owner(), "plain", false);
    assert!(!update.visual_changed);
    assert!(update.scheduling_bounds.is_none());
    assert_eq!(manager.resource_stats().windows, 1);
    assert_caps(manager.resource_stats());
    assert!(manager.resource_stats().bytes >= ENTRY_OVERHEAD_BYTES + QUAD_CACHE_RESERVE_BYTES);
    assert_eq!(manager.quads_for_window(7), &[]);
    assert_eq!(manager.visual_revision(), 0);
    assert_eq!(manager.next_deadline(), Some(base + 1000));

    // One millisecond before dwell expiry: no art, no deadline movement.
    let update = manager.tick(base + 999, screen());
    assert!(!update.visual_changed);
    assert!(update.scheduling_bounds.is_none());
    assert_eq!(manager.visual_revision(), 0);
    assert!(manager.quads_for_window(7).is_empty());
    assert_eq!(manager.next_deadline(), Some(base + 1000));

    // Dwell expiry creates the generator at elapsed 0.
    let update = manager.tick(base + 1000, screen());
    assert!(update.visual_changed);
    assert!(update.scheduling_bounds.is_some());
    assert!(screen().contains_rect(update.scheduling_bounds.unwrap()));
    assert_eq!(manager.visual_revision(), 1);
    let quads = manager.quads_for_window(7);
    assert!(!quads.is_empty());
    assert_valid_quads(quads, owner(), screen());
    assert_eq!(manager.resource_stats().windows, 1);
    assert_caps(manager.resource_stats());
    // No artificial growth tick: first growth deadline is one full cadence away.
    assert_eq!(manager.next_deadline(), Some(base + 1000 + 125));

    // Repeated tick at the same timestamp does not double-advance.
    let update = manager.tick(base + 1000, screen());
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), 1);
    assert_eq!(manager.next_deadline(), Some(base + 1000 + 125));

    // Before growth cadence: no change.
    let update = manager.tick(base + 1000 + 124, screen());
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), 1);
    assert_eq!(manager.next_deadline(), Some(base + 1125));

    // At growth cadence the generator advances once.
    let _ = manager.tick(base + 1125, screen());
    let deadline = manager.next_deadline();
    assert!(deadline.is_none() || deadline == Some(base + 1125 + 125));
    let rev = manager.visual_revision();
    let update = manager.tick(base + 1125, screen());
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev);
}

#[test]
fn deterministic_replay_produces_identical_quads_revisions_stats_and_deadlines() {
    fn run() -> (
        u64,
        Vec<OrnamentQuad>,
        Vec<OrnamentQuad>,
        OrnamentResourceStats,
        Option<u64>,
        Vec<OrnamentDiagnostic>,
    ) {
        let mut manager = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
        let base = 20_000u64;
        let windows = [
            snap(1, win(100, 80, 300, 220), 0, "plain-a", false),
            snap(2, win(320, 180, 520, 340), 1, "plain-b", false),
        ];
        manager.reconcile(&windows, screen(), base);
        let mut now = base;
        for _ in 0..40 {
            now += 125;
            manager.tick(now, screen());
        }
        manager.reconcile(&windows, screen(), now);
        (
            manager.visual_revision(),
            manager.quads_for_window(1).to_vec(),
            manager.quads_for_window(2).to_vec(),
            manager.resource_stats(),
            manager.next_deadline(),
            manager.take_diagnostics(),
        )
    }
    let a = run();
    let b = run();
    assert_eq!(a, b);
    assert!(a.0 > 0);
    assert!(!a.1.is_empty());
    assert!(!a.2.is_empty());
}

#[test]
fn lifecycle_add_move_resize_remove_hide_and_empty_geometry() {
    let mut manager = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    let base = 50_000u64;

    // Add.
    let update = set_one(&mut manager, base, 3, owner(), "plain", false);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), 0);
    assert_eq!(manager.next_deadline(), Some(base + 1000));

    let update = manager.tick(base + 1000, screen());
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), 1);
    let old_quads = manager.quads_for_window(3).to_vec();
    assert!(!old_quads.is_empty());
    let old_bounds = quads_bounds(&old_quads, screen()).unwrap();
    assert_eq!(update.scheduling_bounds, Some(old_bounds));

    // Identical reconcile: no revision change, state preserved.
    let rev = manager.visual_revision();
    let update = set_one(&mut manager, base + 1000, 3, owner(), "plain", false);
    assert!(!update.visual_changed);
    assert!(update.scheduling_bounds.is_none());
    assert_eq!(manager.visual_revision(), rev);
    assert_eq!(manager.quads_for_window(3), old_quads.as_slice());
    assert_eq!(manager.next_deadline(), Some(base + 1125));

    // Move: sheds old art and starts a fresh dwell.
    let moved = win(150, 120, 410, 320);
    let update = set_one(&mut manager, base + 1200, 3, moved, "plain", false);
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 1);
    assert!(manager.quads_for_window(3).is_empty());
    let bounds = update.scheduling_bounds.unwrap();
    assert!(screen().contains_rect(bounds));
    assert!(bounds.contains_rect(old_bounds));
    assert_eq!(manager.resource_stats().windows, 1);
    assert_eq!(manager.next_deadline(), Some(base + 1200 + 1000));
    assert!(!manager.tick(base + 2199, screen()).visual_changed);
    assert!(manager.quads_for_window(3).is_empty());
    let update = manager.tick(base + 2200, screen());
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 2);
    assert!(!manager.quads_for_window(3).is_empty());
    assert_valid_quads(manager.quads_for_window(3), moved, screen());

    // Resize: same shedding and fresh dwell.
    let resized = win(150, 120, 450, 360);
    let update = set_one(&mut manager, base + 2300, 3, resized, "plain", false);
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 3);
    assert!(manager.quads_for_window(3).is_empty());
    assert_eq!(manager.next_deadline(), Some(base + 3300));
    let update = manager.tick(base + 3300, screen());
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 4);
    let resized_quads = manager.quads_for_window(3).to_vec();
    assert_valid_quads(&resized_quads, resized, screen());

    // Omission = hide/close/off-workspace: all state and deadlines removed.
    let update = manager.reconcile(&[], screen(), base + 3400);
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 5);
    assert!(update.scheduling_bounds.is_some());
    assert!(manager.quads_for_window(3).is_empty());
    assert_eq!(manager.next_deadline(), None);
    let stats = manager.resource_stats();
    assert_eq!(stats.windows, 0);
    assert_eq!(stats.bytes, 0);
    assert_eq!(stats.grid_bytes, 0);
    assert_eq!(stats.quads, 0);
    assert_caps(stats);

    // Re-entry starts a fresh dwell, not old art.
    let update = set_one(&mut manager, base + 3500, 3, resized, "plain", false);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 5);
    assert!(manager.quads_for_window(3).is_empty());
    assert_eq!(manager.next_deadline(), Some(base + 4500));
    assert_eq!(manager.resource_stats().windows, 1);

    // Empty outer geometry is rejected without panic and removes old state.
    let update = set_one(&mut manager, base + 4600, 3, win(50, 50, 50, 50), "plain", false);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 5);
    assert_eq!(manager.next_deadline(), None);
    assert_eq!(manager.resource_stats().windows, 0);
    let diags = manager.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert!(diags
        .iter()
        .any(|d| d.code == OrnamentDiagnosticCode::InvalidGeometry && d.window_id == Some(3)));
}

#[test]
fn interacting_sweep_sheds_art_releases_resources_and_resets_dwell() {
    let mut manager = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    let base = 60_000u64;
    set_one(&mut manager, base, 9, owner(), "plain", false);
    let update = manager.tick(base + 1000, screen());
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), 1);
    let quads = manager.quads_for_window(9).to_vec();
    assert!(!quads.is_empty());
    let old_bounds = quads_bounds(&quads, screen()).unwrap();
    assert_eq!(manager.resource_stats().windows, 1);

    // Interacting starts Sweeping: art shed, reservation released, no deadline.
    let update = set_one(&mut manager, base + 1100, 9, owner(), "plain", true);
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), 2);
    assert!(manager.quads_for_window(9).is_empty());
    assert!(update.scheduling_bounds.unwrap().contains_rect(old_bounds));
    let stats = manager.resource_stats();
    assert_eq!(stats.windows, 0);
    assert_eq!(stats.bytes, 0);
    assert_eq!(stats.quads, 0);
    assert_eq!(manager.next_deadline(), None);

    // Ticking while swept far in the future does nothing, ever.
    let update = manager.tick(base + 100_000, screen());
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), 2);
    assert!(manager.quads_for_window(9).is_empty());
    assert_eq!(manager.next_deadline(), None);
    let update = set_one(&mut manager, base + 100_000, 9, owner(), "plain", true);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), 2);

    // Geometry change during sweep updates stored outer without art/deadline.
    let moved = win(150, 120, 410, 320);
    let update = set_one(&mut manager, base + 100_001, 9, moved, "plain", true);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), 2);
    assert_eq!(manager.next_deadline(), None);

    // Releasing interaction starts a fresh Dormant dwell at now.
    let release = base + 100_100;
    let update = set_one(&mut manager, release, 9, moved, "plain", false);
    assert!(!update.visual_changed);
    assert!(update.scheduling_bounds.is_none());
    assert_eq!(manager.visual_revision(), 2);
    assert_eq!(manager.resource_stats().windows, 1);
    assert_eq!(manager.next_deadline(), Some(release + 1000));
    assert!(manager.quads_for_window(9).is_empty());

    let update = manager.tick(release + 999, screen());
    assert!(!update.visual_changed);
    assert!(manager.quads_for_window(9).is_empty());
    let update = manager.tick(release + 1000, screen());
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), 3);
    assert!(!manager.quads_for_window(9).is_empty());
    assert_valid_quads(manager.quads_for_window(9), moved, screen());

    // Sweeping while Dormant (no art yet) also releases acceptance with no revision.
    let mut idle = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    set_one(&mut idle, base, 10, owner(), "plain", false);
    assert_eq!(idle.resource_stats().windows, 1);
    let rev = idle.visual_revision();
    let update = set_one(&mut idle, base + 10, 10, owner(), "plain", true);
    assert!(!update.visual_changed);
    assert_eq!(idle.visual_revision(), rev);
    assert_eq!(idle.resource_stats().windows, 0);
    assert_eq!(idle.next_deadline(), None);
    let update = set_one(&mut idle, base + 20, 10, owner(), "plain", false);
    assert!(!update.visual_changed);
    assert_eq!(idle.visual_revision(), rev);
    assert_eq!(idle.next_deadline(), Some(base + 1020));
}

#[test]
fn label_resolved_theme_change_resets_but_same_resolved_theme_preserves() {
    let mut config = cfg(OrnamentTheme::ByLabel);
    config.dwell_delay_ms = 0;
    let mut manager = RioOrnamentManager::with_config(config);
    let base = 70_000u64;

    // "plain" resolves to Moss; dwell 0 generates immediately on tick.
    let _ = set_one(&mut manager, base, 5, owner(), "plain", false);
    let update = manager.tick(base, screen());
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), 1);
    let quads = manager.quads_for_window(5).to_vec();
    assert!(!quads.is_empty());
    assert_eq!(manager.next_deadline(), Some(base + 125));

    // Label change with the same resolved theme preserves everything.
    let update = set_one(&mut manager, base + 10, 5, owner(), "garden", false);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), 1);
    assert_eq!(manager.quads_for_window(5), quads.as_slice());
    assert_eq!(manager.next_deadline(), Some(base + 125));

    let _ = manager.tick(base + 125, screen());
    let rev_after_growth = manager.visual_revision();

    // Label-driven theme change: sheds old art, fresh dwell under new theme.
    let update = set_one(&mut manager, base + 130, 5, owner(), "acme", false);
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev_after_growth + 1);
    assert!(manager.quads_for_window(5).is_empty());
    assert_eq!(manager.next_deadline(), Some(base + 130));
    assert_eq!(manager.resource_stats().windows, 1);
    assert_caps(manager.resource_stats());
    // New theme (Serifs) generates non-empty valid art at its dwell expiry.
    let update = manager.tick(base + 130, screen());
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev_after_growth + 2);
    assert!(!manager.quads_for_window(5).is_empty());
    assert_valid_quads(manager.quads_for_window(5), owner(), screen());

    // Resolve precedence and case sensitivity.
    assert_eq!(
        RioOrnamentManager::resolve_theme(OrnamentTheme::ByLabel, "acme"),
        OrnamentTheme::Serifs
    );
    assert_eq!(
        resolve_theme(OrnamentTheme::ByLabel, "my-sam"),
        OrnamentTheme::Serifs
    );
    for label in ["stats", "winwatch", "win-faces"] {
        assert_eq!(
            resolve_theme(OrnamentTheme::ByLabel, label),
            OrnamentTheme::Pillars
        );
    }
    for label in ["page", "proof"] {
        assert_eq!(
            resolve_theme(OrnamentTheme::ByLabel, label),
            OrnamentTheme::Filigree
        );
    }
    for label in ["PAGE", "Acme", "misc"] {
        assert_eq!(
            resolve_theme(OrnamentTheme::ByLabel, label),
            OrnamentTheme::Moss
        );
    }
    for theme in [
        OrnamentTheme::Moss,
        OrnamentTheme::Pillars,
        OrnamentTheme::Serifs,
        OrnamentTheme::Filigree,
    ] {
        assert_eq!(resolve_theme(theme, "acme"), theme);
    }
    assert_eq!(
        <MossTheme as ThemeGenerator>::resolve_theme(OrnamentTheme::ByLabel, "stats"),
        OrnamentTheme::Pillars
    );
}

#[test]
fn neutral_restack_preserves_generator_progress_quads_revision_and_deadlines() {
    let mut manager = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    let base = 80_000u64;
    let a = owner();
    let b = win(420, 120, 600, 300);
    let list1 = [
        snap(1, a, 0, "plain", false),
        snap(2, b, 1, "plain", false),
    ];
    manager.reconcile(&list1, screen(), base);
    let _ = manager.tick(base + 500, screen());
    let _ = manager.tick(base + 1000, screen()); // dwell 1000: art at base+1000
    let _ = manager.tick(base + 1125, screen());
    let rev = manager.visual_revision();
    let qa = manager.quads_for_window(1).to_vec();
    let qb = manager.quads_for_window(2).to_vec();
    let deadline = manager.next_deadline();
    assert!(!qa.is_empty() && !qb.is_empty());
    assert!(deadline.is_some());
    let stats = manager.resource_stats();

    let list2 = [
        snap(2, b, 0, "plain", false),
        snap(1, a, 1, "plain", false),
    ];
    let update = manager.reconcile(&list2, screen(), base + 1125);
    assert!(!update.visual_changed);
    assert!(update.scheduling_bounds.is_none());
    assert_eq!(manager.visual_revision(), rev);
    assert_eq!(manager.quads_for_window(1), qa.as_slice());
    assert_eq!(manager.quads_for_window(2), qb.as_slice());
    assert_eq!(manager.next_deadline(), deadline);
    assert_eq!(manager.resource_stats(), stats);
}

#[test]
fn pillar_ledges_revalidate_upper_pillars_with_reset_timestamp_now() {
    let mut config = cfg(OrnamentTheme::Pillars);
    config.dwell_delay_ms = 0;
    config.growth_tick_ms = 2000;
    let mut manager = RioOrnamentManager::with_config(config);
    let base = 90_000u64;
    let scr = Rectangle::from_coords(0, 0, 800, 600);
    let upper = win(120, 60, 380, 200);
    // Real Pillars uses ~190px column spacing: width 12200 needs 65 columns,
    // exceeding the 64-column cap. It is resource-shed (no art/timer) but
    // remains a visible stationary physical ledge below the upper window.
    let lower = win(20, 320, 12220, 400);

    manager.reconcile(
        &[
            snap(1, lower, 0, "plain", false),
            snap(2, upper, 1, "plain", false),
        ],
        scr,
        base,
    );
    let stats = manager.resource_stats();
    assert_eq!(stats.windows, 1);
    assert!(stats.shed >= 1);
    assert_caps(stats);
    assert!(manager.quads_for_window(1).is_empty());
    assert_eq!(manager.next_deadline(), Some(base));

    let now = grow_until_no_deadline(&mut manager, base, scr, 50);
    assert_eq!(manager.next_deadline(), None);
    assert!(manager.quads_for_window(1).is_empty());
    assert!(!manager.quads_for_window(2).is_empty());
    assert_valid_quads(manager.quads_for_window(2), upper, scr);
    let rev_mature = manager.visual_revision();
    let upper_quads = manager.quads_for_window(2).to_vec();
    let upper_bounds = quads_bounds(&upper_quads, scr).unwrap();
    let _ = manager.take_diagnostics();

    // Lower x-only move: landing geometry unchanged => upper sync returns false,
    // so no visual change, revision, deadline, or timestamp reset.
    let lower_x = win(40, 320, 12240, 400);
    let now_x = now + 1000;
    let update = manager.reconcile(
        &[
            snap(1, lower_x, 0, "plain", false),
            snap(2, upper, 1, "plain", false),
        ],
        scr,
        now_x,
    );
    assert!(!update.visual_changed);
    assert!(update.scheduling_bounds.is_none());
    assert_eq!(manager.visual_revision(), rev_mature);
    assert_eq!(manager.quads_for_window(2), upper_quads.as_slice());
    assert_eq!(manager.next_deadline(), None);

    // Lower y move changes the landing geometry: regenerate immediately,
    // Mature -> Growing anchored at now (never 0).
    let lower_y = win(40, 290, 12240, 400);
    let now_y = now_x + 1000;
    let update = manager.reconcile(
        &[
            snap(1, lower_y, 0, "plain", false),
            snap(2, upper, 1, "plain", false),
        ],
        scr,
        now_y,
    );
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev_mature + 1);
    assert!(update.scheduling_bounds.unwrap().contains_rect(upper_bounds));
    assert_ne!(manager.quads_for_window(2), upper_quads.as_slice());
    assert!(!manager.quads_for_window(2).is_empty());
    assert_valid_quads(manager.quads_for_window(2), upper, scr);
    assert_eq!(manager.next_deadline(), Some(now_y + 2000));
    let now_grown = grow_until_no_deadline(&mut manager, now_y, scr, 50);
    assert_eq!(manager.next_deadline(), None);
    let quads_after_growth = manager.quads_for_window(2).to_vec();
    let rev_after_growth = manager.visual_revision();

    // Hiding/closing the lower window removes its pillar influence too.
    let now_hide = now_grown + 1000;
    let update = manager.reconcile(&[snap(2, upper, 0, "plain", false)], scr, now_hide);
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev_after_growth + 1);
    assert_ne!(manager.quads_for_window(2), quads_after_growth.as_slice());
    assert!(manager.quads_for_window(1).is_empty());
    assert_eq!(manager.resource_stats().windows, 1);
    assert_eq!(manager.next_deadline(), Some(now_hide + 2000));
    let now_hidden_mature = grow_until_no_deadline(&mut manager, now_hide, scr, 50);
    assert_eq!(manager.next_deadline(), None);

    // Re-adding the lower window influences the upper pillar again.
    let now_readd = now_hidden_mature + 1000;
    let update = manager.reconcile(
        &[
            snap(1, lower_y, 0, "plain", false),
            snap(2, upper, 1, "plain", false),
        ],
        scr,
        now_readd,
    );
    assert!(update.visual_changed);
    assert_eq!(manager.next_deadline(), Some(now_readd + 2000));
    let now_readd_mature = grow_until_no_deadline(&mut manager, now_readd, scr, 50);
    assert_eq!(manager.next_deadline(), None);
    let rev_before = manager.visual_revision();
    let upper_before = manager.quads_for_window(2).to_vec();

    // A sweeping (interacting) lower window is not a stationary ledge.
    let now_sweep = now_readd_mature + 1000;
    let update = manager.reconcile(
        &[
            snap(1, lower_y, 0, "plain", true),
            snap(2, upper, 1, "plain", false),
        ],
        scr,
        now_sweep,
    );
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev_before + 1);
    assert_ne!(manager.quads_for_window(2), upper_before.as_slice());
    assert_eq!(manager.next_deadline(), Some(now_sweep + 2000));
}

#[test]
fn pillar_screen_bottom_ignores_lower_ledges_and_tracks_screen_changes() {
    let mut config = cfg(OrnamentTheme::ByLabel);
    config.dwell_delay_ms = 0;
    config.growth_tick_ms = 2000;
    config.pillar_fade = PillarFade::SmoothAlpha;
    config.pillar_ledges = PillarLedges::ScreenBottom;
    let mut manager = RioOrnamentManager::with_config(config);
    let base = 110_000u64;
    let scr = Rectangle::from_coords(0, 0, 800, 600);
    let upper = win(120, 60, 380, 200);
    // "stats" resolves Pillars. "proof" resolves Filigree; the oversized lower
    // window is rejected by the checked occupancy-grid cap, leaving it
    // stationary with no art/timer.
    let lower = win(20, 320, 3020, 2320);
    manager.reconcile(
        &[
            snap(1, lower, 0, "proof", false),
            snap(2, upper, 1, "stats", false),
        ],
        scr,
        base,
    );
    let stats = manager.resource_stats();
    assert_eq!(stats.windows, 1);
    assert_caps(stats);
    assert!(manager.quads_for_window(1).is_empty());
    let _ = manager.take_diagnostics();

    let now = grow_until_no_deadline(&mut manager, base, scr, 50);
    assert_eq!(manager.next_deadline(), None);
    let rev = manager.visual_revision();
    let upper_quads = manager.quads_for_window(2).to_vec();
    assert!(!upper_quads.is_empty());
    assert_valid_quads(&upper_quads, upper, scr);

    // Moving the lower window does not change screen-bottom landing: sync is a
    // no-op and no revision/deadline changes occur.
    let moved = win(40, 290, 3040, 2320);
    let now_move = now + 1000;
    let update = manager.reconcile(
        &[
            snap(1, moved, 0, "proof", false),
            snap(2, upper, 1, "stats", false),
        ],
        scr,
        now_move,
    );
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev);
    assert_eq!(manager.quads_for_window(2), upper_quads.as_slice());
    assert_eq!(manager.next_deadline(), None);
    assert!(manager.quads_for_window(1).is_empty());

    // Screen resize changes the screen-bottom target when ScreenBottom is set.
    let bigger = Rectangle::from_coords(0, 0, 800, 700);
    let now_resize = now_move + 1000;
    let update = manager.reconcile(
        &[
            snap(1, moved, 0, "proof", false),
            snap(2, upper, 1, "stats", false),
        ],
        bigger,
        now_resize,
    );
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 1);
    assert_ne!(manager.quads_for_window(2), upper_quads.as_slice());
    assert!(!manager.quads_for_window(2).is_empty());
    assert_valid_quads(manager.quads_for_window(2), upper, bigger);
    assert_eq!(manager.next_deadline(), Some(now_resize + 2000));
    assert_caps(manager.resource_stats());
    let now_mature = grow_until_no_deadline(&mut manager, now_resize, bigger, 50);
    assert_eq!(manager.next_deadline(), None);
    assert_valid_quads(manager.quads_for_window(2), upper, bigger);

    // In ScreenBottom mode, hiding the lower window does not change the landing.
    let rev_after = manager.visual_revision();
    let upper_after = manager.quads_for_window(2).to_vec();
    let now_hide = now_mature + 1000;
    let update = manager.reconcile(&[snap(2, upper, 0, "stats", false)], bigger, now_hide);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev_after);
    assert_eq!(manager.quads_for_window(2), upper_after.as_slice());
    assert_eq!(manager.next_deadline(), None);
    assert_eq!(manager.resource_stats().windows, 1);
}

#[test]
fn mature_deadlines_and_sway_policy() {
    // Non-moss themes never contribute sway deadlines even with vine_sway true.
    for theme in [
        OrnamentTheme::Pillars,
        OrnamentTheme::Serifs,
        OrnamentTheme::Filigree,
    ] {
        let mut config = cfg(theme);
        config.dwell_delay_ms = 0;
        config.growth_tick_ms = 2000;
        config.vine_sway = true;
        let mut manager = RioOrnamentManager::with_config(config);
        let base = 120_000u64;
        manager.reconcile(&one(1, owner(), "plain", false), screen(), base);
        let matured_now =
            grow_until_no_deadline(&mut manager, base, screen(), 200);
        assert_eq!(manager.next_deadline(), None);
        let rev = manager.visual_revision();
        let quads = manager.quads_for_window(1).to_vec();
        assert!(!quads.is_empty());
        let update = manager.tick(matured_now + 10_000, screen());
        assert!(!update.visual_changed);
        assert_eq!(manager.visual_revision(), rev);
        assert_eq!(manager.next_deadline(), None);
        assert_eq!(manager.quads_for_window(1), quads.as_slice());
    }

    // Moss without sway matures to zero ornament-owned deadlines.
    let mut config = cfg(OrnamentTheme::Moss);
    config.dwell_delay_ms = 0;
    config.growth_tick_ms = 2000;
    let mut manager = RioOrnamentManager::with_config(config);
    let base = 130_000u64;
    manager.reconcile(&one(1, owner(), "plain", false), screen(), base);
    let matured_now = grow_until_no_deadline(&mut manager, base, screen(), 200);
    assert_eq!(manager.next_deadline(), None);
    let rev = manager.visual_revision();
    let update = manager.tick(matured_now + 100_000, screen());
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev);

    // Enabling vine_sway on mature moss refreshes quads and adds a periodic
    // deadline anchored at activation time; disabling removes it.
    let mut sway_cfg = cfg(OrnamentTheme::Moss);
    sway_cfg.dwell_delay_ms = 0;
    sway_cfg.growth_tick_ms = 2000;
    sway_cfg.vine_sway = true;
    manager.configure(&sway_cfg, matured_now);
    let sway_deadline = manager.next_deadline().expect("mature moss sway deadline");
    assert_eq!(sway_deadline, matured_now + 2000);
    let rev_sway = manager.visual_revision();
    // Advance one periodic sway step with a coarse cadence.
    let update = manager.tick(sway_deadline, screen());
    let next_deadline = manager.next_deadline().expect("periodic sway deadline");
    assert_eq!(next_deadline, sway_deadline + 2000);
    if update.visual_changed {
        assert_eq!(manager.visual_revision(), rev_sway + 1);
    } else {
        assert_eq!(manager.visual_revision(), rev_sway);
    }
    let mut quads_check = manager.quads_for_window(1).to_vec();
    assert_valid_quads(&quads_check, owner(), screen());

    // With a small cadence, quantized sway ticks that emit identical quads do
    // not increment revision.
    let mut fine = sway_cfg.clone();
    fine.growth_tick_ms = 10;
    manager.configure(&fine, next_deadline);
    let mut now = next_deadline;
    let mut quiet_ticks = 0usize;
    for _ in 0..5 {
        now += 10;
        let rev_before = manager.visual_revision();
        let update = manager.tick(now, screen());
        let rev_after = manager.visual_revision();
        if update.visual_changed {
            assert_eq!(rev_after, rev_before + 1);
        } else {
            assert_eq!(rev_after, rev_before);
            quiet_ticks += 1;
        }
        assert_eq!(manager.next_deadline(), Some(now + 10));
    }
    assert!(quiet_ticks >= 1, "quantized sway must have no-op ticks");
    quads_check = manager.quads_for_window(1).to_vec();
    assert_valid_quads(&quads_check, owner(), screen());

    // Disabling sway removes the periodic deadline without resetting progress.
    let mut off = fine.clone();
    off.vine_sway = false;
    manager.configure(&off, now);
    assert_eq!(manager.next_deadline(), None);
    let rev_off = manager.visual_revision();
    let update = manager.tick(now + 100_000, screen());
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev_off);
    assert_eq!(manager.next_deadline(), None);
}

#[test]
fn late_callbacks_are_bounded_single_step_and_do_not_spiral() {
    let mut config = cfg(OrnamentTheme::Moss);
    config.dwell_delay_ms = 0;
    config.growth_tick_ms = 125;
    let mut manager = RioOrnamentManager::with_config(config);
    let base = 140_000u64;
    manager.reconcile(&one(1, owner(), "plain", false), screen(), base);
    let _ = manager.tick(base, screen());
    let rev_before = manager.visual_revision();
    assert_eq!(manager.next_deadline(), Some(base + 125));

    let late = base + 1_000_000;
    let update = manager.tick(late, screen());
    let rev_after = manager.visual_revision();
    assert!(rev_after >= rev_before);
    assert!(rev_after <= rev_before + 1);
    assert_eq!(update.visual_changed, rev_after > rev_before);
    let deadline = manager.next_deadline();
    if let Some(d) = deadline {
        assert_eq_future_deadline(d, late, 125);
    } else {
        // Mature static: no ornament-owned wakeup remains.
        assert!(!manager.tick(late, screen()).visual_changed);
    }
    // Repeated tick at the same timestamp is a no-op; no backlog spiral.
    let rev_late = manager.visual_revision();
    let update = manager.tick(late, screen());
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev_late);
    assert_eq!(manager.next_deadline(), deadline);
}

fn assert_eq_future_deadline(deadline: u64, now: u64, growth_tick: u64) {
    assert_eq!(deadline, now + growth_tick);
    assert!(deadline > now);
}

#[test]
fn config_changes_disable_theme_pillar_cadence_and_sway() {
    // Disable clears art/revision/stats/deadlines; re-enable starts fresh dwell.
    let mut manager = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    let base = 150_000u64;
    set_one(&mut manager, base, 3, owner(), "plain", false);
    let _ = manager.tick(base + 1000, screen());
    assert_eq!(manager.visual_revision(), 1);
    assert!(!manager.quads_for_window(3).is_empty());
    let mut disabled = cfg(OrnamentTheme::Moss);
    disabled.enable = false;
    manager.configure(&disabled, base + 1100);
    assert_eq!(manager.visual_revision(), 2);
    assert_eq!(manager.resource_stats(), OrnamentResourceStats::default());
    assert_eq!(manager.next_deadline(), None);
    assert!(manager.quads_for_window(3).is_empty());
    let update = manager.tick(base + 500_000, screen());
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), 2);
    let update = set_one(&mut manager, base + 500_001, 3, owner(), "plain", false);
    assert!(!update.visual_changed);
    assert_eq!(manager.resource_stats(), OrnamentResourceStats::default());
    assert_eq!(manager.next_deadline(), None);

    // Re-enable: next reconcile starts Dormant at now.
    let enabled = cfg(OrnamentTheme::Moss);
    manager.configure(&enabled, base + 500_100);
    assert_eq!(manager.visual_revision(), 2);
    set_one(&mut manager, base + 500_200, 3, owner(), "plain", false);
    assert_eq!(manager.resource_stats().windows, 1);
    assert_eq!(manager.next_deadline(), Some(base + 501_200));
    let _ = manager.tick(base + 501_200, screen());
    assert_eq!(manager.visual_revision(), 3);
    assert!(!manager.quads_for_window(3).is_empty());

    // defaultTheme change takes effect on reconcile as a fresh dwell.
    let mut serif = enabled.clone();
    serif.default_theme = OrnamentTheme::Serifs;
    let rev = manager.visual_revision();
    let quads = manager.quads_for_window(3).to_vec();
    manager.configure(&serif, base + 501_300);
    assert_eq!(manager.visual_revision(), rev);
    assert_eq!(manager.quads_for_window(3), quads.as_slice());
    assert_eq!(manager.next_deadline(), Some(base + 501_325));
    let update = set_one(&mut manager, base + 501_400, 3, owner(), "plain", false);
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 1);
    assert!(manager.quads_for_window(3).is_empty());
    assert_eq!(manager.next_deadline(), Some(base + 502_400));
    let update = manager.tick(base + 502_400, screen());
    assert!(update.visual_changed);
    assert!(!manager.quads_for_window(3).is_empty());
    assert_valid_quads(manager.quads_for_window(3), owner(), screen());

    // Pillar fade/ledges config rebuilds Pillars generators at current timestamps.
    let mut pillars = cfg(OrnamentTheme::Pillars);
    pillars.dwell_delay_ms = 0;
    pillars.growth_tick_ms = 2000;
    let mut pm = RioOrnamentManager::with_config(pillars.clone());
    let pbase = 160_000u64;
    pm.reconcile(&one(1, owner(), "plain", false), screen(), pbase);
    let pnow = grow_until_no_deadline(&mut pm, pbase, screen(), 50);
    assert_eq!(pm.next_deadline(), None);
    let pquads = pm.quads_for_window(1).to_vec();
    assert!(!pquads.is_empty());
    assert_valid_quads(&pquads, owner(), screen());
    let prev = pm.visual_revision();
    let mut fade = pillars.clone();
    fade.pillar_fade = PillarFade::SmoothAlpha;
    let now_fade = pnow + 1000;
    pm.configure(&fade, now_fade);
    assert_eq!(pm.visual_revision(), prev + 1);
    assert_ne!(pm.quads_for_window(1), pquads.as_slice());
    assert_eq!(pm.next_deadline(), Some(now_fade + 2000));
    assert_caps(pm.resource_stats());
    let now_fade_mature = grow_until_no_deadline(&mut pm, now_fade, screen(), 50);
    assert_eq!(pm.next_deadline(), None);
    assert_valid_quads(pm.quads_for_window(1), owner(), screen());
    let prev = pm.visual_revision();
    let before = pm.quads_for_window(1).to_vec();
    let mut ledges = fade.clone();
    ledges.pillar_ledges = PillarLedges::ScreenBottom;
    let now_ledges = now_fade_mature + 1000;
    pm.configure(&ledges, now_ledges);
    assert_eq!(pm.visual_revision(), prev + 1);
    assert_ne!(pm.quads_for_window(1), before.as_slice());
    assert_eq!(pm.next_deadline(), Some(now_ledges + 2000));
    let now_ledges_mature = grow_until_no_deadline(&mut pm, now_ledges, screen(), 50);
    assert_eq!(pm.next_deadline(), None);
    assert!(!pm.quads_for_window(1).is_empty());
    assert_valid_quads(pm.quads_for_window(1), owner(), screen());
    let _ = now_ledges_mature;

    // Dwell/cadence changes preserve generator progress and reset timestamps.
    let mut timing = cfg(OrnamentTheme::Moss);
    timing.dwell_delay_ms = 1000;
    timing.growth_tick_ms = 1000;
    let mut tm = RioOrnamentManager::with_config(timing.clone());
    let tbase = 170_000u64;
    tm.reconcile(&one(1, owner(), "plain", false), screen(), tbase);
    let _ = tm.tick(tbase + 1000, screen()); // dwell expiry
    let _ = tm.tick(tbase + 2000, screen()); // one 1000ms growth step
    let tquads = tm.quads_for_window(1).to_vec();
    let trev = tm.visual_revision();
    assert_eq!(tm.next_deadline(), Some(tbase + 3000));
    let mut faster = timing.clone();
    faster.growth_tick_ms = 200;
    tm.configure(&faster, tbase + 2500);
    assert_eq!(tm.visual_revision(), trev);
    assert_eq!(tm.quads_for_window(1), tquads.as_slice());
    assert_eq!(tm.next_deadline(), Some(tbase + 2700));

    // Dormant settled_at is preserved while dwell delay changes.
    tm.reconcile(&one(1, owner(), "plain", true), screen(), tbase + 2600); // sweep
    tm.reconcile(&one(1, owner(), "plain", false), screen(), tbase + 2700);
    assert_eq!(tm.next_deadline(), Some(tbase + 2700 + 1000));
    let rev_dormant = tm.visual_revision();
    let mut longer_dwell = faster.clone();
    longer_dwell.dwell_delay_ms = 2000;
    tm.configure(&longer_dwell, tbase + 2800);
    assert_eq!(tm.next_deadline(), Some(tbase + 2700 + 2000));
    assert_eq!(tm.visual_revision(), rev_dormant);

    // Unchanged configure is a no-op.
    let before_stats = tm.resource_stats();
    let before_deadline = tm.next_deadline();
    let before_rev = tm.visual_revision();
    tm.configure(&longer_dwell, tbase + 2900);
    assert_eq!(tm.resource_stats(), before_stats);
    assert_eq!(tm.next_deadline(), before_deadline);
    assert_eq!(tm.visual_revision(), before_rev);
}

#[test]
fn oversized_per_window_requests_shed_before_generation_and_never_retry_on_timer() {
    let base = 180_000u64;

    // Oversized Moss border cells.
    let mut moss = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    let huge = win(0, 0, 100_000, 100_000);
    let update = moss.reconcile(&one(11, huge, "plain", false), screen(), base);
    assert!(!update.visual_changed);
    let stats = moss.resource_stats();
    assert_eq!(stats.windows, 0);
    assert_eq!(stats.bytes, 0);
    assert_eq!(stats.quads, 0);
    assert!(stats.shed >= 1);
    assert_caps(stats);
    assert_eq!(moss.next_deadline(), None);
    let diags = moss.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert!(diags.iter().any(|d| d.window_id == Some(11)
        && matches!(
            d.code,
            OrnamentDiagnosticCode::GeneratorOverflow | OrnamentDiagnosticCode::GeneratorBudget
        )));
    assert!(!moss.tick(base + 100_000, screen()).visual_changed);
    assert_eq!(moss.next_deadline(), None);
    assert!(moss.take_diagnostics().is_empty());

    // Oversized Pillars column count.
    let mut pillars = RioOrnamentManager::with_config(cfg(OrnamentTheme::Pillars));
    let update = pillars.reconcile(&one(12, huge, "plain", false), screen(), base);
    assert!(!update.visual_changed);
    assert_eq!(pillars.resource_stats().windows, 0);
    assert_eq!(pillars.next_deadline(), None);
    let diags = pillars.take_diagnostics();
    assert!(diags.iter().any(|d| d.window_id == Some(12)));

    // Oversized Filigree occupancy grid: checked rejection, never allocates.
    let mut fil = cfg(OrnamentTheme::Filigree);
    fil.dwell_delay_ms = 0;
    let mut filigree = RioOrnamentManager::with_config(fil);
    let big_screen = Rectangle::from_coords(0, 0, 2_000_000, 2_000_000);
    let huge_f = win(100, 100, 1_000_000, 1_000_000);
    let update =
        filigree.reconcile(&one(13, huge_f, "plain", false), big_screen, base);
    assert!(!update.visual_changed);
    let stats = filigree.resource_stats();
    assert_eq!(stats.windows, 0);
    assert_eq!(stats.grid_bytes, 0);
    assert!(stats.shed >= 1);
    assert_caps(stats);
    assert_eq!(filigree.next_deadline(), None);
    let diags = filigree.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert!(diags
        .iter()
        .any(|d| d.window_id == Some(13) && d.code == OrnamentDiagnosticCode::GridLimit));
    // No timer retry: late ticks stay empty and terminal for the same signature.
    assert!(!filigree.tick(base + 50_000, big_screen).visual_changed);
    assert_eq!(filigree.next_deadline(), None);
    assert!(filigree.take_diagnostics().is_empty());
    // Repeated identical reconcile keeps the shed state without a new diagnostic.
    let update =
        filigree.reconcile(&one(13, huge_f, "plain", false), big_screen, base + 50_000);
    assert!(!update.visual_changed);
    assert!(filigree.take_diagnostics().is_empty());
}

#[test]
fn window_limit_admits_back_to_front_and_revives_on_membership_change() {
    let mut config = cfg(OrnamentTheme::Moss);
    config.dwell_delay_ms = 0;
    let mut manager = RioOrnamentManager::with_config(config);
    let base = 190_000u64;
    let big_screen = Rectangle::from_coords(0, 0, 4000, 3000);
    let mut outers = Vec::new();
    let mut ids = Vec::new();
    for row in 0..5 {
        for col in 0..8 {
            let x = 100 + col * 400;
            let y = 100 + row * 300;
            outers.push(win(x, y, x + 200, y + 150));
            ids.push(900 - (row * 8 + col) as u32); // descending, non-ID-order winners
        }
    }
    let snapshots: Vec<_> = (0..40)
        .map(|i| snap(ids[i], outers[i], i as u32, "plain", false))
        .collect();
    let update = manager.reconcile(&snapshots, big_screen, base);
    assert!(!update.visual_changed);
    let stats = manager.resource_stats();
    assert_eq!(stats.windows, MAX_ORNAMENTED_WINDOWS);
    assert!(stats.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert_eq!(stats.grid_bytes, 0);
    assert_eq!(stats.quads, 0);
    assert!(stats.shed >= 8);
    assert_caps(stats);
    assert_eq!(manager.next_deadline(), Some(base));
    let diags = manager.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert!(diags.iter().any(|d| d.code == OrnamentDiagnosticCode::WindowLimit));
    assert!(diags.iter().all(|d| d.window_id.is_some()));

    // Dwell expiry grows only the first 32 (lower) windows.
    let update = manager.tick(base, big_screen);
    assert!(update.visual_changed);
    for i in 0..MAX_ORNAMENTED_WINDOWS {
        assert!(
            !manager.quads_for_window(ids[i]).is_empty(),
            "lower position {i} should be admitted"
        );
        assert_valid_quads(manager.quads_for_window(ids[i]), outers[i], big_screen);
    }
    for &id in ids.iter().skip(MAX_ORNAMENTED_WINDOWS) {
        assert!(manager.quads_for_window(id).is_empty());
    }
    let stats = manager.resource_stats();
    assert_eq!(stats.windows, MAX_ORNAMENTED_WINDOWS);
    assert_caps(stats);
    assert_eq!(manager.next_deadline(), Some(base + 125));

    // Identical reconcile: no visual change and no repeated pressure diagnostics.
    let rev = manager.visual_revision();
    let update = manager.reconcile(&snapshots, big_screen, base);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev);
    assert!(manager.take_diagnostics().is_empty());

    // Remove one lower accepted window: one previously shed upper window revives
    // as a fresh Dormant and grows after its dwell (dwell = 0 here).
    let removed_id = ids[0];
    let remaining: Vec<_> = snapshots[1..].to_vec();
    // `OrnamentWindowSnapshot` is Copy; rebuild with fresh contiguous z.
    let remaining: Vec<_> = remaining
        .iter()
        .enumerate()
        .map(|(i, s)| snap(s.id, s.outer, i as u32, s.label, s.interacting))
        .collect();
    let now = base + 125;
    let update = manager.reconcile(&remaining, big_screen, now);
    assert!(update.visual_changed);
    assert!(manager.quads_for_window(removed_id).is_empty());
    assert_eq!(manager.resource_stats().windows, MAX_ORNAMENTED_WINDOWS);
    assert_caps(manager.resource_stats());
    let revived_id = ids[MAX_ORNAMENTED_WINDOWS];
    assert_eq!(manager.next_deadline(), Some(now));
    let _ = manager.tick(now, big_screen);
    assert!(!manager.quads_for_window(revived_id).is_empty());
    assert_valid_quads(
        manager.quads_for_window(revived_id),
        outers[MAX_ORNAMENTED_WINDOWS],
        big_screen,
    );
    assert_caps(manager.resource_stats());

    // Admission is position-based, independent of window IDs.
    let mut a = RioOrnamentManager::with_config(manager.config().clone());
    let mut b_cfg = cfg(OrnamentTheme::Moss);
    b_cfg.dwell_delay_ms = 0;
    let mut b = RioOrnamentManager::with_config(b_cfg);
    let snap_a: Vec<_> = (0..40)
        .map(|i| snap(1 + i as u32, outers[i], i as u32, "plain", false))
        .collect();
    let snap_b: Vec<_> = (0..40)
        .map(|i| snap(500 - i as u32, outers[i], i as u32, "plain", false))
        .collect();
    a.reconcile(&snap_a, big_screen, base);
    b.reconcile(&snap_b, big_screen, base);
    let sa = a.resource_stats();
    let sb = b.resource_stats();
    assert_eq!(sa.windows, sb.windows);
    assert_eq!(sa.bytes, sb.bytes);
    assert_eq!(sa.grid_bytes, sb.grid_bytes);
    assert_eq!(sa.shed, sb.shed);
    assert_eq!(a.next_deadline(), b.next_deadline());
    let ua = a.tick(base, big_screen);
    let ub = b.tick(base, big_screen);
    assert!(ua.visual_changed);
    assert!(ub.visual_changed);
    assert_eq!(ua.visual_changed, ub.visual_changed);
    assert!(a.visual_revision() > 0);
    assert!(b.visual_revision() > 0);
    let sa = a.resource_stats();
    let sb = b.resource_stats();
    assert_eq!(sa.windows, MAX_ORNAMENTED_WINDOWS);
    assert_eq!(sb.windows, MAX_ORNAMENTED_WINDOWS);
    assert_eq!(sa.bytes, sb.bytes);
    assert_eq!(sa.grid_bytes, sb.grid_bytes);
    assert_eq!(sa.shed, sb.shed);
    assert_caps(sa);
    assert_caps(sb);
    for (i, outer) in outers.iter().take(MAX_ORNAMENTED_WINDOWS).enumerate() {
        let ida = 1 + i as u32;
        let idb = 500 - i as u32;
        assert!(!a.quads_for_window(ida).is_empty());
        assert!(!b.quads_for_window(idb).is_empty());
        assert_valid_quads(a.quads_for_window(ida), *outer, big_screen);
        assert_valid_quads(b.quads_for_window(idb), *outer, big_screen);
    }
    for i in MAX_ORNAMENTED_WINDOWS..40 {
        assert!(a.quads_for_window(1 + i as u32).is_empty());
        assert!(b.quads_for_window(500 - i as u32).is_empty());
    }
}

#[test]
fn aggregate_grid_and_memory_caps_shed_upper_windows_without_partial_output() {
    // Aggregate occupancy grid > 2 MiB with low-quad Filigree generators.
    let mut fil = cfg(OrnamentTheme::Filigree);
    fil.dwell_delay_ms = 0;
    fil.growth_tick_ms = 2000;
    let mut manager = RioOrnamentManager::with_config(fil);
    let base = 200_000u64;
    let big_screen = Rectangle::from_coords(0, 0, 5000, 5000);
    let o1 = win(100, 100, 1310, 1310);
    let o2 = win(1400, 100, 2610, 1310);
    let o3 = win(2700, 100, 3910, 1310);
    let list = [
        snap(10, o1, 0, "plain", false),
        snap(20, o2, 1, "plain", false),
        snap(30, o3, 2, "plain", false),
    ];
    let update = manager.reconcile(&list, big_screen, base);
    assert!(!update.visual_changed);
    let stats = manager.resource_stats();
    assert_eq!(stats.windows, 2);
    assert!(stats.grid_bytes > 0);
    assert!(stats.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
    assert!(stats.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert_eq!(stats.quads, 0);
    assert!(stats.shed >= 1);
    assert_caps(stats);
    assert_eq!(manager.next_deadline(), Some(base));
    let diags = manager.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert!(diags
        .iter()
        .any(|d| d.window_id == Some(30) && d.code == OrnamentDiagnosticCode::GridLimit));

    // Ticking grows lower accepted windows; the upper shed window stays empty.
    let update = manager.tick(base, big_screen);
    assert!(update.visual_changed);
    assert!(!manager.quads_for_window(10).is_empty());
    assert!(!manager.quads_for_window(20).is_empty());
    assert!(manager.quads_for_window(30).is_empty());
    let stats = manager.resource_stats();
    assert_eq!(stats.windows, 2);
    assert!(stats.quads <= MAX_QUADS_TOTAL);
    assert_caps(stats);
    assert_eq!(manager.next_deadline(), Some(base + 2000));
    // Repeated identical reconcile is a no-op with no new diagnostics.
    let rev = manager.visual_revision();
    let update = manager.reconcile(&list, big_screen, base);
    assert!(!update.visual_changed);
    assert_eq!(manager.visual_revision(), rev);
    assert!(manager.take_diagnostics().is_empty());

    // Membership change frees grid budget: the shed window revives as Dormant.
    let now = base + 100;
    let update = manager.reconcile(
        &[
            snap(20, o2, 0, "plain", false),
            snap(30, o3, 1, "plain", false),
        ],
        big_screen,
        now,
    );
    assert!(update.visual_changed);
    assert_eq!(manager.resource_stats().windows, 2);
    assert_eq!(manager.next_deadline(), Some(now));
    let _ = manager.tick(now, big_screen);
    assert!(!manager.quads_for_window(30).is_empty());
    assert_eq!(manager.resource_stats().windows, 2);
    assert_caps(manager.resource_stats());

    // Aggregate memory cap > 8 MiB with low-quad huge-window generators.
    let mut serif = cfg(OrnamentTheme::Serifs);
    serif.dwell_delay_ms = 0;
    let mut mem = RioOrnamentManager::with_config(serif);
    let mem_screen = Rectangle::from_coords(0, 0, 4000, 4000);
    let huge = win(100, 100, 3600, 3600);
    let mem_list: Vec<_> = (0..6)
        .map(|i| snap(100 + i, huge, i, "plain", false))
        .collect();
    let update = mem.reconcile(&mem_list, mem_screen, base);
    assert!(!update.visual_changed);
    let stats = mem.resource_stats();
    assert!(stats.windows <= 6);
    assert!(stats.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
    assert!(stats.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
    assert_eq!(stats.quads, 0);
    assert_caps(stats);
    let diags = mem.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    if stats.windows < 6 {
        assert!(stats.shed >= (6 - stats.windows) as u64);
        assert!(!diags.is_empty());
    }
    let _ = mem.tick(base, mem_screen);
    assert_caps(mem.resource_stats());
    assert!(mem.resource_stats().quads <= MAX_QUADS_TOTAL);
}

#[test]
fn diagnostics_coalesce_repeated_pressure_and_take_clears() {
    let mut fil = cfg(OrnamentTheme::Filigree);
    fil.dwell_delay_ms = 0;
    let mut manager = RioOrnamentManager::with_config(fil);
    let base = 210_000u64;
    let big_screen = Rectangle::from_coords(0, 0, 2_000_000, 2_000_000);
    let huge = win(100, 100, 1_000_000, 1_000_000);
    let small = win(100, 100, 300, 300);

    // First pressure: GridLimit for window 1.
    manager.reconcile(
        &[
            snap(2, small, 0, "plain", false),
            snap(1, huge, 1, "plain", false),
        ],
        big_screen,
        base,
    );
    // Membership change re-evaluates pressure for the same window -> coalesced.
    manager.reconcile(
        &[
            snap(2, small, 0, "plain", false),
            snap(1, huge, 1, "plain", false),
            snap(3, small, 2, "plain", false),
        ],
        big_screen,
        base + 1,
    );
    let diags = manager.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    let grid_diag = diags
        .iter()
        .find(|d| d.code == OrnamentDiagnosticCode::GridLimit && d.window_id == Some(1))
        .expect("coalesced grid diagnostic");
    assert!(grid_diag.count >= 2);
    assert!(diags.iter().all(|d| d.count >= 1));
    // take_diagnostics clears.
    assert!(manager.take_diagnostics().is_empty());

    // No pressure re-emitted on identical reconcile after take.
    let before = manager.resource_stats();
    let update = manager.reconcile(
        &[
            snap(2, small, 0, "plain", false),
            snap(1, huge, 1, "plain", false),
            snap(3, small, 2, "plain", false),
        ],
        big_screen,
        base + 2,
    );
    assert!(!update.visual_changed);
    assert_eq!(manager.resource_stats(), before);
    assert!(manager.take_diagnostics().is_empty());

    // Diagnostics are bounded even under many distinct shedding windows.
    let mut many = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    let mut snapshots = Vec::new();
    for i in 0..40u32 {
        let x = 100 + (i as i32 % 8) * 400;
        let y = 100 + (i as i32 / 8) * 300;
        snapshots.push(snap(1000 + i, win(x, y, x + 200, y + 150), i, "plain", false));
    }
    let screen40 = Rectangle::from_coords(0, 0, 4000, 3000);
    many.reconcile(&snapshots, screen40, base);
    let diags = many.take_diagnostics();
    assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
    assert!(!diags.is_empty());
    assert!(many.take_diagnostics().is_empty());
}

#[test]
fn revisions_handle_screen_clipping_and_bounds_union() {
    let mut manager = RioOrnamentManager::with_config(cfg(OrnamentTheme::Moss));
    let base = 220_000u64;
    manager.reconcile(&one(1, owner(), "plain", false), screen(), base);
    let _ = manager.tick(base + 1000, screen());
    let quads = manager.quads_for_window(1).to_vec();
    let bounds = quads_bounds(&quads, screen()).unwrap();
    let rev = manager.visual_revision();

    // Screen shrinks to empty: old quads are shed, visual_changed stays true
    // even though scheduling bounds clipped to the empty screen are None.
    let empty_screen = Rectangle::from_coords(0, 0, 0, 0);
    let update = manager.reconcile(&one(1, owner(), "plain", false), empty_screen, base + 1100);
    assert!(update.visual_changed);
    assert!(update.scheduling_bounds.is_none());
    assert_eq!(manager.visual_revision(), rev + 1);
    assert!(manager.quads_for_window(1).is_empty());
    assert_caps(manager.resource_stats());

    // Screen restored: quads return with a new revision and clipped bounds.
    let update = manager.reconcile(&one(1, owner(), "plain", false), screen(), base + 1200);
    assert!(update.visual_changed);
    assert_eq!(manager.visual_revision(), rev + 2);
    let new_bounds = update.scheduling_bounds.unwrap();
    assert!(screen().contains_rect(new_bounds));
    assert!(!manager.quads_for_window(1).is_empty());
    assert!(new_bounds.intersect(bounds).is_some());
    assert_caps(manager.resource_stats());
}
