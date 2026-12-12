//! zip — central directory, local headers, ZIP64 and stored or deflated
//! members, by the pure-Rust `zip` crate.

use std::io::{Cursor, Read};

use zip::ZipArchive;

use crate::tar::{Entry, Kind};

/// Read every member of a zip archive.
pub fn entries(data: &[u8]) -> Result<Vec<Entry>, String> {
    let mut archive =
        ZipArchive::new(Cursor::new(data)).map_err(|error| format!("zip: {error}"))?;
    let mut out = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).map_err(|error| format!("zip: {error}"))?;
        let name = file.name().to_string();
        let dir = file.is_dir();
        let symlink = file.is_symlink();
        let mut body = Vec::new();
        if !dir {
            file.read_to_end(&mut body).map_err(|error| format!("zip: {name}: {error}"))?;
        }
        let mode = file.unix_mode().map_or(if dir { 0o755 } else { 0o644 }, |mode| mode & 0o777);
        let mtime = file.last_modified().map_or(0, timestamp);
        out.push(Entry {
            path: name,
            mode,
            mtime,
            kind: if dir {
                Kind::Dir
            } else if symlink {
                Kind::Symlink
            } else {
                Kind::File
            },
            link: if symlink { String::from_utf8_lossy(&body).into_owned() } else { String::new() },
            data: if dir || symlink { Vec::new() } else { body },
            ..Entry::default()
        });
    }
    Ok(out)
}

/// A zip member's DOS timestamp as seconds since the Unix epoch.
fn timestamp(time: zip::DateTime) -> u64 {
    let year = u64::from(time.year());
    let month = u64::from(time.month());
    let day = u64::from(time.day());
    let hour = u64::from(time.hour());
    let minute = u64::from(time.minute());
    let second = u64::from(time.second());
    let mut days = 0u64;
    for y in 1970..year {
        days += if leap(y) { 366 } else { 365 };
    }
    for m in 1..month.max(1) {
        days += match m {
            2 => {
                if leap(year) {
                    29
                } else {
                    28
                }
            }
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
    }
    days += day.saturating_sub(1);
    days * 86_400 + hour * 3600 + minute * 60 + second
}

fn leap(year: u64) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}
