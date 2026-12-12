//! `aux/clog`: prefix console lines with the time and append them to a log.

use std::io::{self, BufRead, Write};

use crate::util::format_ctime;

/// Copy every line from `console` to `log`, prefixing it with the local
/// time.  A final partial line is kept.
pub fn collect<R: BufRead, W: Write, F: FnMut() -> i64>(
    mut console: R,
    log: &mut W,
    mut now: F,
) -> io::Result<usize> {
    let mut count = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = console.read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(count);
        }
        while line.last().is_some_and(|&byte| byte == b'\n' || byte == b'\r') {
            line.pop();
        }
        writeln!(log, "{}: {}", format_ctime(now()), String::from_utf8_lossy(&line))?;
        log.flush()?;
        count += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn lines_are_timestamped() {
        let input = Cursor::new(b"first\nsecond\r\npartial".to_vec());
        let mut out = Vec::new();
        let count = collect(input, &mut out, || 0).unwrap();
        assert_eq!(count, 3);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(
            text,
            "Thu Jan  1 00:00:00 1970: first\nThu Jan  1 00:00:00 1970: second\nThu Jan  1 00:00:00 1970: partial\n"
        );
    }

    #[test]
    fn empty_input_writes_nothing() {
        let mut out = Vec::new();
        assert_eq!(collect(Cursor::new(Vec::new()), &mut out, || 1).unwrap(), 0);
        assert!(out.is_empty());
    }
}
