//! The per-window `rio` wheel step published as `/dev/scroll`.
//!
//! `/dev/mouse` carries one pulse per detent; this value says how many
//! lines a client should move for each.  Outside `rio` the file is absent
//! and clients keep their own [`ScrollLines::STANDALONE`] fallback.

use std::io;
use std::path::Path;

/// The conventional path inside a `rio` window.
pub const DEV_SCROLL: &str = "/dev/scroll";

/// Lines per wheel detent.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ScrollLines {
    Lines(u64),
    Page,
}

impl ScrollLines {
    /// The classic three-line step used when no `rio` value exists.
    pub const STANDALONE: Self = Self::Lines(3);

    /// Lines for one detent; page is `max(1, viewport_rows - 1)`.
    pub fn lines_for(self, viewport_rows: u64) -> u64 {
        match self {
            Self::Lines(n) => n.max(1),
            Self::Page => viewport_rows.saturating_sub(1).max(1),
        }
    }
}

/// Parse `N\n` (positive, at most `i64::MAX`) or `page\n`.
pub fn parse_scroll(bytes: &[u8]) -> Option<ScrollLines> {
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text == "page" {
        return Some(ScrollLines::Page);
    }
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: i64 = text.parse().ok()?;
    (n > 0).then_some(ScrollLines::Lines(n as u64))
}

/// Read a `scroll` file; `Ok(None)` when it holds no valid value.
pub fn read_scroll(path: impl AsRef<Path>) -> io::Result<Option<ScrollLines>> {
    Ok(parse_scroll(&std::fs::read(path)?))
}

/// `/dev/scroll` when readable and valid, else the standalone fallback.
pub fn current_scroll_lines() -> ScrollLines {
    read_scroll(DEV_SCROLL).ok().flatten().unwrap_or(ScrollLines::STANDALONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lines_and_page() {
        assert_eq!(parse_scroll(b"1\n"), Some(ScrollLines::Lines(1)));
        assert_eq!(parse_scroll(b"5"), Some(ScrollLines::Lines(5)));
        assert_eq!(parse_scroll(b"page\n"), Some(ScrollLines::Page));
        let max = format!("{}\n", i64::MAX);
        assert_eq!(parse_scroll(max.as_bytes()), Some(ScrollLines::Lines(i64::MAX as u64)));
    }

    #[test]
    fn rejects_malformed_values() {
        let over = format!("{}\n", i64::MAX as u64 + 1);
        for bad in [
            &b""[..],
            b"\n",
            b"0\n",
            b"-3\n",
            b"+3\n",
            b" 3\n",
            b"3\n\n",
            b"Page\n",
            b"pages\n",
            b"\xff\n",
            over.as_bytes(),
        ] {
            assert_eq!(parse_scroll(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn page_uses_viewport_rows_minus_one() {
        assert_eq!(ScrollLines::Page.lines_for(40), 39);
        assert_eq!(ScrollLines::Page.lines_for(1), 1);
        assert_eq!(ScrollLines::Page.lines_for(0), 1);
        assert_eq!(ScrollLines::Lines(7).lines_for(40), 7);
        assert_eq!(ScrollLines::Lines(0).lines_for(40), 1);
    }

    #[test]
    fn reads_a_scroll_file() {
        let dir = std::env::temp_dir().join(format!("r9-draw-scroll-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("scroll");
        std::fs::write(&file, b"page\n").unwrap();
        assert_eq!(read_scroll(&file).unwrap(), Some(ScrollLines::Page));
        std::fs::write(&file, b"junk\n").unwrap();
        assert_eq!(read_scroll(&file).unwrap(), None);
        assert!(read_scroll(dir.join("missing")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
