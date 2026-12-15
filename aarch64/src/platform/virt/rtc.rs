// PL031 supplies epoch seconds for NSEC on qemu virt. `port::tod` anchors
// them against CNTPCT_EL0 and interpolates at the runtime CNTFRQ_EL0 rate.
// Its writer lock serializes initialization and #c/bintime adjustments.

use core::sync::atomic::{AtomicU64, Ordering};

use aarch64_cpu::registers::{CNTFRQ_EL0, CNTPCT_EL0, Readable};
use port::mem::PhysRange;
use port::tod::{Adjust, Tod};

use crate::{deviceutil, vm};

/// The PL031's physical base (the committed virt DTBs' pl031@9010000).
const PL031_PA: u64 = 0x0901_0000;
/// RTCDR — the current-count register (seconds since the Unix epoch
/// under qemu's seeding).
const RTCDR_OFFSET: usize = 0x00;

/// Lazily cached PL031 mapping. Concurrent first readers can reserve distinct
/// kernel VAs for the same register page. Each published mapping must remain
/// live even if another CPU replaces the cached address.
static RTC_VA: AtomicU64 = AtomicU64::new(0);
/// The clock's state (`port::tod`, plan 09-10): the PL031's epoch
/// anchored once against the generic timer's count at the runtime
/// CNTFRQ, and the three writes of #c/bintime — read from anywhere
/// without a lock, under the writers' lock to move.
static TOD: Tod = Tod::new();

/// Map the PL031 page and read RTCDR (epoch seconds).  None on a map
/// failure (loud — the handler's error arm reports it).
fn rtc_read_secs() -> Option<u64> {
    let mut va = RTC_VA.load(Ordering::Relaxed);
    if va == 0 {
        let vr = deviceutil::map_device_register(
            "pl031",
            PhysRange::with_pa_len(port::mem::PhysAddr::new(PL031_PA), vm::PageSize::Page4K.size()),
            vm::PageSize::Page4K,
        )
        .ok()?;
        va = vr.start() as u64;
        RTC_VA.store(va, Ordering::Relaxed);
    }
    // A device register read: the mapped page is rw_device; the u32 read
    // is volatile so the compiler keeps it a real MMIO load.
    let ptr = (va as usize + RTCDR_OFFSET) as *const u32;
    // SAFETY: ptr names RTCDR (offset 0) inside the PL031 page mapped
    // above by map_device_register as a 4 KiB rw_device range, so the
    // address is in-bounds of a live mapping, page-aligned plus a
    // 4-byte-aligned register offset; an MMIO count register must be
    // read with a volatile load so the compiler can neither cache nor
    // elide it.
    Some(unsafe { core::ptr::read_volatile(ptr) } as u64)
}

/// The time and the counter's rate at ONE counter reading (so that a
/// caller can pair them with the count itself): on the first reading the
/// PL031's epoch seconds anchor the clock against the generic timer's
/// count, then the state answers.  None without a counter rate, or when
/// the RTC gives nothing.
fn reading_at(cntpct: u64, cntfrq: u64) -> Option<(u64, u64)> {
    if let Some(clock) = TOD.get(cntpct) {
        return Some(clock);
    }
    if cntfrq == 0 {
        return None;
    }
    let secs = rtc_read_secs()?;
    // mono starts near 0 at boot and the RTC read is the epoch, so the
    // anchor is positive; and the first reading's anchor stands: a second
    // first reader's publish is not taken over it.
    TOD.publish(cntpct, cntfrq, secs.saturating_mul(1_000_000_000));
    TOD.get(cntpct)
}

/// Epoch nanoseconds for NSEC(53): the PL031's epoch-seconds read
/// anchored once against the generic timer's monotonic count, then the
/// state's reading at each call.
#[cfg(dev_exec)]
pub fn nsec_epoch() -> Option<u64> {
    reading_at(CNTPCT_EL0.get(), CNTFRQ_EL0.get()).map(|(nsec, _)| nsec)
}

/// `#c/bintime`'s reading: nanoseconds since the epoch, the
/// generic timer's count, and its rate — the first two from ONE counter
/// read, so they describe the same instant (the donor: "ticks and nsec
/// are synchronized").
#[cfg(dev_exec)]
pub fn bintime() -> Option<port::devcons::BinTime> {
    let cntpct = CNTPCT_EL0.get();
    let (nsec, hz) = reading_at(cntpct, CNTFRQ_EL0.get())?;
    Some(port::devcons::BinTime { nsec, ticks: cntpct, hz })
}

/// `#c/bintime`'s writes reach the clock here: the count
/// now, and the command, to `tod`.
#[cfg(dev_exec)]
pub fn adjust(adjust: Adjust) -> Result<(), &'static str> {
    TOD.adjust(CNTPCT_EL0.get(), adjust)
}

/// Spin until the generic timer's count has passed `ms` milliseconds — a
/// boot-time wait that leaves the IRQ mask as it found it.
#[cfg(dev_exec)]
pub fn wait_millis(ms: u64) {
    let cntfrq = CNTFRQ_EL0.get();
    let until = CNTPCT_EL0.get().saturating_add(cntfrq.saturating_mul(ms) / 1000);
    while CNTPCT_EL0.get() < until {}
}
