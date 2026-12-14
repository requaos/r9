//! Credential parsing and comparison for the graphical login console.

#![forbid(unsafe_code)]

use std::fs;
use std::io;
use std::path::Path;

pub const CREDENTIAL_PATH: &str = "/adm/desktop.auth";

#[derive(Clone, Eq, PartialEq)]
pub struct Credential {
    user: String,
    password: String,
}

impl Credential {
    pub fn user(&self) -> &str {
        &self.user
    }

    /// Compare both fields without a user-match short circuit. The byte
    /// comparison does not stop at the first mismatch.
    pub fn matches(&self, user: &str, password: &str) -> bool {
        let user_matches = constant_time_eq(self.user.as_bytes(), user.as_bytes());
        let password_matches = constant_time_eq(self.password.as_bytes(), password.as_bytes());
        user_matches & password_matches
    }
}

pub fn load(path: impl AsRef<Path>) -> io::Result<Credential> {
    let text = fs::read_to_string(path)?;
    parse(&text).map_err(|reason| io::Error::new(io::ErrorKind::InvalidData, reason))
}

pub fn parse(text: &str) -> Result<Credential, String> {
    let mut credential = None;
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if credential.is_some() {
            return Err("desktop.auth: exactly one credential record is required".into());
        }
        if line.len() > 4096 || line.trim() != line || line.chars().any(char::is_control) {
            return Err(format!("desktop.auth: malformed record on line {}", index + 1));
        }
        let Some((user, password)) = line.split_once(':') else {
            return Err(format!("desktop.auth: line {} is not user:password", index + 1));
        };
        if user.is_empty() || password.is_empty() || password.contains(':') {
            return Err(format!("desktop.auth: malformed record on line {}", index + 1));
        }
        credential = Some(Credential { user: user.into(), password: password.into() });
    }
    credential.ok_or_else(|| "desktop.auth: no credential record".into())
}

/// Constant-time with respect to byte contents and matching lengths. As is
/// conventional, the iteration count reveals only the longer input length.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    constant_time_eq_with(left, right, || {})
}

fn constant_time_eq_with(left: &[u8], right: &[u8], mut visit: impl FnMut()) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        visit();
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(a ^ b);
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_one_record_and_ignores_comments() {
        let credential = parse("# first boot\n\nglenda:glenda\n").unwrap();
        assert_eq!(credential.user(), "glenda");
        assert!(credential.matches("glenda", "glenda"));
        assert!(!credential.matches("glenda", "wrong"));
        assert!(!credential.matches("other", "glenda"));
        assert!(!credential.matches("other", "wrong"));
    }

    #[test]
    fn malformed_and_ambiguous_files_are_closed_failures() {
        for text in [
            "",
            "# only a comment\n",
            "glenda\n",
            ":password\n",
            "glenda:\n",
            "glenda:two:fields\n",
            " glenda:glenda\n",
            "glenda:glenda \n",
            "one:one\ntwo:two\n",
        ] {
            assert!(parse(text).is_err(), "accepted {text:?}");
        }
    }

    #[test]
    fn constant_time_compare_covers_every_position_and_length() {
        use std::cell::Cell;

        let visits = Cell::new(0);
        assert!(!constant_time_eq_with(b"xecret", b"secret", || visits.set(visits.get() + 1)));
        assert_eq!(visits.get(), 6, "a first-byte mismatch still visits every byte");
        visits.set(0);
        assert!(!constant_time_eq_with(b"secret", b"secrets", || visits.set(visits.get() + 1)));
        assert_eq!(visits.get(), 7, "length padding also visits the longer input");
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"secret", b"secret"));
        for index in 0..6 {
            let mut other = *b"secret";
            other[index] ^= 1;
            assert!(!constant_time_eq(b"secret", &other));
        }
        for other in [&b""[..], &b"s"[..], &b"secre"[..], &b"secrets"[..]] {
            assert!(!constant_time_eq(b"secret", other));
            assert!(!constant_time_eq(other, b"secret"));
        }
    }
}
