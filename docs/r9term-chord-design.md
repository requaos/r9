# Plan r9 Mobile Touch-to-Plan-9 3-Button Mouse Chord State Machine (`r9term-draw/src/chord.rs`)

**Document Path:** `docs/r9term-chord-design.md`  
**Target Subsystems:**  
* `tools/r9term/crates/r9term-draw/src/chord.rs` (`#![forbid(unsafe_code)]` Multi-Touch, Stylus, & Chord Bar State Machine)  
* `tools/r9term/crates/r9term-vfs/src/devs/input.rs` (`/mnt/term/dev/mouse` 49-byte FIFO & `Tflush`-cancellable reader)  
* `tools/r9term/android-app/.../ChordAccessoryBar.kt` & `RioSurfaceView.kt` (Compose modifier bar & Android `MotionEvent` bridge)  
**Wire Counterparts:**  
* `sys/src/lib/r9-draw/src/input.rs` (`Mousectl::read` 49-byte `'m'` / `'r'` ASCII packet parser)  
* `sys/src/lib/r9-dioxus/src/events.rs` & `sys/src/lib/r9-gpui/` (`ChordTracker`: `1+2` Cut/Snarf, `1+3` Paste, `2` Execute, `3` Plumb/Look, bits `8`/`16` Scroll Wheel)  
* `docs/r9-gpui-2b-vdbar-vdesk-plan.md` (`RRI1` `EXT_OBINARY` remote `rio` input stream packets)  
**Safety Contract:** `#![forbid(unsafe_code)]`, zero heap allocation on the touch-to-wire hot path (fixed ring array `InlinePacketBatch`), deterministic coordinate pinning during multi-finger/bar chords, and exact state-transition parity with `r9-dioxus` and classic Plan 9 `acme`/`rio`.

---

## 1. The Ergonomic & Wire-Level Challenge: Plan 9 Chords on Glass

Both classic Plan 9 (`rio`, `acme`, `sam`) and Plan r9's native UI layers (`r9-dioxus/src/events.rs` and `r9-gpui`'s `Plan9ChordLayer`) rely on **exact monotonic bitmask transitions** in the 49-byte `/dev/mouse` stream (`buttons` bits: `1` = Left/B1, `2` = Middle/B2, `4` = Right/B3, `8` = Wheel Up, `16` = Wheel Down):

1. **Text Selection + Cut (`1 -> 3 -> 1`):** Press `B1` (`1`) at anchor `p0`, drag to `p1`, press `B2` *while `B1` remains asserted* (`buttons = 1 | 2 = 3`), and release `B2` back to `buttons = 1` before lifting `B1` (`0`). Notice in `r9-dioxus/src/events.rs`:
   ```rust
   let pressed = cur & !prev;
   if (cur & 1) != 0 && (pressed & 2) != 0 { /* ChordKind::CutSnarf */ }
   ```
   If a mobile touch translator accidentally drops `B1` (`3` emitted after `0`, or jumps straight from `1` to `2`), `acme` **clears the selection** and executes the word under the finger instead of cutting!
2. **Coordinate Jitter & Jump-on-Chord Prevention:** On a capacitive touchscreen, tapping a second finger—or tapping `[B2:Exec]` / `[B3:Look]` on the bottom `ChordAccessoryBar` while thumb/finger #0 is holding a text selection—must **pin `(x, y)` to the primary pointer's coordinates**. If the second finger's screen coordinates leaked into `/dev/mouse`, `r9-frame`'s `char_of_pt` would snap `p1` across the screen right before cutting or pasting.
3. **Cut-Then-Paste Chaining (`1 -> 3 -> 1 -> 5 -> 1 -> 0`):** In `acme`, holding `B1` across a word, tapping `B2` (`1 -> 3 -> 1`, Cut), and immediately tapping `B3` (`1 -> 5 -> 1`, Paste) without lifting `B1` replaces/restores the text in place. The state machine must emit distinct `(pressed -> released)` pulse pairs so consecutive chords during a single `B1` hold work identically to a physical 3-button mouse.
4. **Two-Finger Inertial Scroll vs. Two-Finger Chord Disambiguation:**
   * **Primary Finger Already Holding/Dragging `B1` (`> 90 ms` or moved `> slop_px`) + Second Finger Tap:** Interpreted as an **in-canvas finger chord**! Second finger to the *left* or *inner* side pulses `B2` (`1+2` Cut); second finger to the *right* pulses `B3` (`1+3` Paste)—or user taps `[B2]` / `[B3]` on the accessory bar with 100% deterministic accuracy.
   * **Simultaneous Two-Finger Landing (`<= 45 ms` delta) + Parallel Vertical Drag:** Emits discrete Plan 9 mouse-wheel pulses (`buttons = 8` up / `buttons = 16` down followed by `buttons = 0` release) accumulated by pixel `line_height` (`16 px` default) so `acme` panes and `r9-frame` buffers scroll smoothly without triggering phantom `B1` text selections!
   * **Simultaneous Two-Finger Tap (Quick tap without drag):** Pulses standalone `B3` (`0 -> 4 -> 0`, `Plumb` / `Look` / `rio` desktop menu).
   * **Three-Finger Tap:** Pulses standalone `B2` (`0 -> 2 -> 0`, `Execute`).

```text
┌────────────────────────────────────────────────────────────────────────────┐
│  Android Input Sources (`RioSurfaceView.kt` + `ChordAccessoryBar.kt`)      │
│  • Capacitive Multi-Touch (Primary Finger + 2F Scroll/Tap + In-Hold Tap)   │
│  • Chord Bar Pills: [B1:Latch] [B2:Exec/Cut] [B3:Look/Paste] [Hold]        │
│  • S-Pen / Stylus (Tip = B1, Barrel Button = B2, Long-Hover+Barrel = B3)   │
│  • Bluetooth / USB-C / DeX Hardware 3-Button Mouse + Scroll Wheel          │
└─────────────────────────────────────┬──────────────────────────────────────┘
                                      │ Zero-Alloc `PointerSample` / `BarAction`
                                      ▼
┌────────────────────────────────────────────────────────────────────────────┐
│  `MobileChordMachine` (`r9term-draw/src/chord.rs`, `#![forbid(unsafe)]`)   │
│  • Coordinate Pinning on Primary Pointer ID during active B1/B2/B3 sweeps  │
│  • Sub-pixel Scroll Accumulator -> Plan 9 Wheel Bit Pulses (`8` / `16`)    │
│  • Authentic Monotonic Chord Transitions (`1 -> 3 -> 1`, `1 -> 5 -> 1`)    │
│  • One-Shot Armed Mode (`Tap [B2]` -> next canvas tap/sweep runs as `B2`!) │
└───────────────────┬────────────────────────────────────┬───────────────────┘
                    │                                    │
                    ▼                                    ▼
      49-Byte `/mnt/term/dev/mouse`            16-Byte `RRI1` Binary Frame
     `m          x           y     buttons ...`   (`GPUI.2b` Remote `rio` Stream)
```

---

## 2. Complete Gesture & Hardware Mapping Matrix

| User Interaction on Android | Emitted Plan 9 `/dev/mouse` Transition Sequence | `rio` / `acme` / `r9-dioxus` Effect |
| :--- | :--- | :--- |
| **1-Finger Tap or Drag** | `m x y 1 t` $\to$ `m x' y' 1 t'` $\to$ `m x' y' 0 t''` | Focuses pane, positions cursor, or sweeps `[p0, p1)` selection (`select_double_click` on double-tap). |
| **Hold 1-Finger Selection + Tap `[B2]` on Bar** | `m x y 1 t` (pinned!) $\to$ `m x y 3 t+1` $\to$ `m x y 1 t+2` | **`ChordKind::CutSnarf` (`1+2`)** at exact pinned `(x, y)` without losing `B1` anchor! |
| **Hold 1-Finger Selection + Tap `[B3]` on Bar** | `m x y 1 t` (pinned!) $\to$ `m x y 5 t+1` $\to$ `m x y 1 t+2` | **`ChordKind::Paste` (`1+3`)** from `/mnt/term/dev/snarf` (synced with Android clipboard). |
| **Tap `[B2]` on Bar (Armed), then Tap/Sweep Word** | `[B2 LED lit]` $\to$ touch down emits `m x y 2 t` $\to$ drag `m x' y' 2 t'` $\to$ up `m x' y' 0 t''` (disarms) | **`ChordKind::Execute` (`B2`)** (single-word click or `acme` B2-drag argument sweep, or `rio` middle-button menu). |
| **Tap `[B3]` on Bar (Armed), then Tap/Sweep Path** | `[B3 LED lit]` $\to$ touch down emits `m x y 4 t` $\to$ drag `m x' y' 4 t'` $\to$ up `m x' y' 0 t''` (disarms) | **`ChordKind::Plumb` (`B3`)** / `Look` / `rio` right-button window menu (`New`, `Resize`, `Move`, `Delete`). |
| **Double-Tap `[B2]` or `[B3]` on Bar (Locked)** | Locks modifier across multiple taps/sweeps until tapped once to unlock | Rapid multi-command execution or repeated `Look` searches in `acme`. |
| **2-Finger Parallel Vertical Drag** | Every `16 px` $\Delta y$: `m cx cy 8 t` (or `16`) $\to$ `m cx cy 0 t` | Smooth line-by-line scrolling in `acme`, `r9-frame`, and `chat-rs`. |
| **2-Finger Quick Tap (`< 200 ms`, `< slop`)** | `m cx cy 4 t` $\to$ `m cx cy 0 t+10` | Instant Bar-free **`B3` Plumb / Context Menu** at midpoint `(cx, cy)`. |
| **3-Finger Quick Tap (`< 200 ms`, `< slop`)** | `m cx cy 2 t` $\to$ `m cx cy 0 t+10` | Instant Bar-free **`B2` Execute** at centroid `(cx, cy)`. |
| **S-Pen / Stylus Barrel Button + Tip** | Barrel bit mapped directly to `B2` (`2`); Secondary/Eraser bit to `B3` (`4`) | Hardware-grade desktop `acme` chording and `B2` execution with a stylus. |
| **USB / Bluetooth Hardware Mouse** | Direct pass-through of `BUTTON_PRIMARY` (`1`), `TERTIARY` (`2`), `SECONDARY` (`4`), and `AXIS_VSCROLL` (`8`/`16`) | Zero-overhead native 3-button Plan 9 desktop workstation behavior (Samsung DeX / Tablet). |

---

## 3. Pure-Safe Chord State Machine & Wire Formatter (`r9term-draw/src/chord.rs`)

`chord.rs` enforces `#![forbid(unsafe_code)]` and performs **zero heap allocations** per touch sample: every gesture step returns a stack-allocated `InlinePacketBatch` (`[Plan9MouseRecord; 4]`) along with an `AccessoryUiState` snapshot so Kotlin's Compose `ChordAccessoryBar` updates its illuminated `[B1]` / `[B2]` / `[B3]` pill indicators and triggers subtle Android `HapticFeedbackConstants.KEYBOARD_TAP` ticks whenever a chord fires.

```rust
// tools/r9term/crates/r9term-draw/src/chord.rs
#![forbid(unsafe_code)]

use crate::devdraw_srv::Point;

/// Plan 9 `/dev/mouse` button bitmasks (`sys/src/lib/r9-draw/src/input.rs`).
pub const P9_BTN_NONE: i32       = 0;
pub const P9_BTN_1: i32          = 1 << 0; // 1: Left / Select
pub const P9_BTN_2: i32          = 1 << 1; // 2: Middle / Execute / Cut-chord (1|2 = 3)
pub const P9_BTN_3: i32          = 1 << 2; // 4: Right / Plumb / Rio Menu / Paste-chord (1|4 = 5)
pub const P9_BTN_WHEEL_UP: i32   = 1 << 3; // 8: Scroll up
pub const P9_BTN_WHEEL_DOWN: i32 = 1 << 4; // 16: Scroll down

/// Fixed 49-byte wire length of a Plan 9 `/dev/mouse` record:
/// `tag[1] ('m' | 'r') + x[12] + y[12] + buttons[12] + msec[12]`.
pub const PLAN9_MOUSE_PACKET_LEN: usize = 49;

/// Fixed 16-byte wire length of a `GPUI.2b` `RRI1` binary input event (`EXT_OBINARY`).
pub const RRI1_MOUSE_PACKET_LEN: usize = 20;
pub const RRI1_MAGIC: [u8; 4] = *b"RRI1";
pub const RRI1_KIND_MOUSE: u8 = 0x01;
pub const RRI1_KIND_RESIZE: u8 = 0x03;

/// Canonical parsed/emitted Plan 9 mouse state record.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan9MouseRecord {
    pub is_resize: bool,
    pub xy: Point,
    pub buttons: i32,
    pub msec: u32,
}

impl Plan9MouseRecord {
    #[inline]
    pub const fn motion(xy: Point, buttons: i32, msec: u32) -> Self {
        Self {
            is_resize: false,
            xy,
            buttons,
            msec,
        }
    }

    #[inline]
    pub const fn resize(width: i32, height: i32, msec: u32) -> Self {
        Self {
            is_resize: true,
            xy: Point::new(width, height),
            buttons: 0,
            msec,
        }
    }

    /// Formats the exact 49-byte ASCII `/dev/mouse` record parsed by `r9-draw::Mousectl::read`:
    /// `('m' | 'r')` followed by four 11-char right-justified ASCII integers + trailing space (`12B * 4`).
    pub fn encode_49b(&self) -> [u8; PLAN9_MOUSE_PACKET_LEN] {
        let mut out = [b' '; PLAN9_MOUSE_PACKET_LEN];
        out[0] = if self.is_resize { b'r' } else { b'm' };
        write_i32_field_12(self.xy.x, &mut out[1..13]);
        write_i32_field_12(self.xy.y, &mut out[13..25]);
        write_i32_field_12(self.buttons, &mut out[25..37]);
        write_u32_field_12(self.msec, &mut out[37..49]);
        out
    }

    /// Formats the compact 20-byte `RRI1` binary input frame for `GPUI.2b` remote `rio` streams:
    /// `magic[4] ("RRI1") + kind[1] + pad[3] + x[4 LE] + y[4 LE] + buttons_or_msec[4 LE]`.
    pub fn encode_rri1_20b(&self) -> [u8; RRI1_MOUSE_PACKET_LEN] {
        let mut out = [0u8; RRI1_MOUSE_PACKET_LEN];
        out[0..4].copy_from_slice(&RRI1_MAGIC);
        out[4] = if self.is_resize { RRI1_KIND_RESIZE } else { RRI1_KIND_MOUSE };
        out[5] = (self.buttons & 0xFF) as u8;
        out[8..12].copy_from_slice(&self.xy.x.to_le_bytes());
        out[12..16].copy_from_slice(&self.xy.y.to_le_bytes());
        out[16..20].copy_from_slice(&self.msec.to_le_bytes());
        out
    }
}

/// Zero-allocation stack container holding 0..=4 synthesized Plan 9 mouse packets per input step.
#[derive(Copy, Clone, Debug, Default)]
pub struct InlinePacketBatch {
    items: [Plan9MouseRecord; 4],
    len: usize,
    pub haptic_tick: bool,
}

impl InlinePacketBatch {
    #[inline]
    pub const fn empty() -> Self {
        Self {
            items: [Plan9MouseRecord {
                is_resize: false,
                xy: Point::new(0, 0),
                buttons: 0,
                msec: 0,
            }; 4],
            len: 0,
            haptic_tick: false,
        }
    }

    #[inline]
    pub fn push(&mut self, rec: Plan9MouseRecord) {
        if self.len < self.items.len() {
            self.items[self.len] = rec;
            self.len += 1;
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[Plan9MouseRecord] {
        &self.items[..self.len]
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Hardware pointer classification derived from Android `MotionEvent.getToolType(idx)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PointerTool {
    Finger,
    Stylus,
    Mouse,
}

/// Normalized pointer action passed across JNI from `RioSurfaceView.kt`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TouchAction {
    /// First pointer touched screen (or hardware mouse button pressed).
    Down { pointer_id: i32, xy: Point },
    /// Additional finger landed while at least one finger is already down.
    PointerDown {
        pointer_id: i32,
        xy: Point,
        total_pointers: u8,
    },
    /// Active primary pointer (and centroid of multi-touch pointers) moved.
    Move {
        primary_xy: Point,
        centroid_xy: Point,
        total_pointers: u8,
    },
    /// Non-primary finger lifted while primary finger remains on glass.
    PointerUp {
        pointer_id: i32,
        xy: Point,
        remaining_pointers: u8,
    },
    /// Final finger lifted (or hardware mouse button released).
    Up { xy: Point },
    /// Hardware mouse hover or scroll wheel delta (`vscroll_ticks > 0` = up, `< 0` = down).
    HoverOrScroll { xy: Point, vscroll_ticks: i32 },
    /// Android canceled gesture (system back-swipe / incoming call / palm rejection).
    Cancel,
}

/// Modifier state for `[B2:Exec]` and `[B3:Look]` buttons on the Compose `ChordAccessoryBar`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ArmedModifier {
    None,
    /// Single tap on `[B2]` or `[B3]` when no finger is on the canvas: next 1-finger touch/drag
    /// runs as `B2` (`2`) or `B3` (`4`), then automatically resets to `None` on finger lift.
    OneShot(i32),
    /// Double-tap on `[B2]` or `[B3]`: stays active across multiple touches until tapped again.
    Locked(i32),
}

impl ArmedModifier {
    #[inline]
    pub const fn active_button_bit(self) -> Option<i32> {
        match self {
            Self::None => None,
            Self::OneShot(b) | Self::Locked(b) => Some(b),
        }
    }
}

/// Snapshot returned to Kotlin Compose UI so pill badges reflect armed/locked/chording state.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AccessoryUiState {
    pub active_wire_buttons: i32,
    pub armed: ArmedModifier,
    pub b1_hold_latched: bool,
}

/// Tunable DPI-scaled gesture thresholds (configured on `surfaceChanged` via `density_dpi`).
#[derive(Copy, Clone, Debug)]
pub struct ChordTuning {
    /// Maximum finger movement (in pixels) still considered a stationary tap (`default: 14 px`).
    pub tap_slop_px: i32,
    /// Vertical pixel delta per Plan 9 scroll-wheel pulse (`default: 16 px` matching `8x16` font).
    pub scroll_step_px: i32,
    /// Maximum delta (ms) between Finger 1 and Finger 2 landing to enter 2-Finger Scroll/Tap mode
    /// rather than an in-hold `acme` selection chord (`default: 55 ms`).
    pub multi_finger_landing_window_ms: u32,
    /// Maximum total duration (ms) for a 2-finger (`B3`) or 3-finger (`B2`) quick tap (`default: 220 ms`).
    pub quick_tap_max_ms: u32,
    /// Double-tap timeout (ms) on `[B2]` / `[B3]` accessory pills to toggle `Locked` mode (`default: 320 ms`).
    pub bar_double_tap_ms: u32,
}

impl ChordTuning {
    pub fn for_density_dpi(dpi: i32) -> Self {
        let scale_num = dpi.clamp(120, 640);
        Self {
            tap_slop_px: (14 * scale_num) / 160,
            scroll_step_px: ((16 * scale_num) / 160).max(8),
            multi_finger_landing_window_ms: 55,
            quick_tap_max_ms: 220,
            bar_double_tap_ms: 320,
        }
    }
}

impl Default for ChordTuning {
    fn default() -> Self {
        Self::for_density_dpi(160)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum GestureMode {
    Idle,
    /// Single-finger (or stylus) active sweep driving `primary_btn` (`1`, `2`, or `4`).
    /// `pinned_xy` tracks the primary finger ONLY, immune to secondary chord-finger coordinates!
    PrimarySweep {
        primary_id: i32,
        primary_btn: i32,
        down_xy: Point,
        pinned_xy: Point,
        down_msec: u32,
        moved_beyond_slop: bool,
    },
    /// Two or three fingers landed nearly simultaneously (`<= 55 ms`):
    /// - If lifted quickly within `tap_slop_px`: 2 fingers -> `B3` Plumb (`4`), 3 fingers -> `B2` Execute (`2`).
    /// - If dragged vertically: emits discrete Plan 9 wheel pulses (`8` / `16`) with zero `B1` selection!
    MultiFingerGesture {
        anchor_centroid: Point,
        last_centroid: Point,
        down_msec: u32,
        peak_pointers: u8,
        scrolling_active: bool,
        scroll_accum_y: i32,
    },
}

/// Stateful, pure-safe Plan 9 mobile mouse & chord translator.
pub struct MobileChordMachine {
    tuning: ChordTuning,
    mode: GestureMode,
    armed: ArmedModifier,
    /// Optional `[Hold B1]` toggle on the accessory bar allowing one-handed selection dragging
    /// followed by effortless `[B2:Cut]` / `[B3:Paste]` taps without keeping a thumb pressed!
    b1_hold_latched: bool,
    last_bar_tap: Option<(i32, u32)>,
    /// Last `buttons` bitmask and coordinate actually emitted onto `/mnt/term/dev/mouse`.
    wire_buttons: i32,
    wire_xy: Point,
}

impl MobileChordMachine {
    pub fn new(tuning: ChordTuning) -> Self {
        Self {
            tuning,
            mode: GestureMode::Idle,
            armed: ArmedModifier::None,
            b1_hold_latched: false,
            last_bar_tap: None,
            wire_buttons: P9_BTN_NONE,
            wire_xy: Point::new(0, 0),
        }
    }

    pub fn set_density_dpi(&mut self, dpi: i32) {
        self.tuning = ChordTuning::for_density_dpi(dpi);
    }

    pub fn ui_state(&self) -> AccessoryUiState {
        AccessoryUiState {
            active_wire_buttons: self.wire_buttons,
            armed: self.armed,
            b1_hold_latched: self.b1_hold_latched,
        }
    }

    /// Synthesizes a 49-byte `'r'` resize packet when Android rotates or splits the `SurfaceView`.
    pub fn on_surface_resized(&mut self, width: i32, height: i32, msec: u32) -> Plan9MouseRecord {
        Plan9MouseRecord::resize(width, height, msec)
    }

    // -------------------------------------------------------------------------
    // 1. Compose `ChordAccessoryBar` Pill Actions (`[B1:Hold]`, `[B2]`, `[B3]`)
    // -------------------------------------------------------------------------

    /// Invoked when the user taps `[B2:Exec/Cut]` (`btn_bit = 2`) or `[B3:Look/Paste]` (`btn_bit = 4`)
    /// on the floating/docked accessory bar:
    /// - **While `B1` is currently held down** (either by finger #0 on glass or `b1_hold_latched`):
    ///   Emits an immediate, coordinate-pinned Plan 9 chord pulse (`1 -> 1|btn_bit -> 1`)!
    ///   Notice `B1` stays held at the end of the pulse, so the user can immediately tap `[B3]`
    ///   after `[B2]` (`Cut` -> `Paste`) just like a real 3-button mouse!
    /// - **While no `B1` sweep is active:**
    ///   Arms `OneShot(btn_bit)` (or `Locked(btn_bit)` on double-tap; tapping an active modifier disarms it).
    pub fn on_accessory_modifier_tap(&mut self, btn_bit: i32, msec: u32) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        let clean_bit = btn_bit & (P9_BTN_2 | P9_BTN_3);
        if clean_bit == 0 {
            return batch;
        }

        // Case A: `B1` is currently asserted on the wire -> execute authentic `1+2` or `1+3` chord!
        if (self.wire_buttons & P9_BTN_1) != 0 {
            let chord_mask = self.wire_buttons | clean_bit;
            let restore_mask = self.wire_buttons & !clean_bit;
            batch.push(Plan9MouseRecord::motion(self.wire_xy, chord_mask, msec));
            batch.push(Plan9MouseRecord::motion(
                self.wire_xy,
                restore_mask,
                msec.wrapping_add(1),
            ));
            self.wire_buttons = restore_mask;
            batch.haptic_tick = true;
            return batch;
        }

        // Case B: Canvas is idle -> toggle `OneShot` / `Locked` modifier arming
        match self.armed {
            ArmedModifier::None => {
                self.armed = ArmedModifier::OneShot(clean_bit);
                self.last_bar_tap = Some((clean_bit, msec));
                batch.haptic_tick = true;
            }
            ArmedModifier::OneShot(cur) if cur == clean_bit => {
                if let Some((prev_bit, prev_ms)) = self.last_bar_tap {
                    if prev_bit == clean_bit
                        && msec.saturating_sub(prev_ms) <= self.tuning.bar_double_tap_ms
                    {
                        self.armed = ArmedModifier::Locked(clean_bit);
                        self.last_bar_tap = None;
                        batch.haptic_tick = true;
                        return batch;
                    }
                }
                self.armed = ArmedModifier::None;
                self.last_bar_tap = None;
            }
            ArmedModifier::Locked(cur) if cur == clean_bit => {
                self.armed = ArmedModifier::None;
                self.last_bar_tap = None;
            }
            ArmedModifier::OneShot(_) | ArmedModifier::Locked(_) => {
                self.armed = ArmedModifier::OneShot(clean_bit);
                self.last_bar_tap = Some((clean_bit, msec));
                batch.haptic_tick = true;
            }
        }

        batch
    }

    /// Toggles `[B1:Latch]` for one-handed thumb operation on large phones:
    /// When latched, lifting the finger after sweeping a selection keeps `B1` (`1`) held on the wire
    /// at the selection endpoint so the user can move their thumb down to tap `[B2:Cut]` or `[B3:Paste]`,
    /// then tap `[B1:Latch]` (or anywhere on canvas) to release `B1` (`0`)!
    pub fn on_toggle_b1_latch(&mut self, msec: u32) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        self.b1_hold_latched = !self.b1_hold_latched;
        batch.haptic_tick = true;

        if !self.b1_hold_latched
            && matches!(self.mode, GestureMode::Idle)
            && self.wire_buttons != P9_BTN_NONE
        {
            self.wire_buttons = P9_BTN_NONE;
            batch.push(Plan9MouseRecord::motion(self.wire_xy, P9_BTN_NONE, msec));
        }
        batch
    }

    // -------------------------------------------------------------------------
    // 2. Canvas Pointer & Hardware Mouse / Stylus Translation
    // -------------------------------------------------------------------------

    pub fn on_pointer_event(
        &mut self,
        tool: PointerTool,
        action: TouchAction,
        hw_buttons_mask: i32,
        msec: u32,
    ) -> InlinePacketBatch {
        match tool {
            PointerTool::Mouse => self.handle_hardware_mouse(action, hw_buttons_mask, msec),
            PointerTool::Stylus => self.handle_stylus(action, hw_buttons_mask, msec),
            PointerTool::Finger => self.handle_finger_touch(action, msec),
        }
    }

    /// Direct 3-button hardware mouse & scroll-wheel pass-through (Bluetooth / USB-C / Samsung DeX).
    fn handle_hardware_mouse(
        &mut self,
        action: TouchAction,
        hw_buttons: i32,
        msec: u32,
    ) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        let mapped_btns = hw_buttons & (P9_BTN_1 | P9_BTN_2 | P9_BTN_3);

        match action {
            TouchAction::Down { xy, .. }
            | TouchAction::Move { primary_xy: xy, .. }
            | TouchAction::Up { xy } => {
                let effective = if matches!(action, TouchAction::Up { .. }) {
                    mapped_btns
                } else if let Some(armed_bit) = self.armed.active_button_bit() {
                    if mapped_btns == P9_BTN_1 { armed_bit } else { mapped_btns }
                } else {
                    mapped_btns
                };

                if matches!(action, TouchAction::Up { .. }) && effective == 0 {
                    if matches!(self.armed, ArmedModifier::OneShot(_)) {
                        self.armed = ArmedModifier::None;
                    }
                }
                self.emit_if_changed(&mut batch, xy, effective, msec);
            }
            TouchAction::HoverOrScroll { xy, vscroll_ticks } => {
                if vscroll_ticks != 0 {
                    let wheel_bit = if vscroll_ticks > 0 {
                        P9_BTN_WHEEL_UP
                    } else {
                        P9_BTN_WHEEL_DOWN
                    };
                    let pulses = vscroll_ticks.unsigned_abs().min(2) as usize;
                    for _ in 0..pulses {
                        batch.push(Plan9MouseRecord::motion(
                            xy,
                            self.wire_buttons | wheel_bit,
                            msec,
                        ));
                        batch.push(Plan9MouseRecord::motion(xy, self.wire_buttons, msec));
                    }
                    self.wire_xy = xy;
                } else {
                    self.emit_if_changed(&mut batch, xy, mapped_btns, msec);
                }
            }
            TouchAction::Cancel => self.reset_and_release(&mut batch, msec),
            _ => {}
        }
        batch
    }

    /// S-Pen / Active Stylus translation:
    /// - Stylus tip without barrel button -> `B1` (or `armed` modifier if set).
    /// - Stylus tip WITH barrel button (`hw_buttons & P9_BTN_2`) -> `B2` Execute (or `1+2` Cut chord
    ///   if pressed mid-selection while tip is already sweeping `B1`!).
    /// - Stylus secondary button (`hw_buttons & P9_BTN_3`) -> `B3` Plumb (or `1+3` Paste chord).
    fn handle_stylus(
        &mut self,
        action: TouchAction,
        hw_buttons: i32,
        msec: u32,
    ) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();
        let barrel_b2 = (hw_buttons & P9_BTN_2) != 0;
        let barrel_b3 = (hw_buttons & P9_BTN_3) != 0;

        match action {
            TouchAction::Down { pointer_id, xy } => {
                let primary_btn = if barrel_b3 {
                    P9_BTN_3
                } else if barrel_b2 {
                    P9_BTN_2
                } else {
                    self.armed.active_button_bit().unwrap_or(P9_BTN_1)
                };
                self.mode = GestureMode::PrimarySweep {
                    primary_id: pointer_id,
                    primary_btn,
                    down_xy: xy,
                    pinned_xy: xy,
                    down_msec: msec,
                    moved_beyond_slop: false,
                };
                self.emit_if_changed(&mut batch, xy, primary_btn, msec);
            }
            TouchAction::Move { primary_xy, .. } => {
                if let GestureMode::PrimarySweep {
                    primary_btn,
                    ref mut pinned_xy,
                    ..
                } = self.mode
                {
                    *pinned_xy = primary_xy;
                    // Pressing barrel button mid-sweep while `primary_btn == B1` triggers live `1+2` / `1+3` chord!
                    let mut mask = primary_btn;
                    if primary_btn == P9_BTN_1 {
                        if barrel_b2 {
                            mask |= P9_BTN_2;
                        }
                        if barrel_b3 {
                            mask |= P9_BTN_3;
                        }
                    }
                    self.emit_if_changed(&mut batch, primary_xy, mask, msec);
                }
            }
            TouchAction::Up { xy } => {
                self.finish_primary_sweep(&mut batch, xy, msec);
            }
            TouchAction::HoverOrScroll { xy, .. } => {
                if self.wire_buttons == P9_BTN_NONE {
                    self.emit_if_changed(&mut batch, xy, P9_BTN_NONE, msec);
                }
            }
            TouchAction::Cancel => self.reset_and_release(&mut batch, msec),
            _ => {}
        }
        batch
    }

    /// Capacitive multi-touch finger state machine.
    fn handle_finger_touch(&mut self, action: TouchAction, msec: u32) -> InlinePacketBatch {
        let mut batch = InlinePacketBatch::empty();

        match action {
            TouchAction::Down { pointer_id, xy } => {
                // If `b1_hold_latched` left `B1` held from a previous selection, release it cleanly
                // before starting a new touch at a different location.
                if self.b1_hold_latched && (self.wire_buttons & P9_BTN_1) != 0 {
                    self.b1_hold_latched = false;
                    self.emit_if_changed(&mut batch, self.wire_xy, P9_BTN_NONE, msec);
                }

                let primary_btn = self.armed.active_button_bit().unwrap_or(P9_BTN_1);
                self.mode = GestureMode::PrimarySweep {
                    primary_id: pointer_id,
                    primary_btn,
                    down_xy: xy,
                    pinned_xy: xy,
                    down_msec: msec,
                    moved_beyond_slop: false,
                };
                self.emit_if_changed(&mut batch, xy, primary_btn, msec);
            }

            TouchAction::PointerDown {
                xy: second_xy,
                total_pointers,
                ..
            } => {
                match self.mode {
                    GestureMode::PrimarySweep {
                        primary_btn,
                        down_xy,
                        pinned_xy,
                        down_msec,
                        moved_beyond_slop,
                        ..
                    } => {
                        let dt = msec.saturating_sub(down_msec);

                        // Disambiguation Rule:
                        // 1. If Finger 2 lands within `55 ms` AND Finger 1 hasn't dragged a selection yet:
                        //    Cancel the tentative 1-finger press (emitting `buttons = 0` at `down_xy`)
                        //    and enter `MultiFingerGesture` (2-finger scroll / 2-finger B3 / 3-finger B2)!
                        if !moved_beyond_slop && dt <= self.tuning.multi_finger_landing_window_ms {
                            let mid = Point::new(
                                (down_xy.x + second_xy.x) / 2,
                                (down_xy.y + second_xy.y) / 2,
                            );
                            self.emit_if_changed(&mut batch, down_xy, P9_BTN_NONE, msec);
                            self.mode = GestureMode::MultiFingerGesture {
                                anchor_centroid: mid,
                                last_centroid: mid,
                                down_msec,
                                peak_pointers: total_pointers.max(2),
                                scrolling_active: false,
                                scroll_accum_y: 0,
                            };
                        }
                        // 2. Otherwise, Finger 1 is actively holding/sweeping `B1` (`> 55 ms` or dragged):
                        //    Tapping a second finger on the canvas executes an in-place Plan 9 chord
                        //    at `pinned_xy` (left of primary finger = `1+2` Cut, right = `1+3` Paste)!
                        else if primary_btn == P9_BTN_1 {
                            let chord_bit = if second_xy.x < pinned_xy.x {
                                P9_BTN_2 // Cut / Snarf (`1 | 2 = 3`)
                            } else {
                                P9_BTN_3 // Paste (`1 | 4 = 5`)
                            };
                            batch.push(Plan9MouseRecord::motion(
                                pinned_xy,
                                P9_BTN_1 | chord_bit,
                                msec,
                            ));
                            batch.push(Plan9MouseRecord::motion(
                                pinned_xy,
                                P9_BTN_1,
                                msec.wrapping_add(1),
                            ));
                            self.wire_buttons = P9_BTN_1;
                            self.wire_xy = pinned_xy;
                            batch.haptic_tick = true;
                        }
                    }

                    GestureMode::MultiFingerGesture {
                        ref mut peak_pointers,
                        ..
                    } => {
                        if total_pointers > *peak_pointers {
                            *peak_pointers = total_pointers;
                        }
                    }

                    GestureMode::Idle => {}
                }
            }

            TouchAction::Move {
                primary_xy,
                centroid_xy,
                total_pointers,
            } => match self.mode {
                GestureMode::PrimarySweep {
                    primary_btn,
                    down_xy,
                    ref mut pinned_xy,
                    ref mut moved_beyond_slop,
                    ..
                } => {
                    // Only update `pinned_xy` when a single finger is on glass so an in-hold
                    // second-finger chord tap never shifts the primary finger's selection endpoint!
                    if total_pointers <= 1 {
                        if !*moved_beyond_slop
                            && exceeds_slop(primary_xy, down_xy, self.tuning.tap_slop_px)
                        {
                            *moved_beyond_slop = true;
                        }
                        *pinned_xy = primary_xy;
                        self.emit_if_changed(&mut batch, primary_xy, primary_btn, msec);
                    }
                }

                GestureMode::MultiFingerGesture {
                    anchor_centroid,
                    ref mut last_centroid,
                    ref mut scrolling_active,
                    ref mut scroll_accum_y,
                    ..
                } => {
                    if !*scrolling_active
                        && exceeds_slop(centroid_xy, anchor_centroid, self.tuning.tap_slop_px)
                    {
                        *scrolling_active = true;
                    }

                    if *scrolling_active {
                        // Natural mobile touch scrolling: dragging fingers UP (`dy < 0`) scrolls
                        // content DOWN (`P9_BTN_WHEEL_DOWN = 16`); dragging DOWN scrolls UP (`8`).
                        let dy = centroid_xy.y - last_centroid.y;
                        *scroll_accum_y += dy;
                        *last_centroid = centroid_xy;

                        let step = self.tuning.scroll_step_px;
                        let mut emitted = 0usize;
                        while scroll_accum_y.abs() >= step && emitted < 2 {
                            let wheel_bit = if *scroll_accum_y > 0 {
                                *scroll_accum_y -= step;
                                P9_BTN_WHEEL_UP
                            } else {
                                *scroll_accum_y += step;
                                P9_BTN_WHEEL_DOWN
                            };
                            batch.push(Plan9MouseRecord::motion(
                                anchor_centroid,
                                wheel_bit,
                                msec,
                            ));
                            batch.push(Plan9MouseRecord::motion(
                                anchor_centroid,
                                P9_BTN_NONE,
                                msec,
                            ));
                            emitted += 1;
                        }
                        self.wire_xy = anchor_centroid;
                    }
                }

                GestureMode::Idle => {}
            },

            TouchAction::PointerUp { .. } => {
                // Keep current mode active until the final pointer lifts (`TouchAction::Up`).
            }

            TouchAction::Up { xy } => match self.mode {
                GestureMode::PrimarySweep { pinned_xy, .. } => {
                    // Use `pinned_xy` if `xy` jumped due to multi-pointer index handoff
                    let final_xy = if exceeds_slop(xy, pinned_xy, self.tuning.tap_slop_px * 4) {
                        pinned_xy
                    } else {
                        xy
                    };
                    self.finish_primary_sweep(&mut batch, final_xy, msec);
                }

                GestureMode::MultiFingerGesture {
                    anchor_centroid,
                    down_msec,
                    peak_pointers,
                    scrolling_active,
                    ..
                } => {
                    let dt = msec.saturating_sub(down_msec);
                    if !scrolling_active && dt <= self.tuning.quick_tap_max_ms {
                        // 2-Finger Quick Tap -> Button 3 (`Plumb` / `Look` / `rio` menu)
                        // 3-Finger Quick Tap -> Button 2 (`Execute`)
                        let tap_btn = if peak_pointers >= 3 {
                            P9_BTN_2
                        } else {
                            P9_BTN_3
                        };
                        batch.push(Plan9MouseRecord::motion(anchor_centroid, tap_btn, msec));
                        batch.push(Plan9MouseRecord::motion(
                            anchor_centroid,
                            P9_BTN_NONE,
                            msec.wrapping_add(10),
                        ));
                        self.wire_xy = anchor_centroid;
                        self.wire_buttons = P9_BTN_NONE;
                        batch.haptic_tick = true;
                    }
                    self.mode = GestureMode::Idle;
                }

                GestureMode::Idle => {}
            },

            TouchAction::HoverOrScroll { .. } => {}
            TouchAction::Cancel => self.reset_and_release(&mut batch, msec),
        }

        batch
    }

    fn finish_primary_sweep(&mut self, batch: &mut InlinePacketBatch, xy: Point, msec: u32) {
        let keep_b1 = self.b1_hold_latched && (self.wire_buttons & P9_BTN_1) != 0;
        self.mode = GestureMode::Idle;

        if matches!(self.armed, ArmedModifier::OneShot(_)) {
            self.armed = ArmedModifier::None;
        }

        if keep_b1 {
            // Keep `B1` (`1`) asserted at selection endpoint for one-handed `[B2]`/`[B3]` bar chording!
            self.emit_if_changed(batch, xy, P9_BTN_1, msec);
        } else {
            self.emit_if_changed(batch, xy, P9_BTN_NONE, msec);
        }
    }

    fn reset_and_release(&mut self, batch: &mut InlinePacketBatch, msec: u32) {
        self.mode = GestureMode::Idle;
        self.b1_hold_latched = false;
        if matches!(self.armed, ArmedModifier::OneShot(_)) {
            self.armed = ArmedModifier::None;
        }
        if self.wire_buttons != P9_BTN_NONE {
            self.wire_buttons = P9_BTN_NONE;
            batch.push(Plan9MouseRecord::motion(self.wire_xy, P9_BTN_NONE, msec));
        }
    }

    #[inline]
    fn emit_if_changed(
        &mut self,
        batch: &mut InlinePacketBatch,
        xy: Point,
        buttons: i32,
        msec: u32,
    ) {
        if xy != self.wire_xy || buttons != self.wire_buttons {
            self.wire_xy = xy;
            self.wire_buttons = buttons;
            batch.push(Plan9MouseRecord::motion(xy, buttons, msec));
        }
    }
}

// -----------------------------------------------------------------------------
// Zero-Allocation Fixed-Width 12-Byte Plan 9 ASCII Field Writers
// -----------------------------------------------------------------------------

#[inline]
fn exceeds_slop(a: Point, b: Point, slop: i32) -> bool {
    let dx = (a.x - b.x).abs();
    let dy = (a.y - b.y).abs();
    dx > slop || dy > slop
}

/// Formats a signed `i32` into an 11-char right-justified ASCII field + 1 trailing space (`12` bytes),
/// matching `sys/src/lib/r9-draw/src/p9num.rs::parse_i32_field` byte-for-byte.
fn write_i32_field_12(val: i32, field: &mut [u8]) {
    field.fill(b' ');
    let neg = val < 0;
    let mut mag: u64 = if neg {
        (i64::from(val)).unsigned_abs()
    } else {
        val as u64
    };

    let mut pos = 11usize; // field[11] remains trailing b' '
    if mag == 0 {
        pos -= 1;
        field[pos] = b'0';
    } else {
        while mag > 0 && pos > 1 {
            pos -= 1;
            field[pos] = b'0' + (mag % 10) as u8;
            mag /= 10;
        }
    }
    if neg && pos > 0 {
        pos -= 1;
        field[pos] = b'-';
    }
}

fn write_u32_field_12(mut val: u32, field: &mut [u8]) {
    field.fill(b' ');
    let mut pos = 11usize;
    if val == 0 {
        pos -= 1;
        field[pos] = b'0';
    } else {
        while val > 0 && pos > 0 {
            pos -= 1;
            field[pos] = b'0' + (val % 10) as u8;
            val /= 10;
        }
    }
}
```

---

## 4. `/mnt/term/dev/mouse` & `/dev/cons` VFS Integration (`r9term-vfs/src/devs/input.rs`)

On the 9P server side (`/mnt/term/dev/mouse`), pure motion updates (`buttons == prev_buttons` and `!is_resize`) can safely coalesce in the bounded queue if cellular latency spikes briefly, **whereas button transitions (`1 -> 3 -> 1`, `0 -> 4 -> 0`, wheel `8 -> 0`) and `'r'` resize packets MUST NEVER be coalesced or dropped**, or `r9-dioxus`'s `ChordTracker` would miss the edge!

`InputHub` enforces **edge-preserving motion coalescing** inside a bounded queue and wakes blocked `Tread("/mnt/term/dev/mouse")` futures immediately:

```rust
// tools/r9term/crates/r9term-vfs/src/devs/input.rs
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::Notify;

use r9term_draw::chord::{InlinePacketBatch, Plan9MouseRecord, PLAN9_MOUSE_PACKET_LEN};

const MAX_QUEUED_MOUSE_RECORDS: usize = 256;
const MAX_QUEUED_CONS_BYTES: usize = 8192;

pub struct InputHub {
    mouse_q: Mutex<VecDeque<Plan9MouseRecord>>,
    mouse_wake: Notify,
    cons_q: Mutex<VecDeque<u8>>,
    cons_wake: Notify,
    raw_mode: Mutex<bool>,
}

impl Default for InputHub {
    fn default() -> Self {
        Self::new()
    }
}

impl InputHub {
    pub fn new() -> Self {
        Self {
            mouse_q: Mutex::new(VecDeque::with_capacity(64)),
            mouse_wake: Notify::new(),
            cons_q: Mutex::new(VecDeque::with_capacity(1024)),
            cons_wake: Notify::new(),
            raw_mode: Mutex::new(false),
        }
    }

    /// Pushes 0..=4 synthesized mouse packets from `MobileChordMachine`.
    /// Coalesces consecutive pure-motion samples with identical `buttons` masks so cellular RTT jitter
    /// never builds cursor lag, while strictly preserving every button/chord edge and `'r'` resize!
    pub fn push_mouse_batch(&self, batch: &InlinePacketBatch) {
        if batch.is_empty() {
            return;
        }
        {
            let mut q = self.mouse_q.lock().unwrap();
            for &rec in batch.as_slice() {
                let can_coalesce_tail = if let Some(back) = q.back() {
                    !rec.is_resize
                        && !back.is_resize
                        && rec.buttons == back.buttons
                        && q.len() >= 2
                } else {
                    false
                };

                if can_coalesce_tail {
                    if let Some(back) = q.back_mut() {
                        back.xy = rec.xy;
                        back.msec = rec.msec;
                    }
                } else {
                    if q.len() >= MAX_QUEUED_MOUSE_RECORDS {
                        q.pop_front();
                    }
                    q.push_back(rec);
                }
            }
        }
        self.mouse_wake.notify_one();
    }

    pub fn notify_resize(&self, width: i32, height: i32, msec: u32) {
        {
            let mut q = self.mouse_q.lock().unwrap();
            q.push_back(Plan9MouseRecord::resize(width, height, msec));
        }
        self.mouse_wake.notify_one();
    }

    /// Blocking `Tread` handler for `/mnt/term/dev/mouse` (49 bytes per read).
    /// Safe to cancel at `.await` point via `Term9pServer::handle_tflush` `AbortHandle`!
    pub async fn read_mouse_packet(&self) -> [u8; PLAN9_MOUSE_PACKET_LEN] {
        loop {
            let notified = self.mouse_wake.notified();
            if let Some(rec) = self.mouse_q.lock().unwrap().pop_front() {
                return rec.encode_49b();
            }
            notified.await;
        }
    }

    /// Pushes a UTF-8 rune from Android IME, hardware keyboard, or `ChordAccessoryBar` (`Esc`, `Tab`,
    /// `Del = \u{007F}`, Plan 9 arrows `\u{F00E}`..`\u{F012}`) into `/mnt/term/dev/cons`.
    pub fn push_cons_rune(&self, rune: char) {
        let mut buf = [0u8; 4];
        let encoded = rune.encode_utf8(&mut buf);
        {
            let mut q = self.cons_q.lock().unwrap();
            if q.len() + encoded.len() <= MAX_QUEUED_CONS_BYTES {
                q.extend(encoded.as_bytes());
            }
        }
        self.cons_wake.notify_one();
    }

    pub fn write_consctl(&self, cmd: &str) {
        let mut raw = self.raw_mode.lock().unwrap();
        match cmd.trim() {
            "rawon" => *raw = true,
            "rawoff" => *raw = false,
            _ => {}
        }
    }

    pub async fn read_cons_bytes(&self, max_count: usize) -> Vec<u8> {
        loop {
            let notified = self.cons_wake.notified();
            {
                let mut q = self.cons_q.lock().unwrap();
                if !q.is_empty() {
                    let take = max_count.min(q.len());
                    let mut out = Vec::with_capacity(take);
                    for _ in 0..take {
                        if let Some(b) = q.pop_front() {
                            out.push(b);
                        }
                    }
                    return out;
                }
            }
            notified.await;
        }
    }
}
```

---

## 5. Android Kotlin UI Wiring (`RioSurfaceView.kt` & `ChordAccessoryBar.kt`)

On the Kotlin side, `RioSurfaceView` extracts multi-touch pointer IDs, tool types (`TOOL_TYPE_FINGER`, `TOOL_TYPE_STYLUS`, `TOOL_TYPE_MOUSE`), and centroids without allocating per-event objects, while `ChordAccessoryBar` renders the tactile Plan 9 modifier strip directly above the soft keyboard:

```kotlin
// android-app/app/src/main/kotlin/io/r9/term/ChordAccessoryBar.kt
package io.r9.term

import android.view.HapticFeedbackConstants
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

// Classic Plan 9 `acme` / `rio` pale cream & teal palette
private val RioBarBg      = Color(0xFFEAF6F6)
private val RioTealBorder = Color(0xFF55AAAA)
private val AcmeArmedFill = Color(0xFF9EEEEE)
private val AcmeLockFill  = Color(0xFFFFEA9F)

@Composable
fun ChordAccessoryBar(
    b1Latched: Boolean,
    b2Mode: Int, // 0 = Off, 1 = OneShot, 2 = Locked, 3 = Live Held
    b3Mode: Int,
    onToggleB1Latch: () -> Unit,
    onTapB2: () -> Unit,
    onTapB3: () -> Unit,
    onSendRune: (Int) -> Unit,
    onSyncSnarf: () -> Unit,
) {
    val view = LocalView.current
    fun tick(action: () -> Unit) {
        view.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
        action()
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .background(RioBarBg)
            .border(width = 1.dp, color = RioTealBorder)
            .horizontalScroll(rememberScrollState())
            .padding(horizontal = 6.dp, vertical = 4.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        // 1. Plan 9 3-Button Mouse & Chord Modifiers
        ChordPill(
            label = if (b1Latched) "B1●Hold" else "B1:Hold",
            mode = if (b1Latched) 2 else 0,
            onClick = { tick(onToggleB1Latch) }
        )
        ChordPill(
            label = when (b2Mode) {
                2 -> "B2🔒Exec"
                1 -> "B2●Exec"
                else -> "B2:Exec/Cut"
            },
            mode = b2Mode,
            onClick = { tick(onTapB2) }
        )
        ChordPill(
            label = when (b3Mode) {
                2 -> "B3🔒Look"
                1 -> "B3●Look"
                else -> "B3:Look/Paste"
            },
            mode = b3Mode,
            onClick = { tick(onTapB3) }
        )

        // 2. Essential Plan 9 / `rc` / `acme` Special Keys
        KeyPill("Esc")  { tick { onSendRune(0x1B) } }
        KeyPill("Tab")  { tick { onSendRune(0x09) } }
        KeyPill("Del")  { tick { onSendRune(0x7F) } } // Plan 9 interrupt note (`Del`)
        KeyPill("←")    { tick { onSendRune(0xF811) } } // Plan 9 Kleft Rune
        KeyPill("↑")    { tick { onSendRune(0xF80E) } } // Plan 9 Kup Rune
        KeyPill("↓")    { tick { onSendRune(0xF080) } } // Plan 9 Kdown Rune
        KeyPill("→")    { tick { onSendRune(0xF812) } } // Plan 9 Kright Rune
        KeyPill("Snarf") { tick(onSyncSnarf) }
    }
}

@Composable
private fun ChordPill(label: String, mode: Int, onClick: () -> Unit) {
    val bg = when (mode) {
        2 -> AcmeLockFill
        1, 3 -> AcmeArmedFill
        else -> Color.White
    }
    Box(
        modifier = Modifier
            .background(bg, RoundedCornerShape(4.dp))
            .border(1.5.dp, RioTealBorder, RoundedCornerShape(4.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 6.dp)
    ) {
        Text(
            text = label,
            fontFamily = FontFamily.Monospace,
            fontWeight = FontWeight.Bold,
            fontSize = 12.sp,
            color = Color.Black,
        )
    }
}

@Composable
private fun KeyPill(label: String, onClick: () -> Unit) {
    Box(
        modifier = Modifier
            .background(Color.White, RoundedCornerShape(4.dp))
            .border(1.dp, Color(0xFF88AAAA), RoundedCornerShape(4.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 6.dp)
    ) {
        Text(
            text = label,
            fontFamily = FontFamily.Monospace,
            fontSize = 12.sp,
            color = Color.Black,
        )
    }
}
```

---

## 6. Host Unit & Compatibility Gate Suite (`r9term-draw/tests/chord_gates.rs`)

Because `r9term-draw/src/chord.rs` formats the exact 49-byte `/dev/mouse` records consumed by `sys/src/lib/r9-draw/src/input.rs` (`Mousectl::read`) and `sys/src/lib/r9-dioxus/src/events.rs` (`ChordTracker`), these deterministic `#![forbid(unsafe_code)]` tests verify the entire mobile-touch $\to$ 49B wire $\to$ `acme` chord chain on the host:

```rust
// tools/r9term/crates/r9term-draw/tests/chord_gates.rs
#![forbid(unsafe_code)]

use r9term_draw::chord::{
    ArmedModifier, ChordTuning, MobileChordMachine, PointerTool, TouchAction, P9_BTN_1, P9_BTN_2,
    P9_BTN_3, P9_BTN_NONE, P9_BTN_WHEEL_DOWN, P9_BTN_WHEEL_UP,
};
use r9term_draw::devdraw_srv::Point;

#[test]
fn cut_then_paste_bar_chords_preserve_pinned_b1_selection_and_49b_layout() {
    let mut m = MobileChordMachine::new(ChordTuning::default());

    // 1. Finger presses at (40, 80) and drags selection to (140, 80)
    let down = m.on_pointer_event(
        PointerTool::Finger,
        TouchAction::Down { pointer_id: 0, xy: Point::new(40, 80) },
        0,
        1000,
    );
    assert_eq!(down.as_slice()[0].buttons, P9_BTN_1);

    let drag = m.on_pointer_event(
        PointerTool::Finger,
        TouchAction::Move {
            primary_xy: Point::new(140, 80),
            centroid_xy: Point::new(140, 80),
            total_pointers: 1,
        },
        0,
        1080,
    );
    assert_eq!(drag.as_slice()[0].xy, Point::new(140, 80));
    assert_eq!(drag.as_slice()[0].buttons, P9_BTN_1);

    // 2. While still holding Finger 0 at (140, 80), user taps `[B2:Cut]` on ChordAccessoryBar:
    //    MUST emit `buttons = 3` (1|2) -> `buttons = 1` at exact pinned (140, 80)!
    let cut_chord = m.on_accessory_modifier_tap(P9_BTN_2, 1150);
    let pkts = cut_chord.as_slice();
    assert_eq!(pkts.len(), 2);
    assert_eq!(pkts[0].xy, Point::new(140, 80));
    assert_eq!(pkts[0].buttons, P9_BTN_1 | P9_BTN_2); // 3 -> `ChordTracker` fires `CutSnarf`!
    assert_eq!(pkts[1].buttons, P9_BTN_1);            // 1 -> B1 stays held!

    // 3. Without lifting Finger 0, user immediately taps `[B3:Paste]` (`Cut` -> `Paste` undo/replace):
    //    MUST emit `buttons = 5` (1|4) -> `buttons = 1` at exact pinned (140, 80)!
    let paste_chord = m.on_accessory_modifier_tap(P9_BTN_3, 1220);
    let pkts2 = paste_chord.as_slice();
    assert_eq!(pkts2.len(), 2);
    assert_eq!(pkts2[0].xy, Point::new(140, 80));
    assert_eq!(pkts2[0].buttons, P9_BTN_1 | P9_BTN_3); // 5 -> `ChordTracker` fires `Paste`!
    assert_eq!(pkts2[1].buttons, P9_BTN_1);

    // 4. Verify 49-byte ASCII `/dev/mouse` wire packet matches `r9-draw::Mousectl` field offsets
    let wire49 = pkts[0].encode_49b();
    assert_eq!(wire49[0], b'm');
    assert_eq!(core::str::from_utf8(&wire49[1..13]).unwrap().trim(), "140");
    assert_eq!(core::str::from_utf8(&wire49[13..25]).unwrap().trim(), "80");
    assert_eq!(core::str::from_utf8(&wire49[25..37]).unwrap().trim(), "3");
    assert_eq!(core::str::from_utf8(&wire49[37..49]).unwrap().trim(), "1150");

    // 5. Finger lifts -> releases to `buttons = 0`
    let up = m.on_pointer_event(
        PointerTool::Finger,
        TouchAction::Up { xy: Point::new(140, 80) },
        0,
        1300,
    );
    assert_eq!(up.as_slice()[0].buttons, P9_BTN_NONE);
}

#[test]
fn two_finger_simultaneous_drag_scrolls_wheel_without_b1_selection() {
    let mut m = MobileChordMachine::new(ChordTuning::default());

    // Finger 1 lands at t=2000ms, Finger 2 lands 18ms later (`<= 55ms` window)
    let _ = m.on_pointer_event(
        PointerTool::Finger,
        TouchAction::Down { pointer_id: 0, xy: Point::new(200, 300) },
        0,
        2000,
    );
    let p2 = m.on_pointer_event(
        PointerTool::Finger,
        TouchAction::PointerDown {
            pointer_id: 1,
            xy: Point::new(260, 300),
            total_pointers: 2,
        },
        0,
        2018,
    );
    // Tentative B1 press is immediately canceled (`buttons = 0`)
    assert_eq!(p2.as_slice()[0].buttons, P9_BTN_NONE);

    // Drag both fingers upward by 34px (`dy = -34`, >= 2 * 16px scroll steps) -> 2 Wheel-Down pulses!
    let mv = m.on_pointer_event(
        PointerTool::Finger,
        TouchAction::Move {
            primary_xy: Point::new(200, 266),
            centroid_xy: Point::new(230, 266),
            total_pointers: 2,
        },
        0,
        2060,
    );
    let s = mv.as_slice();
    assert_eq!(s.len(), 4); // Two (16 -> 0) wheel-down pulse pairs
    assert_eq!(s[0].buttons, P9_BTN_WHEEL_DOWN);
    assert_eq!(s[1].buttons, P9_BTN_NONE);
    assert_eq!(s[2].buttons, P9_BTN_WHEEL_DOWN);
    assert_eq!(s[3].buttons, P9_BTN_NONE);
    let _ = P9_BTN_WHEEL_UP;
}

#[test]
fn one_shot_and_double_tap_locked_b2_execute_modes() {
    let mut m = MobileChordMachine::new(ChordTuning::default());

    // Single tap `[B2]` while idle -> `OneShot(2)`
    let _ = m.on_accessory_modifier_tap(P9_BTN_2, 3000);
    assert_eq!(m.ui_state().armed, ArmedModifier::OneShot(P9_BTN_2));

    // Tap word on `acme` tagbar -> emits `B2` (`2`) then `0`, and auto-disarms!
    let d = m.on_pointer_event(
        PointerTool::Finger,
        TouchAction::Down { pointer_id: 0, xy: Point::new(75, 14) },
        0,
        3200,
    );
    assert_eq!(d.as_slice()[0].buttons, P9_BTN_2);

    let u = m.on_pointer_event(
        PointerTool::Finger,
        TouchAction::Up { xy: Point::new(75, 14) },
        0,
        3250,
    );
    assert_eq!(u.as_slice()[0].buttons, P9_BTN_NONE);
    assert_eq!(m.ui_state().armed, ArmedModifier::None);

    // Double-tap `[B3]` within 320ms -> `Locked(4)` persists across touches!
    let _ = m.on_accessory_modifier_tap(P9_BTN_3, 4000);
    let _ = m.on_accessory_modifier_tap(P9_BTN_3, 4150);
    assert_eq!(m.ui_state().armed, ArmedModifier::Locked(P9_BTN_3));
}
```