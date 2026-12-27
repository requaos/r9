//! Retained ornament manager: reconciliation, admission, lifecycle, revisions,
//! deadlines, bounded diagnostics, and resource accounting.

use r9_desktop_config::{OrnamentTheme, Ornaments, PillarFade, PillarLedges};
use r9_draw::geom::Rectangle;

use super::raster::quads_bounds;
use super::{
    ENTRY_OVERHEAD_BYTES, MAX_CATCH_UP_MS, MAX_GENERATOR_BYTES_PER_WINDOW,
    MAX_OCCUPANCY_GRID_BYTES, MAX_OCCUPANCY_GRID_BYTES_TOTAL, MAX_ORNAMENT_DIAGNOSTICS,
    MAX_ORNAMENT_MEMORY_BYTES_TOTAL, MAX_ORNAMENTED_WINDOWS, MAX_QUADS_PER_WINDOW, MAX_QUADS_TOTAL,
    OrnamentDiagnostic, OrnamentDiagnosticCode, OrnamentOverflow, OrnamentQuad,
    OrnamentResourceStats, OrnamentUpdate, OrnamentWindowSnapshot, QUAD_CACHE_RESERVE_BYTES,
    ResourceRequest, ThemeContext, ThemeDispatch, merge_bounds, resolve_theme,
};
use crate::window::WinId;

const EMPTY_DIAGNOSTIC: OrnamentDiagnostic = OrnamentDiagnostic {
    code: OrnamentDiagnosticCode::InvalidGeometry,
    window_id: None,
    count: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Dormant { settled_at_ms: u64 },
    Sweeping,
    Growing { last_tick_ms: u64 },
    Mature { last_tick_ms: u64 },
    ResourceShed,
}

struct Entry {
    id: WinId,
    outer: Rectangle,
    theme: OrnamentTheme,
    label_fp: u64,
    z: u32,
    ledge_count: usize,
    ledges: [Rectangle; MAX_ORNAMENTED_WINDOWS],
    reservation: Option<ResourceRequest>,
    phase: Phase,
    generator: Option<ThemeDispatch>,
    quads: Vec<OrnamentQuad>,
    #[allow(dead_code)]
    elapsed_ms: u64,
}

#[derive(Clone, Copy)]
struct WindowMeta {
    id: WinId,
    outer: Rectangle,
    theme: OrnamentTheme,
    label_fp: u64,
    z: u32,
    interacting: bool,
    empty: bool,
    ledge_count: usize,
    ledges: [Rectangle; MAX_ORNAMENTED_WINDOWS],
}

/// Retained manager owned by rio. Disabled by default.
pub struct RioOrnamentManager {
    config: Ornaments,
    entries: Vec<Entry>,
    scratch: Vec<OrnamentQuad>,
    revision: u64,
    diagnostics: [OrnamentDiagnostic; MAX_ORNAMENT_DIAGNOSTICS],
    shed_total: u64,
    last_screen: Rectangle,
    last_signature: Option<u64>,
    have_reconcile: bool,
}

impl Default for RioOrnamentManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RioOrnamentManager {
    pub fn new() -> Self {
        let mut entries = Vec::new();
        let _ = entries.try_reserve_exact(MAX_ORNAMENTED_WINDOWS);
        let mut scratch = Vec::new();
        let _ = scratch.try_reserve_exact(MAX_QUADS_PER_WINDOW);
        Self {
            config: Ornaments::default(),
            entries,
            scratch,
            revision: 0,
            diagnostics: [EMPTY_DIAGNOSTIC; MAX_ORNAMENT_DIAGNOSTICS],
            shed_total: 0,
            last_screen: Rectangle::default(),
            last_signature: None,
            have_reconcile: false,
        }
    }

    pub fn with_config(settings: Ornaments) -> Self {
        let mut manager = Self::new();
        manager.configure(&settings, 0);
        manager
    }

    pub fn config(&self) -> &Ornaments {
        &self.config
    }

    pub fn resolve_theme(theme: OrnamentTheme, label: &str) -> OrnamentTheme {
        resolve_theme(theme, label)
    }

    /// Applies validated ornament settings at activation time `now`.
    pub fn configure(&mut self, settings: &Ornaments, now: u64) {
        if *settings == self.config {
            return;
        }
        let old = self.config.clone();
        let screen = self.last_screen.canonical();
        if !settings.enable {
            let mut update = OrnamentUpdate::default();
            let mut revision = 0u64;
            for entry in self.entries.iter_mut() {
                clear_entry_art(entry, screen, &mut update, &mut revision);
            }
            if update.visual_changed || revision > 0 {
                self.revision = self.revision.wrapping_add(1);
            }
            self.entries.clear();
            self.scratch.clear();
            self.config = settings.clone();
            self.last_signature = None;
            self.have_reconcile = false;
            return;
        }
        let was_enabled = old.enable;
        self.config = settings.clone();
        let cfg = settings.clone();
        self.last_signature = None;
        if !was_enabled {
            self.have_reconcile = false;
            return;
        }

        let mut update = OrnamentUpdate::default();
        let mut entries = core::mem::take(&mut self.entries);
        let mut scratch = core::mem::take(&mut self.scratch);
        let mut diagnostics = self.diagnostics;
        let mut revision = 0u64;
        let mut shed_total = self.shed_total;

        let pillar_changed =
            old.pillar_ledges != cfg.pillar_ledges || old.pillar_fade != cfg.pillar_fade;
        let timing_changed = old.dwell_delay_ms != cfg.dwell_delay_ms
            || old.growth_tick_ms != cfg.growth_tick_ms;
        let sway_changed = old.vine_sway != cfg.vine_sway;

        if pillar_changed {
            for idx in 0..entries.len() {
                if entries[idx].theme != OrnamentTheme::Pillars {
                    continue;
                }
                match entries[idx].phase {
                    Phase::Sweeping | Phase::ResourceShed => continue,
                    Phase::Dormant { .. } => {
                        let ledges = entries[idx].ledges;
                        let ctx = make_ctx(
                            entries[idx].id,
                            entries[idx].outer,
                            screen,
                            OrnamentTheme::Pillars,
                            &cfg,
                            &ledges[..entries[idx].ledge_count],
                        );
                        let (acc_w, acc_b, acc_g) = accepted_totals(&entries, Some(idx));
                        let request = ThemeDispatch::resource_request(OrnamentTheme::Pillars, &ctx);
                        let checked = request
                            .map_err(diag_for_overflow)
                            .and_then(|req| admission_check(req, acc_w, acc_b, acc_g).map(|_| req));
                        match checked {
                            Ok(req) => entries[idx].reservation = Some(req),
                            Err(code) => shed_entry(
                                &mut entries[idx],
                                code,
                                screen,
                                &mut update,
                                &mut revision,
                                &mut diagnostics,
                                &mut shed_total,
                            ),
                        }
                        continue;
                    }
                    Phase::Growing { .. } | Phase::Mature { .. } => {}
                }
                if entries[idx].generator.is_none() {
                    entries[idx].reservation = None;
                    continue;
                }
                let ledges = entries[idx].ledges;
                let ctx = make_ctx(
                    entries[idx].id,
                    entries[idx].outer,
                    screen,
                    OrnamentTheme::Pillars,
                    &cfg,
                    &ledges[..entries[idx].ledge_count],
                );
                let (acc_w, acc_b, acc_g) = accepted_totals(&entries, Some(idx));
                let request = ThemeDispatch::resource_request(OrnamentTheme::Pillars, &ctx);
                let checked = request
                    .map_err(diag_for_overflow)
                    .and_then(|req| admission_check(req, acc_w, acc_b, acc_g).map(|_| req));
                let req = match checked {
                    Ok(req) => req,
                    Err(code) => {
                        shed_entry(
                            &mut entries[idx],
                            code,
                            screen,
                            &mut update,
                            &mut revision,
                            &mut diagnostics,
                            &mut shed_total,
                        );
                        continue;
                    }
                };
                let mut generator = match ThemeDispatch::new(OrnamentTheme::Pillars, &ctx) {
                    Ok(g) => g,
                    Err(err) => {
                        shed_entry(
                            &mut entries[idx],
                            diag_for_overflow(err),
                            screen,
                            &mut update,
                            &mut revision,
                            &mut diagnostics,
                            &mut shed_total,
                        );
                        continue;
                    }
                };
                if generator.allocated_bytes() > req.bytes {
                    shed_entry(
                        &mut entries[idx],
                        OrnamentDiagnosticCode::GeneratorBudget,
                        screen,
                        &mut update,
                        &mut revision,
                        &mut diagnostics,
                        &mut shed_total,
                    );
                    continue;
                }
                scratch.clear();
                if let Err(err) = generator.emit_quads(&ctx, &mut scratch) {
                    scratch.clear();
                    shed_entry(
                        &mut entries[idx],
                        diag_for_overflow(err),
                        screen,
                        &mut update,
                        &mut revision,
                        &mut diagnostics,
                        &mut shed_total,
                    );
                    continue;
                }
                let over_len = scratch.len() > MAX_QUADS_PER_WINDOW;
                let over_alloc = generator.allocated_bytes() > req.bytes;
                if over_len || over_alloc {
                    let code = if over_len {
                        OrnamentDiagnosticCode::QuadLimit
                    } else {
                        OrnamentDiagnosticCode::GeneratorBudget
                    };
                    scratch.clear();
                    shed_entry(
                        &mut entries[idx],
                        code,
                        screen,
                        &mut update,
                        &mut revision,
                        &mut diagnostics,
                        &mut shed_total,
                    );
                    continue;
                }
                let add = scratch.len().saturating_sub(entries[idx].quads.len());
                if entries[idx].quads.try_reserve_exact(add).is_err()
                    || entries[idx].quads.capacity() > MAX_QUADS_PER_WINDOW
                {
                    scratch.clear();
                    shed_entry(
                        &mut entries[idx],
                        OrnamentDiagnosticCode::GeneratorBudget,
                        screen,
                        &mut update,
                        &mut revision,
                        &mut diagnostics,
                        &mut shed_total,
                    );
                    continue;
                }
                if entries[idx].quads.as_slice() != scratch.as_slice() {
                    let old_bounds = quads_bounds(&entries[idx].quads, screen);
                    let new_bounds = quads_bounds(&scratch, screen);
                    revision = revision.wrapping_add(1);
                    update.visual_changed = true;
                    update.scheduling_bounds = merge_bounds(
                        update.scheduling_bounds,
                        merge_bounds(old_bounds, new_bounds),
                    );
                }
                entries[idx].quads.clear();
                entries[idx].quads.extend_from_slice(&scratch);
                scratch.clear();
                let mature = generator.is_mature();
                entries[idx].generator = Some(generator);
                entries[idx].reservation = Some(req);
                entries[idx].elapsed_ms = 0;
                entries[idx].phase = if mature {
                    Phase::Mature { last_tick_ms: now }
                } else {
                    Phase::Growing { last_tick_ms: now }
                };
            }
        }

        if timing_changed {
            for entry in entries.iter_mut() {
                match entry.phase {
                    Phase::Growing { .. } => {
                        entry.phase = Phase::Growing { last_tick_ms: now };
                    }
                    Phase::Mature { .. } => {
                        entry.phase = Phase::Mature { last_tick_ms: now };
                    }
                    _ => {}
                }
            }
        }

        if sway_changed {
            for idx in 0..entries.len() {
                if entries[idx].generator.is_none()
                    || entries[idx].reservation.is_none()
                    || matches!(entries[idx].phase, Phase::Sweeping | Phase::ResourceShed)
                {
                    continue;
                }
                let ledges = entries[idx].ledges;
                let ctx = make_ctx(
                    entries[idx].id,
                    entries[idx].outer,
                    screen,
                    entries[idx].theme,
                    &cfg,
                    &ledges[..entries[idx].ledge_count],
                );
                scratch.clear();
                let emit = match entries[idx].generator.as_mut() {
                    Some(g) => g.emit_quads(&ctx, &mut scratch),
                    None => Ok(()),
                };
                match emit {
                    Ok(()) => {
                        if apply_emitted_quads(
                            &mut entries[idx],
                            &mut scratch,
                            screen,
                            &mut update,
                            &mut revision,
                            &mut diagnostics,
                            &mut shed_total,
                        ) && matches!(entries[idx].phase, Phase::Mature { .. })
                        {
                            entries[idx].phase = Phase::Mature { last_tick_ms: now };
                        }
                    }
                    Err(err) => {
                        scratch.clear();
                        shed_entry(
                            &mut entries[idx],
                            diag_for_overflow(err),
                            screen,
                            &mut update,
                            &mut revision,
                            &mut diagnostics,
                            &mut shed_total,
                        );
                    }
                }
            }
        }

        entries.sort_by_key(|e| e.z);
        enforce_global_quads(
            &mut entries,
            screen,
            &mut update,
            &mut revision,
            &mut diagnostics,
            &mut shed_total,
        );
        self.entries = entries;
        self.scratch = scratch;
        self.diagnostics = diagnostics;
        if update.visual_changed || revision > 0 {
            self.revision = self.revision.wrapping_add(1);
        }
        self.shed_total = shed_total;
    }

    /// Reconciles the visible window list (ordered back-to-front) with retained state.
    pub fn reconcile(
        &mut self,
        visible_back_to_front: &[OrnamentWindowSnapshot<'_>],
        screen: Rectangle,
        now: u64,
    ) -> OrnamentUpdate {
        let screen = screen.canonical();
        let mut update = OrnamentUpdate::default();
        if !self.config.enable {
            let mut revision = 0u64;
            for entry in self.entries.iter_mut() {
                clear_entry_art(entry, screen, &mut update, &mut revision);
            }
            if update.visual_changed || revision > 0 {
                self.revision = self.revision.wrapping_add(1);
            }
            self.entries.clear();
            self.scratch.clear();
            self.last_signature = None;
            self.have_reconcile = false;
            self.last_screen = screen;
            return update;
        }

        let metas = build_metas(visible_back_to_front, &self.config);
        let signature = compute_signature(&self.config, screen, &metas);
        if self.have_reconcile && self.last_signature == Some(signature) {
            for snap in visible_back_to_front {
                if let Some(entry) = self.entries.iter_mut().find(|e| e.id == snap.id) {
                    entry.label_fp = label_fingerprint(snap.label);
                }
            }
            self.last_screen = screen;
            return update;
        }

        let previous_screen = self.last_screen.canonical();
        let screen_changed = self.have_reconcile && previous_screen != screen;
        let cfg = self.config.clone();

        let mut diagnostics = self.diagnostics;
        let mut revision = 0u64;
        let mut shed_total = self.shed_total;
        let mut scratch = core::mem::take(&mut self.scratch);

        for meta in &metas {
            if meta.empty {
                record_diag(
                    &mut diagnostics,
                    OrnamentDiagnosticCode::InvalidGeometry,
                    Some(meta.id),
                );
            }
        }

        let old_entries = core::mem::take(&mut self.entries);
        let mut old_slots: Vec<Option<Entry>> = Vec::new();
        if old_slots.try_reserve_exact(old_entries.len()).is_err() {
            self.entries = old_entries;
            self.scratch = scratch;
            return update;
        }
        for entry in old_entries {
            old_slots.push(Some(entry));
        }
        let mut new_entries: Vec<Entry> = Vec::new();
        if new_entries
            .try_reserve_exact(MAX_ORNAMENTED_WINDOWS)
            .is_err()
        {
            self.entries = old_slots.into_iter().flatten().collect();
            self.scratch = scratch;
            return update;
        }

        for meta in metas.iter().filter(|m| !m.empty) {
            let existing_idx = old_slots
                .iter()
                .position(|slot| slot.as_ref().is_some_and(|e| e.id == meta.id));
            if let Some(slot_idx) = existing_idx {
                let mut entry = old_slots[slot_idx].take().expect("slot checked");
                entry.label_fp = meta.label_fp;
                entry.z = meta.z;

                let geom_changed = entry.outer != meta.outer;
                let theme_changed = entry.theme != meta.theme;
                if geom_changed || theme_changed {
                    clear_entry_art(&mut entry, screen, &mut update, &mut revision);
                    entry.outer = meta.outer;
                    entry.theme = meta.theme;
                    entry.ledges = meta.ledges;
                    entry.ledge_count = meta.ledge_count;
                    entry.phase = if meta.interacting {
                        Phase::Sweeping
                    } else {
                        Phase::Dormant { settled_at_ms: now }
                    };
                } else {
                    let ledges_changed = !(entry.ledge_count == meta.ledge_count
                        && entry.ledges[..entry.ledge_count]
                            == meta.ledges[..meta.ledge_count]);
                    if ledges_changed {
                        entry.ledges = meta.ledges;
                        entry.ledge_count = meta.ledge_count;
                    }
                    if meta.interacting {
                        if !matches!(entry.phase, Phase::Sweeping) {
                            clear_entry_art(&mut entry, screen, &mut update, &mut revision);
                            entry.phase = Phase::Sweeping;
                        }
                    } else {
                        if matches!(entry.phase, Phase::Sweeping) {
                            entry.phase = Phase::Dormant { settled_at_ms: now };
                        }
                        let has_gen = entry.generator.is_some()
                            && !matches!(entry.phase, Phase::ResourceShed | Phase::Sweeping);
                        let mut regenerated = false;
                        if has_gen
                            && entry.theme == OrnamentTheme::Pillars
                            && (ledges_changed || screen_changed)
                        {
                            let ledges = entry.ledges;
                            let ctx = make_ctx(
                                entry.id,
                                entry.outer,
                                screen,
                                entry.theme,
                                &cfg,
                                &ledges[..entry.ledge_count],
                            );
                            let sync = match entry.generator.as_mut() {
                                Some(g) => g.sync_environment(&ctx),
                                None => Ok(false),
                            };
                            match sync {
                                Ok(true) => {
                                    regenerated = true;
                                    scratch.clear();
                                    let emit = match entry.generator.as_mut() {
                                        Some(g) => g.emit_quads(&ctx, &mut scratch),
                                        None => Ok(()),
                                    };
                                    match emit {
                                        Ok(()) => {
                                            if apply_emitted_quads(
                                                &mut entry,
                                                &mut scratch,
                                                screen,
                                                &mut update,
                                                &mut revision,
                                                &mut diagnostics,
                                                &mut shed_total,
                                            ) && matches!(entry.phase, Phase::Mature { .. })
                                            {
                                                entry.phase = Phase::Growing { last_tick_ms: now };
                                            }
                                        }
                                        Err(err) => {
                                            scratch.clear();
                                            shed_entry(
                                                &mut entry,
                                                diag_for_overflow(err),
                                                screen,
                                                &mut update,
                                                &mut revision,
                                                &mut diagnostics,
                                                &mut shed_total,
                                            );
                                        }
                                    }
                                }
                                Ok(false) => {}
                                Err(err) => {
                                    shed_entry(
                                        &mut entry,
                                        diag_for_overflow(err),
                                        screen,
                                        &mut update,
                                        &mut revision,
                                        &mut diagnostics,
                                        &mut shed_total,
                                    );
                                }
                            }
                        }
                        if has_gen
                            && !regenerated
                            && screen_changed
                            && entry.generator.is_some()
                            && !matches!(entry.phase, Phase::ResourceShed | Phase::Sweeping)
                        {
                            let ledges = entry.ledges;
                            let ctx = make_ctx(
                                entry.id,
                                entry.outer,
                                screen,
                                entry.theme,
                                &cfg,
                                &ledges[..entry.ledge_count],
                            );
                            scratch.clear();
                            let emit = match entry.generator.as_mut() {
                                Some(g) => g.emit_quads(&ctx, &mut scratch),
                                None => Ok(()),
                            };
                            match emit {
                                Ok(()) => {
                                    let _ = apply_emitted_quads(
                                        &mut entry,
                                        &mut scratch,
                                        screen,
                                        &mut update,
                                        &mut revision,
                                        &mut diagnostics,
                                        &mut shed_total,
                                    );
                                }
                                Err(err) => {
                                    scratch.clear();
                                    shed_entry(
                                        &mut entry,
                                        diag_for_overflow(err),
                                        screen,
                                        &mut update,
                                        &mut revision,
                                        &mut diagnostics,
                                        &mut shed_total,
                                    );
                                }
                            }
                        }
                    }
                }
                push_entry_capped(&mut new_entries, entry);
            } else {
                let phase = if meta.interacting {
                    Phase::Sweeping
                } else {
                    Phase::Dormant { settled_at_ms: now }
                };
                push_entry_capped(&mut new_entries, new_entry(meta, phase, None));
            }
        }

        for slot in old_slots.iter_mut() {
            if let Some(mut entry) = slot.take() {
                clear_entry_art(&mut entry, screen, &mut update, &mut revision);
            }
        }

        // On resource/membership changes, shed markers are re-evaluated back-to-front.
        new_entries.retain(|e| !matches!(e.phase, Phase::ResourceShed));

        let (mut acc_windows, mut acc_bytes, mut acc_grid) = accepted_totals(&new_entries, None);

        for meta in metas.iter().filter(|m| !m.empty && !m.interacting) {
            let existing_idx = new_entries.iter().position(|e| e.id == meta.id);
            if let Some(idx) = existing_idx
                && new_entries[idx].reservation.is_some()
            {
                continue;
            }
            let ledges = meta.ledges;
            let ctx = make_ctx(
                meta.id,
                meta.outer,
                screen,
                meta.theme,
                &cfg,
                &ledges[..meta.ledge_count],
            );
            let request = ThemeDispatch::resource_request(meta.theme, &ctx);
            let checked = request
                .map_err(diag_for_overflow)
                .and_then(|req| admission_check(req, acc_windows, acc_bytes, acc_grid).map(|cost| (req, cost)));
            match checked {
                Ok((req, cost)) => {
                    acc_windows = acc_windows.saturating_add(1);
                    acc_bytes = acc_bytes.saturating_add(cost);
                    acc_grid = acc_grid.saturating_add(req.grid_bytes);
                    if let Some(idx) = existing_idx {
                        let entry = &mut new_entries[idx];
                        entry.reservation = Some(req);
                        if !matches!(
                            entry.phase,
                            Phase::Dormant { .. } | Phase::Growing { .. } | Phase::Mature { .. }
                        ) {
                            entry.phase = Phase::Dormant { settled_at_ms: now };
                        }
                    } else {
                        let entry = new_entry(meta, Phase::Dormant { settled_at_ms: now }, Some(req));
                        push_entry_capped(&mut new_entries, entry);
                    }
                }
                Err(code) => {
                    record_diag(&mut diagnostics, code, Some(meta.id));
                    shed_total = shed_total.saturating_add(1);
                    if let Some(idx) = existing_idx {
                        let entry = &mut new_entries[idx];
                        clear_entry_art(entry, screen, &mut update, &mut revision);
                        entry.phase = Phase::ResourceShed;
                    } else {
                        let entry = new_entry(meta, Phase::ResourceShed, None);
                        push_entry_capped(&mut new_entries, entry);
                    }
                }
            }
        }

        new_entries.sort_by_key(|e| e.z);
        enforce_global_quads(
            &mut new_entries,
            screen,
            &mut update,
            &mut revision,
            &mut diagnostics,
            &mut shed_total,
        );

        self.entries = new_entries;
        self.scratch = scratch;
        self.diagnostics = diagnostics;
        if update.visual_changed || revision > 0 {
            self.revision = self.revision.wrapping_add(1);
        }
        self.shed_total = shed_total;
        self.last_screen = screen;
        self.last_signature = Some(signature);
        self.have_reconcile = true;
        update
    }

    /// Advances due dormant/growing/sway ornaments to `now`.
    pub fn tick(&mut self, now: u64, screen: Rectangle) -> OrnamentUpdate {
        let screen = screen.canonical();
        let mut update = OrnamentUpdate::default();
        if !self.config.enable {
            let mut revision = 0u64;
            for entry in self.entries.iter_mut() {
                clear_entry_art(entry, screen, &mut update, &mut revision);
            }
            if update.visual_changed || revision > 0 {
                self.revision = self.revision.wrapping_add(1);
            }
            self.entries.clear();
            self.scratch.clear();
            self.last_signature = None;
            self.have_reconcile = false;
            self.last_screen = screen;
            return update;
        }
        self.last_screen = screen;
        let cfg = self.config.clone();
        let mut entries = core::mem::take(&mut self.entries);
        let mut scratch = core::mem::take(&mut self.scratch);
        let mut diagnostics = self.diagnostics;
        let mut revision = 0u64;
        let mut shed_total = self.shed_total;
        let dwell = cfg.dwell_delay_ms as u64;
        let growth_tick = (cfg.growth_tick_ms as u64).max(1);

        for idx in 0..entries.len() {
            let phase = entries[idx].phase;
            match phase {
                Phase::Sweeping | Phase::ResourceShed => {}
                Phase::Dormant { settled_at_ms } => {
                    let due = settled_at_ms.saturating_add(dwell);
                    if now < due {
                        continue;
                    }
                    let ledges = entries[idx].ledges;
                    let ctx = make_ctx(
                        entries[idx].id,
                        entries[idx].outer,
                        screen,
                        entries[idx].theme,
                        &cfg,
                        &ledges[..entries[idx].ledge_count],
                    );
                    if entries[idx].reservation.is_none() {
                        let (acc_w, acc_b, acc_g) = accepted_totals(&entries, Some(idx));
                        let request =
                            ThemeDispatch::resource_request(entries[idx].theme, &ctx);
                        let checked = request
                            .map_err(diag_for_overflow)
                            .and_then(|req| admission_check(req, acc_w, acc_b, acc_g).map(|_| req));
                        match checked {
                            Ok(req) => entries[idx].reservation = Some(req),
                            Err(code) => {
                                shed_entry(
                                    &mut entries[idx],
                                    code,
                                    screen,
                                    &mut update,
                                    &mut revision,
                                    &mut diagnostics,
                                    &mut shed_total,
                                );
                                continue;
                            }
                        }
                    }
                    let req_bytes = entries[idx].reservation.map_or(0, |r| r.bytes);
                    let generator = match ThemeDispatch::new(entries[idx].theme, &ctx) {
                        Ok(g) => g,
                        Err(err) => {
                            shed_entry(
                                &mut entries[idx],
                                diag_for_overflow(err),
                                screen,
                                &mut update,
                                &mut revision,
                                &mut diagnostics,
                                &mut shed_total,
                            );
                            continue;
                        }
                    };
                    if generator.allocated_bytes() > req_bytes {
                        shed_entry(
                            &mut entries[idx],
                            OrnamentDiagnosticCode::GeneratorBudget,
                            screen,
                            &mut update,
                            &mut revision,
                            &mut diagnostics,
                            &mut shed_total,
                        );
                        continue;
                    }
                    entries[idx].generator = Some(generator);
                    entries[idx].elapsed_ms = 0;
                    scratch.clear();
                    let emit = match entries[idx].generator.as_mut() {
                        Some(g) => g.emit_quads(&ctx, &mut scratch),
                        None => Ok(()),
                    };
                    match emit {
                        Ok(()) => {
                            if !apply_emitted_quads(
                                &mut entries[idx],
                                &mut scratch,
                                screen,
                                &mut update,
                                &mut revision,
                                &mut diagnostics,
                                &mut shed_total,
                            ) {
                                continue;
                            }
                            let mature = entries[idx]
                                .generator
                                .as_ref()
                                .is_some_and(|g| g.is_mature());
                            entries[idx].phase = if mature {
                                Phase::Mature { last_tick_ms: now }
                            } else {
                                Phase::Growing { last_tick_ms: now }
                            };
                        }
                        Err(err) => {
                            scratch.clear();
                            shed_entry(
                                &mut entries[idx],
                                diag_for_overflow(err),
                                screen,
                                &mut update,
                                &mut revision,
                                &mut diagnostics,
                                &mut shed_total,
                            );
                        }
                    }
                }
                Phase::Growing { last_tick_ms } => {
                    let due = last_tick_ms.saturating_add(growth_tick);
                    if now < due {
                        continue;
                    }
                    if entries[idx].generator.is_none() || entries[idx].reservation.is_none() {
                        shed_entry(
                            &mut entries[idx],
                            OrnamentDiagnosticCode::GeneratorOverflow,
                            screen,
                            &mut update,
                            &mut revision,
                            &mut diagnostics,
                            &mut shed_total,
                        );
                        continue;
                    }
                    let delta = now.saturating_sub(last_tick_ms).min(MAX_CATCH_UP_MS);
                    if !advance_refresh_entry(
                        &mut entries[idx],
                        delta,
                        &cfg,
                        screen,
                        &mut scratch,
                        &mut update,
                        &mut revision,
                        &mut diagnostics,
                        &mut shed_total,
                    ) {
                        continue;
                    }
                    let mature = entries[idx]
                        .generator
                        .as_ref()
                        .is_some_and(|g| g.is_mature());
                    entries[idx].phase = if mature {
                        Phase::Mature { last_tick_ms: now }
                    } else {
                        Phase::Growing { last_tick_ms: now }
                    };
                }
                Phase::Mature { last_tick_ms } => {
                    let sway = cfg.vine_sway
                        && entries[idx]
                            .generator
                            .as_ref()
                            .is_some_and(|g| g.has_eligible_sway());
                    if !sway {
                        continue;
                    }
                    let due = last_tick_ms.saturating_add(growth_tick);
                    if now < due {
                        continue;
                    }
                    if entries[idx].generator.is_none() || entries[idx].reservation.is_none() {
                        shed_entry(
                            &mut entries[idx],
                            OrnamentDiagnosticCode::GeneratorOverflow,
                            screen,
                            &mut update,
                            &mut revision,
                            &mut diagnostics,
                            &mut shed_total,
                        );
                        continue;
                    }
                    let delta = now.saturating_sub(last_tick_ms).min(MAX_CATCH_UP_MS);
                    if !advance_refresh_entry(
                        &mut entries[idx],
                        delta,
                        &cfg,
                        screen,
                        &mut scratch,
                        &mut update,
                        &mut revision,
                        &mut diagnostics,
                        &mut shed_total,
                    ) {
                        continue;
                    }
                    let mature = entries[idx]
                        .generator
                        .as_ref()
                        .is_some_and(|g| g.is_mature());
                    entries[idx].phase = if mature {
                        Phase::Mature { last_tick_ms: now }
                    } else {
                        Phase::Growing { last_tick_ms: now }
                    };
                }
            }
        }

        entries.sort_by_key(|e| e.z);
        enforce_global_quads(
            &mut entries,
            screen,
            &mut update,
            &mut revision,
            &mut diagnostics,
            &mut shed_total,
        );
        self.entries = entries;
        self.scratch = scratch;
        self.diagnostics = diagnostics;
        if update.visual_changed || revision > 0 {
            self.revision = self.revision.wrapping_add(1);
        }
        self.shed_total = shed_total;
        update
    }

    /// Earliest ornament-owned dwell, growth, or sway deadline.
    pub fn next_deadline(&self) -> Option<u64> {
        if !self.config.enable {
            return None;
        }
        let dwell = self.config.dwell_delay_ms as u64;
        let growth = (self.config.growth_tick_ms as u64).max(1);
        let mut best: Option<u64> = None;
        for entry in &self.entries {
            let deadline = match entry.phase {
                Phase::Dormant { settled_at_ms } => Some(settled_at_ms.saturating_add(dwell)),
                Phase::Growing { last_tick_ms } => Some(last_tick_ms.saturating_add(growth)),
                Phase::Mature { last_tick_ms } => {
                    if self.config.vine_sway
                        && entry
                            .generator
                            .as_ref()
                            .is_some_and(|g| g.has_eligible_sway())
                    {
                        Some(last_tick_ms.saturating_add(growth))
                    } else {
                        None
                    }
                }
                Phase::Sweeping | Phase::ResourceShed => None,
            };
            if let Some(d) = deadline {
                best = Some(best.map_or(d, |b| b.min(d)));
            }
        }
        best
    }

    pub fn quads_for_window(&self, id: WinId) -> &[OrnamentQuad] {
        self.entries
            .iter()
            .find(|e| e.id == id)
            .map_or(&[], |e| e.quads.as_slice())
    }

    pub fn visual_revision(&self) -> u64 {
        self.revision
    }

    pub fn resource_stats(&self) -> OrnamentResourceStats {
        let mut windows = 0usize;
        let mut bytes = 0usize;
        let mut grid_bytes = 0usize;
        let mut quads = 0usize;
        for entry in &self.entries {
            quads = quads.saturating_add(entry.quads.len());
            if let Some(req) = entry.reservation {
                windows = windows.saturating_add(1);
                if let Some(cost) = entry_cost(req) {
                    bytes = bytes.saturating_add(cost);
                }
                grid_bytes = grid_bytes.saturating_add(req.grid_bytes);
            }
        }
        OrnamentResourceStats {
            windows,
            bytes,
            grid_bytes,
            quads,
            shed: self.shed_total,
        }
    }

    pub fn take_diagnostics(&mut self) -> Vec<OrnamentDiagnostic> {
        let mut out = Vec::new();
        if out.try_reserve_exact(MAX_ORNAMENT_DIAGNOSTICS).is_err() {
            return out;
        }
        for slot in self.diagnostics.iter_mut() {
            if slot.count > 0 {
                out.push(*slot);
                slot.count = 0;
            }
        }
        out
    }
}

fn make_ctx<'a>(
    id: WinId,
    outer: Rectangle,
    screen: Rectangle,
    theme: OrnamentTheme,
    cfg: &Ornaments,
    ledges: &'a [Rectangle],
) -> ThemeContext<'a> {
    ThemeContext {
        id,
        outer,
        screen,
        theme,
        pillar_ledges: cfg.pillar_ledges,
        pillar_fade: cfg.pillar_fade,
        vine_sway: cfg.vine_sway,
        ledges,
    }
}

fn label_fingerprint(label: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in label.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn theme_code(theme: OrnamentTheme) -> u64 {
    match theme {
        OrnamentTheme::Moss => 0,
        OrnamentTheme::Pillars => 1,
        OrnamentTheme::Serifs => 2,
        OrnamentTheme::Filigree => 3,
        OrnamentTheme::ByLabel => 4,
    }
}

fn mix_hash(h: &mut u64, v: u64) {
    *h ^= v;
    *h = h.wrapping_mul(0x0000_0100_0000_01b3);
}

fn mix_i32(h: &mut u64, v: i32) {
    mix_hash(h, v as u32 as u64);
}

fn mix_rect(h: &mut u64, rect: Rectangle) {
    mix_i32(h, rect.min.x);
    mix_i32(h, rect.min.y);
    mix_i32(h, rect.max.x);
    mix_i32(h, rect.max.y);
}

fn build_metas(
    visible: &[OrnamentWindowSnapshot<'_>],
    cfg: &Ornaments,
) -> Vec<WindowMeta> {
    let mut metas: Vec<WindowMeta> = Vec::new();
    if metas.try_reserve_exact(visible.len()).is_err() {
        return metas;
    }
    let mut stationary: Vec<Rectangle> = Vec::new();
    if stationary.try_reserve_exact(visible.len()).is_err() {
        return metas;
    }
    for (idx, snap) in visible.iter().enumerate() {
        let outer = snap.outer.canonical();
        let theme = resolve_theme(cfg.default_theme, snap.label);
        let empty = outer.is_empty();
        let mut ledges = [Rectangle::from_coords(0, 0, 0, 0); MAX_ORNAMENTED_WINDOWS];
        let start = stationary.len().saturating_sub(MAX_ORNAMENTED_WINDOWS);
        let count = stationary.len() - start;
        ledges[..count].copy_from_slice(&stationary[start..]);
        metas.push(WindowMeta {
            id: snap.id,
            outer,
            theme,
            label_fp: label_fingerprint(snap.label),
            z: idx.min(u32::MAX as usize) as u32,
            interacting: snap.interacting,
            empty,
            ledge_count: count,
            ledges,
        });
        if !empty && !snap.interacting && stationary.try_reserve(1).is_ok() {
            stationary.push(outer);
        }
    }
    metas
}

fn compute_signature(cfg: &Ornaments, screen: Rectangle, metas: &[WindowMeta]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    mix_hash(&mut h, cfg.enable as u64);
    mix_hash(&mut h, cfg.dwell_delay_ms as u64);
    mix_hash(&mut h, cfg.growth_tick_ms as u64);
    mix_hash(&mut h, theme_code(cfg.default_theme));
    mix_hash(
        &mut h,
        match cfg.pillar_ledges {
            PillarLedges::Windows => 0,
            PillarLedges::ScreenBottom => 1,
        },
    );
    mix_hash(
        &mut h,
        match cfg.pillar_fade {
            PillarFade::BayerDither => 0,
            PillarFade::SmoothAlpha => 1,
        },
    );
    mix_hash(&mut h, cfg.vine_sway as u64);
    mix_rect(&mut h, screen);
    for meta in metas {
        mix_hash(&mut h, meta.id as u64);
        mix_hash(&mut h, meta.z as u64);
        mix_rect(&mut h, meta.outer);
        mix_hash(&mut h, theme_code(meta.theme));
        mix_hash(&mut h, meta.interacting as u64);
        mix_hash(&mut h, meta.empty as u64);
        mix_hash(&mut h, meta.ledge_count as u64);
        for ledge in &meta.ledges[..meta.ledge_count] {
            mix_rect(&mut h, *ledge);
        }
    }
    h
}

fn new_entry(
    meta: &WindowMeta,
    phase: Phase,
    reservation: Option<ResourceRequest>,
) -> Entry {
    Entry {
        id: meta.id,
        outer: meta.outer,
        theme: meta.theme,
        label_fp: meta.label_fp,
        z: meta.z,
        ledge_count: meta.ledge_count,
        ledges: meta.ledges,
        reservation,
        phase,
        generator: None,
        quads: Vec::new(),
        elapsed_ms: 0,
    }
}

fn push_entry_capped(entries: &mut Vec<Entry>, entry: Entry) {
    if entries.len() < MAX_ORNAMENTED_WINDOWS {
        if entries.try_reserve(1).is_ok() {
            entries.push(entry);
        }
        return;
    }
    if let Some(idx) = entries
        .iter()
        .position(|e| matches!(e.phase, Phase::ResourceShed))
    {
        entries[idx] = entry;
        return;
    }
    if let Some(idx) = entries
        .iter()
        .position(|e| matches!(e.phase, Phase::Sweeping))
    {
        entries[idx] = entry;
    }
}

fn entry_cost(req: ResourceRequest) -> Option<usize> {
    ENTRY_OVERHEAD_BYTES
        .checked_add(req.bytes)?
        .checked_add(QUAD_CACHE_RESERVE_BYTES)
}

fn request_within_per_window(req: &ResourceRequest) -> Result<(), OrnamentDiagnosticCode> {
    if req.bytes > MAX_GENERATOR_BYTES_PER_WINDOW {
        return Err(OrnamentDiagnosticCode::GeneratorBudget);
    }
    if req.grid_bytes > MAX_OCCUPANCY_GRID_BYTES {
        return Err(OrnamentDiagnosticCode::GridLimit);
    }
    Ok(())
}

fn admission_check(
    req: ResourceRequest,
    acc_windows: usize,
    acc_bytes: usize,
    acc_grid: usize,
) -> Result<usize, OrnamentDiagnosticCode> {
    request_within_per_window(&req)?;
    let cost = entry_cost(req).ok_or(OrnamentDiagnosticCode::MemoryLimit)?;
    if acc_windows >= MAX_ORNAMENTED_WINDOWS {
        return Err(OrnamentDiagnosticCode::WindowLimit);
    }
    if acc_bytes
        .checked_add(cost)
        .is_none_or(|v| v > MAX_ORNAMENT_MEMORY_BYTES_TOTAL)
    {
        return Err(OrnamentDiagnosticCode::MemoryLimit);
    }
    if acc_grid
        .checked_add(req.grid_bytes)
        .is_none_or(|v| v > MAX_OCCUPANCY_GRID_BYTES_TOTAL)
    {
        return Err(OrnamentDiagnosticCode::GridLimit);
    }
    Ok(cost)
}

fn diag_for_overflow(err: OrnamentOverflow) -> OrnamentDiagnosticCode {
    match err {
        OrnamentOverflow::InvalidGeometry => OrnamentDiagnosticCode::InvalidGeometry,
        OrnamentOverflow::GridBudget => OrnamentDiagnosticCode::GridLimit,
        OrnamentOverflow::QuadBudget => OrnamentDiagnosticCode::QuadLimit,
        OrnamentOverflow::CollectionBudget | OrnamentOverflow::PointBudget => {
            OrnamentDiagnosticCode::GeneratorOverflow
        }
    }
}

fn record_diag(
    diags: &mut [OrnamentDiagnostic; MAX_ORNAMENT_DIAGNOSTICS],
    code: OrnamentDiagnosticCode,
    window_id: Option<WinId>,
) {
    let mut free: Option<usize> = None;
    for (i, slot) in diags.iter_mut().enumerate() {
        if slot.count == 0 {
            if free.is_none() {
                free = Some(i);
            }
            continue;
        }
        if slot.code == code && slot.window_id == window_id {
            slot.count = slot.count.saturating_add(1);
            return;
        }
    }
    if let Some(i) = free {
        diags[i] = OrnamentDiagnostic {
            code,
            window_id,
            count: 1,
        };
    }
}

fn accepted_totals(entries: &[Entry], skip: Option<usize>) -> (usize, usize, usize) {
    let mut windows = 0usize;
    let mut bytes = 0usize;
    let mut grid = 0usize;
    for (i, entry) in entries.iter().enumerate() {
        if skip == Some(i) {
            continue;
        }
        if let Some(req) = entry.reservation {
            windows = windows.saturating_add(1);
            bytes = bytes.saturating_add(entry_cost(req).unwrap_or(usize::MAX));
            grid = grid.saturating_add(req.grid_bytes);
        }
    }
    (windows, bytes, grid)
}

fn clear_entry_art(
    entry: &mut Entry,
    screen: Rectangle,
    update: &mut OrnamentUpdate,
    revision: &mut u64,
) {
    if !entry.quads.is_empty() {
        *revision = revision.wrapping_add(1);
        update.visual_changed = true;
        let bounds = quads_bounds(&entry.quads, screen);
        update.scheduling_bounds = merge_bounds(update.scheduling_bounds, bounds);
    }
    entry.quads = Vec::new();
    entry.generator = None;
    entry.reservation = None;
    entry.elapsed_ms = 0;
}

fn shed_entry(
    entry: &mut Entry,
    code: OrnamentDiagnosticCode,
    screen: Rectangle,
    update: &mut OrnamentUpdate,
    revision: &mut u64,
    diagnostics: &mut [OrnamentDiagnostic; MAX_ORNAMENT_DIAGNOSTICS],
    shed_total: &mut u64,
) {
    clear_entry_art(entry, screen, update, revision);
    entry.phase = Phase::ResourceShed;
    record_diag(diagnostics, code, Some(entry.id));
    *shed_total = shed_total.saturating_add(1);
}

fn bound_scratch(scratch: &mut Vec<OrnamentQuad>) {
    scratch.clear();
    if scratch.capacity() > MAX_QUADS_PER_WINDOW {
        let mut fresh = Vec::new();
        let _ = fresh.try_reserve_exact(MAX_QUADS_PER_WINDOW);
        *scratch = fresh;
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_emitted_quads(
    entry: &mut Entry,
    scratch: &mut Vec<OrnamentQuad>,
    screen: Rectangle,
    update: &mut OrnamentUpdate,
    revision: &mut u64,
    diagnostics: &mut [OrnamentDiagnostic; MAX_ORNAMENT_DIAGNOSTICS],
    shed_total: &mut u64,
) -> bool {
    let over_len = scratch.len() > MAX_QUADS_PER_WINDOW;
    let reserve = entry.reservation.map_or(0, |r| r.bytes);
    let over_alloc = !over_len
        && entry
            .generator
            .as_ref()
            .is_some_and(|g| g.allocated_bytes() > reserve);
    if over_len || over_alloc {
        let code = if over_len {
            OrnamentDiagnosticCode::QuadLimit
        } else {
            OrnamentDiagnosticCode::GeneratorBudget
        };
        shed_entry(
            entry,
            code,
            screen,
            update,
            revision,
            diagnostics,
            shed_total,
        );
        bound_scratch(scratch);
        return false;
    }
    if entry.quads.as_slice() != scratch.as_slice() {
        let old_bounds = quads_bounds(&entry.quads, screen);
        let new_bounds = quads_bounds(scratch, screen);
        let add = scratch.len().saturating_sub(entry.quads.len());
        if entry.quads.try_reserve_exact(add).is_err()
            || entry.quads.capacity() > MAX_QUADS_PER_WINDOW
        {
            shed_entry(
                entry,
                OrnamentDiagnosticCode::GeneratorBudget,
                screen,
                update,
                revision,
                diagnostics,
                shed_total,
            );
            bound_scratch(scratch);
            return false;
        }
        entry.quads.clear();
        entry.quads.extend_from_slice(scratch);
        *revision = revision.wrapping_add(1);
        update.visual_changed = true;
        update.scheduling_bounds = merge_bounds(
            update.scheduling_bounds,
            merge_bounds(old_bounds, new_bounds),
        );
    }
    scratch.clear();
    true
}

#[allow(clippy::too_many_arguments)]
fn advance_refresh_entry(
    entry: &mut Entry,
    dt: u64,
    cfg: &Ornaments,
    screen: Rectangle,
    scratch: &mut Vec<OrnamentQuad>,
    update: &mut OrnamentUpdate,
    revision: &mut u64,
    diagnostics: &mut [OrnamentDiagnostic; MAX_ORNAMENT_DIAGNOSTICS],
    shed_total: &mut u64,
) -> bool {
    let ledges = entry.ledges;
    let ctx = make_ctx(
        entry.id,
        entry.outer,
        screen,
        entry.theme,
        cfg,
        &ledges[..entry.ledge_count],
    );
    let advance = match entry.generator.as_mut() {
        Some(g) => g.advance(dt, &ctx),
        None => Err(OrnamentOverflow::CollectionBudget),
    };
    if let Err(err) = advance {
        scratch.clear();
        shed_entry(
            entry,
            diag_for_overflow(err),
            screen,
            update,
            revision,
            diagnostics,
            shed_total,
        );
        return false;
    }
    entry.elapsed_ms = entry.elapsed_ms.saturating_add(dt);
    scratch.clear();
    let emit = match entry.generator.as_mut() {
        Some(g) => g.emit_quads(&ctx, scratch),
        None => Ok(()),
    };
    if let Err(err) = emit {
        scratch.clear();
        shed_entry(
            entry,
            diag_for_overflow(err),
            screen,
            update,
            revision,
            diagnostics,
            shed_total,
        );
        return false;
    }
    apply_emitted_quads(
        entry,
        scratch,
        screen,
        update,
        revision,
        diagnostics,
        shed_total,
    )
}

fn enforce_global_quads(
    entries: &mut [Entry],
    screen: Rectangle,
    update: &mut OrnamentUpdate,
    revision: &mut u64,
    diagnostics: &mut [OrnamentDiagnostic; MAX_ORNAMENT_DIAGNOSTICS],
    shed_total: &mut u64,
) {
    let mut total = 0usize;
    for entry in entries.iter_mut() {
        let len = entry.quads.len();
        if len == 0 {
            continue;
        }
        let exceeds = len > MAX_QUADS_PER_WINDOW
            || total.checked_add(len).is_none_or(|v| v > MAX_QUADS_TOTAL);
        if exceeds {
            shed_entry(
                entry,
                OrnamentDiagnosticCode::QuadLimit,
                screen,
                update,
                revision,
                diagnostics,
                shed_total,
            );
        } else {
            total += len;
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::WinId;
    use r9_desktop_config::Rgba;

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rectangle {
        Rectangle::from_coords(x0, y0, x1, y1)
    }

    fn dummy_quad(i: usize) -> OrnamentQuad {
        OrnamentQuad {
            rect: rect(0, 0, (i as i32 % 100) + 1, 1),
            color: Rgba::rgb(10, 20, 30),
        }
    }

    fn dummy_entry(id: WinId, z: u32, quads_len: usize) -> Entry {
        Entry {
            id,
            outer: rect(100, 100, 200, 200),
            theme: OrnamentTheme::Moss,
            label_fp: 0,
            z,
            ledge_count: 0,
            ledges: [Rectangle::from_coords(0, 0, 0, 0); MAX_ORNAMENTED_WINDOWS],
            reservation: Some(ResourceRequest {
                bytes: 1_024,
                grid_bytes: 0,
            }),
            phase: Phase::Mature { last_tick_ms: 500 },
            generator: None,
            quads: (0..quads_len).map(dummy_quad).collect(),
            elapsed_ms: 0,
        }
    }

    #[test]
    fn entry_fixed_overhead_and_quad_reserve_match_accounting() {
        assert!(
            core::mem::size_of::<Entry>() <= ENTRY_OVERHEAD_BYTES,
            "Entry size {} exceeds ENTRY_OVERHEAD_BYTES {}",
            core::mem::size_of::<Entry>(),
            ENTRY_OVERHEAD_BYTES
        );
        assert_eq!(
            QUAD_CACHE_RESERVE_BYTES,
            MAX_QUADS_PER_WINDOW * core::mem::size_of::<OrnamentQuad>()
        );
        assert!(core::mem::size_of::<Entry>() * MAX_ORNAMENTED_WINDOWS
            <= ENTRY_OVERHEAD_BYTES * MAX_ORNAMENTED_WINDOWS);
    }

    #[test]
    fn global_quad_cap_sheds_only_overflowing_upper_entries_without_partial_output() {
        let screen = rect(0, 0, 640, 480);
        let mut entries: Vec<Entry> = (0..5)
            .map(|i| dummy_entry(10 + i as u32, i as u32, MAX_QUADS_PER_WINDOW))
            .collect();
        let mut update = OrnamentUpdate::default();
        let mut revision = 0u64;
        let mut diagnostics = [EMPTY_DIAGNOSTIC; MAX_ORNAMENT_DIAGNOSTICS];
        let mut shed = 0u64;
        enforce_global_quads(
            &mut entries,
            screen,
            &mut update,
            &mut revision,
            &mut diagnostics,
            &mut shed,
        );
        for entry in &entries[..4] {
            assert_eq!(entry.quads.len(), MAX_QUADS_PER_WINDOW);
            assert!(entry.reservation.is_some());
        }
        assert!(matches!(entries[4].phase, Phase::ResourceShed));
        assert!(entries[4].quads.is_empty());
        assert!(entries[4].reservation.is_none());
        assert_eq!(shed, 1);
        assert!(revision > 0);
        assert!(update.visual_changed);
        assert!(update.scheduling_bounds.is_some());
        let total: usize = entries.iter().map(|e| e.quads.len()).sum();
        assert_eq!(total, MAX_QUADS_TOTAL);
        assert!(diagnostics
            .iter()
            .any(|d| d.code == OrnamentDiagnosticCode::QuadLimit && d.window_id == Some(14)));

        // A single per-window overflow is shed whole; later lower-size entries
        // are preserved with their complete quad sets.
        let mut entries = vec![
            dummy_entry(1, 0, MAX_QUADS_PER_WINDOW + 1),
            dummy_entry(2, 1, 100),
        ];
        let mut update = OrnamentUpdate::default();
        let mut revision = 0u64;
        let mut diagnostics = [EMPTY_DIAGNOSTIC; MAX_ORNAMENT_DIAGNOSTICS];
        let mut shed = 0u64;
        enforce_global_quads(
            &mut entries,
            screen,
            &mut update,
            &mut revision,
            &mut diagnostics,
            &mut shed,
        );
        assert!(matches!(entries[0].phase, Phase::ResourceShed));
        assert!(entries[0].quads.is_empty());
        assert_eq!(entries[1].quads.len(), 100);
        assert_eq!(shed, 1);
        let total: usize = entries.iter().map(|e| e.quads.len()).sum();
        assert_eq_bounded(total);
    }

    fn assert_eq_bounded(total: usize) {
        assert_eq!(total, 100);
        assert!(total <= MAX_QUADS_TOTAL);
    }

    #[test]
    fn emitted_overflow_sheds_only_the_affected_entry() {
        let screen = rect(0, 0, 640, 480);
        let mut entry = dummy_entry(7, 0, 2);
        let mut scratch = vec![dummy_quad(0); MAX_QUADS_PER_WINDOW + 1];
        let mut update = OrnamentUpdate::default();
        let mut revision = 0u64;
        let mut diagnostics = [EMPTY_DIAGNOSTIC; MAX_ORNAMENT_DIAGNOSTICS];
        let mut shed = 0u64;
        let ok = apply_emitted_quads(
            &mut entry,
            &mut scratch,
            screen,
            &mut update,
            &mut revision,
            &mut diagnostics,
            &mut shed,
        );
        assert!(!ok);
        assert!(matches!(entry.phase, Phase::ResourceShed));
        assert!(entry.quads.is_empty());
        assert!(entry.reservation.is_none());
        assert!(scratch.is_empty());
        assert_eq!(shed, 1);
        assert!(update.visual_changed);
        assert!(diagnostics
            .iter()
            .any(|d| d.code == OrnamentDiagnosticCode::QuadLimit && d.window_id == Some(7)));

        // A generator allocation beyond its reservation sheds the entry with a
        // generator-budget diagnostic (global totals are checked separately in
        // the deterministic back-to-front enforcement pass).
        let ctx = ThemeContext {
            id: 8,
            outer: rect(100, 100, 200, 200),
            screen,
            theme: OrnamentTheme::Moss,
            pillar_ledges: PillarLedges::Windows,
            pillar_fade: PillarFade::BayerDither,
            vine_sway: false,
            ledges: &[],
        };
        let generator = ThemeDispatch::new(OrnamentTheme::Moss, &ctx).unwrap();
        let mut entry = dummy_entry(8, 0, 0);
        entry.generator = Some(generator);
        entry.reservation = Some(ResourceRequest {
            bytes: 0,
            grid_bytes: 0,
        });
        let mut scratch = vec![dummy_quad(1)];
        let mut update = OrnamentUpdate::default();
        let mut revision = 0u64;
        let mut diagnostics = [EMPTY_DIAGNOSTIC; MAX_ORNAMENT_DIAGNOSTICS];
        let mut shed = 0u64;
        let ok = apply_emitted_quads(
            &mut entry,
            &mut scratch,
            screen,
            &mut update,
            &mut revision,
            &mut diagnostics,
            &mut shed,
        );
        assert!(!ok);
        assert!(matches!(entry.phase, Phase::ResourceShed));
        assert!(entry.quads.is_empty());
        assert!(entry.generator.is_none());
        assert!(entry.reservation.is_none());
        assert_eq!(shed, 1);
        assert!(diagnostics.iter().any(
            |d| d.code == OrnamentDiagnosticCode::GeneratorBudget && d.window_id == Some(8)
        ));
    }

    #[test]
    fn global_cap_sheds_upper_when_lower_grows_into_prefilled_cap_without_retry() {
        let screen = rect(0, 0, 640, 480);
        // Lower z=0 starts empty; upper z=1..=4 already fill the global cap.
        let mut entries: Vec<Entry> = (0..5)
            .map(|i| {
                dummy_entry(
                    20 + i as u32,
                    i as u32,
                    if i == 0 { 0 } else { MAX_QUADS_PER_WINDOW },
                )
            })
            .collect();
        // Lower window grows into a complete full-size set.
        entries[0].quads = (0..MAX_QUADS_PER_WINDOW).map(dummy_quad).collect();
        let mut update = OrnamentUpdate::default();
        let mut revision = 0u64;
        let mut diagnostics = [EMPTY_DIAGNOSTIC; MAX_ORNAMENT_DIAGNOSTICS];
        let mut shed = 0u64;
        enforce_global_quads(
            &mut entries,
            screen,
            &mut update,
            &mut revision,
            &mut diagnostics,
            &mut shed,
        );
        // Lower z=0 and z=1..=3 win; the highest accepted entry z=4 is shed whole.
        for entry in &entries[..4] {
            assert_eq!(entry.quads.len(), MAX_QUADS_PER_WINDOW);
            assert!(!matches!(entry.phase, Phase::ResourceShed));
            assert!(entry.reservation.is_some());
        }
        assert!(matches!(entries[4].phase, Phase::ResourceShed));
        assert!(entries[4].quads.is_empty());
        assert!(entries[4].reservation.is_none());
        let total: usize = entries.iter().map(|e| e.quads.len()).sum();
        assert_eq!(total, MAX_QUADS_TOTAL);
        assert_eq!(shed, 1);
        assert!(revision > 0);
        assert!(update.visual_changed);
        assert!(update.scheduling_bounds.is_some());
        let diag = diagnostics
            .iter()
            .find(|d| d.window_id == Some(24))
            .expect("upper shed diagnostic");
        assert_eq!(diag.code, OrnamentDiagnosticCode::QuadLimit);
        assert_eq!(diag.count, 1);

        // A repeated enforcement pass over the already-shed terminal entry is a
        // no-op: no retry, no extra diagnostic count, no revision/bounds churn.
        let mut update2 = OrnamentUpdate::default();
        let mut revision2 = 0u64;
        let mut shed2 = 0u64;
        let before_total = total;
        enforce_global_quads(
            &mut entries,
            screen,
            &mut update2,
            &mut revision2,
            &mut diagnostics,
            &mut shed2,
        );
        assert_eq!(
            entries.iter().map(|e| e.quads.len()).sum::<usize>(),
            before_total
        );
        assert_eq!(shed2, 0);
        assert!(!update2.visual_changed);
        assert_eq!(revision2, 0);
        let diag = diagnostics
            .iter()
            .find(|d| d.window_id == Some(24))
            .expect("coalesced diagnostic");
        assert_eq!(diag.count, 1);
    }

    #[test]
    fn tick_global_quad_overflow_preserves_lower_z_pillars_and_sheds_only_upper() {
        let screen = rect(0, 0, 13_000, 700);
        let outer = rect(100, 100, 12_100, 300);
        let config = Ornaments {
            enable: true,
            dwell_delay_ms: 0,
            growth_tick_ms: 250,
            default_theme: OrnamentTheme::Pillars,
            pillar_ledges: PillarLedges::ScreenBottom,
            pillar_fade: PillarFade::SmoothAlpha,
            vine_sway: false,
        };
        let mut manager = RioOrnamentManager::with_config(config);
        let ids: Vec<WinId> = (0..18u32).map(|i| 117 - i).collect(); // reverse ID order
        let snapshots: Vec<OrnamentWindowSnapshot<'_>> = ids
            .iter()
            .enumerate()
            .map(|(z, &id)| OrnamentWindowSnapshot {
                id,
                outer,
                z_position: z as u32,
                label: "plain",
                interacting: false,
            })
            .collect();
        let base = 500_000u64;
        let update = manager.reconcile(&snapshots, screen, base);
        assert!(!update.visual_changed);
        assert_eq!(manager.resource_stats().windows, 18);
        assert_eq!(manager.next_deadline(), Some(base));

        let mut now = base;
        let _ = manager.tick(now, screen);
        assert_eq!(manager.resource_stats().windows, 18);
        assert!(manager.resource_stats().quads <= MAX_QUADS_TOTAL);
        for &id in &ids {
            assert!(!manager.quads_for_window(id).is_empty());
        }

        let mut overflow_seen = false;
        for _ in 0..200 {
            let Some(deadline) = manager.next_deadline() else {
                break;
            };
            now = deadline.max(now);
            let before_rev = manager.visual_revision();
            let update = manager.tick(now, screen);
            let after_rev = manager.visual_revision();
            if update.visual_changed {
                assert_eq!(after_rev, before_rev + 1);
            } else {
                assert_eq!(after_rev, before_rev);
            }
            let stats = manager.resource_stats();
            assert!(stats.windows <= MAX_ORNAMENTED_WINDOWS);
            assert!(stats.bytes <= MAX_ORNAMENT_MEMORY_BYTES_TOTAL);
            assert!(stats.grid_bytes <= MAX_OCCUPANCY_GRID_BYTES_TOTAL);
            assert!(stats.quads <= MAX_QUADS_TOTAL);
            if !overflow_seen && stats.shed == 1 {
                overflow_seen = true;
                assert!(update.visual_changed);
                assert!(update.scheduling_bounds.is_some());
                let bounds = update.scheduling_bounds.unwrap();
                assert!(screen.contains_rect(bounds));
                assert_eq!(stats.windows, 17);
                for &id in &ids[..17] {
                    assert!(
                        !manager.quads_for_window(id).is_empty(),
                        "lower-Z window {id} must be preserved"
                    );
                }
                assert!(manager.quads_for_window(ids[17]).is_empty());
                let diags = manager.take_diagnostics();
                assert!(diags.len() <= MAX_ORNAMENT_DIAGNOSTICS);
                assert!(diags.iter().any(|d| {
                    d.code == OrnamentDiagnosticCode::QuadLimit
                        && d.window_id == Some(ids[17])
                        && d.count == 1
                }));
            }
        }
        assert!(overflow_seen, "18 Pillars windows must overflow global cap");
        assert_eq!(manager.resource_stats().windows, 17);
        assert_eq!(manager.resource_stats().shed, 1);
        assert!(manager.resource_stats().quads <= MAX_QUADS_TOTAL);
        for &id in &ids[..17] {
            let quads = manager.quads_for_window(id);
            assert!(!quads.is_empty());
            assert_valid_manager_quads(quads, outer, screen);
        }
        assert!(manager.quads_for_window(ids[17]).is_empty());
        assert_eq!(manager.next_deadline(), None);
        assert!(manager.take_diagnostics().is_empty());

        // Terminal ResourceShed upper window never retries on later timers.
        let rev = manager.visual_revision();
        let update = manager.tick(now + 10_000_000, screen);
        assert!(!update.visual_changed);
        assert_eq!(manager.visual_revision(), rev);
        assert_eq!(manager.resource_stats().windows, 17);
        assert_eq!(manager.resource_stats().shed, 1);
        assert!(manager.quads_for_window(ids[17]).is_empty());
        assert!(manager.take_diagnostics().is_empty());
        assert_eq!(manager.next_deadline(), None);
    }

    fn assert_valid_manager_quads(quads: &[OrnamentQuad], outer: Rectangle, screen: Rectangle) {
        let outer = outer.canonical();
        let screen = screen.canonical();
        assert!(quads.len() <= MAX_QUADS_PER_WINDOW);
        for quad in quads {
            assert!(!quad.rect.is_empty());
            assert!(quad.rect.intersect(outer).is_none());
            assert!(screen.contains_rect(quad.rect));
        }
    }

    #[test]
    fn diagnostics_coalesce_same_code_and_window_and_stay_bounded() {
        let mut diagnostics = [EMPTY_DIAGNOSTIC; MAX_ORNAMENT_DIAGNOSTICS];
        for _ in 0..7 {
            record_diag(&mut diagnostics, OrnamentDiagnosticCode::GridLimit, Some(4));
        }
        let active: Vec<_> = diagnostics.iter().filter(|d| d.count > 0).collect();
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].count, 7);
        assert_eq!(active[0].code, OrnamentDiagnosticCode::GridLimit);
        assert_eq!(active[0].window_id, Some(4));

        record_diag(&mut diagnostics, OrnamentDiagnosticCode::GridLimit, None);
        for id in 0..100u32 {
            record_diag(&mut diagnostics, OrnamentDiagnosticCode::WindowLimit, Some(id));
        }
        let active: Vec<_> = diagnostics.iter().filter(|d| d.count > 0).collect();
        assert_eq!(active.len(), MAX_ORNAMENT_DIAGNOSTICS);
        assert!(active.iter().all(|d| d.count > 0));
        let summed: u64 = active.iter().map(|d| d.count as u64).sum();
        assert!(summed <= 7 + 1 + 100);
    }
}
