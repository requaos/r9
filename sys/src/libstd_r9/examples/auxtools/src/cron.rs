//! `auth/cron`: the Plan 9 per-user cron file parser and minute scheduler.
//!
//! A job line is `minute hour monthday month weekday host command`; time
//! fields accept `*`, numbers, `a-b` ranges and comma lists.  Host `local`
//! runs on this machine, any other name is a `rexexec` call.  The
//! scheduler walks minute by minute behind a clock and an executor, so
//! tests never wait or fork.

use std::collections::BTreeMap;

use crate::util::civil_time;

/// One job's time mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeSpec {
    /// Minutes 0..59.
    pub minute: u64,
    /// Hours 0..23.
    pub hour: u64,
    /// Month days 1..31.
    pub monthday: u64,
    /// Months 1..12.
    pub month: u64,
    /// Week days 0..6, Sunday 0.
    pub weekday: u64,
}

/// A parse failure with its line number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CronError {
    /// The one-based line.
    pub line: usize,
    /// Why it failed.
    pub reason: String,
}

/// One parsed job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Job {
    /// When it runs.
    pub time: TimeSpec,
    /// `local` or a remote host.
    pub host: String,
    /// The `rc` command.
    pub command: String,
    /// The source line, for diagnostics.
    pub line: usize,
}

/// A fired job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fired {
    /// The user whose file fired it.
    pub user: String,
    /// The minute it fired in, Unix seconds rounded down.
    pub minute: i64,
    /// The job.
    pub job: Job,
}

impl TimeSpec {
    /// Parse the five time fields from an iterator of words.
    pub fn parse<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<Self> {
        let minute = parse_field(words.next()?, 0, 59)?;
        let hour = parse_field(words.next()?, 0, 23)?;
        let monthday = parse_field(words.next()?, 1, 31)?;
        let month = parse_field(words.next()?, 1, 12)?;
        let weekday = parse_field(words.next()?, 0, 6)?;
        Some(Self { minute, hour, monthday, month, weekday })
    }

    /// Whether the job runs at this Unix minute.
    pub fn matches(&self, unix: i64) -> bool {
        let (_, month, day, hour, minute, _, weekday) = civil_time(unix);
        self.minute & (1u64 << (minute % 64)) != 0
            && self.hour & (1u64 << hour) != 0
            && self.monthday & (1u64 << day) != 0
            && self.month & (1u64 << month) != 0
            && self.weekday & (1u64 << weekday) != 0
    }
}

/// Parse one time field into a bit mask.  `*` is every bit.
pub fn parse_field(text: &str, min: u32, max: u32) -> Option<u64> {
    if text == "*" {
        return Some(u64::MAX);
    }
    let mut mask = 0u64;
    for part in text.split(',') {
        let (start, end) = match part.split_once('-') {
            Some((start, end)) => (start, end),
            None => (part, part),
        };
        let start: u32 = start.parse().ok()?;
        let end: u32 = end.parse().ok()?;
        if start < min || start > max || end < min || end > max || start > end {
            return None;
        }
        for value in start..=end {
            mask |= 1u64 << value;
        }
    }
    if mask == 0 { None } else { Some(mask) }
}

/// Parse a whole `/cron/<user>/cron` file.
pub fn parse_cron(text: &str) -> (Vec<Job>, Vec<CronError>) {
    let mut jobs = Vec::new();
    let mut errors = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.len() > 1024 {
            errors.push(CronError { line: number, reason: String::from("line too long") });
            continue;
        }
        let mut words = line.split_whitespace();
        let Some(time) = TimeSpec::parse(&mut words) else {
            errors.push(CronError { line: number, reason: String::from("bad time field") });
            continue;
        };
        let Some(host) = words.next() else {
            errors.push(CronError { line: number, reason: String::from("missing host") });
            continue;
        };
        let command = words.collect::<Vec<_>>().join(" ");
        if command.is_empty() {
            errors.push(CronError { line: number, reason: String::from("missing command") });
            continue;
        }
        jobs.push(Job { time, host: host.to_owned(), command, line: number });
    }
    (jobs, errors)
}

/// A clock the scheduler reads.
pub trait Clock {
    /// Unix seconds.
    fn now(&self) -> i64;
}

/// The system clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> i64 {
        crate::util::now_unix()
    }
}

/// A fixed clock for tests.
#[derive(Clone, Debug)]
pub struct FixedClock {
    /// The time it answers.
    pub now: i64,
}

impl Clock for FixedClock {
    fn now(&self) -> i64 {
        self.now
    }
}

/// An executor the scheduler calls.
pub trait Executor {
    /// Run a command for a user on a host.
    fn run(&mut self, user: &str, host: &str, command: &str);
}

/// An executor that records calls.
#[derive(Clone, Debug, Default)]
pub struct RecordingExecutor {
    /// The calls, in order.
    pub calls: Vec<(String, String, String)>,
}

impl Executor for RecordingExecutor {
    fn run(&mut self, user: &str, host: &str, command: &str) {
        self.calls.push((user.to_owned(), host.to_owned(), command.to_owned()));
    }
}

/// An executor that runs local commands through `rc` (or `sh`).
#[derive(Clone, Debug, Default)]
pub struct ProcessExecutor {
    /// Commands that were started.
    pub started: Vec<String>,
}

impl Executor for ProcessExecutor {
    fn run(&mut self, user: &str, host: &str, command: &str) {
        if host != "local" {
            self.started.push(format!("{user}@{host}: {command}"));
            return;
        }
        let shell = std::env::var("R9_SHELL").unwrap_or_else(|_| String::from("sh"));
        self.started.push(command.to_owned());
        let _ = std::process::Command::new(shell).arg("-c").arg(command).env("user", user).spawn();
    }
}

/// The minute-by-minute scheduler.
pub struct Scheduler<C: Clock, E: Executor> {
    users: BTreeMap<String, Vec<Job>>,
    clock: C,
    executor: E,
    last_minute: Option<i64>,
    errors: Vec<CronError>,
}

impl<C: Clock, E: Executor> Scheduler<C, E> {
    /// A scheduler starting at the clock's current minute.
    pub fn new(clock: C, executor: E) -> Self {
        Self { users: BTreeMap::new(), clock, executor, last_minute: None, errors: Vec::new() }
    }

    /// Install one user's jobs, replacing any earlier set.
    pub fn set_user(&mut self, user: &str, text: &str) {
        let (jobs, errors) = parse_cron(text);
        self.errors.extend(errors);
        self.users.insert(user.to_owned(), jobs);
    }

    /// The parse errors seen so far.
    pub fn errors(&self) -> &[CronError] {
        &self.errors
    }

    /// The executor.
    pub fn executor(&self) -> &E {
        &self.executor
    }

    /// The clock.
    pub fn clock(&self) -> &C {
        &self.clock
    }

    /// Run every minute up to the clock's time and answer what fired.
    pub fn tick(&mut self) -> Vec<Fired> {
        let now = self.clock.now();
        let current = now - now.rem_euclid(60);
        let start = match self.last_minute {
            Some(last) => last + 60,
            None => current,
        };
        let mut fired = Vec::new();
        if current < start {
            return fired;
        }
        let mut minute = start;
        while minute <= current {
            for (user, jobs) in &self.users {
                for job in jobs {
                    if job.time.matches(minute) {
                        self.executor.run(user, &job.host, &job.command);
                        fired.push(Fired { user: user.clone(), minute, job: job.clone() });
                    }
                }
            }
            minute += 60;
        }
        self.last_minute = Some(current);
        fired
    }
}

/// Make the `rc` command line Plan 9's `rexec` sends.
pub fn mkcmd(command: &str, buffer: usize) -> Option<String> {
    let mut out = String::from("exec rc -c '");
    for ch in command.chars() {
        if ch == '\'' {
            out.push_str("''");
        } else {
            out.push(ch);
        }
    }
    out.push_str("'</dev/null>/dev/null>[2=1]");
    if out.len() + 1 > buffer { None } else { Some(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER_CRON: &str = "\
# comment
0 9 * * 1-5 local echo good morning
*/15 * * * * local echo not-a-valid-plan9-field
30 2 1 1,7 * term% echo backup
";
    // Plan 9 has no step syntax; the middle line must be rejected.
    const CRON: &str = "\
# comment
0 9 * * 1-5 local echo good morning
5,10 2 1 1,7 * term% echo backup
";

    #[test]
    fn fields_parse_star_ranges_and_lists() {
        assert_eq!(parse_field("*", 0, 59), Some(u64::MAX));
        assert_eq!(parse_field("5", 0, 59), Some(1 << 5));
        assert_eq!(parse_field("1-3", 0, 59), Some((1 << 1) | (1 << 2) | (1 << 3)));
        assert_eq!(parse_field("1,3,5", 0, 59), Some((1 << 1) | (1 << 3) | (1 << 5)));
        assert_eq!(parse_field("60", 0, 59), None);
        assert_eq!(parse_field("3-1", 0, 59), None);
    }

    #[test]
    fn cron_files_parse_and_reject_bad_lines() {
        let (jobs, errors) = parse_cron(USER_CRON);
        assert_eq!(jobs.len(), 2);
        assert_eq_one(&errors);
        let (jobs, errors) = parse_cron(CRON);
        assert_eq!(jobs.len(), 2);
        assert!(errors.is_empty());
        assert_eq!(jobs[0].host, "local");
        assert_eq!(jobs[0].command, "echo good morning");
        assert_eq!(jobs[1].host, "term%");
    }

    fn assert_eq_one(errors: &[CronError]) {
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].line, 3);
    }

    #[test]
    fn specs_match_plan9_minute_fields() {
        // 2006-01-02 was a Monday (weekday 1), 09:00.
        let monday_nine = 1_136_192_400;
        let (_, month, day, hour, minute, _, weekday) = civil_time(monday_nine);
        assert_eq!((month, day, hour, minute, weekday), (1, 2, 9, 0, 1));
        let spec =
            TimeSpec { minute: 1, hour: 1 << 9, monthday: 1 << 2, month: 1 << 1, weekday: 1 << 1 };
        assert!(spec.matches(monday_nine));
        assert!(!spec.matches(monday_nine + 60));
        let spec = TimeSpec {
            minute: u64::MAX,
            hour: u64::MAX,
            monthday: u64::MAX,
            month: u64::MAX,
            weekday: 1 << 2,
        };
        assert!(!spec.matches(monday_nine));
    }

    #[test]
    fn scheduler_fires_once_per_minute_and_catches_up() {
        let clock = FixedClock { now: 0 };
        let mut scheduler = Scheduler::new(clock, RecordingExecutor::default());
        scheduler.set_user("glenda", "* * * * * local echo tick\n");
        assert_eq!(scheduler.tick().len(), 1);
        assert_eq_calls(scheduler.executor().calls.len(), 1);
        assert!(scheduler.tick().is_empty());
        scheduler.clock.now = 180;
        let fired = scheduler.tick();
        assert_eq!(fired.len(), 3);
        assert_eq!(fired[0].minute, 60);
        assert_eq!(fired[2].minute, 180);
        assert_eq!(scheduler.executor().calls[1].0, "glenda");
    }

    fn assert_eq_calls(left: usize, right: usize) {
        assert_eq!(left, right);
    }

    #[test]
    fn jobs_with_ranges_fire_only_on_matching_minutes() {
        let clock = FixedClock { now: 1_136_192_400 };
        let mut scheduler = Scheduler::new(clock, RecordingExecutor::default());
        scheduler.set_user("glenda", "0 9 * * 1 local echo monday-nine\n");
        assert_eq!(scheduler.tick().len(), 1);
        scheduler.clock.now += 86_400;
        assert!(scheduler.tick().is_empty());
        scheduler.clock.now += 6 * 86_400;
        assert_eq!(scheduler.tick().len(), 1);
    }

    #[test]
    fn mkcmd_quotes_single_quotes() {
        let command = mkcmd("echo it's", 4096).unwrap();
        assert!(command.starts_with("exec rc -c 'echo it''s'"));
        assert!(command.ends_with("'</dev/null>/dev/null>[2=1]"));
        assert!(mkcmd("echo", 3).is_none());
    }
}
