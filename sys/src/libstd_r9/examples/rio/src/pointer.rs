//! Pure, clock-injected logical pointer remapper (design §5).
//!
//! `physical sample → PointerMapper → ordered logical batch`.  The mapper
//! owns chord recognition, group ownership and cancellation; targeting and
//! delivery belong to the caller.  Time is caller-supplied monotonic
//! milliseconds; never the legacy `msec` field.

use r9_desktop_config::{InputSpec, Modifiers, MouseBinding};

/// Wheel bits in a raw Plan 9 mouse mask.
pub const WHEEL_UP: u32 = 8;
pub const WHEEL_DOWN: u32 = 16;
const BUTTONS: u8 = 7;
const BITS: [u8; 3] = [1, 2, 4];

/// One device sample.  `buttons` is the raw mask: bits 0…2 physical
/// buttons, 8/16 wheel pulses (the mapper splits them).  `modifiers` is
/// `None` when no modifier source is attached; `at` is monotonic ms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalSample {
    pub x: i32,
    pub y: i32,
    pub buttons: u32,
    pub modifiers: Option<Modifiers>,
    pub at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wheel {
    Up,
    Down,
}

/// One logical sample: `buttons` is the held logical mask 0…7; a wheel
/// sample is a single pulse carrying that held mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogicalSample {
    pub x: i32,
    pub y: i32,
    pub buttons: u8,
    pub wheel: Option<Wheel>,
}

impl LogicalSample {
    /// Plan 9 wire mask: held buttons OR the wheel pulse bit.
    pub fn wire_buttons(&self) -> i32 {
        let wheel = match self.wheel {
            Some(Wheel::Up) => WHEEL_UP,
            Some(Wheel::Down) => WHEEL_DOWN,
            None => 0,
        };
        (u32::from(self.buttons) | wheel) as i32
    }
}

/// Where samples come from; set by the adapter, never guessed from masks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Provenance {
    /// Raw device buttons: remap through the bindings.
    #[default]
    Physical,
    /// Already-translated logical events (e.g. drawterm): pass through 1:1.
    Logical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    SequenceGap,
    Disconnect,
    FocusLoss,
    CaptureDestroyed,
    Reset,
    Shutdown,
}

#[derive(Clone, Copy, Debug)]
struct Rule {
    mods: u8,
    phys: u8,
    target: u8,
}

/// A committed physical group with a frozen logical mask.
#[derive(Clone, Copy, Debug)]
struct Group {
    live: u8,
    logical: u8,
    released: bool,
}

#[derive(Clone, Debug)]
struct Pending {
    mods: u8,
    start: u64,
    phys: u8,
    origin: (i32, i32),
    downs: Vec<(u8, i32, i32)>,
}

#[derive(Clone, Debug)]
pub struct PointerMapper {
    rules: Vec<Rule>,
    window_ms: u32,
    slop_px: u32,
    provenance: Provenance,
    wheel_enable: bool,
    held: u8,
    groups: Vec<Group>,
    pending: Option<Pending>,
    suppress: bool,
    cur: (i32, i32),
    out_mask: u8,
    out_pos: Option<(i32, i32)>,
    warned: bool,
    warning: bool,
    last_cancel: Option<CancelReason>,
}

impl PointerMapper {
    pub fn new(spec: &InputSpec) -> Self {
        let mapper = Self::from_bindings(&spec.bindings, spec.chord_window_ms, spec.chord_slop_px);
        Self { wheel_enable: spec.wheel_enable, ..mapper }
    }

    /// A fresh mapper for `spec` that keeps the once-only modifier warning spent.
    pub fn rebuild(&self, spec: &InputSpec) -> Self {
        Self { warned: self.warned, ..Self::new(spec) }
    }

    pub fn from_bindings(bindings: &[MouseBinding], window_ms: u32, slop_px: u32) -> Self {
        let rules = bindings
            .iter()
            .map(|b| Rule {
                mods: b.trigger.modifiers.0 & Modifiers::MASK,
                phys: b.trigger.buttons.0 & BUTTONS,
                target: b.target.0 & BUTTONS,
            })
            .filter(|r| r.phys != 0 && r.target != 0)
            .collect();
        PointerMapper {
            rules,
            window_ms,
            slop_px,
            provenance: Provenance::Physical,
            wheel_enable: true,
            held: 0,
            groups: Vec::new(),
            pending: None,
            suppress: false,
            cur: (0, 0),
            out_mask: 0,
            out_pos: None,
            warned: false,
            warning: false,
            last_cancel: None,
        }
    }

    pub fn provenance(&self) -> Provenance {
        self.provenance
    }

    /// Switches source provenance; a change cancels any held state.
    pub fn set_provenance(&mut self, provenance: Provenance) -> Vec<LogicalSample> {
        if provenance == self.provenance {
            return Vec::new();
        }
        let out = self.cancel(CancelReason::Reset);
        self.provenance = provenance;
        out
    }

    /// Current logical held mask.
    pub fn buttons(&self) -> u8 {
        self.out_mask
    }

    /// No physical or logical button is held and nothing is pending.
    pub fn is_neutral(&self) -> bool {
        self.held == 0 && self.out_mask == 0 && self.pending.is_none()
    }

    pub fn last_cancel(&self) -> Option<CancelReason> {
        self.last_cancel
    }

    /// True once, after the first sample without a modifier source when
    /// modifier-triggered bindings exist (and are therefore ignored).
    pub fn take_modifier_warning(&mut self) -> bool {
        std::mem::take(&mut self.warning)
    }

    /// The chord deadline the caller must `tick` at, even when stationary.
    pub fn next_deadline(&self) -> Option<u64> {
        self.pending.as_ref().map(|p| p.start + u64::from(self.window_ms))
    }

    pub fn tick(&mut self, now: u64) -> Vec<LogicalSample> {
        let mut out = Vec::new();
        if self.next_deadline().is_some_and(|d| now >= d) {
            self.commit(&mut out);
            self.flush_motion(&mut out);
        }
        out
    }

    /// Discards pending input, emits a final zero if anything was held and
    /// suppresses held buttons until the device is neutral.
    pub fn cancel(&mut self, reason: CancelReason) -> Vec<LogicalSample> {
        let mut out = Vec::new();
        self.last_cancel = Some(reason);
        self.pending = None;
        self.groups.clear();
        if self.out_mask != 0 {
            let (x, y) = self.out_pos.unwrap_or(self.cur);
            self.push(&mut out, 0, x, y, None);
        }
        self.suppress = self.held != 0;
        out
    }

    pub fn feed(&mut self, s: PhysicalSample) -> Vec<LogicalSample> {
        let mut out = Vec::new();
        let phys = (s.buttons & u32::from(BUTTONS)) as u8;
        // `input.scroll.wheel.enable = false`: detents from any source are dropped here.
        let wheel = if self.wheel_enable { s.buttons & (WHEEL_UP | WHEEL_DOWN) } else { 0 };
        self.cur = (s.x, s.y);
        if self.provenance == Provenance::Logical {
            self.held = phys;
            if self.suppress && phys == 0 {
                self.suppress = false;
            }
            let mask = if self.suppress { 0 } else { phys };
            let pulse = if wheel & WHEEL_UP != 0 {
                Some(Wheel::Up)
            } else if wheel != 0 {
                Some(Wheel::Down)
            } else {
                None
            };
            self.push(&mut out, mask, s.x, s.y, pulse);
            return out;
        }

        let mods = match s.modifiers {
            Some(m) => m.0 & Modifiers::MASK,
            None => {
                if !self.warned && self.rules.iter().any(|r| r.mods != 0) {
                    self.warned = true;
                    self.warning = true;
                }
                0
            }
        };

        if let Some(p) = &self.pending {
            let deadline = p.start + u64::from(self.window_ms);
            if s.at >= deadline || self.beyond_slop(p.origin, (s.x, s.y)) {
                self.commit(&mut out);
            }
        }

        let ups = self.held & !phys;
        let downs = phys & !self.held;
        self.held = phys;

        if self.suppress {
            if phys == 0 {
                self.suppress = false;
            }
        } else {
            if ups != 0 {
                self.commit(&mut out);
                for g in &mut self.groups {
                    if g.live & ups != 0 {
                        g.live &= !ups;
                        g.released = true;
                    }
                }
                self.groups.retain(|g| g.live != 0);
                self.emit_to(&mut out, self.logical(), s.x, s.y);
            }
            if downs != 0 {
                self.press(&mut out, downs, mods, s.x, s.y, s.at);
            }
        }

        if wheel != 0 {
            // A pulse is incompatible with a pending chord: commit so it carries the held mask.
            self.commit(&mut out);
        }
        self.flush_motion(&mut out);
        for (bit, dir) in [(WHEEL_UP, Wheel::Up), (WHEEL_DOWN, Wheel::Down)] {
            if wheel & bit != 0 {
                let mask = self.out_mask;
                self.push(&mut out, mask, s.x, s.y, Some(dir));
                self.push(&mut out, mask, s.x, s.y, None);
            }
        }
        out
    }

    fn press(
        &mut self,
        out: &mut Vec<LogicalSample>,
        downs: u8,
        mods: u8,
        x: i32,
        y: i32,
        at: u64,
    ) {
        if let Some(p) = &self.pending {
            let cand = p.phys | downs;
            let others = self.group_live();
            if self.extends(cand, p.mods, others, false) {
                let p = self.pending.as_mut().expect("pending");
                p.phys = cand;
                p.downs.extend(bits(downs).map(|b| (b, x, y)));
                if !self.extends(cand, self.pending.as_ref().expect("pending").mods, others, true) {
                    self.commit(out);
                }
                return;
            }
            self.commit(out);
        }
        self.pending = Some(Pending {
            mods,
            start: at,
            phys: downs,
            origin: (x, y),
            downs: bits(downs).map(|b| (b, x, y)).collect(),
        });
        if self.window_ms == 0 || !self.extends(downs, mods, self.group_live(), true) {
            self.commit(out);
        }
    }

    /// Some eligible multi-button trigger contains `set` (strictly if
    /// `proper`) and its missing buttons are not held by other groups.
    fn extends(&self, set: u8, mods: u8, others: u8, proper: bool) -> bool {
        self.rules.iter().any(|r| {
            r.phys.count_ones() >= 2
                && (r.mods == mods || r.mods == 0)
                && r.phys & set == set
                && (!proper || r.phys != set)
                && (r.phys & !set) & others == 0
        })
    }

    fn commit(&mut self, out: &mut Vec<LogicalSample>) {
        let Some(p) = self.pending.take() else { return };
        let mut rest = p.phys;
        let best = self
            .rules
            .iter()
            .filter(|r| {
                r.phys.count_ones() >= 2
                    && r.phys & p.phys == r.phys
                    && (r.mods == p.mods || r.mods == 0)
            })
            .max_by_key(|r| (r.phys.count_ones(), r.mods == p.mods, std::cmp::Reverse(r.phys)))
            .copied();
        if let Some(r) = best {
            rest &= !r.phys;
            self.groups.push(Group { live: r.phys, logical: r.target, released: false });
            self.emit_to(out, self.logical(), p.origin.0, p.origin.1);
        }
        for (bit, x, y) in p.downs {
            if rest & bit != 0 {
                let logical = self.single(bit, p.mods);
                self.groups.push(Group { live: bit, logical, released: false });
                self.emit_to(out, self.logical(), x, y);
            }
        }
    }

    /// Exact modifiers, else unmodified, else identity.
    fn single(&self, bit: u8, mods: u8) -> u8 {
        let find = |m: u8| self.rules.iter().find(|r| r.phys == bit && r.mods == m);
        find(mods).or_else(|| find(0)).map_or(bit, |r| r.target)
    }

    fn beyond_slop(&self, (x0, y0): (i32, i32), (x, y): (i32, i32)) -> bool {
        let dx = i64::from(x) - i64::from(x0);
        let dy = i64::from(y) - i64::from(y0);
        let slop = i64::from(self.slop_px);
        dx * dx + dy * dy > slop * slop
    }

    fn group_live(&self) -> u8 {
        self.groups.iter().fold(0, |a, g| a | g.live)
    }

    /// Union of live owners; shared bits stay down until every owner goes.
    fn logical(&self) -> u8 {
        self.groups.iter().filter(|g| !g.released).fold(0, |a, g| a | g.logical)
    }

    /// Releases B3→B1 then presses B1→B3, one sample per changed bit.
    fn emit_to(&mut self, out: &mut Vec<LogicalSample>, target: u8, x: i32, y: i32) {
        for bit in BITS.iter().rev() {
            if self.out_mask & bit != 0 && target & bit == 0 {
                let mask = self.out_mask & !bit;
                self.push(out, mask, x, y, None);
            }
        }
        for bit in BITS {
            if self.out_mask & bit == 0 && target & bit != 0 {
                let mask = self.out_mask | bit;
                self.push(out, mask, x, y, None);
            }
        }
    }

    fn flush_motion(&mut self, out: &mut Vec<LogicalSample>) {
        if self.pending.is_none() && self.out_pos != Some(self.cur) {
            let (x, y) = self.cur;
            self.push(out, self.out_mask, x, y, None);
        }
    }

    fn push(
        &mut self,
        out: &mut Vec<LogicalSample>,
        buttons: u8,
        x: i32,
        y: i32,
        wheel: Option<Wheel>,
    ) {
        self.out_mask = buttons;
        self.out_pos = Some((x, y));
        out.push(LogicalSample { x, y, buttons, wheel });
    }
}

fn bits(set: u8) -> impl Iterator<Item = u8> {
    BITS.into_iter().filter(move |b| set & b != 0)
}
