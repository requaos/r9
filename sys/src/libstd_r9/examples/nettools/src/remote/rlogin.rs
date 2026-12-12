//! `rlogind` — the BSD rlogin server: the four-field start message, then
//! a stream with `0xff` doubled.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use crate::cli::Args;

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

/// `rlogind [-a addr] [-1]`: accept a start message and echo data.
pub fn cmd_rlogind(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "a") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "rlogind: {e}");
            return 2;
        }
    };
    let addr = a.value('a').unwrap_or("0.0.0.0:513");
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "rlogind: bind {addr}: {e}");
            return 1;
        }
    };
    let one = a.has('1');
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        serve(stream);
        if one {
            return 0;
        }
    }
    0
}

fn serve(mut stream: TcpStream) {
    let mut start = Vec::new();
    let mut b = [0u8; 1];
    loop {
        match stream.read(&mut b) {
            Ok(1) => {
                start.push(b[0]);
                if start.len() > 1 && b[0] == 0 {
                    break;
                }
            }
            _ => return,
        }
    }
    let Some(info) = Start::decode(&start) else {
        let _ = stream.write_all(b"rlogind: bad start message\r\n");
        return;
    };
    let _ = writeln!(stream, "rlogind: {}@{}\r", info.remote_user, info.terminal);
    let mut buf = [0u8; 4096];
    loop {
        let Ok(n) = stream.read(&mut buf) else { return };
        if n == 0 {
            return;
        }
        let _ = stream.write_all(&encode_data(&decode_data(&buf[..n])));
    }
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
