//! `test` — evaluate an expression (`test(1)`), a port of Harvey's
//! `test.c`: POSIX's operators and Plan 9's `-A`, `-L`, `-T`, `-older`
//! (a file older than a duration such as `7d`, or than an absolute time)
//! and `-t` (a descriptor that is the console).

use std::io::Write;

const DMAPPEND: u32 = 0x4000_0000;
const DMEXCL: u32 = 0x2000_0000;
const DMTMP: u32 = 0x0400_0000;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut arguments = args;
    if arguments.last().is_some_and(|argument| argument == "]") {
        arguments = &arguments[..arguments.len() - 1];
    }
    if arguments.is_empty() {
        return 1;
    }
    let mut test = Test { arguments, at: 0, now: crate::text::now() };
    match test.or() {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(message) => {
            let _ = writeln!(err, "test: {message}");
            2
        }
    }
}

struct Test<'a> {
    arguments: &'a [String],
    at: usize,
    now: i64,
}

impl Test<'_> {
    /// test.c's `nxtarg`: past the end, `None` when that may be so,
    /// otherwise "argument expected".  Either way the cursor moves on.
    fn next(&mut self, may_end: bool) -> Result<Option<String>, String> {
        let argument = self.arguments.get(self.at).cloned();
        if argument.is_none() && !may_end {
            return Err("argument expected".into());
        }
        self.at += 1;
        Ok(argument)
    }

    fn operand(&mut self) -> Result<String, String> {
        Ok(self.next(false)?.expect("present"))
    }

    fn or(&mut self) -> Result<bool, String> {
        let left = self.and()?;
        if self.next(true)?.as_deref() == Some("-o") {
            // test.c short-circuits and so leaves `( a -o b )` unread; both sides are read here.
            let right = self.or()?;
            return Ok(left || right);
        }
        self.at -= 1;
        Ok(left)
    }

    fn and(&mut self) -> Result<bool, String> {
        let left = self.not()?;
        if self.next(true)?.as_deref() == Some("-a") {
            let right = self.and()?;
            return Ok(left && right);
        }
        self.at -= 1;
        Ok(left)
    }

    fn not(&mut self) -> Result<bool, String> {
        if self.next(false)?.as_deref() == Some("!") {
            return Ok(!self.not()?);
        }
        self.at -= 1;
        self.primary()
    }

    fn primary(&mut self) -> Result<bool, String> {
        let token = self.operand()?;
        match token.as_str() {
            "(" => {
                let value = self.or()?;
                if self.next(false)?.as_deref() != Some(")") {
                    return Err(") expected".into());
                }
                return Ok(value);
            }
            "-A" => return Ok(has_mode(&self.operand()?, DMAPPEND)),
            "-L" => return Ok(has_mode(&self.operand()?, DMEXCL)),
            "-T" => return Ok(has_mode(&self.operand()?, DMTMP)),
            "-f" => return Ok(stat(&self.operand()?).is_some_and(|file| !file.is_dir())),
            "-d" => return Ok(stat(&self.operand()?).is_some_and(|file| file.is_dir())),
            "-r" => return Ok(access(&self.operand()?, 4)),
            "-w" => return Ok(access(&self.operand()?, 2)),
            "-x" => return Ok(access(&self.operand()?, 1)),
            "-e" => return Ok(access(&self.operand()?, 0)),
            "-c" | "-b" | "-u" | "-g" => {
                // test.c answers these false without reading an operand.
                return Ok(false);
            }
            "-s" => return Ok(stat(&self.operand()?).is_some_and(|file| file.length > 0)),
            "-t" => {
                if self.at >= self.arguments.len() {
                    return Ok(is_console(1));
                }
                return match c_int(&self.arguments[self.at]) {
                    Some(fd) => {
                        self.at += 1;
                        Ok(is_console(fd))
                    }
                    None => Err("not a valid file descriptor number ".into()),
                };
            }
            "-n" => return Ok(!self.operand()?.is_empty()),
            "-z" => return Ok(self.operand()?.is_empty()),
            _ => {}
        }
        let Some(operator) = self.next(true)? else {
            return Ok(!token.is_empty());
        };
        match operator.as_str() {
            "=" => return Ok(self.operand()? == token),
            "!=" => return Ok(self.operand()? != token),
            "-older" => return older(&token, &self.operand()?, self.now),
            "-ot" => {
                let right = self.operand()?;
                return Ok(mtimes(&token, &right).is_some_and(|(left, right)| left < right));
            }
            "-nt" => {
                let right = self.operand()?;
                return Ok(mtimes(&token, &right).is_some_and(|(left, right)| left > right));
            }
            _ => {}
        }
        let Some(left) = c_int(&token) else {
            return Err(format!("unexpected operator/operand: {operator}"));
        };
        if let Some(right) = self.arguments.get(self.at).and_then(|text| c_int(text)) {
            self.at += 1;
            match operator.as_str() {
                "-eq" => return Ok(left == right),
                "-ne" => return Ok(left != right),
                "-gt" => return Ok(left > right),
                "-lt" => return Ok(left < right),
                "-ge" => return Ok(left >= right),
                "-le" => return Ok(left <= right),
                _ => {}
            }
        }
        Err(format!("unknown operator {operator}"))
    }
}

fn stat(path: &str) -> Option<crate::text::Stat> {
    std::fs::metadata(path).ok().map(|metadata| crate::text::stat_of(&metadata))
}

fn has_mode(path: &str, bits: u32) -> bool {
    stat(path).is_some_and(|file| file.mode & bits != 0)
}

/// `access(2)` by trying it: an open for reading or writing (a
/// directory's mode bits instead), the execute bits for `-x`.
fn access(path: &str, mode: u32) -> bool {
    let Some(file) = stat(path) else {
        return false;
    };
    match mode {
        0 => true,
        1 => file.mode & 0o111 != 0,
        4 if file.is_dir() => file.mode & 0o444 != 0,
        2 if file.is_dir() => file.mode & 0o222 != 0,
        4 => std::fs::File::open(path).is_ok(),
        _ => std::fs::OpenOptions::new().write(true).open(path).is_ok(),
    }
}

fn mtimes(left: &str, right: &str) -> Option<(u64, u64)> {
    Some((stat(left)?.mtime, stat(right)?.mtime))
}

/// test.c's `isolder`: `file -older t` where `t` is a duration (`1d12h`,
/// `30m`; y, M, d, h, m, s) back from now, or a bare number of seconds
/// since the epoch.
fn older(file: &str, time: &str, now: i64) -> Result<bool, String> {
    let Some(file) = stat(file) else {
        return Ok(false);
    };
    let mut total: u64 = 0;
    let mut relative = false;
    let mut rest = time;
    while !rest.is_empty() {
        let digits = rest.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(rest.len());
        let mut amount: u64 = rest[..digits].parse().unwrap_or(0);
        rest = &rest[digits..];
        let Some(unit) = rest.chars().next() else {
            total = amount;
            break;
        };
        let scale: &[u64] = match unit {
            'y' => &[12, 30, 24, 60, 60],
            'M' => &[30, 24, 60, 60],
            'd' => &[24, 60, 60],
            'h' => &[60, 60],
            'm' => &[60],
            's' => &[],
            _ => return Err(format!("bad time syntax, {time}")),
        };
        for factor in scale {
            amount = amount.saturating_mul(*factor);
        }
        total = total.saturating_add(amount);
        rest = &rest[1..];
        relative = true;
    }
    let limit = if relative { (now.max(0) as u64).saturating_sub(total) } else { total };
    Ok(file.mtime < limit)
}

/// `strtol(s, &e, 0)` that must use the whole string; an empty one is 0.
fn c_int(text: &str) -> Option<i64> {
    let trimmed = text.trim_start();
    let (negative, digits) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    if digits.is_empty() {
        return if trimmed.is_empty() { Some(0) } else { None };
    }
    let value = if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()?
    } else if digits.len() > 1 && digits.starts_with('0') {
        i64::from_str_radix(&digits[1..], 8).ok()?
    } else {
        digits.parse().ok()?
    };
    Some(if negative { -value } else { value })
}

/// test.c's `isatty`: whether descriptor `fd` is the console, which the
/// std answers for the standard three; any other is not.
fn is_console(fd: i64) -> bool {
    use std::io::IsTerminal;
    match fd {
        0 => std::io::stdin().is_terminal(),
        1 => std::io::stdout().is_terminal(),
        2 => std::io::stderr().is_terminal(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test(parts: &[&str]) -> i32 {
        let args: Vec<String> = parts.iter().map(|part| part.to_string()).collect();
        run(&args, &mut Vec::new())
    }

    #[test]
    fn strings_numbers_and_files() {
        assert_eq!(test(&["hello"]), 0);
        assert_eq!(test(&[""]), 1);
        assert_eq!(test(&["a", "=", "a"]), 0);
        assert_eq!(test(&["a", "!=", "b"]), 0);
        assert_eq!(test(&["3", "-gt", "2"]), 0);
        assert_eq!(test(&["3", "-lt", "2"]), 1);
        assert_eq!(test(&["0x10", "-eq", "16"]), 0, "strtol base 0");
        assert_eq!(test(&["", "-eq", "0"]), 0);
        let dir = crate::text::scratch("test");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(test(&["-f", path]), 0);
        assert_eq!(test(&["-d", path]), 1);
        assert_eq!(test(&["-s", path]), 0);
        assert_eq!(test(&["-r", path]), 0);
        assert_eq!(test(&["-e", path, "-a", "-f", path]), 0);
        assert_eq!(test(&["!", "-e", path]), 1);
        assert_eq!(test(&["(", "-e", path, "-o", "-d", path, ")"]), 0);
        assert_eq!(test(&["-c", path]), 1, "test.c's -c is false");
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn older_takes_a_duration_and_ot_nt_compare_files() {
        let dir = crate::text::scratch("test-older");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_str().unwrap();
        let mtime = stat(path).unwrap().mtime as i64;
        assert_eq!(older(path, "1h", mtime + 7200), Ok(true));
        assert_eq!(older(path, "1h", mtime + 60), Ok(false));
        assert_eq!(older(path, "1d2h", mtime + 26 * 3600 + 1), Ok(true));
        assert_eq!(older(path, &format!("{}", mtime + 1), 0), Ok(true), "a bare number is a time");
        assert!(older(path, "3q", 0).is_err());
        assert_eq!(test(&[path, "-older", "1000d"]), 1);
        assert_eq!(test(&["/no/such", "-older", "1s"]), 1);
        assert_eq!(test(&[path, "-ot", "/no/such"]), 1, "a missing file is false, not bad syntax");
        assert_eq!(test(&[path, "-nt", path]), 1);
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn t_asks_about_a_descriptor() {
        assert_eq!(test(&["-t", "7"]), 1);
        assert_eq!(test(&["-t", "x"]), 2);
        assert_eq!(test(&["-t"]), if is_console(1) { 0 } else { 1 });
    }

    #[test]
    fn syntax_and_the_bracket_close() {
        assert_eq!(test(&["-f"]), 2);
        assert_eq!(test(&["(", "a"]), 2);
        assert_eq!(test(&["a", "=", "a", "]"]), 0);
        assert_eq!(test(&["a", "-zz", "b"]), 2);
    }
}
