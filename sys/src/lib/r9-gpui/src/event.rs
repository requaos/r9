//! Mouse, chord and key dispatch in the shape GPUI expects.

use r9_draw::Rectangle;
use r9_draw::input::{BUTTON_1, BUTTON_2, BUTTON_3, KeyEvent, MouseEvent};
pub use r9_draw::scroll::ScrollLines;

use crate::geometry::{Pixels, Point, px};
use crate::keymap::{KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, key_event_to_keystroke};

/// A GPUI mouse button.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

/// A pointer move.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MouseMoveEvent {
    pub position: Point<Pixels>,
    pub pressed_button: Option<MouseButton>,
    pub modifiers: Modifiers,
}

/// A button press.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MouseDownEvent {
    pub button: MouseButton,
    pub position: Point<Pixels>,
    pub modifiers: Modifiers,
    pub click_count: usize,
    pub first_mouse: bool,
}

/// A button release.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MouseUpEvent {
    pub button: MouseButton,
    pub position: Point<Pixels>,
    pub modifiers: Modifiers,
    pub click_count: usize,
}

/// A scroll delta.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum ScrollDelta {
    Lines { x: f32, y: f32 },
    Pixels { x: f32, y: f32 },
}

/// The phase a touch or wheel gesture is in.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum TouchPhase {
    Started,
    #[default]
    Moved,
    Ended,
}

/// A wheel notification.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ScrollWheelEvent {
    pub position: Point<Pixels>,
    pub delta: ScrollDelta,
    pub modifiers: Modifiers,
    pub touch_phase: TouchPhase,
}

/// The Plan 9 three-button meanings.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum Chord {
    /// `1+2`: cut / snarf the selection.
    Snarf,
    /// `1+3`: paste.
    Paste,
    /// `2`: execute.
    Exec,
    /// `3`: plumb / sweep.
    Plumb,
}

impl Chord {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Snarf => "1+2",
            Self::Paste => "1+3",
            Self::Exec => "2",
            Self::Plumb => "3",
        }
    }
}

/// A recognized chord transition.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ChordEvent {
    pub chord: Chord,
    pub position: Point<Pixels>,
    pub msec: u32,
}

/// The raw bitmask transition behind one packet.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ChordTransition {
    pub previous: i32,
    pub current: i32,
    pub pressed: i32,
    pub released: i32,
    pub chord: Option<Chord>,
}

/// Tracks the simultaneous Plan 9 button bitmask across 49-byte packets.
#[derive(Clone, Debug, Default)]
pub struct ChordTracker {
    previous: i32,
    active: Option<Chord>,
}

impl ChordTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn previous(&self) -> i32 {
        self.previous
    }

    pub fn active(&self) -> Option<Chord> {
        self.active
    }

    /// Consume one packet and classify the transition.
    pub fn update(&mut self, buttons: i32, _msec: u32) -> ChordTransition {
        const MASK: i32 = BUTTON_1 | BUTTON_2 | BUTTON_3;
        let previous = self.previous & MASK;
        let current = buttons & MASK;
        let pressed = current & !previous;
        let released = previous & !current;

        if released != 0 {
            self.active = None;
        }

        let chord = if pressed != 0 && self.active.is_none() {
            let candidate = match current {
                v if v == (BUTTON_1 | BUTTON_2) => Some(Chord::Snarf),
                v if v == (BUTTON_1 | BUTTON_3) => Some(Chord::Paste),
                v if v == BUTTON_2 => Some(Chord::Exec),
                v if v == BUTTON_3 => Some(Chord::Plumb),
                _ => None,
            };
            if let Some(chord) = candidate {
                self.active = Some(chord);
            }
            candidate
        } else {
            None
        };

        self.previous = current;
        ChordTransition { previous, current, pressed, released, chord }
    }
}

/// Double-click / triple-click counting within 400 ms and 5 px.
#[derive(Clone, Debug, Default)]
pub struct ClickDetector {
    last_button: Option<MouseButton>,
    last_position: Option<Point<Pixels>>,
    last_msec: u32,
    count: usize,
}

impl ClickDetector {
    pub fn record_press(
        &mut self,
        button: MouseButton,
        position: Point<Pixels>,
        msec: u32,
    ) -> usize {
        let repeat = self.last_button == Some(button)
            && self.last_position.is_some_and(|last| last.distance_to(position) <= 5.0)
            && msec.wrapping_sub(self.last_msec) <= 400;
        self.count = if repeat { self.count + 1 } else { 1 };
        self.last_button = Some(button);
        self.last_position = Some(position);
        self.last_msec = msec;
        self.count
    }

    pub fn count(&self) -> usize {
        self.count.max(1)
    }
}

/// A translated platform input event.
#[derive(Clone, Debug, PartialEq)]
pub enum PlatformEvent {
    MouseMove(MouseMoveEvent),
    MouseDown(MouseDownEvent),
    MouseUp(MouseUpEvent),
    ScrollWheel(ScrollWheelEvent),
    Chord(ChordEvent),
    KeyDown(KeyDownEvent),
    KeyUp(KeyUpEvent),
}

/// The per-window input state machine.
#[derive(Clone, Debug)]
pub struct EventLoop {
    tracker: ChordTracker,
    clicks: ClickDetector,
    origin: Point<i32>,
    scale_factor: f32,
    position: Point<Pixels>,
    // Pointer modifiers come only from a real modifier source, never key runes.
    pointer_modifiers: Modifiers,
    scroll_lines: ScrollLines,
    viewport_rows: u64,
}

impl Default for EventLoop {
    fn default() -> Self {
        Self::new()
    }
}

impl EventLoop {
    pub fn new() -> Self {
        Self {
            tracker: ChordTracker::new(),
            clicks: ClickDetector::default(),
            origin: Point::new(0, 0),
            scale_factor: 1.0,
            position: Point::new(px(0.0), px(0.0)),
            pointer_modifiers: Modifiers::default(),
            scroll_lines: ScrollLines::STANDALONE,
            viewport_rows: 0,
        }
    }

    /// Set the device-space window origin and DPI scale.
    pub fn set_geometry(&mut self, origin: Point<i32>, scale_factor: f32) {
        self.origin = origin;
        self.scale_factor = if scale_factor > 0.0 { scale_factor } else { 1.0 };
    }

    pub fn set_window_rect(&mut self, rect: Rectangle, scale_factor: f32) {
        self.set_geometry(Point::new(rect.min.x, rect.min.y), scale_factor);
    }

    pub fn position(&self) -> Point<Pixels> {
        self.position
    }

    /// The modifiers attached to pointer events.
    pub fn modifiers(&self) -> Modifiers {
        self.pointer_modifiers
    }

    /// Replace pointer modifiers from a real modifier source (e.g. `#i/mousex`).
    pub fn set_pointer_modifiers(&mut self, modifiers: Modifiers) {
        self.pointer_modifiers = modifiers;
    }

    /// Lines per wheel detent; `rio` publishes it as `/dev/scroll`.
    pub fn set_scroll_lines(&mut self, lines: ScrollLines) {
        self.scroll_lines = lines;
    }

    pub fn scroll_lines(&self) -> ScrollLines {
        self.scroll_lines
    }

    /// Client viewport height in text rows, used by [`ScrollLines::Page`].
    pub fn set_viewport_rows(&mut self, rows: u64) {
        self.viewport_rows = rows;
    }

    pub fn chord_tracker(&self) -> &ChordTracker {
        &self.tracker
    }

    /// A device point in window-local pixels, as events report it.
    pub fn local_position(&self, xy: r9_draw::Point) -> Point<Pixels> {
        let scale = self.scale_factor;
        Point::new(
            px((xy.x - self.origin.x) as f32 / scale),
            px((xy.y - self.origin.y) as f32 / scale),
        )
    }

    /// Translate one 49-byte `/dev/mouse` record.
    pub fn push_mouse(&mut self, packet: MouseEvent) -> Vec<PlatformEvent> {
        let position = self.local_position(packet.xy);
        let mut events = Vec::with_capacity(6);
        let modifiers = self.pointer_modifiers;

        if position != self.position {
            self.position = position;
            events.push(PlatformEvent::MouseMove(MouseMoveEvent {
                position,
                pressed_button: pressed_button(packet.buttons),
                modifiers,
            }));
        }

        let transition = self.tracker.update(packet.buttons, packet.msec);
        if let Some(chord) = transition.chord {
            events.push(PlatformEvent::Chord(ChordEvent { chord, position, msec: packet.msec }));
        }

        for (mask, button) in button_masks() {
            if transition.pressed & mask != 0 {
                let click_count = self.clicks.record_press(button, position, packet.msec);
                events.push(PlatformEvent::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                }));
            }
            if transition.released & mask != 0 {
                events.push(PlatformEvent::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count: self.clicks.count(),
                }));
            }
        }

        // Button edges first, then exactly one wheel step for the pulse.
        let direction = packet.scroll_direction();
        if direction != 0 {
            let y = self.scroll_lines.lines_for(self.viewport_rows) as f32 * direction as f32;
            events.push(PlatformEvent::ScrollWheel(ScrollWheelEvent {
                position,
                delta: ScrollDelta::Lines { x: 0.0, y },
                modifiers,
                touch_phase: TouchPhase::Moved,
            }));
        }

        events
    }

    /// Translate one raw `/dev/cons` key event.
    pub fn push_key(&mut self, event: KeyEvent) -> PlatformEvent {
        let keystroke = key_event_to_keystroke(event);
        if event.pressed {
            PlatformEvent::KeyDown(KeyDownEvent {
                text: keystroke.key_char.clone(),
                is_held: false,
                keystroke,
            })
        } else {
            PlatformEvent::KeyUp(KeyUpEvent { keystroke })
        }
    }

    /// Simulate a key press with a literal rune (used by tests and tests
    /// of paste paths that bypass `/dev/cons`).
    pub fn push_rune(&mut self, rune: char) -> PlatformEvent {
        self.push_key(KeyEvent::down(rune))
    }

    pub fn keystroke_for(rune: char) -> Keystroke {
        crate::keymap::rune_to_keystroke(rune)
    }
}

fn button_masks() -> [(i32, MouseButton); 3] {
    [(BUTTON_1, MouseButton::Left), (BUTTON_2, MouseButton::Middle), (BUTTON_3, MouseButton::Right)]
}

fn pressed_button(buttons: i32) -> Option<MouseButton> {
    if buttons & BUTTON_1 != 0 {
        Some(MouseButton::Left)
    } else if buttons & BUTTON_2 != 0 {
        Some(MouseButton::Middle)
    } else if buttons & BUTTON_3 != 0 {
        Some(MouseButton::Right)
    } else {
        None
    }
}
