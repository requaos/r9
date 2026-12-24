//! Shared explicit `Layout -> Prepaint -> Paint` phase gate for rio presenters.
//!
//! Phase ownership is deliberately narrow:
//! - **Layout** computes complete geometry, stacking, clips, and hitbox
//!   declarations for the retained desktop state. It never rasterizes, touches
//!   an atlas, or calls a presenter.
//! - **Prepaint** resolves text/atlas work, effective clip rectangles, and
//!   hitboxes and emits the complete scene/frame plan. It never renders to a
//!   target or presents/flips.
//! - **Paint** executes the complete-target render/upload/flip through the
//!   presenter or surface. It is the only place production code may call
//!   `ScenePresenter::render` or emit surface presentation operations.
//!
//! Production entry points gate scheduling before beginning a frame; idle
//! frames run none of the phases. A frame ticket is required for every phase
//! and phases must be entered in order, so callers cannot paint without first
//! running layout and prepaint.

use std::fmt;

use r9_draw::Rectangle;
use r9_gpui::{Hitbox, LayoutHitbox};

/// Hitbox id for the desktop context menu.
pub const MENU_HITBOX_ID: u32 = u32::MAX - 1;
/// Hitbox id for the sweep/drag outline overlay.
pub const SWEEP_HITBOX_ID: u32 = u32::MAX - 2;
/// Hitbox id for the software cursor overlay.
pub const CURSOR_HITBOX_ID: u32 = u32::MAX - 3;

const PHASE_LOG_LIMIT: usize = 512;

/// One observable frame phase.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FramePhase {
    Layout,
    Prepaint,
    Paint,
}

impl fmt::Display for FramePhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Layout => f.write_str("layout"),
            Self::Prepaint => f.write_str("prepaint"),
            Self::Paint => f.write_str("paint"),
        }
    }
}

/// Ticket identifying one scheduled frame admitted by the phase gate.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PhaseTicket {
    pub sequence: u64,
}

/// One entry in the bounded phase log.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PhaseEntry {
    pub sequence: u64,
    pub phase: FramePhase,
}

/// Counting snapshot for a [`PhaseGate`].
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct PhaseCounts {
    pub layout_phases: u64,
    pub prepaint_phases: u64,
    pub paint_phases: u64,
}

/// Phase-order failures. Production always drives the gate in order; these
/// exist so a bypassed or out-of-order phase is rejected rather than drawn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PhaseOrderError {
    NoActiveFrame(FramePhase),
    TicketMismatch { expected: u64, got: u64 },
    PhaseOutOfOrder { expected: FramePhase, current: Option<FramePhase>, attempted: FramePhase },
}

impl fmt::Display for PhaseOrderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoActiveFrame(phase) => {
                write!(f, "frame phases: {phase} without an active frame")
            }
            Self::TicketMismatch { expected, got } => {
                write!(f, "frame phases: ticket {got} does not match active frame {expected}")
            }
            Self::PhaseOutOfOrder { expected, current, attempted } => write!(
                f,
                "frame phases: cannot run {attempted} in phase {current:?} (expected {expected})"
            ),
        }
    }
}

impl std::error::Error for PhaseOrderError {}

#[derive(Clone, Debug)]
struct ActivePhase {
    ticket: PhaseTicket,
    phase: Option<FramePhase>,
}

/// Shared phase gate for rio production presenters.
///
/// Scheduling (snapshot/damage/tracker decisions) admits a frame with
/// [`begin`](Self::begin); the returned ticket is threaded through
/// [`layout`](Self::layout), [`prepaint`](Self::prepaint), and
/// [`paint`](Self::paint). The log is bounded; counters are exact.
#[derive(Clone, Debug, Default)]
pub struct PhaseGate {
    next_sequence: u64,
    active: Option<ActivePhase>,
    counts: PhaseCounts,
    log: Vec<PhaseEntry>,
}

impl PhaseGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin(&mut self) -> PhaseTicket {
        debug_assert!(self.active.is_none(), "one scheduled frame at a time");
        self.next_sequence = self.next_sequence.wrapping_add(1).max(1);
        let ticket = PhaseTicket { sequence: self.next_sequence };
        self.active = Some(ActivePhase { ticket, phase: None });
        ticket
    }

    pub fn layout(&mut self, ticket: PhaseTicket) -> Result<(), PhaseOrderError> {
        self.enter(ticket, None, FramePhase::Layout)?;
        if let Some(active) = self.active.as_mut() {
            active.phase = Some(FramePhase::Layout);
        }
        self.counts.layout_phases += 1;
        self.record(ticket.sequence, FramePhase::Layout);
        Ok(())
    }

    pub fn prepaint(&mut self, ticket: PhaseTicket) -> Result<(), PhaseOrderError> {
        self.enter(ticket, Some(FramePhase::Layout), FramePhase::Prepaint)?;
        if let Some(active) = self.active.as_mut() {
            active.phase = Some(FramePhase::Prepaint);
        }
        self.counts.prepaint_phases += 1;
        self.record(ticket.sequence, FramePhase::Prepaint);
        Ok(())
    }

    pub fn paint(&mut self, ticket: PhaseTicket) -> Result<(), PhaseOrderError> {
        self.enter(ticket, Some(FramePhase::Prepaint), FramePhase::Paint)?;
        self.counts.paint_phases += 1;
        self.record(ticket.sequence, FramePhase::Paint);
        self.active = None;
        Ok(())
    }

    /// Drop an admitted frame without painting it (shutdown or error path).
    pub fn abort(&mut self) -> bool {
        self.active.take().is_some()
    }

    pub fn counts(&self) -> PhaseCounts {
        self.counts
    }

    pub fn log(&self) -> &[PhaseEntry] {
        &self.log
    }

    pub fn active_phase(&self) -> Option<FramePhase> {
        self.active.as_ref().and_then(|active| active.phase)
    }

    fn enter(
        &self,
        ticket: PhaseTicket,
        expected: Option<FramePhase>,
        attempted: FramePhase,
    ) -> Result<(), PhaseOrderError> {
        let Some(active) = &self.active else {
            return Err(PhaseOrderError::NoActiveFrame(attempted));
        };
        if active.ticket.sequence != ticket.sequence {
            return Err(PhaseOrderError::TicketMismatch {
                expected: active.ticket.sequence,
                got: ticket.sequence,
            });
        }
        let phase_ok = match expected {
            None => active.phase.is_none(),
            Some(phase) => active.phase == Some(phase),
        };
        if !phase_ok {
            return Err(PhaseOrderError::PhaseOutOfOrder {
                expected: expected.unwrap_or(FramePhase::Layout),
                current: active.phase,
                attempted,
            });
        }
        Ok(())
    }

    fn record(&mut self, sequence: u64, phase: FramePhase) {
        if self.log.len() >= PHASE_LOG_LIMIT {
            self.log.remove(0);
        }
        self.log.push(PhaseEntry { sequence, phase });
    }
}

/// Observable phase reporting shared by production presenters.
pub trait PhaseReport {
    fn phase_counts(&self) -> PhaseCounts;
    fn phase_log(&self) -> Vec<PhaseEntry>;
}

/// Resolve interactive hitbox declarations against the screen and a layer id.
pub fn resolve_hitboxes(hitboxes: &[LayoutHitbox], screen: Rectangle, layer: u32) -> Vec<Hitbox> {
    let screen = screen.canonical();
    if screen.is_empty() {
        return Vec::new();
    }
    hitboxes
        .iter()
        .filter_map(|hitbox| {
            let bounds = hitbox.bounds.canonical();
            if bounds.is_empty() {
                return None;
            }
            let effective = bounds.intersect(hitbox.clip.canonical())?.intersect(screen)?;
            if effective.is_empty() {
                return None;
            }
            Some(Hitbox { id: hitbox.id, layer, bounds, effective_clip: effective })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_rejects_out_of_order_and_tracks_exact_counts() {
        let mut gate = PhaseGate::new();
        assert_eq!(gate.layout(PhaseTicket { sequence: 1 }), Err(PhaseOrderError::NoActiveFrame(FramePhase::Layout)));
        let ticket = gate.begin();
        assert!(matches!(
            gate.paint(ticket),
            Err(PhaseOrderError::PhaseOutOfOrder { expected: FramePhase::Prepaint, .. })
        ));
        gate.layout(ticket).unwrap();
        assert!(matches!(
            gate.layout(ticket),
            Err(PhaseOrderError::PhaseOutOfOrder {
                expected: FramePhase::Layout,
                current: Some(FramePhase::Layout),
                attempted: FramePhase::Layout
            })
        ));
        assert!(matches!(
            gate.paint(ticket),
            Err(PhaseOrderError::PhaseOutOfOrder {
                expected: FramePhase::Prepaint,
                current: Some(FramePhase::Layout),
                attempted: FramePhase::Paint
            })
        ));
        gate.prepaint(ticket).unwrap();
        gate.paint(ticket).unwrap();
        assert_eq!(
            gate.counts(),
            PhaseCounts { layout_phases: 1, prepaint_phases: 1, paint_phases: 1 }
        );
        assert_eq!(
            gate.log(),
            &[
                PhaseEntry { sequence: 1, phase: FramePhase::Layout },
                PhaseEntry { sequence: 1, phase: FramePhase::Prepaint },
                PhaseEntry { sequence: 1, phase: FramePhase::Paint },
            ]
        );
    }

    #[test]
    fn resolve_hitboxes_clips_and_drops_hidden_boxes() {
        let screen = Rectangle::from_coords(0, 0, 20, 20);
        let hitboxes = [
            LayoutHitbox::new(1, Rectangle::from_coords(-5, -5, 10, 10)),
            LayoutHitbox::new(2, Rectangle::from_coords(15, 15, 30, 30)).with_clip(Rectangle::from_coords(0, 0, 12, 12)),
            LayoutHitbox::new(3, Rectangle::from_coords(30, 30, 40, 40)),
        ];
        let resolved = resolve_hitboxes(&hitboxes, screen, 7);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].id, 1);
        assert_eq!(resolved[0].layer, 7);
        assert_eq!(resolved[0].effective_clip, Rectangle::from_coords(0, 0, 10, 10));
    }
}
