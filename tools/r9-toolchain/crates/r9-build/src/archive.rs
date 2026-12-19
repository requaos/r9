//! Minimal deterministic GNU `ar` archive writer.
//!
//! Native r9 `rustc` cannot finish its rlib/rmeta output paths because Plan 9
//! `wstat` cannot rename across directories, so `r9-build` compiles r9 library
//! crates with `--emit=metadata=-,obj` (metadata on stdout, object files in a
//! scratch directory) and assembles the `.rlib` itself.  No symbol table is
//! emitted; rustc metadata lookup scans the `lib.rmeta` member and `rust-lld`
//! reads GNU archives without an index.

use std::fs;
use std::io;

fn pad_field(field: &mut [u8], text: &str) {
    field.fill(b' ');
    field[..text.len()].copy_from_slice(text.as_bytes());
}

pub fn gnu_archive_bytes(members: &[(&str, &[u8])]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    out.extend_from_slice(b"!<arch>\n");
    for (name, data) in members {
        if name.is_empty() || name.len() + 1 > 16 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("archive member name `{name}` does not fit the GNU ar header"),
            ));
        }
        if data.len() > 9_999_999_999 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("archive member `{name}` is too large"),
            ));
        }
        let mut header = [b' '; 60];
        let mut member_name = String::with_capacity(name.len() + 1);
        member_name.push_str(name);
        member_name.push('/');
        pad_field(&mut header[0..16], &member_name);
        pad_field(&mut header[16..28], "0");
        pad_field(&mut header[28..34], "0");
        pad_field(&mut header[34..40], "0");
        pad_field(&mut header[40..48], "100644");
        pad_field(&mut header[48..58], &data.len().to_string());
        header[58] = b'`';
        header[59] = b'\n';
        out.extend_from_slice(&header);
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(b'\n');
        }
    }
    Ok(out)
}

pub fn write_gnu_archive(output: &std::path::Path, members: &[(&str, &[u8])]) -> io::Result<()> {
    let bytes = gnu_archive_bytes(members)?;
    fs::write(output, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_gnu_ar_headers_and_alignment() {
        let bytes = gnu_archive_bytes(&[("lib.rmeta", b"abc"), ("obj0.o", b"de")]).unwrap();
        assert!(bytes.starts_with(b"!<arch>\n"));
        let first = &bytes[8..68];
        assert_eq!(&first[0..16], b"lib.rmeta/      ");
        assert_eq!(&first[16..28], b"0           ");
        assert_eq!(&first[48..58], b"3         ");
        assert_eq!(&first[58..60], b"`\n");
        assert_eq!(&bytes[68..71], b"abc");
        assert_eq!(bytes[71], b'\n');
        let second = &bytes[72..132];
        assert_eq!(&second[0..16], b"obj0.o/         ");
        assert_eq!(&second[48..58], b"2         ");
        assert_eq!(&bytes[132..134], b"de");
        assert_eq!(bytes.len(), 134);
    }

    #[test]
    fn rejects_long_member_names() {
        let err = gnu_archive_bytes(&[("a-very-long-member-name.o", b"x")]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    }
}
