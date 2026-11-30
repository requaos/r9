//! The mc146818 real-time clock — the PC's battery-backed clock at I/O
//! ports 0x70/0x71, which QEMU's `-rtc` (base `utc`, the default) seeds
//! from the host — read for the epoch (plan 09-04, STD-K02; aarch64's
//! PL031 twin in platform/virt/rtc.rs).
//!
//! Read ONCE, at boot, before userland exists, and never again.  The RTC
//! tells the second; a nanosecond clock needs more, so the epoch second it
//! reports is anchored against the TSC — anchor_ns = epoch_ns − tsc_ns(now)
//! — and every later nanosecond is anchor + tsc_ns: sub-second resolution
//! from the counter the timer module already calibrated, and no drift
//! between the two clocks within a boot (one second of it at most, at the
//! anchor: the RTC's granularity).  Nothing in the kernel sets the time
//! (the plan's prohibition), so the anchor is written here and nowhere
//! else.
//!
//! The register decoding is pure and unit-tested: BCD or binary and 12 or
//! 24 hours per status register B, the century from register 0x32 when it
//! holds one and from the 19xx/20xx rule when it does not, every field
//! validated.  The port I/O is this module's unsafe; the TSC read is
//! cpu::rdtsc's.

use core::sync::atomic::{AtomicU64, Ordering};

#[cfg(not(test))]
use port::println;

use crate::cpu;
use crate::pio;
use crate::platform::q35::timer;

/// The RTC's index and data ports.
const PORT_INDEX: u16 = 0x70;
const PORT_DATA: u16 = 0x71;
/// The time registers (seconds to year), status A, status B, and the
/// century register some firmware keeps at 0x32 (QEMU's leaves it zero).
const REG_SECONDS: u8 = 0x00;
const REG_STATUS_A: u8 = 0x0a;
const REG_STATUS_B: u8 = 0x0b;
const REG_CENTURY: u8 = 0x32;
/// Status A bit 7: the update-in-progress flag — set for about the last
/// 2 ms of each second, while the RTC rewrites the time registers.
const STATUS_A_UIP: u8 = 0x80;
/// Status B bit 1: 24-hour mode.  Bit 2: binary (set) or BCD (clear).
const STATUS_B_24H: u8 = 0x02;
const STATUS_B_BINARY: u8 = 0x04;
/// How long to wait for an update cycle to end, and how many times to
/// start the read over: each port access is a microsecond or more, so
/// 20,000 of them cover the cycle many times over.
const UPDATE_SPINS: u32 = 20_000;
const READ_TRIES: u32 = 3;

/// One reading of the time registers, as the registers hold them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Registers {
    pub status_b: u8,
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub day_of_month: u8,
    pub month: u8,
    pub year: u8,
    pub century: u8,
}

/// Whether `year` is a Gregorian leap year.
pub fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// The days in `month` of `year` (1 = January).
pub fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Days from 1970-01-01 to `year`-`month`-`day`, negative before the
/// epoch (Howard Hinnant's `days_from_civil`: the calendar arithmetic
/// without tables or loops).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let day_of_year =
        (153 * (if month > 2 { month - 3 } else { month + 9 }) as i64 + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The inverse: the civil date of `days` since 1970-01-01 —
/// (year, month, day).
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// The civil time of `secs` seconds since the epoch —
/// (year, month, day, hour, minute, second), for the boot line.
pub fn civil_from_secs(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let (year, month, day) = civil_from_days(days);
    let clock = secs % 86_400;
    (year, month, day, (clock / 3600) as u32, (clock / 60 % 60) as u32, (clock % 60) as u32)
}

/// One register's value: as it is in binary mode, packed BCD otherwise
/// (None when a nibble is not a digit).
fn field(raw: u8, binary: bool) -> Option<u64> {
    if binary {
        return Some(u64::from(raw));
    }
    let (tens, units) = (raw >> 4, raw & 0x0f);
    (tens <= 9 && units <= 9).then_some(u64::from(tens) * 10 + u64::from(units))
}

/// The epoch seconds a consistent reading names, or None when the
/// registers do not name a valid time between 1970 and 2199: the fields
/// in the mode status B declares, the century from register 0x32 when it
/// reads 19 or 20 and otherwise from the two-digit year (80 to 99 are
/// 19xx, 00 to 79 are 20xx — the pivot a clock with no century uses for
/// its own battery life).
pub fn decode(registers: &Registers) -> Option<u64> {
    let binary = registers.status_b & STATUS_B_BINARY != 0;
    let hours_24 = registers.status_b & STATUS_B_24H != 0;
    // In 12-hour mode bit 7 of the hours register is the PM flag.
    let (pm, raw_hours) = if hours_24 {
        (false, registers.hours)
    } else {
        (registers.hours & 0x80 != 0, registers.hours & 0x7f)
    };
    let seconds = field(registers.seconds, binary)?;
    let minutes = field(registers.minutes, binary)?;
    let mut hours = field(raw_hours, binary)?;
    if !hours_24 {
        hours = match hours {
            12 => 0,
            other => other,
        };
        if pm {
            hours += 12;
        }
    }
    let day = field(registers.day_of_month, binary)?;
    let month = field(registers.month, binary)?;
    let two_digit_year = field(registers.year, binary)?;
    let century = field(registers.century, binary)?;
    let year = match century {
        19 | 20 => century * 100 + two_digit_year,
        _ if two_digit_year < 80 => 2000 + two_digit_year,
        _ => 1900 + two_digit_year,
    };
    if !(1970..=2199).contains(&year) {
        return None;
    }
    let year = year as i64;
    if !(1..=12).contains(&month) || day < 1 || day > u64::from(days_in_month(year, month as u32)) {
        return None;
    }
    if hours > 23 || minutes > 59 || seconds > 59 {
        return None;
    }
    let days = days_from_civil(year, month as u32, day as u32);
    Some((days * 86_400) as u64 + hours * 3600 + minutes * 60 + seconds)
}

/// Read one RTC register.
fn read_register(register: u8) -> u8 {
    // SAFETY: 0x70 and 0x71 are the mc146818's index and data ports on
    // every PC; the register number is below 0x80, so the index write
    // leaves the port's NMI-mask bit as it was.  One byte out, one in,
    // no memory touched; init runs once at boot with interrupts masked.
    unsafe {
        pio::outb(PORT_INDEX, register);
        pio::inb(PORT_DATA)
    }
}

/// The time registers, read outside an update cycle and unchanged across
/// the read (a second that turned in the middle is read again); None
/// when no consistent reading can be had.
fn read_registers() -> Option<Registers> {
    for _ in 0..READ_TRIES {
        let mut spins = 0;
        while read_register(REG_STATUS_A) & STATUS_A_UIP != 0 {
            spins += 1;
            if spins > UPDATE_SPINS {
                return None;
            }
        }
        let status_b = read_register(REG_STATUS_B);
        let seconds = read_register(REG_SECONDS);
        let registers = Registers {
            status_b,
            seconds,
            minutes: read_register(0x02),
            hours: read_register(0x04),
            day_of_month: read_register(0x07),
            month: read_register(0x08),
            year: read_register(0x09),
            century: read_register(REG_CENTURY),
        };
        if read_register(REG_SECONDS) == seconds && read_register(REG_STATUS_A) & STATUS_A_UIP == 0
        {
            return Some(registers);
        }
    }
    None
}

/// The anchor: epoch_ns − tsc_ns at the one read (0 = no clock).
static ANCHOR_NS: AtomicU64 = AtomicU64::new(0);
/// The TSC rate the anchor was taken at, in Hz.
static FAST_HZ: AtomicU64 = AtomicU64::new(0);

/// Nanoseconds of TSC count at `hz` (u128 arithmetic: the product
/// overflows u64 within minutes at a modern rate).
fn tsc_ns(tsc: u64, hz: u64) -> u64 {
    (u128::from(tsc) * 1_000_000_000 / u128::from(hz)) as u64
}

/// Read the RTC once and anchor the epoch to the TSC.  Runs at boot, right
/// after the timer's init (the TSC rate must be known), before userland
/// exists; never again.  A clock that cannot be had is said loudly on the
/// console and `nsec_epoch` then answers None — the syscall's "nsec: no
/// RTC".
pub fn init() {
    let Some(hz) = timer::tsc_hz().filter(|hz| *hz > 0) else {
        println!("clock: no TSC rate, so no nanosecond clock");
        return;
    };
    let Some(registers) = read_registers() else {
        println!("clock: the mc146818 RTC gave no consistent reading");
        return;
    };
    let Some(secs) = decode(&registers) else {
        println!("clock: the mc146818 RTC's registers name no valid time: {registers:?}");
        return;
    };
    let anchor = secs.saturating_mul(1_000_000_000).saturating_sub(tsc_ns(cpu::rdtsc(), hz));
    // The rate first: the anchor's non-zero value is what publishes the clock.
    FAST_HZ.store(hz, Ordering::Release);
    ANCHOR_NS.store(anchor, Ordering::Release);
    let (year, month, day, hour, minute, second) = civil_from_secs(secs);
    println!(
        "clock: {year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC read once from the mc146818 RTC (epoch {secs}), anchored to the TSC at {hz} Hz"
    );
    // The proof that nsec() answers, through the same function the
    // syscall calls.
    match nsec_epoch() {
        Some(ns) => println!("clock: nsec() answers {ns}"),
        None => println!("clock: nsec() does not answer"),
    }
}

/// Epoch nanoseconds for NSEC(53) and `#c/bintime`: the one RTC read's
/// anchor plus the TSC's nanoseconds since.  None when the clock could
/// not be had.
pub fn nsec_epoch() -> Option<u64> {
    let anchor = ANCHOR_NS.load(Ordering::Acquire);
    let hz = FAST_HZ.load(Ordering::Acquire);
    if anchor == 0 || hz == 0 {
        return None;
    }
    Some(anchor + tsc_ns(cpu::rdtsc(), hz))
}

/// `#c/bintime`'s reading (plan 09-04): nanoseconds since the epoch, the
/// TSC's count, and the TSC's rate — the first two from ONE counter read,
/// so they describe the same instant (the donor: "ticks and nsec are
/// synchronized").  None without a clock.
#[allow(dead_code)] // registered as devcons's clock hook by exec_prologue (dev_exec)
pub fn bintime() -> Option<port::devcons::BinTime> {
    let anchor = ANCHOR_NS.load(Ordering::Acquire);
    let hz = FAST_HZ.load(Ordering::Acquire);
    if anchor == 0 || hz == 0 {
        return None;
    }
    let ticks = cpu::rdtsc();
    Some(port::devcons::BinTime { nsec: anchor + tsc_ns(ticks, hz), ticks, hz })
}

#[cfg(test)]
mod tests {    use super::*;

    /// A reading in the shape QEMU's RTC gives (24-hour, BCD, no century
    /// register) for a stated civil time.
    fn bcd(year: u8, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Registers {
        Registers {
            status_b: STATUS_B_24H,
            seconds: second,
            minutes: minute,
            hours: hour,
            day_of_month: day,
            month,
            year,
            century: 0,
        }
    }

    /// The epoch seconds of a civil time (the reference values are
    /// Python's calendar, 2026-11-30).
    fn secs(year: i64, month: u32, day: u32, hour: u64, minute: u64, second: u64) -> u64 {
        (days_from_civil(year, month, day) * 86_400) as u64 + hour * 3600 + minute * 60 + second
    }

    #[test]
    fn days_from_the_epoch_match_the_calendar() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1999, 12, 31), 10_956);
        assert_eq!(days_from_civil(2000, 2, 29), 11_016);
        assert_eq!(days_from_civil(2024, 1, 1), 19_723);
        assert_eq!(days_from_civil(2026, 11, 30), 20_787);
        assert_eq!(days_from_civil(2100, 3, 1), 47_541);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
    }

    #[test]
    fn the_civil_date_is_the_inverse_of_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_787), (2026, 11, 30));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        for (year, month, day) in [(1970, 1, 1), (1999, 12, 31), (2026, 11, 30), (2100, 3, 1)] {
            let days = days_from_civil(year, month, day);
            assert_eq!(
                civil_from_days(days),
                (year, month, day),
                "{year}-{month}-{day} comes back"
            );
        }
        assert_eq!(civil_from_secs(secs(2026, 11, 30, 14, 32, 5)), (2026, 11, 30, 14, 32, 5));
    }

    #[test]
    fn the_century_leap_rule_decides_february() {
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(2100, 2), 28);
        assert_eq!(days_in_month(2026, 4), 30);
        assert_eq!(days_in_month(2026, 13), 0);
    }

    /// QEMU's shape — 24-hour, BCD, a zero century register — decodes to
    /// the epoch second, the 20xx rule supplying the century.
    #[test]
    fn bcd_24_hour_readings_decode_by_the_20xx_rule() {
        // 2026-11-30 14:32:05.
        let registers = bcd(0x26, 0x11, 0x30, 0x14, 0x32, 0x05);
        assert_eq!(decode(&registers), Some(secs(2026, 11, 30, 14, 32, 5)));
        // 2000-01-01 00:00:00, a two-digit year below the pivot.
        assert_eq!(decode(&bcd(0x00, 0x01, 0x01, 0x00, 0x00, 0x00)), Some(946_684_800));
    }

    #[test]
    fn binary_and_twelve_hour_readings_decode() {
        // Binary, 24-hour.
        let mut registers = bcd(26, 11, 30, 14, 32, 5);
        registers.status_b |= STATUS_B_BINARY;
        assert_eq!(decode(&registers), Some(secs(2026, 11, 30, 14, 32, 5)));
        // 12-hour BCD: 12 AM is hour 0, 12 PM is hour 12, and the PM bit
        // is bit 7 of the hours register.
        for (raw, hour) in
            [(0x12u8, 0u64), (0x01, 1), (0x11, 11), (0x92, 12), (0x81, 13), (0x91, 23)]
        {
            let registers =
                Registers { status_b: 0, hours: raw, ..bcd(0x26, 0x11, 0x30, 0, 0x32, 0x05) };
            assert_eq!(
                decode(&registers),
                Some(secs(2026, 11, 30, hour, 32, 5)),
                "hours register {raw:#04x}"
            );
        }
    }

    #[test]
    fn the_century_register_wins_when_it_holds_one() {
        // Register 0x32 says 20: the two-digit year is taken with it,
        // even where the rule would have said otherwise.
        let registers = Registers { century: 0x20, ..bcd(0x99, 0x12, 0x31, 0x23, 0x59, 0x59) };
        assert_eq!(decode(&registers), Some(secs(2099, 12, 31, 23, 59, 59)));
        // And 19 with a two-digit year of 95.
        let registers = Registers { century: 0x19, ..bcd(0x95, 0x01, 0x01, 0x00, 0x00, 0x00) };
        assert_eq!(decode(&registers), Some(secs(1995, 1, 1, 0, 0, 0)));
        // Without one, the rule: 95 is 1995.
        assert_eq!(
            decode(&bcd(0x95, 0x01, 0x01, 0x00, 0x00, 0x00)),
            Some(secs(1995, 1, 1, 0, 0, 0))
        );
    }

    /// A reading that names no valid time decodes to None, never to a
    /// wrong one: the field bounds, the calendar, the BCD digits, and
    /// the years this clock is read for.
    #[test]
    fn readings_that_name_no_time_are_refused() {
        let good = bcd(0x26, 0x11, 0x30, 0x14, 0x32, 0x05);
        assert!(decode(&good).is_some());
        for (what, bad) in [
            ("month 0", bcd(0x26, 0x00, 0x30, 0x14, 0x32, 0x05)),
            ("month 13", bcd(0x26, 0x13, 0x30, 0x14, 0x32, 0x05)),
            ("day 0", bcd(0x26, 0x11, 0x00, 0x14, 0x32, 0x05)),
            ("day 31 in November", bcd(0x26, 0x11, 0x31, 0x14, 0x32, 0x05)),
            ("February 29 in 2026", bcd(0x26, 0x02, 0x29, 0x00, 0x00, 0x00)),
            ("hour 24", bcd(0x26, 0x11, 0x30, 0x24, 0x32, 0x05)),
            ("minute 60", bcd(0x26, 0x11, 0x30, 0x14, 0x60, 0x05)),
            ("second 60", bcd(0x26, 0x11, 0x30, 0x14, 0x32, 0x60)),
            ("a BCD digit above 9", bcd(0x26, 0x11, 0x30, 0x14, 0x3a, 0x05)),
            ("a zeroed RTC", bcd(0, 0, 0, 0, 0, 0)),
        ] {
            assert_eq!(decode(&bad), None, "{what}");
        }
        // Before 1970 is refused by way of the century register — a
        // two-digit 69 alone is 2069 by the rule, a valid time.
        let registers = Registers { century: 0x19, ..bcd(0x69, 0x12, 0x31, 0x23, 0x59, 0x59) };
        assert_eq!(decode(&registers), None, "1969 by the century register");
        // February 29 in a leap year stands.
        assert!(decode(&bcd(0x24, 0x02, 0x29, 0x12, 0x00, 0x00)).is_some());
    }

    /// The scaling is exact where it should be and never overflows.
    #[test]
    fn tsc_nanoseconds_scale_without_overflow() {
        assert_eq!(tsc_ns(0, 2_400_000_000), 0);
        assert_eq!(tsc_ns(2_400_000_000, 2_400_000_000), 1_000_000_000);
        assert_eq!(tsc_ns(1_200_000_000, 2_400_000_000), 500_000_000);
        // A decade of a 10 GHz counter, scaled in u128: the count times a
        // thousand million is ten million million times u64's range, and
        // the nanosecond result fits.
        assert_eq!(tsc_ns(10_000_000_000 * 315_360_000, 10_000_000_000), 315_360_000_000_000_000);
    }
}
