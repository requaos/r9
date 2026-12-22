//! Pure wheel scroll policy (design §5 "Wheel").
//!
//! The caller splits wheel pulses from held state (see [`crate::pointer`]),
//! processes button edges first, then asks [`ScrollPolicy::route`] where one
//! detent goes.  The policy never raises or focuses a window.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use r9_desktop_config::{InputSpec, ScrollStep};
use r9_draw::geom::Point;
use r9_draw::input::MouseEvent;

use crate::pointer::{LogicalSample, WHEEL_DOWN, WHEEL_UP, Wheel};
use crate::window::WinId;

/// The resolved `input.scroll` settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollPolicy {
    pub step: ScrollStep,
    pub invert: bool,
    pub follows_pointer: bool,
}

impl Default for ScrollPolicy {
    fn default() -> Self {
        Self { step: ScrollStep::Lines(1), invert: false, follows_pointer: true }
    }
}

/// Where the pointer and focus are when a detent arrives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WheelContext {
    /// A `rio` menu, sweep or border grab is in progress.
    pub modal: bool,
    /// The sink capturing the current button gesture.
    pub captured: Option<WinId>,
    /// The topmost visible window under the pointer.
    pub hovered: Option<WinId>,
    pub focused: Option<WinId>,
}

/// A native console's scroll geometry, in wrapped rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConsoleView {
    pub visible_rows: usize,
    /// Rows above live currently scrolled back.
    pub scrollback: usize,
    /// Wrapped history rows above the live view.
    pub max_scrollback: usize,
}

/// What a candidate window does with a wheel detent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelTarget {
    Console(ConsoleView),
    /// A client owning `/dev/mouse`; it applies its own line policy.
    Gui,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WheelOutcome {
    /// Negative scrolls toward older text, positive toward live.
    ConsoleScroll {
        win: WinId,
        delta_rows: i32,
    },
    /// Send [`pulse_records`] to `win`: one pulse then its held mask.
    ForwardPulse {
        win: WinId,
        wheel: Wheel,
        held: u8,
    },
    Consumed,
}

impl ScrollPolicy {
    pub fn new(spec: &InputSpec) -> Self {
        Self {
            step: spec.lines_per_step,
            invert: spec.invert,
            follows_pointer: spec.follows_pointer,
        }
    }

    /// Route one detent.  `held` is the logical mask owned by the captured
    /// sink; `target` describes a visible window or returns `None`.
    pub fn route(
        &self,
        ctx: &WheelContext,
        wheel: Wheel,
        held: u8,
        target: impl Fn(WinId) -> Option<WheelTarget>,
    ) -> WheelOutcome {
        if ctx.modal {
            return WheelOutcome::Consumed;
        }
        let pick = |id: Option<WinId>| id.and_then(|w| target(w).map(|t| (w, t)));
        let chosen = if ctx.captured.is_some() {
            pick(ctx.captured)
        } else if self.follows_pointer {
            pick(ctx.hovered).or_else(|| pick(ctx.focused))
        } else {
            pick(ctx.focused)
        };
        let Some((win, kind)) = chosen else {
            return WheelOutcome::Consumed;
        };
        let wheel = if self.invert { flip(wheel) } else { wheel };
        match kind {
            WheelTarget::Gui => {
                let held = if ctx.captured == Some(win) { held & 7 } else { 0 };
                WheelOutcome::ForwardPulse { win, wheel, held }
            }
            WheelTarget::Console(view) => match self.console_rows(wheel, &view) {
                0 => WheelOutcome::Consumed,
                delta_rows => WheelOutcome::ConsoleScroll { win, delta_rows },
            },
        }
    }

    fn console_rows(&self, wheel: Wheel, v: &ConsoleView) -> i32 {
        let rows = match self.step {
            ScrollStep::Lines(n) => n.max(1),
            ScrollStep::Page => saturate_u64(v.visible_rows.saturating_sub(1)).max(1),
        };
        let room = match wheel {
            Wheel::Up => v.max_scrollback.saturating_sub(v.scrollback),
            Wheel::Down => v.scrollback.min(v.max_scrollback),
        };
        let moved = i32::try_from(rows.min(saturate_u64(room))).unwrap_or(i32::MAX);
        match wheel {
            Wheel::Up => -moved,
            Wheel::Down => moved,
        }
    }
}

fn flip(w: Wheel) -> Wheel {
    match w {
        Wheel::Up => Wheel::Down,
        Wheel::Down => Wheel::Up,
    }
}

fn saturate_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The two `/dev/mouse` records for one forwarded detent: pulse, then restore.
pub fn pulse_records(wheel: Wheel, held: u8, xy: Point, msec: u32) -> [MouseEvent; 2] {
    let held = i32::from(held & 7);
    let bit = match wheel {
        Wheel::Up => WHEEL_UP,
        Wheel::Down => WHEEL_DOWN,
    } as i32;
    [
        MouseEvent { xy, buttons: held | bit, msec, resized: false },
        MouseEvent { xy, buttons: held, msec, resized: false },
    ]
}

/// True when `next` merely restores the mask after a routed `pulse`; drop it.
pub fn is_redundant_restore(pulse: &LogicalSample, next: &LogicalSample) -> bool {
    pulse.wheel.is_some()
        && next.wheel.is_none()
        && next.buttons == pulse.buttons
        && (next.x, next.y) == (pulse.x, pulse.y)
}

/// The per-window `scroll` file body: `N\n` or `page\n`.
pub fn render_scroll(step: ScrollStep) -> String {
    match step {
        ScrollStep::Lines(n) => format!("{}\n", n.max(1)),
        ScrollStep::Page => "page\n".to_owned(),
    }
}

type ScrollListener = Arc<dyn Fn() -> bool + Send + Sync>;

struct ScrollInner {
    value: AtomicU64,
    listeners: Mutex<Vec<ScrollListener>>,
}

/// One `linesPerStep` value shared by every window; `rio` updates it on reload.
#[derive(Clone)]
pub struct SharedScroll(Arc<ScrollInner>);

impl fmt::Debug for SharedScroll {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SharedScroll").field(&self.get()).finish()
    }
}

// 0 encodes page; valid line steps are positive.
const PAGE: u64 = 0;

impl SharedScroll {
    pub fn new(step: ScrollStep) -> Self {
        Self(Arc::new(ScrollInner {
            value: AtomicU64::new(encode(step)),
            listeners: Mutex::new(Vec::new()),
        }))
    }

    pub fn get(&self) -> ScrollStep {
        match self.0.value.load(Ordering::Acquire) {
            PAGE => ScrollStep::Page,
            n => ScrollStep::Lines(n),
        }
    }

    pub fn set(&self, step: ScrollStep) {
        let encoded = encode(step);
        if self.0.value.swap(encoded, Ordering::AcqRel) == encoded {
            return;
        }
        let mut listeners = self.0.listeners.lock().unwrap_or_else(|e| e.into_inner());
        listeners.retain(|listener| listener());
    }

    pub fn subscribe(&self, listener: ScrollListener) {
        self.0.listeners.lock().unwrap_or_else(|e| e.into_inner()).push(listener);
    }

    pub fn render(&self) -> String {
        render_scroll(self.get())
    }
}

impl Default for SharedScroll {
    fn default() -> Self {
        Self::new(ScrollStep::Lines(1))
    }
}

fn encode(step: ScrollStep) -> u64 {
    match step {
        ScrollStep::Lines(n) => n.max(1),
        ScrollStep::Page => PAGE,
    }
}
