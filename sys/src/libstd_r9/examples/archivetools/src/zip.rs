//! zip — central directory, local headers and ZIP64, for `zipfs`.
//!
//! The `zip` crate reads stored and deflated members, verifies every CRC
//! and resolves long names; this module only maps its entries onto the
//! archive tree.

use std::io::{Cursor, Read};

use zip::ZipArchive;

use crate::tar::{Entry, Kind};

/// Read every member of a zip archive.
pub fn entries(data: &[u8]) -> Result<Vec<Entry>, String> {
    let mut archive = ZipArchive::new(Cursor::new(data)).map_err(|error| format!("zip: {error}"))?;
    let mut out = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        let mut member =
            archive.by_index(index).map_err(|error| format!("zip: {error}"))?;
        let name = member.name().to_string();
        let is_dir = member.is_dir() || name.ends_with('/');
        let mode = member.unix_mode().unwrap_or(if is_dir { 0o40755 } else { 0o100644 });
        let symlink = mode & 0o170000 == 0o120000;
        let mtime = member.last_modified().map(unix_time).unwrap_or(0);
        let mut body = Vec::new();
        member
            .read_to_end(&mut body)
            .map_err(|error| format!("zip: {name}: {error}"))?;
        let (kind, link, body) = if is_dir {
            (Kind::Dir, String::new(), Vec::new())
        } else if symlink {
            (Kind::Symlink, String::from_utf8_lossy(&body).into_owned(), Vec::new())
        } else {
            (Kind::File, String::new(), body)
        };
        out.push(Entry {
            path: name,
            mode: if is_dir { 0o755 } else { mode & 0o777 },
            mtime,
            kind,
            link,
            data: body,
            ..Entry::default()
        });
    }
    Ok(out)
}

/// A DOS timestamp as seconds since the Unix epoch (UTC).
fn unix_time(time: zip::DateTime) -> u64 {
    let (year, month, day) = (i64::from(time.year()), i64::from(time.month()), i64::from(time.day()));
    // Howard Hinnant's days_from_civil.
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = i64::from(time.hour()) * 3600 + i64::from(time.minute()) * 60 + i64::from(time.second());
    (days * 86_400 + seconds).max(0) as u64
}
