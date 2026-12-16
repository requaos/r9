//! The clone ctl line, `reverse-aead msize=<M> [cmd=<C>] [dir=<D>]`: the
//! sealed channel's carriage of Harvey cpu's `!cmd` and working-directory
//! strings (cmd/cpu.c `writestr(data, cmd, "command")`, `writestr(data, dat,
//! "dir")`).  Words are libc `tokenize` words, so a command with blanks
//! travels quoted.

#![forbid(unsafe_code)]

use r9_cmdlib::{quote, tokenize};

/// Harvey cpu.c's `MaxStr`: the longest command or directory string.
pub const MAX_STR: usize = 128;
/// The smallest and largest reverse msize a session takes.
pub const MSIZE_RANGE: core::ops::RangeInclusive<u32> = 16_384..=1_048_576;

/// What the dialer asks the session to run, and where.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionSpec {
    pub msize: u32,
    /// `None` is Harvey's `rc -li`: no `-c`.
    pub cmd: Option<String>,
    /// `None` is Harvey's `NO`: the dialer had no working directory.
    pub dir: Option<String>,
}

fn check_str(what: &str, s: &str) -> Result<(), String> {
    if s.is_empty() || s.len() > MAX_STR {
        return Err(format!("bad {what}"));
    }
    if s.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(format!("bad {what}"));
    }
    Ok(())
}

impl SessionSpec {
    /// Parse a ctl line; `default_msize` stands when it names none.
    pub fn parse(line: &str, default_msize: u32) -> Result<SessionSpec, String> {
        let words = tokenize(line.trim_end_matches(['\n', '\r']))
            .map_err(|_| "unterminated quote".to_string())?;
        let mut words = words.into_iter();
        if words.next().as_deref() != Some("reverse-aead") {
            return Err("expected reverse-aead ctl".to_string());
        }
        let mut spec = SessionSpec { msize: default_msize, cmd: None, dir: None };
        for word in words {
            if let Some(value) = word.strip_prefix("msize=") {
                spec.msize = value.parse().map_err(|_| "bad msize".to_string())?;
            } else if let Some(value) = word.strip_prefix("cmd=") {
                check_str("cmd", value)?;
                spec.cmd = Some(value.to_string());
            } else if let Some(value) = word.strip_prefix("dir=") {
                check_str("dir", value)?;
                if !value.starts_with('/') {
                    return Err("bad dir".to_string());
                }
                spec.dir = Some(value.to_string());
            } else {
                return Err("unknown ctl option".to_string());
            }
        }
        if !MSIZE_RANGE.contains(&spec.msize) {
            return Err("msize out of range".to_string());
        }
        Ok(spec)
    }

    /// The ctl line for this spec, newline-terminated.
    pub fn to_ctl(&self) -> Result<String, String> {
        let mut line = format!("reverse-aead msize={}", self.msize);
        if let Some(cmd) = &self.cmd {
            check_str("cmd", cmd)?;
            line.push(' ');
            line.push_str(&quote(&format!("cmd={cmd}")));
        }
        if let Some(dir) = &self.dir {
            check_str("dir", dir)?;
            line.push(' ');
            line.push_str(&quote(&format!("dir={dir}")));
        }
        line.push('\n');
        Ok(line)
    }
}

/// How the session's shell is started: Harvey's `rc -lc cmd` or `rc -li`.
/// A command longer than the exec argument bound is staged to a file that
/// `rc -l` reads, as the daemon design stages long commands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShellLaunch {
    pub argv: Vec<String>,
    /// `(path, text)` to write, mode 0700, before the exec.
    pub staged: Option<(String, String)>,
}

/// The shell for `cmd` in session `sid`.
pub fn shell_launch(sid: u32, cmd: Option<&str>) -> ShellLaunch {
    let rc = "/bin/rc".to_string();
    match cmd {
        None => ShellLaunch { argv: vec![rc, "-li".into()], staged: None },
        Some(cmd) if cmd.len() <= crate::namespace_spawn::EXEC_ARG_LIMIT => {
            ShellLaunch { argv: vec![rc, "-lc".into(), cmd.to_string()], staged: None }
        }
        Some(cmd) => {
            let path = format!("/tmp/cpusrv/job_{sid}.rc");
            ShellLaunch {
                argv: vec![rc, "-l".into(), path.clone()],
                staged: Some((path, format!("{cmd}\n"))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r9terms_bare_line_still_parses() {
        let spec = SessionSpec::parse("reverse-aead msize=65536 cmd=rio\n", 1).unwrap();
        assert_eq!(spec, SessionSpec { msize: 65_536, cmd: Some("rio".into()), dir: None });
    }

    #[test]
    fn quoted_commands_and_dirs_round_trip() {
        let spec = SessionSpec {
            msize: 32_768,
            cmd: Some(" ls -l /mnt/term/dev; echo 'it''s'".into()),
            dir: Some("/usr/glenda/my dir".into()),
        };
        let line = spec.to_ctl().unwrap();
        assert!(line.ends_with('\n'));
        assert_eq!(SessionSpec::parse(&line, 1).unwrap(), spec);
        let bare = SessionSpec { msize: 16_384, cmd: None, dir: None };
        assert_eq!(bare.to_ctl().unwrap(), "reverse-aead msize=16384\n");
        assert_eq!(SessionSpec::parse(&bare.to_ctl().unwrap(), 1).unwrap(), bare);
    }

    #[test]
    fn bad_lines_are_refused() {
        let bad = [
            ("no\n", "expected reverse-aead ctl"),
            ("reverse-aead msize=100\n", "msize out of range"),
            ("reverse-aead unknown=1\n", "unknown ctl option"),
            ("reverse-aead msize=65536 dir=relative\n", "bad dir"),
            ("reverse-aead msize=65536 'cmd=a\rb'\n", "bad cmd"),
            ("reverse-aead msize=65536 'cmd=\n", "unterminated quote"),
        ];
        for (line, want) in bad {
            assert_eq!(SessionSpec::parse(line, 65_536), Err(want.to_string()), "{line:?}");
        }
        let long = format!("reverse-aead cmd={}", "x".repeat(MAX_STR + 1));
        assert_eq!(SessionSpec::parse(&long, 65_536), Err("bad cmd".to_string()));
    }

    #[test]
    fn the_shell_is_harveys_rc() {
        assert_eq!(shell_launch(1, None).argv, ["/bin/rc", "-li"]);
        let short = shell_launch(1, Some("echo hi"));
        assert_eq!(short.argv, ["/bin/rc", "-lc", "echo hi"]);
        assert!(short.staged.is_none());
        let cmd = "x".repeat(100);
        let long = shell_launch(7, Some(&cmd));
        assert_eq!(long.argv, ["/bin/rc", "-l", "/tmp/cpusrv/job_7.rc"]);
        assert_eq!(long.staged, Some(("/tmp/cpusrv/job_7.rc".into(), format!("{cmd}\n"))));
    }
}
