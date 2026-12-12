//! `xcleanname` over bytes — the path cleaning `ls` applies to the name
//! it prints under a directory argument (Harvey's `sys/src/cmd/ls.c`).
//!
//! The rule is the donor's, and it is smaller than libc's `cleanname`:
//! repeated slashes are compressed to one and a trailing slash is
//! removed; `.` and `..` are left alone, because this is a name to
//! print, not a path to resolve.

use std::borrow::Cow;

/// The donor's `xcleanname`: `name` with its slashes compressed and its
/// trailing slash removed.  The root `/` keeps its slash, and `.` and
/// `..` are not resolved.
pub fn cleanname_bytes(name: &[u8]) -> Cow<'_, [u8]> {
    let mut out = Vec::with_capacity(name.len());
    for (at, &b) in name.iter().enumerate() {
        if b == b'/' && at > 0 && name[at - 1] == b'/' {
            continue;
        }
        out.push(b);
    }
    while out.len() > 1 && out.last() == Some(&b'/') {
        out.pop();
    }
    if out == name { Cow::Borrowed(name) } else { Cow::Owned(out) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cleaned(name: &[u8]) -> Vec<u8> {
        cleanname_bytes(name).into_owned()
    }

    /// A run of slashes is one; a trailing one is dropped — but the root
    /// keeps it.
    #[test]
    fn slashes_are_compressed_and_a_trailing_one_is_dropped() {
        assert_eq!(cleaned(b"/"), b"/");
        assert_eq!(cleaned(b"//"), b"/");
        assert_eq!(cleaned(b"///"), b"/");
        assert_eq!(cleaned(b"a/"), b"a");
        assert_eq!(cleaned(b"a//"), b"a");
        assert_eq!(cleaned(b"a///"), b"a");
        assert_eq!(cleaned(b"a//b"), b"a/b");
        assert_eq!(cleaned(b"/a//"), b"/a");
        assert_eq!(cleaned(b"/a//b///"), b"/a/b");
        assert_eq!(cleaned(b"a/b/"), b"a/b");
        assert_eq!(cleaned(b"//a//b//"), b"/a/b");
    }

    /// `.` and `..` are not resolved: this is `xcleanname`, not
    /// `cleanname`.
    #[test]
    fn dots_are_left_alone() {
        assert_eq!(cleaned(b"."), b".");
        assert_eq!(cleaned(b".."), b"..");
        assert_eq!(cleaned(b"a/../b"), b"a/../b");
        assert_eq!(cleaned(b"./a/"), b"./a");
    }

    /// The empty name is empty, and a name with nothing to clean is
    /// borrowed.
    #[test]
    fn a_clean_name_is_borrowed() {
        assert_eq!(cleaned(b""), b"");
        assert_eq!(cleaned(b"a/b"), b"a/b");
        assert!(matches!(cleanname_bytes(b"a/b"), Cow::Borrowed(_)));
        assert!(matches!(cleanname_bytes(b"a//b"), Cow::Owned(_)));
    }

    /// The bytes need not be UTF-8.
    #[test]
    fn bytes_need_not_be_utf8() {
        assert_eq!(cleaned(b"\xff//x/"), b"\xff/x");
        assert_eq!(cleaned(b"//\xfe"), b"/\xfe");
    }
}
