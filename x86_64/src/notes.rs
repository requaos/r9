//! Pure stack-bounds validation for note delivery (PROC-04).
//!
//! A note is delivered by writing a saved `Ureg` and the note text onto
//! the interrupted process's stack and redirecting the return frame into
//! its `notify` handler.  Everything here decides whether that write is
//! safe without touching user memory: the frame layout in checked
//! arithmetic, the exact writable stack extent it must lie in, and the
//! handler's place in executable text.  `syscall.rs` performs the write
//! only after a plan passes.

#![forbid(unsafe_code)]

use crate::proc::{MAX_ATTACHED, Segments};

/// The saved frame's frozen size on this architecture (`UREG_SIZE`).
pub const FRAME_SIZE: u64 = 184;

/// The donor's debug preserve below the interrupted SP.  Nothing below
/// `sp - PRESERVE` is written, and the whole window down to it must be
/// one stack.
pub const PRESERVE: u64 = 256;
/// The chain word just below the saved frame.
pub const CHAIN: u64 = 8;
/// The three argument homes below the note text.
pub const HOMES: u64 = 3 * 8;

/// The kernel's refusal, naming the forged frame for the exit record.
pub const BAD_STACK: &str = "note: bad note stack (stack spoofing refused)";
/// The handler refused before delivery: its PC is not executable text.
pub const BAD_HANDLER: &str = "note: bad notify handler (spoofed handler refused)";

/// A writable stack extent, `[start, end)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackRange {
    pub start: u64,
    pub end: u64,
}

impl StackRange {
    pub const fn new(start: u64, end: u64) -> Self {
        Self { start, end }
    }

    /// Whether `[start, end)` is non-empty and wholly inside this extent.
    pub fn contains(&self, start: u64, end: u64) -> bool {
        start >= self.start && end <= self.end && start < end
    }
}

/// The most extents one process can have: the primary stack's two pieces
/// around the Tos page, and every attached segment (each potentially a
/// thread stack).
const MAX_STACKS: usize = 2 + MAX_ATTACHED;

/// Every writable stack extent of one process: the primary stack without
/// its Tos page, and each writable attached segment with an `SG_RONLY`
/// guard page immediately below it — the `std::thread` shape.
#[derive(Clone, Copy)]
pub struct StackSet {
    ranges: [StackRange; MAX_STACKS],
    len: usize,
}

impl StackSet {
    pub const fn empty() -> Self {
        Self { ranges: [StackRange { start: 0, end: 0 }; MAX_STACKS], len: 0 }
    }

    /// The extents `segments` says this process may take a note on.
    pub fn of(segments: &Segments) -> Self {
        let mut set = Self::empty();
        set.push_primary(
            segments.stack.0.start as u64,
            segments.stack.0.end as u64,
            segments.tos.0.start as u64,
            segments.tos.0.end as u64,
        );
        // A writable attached segment is a thread stack when an SG_RONLY
        // guard page sits immediately below it: the shape `std::thread`
        // attaches (rt.rs), and nothing else the kernel builds.  The
        // shared class is no disqualifier — RFSTACK marks a thread's own
        // stack shared with the child it spawns.
        for seg in &segments.attached {
            if seg.ronly {
                continue;
            }
            let guarded =
                segments.attached.iter().any(|guard| guard.ronly && guard.top == seg.base);
            if guarded {
                set.push(StackRange::new(seg.base as u64, seg.top as u64));
            }
        }
        set
    }

    fn push(&mut self, range: StackRange) {
        if range.start >= range.end || self.len >= MAX_STACKS {
            return;
        }
        self.ranges[self.len] = range;
        self.len += 1;
    }

    /// The primary stack as writable extents: the Tos page is no stack,
    /// wherever the architecture places it in the window.
    fn push_primary(&mut self, start: u64, end: u64, tos_start: u64, tos_end: u64) {
        if start >= end {
            return;
        }
        if tos_start >= end || tos_end <= start {
            self.push(StackRange::new(start, end));
            return;
        }
        if start < tos_start {
            self.push(StackRange::new(start, tos_start.min(end)));
        }
        if tos_end < end {
            self.push(StackRange::new(tos_end.max(start), end));
        }
    }

    /// The one extent holding the whole window.
    pub fn holding(&self, start: u64, end: u64) -> Option<StackRange> {
        self.ranges[..self.len].iter().copied().find(|range| range.contains(start, end))
    }
}

/// The delivery write's layout: `[final_sp, window_end)` is written, the
/// frame resumes at `handler` with `sp = final_sp`, and the whole
/// `[final_sp, sp)` window rests in `stack`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoteFrame {
    pub final_sp: u64,
    pub nureg: u64,
    pub msg_va: u64,
    pub window_end: u64,
    pub stack: StackRange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteError {
    BadStack,
    BadHandler,
}

impl NoteError {
    pub const fn message(self) -> &'static str {
        match self {
            NoteError::BadStack => BAD_STACK,
            NoteError::BadHandler => BAD_HANDLER,
        }
    }
}

/// Plan a delivery for an interrupted `sp`: checked arithmetic for the
/// donor layout, one whole-window check that `[final_sp, sp)` lies inside
/// a single writable stack extent, and the handler's text check.
pub fn plan_delivery(
    sp: u64,
    frame_size: u64,
    err_max: u64,
    handler_in_text: bool,
    stacks: &StackSet,
) -> Result<NoteFrame, NoteError> {
    if !handler_in_text {
        return Err(NoteError::BadHandler);
    }
    // The donor layout, arithmetic checked at every step (a pathological
    // user sp must refuse, never wrap into a "valid" low address):
    //   nureg = sp - 256 - sizeof(Ureg), aligned down;
    //   msg   = nureg - (8 + ERRMAX);
    //   sp    = msg - 3 words.
    let nureg = sp.checked_sub(PRESERVE + frame_size).ok_or(NoteError::BadStack)? & !7u64;
    let msg_va = nureg.checked_sub(CHAIN + err_max).ok_or(NoteError::BadStack)?;
    let final_sp = msg_va.checked_sub(HOMES).ok_or(NoteError::BadStack)?;
    let window_end = nureg.checked_add(frame_size).ok_or(NoteError::BadStack)?;
    if window_end > sp {
        return Err(NoteError::BadStack);
    }
    // Whole-window membership: the preserve, the saved frame, the chain,
    // the note text and the arg homes all rest in ONE writable stack
    // extent.  Nothing writes into a guard, the Tos page, a heap or an
    // unmapped hole.
    let stack = stacks.holding(final_sp, sp).ok_or(NoteError::BadStack)?;
    Ok(NoteFrame { final_sp, nureg, msg_va, window_end, stack })
}

/// Whether the saved frame at `nureg` — `[nureg - CHAIN, nureg +
/// frame_size)` — lies in the stack the delivery chose.  NOTED reads it
/// from there.
pub fn saved_frame_in(stack: StackRange, nureg: u64, frame_size: u64) -> bool {
    let Some(start) = nureg.checked_sub(CHAIN) else {
        return false;
    };
    let Some(end) = nureg.checked_add(frame_size) else {
        return false;
    };
    stack.contains(start, end)
}

/// Whether a NOTED resume target lies in the delivery's stack: `len` is
/// the NSAVE trampoline's homes, and zero asks only that the pointer
/// itself rests in the stack (the interrupted sp of NCONT/NRSTR).
pub fn resume_in(stack: StackRange, resume_sp: u64, len: u64) -> bool {
    if resume_sp < stack.start || resume_sp > stack.end {
        return false;
    }
    if len == 0 {
        return true;
    }
    resume_sp.checked_add(len).is_some_and(|end| end <= stack.end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::{Segments, image_seg};
    use port::attach::AttachedSeg;
    use port::image::Image;
    use port::mem::VirtRange;

    const K: usize = 0x1000;
    const TEXT: usize = 0x20_0000;
    const RODATA: usize = 0x21_0000;
    const DATA: usize = 0x22_0000;
    const HEAP: usize = 0x23_0000;
    const STACK_BOTTOM: usize = 0x1000_0000;
    const STACK_TOP: usize = 0x1010_0000;
    const TOS: usize = STACK_TOP - 2 * K;
    const TOS_END: usize = TOS + K;
    const THREAD_STACK: usize = 0x3000_0000;
    const THREAD_TOP: usize = 0x3020_0000;
    const GUARD: usize = THREAD_STACK - K;

    fn attached(base: usize, top: usize, ronly: bool) -> AttachedSeg {
        AttachedSeg { base, top, shared: false, ronly, cexec: true, segment: None }
    }

    fn segments() -> Segments {
        let image = Image::new(
            &[
                image_seg(TEXT, K, 0, K, true, false),
                image_seg(RODATA, K, K, K, false, false),
                image_seg(DATA, K, 2 * K, K, false, true),
            ],
            TEXT,
            3 * K as u64,
            usize::MAX,
        )
        .expect("the mock image");
        Segments {
            image,
            heap: VirtRange::with_len(HEAP, K),
            stack: VirtRange::with_end(STACK_BOTTOM, STACK_TOP),
            tos: VirtRange::with_len(TOS, K),
            attached: vec![
                attached(THREAD_STACK, THREAD_TOP, false),
                attached(GUARD, THREAD_STACK, true),
            ],
        }
    }

    fn set() -> StackSet {
        StackSet::of(&segments())
    }

    #[test]
    fn a_primary_stack_delivery_fits() {
        let set = set();
        let sp = (STACK_TOP - 64) as u64;
        let frame = plan_delivery(sp, FRAME_SIZE, 128, true, &set)
            .expect("the top stack page takes a note frame");
        assert_eq!(frame.stack, StackRange::new(TOS_END as u64, STACK_TOP as u64));
        assert!(frame.final_sp >= TOS_END as u64, "the window stays off the Tos page");

        let sp = (TOS - 64) as u64;
        let frame = plan_delivery(sp, FRAME_SIZE, 128, true, &set)
            .expect("the stack below the Tos page takes a note frame");
        assert_eq!(frame.stack, StackRange::new(STACK_BOTTOM as u64, TOS as u64));
        assert!(frame.final_sp >= STACK_BOTTOM as u64);
    }

    #[test]
    fn an_attached_thread_stack_above_its_guard_takes_a_note() {
        let set = set();
        let sp = (THREAD_TOP - 64) as u64;
        let frame = plan_delivery(sp, FRAME_SIZE, 128, true, &set)
            .expect("a std::thread stack takes a note frame");
        assert_eq!(frame.stack, StackRange::new(THREAD_STACK as u64, THREAD_TOP as u64));

        // A writable attached segment with no guard below is no thread
        // stack: nothing says a note belongs on it.
        let mut naked = segments();
        naked.attached.clear();
        naked.attached.push(attached(THREAD_STACK, THREAD_TOP, false));
        assert_eq!(
            plan_delivery(sp, FRAME_SIZE, 128, true, &StackSet::of(&naked)),
            Err(NoteError::BadStack)
        );
    }

    #[test]
    fn non_stack_frames_are_refused() {
        let set = set();
        let cases = [
            ("heap", (HEAP + 0x100) as u64),
            ("data", (DATA + 0x100) as u64),
            ("text", (TEXT + 0x100) as u64),
            ("rodata", (RODATA + 0x100) as u64),
            ("tos", (TOS + 0x100) as u64),
            ("guard", (GUARD + 0x100) as u64),
            ("unmapped", 0x5000_0000),
            ("kernel", 0xffff_8000_0000_0000),
            ("wrap", 0x10),
        ];
        for (what, sp) in cases {
            assert_eq!(
                plan_delivery(sp, FRAME_SIZE, 128, true, &set),
                Err(NoteError::BadStack),
                "{what} must not take a note frame"
            );
        }
        // The window straddles the stack's bottom edge.
        assert_eq!(
            plan_delivery((STACK_BOTTOM + 100) as u64, FRAME_SIZE, 128, true, &set),
            Err(NoteError::BadStack)
        );
        // It crosses out of the top page into the Tos page below.
        assert_eq!(
            plan_delivery((TOS_END + 100) as u64, FRAME_SIZE, 128, true, &set),
            Err(NoteError::BadStack)
        );
        // It runs off the guard-side foot of a thread stack.
        assert_eq!(
            plan_delivery((THREAD_STACK + 100) as u64, FRAME_SIZE, 128, true, &set),
            Err(NoteError::BadStack)
        );
    }

    /// fpprobe's note-sync sp, ~0xd00 under the arguments, is stack; the Tos page is not.
    #[test]
    fn the_exec_stack_takes_a_note_below_the_tos_page() {
        use crate::exec::{USTACKTOP, USTKSIZE, stack_windows};
        let (stack, tos) = stack_windows();
        let mut segments = segments();
        segments.stack = stack;
        segments.tos = tos;
        segments.attached.clear();
        let set = StackSet::of(&segments);
        let top = USTACKTOP as u64;
        let tos_foot = top - K as u64;

        let sp = tos_foot - 0xd00;
        let frame = plan_delivery(sp, FRAME_SIZE, 128, true, &set)
            .expect("main's first frames take a note");
        assert_eq!(frame.final_sp, 0x7fff_ffff_d0a8);
        assert_eq!(frame.window_end, 0x7fff_ffff_d200);
        assert_eq!(frame.stack, StackRange::new((USTACKTOP - USTKSIZE) as u64, tos_foot));

        for sp in [tos_foot - 0x20, tos_foot - 2 * K as u64 + 0x10] {
            assert!(plan_delivery(sp, FRAME_SIZE, 128, true, &set).is_ok(), "sp {sp:#x}");
        }
        for sp in [top - 0x100, tos_foot + 0x100, top] {
            assert_eq!(
                plan_delivery(sp, FRAME_SIZE, 128, true, &set),
                Err(NoteError::BadStack),
                "sp {sp:#x} writes into the Tos page"
            );
        }
    }

    #[test]
    fn a_spoofed_handler_is_refused() {
        let segments = segments();
        let set = StackSet::of(&segments);
        let sp = (STACK_TOP - 64) as u64;
        for (what, pc, want) in [
            ("text", TEXT, true),
            ("text byte", TEXT + 1, true),
            ("data", DATA, false),
            ("rodata", RODATA, false),
            ("stack", STACK_TOP - 8, false),
            ("heap", HEAP, false),
            ("guard", GUARD, false),
            ("unmapped", 0x5000_0000, false),
            ("kernel", 0xffff_8000_0000_0000, false),
            ("zero", 0, false),
        ] {
            let in_text = segments.image.is_exec(pc);
            assert_eq!(in_text, want, "{what}: is_exec");
            let planned = plan_delivery(sp, FRAME_SIZE, 128, in_text, &set);
            assert_eq!(
                planned.is_ok(),
                want,
                "{what}: a note handler in {what} must be {}",
                if want { "taken" } else { "refused" }
            );
            if !want {
                assert_eq!(planned, Err(NoteError::BadHandler));
            }
        }
    }

    #[test]
    fn the_saved_frame_must_rest_in_the_chosen_stack() {
        let stack = StackRange::new(0x1000_0000, 0x1010_0000);
        assert!(saved_frame_in(stack, 0x1000_1000, FRAME_SIZE));
        assert!(!saved_frame_in(stack, 0x2000_1000, FRAME_SIZE), "heap");
        assert!(!saved_frame_in(stack, 0x0ff0_0000, FRAME_SIZE), "below");
        assert!(!saved_frame_in(stack, 0x1010_0000, FRAME_SIZE), "past the top");
        assert!(!saved_frame_in(stack, 8, FRAME_SIZE), "underflow");
    }

    #[test]
    fn a_resume_target_must_rest_in_the_chosen_stack() {
        let stack = StackRange::new(0x1000_0000, 0x1010_0000);
        assert!(resume_in(stack, 0x1000_1000, 0));
        assert!(resume_in(stack, 0x1010_0000, 0), "an sp one past the stack is a pointer");
        assert!(!resume_in(stack, 0x2000_1000, 0), "heap");
        assert!(!resume_in(stack, 0x0ff0_0000, 0), "below");
        assert!(resume_in(stack, 0x1000_1000, 4 * 8));
        assert!(!resume_in(stack, 0x1010_0000, 4 * 8), "homes past the top");
        assert!(!resume_in(stack, 0x1000_1000, u64::MAX), "wraparound");
    }
}
