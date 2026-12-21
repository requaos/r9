//! Best-effort in-memory secret storage: zeroed on drop, masked in Debug,
//! never formatted into status text or logs.

use std::fmt;

#[derive(Clone, PartialEq, Eq)]
pub struct SecretString {
    bytes: Vec<u8>,
}

impl SecretString {
    pub fn new(text: &str) -> Self {
        Self { bytes: text.as_bytes().to_vec() }
    }

    pub fn from_string(text: String) -> Self {
        Self { bytes: text.into_bytes() }
    }

    pub fn expose(&self) -> &str {
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Number of Unicode scalar values, used for masked password display.
    pub fn char_count(&self) -> usize {
        self.expose().chars().count()
    }

    pub fn push_char(&mut self, ch: char) {
        let mut buf = [0u8; 4];
        self.bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    }

    pub fn pop_char(&mut self) {
        while let Some(byte) = self.bytes.pop() {
            if byte & 0xC0 != 0x80 {
                break;
            }
        }
    }

    /// One asterisk per character; the only form the UI displays.
    pub fn masked(&self) -> String {
        "*".repeat(self.char_count())
    }

    pub fn clear(&mut self) {
        zeroize(&mut self.bytes);
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString(***)")
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        zeroize(&mut self.bytes);
    }
}

pub(crate) fn zeroize(bytes: &mut [u8]) {
    bytes.fill(0);
    let _ = std::hint::black_box(&*bytes);
}

pub(crate) fn zeroize_vec(bytes: &mut Vec<u8>) {
    zeroize(bytes);
    bytes.clear();
}

pub(crate) fn zeroize_string(text: &mut String) {
    if !text.is_empty() {
        let zeros = "\0".repeat(text.len());
        text.replace_range(.., &zeros);
    }
    text.clear();
    let _ = std::hint::black_box(text.as_bytes());
}
