//! `std::time`: the kernel's two clocks (plan 09-10) — `Instant` the
//! processor's counter scaled by the rate the Tos publishes, `SystemTime`
//! `#c/bintime`'s nanoseconds since the epoch — and the durations between.

use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::support;

/// How far past what was asked a sleep may last: the kernel's tick rounds
/// it up, and TCG is slower still.
const SLACK: Duration = Duration::from_secs(5);

/// A sleep as the two clocks see it: each from before it to after it.
fn both_clocks(asked: Duration) -> (Duration, Duration) {
    let start = Instant::now();
    let then = SystemTime::now();
    thread::sleep(asked);
    (start.elapsed(), SystemTime::now().duration_since(then).unwrap())
}

/// An `Instant` advances over a sleep, and measures it: the sleep is the
/// kernel's — as much as a tick short of what was asked (`thread`'s pin).
#[test]
fn an_instant_measures_a_sleep() {
    let asked = Duration::from_millis(40);
    let took = both_clocks(asked).0;
    assert!(took >= asked - support::TICK && took < asked + SLACK, "the sleep lasted {took:?}");
}

/// A `SystemTime` advances over the same sleep, and the two clocks are
/// the sleep's length apart at most a tick's worth of reading.
#[test]
fn a_system_time_advances_over_a_sleep_as_the_instant_does() {
    let asked = Duration::from_millis(40);
    let (instant, system) = both_clocks(asked);
    assert!(system >= asked - support::TICK, "the system clock says the sleep lasted {system:?}");
    let apart = instant.abs_diff(system);
    assert!(
        apart < Duration::from_millis(100),
        "the clocks are {apart:?} apart ({instant:?} and {system:?})"
    );
}

/// The system time is past 2020, and it goes forward.
#[test]
fn the_system_time_is_past_the_epoch_and_goes_forward() {
    let now = SystemTime::now();
    let since = now.duration_since(UNIX_EPOCH).unwrap();
    assert!(since.as_secs() > 1_600_000_000, "the clock says {} s past the epoch", since.as_secs());
    assert!(SystemTime::now() >= now);
}

/// The unix shape: seconds are signed, so the day before the epoch is one
/// `SystemTime`, and the epoch is a day after it.
#[test]
fn the_day_before_the_epoch_is_one_system_time() {
    let before = UNIX_EPOCH - Duration::from_secs(86_400);
    let err = before.duration_since(UNIX_EPOCH).unwrap_err();
    assert_eq!(err.duration(), Duration::from_secs(86_400));
    assert_eq!(UNIX_EPOCH.duration_since(before).unwrap(), Duration::from_secs(86_400));
    assert!(before < UNIX_EPOCH);
}

/// A `SystemTime` adds and subtracts a duration, and says when it cannot:
/// the epoch is no floor — the seconds are signed — and past the range it
/// refuses rather than wraps.
#[test]
fn a_system_time_adds_and_subtracts_a_duration() {
    let day = Duration::from_secs(86_400);
    let tomorrow = UNIX_EPOCH + day;
    assert_eq!(tomorrow.duration_since(UNIX_EPOCH).unwrap(), day);
    assert_eq!(tomorrow.checked_sub(day), Some(UNIX_EPOCH));
    let before = UNIX_EPOCH - day;
    assert_eq!(UNIX_EPOCH.checked_sub(day), Some(before), "the epoch is a floor here");
    assert_eq!((before + day).duration_since(UNIX_EPOCH).unwrap(), Duration::ZERO);
    assert_eq!(UNIX_EPOCH.checked_add(Duration::from_secs(u64::MAX)), None);
}

/// An `Instant` orders, subtracts and refuses what is before it.
#[test]
fn an_instant_orders_and_subtracts() {
    let first = Instant::now();
    thread::sleep(Duration::from_millis(5));
    let second = Instant::now();
    assert!(first < second);
    assert_eq!(second.checked_duration_since(first).unwrap(), second - first);
    assert_eq!(first.checked_duration_since(second), None, "an Instant is before nothing here");
    assert_eq!(first + (second - first), second);
}

/// A duration is seconds and nanoseconds, and its arithmetic saturates
/// where it cannot answer.
#[test]
fn a_duration_is_seconds_and_nanoseconds_and_its_arithmetic_is_exact() {
    let half = Duration::from_millis(500);
    assert_eq!((half.as_secs(), half.subsec_nanos()), (0, 500_000_000));
    assert_eq!(half.as_millis(), 500);
    assert_eq!(half.as_micros(), 500_000);
    assert_eq!(half + half, Duration::from_secs(1));
    assert_eq!(Duration::MAX.checked_add(half), None);
    assert_eq!(Duration::ZERO.checked_sub(half), None, "a Duration is never negative");
    assert_eq!(Duration::from_secs(3).saturating_sub(half), Duration::from_millis(2500));
}
