//! Core system-context modules: username, hostname, cmd_duration, status,
//! time, and jobs.

use crate::format::{MapContext, expand_with};
use crate::modules::{ModuleTable, PromptContext, PromptEnv};
use crate::style::Palette;
use crate::toml_config::{StarshipConfig, Value};

pub fn render_username(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["username"]);
    if table.disabled() {
        return String::new();
    }
    let Some(user) = env.user() else { return String::new() };
    let show_always = table.get_bool(&["show_always", "showAlways"], false);
    let root = env.is_root();
    if !show_always && !root && !env.is_ssh() {
        return String::new();
    }
    let style = if root {
        table.get_str(&["style_root", "styleRoot"], "red bold")
    } else {
        table.get_str(&["style_user", "styleUser"], "yellow bold")
    };
    let format = table.get_str(&["format"], "[$user]($style) ");
    let mut vars = MapContext::new();
    vars.set_literal("user", user);
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

pub fn render_hostname(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["hostname"]);
    if table.disabled() {
        return String::new();
    }
    let ssh_only = table.get_bool(&["ssh_only", "sshOnly"], true);
    if ssh_only && !env.is_ssh() {
        return String::new();
    }
    let Some(mut hostname) = env.hostname() else { return String::new() };
    let trim_at = table.get_str(&["trim_at", "trimAt"], ".");
    if !trim_at.is_empty()
        && let Some(index) = hostname.find(&trim_at)
    {
        hostname.truncate(index);
    }
    if hostname.is_empty() {
        return String::new();
    }
    let style = table.get_str(&["style"], "dimmed green");
    let format = table.get_str(&["format"], "[$hostname]($style) ");
    let mut vars = MapContext::new();
    vars.set_literal("hostname", hostname);
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

pub fn render_cmd_duration(
    config: &StarshipConfig,
    _env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["cmd_duration", "cmdDuration"]);
    if table.disabled() {
        return String::new();
    }
    let min_time = table.get_u64(&["min_time", "minTime"], 2000);
    if context.duration_ms < min_time {
        return String::new();
    }
    let show_milliseconds = table.get_bool(&["show_milliseconds", "showMilliseconds"], false);
    let duration = format_duration(context.duration_ms, show_milliseconds);
    let style = table.get_str(&["style"], "bold yellow");
    let format = table.get_str(&["format"], "took [$duration]($style) ");
    let mut vars = MapContext::new();
    vars.set_literal("duration", duration);
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

pub fn format_duration(duration_ms: u64, show_milliseconds: bool) -> String {
    if show_milliseconds && duration_ms < 1000 {
        return format!("{duration_ms}ms");
    }
    let total_seconds = duration_ms / 1000;
    if total_seconds < 60 {
        return format!("{total_seconds}s");
    }
    let minutes = total_seconds / 60;
    let seconds = total_seconds % 60;
    if minutes < 60 {
        return if seconds == 0 {
            format!("{minutes}m")
        } else {
            format!("{minutes}m {seconds}s")
        };
    }
    let hours = minutes / 60;
    let minutes = minutes % 60;
    if minutes == 0 && seconds == 0 {
        format!("{hours}h")
    } else if seconds == 0 {
        format!("{hours}h {minutes}m")
    } else {
        format!("{hours}h {minutes}m {seconds}s")
    }
}

pub fn render_status(
    config: &StarshipConfig,
    _env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["status"]);
    if table.disabled() || context.status == 0 {
        return String::new();
    }
    let mut mut_symbol = table.get_str(&["symbol"], "✖");
    if let Some(mapped) = table.get_table(&["map_symbol", "mapSymbol"])
        && let Some(symbol) = mapped.get(&context.status.to_string()).and_then(Value::as_str)
    {
        mut_symbol = symbol.to_owned();
    }
    let style = table.get_str(&["style"], "red bold");
    let format = table.get_str(&["format"], "[$symbol$status]($style) ");
    let mut vars = MapContext::new();
    vars.set_template("symbol", mut_symbol);
    vars.set_literal("status", context.status.to_string());
    vars.set_literal("int", context.status.to_string());
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

pub fn render_time(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    _context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["time"]);
    if table.get_bool(&["disabled"], true) {
        return String::new();
    }
    let format_string = table.get_str(&["time_format", "timeFormat"], "%T");
    let use_12hr = table.get_bool(&["use_12hr", "use12hr", "use12Hr"], false);
    let time = format_time(env.now_unix_secs() + env.local_offset_secs(), &format_string, use_12hr);
    let style = table.get_str(&["style"], "bold yellow");
    let format = table.get_str(&["format"], "at [$time]($style) ");
    let mut vars = MapContext::new();
    vars.set_literal("time", time);
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

pub fn render_jobs(
    config: &StarshipConfig,
    _env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> String {
    let table = ModuleTable::new(config, &["jobs"]);
    if table.disabled() {
        return String::new();
    }
    let threshold = table.get_u64(&["threshold"], 1);
    if context.jobs == 0 || (context.jobs as u64) < threshold {
        return String::new();
    }
    let symbol = table.get_str(&["symbol"], "✦");
    let style = table.get_str(&["style"], "bold blue");
    let format = table.get_str(&["format"], "[$symbol$number]($style) ");
    let mut vars = MapContext::new();
    vars.set_template("symbol", symbol);
    vars.set_literal("number", context.jobs.to_string());
    vars.set_style("style", style);
    expand_with(&format, palette, &mut vars)
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const WEEKDAYS_FULL: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_FULL: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
    "November", "December",
];

struct CivilTime {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    weekday: usize,
    day_of_year: u32,
    unix_secs: i64,
}

fn civil_time(secs: i64) -> CivilTime {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = (rem / 3600) as u32;
    let minute = ((rem % 3600) / 60) as u32;
    let second = (rem % 60) as u32;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = y + if month <= 2 { 1 } else { 0 };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let day_of_year = month_days[..(month as usize - 1)].iter().sum::<u32>() + day;
    let weekday = (days + 4).rem_euclid(7) as usize;
    CivilTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        weekday,
        day_of_year,
        unix_secs: secs,
    }
}

pub fn format_time(unix_secs: i64, format: &str, use_12hr: bool) -> String {
    let time = civil_time(unix_secs);
    let hour12 = match time.hour % 12 {
        0 => 12,
        other => other,
    };
    let ampm = if time.hour < 12 { "AM" } else { "PM" };
    let mut out = String::new();
    let mut chars = format.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '%' {
            out.push(ch);
            continue;
        }
        let Some(spec) = chars.next() else {
            out.push('%');
            break;
        };
        match spec {
            '%' => out.push('%'),
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'Y' => out.push_str(&format!("{:04}", time.year)),
            'y' => out.push_str(&format!("{:02}", time.year.rem_euclid(100))),
            'm' => out.push_str(&format!("{:02}", time.month)),
            'd' => out.push_str(&format!("{:02}", time.day)),
            'e' => out.push_str(&format!("{:2}", time.day)),
            'H' => out.push_str(&format!("{:02}", if use_12hr { hour12 } else { time.hour })),
            'I' => out.push_str(&format!("{hour12:02}")),
            'M' => out.push_str(&format!("{:02}", time.minute)),
            'S' => out.push_str(&format!("{:02}", time.second)),
            'T' => {
                if use_12hr {
                    out.push_str(&format!("{hour12:02}:{:02}:{:02} {ampm}", time.minute, time.second));
                } else {
                    out.push_str(&format!("{:02}:{:02}:{:02}", time.hour, time.minute, time.second));
                }
            }
            'R' => {
                if use_12hr {
                    out.push_str(&format!("{hour12:02}:{:02}", time.minute));
                } else {
                    out.push_str(&format!("{:02}:{:02}", time.hour, time.minute));
                }
            }
            'p' => out.push_str(ampm),
            'P' => out.push_str(&ampm.to_ascii_lowercase()),
            'b' => out.push_str(MONTHS[(time.month - 1) as usize]),
            'B' => out.push_str(MONTHS_FULL[(time.month - 1) as usize]),
            'a' => out.push_str(WEEKDAYS[time.weekday]),
            'A' => out.push_str(WEEKDAYS_FULL[time.weekday]),
            'j' => out.push_str(&format!("{:03}", time.day_of_year)),
            's' => out.push_str(&time.unix_secs.to_string()),
            'F' => out.push_str(&format!("{:04}-{:02}-{:02}", time.year, time.month, time.day)),
            'D' => out.push_str(&format!("{:02}/{:02}/{:02}", time.month, time.day, time.year.rem_euclid(100))),
            other => {
                out.push('%');
                out.push(other);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::test_support::MockEnv;

    #[test]
    fn username_shows_when_root_ssh_or_show_always() {
        let palette = Palette::default();
        let mut env = MockEnv::new("/");
        env.set_env("user", "glenda");
        let config = StarshipConfig::from_toml(
            "[username]\nformat = \"[$user]($style)\"\nstyle_user = \"bold fg:#00ff00\"\nstyle_root = \"bold fg:#ff0000\"\n",
        )
        .unwrap();
        assert!(render_username(&config, &env, &PromptContext::default(), &palette).is_empty());
        env.set_env("SSH_CONNECTION", "1 2 3 4");
        assert_eq!(
            render_username(&config, &env, &PromptContext::default(), &palette),
            "\x1b[1;38;2;0;255;0mglenda\x1b[0m"
        );
        env.set_env("user", "root");
        assert_eq!(
            render_username(&config, &env, &PromptContext::default(), &palette),
            "\x1b[1;38;2;255;0;0mroot\x1b[0m"
        );
        let always = StarshipConfig::from_toml("[username]\nshow_always = true\nformat = \"$user\"\n").unwrap();
        env.set_env("user", "glenda");
        assert_eq!(render_username(&always, &env, &PromptContext::default(), &palette), "glenda");
        let disabled = StarshipConfig::from_toml("[username]\ndisabled = true\n").unwrap();
        assert!(render_username(&disabled, &env, &PromptContext::default(), &palette).is_empty());
    }

    #[test]
    fn hostname_honors_ssh_only_and_trim_at() {
        let palette = Palette::default();
        let mut env = MockEnv::new("/");
        env.set_env("sysname", "cpu1.lab.r9");
        let config = StarshipConfig::from_toml(
            "[hostname]\nformat = \"[$hostname]($style)\"\nstyle = \"dimmed fg:#00ff00\"\ntrim_at = \".\"\n",
        )
        .unwrap();
        assert!(render_hostname(&config, &env, &PromptContext::default(), &palette).is_empty());
        env.set_env("SSH_TTY", "/dev/cons");
        assert_eq!(
            render_hostname(&config, &env, &PromptContext::default(), &palette),
            "\x1b[2;38;2;0;255;0mcpu1\x1b[0m"
        );
        let all = StarshipConfig::from_toml("[hostname]\nssh_only = false\nformat = \"$hostname\"\ntrim_at = \"\"\n").unwrap();
        assert_eq!(render_hostname(&all, &env, &PromptContext::default(), &palette), "cpu1.lab.r9");
        let disabled = StarshipConfig::from_toml("[hostname]\ndisabled = true\n").unwrap();
        assert!(render_hostname(&disabled, &env, &PromptContext::default(), &palette).is_empty());
    }

    #[test]
    fn cmd_duration_threshold_and_formats() {
        let palette = Palette::default();
        let env = MockEnv::new("/");
        let config = StarshipConfig::from_toml(
            "[cmd_duration]\nmin_time = 1000\nformat = \"[$duration]($style)\"\nstyle = \"bold fg:#ffff00\"\n",
        )
        .unwrap();
        let short = PromptContext { duration_ms: 999, ..PromptContext::default() };
        assert!(render_cmd_duration(&config, &env, &short, &palette).is_empty());
        let long = PromptContext { duration_ms: 1500, ..PromptContext::default() };
        assert_eq!(
            render_cmd_duration(&config, &env, &long, &palette),
            "\x1b[1;38;2;255;255;0m1s\x1b[0m"
        );
        assert_eq!(format_duration(65_000, false), "1m 5s");
        assert_eq!(format_duration(3_600_000, false), "1h");
        assert_eq!(format_duration(450, true), "450ms");
        assert_eq!(format_duration(450, false), "0s");
        let disabled = StarshipConfig::from_toml("[cmd_duration]\ndisabled = true\n").unwrap();
        assert!(render_cmd_duration(&disabled, &env, &long, &palette).is_empty());
    }

    #[test]
    fn status_renders_failures_and_map_symbol() {
        let palette = Palette::default();
        let env = MockEnv::new("/");
        let config = StarshipConfig::from_toml(
            "[status]\nformat = \"$symbol$status\"\nsymbol = \"E\"\nstyle = \"bold red\"\n[status.map_symbol]\n\"127\" = \"NF\"\n",
        )
        .unwrap();
        let ok = PromptContext { status: 0, ..PromptContext::default() };
        assert!(render_status(&config, &env, &ok, &palette).is_empty());
        let failure = PromptContext { status: 2, ..PromptContext::default() };
        assert_eq!(render_status(&config, &env, &failure, &palette), "E2");
        let not_found = PromptContext { status: 127, ..PromptContext::default() };
        assert_eq!(render_status(&config, &env, &not_found, &palette), "NF127");
        let disabled = StarshipConfig::from_toml("[status]\ndisabled = true\n").unwrap();
        assert!(render_status(&disabled, &env, &failure, &palette).is_empty());
    }

    #[test]
    fn time_formats_utc_and_12_hour() {
        assert_eq!(format_time(0, "%Y-%m-%d %H:%M:%S", false), "1970-01-01 00:00:00");
        assert_eq!(format_time(0, "%a %b %e %j", false), "Thu Jan  1 001");
        assert_eq!(format_time(47_100, "%I:%M %p", false), "01:05 PM");
        assert_eq!(format_time(47_100, "%T", true), "01:05:00 PM");
        assert_eq!(format_time(47_100, "%H:%M", true), "01:05");

        let palette = Palette::default();
        let mut env = MockEnv::new("/");
        env.now = 47_100;
        let config = StarshipConfig::from_toml(
            "[time]\ndisabled = false\ntime_format = \"%H:%M\"\nformat = \"$time\"\n",
        )
        .unwrap();
        assert_eq!(render_time(&config, &env, &PromptContext::default(), &palette), "13:05");
        let default_disabled = StarshipConfig::from_toml("[time]\n").unwrap();
        assert!(render_time(&default_disabled, &env, &PromptContext::default(), &palette).is_empty());
        let disabled = StarshipConfig::from_toml("[time]\ndisabled = true\n").unwrap();
        assert!(render_time(&disabled, &env, &PromptContext::default(), &palette).is_empty());
    }

    #[test]
    fn jobs_threshold_and_disabled() {
        let palette = Palette::default();
        let env = MockEnv::new("/");
        let config = StarshipConfig::from_toml(
            "[jobs]\nthreshold = 2\nsymbol = \"&\"\nformat = \"$symbol$number\"\n",
        )
        .unwrap();
        let one = PromptContext { jobs: 1, ..PromptContext::default() };
        assert!(render_jobs(&config, &env, &one, &palette).is_empty());
        let two = PromptContext { jobs: 2, ..PromptContext::default() };
        assert_eq!(render_jobs(&config, &env, &two, &palette), "&2");
        let disabled = StarshipConfig::from_toml("[jobs]\ndisabled = true\n").unwrap();
        assert!(render_jobs(&disabled, &env, &two, &palette).is_empty());
    }
}
