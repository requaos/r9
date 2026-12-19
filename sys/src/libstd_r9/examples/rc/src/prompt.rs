//! `fn prompt` and ANSI-aware prompt width math.
//!
//! Before every primary interactive prompt, `startup::interactive` runs the
//! shell function `prompt` when it exists.  The function sees `$status`
//! (restored afterwards) and `$r9_cmd_ms`, the previous command's elapsed
//! wall time in milliseconds, and may change `$prompt` for the next print.
//!
//! [`visible_width_last_line`] measures the printable width of a prompt's
//! last line, skipping CSI (`ESC [ ... final`) and OSC (`ESC ] ... BEL` or
//! `ESC \`) sequences and counting UTF-8 runes.  The width table is a small
//! `wcwidth` subset: C0/C1 controls, zero-width joiners and combining marks
//! are 0, East Asian wide/fullwidth and emoji ranges are 2, and everything
//! else (including private-use Nerd Font glyphs) is 1.

use std::time::{Duration, Instant};

use crate::interp::Interp;
use crate::sys::Sys;
use crate::word::Vars;

/// The variable holding the previous command's duration in milliseconds.
pub const CMD_MS_VAR: &[u8] = b"r9_cmd_ms";

/// A monotonic millisecond clock, injectable so tests are deterministic.
pub trait Clock {
    /// Monotonic milliseconds.
    fn now_ms(&mut self) -> u64;
}

/// The host/r9 monotonic clock over `std::time::Instant`.
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// A clock starting at zero now.
    pub fn new() -> Self {
        Self { origin: Instant::now() }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&mut self) -> u64 {
        let elapsed: Duration = self.origin.elapsed();
        u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
    }
}

/// Whether the shell function `prompt` is defined.
pub fn has_prompt_function<S: Sys, V: Vars>(interp: &Interp<'_, S, V>) -> bool {
    interp.vars().function(b"prompt").is_some()
}

/// Run `fn prompt` when defined, with `$r9_cmd_ms = elapsed_ms`, preserving
/// `$status` across the call.  Returns whether a `prompt` function ran.
pub fn invoke_prompt_function<S: Sys, V: Vars>(
    interp: &mut Interp<'_, S, V>,
    elapsed_ms: u64,
) -> bool {
    if !has_prompt_function(interp) {
        return false;
    }
    let saved_status = interp.vars().get(b"status");
    interp.vars_mut().set(CMD_MS_VAR, vec![elapsed_ms.to_string().into_bytes()]);
    let _ = interp.call_named_function(b"prompt", Vec::new());
    interp.vars_mut().set(b"status", saved_status);
    true
}

/// Printable width of `bytes` after the last `\n`, skipping CSI/OSC escape
/// sequences and counting UTF-8 scalar widths by [`char_width`].
pub fn visible_width_last_line(bytes: &[u8]) -> usize {
    let mut width = 0usize;
    let mut at = 0usize;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte == b'\n' {
            width = 0;
            at += 1;
            continue;
        }
        if byte == 0x1b {
            if let Some(next) = skip_escape(bytes, at) {
                at = next;
            } else {
                at += 1;
            }
            continue;
        }
        if byte < 0x80 {
            width += char_width(byte as char);
            at += 1;
            continue;
        }
        let len = utf8_len(byte);
        if at + len <= bytes.len()
            && let Ok(text) = std::str::from_utf8(&bytes[at..at + len])
            && let Some(c) = text.chars().next()
        {
            width += char_width(c);
            at += len;
        } else {
            at += 1;
        }
    }
    width
}

/// Printable width of one scalar: 0 for controls and combining marks, 2
/// for East Asian wide/fullwidth and emoji ranges, 1 otherwise.
pub fn char_width(c: char) -> usize {
    let value = c as u32;
    if value < 0x20 || (0x7f..=0x9f).contains(&value) {
        return 0;
    }
    if is_zero_width(value) {
        return 0;
    }
    if is_wide(value) {
        return 2;
    }
    1
}

fn is_zero_width(value: u32) -> bool {
    matches!(
        value,
        0x0300..=0x036f
            | 0x0483..=0x0489
            | 0x0591..=0x05bd
            | 0x05bf
            | 0x05c1..=0x05c2
            | 0x05c4..=0x05c5
            | 0x05c7
            | 0x0610..=0x061a
            | 0x064b..=0x065f
            | 0x0670
            | 0x06d6..=0x06dc
            | 0x06df..=0x06e4
            | 0x06e7..=0x06e8
            | 0x06ea..=0x06ed
            | 0x0711
            | 0x0730..=0x074a
            | 0x07a6..=0x07b0
            | 0x07eb..=0x07f3
            | 0x0816..=0x082d
            | 0x0859..=0x085b
            | 0x08d3..=0x0902
            | 0x1ab0..=0x1aff
            | 0x1dc0..=0x1dff
            | 0x200b..=0x200f
            | 0x202a..=0x202e
            | 0x2060..=0x206f
            | 0x20d0..=0x20ff
            | 0xfe00..=0xfe0f
            | 0xfe20..=0xfe2f
            | 0xfeff
            | 0xe0100..=0xe01ef
    )
}

fn is_wide(value: u32) -> bool {
    matches!(
        value,
        0x1100..=0x115f
            | 0x2329..=0x232a
            | 0x2e80..=0x303e
            | 0x3041..=0x33ff
            | 0x3400..=0x4dbf
            | 0x4e00..=0x9fff
            | 0xa000..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe10..=0xfe19
            | 0xfe30..=0xfe6f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
            | 0x1b000..=0x1b2ff
            | 0x1f300..=0x1faff
            | 0x20000..=0x3fffd
    )
}

fn utf8_len(lead: u8) -> usize {
    match lead {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    }
}

/// The byte after the escape sequence at `at`, or `None` when `at` is a
/// bare ESC.
fn skip_escape(bytes: &[u8], at: usize) -> Option<usize> {
    let next = *bytes.get(at + 1)?;
    match next {
        b'[' => {
            let mut j = at + 2;
            while j < bytes.len() && (0x20..=0x3f).contains(&bytes[j]) {
                j += 1;
            }
            if j < bytes.len() && (0x40..=0x7e).contains(&bytes[j]) {
                j += 1;
            }
            Some(j)
        }
        b']' => {
            let mut j = at + 2;
            while j < bytes.len() {
                if bytes[j] == 0x07 {
                    return Some(j + 1);
                }
                if bytes[j] == 0x1b && bytes.get(j + 1) == Some(&b'\\') {
                    return Some(j + 2);
                }
                j += 1;
            }
            Some(bytes.len())
        }
        b'(' | b')' | b'#' => Some((at + 3).min(bytes.len())),
        _ => Some((at + 2).min(bytes.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{parse, session};
    use crate::interp::Flags;
    use crate::word::{Env, Vars};

    struct StepClock {
        step: u64,
        now: u64,
    }

    impl Clock for StepClock {
        fn now_ms(&mut self) -> u64 {
            let value = self.now;
            self.now += self.step;
            value
        }
    }

    #[test]
    fn width_of_plain_ascii_is_its_length() {
        assert_eq!(visible_width_last_line(b"r9> "), 4);
        assert_eq!(visible_width_last_line(b""), 0);
        assert_eq!(visible_width_last_line(b"echo hi"), 7);
    }

    #[test]
    fn width_strips_csi_color_sequences() {
        assert_eq!(visible_width_last_line(b"\x1b[31mr9\x1b[0m> "), 4);
        assert_eq!(visible_width_last_line(b"\x1b[38;2;1;2;3m>>\x1b[m "), 3);
        assert_eq!(visible_width_last_line(b"\x1b[1;4;7mhi\x1b[0m"), 2);
    }

    #[test]
    fn width_strips_osc_bel_and_st_sequences() {
        assert_eq!(visible_width_last_line(b"\x1b]0;title\x07r9> "), 4);
        assert_eq!(visible_width_last_line(b"\x1b]2;title\x1b\\r9> "), 4);
        assert_eq!(visible_width_last_line(b"\x1b]0;unterminated"), 0);
    }

    #[test]
    fn width_uses_only_the_last_line() {
        assert_eq!(visible_width_last_line(b"first line\nr9> "), 4);
        assert_eq!(visible_width_last_line(b"first\nsecond\n"), 0);
        assert_eq!(visible_width_last_line(b"\x1b[31mone\x1b[0m\ntwo"), 3);
    }

    #[test]
    fn width_counts_utf8_scalars() {
        assert_eq!(visible_width_last_line("é> ".as_bytes()), 3);
        assert_eq!(visible_width_last_line("❯ ".as_bytes()), 2);
        assert_eq!(visible_width_last_line("\u{e0b0} git".as_bytes()), 5, "PUA glyph is one cell");
    }

    #[test]
    fn width_handles_wide_and_combining_characters() {
        assert_eq!(visible_width_last_line("日本> ".as_bytes()), 6);
        assert_eq_combining();
    }

    fn assert_eq_combining() {
        assert_eq!(visible_width_last_line("e\u{0301}> ".as_bytes()), 3);
        assert_eq!(visible_width_last_line("a\u{200d}b".as_bytes()), 2);
        assert_eq!(visible_width_last_line("😀".as_bytes()), 2);
    }

    #[test]
    fn width_counts_controls_as_zero_and_skips_malformed_bytes() {
        assert_eq!(visible_width_last_line(b"a\tb\x01c"), 3);
        assert_eq!(visible_width_last_line(b"ab\xffcd"), 4);
    }

    #[test]
    fn char_width_documents_its_table() {
        assert_eq!(char_width('a'), 1);
        assert_eq!(char_width('\n'), 0);
        assert_eq!(char_width('\u{0301}'), 0);
        assert_eq!(char_width('漢'), 2);
        assert_eq!(char_width('\u{ff21}'), 2);
        assert_eq!(char_width('\u{e0a0}'), 1);
    }

    #[test]
    fn clock_advances_by_its_step() {
        let mut clock = StepClock { step: 7, now: 10 };
        assert_eq!(clock.now_ms(), 10);
        assert_eq!(clock.now_ms(), 17);
        let mut system = SystemClock::new();
        let first = system.now_ms();
        let second = system.now_ms();
        assert!(second >= first);
    }

    #[test]
    fn invoke_prompt_sets_cmd_ms_and_restores_status() {
        let (ran, _log, store) = session(
            Flags::default(),
            |_log, store| {
                store.set(b"status", vec![b"keep".to_vec()]);
                let lines = parse("status=clobbered; seen=$r9_cmd_ms; prompt='hook> '");
                store.define_function(b"prompt", Some(crate::ast::Ast::Brace(lines[0].clone())));
            },
            |interp| {
                let ran = invoke_prompt_function(interp, 42);
                (ran, interp.vars().get(b"status"))
            },
        );
        assert!(ran.0);
        assert_eq!(ran.1, vec![b"keep".to_vec()]);
        assert_eq!(store.get(b"status"), vec![b"keep".to_vec()]);
        assert_eq!(store.get(b"seen"), vec![b"42".to_vec()]);
        assert_eq!(store.get(b"prompt"), vec![b"hook> ".to_vec()]);
        assert_eq!(store.get(b"r9_cmd_ms"), vec![b"42".to_vec()]);
    }

    #[test]
    fn invoke_prompt_without_function_is_a_noop() {
        let (ran, _log, store) = session(
            Flags::default(),
            |_log, store| {
                store.set(b"status", vec![b"keep".to_vec()]);
            },
            |interp| invoke_prompt_function(interp, 42),
        );
        assert!(!ran);
        assert_eq!(store.get(b"status"), vec![b"keep".to_vec()]);
        assert!(store.get(b"r9_cmd_ms").is_empty());
    }

    #[test]
    fn prompt_function_errors_do_not_corrupt_status() {
        let (ran, log, store) = session(
            Flags::default(),
            |_log, store| {
                store.set(b"status", vec![b"keep".to_vec()]);
                let lines = parse("status=broken; no_such_function_xyz");
                store.define_function(b"prompt", Some(crate::ast::Ast::Brace(lines[0].clone())));
            },
            |interp| invoke_prompt_function(interp, 5),
        );
        assert!(ran);
        assert_eq!(store.get(b"status"), vec![b"keep".to_vec()]);
        assert!(!log.borrow().forks.is_empty(), "the missing command still forked");
    }

    #[test]
    fn prompt_function_run_flow_stop_is_ignored() {
        let (ran, _log, store) = session(
            Flags::default(),
            |_log, store| {
                store.set(b"status", vec![b"keep".to_vec()]);
                let lines = parse("~ x y");
                store.define_function(b"prompt", Some(lines[0][0].clone()));
            },
            |interp| invoke_prompt_function(interp, 0),
        );
        assert!(ran);
        assert_eq!(store.get(b"status"), vec![b"keep".to_vec()]);
    }
}
