//! The BSD rlogin wire: the four-field start message, then
//! a stream with `0xff` doubled.

pub const ESC: u8 = 0xff;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub local_user: String,
    pub remote_user: String,
    pub terminal: String,
}

impl Start {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0];
        out.extend_from_slice(self.local_user.as_bytes());
        out.push(0);
        out.extend_from_slice(self.remote_user.as_bytes());
        out.push(0);
        out.extend_from_slice(self.terminal.as_bytes());
        out.push(0);
        out
    }

    pub fn decode(b: &[u8]) -> Option<Start> {
        if b.first() != Some(&0) {
            return None;
        }
        let fields: Vec<&[u8]> = b[1..].split(|x| *x == 0).collect();
        if fields.len() < 3 {
            return None;
        }
        Some(Start {
            local_user: String::from_utf8_lossy(fields[0]).into_owned(),
            remote_user: String::from_utf8_lossy(fields[1]).into_owned(),
            terminal: String::from_utf8_lossy(fields[2]).into_owned(),
        })
    }
}

/// Double the escape byte in rlogin data.
pub fn encode_data(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for b in data {
        out.push(*b);
        if *b == ESC {
            out.push(ESC);
        }
    }
    out
}

/// The `0xff 0xff` pairs are literal bytes; a lone escape starts a
/// command the caller may handle.
pub fn decode_data(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        if data[i] == ESC && i + 1 < data.len() && data[i + 1] == ESC {
            out.push(ESC);
            i += 2;
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_messages_round_trip() {
        let s = Start { local_user: "glenda".into(), remote_user: "glenda".into(), terminal: "xterm/9600".into() };
        let wire = s.encode();
        assert_eq!(wire[0], 0);
        assert_eq!(Start::decode(&wire), Some(s));
        assert!(Start::decode(b"bad").is_none());
    }
}
