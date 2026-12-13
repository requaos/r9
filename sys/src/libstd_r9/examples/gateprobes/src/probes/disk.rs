//! `disktest` — libdisk's plain-file geometry probe.
//!
//! The donor's `opendisk(path, 0, 0)` finds no `<path>ctl`, so it takes
//! libdisk's `Tfile` fallback: `length / 512` sectors, then the BIOS
//! geometry guess because no driver or partition table supplied c/h/s.
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::Write;

const SECSIZE: u64 = 512;
const GUESS: [(u64, u64); 4] = [(64, 32), (64, 63), (128, 63), (255, 63)];

pub fn disktest(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if args.len() != 1 {
        return Err("usage: disktest disk".into());
    }
    let path = &args[0];
    let size = File::open(path)
        .and_then(|file| file.metadata())
        .map_err(|err| format!("disktest: {path}: {err}"))?
        .len();
    let (c, h, s) = guess_geometry(size / SECSIZE);
    writeln!(out, "{c} {h} {s} from guess").map_err(|err| err.to_string())
}

/// libdisk's `guessgeometry`: the first BIOS-style `(h, s)` whose
/// 1024-cylinder capacity covers `secs`, else the maximum `(255, 63)`.
fn guess_geometry(secs: u64) -> (u64, u64, u64) {
    for (h, s) in GUESS {
        if 1024 * h * s >= secs {
            return (secs / (h * s), h, s);
        }
    }
    (secs / (255 * 63), 255, 63)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sparse_fixture(tag: &str, len: u64) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("gateprobes-disktest-{}-{tag}", std::process::id()));
        let file = File::create(&path).unwrap();
        file.set_len(len).unwrap();
        path
    }

    #[test]
    fn the_guess_table_walks_libdisks_capacities() {
        assert_eq!(guess_geometry(0), (0, 64, 32));
        assert_eq!(guess_geometry(2_048), (1, 64, 32));
        assert_eq!(guess_geometry(1024 * 64 * 32), (1024, 64, 32));
        assert_eq!(guess_geometry(1024 * 64 * 32 + 1), (520, 64, 63));
        assert_eq!(guess_geometry(1024 * 64 * 63 + 1), (512, 128, 63));
        assert_eq!(guess_geometry(1024 * 128 * 63 + 1), (514, 255, 63));
        assert_eq!(guess_geometry(1024 * 255 * 63 + 1), (1024, 255, 63));
    }

    #[test]
    fn the_marker_is_the_donor_line() {
        let path = sparse_fixture("marker", 1_048_576);
        let mut out = Vec::new();
        disktest(&[path.to_string_lossy().into_owned()], &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "1 64 32 from guess\n");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_partial_sector_rounds_down() {
        let path = sparse_fixture("partial", 1_048_577);
        let mut out = Vec::new();
        disktest(&[path.to_string_lossy().into_owned()], &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "1 64 32 from guess\n");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn missing_operands_and_files_are_errors() {
        let mut out = Vec::new();
        assert!(disktest(&[], &mut out).is_err());
        assert!(disktest(&["a".into(), "b".into()], &mut out).is_err());
        assert!(disktest(&["/nonexistent/gateprobes/diskimg".into()], &mut out).is_err());
        assert!(out.is_empty());
    }
}
