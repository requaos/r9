//! Host tests for the portable present queue/swapchain core.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use port::devdraw::{Framebuffer2D, Rect};
use port::Result;
use std::rc::Rc;

use super::dmabuf::*;
use super::present::*;

const PARTIAL_TAG: u32 = 0xDEAD_BEEF;

#[derive(Clone, Debug, PartialEq, Eq)]
struct FrameContent {
    tag: u32,
    pixels: Option<Vec<u32>>,
}

impl FrameContent {
    fn tag(tag: u32) -> Self {
        Self { tag, pixels: None }
    }

    fn pixels(tag: u32, pixels: Vec<u32>) -> Self {
        Self { tag, pixels: Some(pixels) }
    }
}

#[derive(Clone, Debug)]
struct PendingFlip {
    surface: FlipSurface,
    out_fence: Option<FenceId>,
    snapshot: FrameContent,
}

struct TargetShared {
    mode: DisplayMode,
    pending: Option<PendingFlip>,
    front: Option<FlipSurface>,
    front_content: Option<FrameContent>,
    queued: u64,
    seq: u32,
    released: Vec<FlipSurface>,
    memory: Rc<RefCell<BTreeMap<DmaBufHandle, FrameContent>>>,
    fail_queue: bool,
}

#[derive(Clone)]
struct MockFlipTarget {
    shared: Rc<RefCell<TargetShared>>,
}

impl MockFlipTarget {
    fn new(mode: DisplayMode, memory: Rc<RefCell<BTreeMap<DmaBufHandle, FrameContent>>>) -> Self {
        Self {
            shared: Rc::new(RefCell::new(TargetShared {
                mode,
                pending: None,
                front: None,
                front_content: None,
                queued: 0,
                seq: 0,
                released: Vec::new(),
                memory,
                fail_queue: false,
            })),
        }
    }

    fn mode(&self) -> DisplayMode {
        self.shared.borrow().mode
    }

    fn front_handle(&self) -> Option<DmaBufHandle> {
        self.shared.borrow().front.map(|s| s.handle)
    }

    fn front_content(&self) -> Option<FrameContent> {
        self.shared.borrow().front_content.clone()
    }

    fn pending_handle(&self) -> Option<DmaBufHandle> {
        self.shared.borrow().pending.as_ref().map(|p| p.surface.handle)
    }

    fn pending_surface(&self) -> Option<FlipSurface> {
        self.shared.borrow().pending.as_ref().map(|p| p.surface)
    }

    fn pending_content(&self) -> Option<FrameContent> {
        self.shared.borrow().pending.as_ref().map(|p| p.snapshot.clone())
    }

    fn queued_count(&self) -> u64 {
        self.shared.borrow().queued
    }

    fn released_count(&self) -> usize {
        self.shared.borrow().released.len()
    }

    fn set_fail_queue(&self, fail: bool) {
        self.shared.borrow_mut().fail_queue = fail;
    }
}

impl FlipTarget for MockFlipTarget {
    fn set_mode(&mut self, mode: DisplayMode) -> Result<()> {
        mode.validate()?;
        let mut shared = self.shared.borrow_mut();
        shared.pending = None;
        shared.front = None;
        shared.front_content = None;
        shared.mode = mode;
        Ok(())
    }

    fn queue_flip(&mut self, surface: FlipSurface, out_fence: Option<FenceId>) -> Result<()> {
        let mut shared = self.shared.borrow_mut();
        if shared.fail_queue {
            return Err("present-test: injected target queue failure");
        }
        if shared.pending.is_some() {
            return Err("present-test: target flip already pending");
        }
        let mode = shared.mode;
        if surface.width != mode.width
            || surface.height != mode.height
            || surface.stride < mode.width * 4
        {
            return Err("present-test: surface does not match target mode");
        }
        let snapshot = shared
            .memory
            .borrow()
            .get(&surface.handle)
            .cloned()
            .unwrap_or_else(|| FrameContent::tag(PARTIAL_TAG));
        shared.pending = Some(PendingFlip { surface, out_fence, snapshot });
        shared.queued += 1;
        Ok(())
    }

    fn vblank(&mut self, timestamp_ns: u64) -> Result<Option<TargetVblank>> {
        let mut shared = self.shared.borrow_mut();
        shared.seq = shared.seq.wrapping_add(1);
        let sequence = shared.seq;
        let event = if let Some(pending) = shared.pending.take() {
            let released = shared.front.replace(pending.surface);
            if let Some(old) = released {
                shared.released.push(old);
            }
            shared.front_content = Some(pending.snapshot);
            Some(TargetVblank {
                sequence,
                timestamp_ns,
                displayed: Some(pending.surface),
                released,
                out_fence: pending.out_fence,
            })
        } else {
            Some(TargetVblank {
                sequence,
                timestamp_ns,
                displayed: None,
                released: None,
                out_fence: None,
            })
        };
        Ok(event)
    }

    fn release(&mut self) -> Result<()> {
        let mut shared = self.shared.borrow_mut();
        shared.pending = None;
        shared.front = None;
        shared.front_content = None;
        Ok(())
    }

    fn has_pending_flip(&self) -> bool {
        self.shared.borrow().pending.is_some()
    }
}

struct MockGpuFence {
    completed: BTreeSet<FenceId>,
    polls: u64,
    waits: u64,
    fail_poll: bool,
    fail_wait: bool,
    fail_message: &'static str,
}

impl MockGpuFence {
    fn new() -> Self {
        Self {
            completed: BTreeSet::new(),
            polls: 0,
            waits: 0,
            fail_poll: false,
            fail_wait: false,
            fail_message: "gpu: simulated reset",
        }
    }

    fn complete(&mut self, fence: FenceId) {
        self.completed.insert(fence);
    }

    fn set_fail_poll(&mut self, fail: bool) {
        self.fail_poll = fail;
    }

    fn set_fail_wait(&mut self, fail: bool) {
        self.fail_wait = fail;
    }

    fn set_fail_message(&mut self, message: &'static str) {
        self.fail_message = message;
    }

    fn polls(&self) -> u64 {
        self.polls
    }

    fn waits(&self) -> u64 {
        self.waits
    }
}

impl GpuFenceSource for MockGpuFence {
    fn poll(&mut self, fence: FenceId) -> Result<bool> {
        self.polls += 1;
        if self.fail_poll {
            return Err(self.fail_message);
        }
        Ok(self.completed.contains(&fence))
    }

    fn wait(&mut self, fence: FenceId) -> Result<()> {
        self.waits += 1;
        if self.fail_wait {
            return Err(self.fail_message);
        }
        if self.completed.contains(&fence) { Ok(()) } else { Err(ERR_PRESENT_GPU_TIMEOUT) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncKind {
    ForDevice,
    ForCpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SyncCall {
    kind: SyncKind,
    handle: DmaBufHandle,
    offset: u64,
    len: u64,
}

#[derive(Default)]
struct SyncShared {
    calls: RefCell<Vec<SyncCall>>,
}

struct MockCacheSync {
    shared: Rc<SyncShared>,
}

impl CacheSync for MockCacheSync {
    fn sync_for_device(
        &mut self,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()> {
        self.shared.calls.borrow_mut().push(SyncCall {
            kind: SyncKind::ForDevice,
            handle,
            offset,
            len,
        });
        Ok(())
    }

    fn sync_for_cpu(
        &mut self,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()> {
        self.shared.calls.borrow_mut().push(SyncCall {
            kind: SyncKind::ForCpu,
            handle,
            offset,
            len,
        });
        Ok(())
    }
}

fn err<T: core::fmt::Debug>(result: Result<T>) -> &'static str {
    match result {
        Ok(v) => panic!("expected error, got {v:?}"),
        Err(e) => e,
    }
}

fn ctx(n: u32) -> ContextId {
    ContextId(n)
}

fn small_mode() -> DisplayMode {
    DisplayMode::new(64, 32, 60)
}

fn memory() -> Rc<RefCell<BTreeMap<DmaBufHandle, FrameContent>>> {
    Rc::new(RefCell::new(BTreeMap::new()))
}

fn set_tag(
    memory: &Rc<RefCell<BTreeMap<DmaBufHandle, FrameContent>>>,
    handle: DmaBufHandle,
    tag: u32,
) {
    memory.borrow_mut().insert(handle, FrameContent::tag(tag));
}

fn cpu_frame(handle: DmaBufHandle) -> FrameSubmission {
    FrameSubmission { buffer: handle, gpu_fence: None, out_fence: None }
}

fn cpu_frame_with_out(handle: DmaBufHandle, out_fence: Option<FenceId>) -> FrameSubmission {
    FrameSubmission { buffer: handle, gpu_fence: None, out_fence }
}

fn slot_for_handle(present: &PresentQueue, handle: DmaBufHandle) -> SlotInfo {
    for index in 0..present.queue_capacity() {
        if let Some(info) = present.slot_info(index)
            && info.handle == handle
        {
            return info;
        }
    }
    panic!("no slot for handle {handle:?}");
}

fn full_rect(mode: DisplayMode) -> Rect {
    Rect::from_coords(0, 0, mode.width as i32, mode.height as i32)
}

fn rect_bounds(width: u32, height: u32) -> Rect {
    Rect::from_coords(0, 0, width as i32, height as i32)
}

#[test]
fn damage_normalization_coalescing_and_occlusion_exclusion() {
    let bounds = rect_bounds(1920, 1080);
    let rects = vec![
        Rect::from_coords(-50, -10, 40, 40),
        Rect::from_coords(100, 100, 150, 150),
        Rect::from_coords(120, 120, 170, 170),
        Rect::from_coords(300, 300, 300, 320),
        Rect::from_coords(2000, 100, 2100, 200),
        Rect::from_coords(100, 100, 150, 150),
    ];
    let normalized = normalize_damage(&rects, bounds);
    for r in &normalized {
        assert!(r.intersect(bounds) == Some(*r));
        assert!(!r.is_empty());
    }
    let coalesced = coalesce_damage(&rects, bounds, MAX_DAMAGE_RECTS);
    assert_eq!(
        coalesced,
        vec![
            Rect::from_coords(0, 0, 40, 40),
            Rect::from_coords(100, 100, 170, 170),
        ]
    );
    assert!(normalized.len() >= coalesced.len());

    // Touching rectangles coalesce; disjoint rectangles stay separate until a
    // tight max_rects bound collapses them to their union.
    let adjacent = vec![
        Rect::from_coords(10, 10, 20, 20),
        Rect::from_coords(20, 10, 30, 20),
    ];
    assert_eq!(coalesce_damage(&adjacent, bounds, MAX_DAMAGE_RECTS), vec![Rect::from_coords(10, 10, 30, 20)]);
    let disjoint = vec![
        Rect::from_coords(0, 0, 10, 10),
        Rect::from_coords(50, 50, 60, 60),
        Rect::from_coords(90, 90, 100, 100),
    ];
    assert_eq!(coalesce_damage(&disjoint, bounds, MAX_DAMAGE_RECTS).len(), 3);
    assert_eq!(
        coalesce_damage(&disjoint, bounds, 2),
        vec![Rect::from_coords(0, 0, 100, 100)]
    );
    assert_eq!(damage_union(&disjoint), Some(Rect::from_coords(0, 0, 100, 100)));
    assert_eq!(damage_union(&[]), None);

    // Occlusion subtraction removes covered areas and leaves side strips.
    let cover = Rect::from_coords(40, 20, 80, 60);
    assert!(subtract_damage(&[Rect::from_coords(50, 30, 60, 40)], cover).is_empty());
    let strips = subtract_damage(&[Rect::from_coords(20, 10, 100, 80)], cover);
    assert!(!strips.is_empty());
    for strip in &strips {
        assert!(strip.intersect(cover).is_none());
        assert!(strip.intersect(Rect::from_coords(20, 10, 100, 80)) == Some(*strip));
    }

    let mut acc = DamageAccumulator::new(1920, 1080, MAX_DAMAGE_RECTS);
    assert_eq!(acc.bounds(), bounds);
    assert!(acc.is_empty());
    // Fully occluded update produces no damage / no-op region.
    assert!(!acc.add_excluding(Rect::from_coords(50, 30, 60, 40), Some(cover)));
    assert!(acc.is_empty());
    assert!(acc.take().is_empty());
    // Partially occluded update keeps only the uncovered strips.
    assert!(acc.add_excluding(Rect::from_coords(20, 10, 100, 80), Some(cover)));
    let partial = acc.peek();
    assert!(!partial.is_empty());
    for r in &partial {
        assert!(r.intersect(Rect::from_coords(20, 10, 100, 80)) == Some(*r));
    }
    let taken = acc.take();
    assert!(acc.is_empty());
    assert_eq!(taken, partial);
}

#[test]
fn software_cursor_damage_and_blending() {
    // 2x2: red opaque, green opaque, blue translucent, transparent.
    let pixels = vec![0xFF00_00FF, 0x00FF_00FF, 0x0000_FF80, 0x0000_0000];
    assert_eq!(err(SoftwareCursor::new(0, 2, pixels.clone())), ERR_PRESENT_CURSOR);
    assert_eq!(err(SoftwareCursor::new(2, 2, pixels[..2].to_vec())), ERR_PRESENT_CURSOR);
    let mut cursor = SoftwareCursor::new(2, 2, pixels).expect("cursor");
    let bounds = rect_bounds(32, 16);
    assert!(!cursor.visible());
    assert_eq!(cursor.rect(bounds), None);

    let d1 = cursor.update(4, 3, true, bounds);
    assert_eq!(d1.old_rect, None);
    assert_eq!(d1.new_rect, Some(Rect::from_coords(4, 3, 6, 5)));
    assert_eq!(d1.rects, vec![Rect::from_coords(4, 3, 6, 5)]);

    let d2 = cursor.update(5, 4, true, bounds);
    assert_eq!(d2.old_rect, Some(Rect::from_coords(4, 3, 6, 5)));
    assert_eq!(d2.new_rect, Some(Rect::from_coords(5, 4, 7, 6)));
    for r in &d2.rects {
        assert!(r.intersect(bounds) == Some(*r));
    }
    assert_eq!(cursor.x(), 5);
    assert_eq!(cursor.y(), 4);
    assert!(cursor.visible());

    let d3 = cursor.set_visible(false, bounds);
    assert_eq!(d3.old_rect, Some(Rect::from_coords(5, 4, 7, 6)));
    assert_eq!(d3.new_rect, None);
    assert!(!cursor.visible());

    // Edge clipping and off-screen moves produce no cursor rect.
    let d4 = cursor.update(31, 15, true, bounds);
    assert_eq!(d4.new_rect, Some(Rect::from_coords(31, 15, 32, 16)));
    let d5 = cursor.update(-10, -10, true, bounds);
    assert_eq!(d5.new_rect, None);
    assert_eq!(d5.old_rect, Some(Rect::from_coords(31, 15, 32, 16)));
    assert_eq!(d5.rects, vec![Rect::from_coords(31, 15, 32, 16)]);

    // Blend onto a framebuffer: opaque replaces, translucent mixes.
    let mut fb = Framebuffer2D::new(16, 16, 0x102030FF);
    cursor.update(2, 2, true, rect_bounds(16, 16));
    cursor.draw(&mut fb);
    assert_eq!(fb.pixel(2, 2), Some(0xFF00_00FF));
    assert_eq!(fb.pixel(3, 2), Some(0x00FF_00FF));
    let blended = fb.pixel(2, 3).expect("blended pixel");
    assert_ne!(blended, 0x0000_FF80);
    assert_eq!(blended & 0x000000FF, 0xFF);
    assert_eq!(fb.pixel(3, 3), Some(0x102030FF));
}

#[test]
fn display_mode_and_buffering_validation() {
    assert_eq!(err(DisplayMode::new(0, 1080, 60).validate()), ERR_PRESENT_MODE);
    assert_eq!(err(DisplayMode::new(1920, 0, 60).validate()), ERR_PRESENT_MODE);
    assert_eq!(err(DisplayMode::new(1920, 1080, 0).validate()), ERR_PRESENT_MODE);
    assert_eq!(err(DisplayMode::new(5000, 1080, 60).validate()), ERR_PRESENT_MODE);
    assert_eq!(err(DisplayMode::new(1920, 3000, 60).validate()), ERR_PRESENT_MODE);
    assert!(DisplayMode::new(1920, 1080, 60).validate().is_ok());
    assert_eq!(Buffering::from_count(2).expect("double").buffers(), 2);
    assert_eq!(Buffering::from_count(3).expect("triple").buffers(), 3);
    assert_eq!(err(Buffering::from_count(1)), ERR_PRESENT_BUFFERING);
    assert_eq!(err(Buffering::from_count(4)), ERR_PRESENT_BUFFERING);
}

#[test]
fn double_buffering_vblank_no_tearing_and_release_fence_gating() {
    let owner = ctx(1);
    let mode = small_mode();
    let mut present = PresentQueue::new(owner, mode, Buffering::Double).expect("present");
    assert_eq!(present.path(), PresentPath::Gpu);
    assert_eq!(present.mode(), mode);
    assert_eq!(present.buffering().buffers(), 2);
    assert_eq!(present.registry().buffer_count(), 2);
    assert_eq!(present.registry().mapping_count(), 4);
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();

    // Idle frames are not submitted: an empty pump schedules no flip.
    let idle = present.pump(&mut source, &mut target, 0).expect("idle pump");
    assert_eq!(idle.flips_queued, 0);
    assert_eq!(present.stats().submitted, 0);
    assert_eq!(target.queued_count(), 0);
    assert_eq!(present.front_handle(), None);

    // First frame is queued atomically but front does not change until vblank.
    let a = present.acquire_buffer().expect("acquire a");
    assert_eq!(present.slot_info(0).expect("slot0").state, SlotState::Acquired);
    let b_initial = present.slot_info(1).expect("slot1").handle;
    assert_ne!(a, b_initial);
    set_tag(&mem, a, 1);
    assert_eq!(
        present.submit_frame(cpu_frame(a), 1_000).expect("submit a"),
        SubmitOutcome::Ready
    );
    let report = present.pump(&mut source, &mut target, 1_000).expect("pump 1");
    assert_eq!(report.flips_queued, 1);
    assert_eq!(present.stats().flips_queued, 1);
    assert!(present.flip_pending());
    assert_eq!(present.queued_handle(), Some(a));
    assert_eq!(present.front_handle(), None);
    assert_eq!(target.pending_handle(), Some(a));
    assert_eq!(target.front_handle(), None, "no tearing before vblank");
    assert_eq!(present.slot_info(0).expect("slot0").state, SlotState::Queued);
    assert!(present.registry().fence_state(owner, a).expect("fence").display_release.is_some());

    // While A is queued and B is acquired/ready, double buffering has no free
    // slot and overwrite/reuse attempts are rejected.
    let b = present.acquire_buffer().expect("acquire b");
    assert_ne!(a, b);
    set_tag(&mem, b, 2);
    assert_eq!(
        present.submit_frame(cpu_frame(b), 2_000).expect("submit b"),
        SubmitOutcome::Ready
    );
    let report = present.pump(&mut source, &mut target, 2_000).expect("pump 2");
    assert_eq!(report.flips_queued, 0, "target has a pending atomic flip");
    assert_eq!(present.ready_len(), 1);
    assert_eq!(err(present.acquire_buffer()), ERR_PRESENT_NO_BUFFER);
    assert_eq!(
        err(present.resize(&mut target, DisplayMode::new(32, 16, 60))),
        ERR_PRESENT_RESIZE_BUSY
    );
    assert_eq!(present.mode(), mode);
    let rejected = present.stats().reuse_rejected;
    assert_eq!(
        err(present.submit_frame(cpu_frame(a), 2_500)),
        ERR_PRESENT_BUFFER_BUSY
    );
    assert_eq!(
        err(present.submit_frame(cpu_frame(b), 2_500)),
        ERR_PRESENT_BUFFER_BUSY
    );
    assert_eq!(present.stats().reuse_rejected, rejected + 2);
    assert_eq!(err(present.submit_frame(cpu_frame(DmaBufHandle::new(DmaBufId(999), 1)), 2_500)), ERR_PRESENT_UNKNOWN_BUFFER);

    // Vblank swaps only at vblank. B is queued for the next vblank; A remains
    // busy with a pending release fence until it is actually released.
    let ev1 = present.handle_vblank(&mut target, 16_666_667).expect("vblank 1").expect("event");
    assert_eq!(ev1.sequence, 1);
    assert_eq!(ev1.timestamp_ns, 16_666_667);
    assert!(ev1.flipped);
    assert_eq!(ev1.displayed, Some(a));
    assert_eq!(ev1.released, None);
    assert_eq!(present.front_handle(), Some(a));
    assert_eq!(target.front_handle(), Some(a));
    assert_eq!(target.front_content().expect("content").tag, 1);
    assert_eq!(present.vblank_sequence(), 1);
    assert_eq!(present.last_vblank_ns(), 16_666_667);
    assert_eq!(present.stats().frames_displayed, 1);
    assert_eq!(present.slot_info(0).expect("slot0").state, SlotState::Front);
    assert_eq!(present.slot_info(1).expect("slot1").state, SlotState::Queued);
    assert_eq!(target.pending_handle(), Some(b));
    assert_eq!(present.queued_handle(), Some(b));
    assert!(!present.registry().is_reusable(owner, a).expect("a busy"));
    assert_eq!(err(present.acquire_buffer()), ERR_PRESENT_NO_BUFFER);

    let ev2 = present.handle_vblank(&mut target, 33_333_333).expect("vblank 2").expect("event");
    assert_eq!(ev2.sequence, 2);
    assert_eq!(ev2.displayed, Some(b));
    assert_eq!(ev2.released, Some(a));
    assert_eq!(present.front_handle(), Some(b));
    assert_eq!(target.front_handle(), Some(b));
    assert_eq!(target.front_content().expect("content").tag, 2);
    assert_eq!(present.slot_info(0).expect("slot0").state, SlotState::Free);
    assert_eq!(present.slot_info(1).expect("slot1").state, SlotState::Front);
    assert!(present.registry().is_reusable(owner, a).expect("a released"));
    assert_eq!(present.stats().buffers_released, 1);
    assert!(!present.flip_pending());
    assert_eq!(present.last_vblank_ns(), 33_333_333);

    // Released buffer is reusable; an idle tick with no submission leaves the
    // front intact and queues no flip.
    let a2 = present.acquire_buffer().expect("reacquire a");
    assert_eq!(a2, a);
    let submitted_before = present.stats().submitted;
    let flips_before = present.stats().flips_queued;
    let idle = present.pump(&mut source, &mut target, 40_000_000).expect("idle pump");
    assert_eq!(idle.flips_queued, 0);
    assert_eq!(present.stats().submitted, submitted_before);
    assert_eq!(present.stats().flips_queued, flips_before);
    assert_eq!(present.front_handle(), Some(b));

    // Non-monotonic vblank timestamp rejected without changing front.
    assert_eq!(err(present.handle_vblank(&mut target, 33_000_000)), ERR_PRESENT_VBLANK_ORDER);
    assert_eq!(present.front_handle(), Some(b));
}

#[test]
fn triple_buffering_rotation_and_out_of_order_gpu_fences() {
    let owner = ctx(1);
    let mode = small_mode();
    let mut present = PresentQueue::new_triple_for_test(owner, mode);
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();

    let b0 = present.acquire_buffer().expect("b0");
    let b1 = present.acquire_buffer().expect("b1");
    let b2 = present.acquire_buffer().expect("b2");
    assert_ne!(b0, b1);
    assert_ne!(b1, b2);
    assert_ne!(b0, b2);
    set_tag(&mem, b0, 10);
    set_tag(&mem, b1, 11);
    set_tag(&mem, b2, 12);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: b0,
                    gpu_fence: Some(FenceId(10)),
                    out_fence: Some(FenceId(100)),
                },
                100
            )
            .expect("submit b0"),
        SubmitOutcome::PendingGpu
    );
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: b1,
                    gpu_fence: Some(FenceId(11)),
                    out_fence: Some(FenceId(101)),
                },
                200
            )
            .expect("submit b1"),
        SubmitOutcome::PendingGpu
    );
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: b2,
                    gpu_fence: Some(FenceId(12)),
                    out_fence: Some(FenceId(102)),
                },
                300
            )
            .expect("submit b2"),
        SubmitOutcome::PendingGpu
    );
    assert_eq!(present.pending_gpu_len(), 3);
    assert_eq!(present.stats().max_queued_gpu, 3);
    assert_eq!(present.registry().fence_state(owner, b0).expect("f").gpu_completion.unwrap().fence, FenceId(10));
    assert_eq!(err(present.acquire_buffer()), ERR_PRESENT_NO_BUFFER);

    // Later GPU fences complete first; display must still poll the FIFO head
    // and must not queue any flip until fence 10 completes.
    source.complete(FenceId(11));
    source.complete(FenceId(12));
    let report = present.pump(&mut source, &mut target, 400).expect("pump blocked");
    assert_eq!(report.gpu_polls, 1);
    assert_eq!(report.gpu_completed, 0);
    assert_eq!(report.flips_queued, 0);
    assert_eq!(present.pending_gpu_len(), 3);
    assert_eq!(present.ready_len(), 0);
    assert!(!present.flip_pending());
    assert!(!target.has_pending_flip());
    assert_eq!(present.registry().fence_state(owner, b1).expect("f").gpu_completion.unwrap().phase, FencePhase::Pending);

    // Once head completes, all three ready frames are queued in submission order.
    source.complete(FenceId(10));
    let report = present.pump(&mut source, &mut target, 500).expect("pump all");
    assert_eq!(report.gpu_completed, 3);
    assert_eq!(report.flips_queued, 1);
    assert_eq!(present.pending_gpu_len(), 0);
    assert_eq!(present.ready_len(), 2);
    assert_eq!(target.pending_handle(), Some(b0));
    assert_eq!(present.front_handle(), None);
    assert_eq!(present.queued_handle(), Some(b0));
    assert_eq!(present.slot_info(0).expect("s0").state, SlotState::Queued);
    assert_eq!(present.slot_info(1).expect("s1").state, SlotState::Ready);
    assert_eq!(present.slot_info(2).expect("s2").state, SlotState::Ready);
    assert_eq!(present.registry().fence_state(owner, b0).expect("f").gpu_completion.unwrap().phase, FencePhase::Signaled);

    // Vblank 1 displays b0 and queues b1; release fence for b0 is still pending.
    let ev = present.handle_vblank(&mut target, 1_000_000).expect("vb1").expect("ev");
    assert_eq!(ev.sequence, 1);
    assert_eq!(ev.displayed, Some(b0));
    assert_eq!(ev.released, None);
    assert_eq!(ev.out_fence, Some(FenceId(100)));
    assert_eq!(present.last_out_fence(), Some(FenceId(100)));
    assert_eq!(present.stats().out_fences_completed, 1);
    assert_eq!(target.front_handle(), Some(b0));
    assert_eq!(present.front_handle(), Some(b0));
    assert_eq!(present.queued_handle(), Some(b1));
    assert_eq!(present.ready_len(), 1);
    assert_eq!(present.slot_info(0).expect("s0").state, SlotState::Front);
    assert_eq!(present.slot_info(1).expect("s1").state, SlotState::Queued);
    assert_eq!(present.slot_info(2).expect("s2").state, SlotState::Ready);
    assert_eq!(present.registry().fence_state(owner, b0).expect("f").display_release.unwrap().phase, FencePhase::Pending);
    assert_eq!(err(present.acquire_buffer()), ERR_PRESENT_NO_BUFFER);

    // Vblank 2 releases b0, displays b1, queues b2. Now b0 is reusable even
    // though b1 is front and b2 is queued: triple-buffer rotation.
    let ev = present.handle_vblank(&mut target, 2_000_000).expect("vb2").expect("ev");
    assert_eq!(ev.sequence, 2);
    assert_eq!(ev.displayed, Some(b1));
    assert_eq!(ev.released, Some(b0));
    assert_eq!(ev.out_fence, Some(FenceId(101)));
    assert_eq!(present.stats().buffers_released, 1);
    assert_eq!(present.slot_info(0).expect("s0").state, SlotState::Free);
    assert_eq!(present.slot_info(1).expect("s1").state, SlotState::Front);
    assert_eq!(present.slot_info(2).expect("s2").state, SlotState::Queued);
    assert!(present.registry().is_reusable(owner, b0).expect("b0 reusable"));
    assert!(!present.registry().is_reusable(owner, b1).expect("b1 busy"));

    let reused = present.acquire_buffer().expect("triple rotation acquire b0");
    assert_eq!(reused, b0);
    set_tag(&mem, reused, 13);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: reused,
                    gpu_fence: Some(FenceId(13)),
                    out_fence: Some(FenceId(103)),
                },
                2_100_000
            )
            .expect("submit frame 4"),
        SubmitOutcome::PendingGpu
    );
    source.complete(FenceId(13));
    let report = present.pump(&mut source, &mut target, 2_200_000).expect("pump 4");
    assert_eq!(report.gpu_completed, 1);
    assert_eq!(report.flips_queued, 0, "b2 flip pending at target");
    assert_eq!(present.ready_len(), 1);

    // Vblank 3 displays b2, releases b1, queues frame 4 on b0.
    let ev = present.handle_vblank(&mut target, 3_000_000).expect("vb3").expect("ev");
    assert_eq!(ev.displayed, Some(b2));
    assert_eq!(ev.released, Some(b1));
    assert_eq!(ev.out_fence, Some(FenceId(102)));
    assert_eq!(present.queued_handle(), Some(b0));
    assert_eq!(present.slot_info(0).expect("s0").state, SlotState::Queued);
    assert_eq!(present.slot_info(1).expect("s1").state, SlotState::Free);
    assert_eq!(present.slot_info(2).expect("s2").state, SlotState::Front);

    // Vblank 4 displays b0 again, releasing b2.
    let ev = present.handle_vblank(&mut target, 4_000_000).expect("vb4").expect("ev");
    assert_eq!(ev.displayed, Some(b0));
    assert_eq!(ev.released, Some(b2));
    assert_eq!(ev.out_fence, Some(FenceId(103)));
    assert_eq!(target.front_content().expect("content").tag, 13);
    assert_eq!(present.stats().frames_displayed, 4);
    assert_eq!(present.vblank_sequence(), 4);
    assert_eq!(present.last_vblank_ns(), 4_000_000);
}

trait PresentQueueTestExt {
    fn new_triple_for_test(owner: ContextId, mode: DisplayMode) -> Self;
}

impl PresentQueueTestExt for PresentQueue {
    fn new_triple_for_test(owner: ContextId, mode: DisplayMode) -> Self {
        PresentQueue::new(owner, mode, Buffering::Triple).expect("present triple")
    }
}

#[test]
fn sustained_1080p60_atomic_flips_out_of_order_gpu_fences_and_resize() {
    let owner = ctx(1);
    let mode = DisplayMode::new(1920, 1080, 60);
    let mut present = PresentQueue::new(owner, mode, Buffering::Triple).expect("present");
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();
    let mut in_flight: Vec<(FenceId, DmaBufHandle, u32, u64)> = Vec::new();
    let mut next_fence = 1000u64;
    let mut next_tag = 1u32;
    let mut displayed_tags: Vec<u32> = Vec::new();
    let mut out_of_order_completion = false;
    let mut last_event_seq = 0u32;
    let bounds = full_rect(mode);
    let tick_ns = 16_666_667u64;
    let ticks = 180u64;

    for tick in 0..ticks {
        let now = tick * tick_ns + 1_000_000;
        let front_before = present.front_handle();
        let target_front_before = target.front_handle();
        if let Ok(handle) = present.acquire_buffer() {
            assert!(present.registry().is_reusable(owner, handle).expect("acquired reusable"));
            let tag = next_tag;
            next_tag += 1;
            set_tag(&mem, handle, PARTIAL_TAG);
            let fence = FenceId(next_fence);
            next_fence += 1;
            let x = (tag as i32 * 13) % 1800;
            let raw_damage = vec![
                Rect::from_coords(x, 100, x + 120, 340),
                Rect::from_coords(x + 60, 240, x + 180, 420),
                Rect::from_coords(-40, -40, 64, 64),
                Rect::from_coords(1900, 1000, 2050, 1200),
                Rect::from_coords(x, 100, x + 120, 340),
            ];
            // Scheduling/diagnostic damage never affects the full-frame submit.
            let damage = coalesce_damage(&raw_damage, bounds, MAX_DAMAGE_RECTS);
            assert!(!damage.is_empty());
            assert!(damage.len() <= MAX_DAMAGE_RECTS);
            for r in &damage {
                assert_eq!(r.intersect(bounds), Some(*r));
            }
            let outcome = present
                .submit_frame(
                    FrameSubmission {
                        buffer: handle,
                        gpu_fence: Some(fence),
                        out_fence: Some(FenceId(100_000 + u64::from(tag))),
                    },
                    now,
                )
                .expect("submit sustained");
            assert_eq!(outcome, SubmitOutcome::PendingGpu);
            in_flight.push((fence, handle, tag, tick));
        }

        // Complete eligible GPU fences newest-first so newer fences complete
        // while older fences are still pending. Periodically leave the older
        // fence pending for a tick so out-of-order completion is exercised.
        let eligible: Vec<(FenceId, DmaBufHandle, u32, u64)> = if tick < 2 {
            Vec::new()
        } else {
            in_flight
                .iter()
                .filter(|e| tick.saturating_sub(e.3) >= 1)
                .map(|e| (e.0, e.1, e.2, e.3))
                .collect()
        };
        let mut to_complete: Vec<(FenceId, DmaBufHandle, u32, u64)> = Vec::new();
        if tick % 29 == 2 && eligible.len() >= 2 {
            if let Some(last) = eligible.last() {
                to_complete.push(*last);
            }
        } else {
            for e in eligible.iter().rev() {
                to_complete.push(*e);
            }
        }
        let mut completed_fences = BTreeSet::new();
        for (fence, handle, tag, _) in to_complete {
            if in_flight
                .iter()
                .any(|e| e.0.0 < fence.0 && !completed_fences.contains(&e.0))
            {
                out_of_order_completion = true;
            }
            set_tag(&mem, handle, tag);
            source.complete(fence);
            completed_fences.insert(fence);
        }
        in_flight.retain(|e| !completed_fences.contains(&e.0));

        let report = present.pump(&mut source, &mut target, now).expect("pump sustained");
        assert_eq!(present.front_handle(), front_before);
        assert_eq!(target.front_handle(), target_front_before, "no tearing before vblank");
        if report.flips_queued > 0 {
            assert!(present.flip_pending());
            assert_eq!(present.front_handle(), front_before);
        }

        let ev = present
            .handle_vblank(&mut target, now + tick_ns / 2)
            .expect("vblank sustained")
            .expect("event");
        assert_eq!(ev.sequence, last_event_seq + 1);
        last_event_seq = ev.sequence;
        assert_eq!(present.vblank_sequence(), ev.sequence);
        if ev.flipped {
            let content = target.front_content().expect("front content");
            assert_ne!(content.tag, PARTIAL_TAG, "partial/stale frame displayed");
            displayed_tags.push(content.tag);
            assert_eq!(target.front_handle(), present.front_handle());
        }
        assert!(present.pending_gpu_len() <= 3);
        assert!(present.ready_len() <= 3);
    }

    assert!(out_of_order_completion, "test must exercise out-of-order fence completion");
    assert_eq!(present.stats().vblanks, ticks);
    assert!(displayed_tags.len() >= 150, "displayed {} frames", displayed_tags.len());
    for (i, tag) in displayed_tags.iter().enumerate() {
        assert_eq!(*tag, (i + 1) as u32, "frames displayed in FIFO order");
    }
    assert_eq!(target.released_count(), displayed_tags.len() - 1);
    assert_eq!(present.stats().flips_queued, target.queued_count());
    assert_eq!(present.registry().buffer_count(), 3);
    assert_eq!(present.registry().mapping_count(), 6);

    // Drain the pipeline, then resize to 720p and continue flipping.
    let mut ts = ticks * tick_ns + 5_000_000;
    for _ in 0..16 {
        if present.pending_gpu_len() == 0
            && present.ready_len() == 0
            && !present.flip_pending()
            && !target.has_pending_flip()
        {
            break;
        }
        for (fence, handle, tag, _) in in_flight.drain(..) {
            set_tag(&mem, handle, tag);
            source.complete(fence);
        }
        let _ = present.pump(&mut source, &mut target, ts).expect("drain pump");
        let _ = present.handle_vblank(&mut target, ts + 1_000_000).expect("drain vblank");
        ts += tick_ns;
    }
    assert_eq!(present.pending_gpu_len(), 0);
    assert_eq!(present.ready_len(), 0);
    assert!(!present.flip_pending());
    assert!(!target.has_pending_flip());
    let old_front = present.front_handle().expect("front before resize");

    let new_mode = DisplayMode::new(1280, 720, 60);
    present.resize(&mut target, new_mode).expect("resize to 720p");
    assert_eq!(present.mode(), new_mode);
    assert_eq!(target.mode(), new_mode);
    assert_eq!(present.stats().resizes, 1);
    assert_eq!(present.front_handle(), None);
    assert_eq!(target.front_handle(), None);
    assert_eq!(present.registry().buffer_count(), 3);
    assert_eq!(present.registry().mapping_count(), 6);
    assert_eq!(err(present.registry().info(owner, old_front)), ERR_DMABUF_STALE);
    for idx in 0..3 {
        assert_eq!(present.slot_info(idx).expect("slot").state, SlotState::Free);
    }

    for tag in 1..=2u32 {
        let h = present.acquire_buffer().expect("acquire post-resize");
        set_tag(&mem, h, 200 + tag);
        let outcome = present
            .submit_frame(
                FrameSubmission {
                    buffer: h,
                    gpu_fence: None,
                    out_fence: Some(FenceId(500 + u64::from(tag))),
                },
                ts,
            )
            .expect("submit post-resize");
        assert_eq!(outcome, SubmitOutcome::Ready);
        let report = present.pump(&mut source, &mut target, ts).expect("pump post-resize");
        assert_eq!(report.flips_queued, 1);
        let ev = present
            .handle_vblank(&mut target, ts + tick_ns)
            .expect("vblank post-resize")
            .expect("event");
        assert!(ev.flipped);
        assert_eq!(target.front_handle(), present.front_handle());
        assert_eq!(target.front_content().expect("content").tag, 200 + tag);
        ts += 2 * tick_ns;
    }
    assert_eq!(present.registry().stats().map_ops, 12);
    assert_eq!(present.registry().stats().unmap_ops, 6);
    assert_eq!(present.registry().mapping_count(), 6);
}

#[test]
fn cpu_recovery_on_gpu_fence_failure_drops_stale_frames_and_explicit_resume() {
    let owner = ctx(1);
    let mode = small_mode();
    let sync_shared = Rc::new(SyncShared::default());
    let mut present = PresentQueue::with_cache_sync(
        owner,
        mode,
        Buffering::Triple,
        Box::new(MockCacheSync { shared: sync_shared.clone() }),
    )
    .expect("present");
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();

    // Establish a displayed CPU frame.
    let a = present.acquire_buffer().expect("a");
    set_tag(&mem, a, 1);
    assert_eq!(present.submit_frame(cpu_frame(a), 0).expect("cpu a"), SubmitOutcome::Ready);
    present.pump(&mut source, &mut target, 1).expect("pump a");
    let ev = present.handle_vblank(&mut target, 1_000_000).expect("vb a").expect("ev");
    assert_eq!(ev.displayed, Some(a));
    assert_eq!(present.front_handle(), Some(a));
    assert!(sync_shared.calls.borrow().iter().any(|c| c.kind == SyncKind::ForDevice));

    // Complete GPU frame B and queue its flip; GPU frame C is still pending.
    let b = present.acquire_buffer().expect("b");
    set_tag(&mem, b, 2);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: b,
                    gpu_fence: Some(FenceId(10)),
                    out_fence: Some(FenceId(200)),
                },
                2_000_000
            )
            .expect("submit b"),
        SubmitOutcome::PendingGpu
    );
    source.complete(FenceId(10));
    let report = present.pump(&mut source, &mut target, 3_000_000).expect("pump b");
    assert_eq!(report.flips_queued, 1);
    assert_eq!(target.pending_handle(), Some(b));

    let c = present.acquire_buffer().expect("c");
    set_tag(&mem, c, PARTIAL_TAG);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: c,
                    gpu_fence: Some(FenceId(11)),
                    out_fence: Some(FenceId(201)),
                },
                4_000_000
            )
            .expect("submit c"),
        SubmitOutcome::PendingGpu
    );
    assert_eq!(present.pending_gpu_len(), 1);

    // GPU reset/fence error switches to CPU recovery, drops the stale GPU
    // frame C, and leaves the already-completed flip B queued.
    source.set_fail_poll(true);
    source.set_fail_message("gpu: simulated reset");
    assert_eq!(err(present.pump(&mut source, &mut target, 5_000_000)), "gpu: simulated reset");
    assert_eq!(present.path(), PresentPath::CpuRecovery);
    assert_eq!(present.last_recovery_reason(), Some(RecoveryReason::GpuReset));
    assert_eq!(present.stats().recoveries, 1);
    assert_eq!(present.stats().dropped_on_recovery, 1);
    assert_eq!(present.pending_gpu_len(), 0);
    assert_eq!(present.ready_len(), 0);
    assert_eq!(present.slot_info(2).expect("c slot").state, SlotState::Free);
    assert_eq!(present.registry().fence_state(owner, c).expect("c fence").gpu_completion, None);
    assert!(present.registry().is_reusable(owner, c).expect("c reusable"));
    assert_eq!(target.pending_handle(), Some(b));
    assert_eq!(present.front_handle(), Some(a));
    assert_eq!(present.queued_handle(), Some(b));

    // Vblank displays the completed B and releases A; no stale C is shown.
    let ev = present.handle_vblank(&mut target, 16_000_000).expect("vb b").expect("ev");
    assert_eq!(ev.displayed, Some(b));
    assert_eq!(ev.released, Some(a));
    assert_eq!(target.front_content().expect("content").tag, 2);
    assert_ne!(target.front_content().expect("content").tag, PARTIAL_TAG);
    assert_eq!(present.front_handle(), Some(b));
    assert_eq!(present.slot_info(0).expect("a slot").state, SlotState::Free);

    // GPU submissions stay rejected until explicit resume; CPU submit works.
    let a2 = present.acquire_buffer().expect("reacquire a");
    assert_eq!(a2, a);
    assert_eq!(
        err(present.submit_frame(
            FrameSubmission {
                buffer: a2,
                gpu_fence: Some(FenceId(12)),
                out_fence: None,
            },
            17_000_000
        )),
        ERR_PRESENT_GPU_RECOVERY
    );
    set_tag(&mem, a2, 3);
    present.cpu_write_sync(a2, 0, 128).expect("explicit cpu write sync");
    let before_cpu_calls = sync_shared.calls.borrow().len();
    assert_eq!(present.submit_frame(cpu_frame(a2), 18_000_000).expect("cpu recovery frame"), SubmitOutcome::Ready);
    assert!(sync_shared.calls.borrow().len() > before_cpu_calls);
    assert_eq!(present.stats().cpu_frames, 2);
    present.pump(&mut source, &mut target, 19_000_000).expect("pump cpu recovery");
    let ev = present.handle_vblank(&mut target, 33_000_000).expect("vb cpu").expect("ev");
    assert_eq!(ev.displayed, Some(a2));
    assert_eq!(ev.released, Some(b));
    assert_eq!(target.front_content().expect("content").tag, 3);
    assert_eq!(present.front_handle(), Some(a2));

    // CPU readback fence sync is explicit and counted on the released B.
    let info = present.registry().info(owner, b).expect("b info");
    let len = core::cmp::min(info.size, 256);
    present.cpu_readback_sync(b, 0, len).expect("cpu readback sync");
    assert!(sync_shared.calls.borrow().iter().any(|c| c.kind == SyncKind::ForCpu && c.handle == b));

    // Explicit resume returns to the GPU path.
    present.resume_gpu().expect("resume gpu");
    assert_eq!(present.path(), PresentPath::Gpu);
    let b2 = present.acquire_buffer().expect("b2");
    assert_eq!(b2, b);
    set_tag(&mem, b2, 4);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: b2,
                    gpu_fence: Some(FenceId(12)),
                    out_fence: Some(FenceId(202)),
                },
                34_000_000
            )
            .expect("submit after resume"),
        SubmitOutcome::PendingGpu
    );
    source.set_fail_poll(false);
    source.complete(FenceId(12));
    present.pump(&mut source, &mut target, 35_000_000).expect("pump resumed");
    let ev = present.handle_vblank(&mut target, 34_000_000 + 16_000_000).expect("vb resumed").expect("ev");
    assert_eq!(ev.displayed, Some(b2));
    assert_eq!(ev.released, Some(a2));
    assert_eq!(target.front_content().expect("content").tag, 4);
    assert_eq!(present.front_handle(), Some(b2));
}

#[test]
fn cpu_recovery_on_gpu_completion_timeout_and_wait_failure() {
    let owner = ctx(1);
    let mode = small_mode();
    let mut present = PresentQueue::new(owner, mode, Buffering::Triple).expect("present");
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();
    present.set_gpu_timeout_ns(50_000_000).expect("timeout setter");

    let h = present.acquire_buffer().expect("h");
    set_tag(&mem, h, PARTIAL_TAG);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: h,
                    gpu_fence: Some(FenceId(20)),
                    out_fence: None,
                },
                0
            )
            .expect("submit"),
        SubmitOutcome::PendingGpu
    );
    let report = present.pump(&mut source, &mut target, 10_000_000).expect("pump early");
    assert_eq!(report.gpu_polls, 1);
    assert_eq!(present.path(), PresentPath::Gpu);
    assert_eq!(err(present.pump(&mut source, &mut target, 60_000_000)), ERR_PRESENT_GPU_TIMEOUT);
    assert_eq!(present.path(), PresentPath::CpuRecovery);
    assert_eq!(present.last_recovery_reason(), Some(RecoveryReason::FenceTimeout));
    assert_eq!(present.stats().recoveries, 1);
    assert_eq!(present.stats().dropped_on_recovery, 1);
    assert_eq!(present.pending_gpu_len(), 0);
    assert_eq!(present.slot_info(0).expect("slot").state, SlotState::Free);
    assert_eq!(present.registry().fence_state(owner, h).expect("f").gpu_completion, None);
    assert!(present.registry().is_reusable(owner, h).expect("reusable"));
    assert_eq!(target.front_handle(), None);
    assert!(!target.has_pending_flip());

    // CPU-rendered linear recovery frame replaces the dropped stale frame.
    let h2 = present.acquire_buffer().expect("recover acquire");
    assert_eq!(h2, h);
    set_tag(&mem, h2, 1);
    assert_eq!(present.submit_frame(cpu_frame(h2), 61_000_000).expect("cpu recovery"), SubmitOutcome::Ready);
    assert_eq!(present.pump(&mut source, &mut target, 62_000_000).expect("pump recovery").flips_queued, 1);
    let ev = present.handle_vblank(&mut target, 70_000_000).expect("vb recovery").expect("ev");
    assert_eq!(ev.displayed, Some(h2));
    assert_eq!(target.front_content().expect("content").tag, 1);
    assert_ne!(target.front_content().expect("content").tag, PARTIAL_TAG);
    assert_eq!(present.front_handle(), Some(h2));

    // Resume GPU explicitly, then exercise wait() success and wait() failure.
    present.resume_gpu().expect("resume");
    let h3 = present.acquire_buffer().expect("wait frame");
    set_tag(&mem, h3, 2);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: h3,
                    gpu_fence: Some(FenceId(21)),
                    out_fence: None,
                },
                71_000_000
            )
            .expect("submit wait"),
        SubmitOutcome::PendingGpu
    );
    source.complete(FenceId(21));
    let completed = present.wait_pending_gpu(&mut source, 72_000_000).expect("wait success");
    assert_eq!(completed, 1);
    assert_eq!(present.stats().gpu_waits, 1);
    assert_eq!(present.pending_gpu_len(), 0);
    assert_eq!(present.ready_len(), 1);
    let report = present.wait_and_pump(&mut source, &mut target, 73_000_000).expect("wait_and_pump");
    assert_eq!(report.flips_queued, 1);
    let ev = present.handle_vblank(&mut target, 75_000_000).expect("vb wait").expect("ev");
    assert_eq!(ev.displayed, Some(h3));
    assert_eq!(present.front_handle(), Some(h3));

    // Next GPU frame fails inside wait(), triggering CPU recovery again.
    let h4 = present.acquire_buffer().expect("wait fail frame");
    set_tag(&mem, h4, PARTIAL_TAG);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: h4,
                    gpu_fence: Some(FenceId(22)),
                    out_fence: None,
                },
                76_000_000
            )
            .expect("submit fail wait"),
        SubmitOutcome::PendingGpu
    );
    source.set_fail_wait(true);
    source.set_fail_message(ERR_PRESENT_GPU_TIMEOUT);
    assert_eq!(err(present.wait_pending_gpu(&mut source, 77_000_000)), ERR_PRESENT_GPU_TIMEOUT);
    assert_eq!(present.path(), PresentPath::CpuRecovery);
    assert_eq!(present.last_recovery_reason(), Some(RecoveryReason::FenceTimeout));
    assert_eq!(present.stats().recoveries, 2);
    assert_eq!(present.stats().dropped_on_recovery, 2);
    assert!(source.waits() >= 2);
    assert!(source.polls() >= 1);
    assert_eq!(present.registry().fence_state(owner, h4).expect("f").gpu_completion, None);
    assert_eq!(present.slot_info(2).expect("h4 slot").state, SlotState::Free);
    assert_eq!(present.front_handle(), Some(h3));
}

fn render_scene(
    width: u32,
    height: u32,
    sweep_x: i32,
    panel: Rect,
    cursor: &SoftwareCursor,
) -> Framebuffer2D {
    let mut fb = Framebuffer2D::new(width, height, 0x081020FF);
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            let checker = if ((x / 8) + (y / 8)) % 2 == 0 { 0x20304000 } else { 0x30405000 };
            let tex = checker ^ (((x as u32 * 7) & 0x1F) << 8) ^ (((y as u32 * 5) & 0x1F) << 16);
            fb.put_pixel(x, y, tex | 0xFF);
        }
    }
    fb.fill_rect(Rect::from_coords(sweep_x, 12, sweep_x + 14, height as i32 - 12), 0x00C040FF);
    fb.fill_rect(panel, 0x506070FF);
    cursor.draw(&mut fb);
    fb
}

#[test]
fn full_rio_like_sustained_composition_occlusion_sweep_resize_cursor_and_cache_sync() {
    let owner = ctx(1);
    let mut mode = DisplayMode::new(160, 90, 60);
    let sync_shared = Rc::new(SyncShared::default());
    let mut present = PresentQueue::with_cache_sync(
        owner,
        mode,
        Buffering::Triple,
        Box::new(MockCacheSync { shared: sync_shared.clone() }),
    )
    .expect("present rio");
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();
    let panel = Rect::from_coords(100, 20, 155, 80);
    let mut cursor_pixels = Vec::new();
    for y in 0..8u32 {
        for x in 0..8u32 {
            let alpha = if (x + y) % 4 == 0 {
                0
            } else if x < 4 {
                255
            } else {
                128
            };
            cursor_pixels.push((0xE0A040 << 8) | alpha);
        }
    }
    let mut cursor = SoftwareCursor::new(8, 8, cursor_pixels).expect("cursor");
    let mut last_expected: Option<Vec<u32>> = None;
    let mut ts = 0u64;
    let bounds = rect_bounds(mode.width, mode.height);
    let mut sweep_x = 8i32;

    for i in 0..10u32 {
        let new_sweep = 8 + (i as i32 * 9) % 70;
        let cursor_damage = cursor.update(
            10 + (i as i32 * 7) % 130,
            10 + (i as i32 * 5) % 60,
            true,
            bounds,
        );
        let mut acc = DamageAccumulator::new(mode.width, mode.height, MAX_DAMAGE_RECTS);
        // Underlying base update under the opaque panel is fully occluded.
        assert!(!acc.add_excluding(Rect::from_coords(110, 30, 140, 50), Some(panel)));
        acc.add(Rect::from_coords(sweep_x, 12, sweep_x + 14, mode.height as i32 - 12));
        acc.add(Rect::from_coords(new_sweep, 12, new_sweep + 14, mode.height as i32 - 12));
        for r in &cursor_damage.rects {
            acc.add(*r);
        }
        // Overlapping quads must coalesce; out-of-bounds quads must clip.
        acc.add(Rect::from_coords(20, 20, 60, 60));
        acc.add(Rect::from_coords(40, 40, 80, 80));
        acc.add(Rect::from_coords(-20, 30, 10, 50));
        let damage = acc.take();
        assert!(!damage.is_empty());
        assert!(damage.len() <= MAX_DAMAGE_RECTS);
        for r in &damage {
            assert_eq!(r.intersect(bounds), Some(*r));
        }
        sweep_x = new_sweep;
        let expected = render_scene(mode.width, mode.height, sweep_x, panel, &cursor);
        let expected_pixels = expected.pixels().to_vec();
        let use_cpu = i % 4 == 3;

        if use_cpu {
            let h = present.acquire_buffer().expect("acquire cpu");
            assert!(present.registry().is_reusable(owner, h).expect("cpu buffer reusable"));
            mem.borrow_mut().insert(h, FrameContent::pixels(i + 1, expected_pixels.clone()));
            let info = present.registry().info(owner, h).expect("info");
            present.cpu_write_sync(h, 0, info.size).expect("cpu write sync");
            let before_calls = sync_shared.calls.borrow().len();
            assert_eq!(
                present.submit_frame(cpu_frame(h), ts + 1).expect("submit cpu"),
                SubmitOutcome::Ready
            );
            assert!(sync_shared.calls.borrow().len() > before_calls);
            assert!(sync_shared.calls.borrow().iter().rev().any(|c| c.kind == SyncKind::ForDevice && c.handle == h));
            let report = present.pump(&mut source, &mut target, ts + 2).expect("pump cpu");
            assert_eq!(report.flips_queued, 1);
        } else {
            let h = present.acquire_buffer().expect("acquire gpu");
            assert!(present.registry().is_reusable(owner, h).expect("gpu buffer reusable"));
            let fence = FenceId(1000 + u64::from(i));
            mem.borrow_mut().insert(h, FrameContent::tag(PARTIAL_TAG));
            assert_eq!(
                present
                    .submit_frame(
                        FrameSubmission {
                            buffer: h,
                            gpu_fence: Some(fence),
                            out_fence: Some(FenceId(2000 + u64::from(i))),
                        },
                        ts + 1
                    )
                    .expect("submit gpu"),
                SubmitOutcome::PendingGpu
            );
            let report = present.pump(&mut source, &mut target, ts + 2).expect("pump pending gpu");
            assert_eq!(report.flips_queued, 0);
            assert_eq!(present.pending_gpu_len(), 1);
            assert_eq!(present.ready_len(), 0);
            assert!(!target.has_pending_flip());
            mem.borrow_mut().insert(
                h,
                FrameContent::pixels(i + 1, expected_pixels.clone()),
            );
            source.complete(fence);
            let report = present.pump(&mut source, &mut target, ts + 3).expect("pump gpu");
            assert_eq!(report.gpu_completed, 1);
            assert_eq!(report.flips_queued, 1);
        }
        // Front changes only at vblank.
        let front_before = present.front_handle();
        let target_front_before = target.front_handle();
        let _ = present.pump(&mut source, &mut target, ts + 4).expect("idle pump");
        assert_eq!(present.front_handle(), front_before);
        assert_eq!(target.front_handle(), target_front_before);
        if let Some(queued) = present.queued_handle() {
            let rejected_before = present.stats().reuse_rejected;
            assert_eq!(
                err(present.submit_frame(cpu_frame(queued), ts + 4)),
                ERR_PRESENT_BUFFER_BUSY
            );
            assert_eq!(present.stats().reuse_rejected, rejected_before + 1);
        }
        if let Some(front) = present.front_handle() {
            assert_eq!(
                err(present.submit_frame(cpu_frame(front), ts + 4)),
                ERR_PRESENT_BUFFER_BUSY
            );
        }

        let ev = present
            .handle_vblank(&mut target, ts + 5_000_000)
            .expect("vblank comp")
            .expect("event");
        assert!(ev.flipped);
        assert_eq!(target.front_handle(), present.front_handle());
        let content = target.front_content().expect("front content");
        assert_ne!(content.tag, PARTIAL_TAG);
        assert_eq!(content.pixels.as_ref().expect("pixels"), &expected_pixels);
        if let Some(released) = ev.released {
            assert!(present.registry().is_reusable(owner, released).expect("released reusable"));
            let info = present.registry().info(owner, released).expect("released info");
            let len = core::cmp::min(info.size, 64);
            present.cpu_readback_sync(released, 0, len).expect("cpu readback sync");
            assert!(sync_shared.calls.borrow().iter().rev().any(|c| c.kind == SyncKind::ForCpu && c.handle == released && c.len == len));
        }
        last_expected = Some(expected_pixels);

        // Occluded-only update is a no-op: no submission, no flip, no front change.
        if i == 4 {
            let before_submitted = present.stats().submitted;
            let before_flips = present.stats().flips_queued;
            let before_front = present.front_handle();
            let mut noop = DamageAccumulator::new(mode.width, mode.height, MAX_DAMAGE_RECTS);
            assert!(!noop.add_excluding(Rect::from_coords(110, 30, 140, 50), Some(panel)));
            assert!(noop.take().is_empty());
            assert_eq!(present.stats().submitted, before_submitted);
            assert_eq!(present.stats().flips_queued, before_flips);
            assert_eq!(present.front_handle(), before_front);
            assert!(!target.has_pending_flip());
        }
        ts += 16_666_667;
    }

    assert_eq!(present.pending_gpu_len(), 0);
    assert_eq!(present.ready_len(), 0);
    assert!(!present.flip_pending());
    assert!(!target.has_pending_flip());
    assert_eq!(
        target.front_content().expect("front").pixels.as_ref().expect("px"),
        last_expected.as_ref().expect("last expected")
    );
    assert_eq!(target.front_handle(), present.front_handle());

    // Quiescent resize to a larger mode must drop old buffers cleanly.
    let old_front = present.front_handle().expect("old front");
    let new_mode = DisplayMode::new(192, 120, 60);
    present.resize(&mut target, new_mode).expect("resize rio");
    mode = new_mode;
    assert_eq!(present.mode(), mode);
    assert_eq!(target.mode(), mode);
    assert_eq!(present.stats().resizes, 1);
    assert_eq!(present.front_handle(), None);
    assert_eq!(target.front_handle(), None);
    assert_eq!(present.registry().buffer_count(), 3);
    assert_eq!(present.registry().mapping_count(), 6);
    assert_eq!(err(present.registry().info(owner, old_front)), ERR_DMABUF_STALE);
    for idx in 0..3 {
        assert_eq!(present.slot_info(idx).expect("slot").state, SlotState::Free);
    }

    let bounds2 = rect_bounds(mode.width, mode.height);
    let panel2 = Rect::from_coords(120, 20, 185, 105);
    let mut sweep2 = 16i32;
    for i in 0..2u32 {
        let h = present.acquire_buffer().expect("acquire post-resize");
        assert!(present.registry().is_reusable(owner, h).expect("reusable post-resize"));
        let cursor_damage = cursor.update(20 + i as i32 * 10, 20 + i as i32 * 8, true, bounds2);
        let mut acc = DamageAccumulator::new(mode.width, mode.height, MAX_DAMAGE_RECTS);
        acc.add(Rect::from_coords(sweep2, 10, sweep2 + 16, 110));
        for r in cursor_damage.rects {
            acc.add(r);
        }
        let damage = acc.take();
        assert!(!damage.is_empty());
        let expected = render_scene(mode.width, mode.height, sweep2 + 12, panel2, &cursor);
        let expected_pixels = expected.pixels().to_vec();
        sweep2 += 12;
        if i == 0 {
            let fence = FenceId(3000);
            mem.borrow_mut().insert(h, FrameContent::tag(PARTIAL_TAG));
            assert_eq!(
                present
                    .submit_frame(
                        FrameSubmission {
                            buffer: h,
                            gpu_fence: Some(fence),
                            out_fence: Some(FenceId(4000)),
                        },
                        ts
                    )
                    .expect("submit post-resize gpu"),
                SubmitOutcome::PendingGpu
            );
            mem.borrow_mut().insert(h, FrameContent::pixels(99, expected_pixels.clone()));
            source.complete(fence);
            let report = present.pump(&mut source, &mut target, ts + 1).expect("pump post-resize gpu");
            assert_eq!(report.flips_queued, 1);
        } else {
            mem.borrow_mut().insert(h, FrameContent::pixels(101, expected_pixels.clone()));
            assert_eq!(
                present.submit_frame(cpu_frame(h), ts + 2).expect("submit post-resize cpu"),
                SubmitOutcome::Ready
            );
            let report = present.pump(&mut source, &mut target, ts + 3).expect("pump post-resize cpu");
            assert_eq!(report.flips_queued, 1);
        }
        let ev = present
            .handle_vblank(&mut target, ts + 5_000_000)
            .expect("vblank post-resize")
            .expect("event");
        assert!(ev.flipped);
        assert_eq!(target.front_handle(), present.front_handle());
        let content = target.front_content().expect("post content");
        assert_eq!(content.pixels.as_ref().expect("px"), &expected_pixels);
        ts += 16_666_667;
    }

    // Bounded counters and cache sync accounting.
    assert_eq!(present.pending_gpu_len(), 0);
    assert_eq!(present.ready_len(), 0);
    assert!(!present.flip_pending());
    assert!(!target.has_pending_flip());
    let stats = present.stats();
    assert!(stats.max_queued_gpu <= 3);
    assert!(stats.cpu_frames >= 2);
    assert!(stats.gpu_frames >= 1);
    let reg_stats = present.registry().stats();
    assert_eq!(present.registry().buffer_count(), 3);
    assert_eq!(present.registry().mapping_count(), 6);
    assert_eq!(reg_stats.map_ops, reg_stats.unmap_ops + reg_stats.mappings as u64);
    assert!(reg_stats.live_bytes <= MAX_DMABUF_TOTAL_BYTES);
    let calls = sync_shared.calls.borrow().clone();
    assert!(calls.iter().filter(|c| c.kind == SyncKind::ForDevice).count() >= 4);
    assert!(calls.iter().filter(|c| c.kind == SyncKind::ForCpu).count() >= 1);
    assert_eq!(calls.len() as u64, reg_stats.cache_for_device + reg_stats.cache_for_cpu);
}

#[test]
fn target_queue_failure_rolls_back_scanout_fence_and_retries() {
    let owner = ctx(1);
    let mode = small_mode();
    let mut present = PresentQueue::new(owner, mode, Buffering::Double).expect("present");
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();
    let h = present.acquire_buffer().expect("h");
    set_tag(&mem, h, 7);
    assert_eq!(present.submit_frame(cpu_frame(h), 1).expect("submit"), SubmitOutcome::Ready);
    target.set_fail_queue(true);
    assert_eq!(err(present.pump(&mut source, &mut target, 2)), "present-test: injected target queue failure");
    assert!(!present.flip_pending());
    assert!(!target.has_pending_flip());
    assert_eq!(present.ready_len(), 1);
    assert_eq!(present.slot_info(0).expect("slot").state, SlotState::Ready);
    assert_eq!(present.registry().fence_state(owner, h).expect("fence").display_release, None);
    assert!(present.registry().is_reusable(owner, h).expect("reusable after rollback"));
    target.set_fail_queue(false);
    let report = present.pump(&mut source, &mut target, 3).expect("retry pump");
    assert_eq!(report.flips_queued, 1);
    assert_eq!(present.ready_len(), 0);
    let ev = present.handle_vblank(&mut target, 4_000_000).expect("vblank").expect("event");
    assert_eq!(ev.displayed, Some(h));
    assert_eq!(target.front_content().expect("content").tag, 7);
}

#[test]
fn cpu_recovery_on_gpu_init_failure_requires_explicit_gpu_resume() {
    let owner = ctx(1);
    let mode = small_mode();
    let mut present = PresentQueue::new(owner, mode, Buffering::Triple).expect("present");
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();

    present.recover_cpu(RecoveryReason::GpuInitFailed).expect("init failure recovery");
    assert_eq!(present.path(), PresentPath::CpuRecovery);
    assert_eq!(present.last_recovery_reason(), Some(RecoveryReason::GpuInitFailed));
    assert_eq!(present.stats().recoveries, 1);
    assert_eq!(present.front_handle(), None);

    let h = present.acquire_buffer().expect("acquire recovery");
    assert_eq!(
        err(present.submit_frame(
            FrameSubmission {
                buffer: h,
                gpu_fence: Some(FenceId(1)),
                out_fence: None,
            },
            1
        )),
        ERR_PRESENT_GPU_RECOVERY
    );
    set_tag(&mem, h, 42);
    assert_eq!(present.submit_frame(cpu_frame(h), 2).expect("cpu frame"), SubmitOutcome::Ready);
    assert_eq!(present.pump(&mut source, &mut target, 3).expect("pump").flips_queued, 1);
    let ev = present.handle_vblank(&mut target, 16_000_000).expect("vb").expect("ev");
    assert_eq!(ev.displayed, Some(h));
    assert_eq!(target.front_content().expect("content").tag, 42);
    assert_eq!(present.front_handle(), Some(h));

    present.resume_gpu().expect("explicit resume");
    assert_eq!(present.path(), PresentPath::Gpu);
    let next = present.acquire_buffer().expect("next");
    assert_ne!(next, h);
    set_tag(&mem, next, 43);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: next,
                    gpu_fence: Some(FenceId(2)),
                    out_fence: Some(FenceId(10)),
                },
                17_000_000
            )
            .expect("gpu frame after resume"),
        SubmitOutcome::PendingGpu
    );
    source.complete(FenceId(2));
    assert_eq!(present.pump(&mut source, &mut target, 18_000_000).expect("pump gpu").flips_queued, 1);
    let ev = present.handle_vblank(&mut target, 33_000_000).expect("vb2").expect("ev");
    assert_eq!(ev.displayed, Some(next));
    assert_eq!(ev.released, Some(h));
    assert_eq!(target.front_content().expect("content").tag, 43);
}

// P2 full-frame contract test (updated from the P0 RED baseline).
// Classification: HOST MOCK (PresentQueue + MockFlipTarget + MockGpuFence).
// Not a device-packet oracle.
// PHYSICAL HARDWARE GATE PENDING: Orange Pi 5 Pro display presentation path.
//
// P2 contract: FrameSubmission carries no partial damage and
// FlipTarget::queue_flip takes only the complete FlipSurface. Every scheduled
// CPU or GPU frame queues a full-mode surface and presents complete content;
// idle frames are not submitted.
#[test]
fn p0_red_full_frame_present_target_damage_contract() {
    let owner = ctx(1);
    let mode = small_mode();
    let mut present = PresentQueue::new(owner, mode, Buffering::Double).expect("present");
    let mem = memory();
    let mut target = MockFlipTarget::new(mode, mem.clone());
    let mut source = MockGpuFence::new();
    let mut observed: Vec<(&'static str, FlipSurface, u32)> = Vec::new();

    // CPU-ready complete frame (no partial damage is expressible).
    let h_cpu = present.acquire_buffer().expect("acquire cpu");
    set_tag(&mem, h_cpu, 1);
    assert_eq!(
        present.submit_frame(cpu_frame(h_cpu), 1_000).expect("submit cpu"),
        SubmitOutcome::Ready
    );
    let report = present.pump(&mut source, &mut target, 1_001).expect("pump cpu");
    assert_eq!(report.flips_queued, 1);
    let surface = target.pending_surface().expect("cpu pending surface");
    let content = target.pending_content().expect("cpu pending content");
    observed.push(("cpu", surface, content.tag));
    let ev = present.handle_vblank(&mut target, 16_666_667).expect("vblank cpu").expect("event");
    assert!(ev.flipped);

    // GPU-ready complete frame.
    let h_gpu = present.acquire_buffer().expect("acquire gpu");
    set_tag(&mem, h_gpu, 2);
    let fence = FenceId(10);
    assert_eq!(
        present
            .submit_frame(
                FrameSubmission {
                    buffer: h_gpu,
                    gpu_fence: Some(fence),
                    out_fence: Some(FenceId(20)),
                },
                20_000_000
            )
            .expect("submit gpu"),
        SubmitOutcome::PendingGpu
    );
    let report = present.pump(&mut source, &mut target, 20_000_001).expect("pump pending");
    assert_eq!(report.flips_queued, 0);
    source.complete(fence);
    let report = present.pump(&mut source, &mut target, 20_000_002).expect("pump gpu");
    assert_eq!(report.flips_queued, 1);
    let surface = target.pending_surface().expect("gpu pending surface");
    let content = target.pending_content().expect("gpu pending content");
    observed.push(("gpu", surface, content.tag));
    let ev = present.handle_vblank(&mut target, 33_333_333).expect("vblank gpu").expect("event");
    assert!(ev.flipped);

    for (kind, surface, tag) in &observed {
        assert_eq!(surface.width, mode.width, "{kind} full-frame width");
        assert_eq!(surface.height, mode.height, "{kind} full-frame height");
        assert_eq!(surface.stride, mode.width * 4, "{kind} full-frame stride");
        let expected_tag = if *kind == "cpu" { 1 } else { 2 };
        assert_eq!(*tag, expected_tag, "{kind} presents complete frame content");
    }
    assert_eq!(observed.len(), 2);
}

// P4 contract: mixed GPU/CPU submissions present in submission order, and the
// pending/ready queues stay bounded by the swapchain slot count.
#[test]
fn mixed_gpu_then_cpu_submissions_preserve_submission_order_and_bounds() {
    let owner = ctx(1);
    let mode = small_mode();
    for buffering in [Buffering::Double, Buffering::Triple] {
        let capacity = buffering.buffers();
        let mut present = PresentQueue::new(owner, mode, buffering).expect("present");
        assert_eq!(present.queue_capacity(), capacity);
        let mem = memory();
        let mut target = MockFlipTarget::new(mode, mem.clone());
        let mut source = MockGpuFence::new();

        // GPU frame A stays behind its completion fence.
        let a = present.acquire_buffer().expect("a");
        set_tag(&mem, a, 1);
        assert_eq!(
            present
                .submit_frame(
                    FrameSubmission {
                        buffer: a,
                        gpu_fence: Some(FenceId(10)),
                        out_fence: Some(FenceId(100)),
                    },
                    0,
                )
                .expect("submit a"),
            SubmitOutcome::PendingGpu
        );
        // CPU frame B submitted later must await A instead of bypassing it.
        let b = present.acquire_buffer().expect("b");
        set_tag(&mem, b, 2);
        assert_eq!(
            present.submit_frame(cpu_frame_with_out(b, Some(FenceId(101))), 1).expect("submit b"),
            SubmitOutcome::Ready
        );
        let report = present.pump(&mut source, &mut target, 2).expect("pump blocked");
        assert_eq!(report.flips_queued, 0, "later CPU frame must await earlier GPU frame");
        assert_eq!(target.queued_count(), 0);
        assert_eq!(present.ready_len(), 1);
        assert_eq!(present.pending_gpu_len(), 1);
        assert_eq!(present.outstanding_len(), 2);
        assert!(present.outstanding_len() <= capacity);

        source.complete(FenceId(10));
        let report = present.pump(&mut source, &mut target, 3).expect("pump a");
        assert_eq!(report.gpu_completed, 1);
        assert_eq!(report.flips_queued, 1);
        assert_eq!(present.queued_handle(), Some(a));
        assert_eq!(present.ready_len(), 1);

        let ev = present.handle_vblank(&mut target, 16_000_000).expect("vb a").expect("ev");
        assert_eq!(ev.displayed, Some(a));
        assert_eq!(ev.released, None);
        assert_eq!(ev.out_fence, Some(FenceId(100)));
        assert_eq!(target.front_content().expect("content").tag, 1);

        let ev = present.handle_vblank(&mut target, 33_000_000).expect("vb b").expect("ev");
        assert_eq!(ev.displayed, Some(b));
        assert_eq!(ev.released, Some(a));
        assert_eq!(ev.out_fence, Some(FenceId(101)));
        assert_eq!(target.front_content().expect("content").tag, 2);
        assert!(present.stats().max_outstanding <= capacity);
        assert!(present.stats().max_ready <= capacity);
    }
}

// P4 contract: sustained input/render pressure cannot grow pending/ready
// queues beyond double/triple slots; idle frames are never submitted; flips
// serialize at vblank with in-order out fences and release-fence ownership
// retained until the display target releases each buffer.
#[test]
fn sustained_input_pressure_bounds_queues_and_preserves_release_fence_ownership() {
    for buffering in [Buffering::Double, Buffering::Triple] {
        let owner = ctx(1);
        let mode = small_mode();
        let capacity = buffering.buffers();
        let mut present = PresentQueue::new(owner, mode, buffering).expect("present");
        assert_eq!(present.queue_capacity(), capacity);
        let mem = memory();
        let mut target = MockFlipTarget::new(mode, mem.clone());
        let mut source = MockGpuFence::new();
        let mut in_flight: Vec<(FenceId, DmaBufHandle, u32)> = Vec::new();
        let mut expected: VecDeque<(u32, Option<FenceId>)> = VecDeque::new();
        let mut next_tag = 1u32;
        let mut next_fence = 100u64;
        let mut next_out = 10_000u64;
        let mut last_seq = 0u32;
        let mut displayed_handle: Option<DmaBufHandle> = None;
        let mut no_buffer_rejections = 0u64;
        let tick_ns = 16_666_667u64;
        let ticks = 240u64;

        for tick in 0..ticks {
            let now = tick * tick_ns + 1_000_000;
            // Retire GPU fences before the tick's pump, sometimes holding the
            // FIFO head back so pending_gpu stays under pressure.
            if !in_flight.is_empty() {
                let retire = if tick % 19 == 7 && in_flight.len() > 1 {
                    in_flight.len() - 1
                } else if tick % 3 == 0 {
                    in_flight.len()
                } else {
                    0
                };
                for _ in 0..retire {
                    let (fence, handle, tag) = in_flight.remove(0);
                    set_tag(&mem, handle, tag);
                    source.complete(fence);
                }
            }

            let front_before = present.front_handle();
            let target_front_before = target.front_handle();
            let submitted_before = present.stats().submitted;
            match present.acquire_buffer() {
                Ok(handle) => {
                    assert!(present.registry().is_reusable(owner, handle).expect("reusable"));
                    let tag = next_tag;
                    next_tag += 1;
                    let out_fence = Some(FenceId(next_out));
                    next_out += 1;
                    set_tag(&mem, handle, tag);
                    if tick % 4 == 3 {
                        assert_eq!(
                            present
                                .submit_frame(cpu_frame_with_out(handle, out_fence), now)
                                .expect("submit cpu"),
                            SubmitOutcome::Ready
                        );
                    } else {
                        let fence = FenceId(next_fence);
                        next_fence += 1;
                        assert_eq!(
                            present
                                .submit_frame(
                                    FrameSubmission {
                                        buffer: handle,
                                        gpu_fence: Some(fence),
                                        out_fence,
                                    },
                                    now,
                                )
                                .expect("submit gpu"),
                            SubmitOutcome::PendingGpu
                        );
                        in_flight.push((fence, handle, tag));
                    }
                    expected.push_back((tag, out_fence));
                    assert_eq!(present.stats().submitted, submitted_before + 1);
                }
                Err(e) => {
                    assert_eq!(e, ERR_PRESENT_NO_BUFFER);
                    no_buffer_rejections += 1;
                    assert_eq!(present.stats().submitted, submitted_before);
                }
            }

            present.pump(&mut source, &mut target, now).expect("pump");
            assert!(present.outstanding_len() <= capacity);
            assert!(present.pending_gpu_len() <= capacity);
            assert!(present.ready_len() <= capacity);
            assert!(present.stats().max_outstanding <= capacity);
            assert!(present.stats().max_ready <= capacity);
            assert!(present.stats().max_queued_gpu <= capacity);
            assert_eq!(present.front_handle(), front_before, "no front switch before vblank");
            assert_eq!(target.front_handle(), target_front_before, "no tearing before vblank");
            assert_eq!(present.flip_pending(), target.has_pending_flip());
            if let Some(queued) = present.queued_handle() {
                let fence = present.registry().fence_state(owner, queued).expect("queued fence");
                assert_eq!(
                    fence.display_release.expect("queued display release fence").phase,
                    FencePhase::Pending
                );
                assert!(!present.registry().is_reusable(owner, queued).expect("queued busy"));
            }

            let ev = present
                .handle_vblank(&mut target, now + tick_ns / 2)
                .expect("vblank")
                .expect("event");
            assert_eq!(ev.sequence, last_seq + 1);
            last_seq = ev.sequence;
            assert_eq!(present.vblank_sequence(), last_seq);
            if let Some(released) = ev.released {
                assert_eq!(
                    Some(released),
                    displayed_handle,
                    "only the prior front may be released"
                );
                let info = slot_for_handle(&present, released);
                assert_eq!(info.state, SlotState::Free);
                assert_eq!(info.release_fence, None);
                let fence =
                    present.registry().fence_state(owner, released).expect("released fence");
                assert_eq!(
                    fence.display_release.expect("released fence status").phase,
                    FencePhase::Signaled
                );
                assert!(present.registry().is_reusable(owner, released).expect("released reusable"));
            }
            if let Some(displayed) = ev.displayed {
                assert!(ev.flipped);
                let (expected_tag, expected_out) =
                    expected.pop_front().expect("displayed frame was submitted");
                let content = target.front_content().expect("front content");
                assert_ne!(content.tag, PARTIAL_TAG);
                assert_eq!(content.tag, expected_tag, "frames displayed in submission order");
                assert_eq!(ev.out_fence, expected_out, "out fence follows displayed frame");
                assert_eq!(present.front_handle(), Some(displayed));
                assert_eq!(target.front_handle(), Some(displayed));
                let info = slot_for_handle(&present, displayed);
                assert_eq!(info.state, SlotState::Front);
                assert!(info.release_fence.is_some());
                let fence =
                    present.registry().fence_state(owner, displayed).expect("front fence");
                assert_eq!(
                    fence.display_release.expect("front display release fence").phase,
                    FencePhase::Pending
                );
                assert!(!present.registry().is_reusable(owner, displayed).expect("front busy"));
                displayed_handle = Some(displayed);
            } else {
                assert!(!ev.flipped);
                assert_eq!(ev.out_fence, None);
            }
        }

        // Drain every accepted frame; ordering and boundedness must hold.
        let mut ts = ticks * tick_ns + 1_000_000;
        for _ in 0..64 {
            if expected.is_empty()
                && present.outstanding_len() == 0
                && !present.flip_pending()
                && !target.has_pending_flip()
            {
                break;
            }
            for (fence, handle, tag) in in_flight.drain(..) {
                set_tag(&mem, handle, tag);
                source.complete(fence);
            }
            present.pump(&mut source, &mut target, ts).expect("drain pump");
            assert!(present.outstanding_len() <= capacity);
            let ev = present
                .handle_vblank(&mut target, ts)
                .expect("drain vblank")
                .expect("drain event");
            if let Some(released) = ev.released {
                assert_eq!(Some(released), displayed_handle);
                let info = slot_for_handle(&present, released);
                assert_eq!(info.state, SlotState::Free);
            }
            if let Some(displayed) = ev.displayed {
                let (expected_tag, expected_out) =
                    expected.pop_front().expect("drain displayed frame was submitted");
                let content = target.front_content().expect("drain front content");
                assert_eq!(content.tag, expected_tag, "drained frames in submission order");
                assert_eq!(ev.out_fence, expected_out);
                displayed_handle = Some(displayed);
            }
            ts += tick_ns;
        }
        assert!(expected.is_empty(), "all accepted frames presented after drain");
        assert_eq!(present.outstanding_len(), 0);
        assert!(!present.flip_pending());
        assert!(!target.has_pending_flip());
        assert!(no_buffer_rejections > 0, "pressure must exercise queue backpressure");
        assert!(present.stats().reuse_rejected >= no_buffer_rejections);
        assert!(present.stats().max_outstanding <= capacity);
        assert!(present.stats().max_ready <= capacity);
        assert!(present.stats().max_queued_gpu <= capacity);
    }
}
