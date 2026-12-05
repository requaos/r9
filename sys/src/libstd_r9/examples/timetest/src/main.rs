//! `timetest` — `std::time` on the TSC and `#c/bintime` (plan 09-10,
//! STD-06), the std gate's time leg.
//!
//! Every check is a step in one sequence and names itself:
//! `timetest: ok <name>`.  The first failure ends the program —
//! `timetest: FAIL <name>: <what>`, exit 1 — and `timetest: PASS <n>
//! checks` is the last line.  A check measures nothing it cannot say:
//! each wait is bounded by the clock it is measured against, never by a
//! count of yields.
//!
//! What is checked, against the kernel's two clocks:
//!
//!   * `Instant` — the TSC, at the rate the kernel publishes in the Tos —
//!     advances at the rate of `sleep`: the shortest of five 100 ms
//!     sleeps measures 100 ms within 30 ms here (the gate reads it and
//!     holds it tighter); it never goes back, on one thread or across
//!     two; its arithmetic is `Duration`'s own, exact to the nanosecond;
//!   * `SystemTime` — `#c/bintime`'s nanoseconds since the epoch — is
//!     past 2020, advances at the rate of `sleep` the same way, counts
//!     from the epoch and before it, and refuses what its range cannot
//!     hold;
//!   * what a clock makes work: a channel's `recv_timeout` ends by its
//!     deadline and is answered by a value before it, and
//!     `park_timeout` returns.
//!
//! Lines that begin `timetest: measured` are readings for the gate and
//! for the record — what each clock costs — not checks.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// The sleep every rate is measured across.
const SLEEP: Duration = Duration::from_millis(100);

/// How far a measurement may sit from what was asked.
const TOLERANCE: Duration = Duration::from_millis(30);

/// The sleeps a clock's rate is measured across.  A sleep can only be
/// long — the kernel wakes a sleeper at a tick boundary (up to one tick,
/// 10 ms, before the sleep's full length) or later, when the host next
/// runs the guest's processor — so the shortest of them is the kernel's
/// own length for the sleep, whatever the host was doing to the others.
const SLEEPS: u32 = 5;

/// The epoch second of 2020-01-01 and one past 2100-01-01: the wall
/// clock is between them.
const PAST_2020: Duration = Duration::from_secs(1_577_836_800);
const BEFORE_2100: Duration = Duration::from_secs(4_102_444_801);

fn main() {
    println!("timetest: two clocks, the TSC and #c/bintime");
    let checks: [(&str, fn() -> R); 9] = [
        ("instant-advances", instant_advances),
        ("instant-never-goes-back", instant_never_goes_back),
        ("instant-arith-is-durations", instant_arith_is_durations),
        ("instant-elapsed", instant_elapsed),
        ("systemtime-past-2020", systemtime_past_2020),
        ("systemtime-advances", systemtime_advances),
        ("systemtime-arith", systemtime_arith),
        ("recv-timeout", recv_timeout),
        ("park-timeout", park_timeout),
    ];
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("timetest: ok {name}"),
            Err(what) => {
                println!("timetest: FAIL {name}: {what}");
                std::process::exit(1);
            }
        }
    }
    let costs = Costs::measure();
    println!(
        "timetest: measured Instant::now is {} ns and SystemTime::now is {} ns",
        costs.instant_ns, costs.system_ns
    );
    println!("timetest: PASS {} checks", checks.len());
}

/// Is `got` within `TOLERANCE` of `want`?
fn within(got: Duration, want: Duration) -> bool {
    got >= want.saturating_sub(TOLERANCE) && got <= want + TOLERANCE
}

/// A reading in milliseconds with one decimal, for the `measured` lines.
fn ms(duration: Duration) -> f64 {
    duration.as_micros() as f64 / 1000.0
}

/// `name`'s reading of `SLEEPS` sleeps, each timed by `clock`: every
/// reading is said, and the shortest is returned — the measurement.
fn shortest_sleep(name: &str, mut clock: impl FnMut() -> Duration) -> Duration {
    let mut readings: Vec<Duration> = Vec::with_capacity(SLEEPS as usize);
    for _ in 0..SLEEPS {
        readings.push(clock());
    }
    let shortest = readings.iter().copied().min().expect("at least one reading");
    let each: Vec<String> = readings.iter().map(|took| format!("{:.1}", ms(*took))).collect();
    println!(
        "timetest: measured five 100 ms sleeps as {} ms by {name}: shortest {:.1}",
        each.join(" "),
        ms(shortest)
    );
    shortest
}

fn instant_advances() -> R {
    let took = shortest_sleep("Instant", || {
        let before = Instant::now();
        thread::sleep(SLEEP);
        before.elapsed()
    });
    match within(took, SLEEP) {
        true => Ok(()),
        false => Err(format!("a 100 ms sleep measured {took:?}")),
    }
}

fn instant_never_goes_back() -> R {
    let first = Instant::now();
    let second = Instant::now();
    if second < first {
        return Err("two reads back to back went backwards".into());
    }
    if second > first && first.checked_duration_since(second).is_some() {
        return Err("the earlier instant subtracted the later one".into());
    }

    // Across threads: another thread reads its instant after this one
    // was taken, on whichever processor the kernel gives it.
    let taken = Arc::new(AtomicBool::new(false));
    let reader = {
        let taken = taken.clone();
        thread::spawn(move || -> Result<Instant, String> {
            while !taken.load(Ordering::Acquire) {
                thread::yield_now();
            }
            Ok(Instant::now())
        })
    };
    let ours = Instant::now();
    taken.store(true, Ordering::Release);
    let theirs = reader.join().map_err(|_| "the reader died".to_string())??;
    if theirs < ours {
        return Err("an instant read later than another came before it".into());
    }
    Ok(())
}

fn instant_arith_is_durations() -> R {
    let now = Instant::now();
    let later = now + Duration::from_secs(7) + Duration::from_nanos(123);
    if later.duration_since(now) != Duration::new(7, 123) {
        return Err("seven seconds and 123 nanoseconds did not come back whole".into());
    }
    if later - Duration::from_secs(7) - now != Duration::from_nanos(123) {
        return Err("the nanoseconds did not survive a subtraction".into());
    }
    let one =
        now.checked_add(Duration::from_nanos(1)).ok_or("an instant cannot take a nanosecond")?;
    if one - now != Duration::from_nanos(1) {
        return Err("a nanosecond is not a nanosecond".into());
    }
    if now.checked_duration_since(later).is_some() {
        return Err("an instant before another subtracted to a duration".into());
    }
    Ok(())
}

fn instant_elapsed() -> R {
    let start = Instant::now();
    if start.elapsed() < Duration::ZERO {
        return Err("a duration is negative".into());
    }
    thread::sleep(Duration::from_millis(20));
    let elapsed = start.elapsed();
    match elapsed >= Duration::from_millis(10) {
        true => Ok(()),
        false => Err(format!("20 ms of sleep elapsed as {elapsed:?}")),
    }
}

fn systemtime_past_2020() -> R {
    let now = SystemTime::now();
    let since_epoch = now
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("the clock is before the epoch by {:?}", e.duration()))?;
    println!(
        "timetest: measured SystemTime is {} s past the epoch ({now:?})",
        since_epoch.as_secs()
    );
    if since_epoch < PAST_2020 {
        return Err(format!("the clock is only {} s past the epoch", since_epoch.as_secs()));
    }
    if since_epoch >= BEFORE_2100 {
        return Err(format!("the clock is {} s past the epoch", since_epoch.as_secs()));
    }
    Ok(())
}

fn systemtime_advances() -> R {
    // The clock going back is this check's to say, not the shortest's.
    let mut went_back = false;
    let took = shortest_sleep("SystemTime", || {
        let before = SystemTime::now();
        thread::sleep(SLEEP);
        match SystemTime::now().duration_since(before) {
            Ok(took) => took,
            Err(by) => {
                went_back = true;
                by.duration()
            }
        }
    });
    if went_back {
        return Err(format!("the wall clock went back across a sleep by {took:?}"));
    }
    match within(took, SLEEP) {
        true => Ok(()),
        false => Err(format!("a 100 ms sleep measured {took:?}")),
    }
}

fn systemtime_arith() -> R {
    let now = SystemTime::now();
    // 2020-09-13: after the epoch, before now.
    let then = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    match now.duration_since(then) {
        Ok(since) if since > Duration::ZERO => {}
        Ok(_) => return Err("now is not after 2020-09-13".into()),
        Err(e) => return Err(format!("now is before 2020-09-13 by {:?}", e.duration())),
    }
    let back = then.duration_since(now).expect_err("the earlier time subtracted the later one");
    if back.duration() != now.duration_since(then).expect("the later subtracts the earlier") {
        return Err("the two directions of one difference disagree".into());
    }
    let minute = Duration::from_secs(60);
    if now + minute - minute != now {
        return Err("a minute added and subtracted did not give the same time".into());
    }
    // Before the epoch: a day less is a day less.
    let day = Duration::from_secs(86_400);
    let before_epoch = UNIX_EPOCH - day;
    if before_epoch >= UNIX_EPOCH {
        return Err("the day before the epoch is not before it".into());
    }
    if UNIX_EPOCH.duration_since(before_epoch).expect("the day, the other way") != day {
        return Err("the day before the epoch is not a day before it".into());
    }
    // The range: a time holds a signed second count.  (SystemTime::MIN
    // and MAX are not stable, so the ends are asked of the epoch.)
    if UNIX_EPOCH.checked_add(Duration::from_secs(u64::MAX)).is_some() {
        return Err("a time takes more seconds than a count can hold".into());
    }
    if UNIX_EPOCH.checked_sub(Duration::from_secs(u64::MAX)).is_some() {
        return Err("the epoch gives more seconds than a time can hold".into());
    }
    Ok(())
}

fn recv_timeout() -> R {
    let (tx, rx) = mpsc::channel::<u32>();

    // Nobody sends: the wait ends by its deadline, and not before it.
    let start = Instant::now();
    match rx.recv_timeout(Duration::from_millis(50)) {
        Err(mpsc::RecvTimeoutError::Timeout) => {}
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            return Err("an empty open channel reported a disconnect".into());
        }
        Ok(value) => return Err(format!("an empty channel gave {value}")),
    }
    let waited = start.elapsed();
    if waited < Duration::from_millis(40) {
        return Err(format!("a 50 ms timeout came back after {waited:?}"));
    }

    // A value before the deadline: the wait is answered by it.
    let sender = {
        let tx = tx.clone();
        thread::spawn(move || -> R {
            thread::sleep(Duration::from_millis(10));
            tx.send(7).map_err(|_| "the receiver is gone".to_string())
        })
    };
    let start = Instant::now();
    let got = rx.recv_timeout(Duration::from_secs(2));
    let waited = start.elapsed();
    sender.join().map_err(|_| "the sender died".to_string())??;
    match got {
        Ok(7) => {}
        other => return Err(format!("a value sent 10 ms in answered {other:?}")),
    }
    if waited >= Duration::from_secs(1) {
        return Err(format!("a value sent 10 ms in was received after {waited:?}"));
    }
    println!(
        "timetest: measured a value sent 10 ms into a 2 s wait was received after {:.1} ms",
        ms(waited)
    );
    Ok(())
}

fn park_timeout() -> R {
    let start = Instant::now();
    thread::park_timeout(Duration::from_millis(50));
    let waited = start.elapsed();
    if waited < Duration::from_millis(40) {
        return Err(format!("a 50 ms park came back after {waited:?}"));
    }
    if waited >= Duration::from_secs(1) {
        return Err(format!("a 50 ms park came back after {waited:?}"));
    }
    Ok(())
}

/// What each clock costs, read a thousand times.
struct Costs {
    instant_ns: u64,
    system_ns: u64,
}

impl Costs {
    fn measure() -> Costs {
        const READS: u64 = 1_000;
        // The loops' first and last readings are compared afterwards, so
        // no read is a thing the optimizer may take out.
        let start = Instant::now();
        let mut last = start;
        for _ in 0..READS {
            last = Instant::now();
        }
        let instant_ns = (start.elapsed().as_nanos() as u64) / READS;
        let first = SystemTime::now();
        let mut latest = first;
        for _ in 0..READS {
            latest = SystemTime::now();
        }
        let system_ns = (start.elapsed().as_nanos() as u64) / READS;
        assert!(last >= start && latest >= first, "a clock went back");
        Costs { instant_ns, system_ns }
    }
}
