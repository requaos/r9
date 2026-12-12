//! `con`, `hayes`, `xms` and `xmr` — the console, the Hayes modem, and
//! XMODEM send/receive.

use std::io::{Read, Write};

use crate::cli::Args;

/// The console's line discipline.
#[derive(Debug, Clone, Copy, Default)]
pub struct Console {
    pub cr_to_nl: bool,
    pub strip_cr: bool,
    pub echo: bool,
}

impl Console {
    pub fn translate(&self, input: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len());
        for b in input {
            match *b {
                b'\r' if self.cr_to_nl => out.push(b'\n'),
                b'\r' if self.strip_cr => {}
                _ => out.push(*b),
            }
        }
        out
    }
}

/// `con [-l] [-T] [-r]`: a console stream with CR/LF translation.
pub fn cmd_con(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "con: {e}");
            return 2;
        }
    };
    let console = Console { cr_to_nl: a.has('T'), strip_cr: a.has('r'), echo: a.has('l') };
    let mut buf = [0u8; 4096];
    while let Ok(n) = stdin.read(&mut buf) {
        if n == 0 {
            break;
        }
        let text = console.translate(&buf[..n]);
        if stdout.write_all(&text).is_err() {
            return 1;
        }
        let _ = stdout.flush();
    }
    0
}

/// What a modem says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Modem {
    Ok,
    Connect(u32),
    Error,
    Busy,
    NoCarrier,
    Ring,
    Info(String),
}

pub fn modem_response(line: &str) -> Modem {
    let line = line.trim().trim_end_matches('\r');
    if line.eq_ignore_ascii_case("OK") {
        Modem::Ok
    } else if let Some(rest) = line.strip_prefix("CONNECT") {
        Modem::Connect(rest.trim().parse().unwrap_or(9600))
    } else if line.eq_ignore_ascii_case("ERROR") {
        Modem::Error
    } else if line.eq_ignore_ascii_case("BUSY") {
        Modem::Busy
    } else if line.eq_ignore_ascii_case("NO CARRIER") {
        Modem::NoCarrier
    } else if line.eq_ignore_ascii_case("RING") {
        Modem::Ring
    } else {
        Modem::Info(line.to_string())
    }
}

/// The commands a dial script sends: speaker off, dial, wait for CONNECT.
pub fn dial_script(number: &str) -> Vec<String> {
    vec!["ATZ".into(), "ATE0".into(), "ATM0".into(), format!("ATDT{number}")].into_iter()
        .map(|c| format!("{c}\r"))
        .collect()
}

/// `hayes [-d device] [-n number] [-f script]`: drive a modem.
pub fn cmd_hayes(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "dnf") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "hayes: {e}");
            return 2;
        }
    };
    let Some(number) = a.value('n') else {
        let _ = writeln!(stderr, "usage: hayes [-d device] [-n number] [-f script]");
        return 2;
    };
    let script = dial_script(number);
    let Some(dev) = a.value('d') else {
        for line in &script {
            let _ = write!(stdout, "{line}");
        }
        return 0;
    };
    let mut file = match std::fs::OpenOptions::new().read(true).write(true).open(dev) {
        Ok(f) => f,
        Err(e) => {
            let _ = writeln!(stderr, "hayes: {dev}: {e}");
            return 1;
        }
    };
    for line in &script {
        if let Err(e) = file.write_all(line.as_bytes()) {
            let _ = writeln!(stderr, "hayes: {e}");
            return 1;
        }
        let mut buf = [0u8; 256];
        let _ = file.read(&mut buf);
    }
    0
}

pub const SOH: u8 = 0x01;
pub const STX: u8 = 0x02;
pub const EOT: u8 = 0x04;
pub const ACK: u8 = 0x06;
pub const NAK: u8 = 0x15;
pub const CAN: u8 = 0x18;
pub const CRC_MODE: u8 = 0x43;

pub fn crc16(data: &[u8]) -> u16 {
    let mut crc = 0u16;
    for b in data {
        crc ^= (*b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// One XMODEM block: SOH/STX, complement sequence, data, checksum or CRC.
pub fn xmodem_block(seq: u8, data: &[u8], crc: bool) -> Vec<u8> {
    let wide = data.len() > 128;
    let size = if wide { 1024 } else { 128 };
    let mut out = vec![if wide { STX } else { SOH }, seq, 0xff - seq];
    let mut block = data.to_vec();
    block.resize(size, 0x1a);
    out.extend_from_slice(&block);
    if crc {
        out.extend_from_slice(&crc16(&block).to_be_bytes());
    } else {
        out.push(block.iter().fold(0u8, |a, b| a.wrapping_add(*b)));
    }
    out
}

/// Parse one complete block.  The answer is (sequence, data, crc?).
pub fn parse_xmodem_block(buf: &[u8]) -> Option<(u8, Vec<u8>, bool)> {
    if buf.len() < 3 {
        return None;
    }
    let size = match buf[0] {
        SOH => 128,
        STX => 1024,
        _ => return None,
    };
    let need = 3 + size;
    let crc = buf.len() >= need + 2;
    let total = if crc { need + 2 } else { need + 1 };
    if buf.len() < total {
        return None;
    }
    let seq = buf[1];
    if buf[2] != 0xff - seq {
        return None;
    }
    let data = buf[3..3 + size].to_vec();
    if crc {
        let want = u16::from_be_bytes([buf[3 + size], buf[4 + size]]);
        if crc16(&data) != want {
            return None;
        }
    } else {
        let want = buf[3 + size];
        if data.iter().fold(0u8, |a, b| a.wrapping_add(*b)) != want {
            return None;
        }
    }
    Some((seq, data, crc))
}

/// The sender's blocks, sequence 1 first, wrapping past 255.
pub fn xmodem_blocks(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut seq = 1u8;
    for chunk in data.chunks(128) {
        out.push(xmodem_block(seq, chunk, true));
        seq = seq.wrapping_add(1);
    }
    out
}

#[derive(Debug, PartialEq, Eq)]
pub enum XmodemAction {
    Ack,
    Nak,
    Block(u8),
    Complete,
    Cancel,
}

/// The receiver's byte-at-a-time state machine.
#[derive(Debug, Default)]
pub struct XmodemReceiver {
    buf: Vec<u8>,
    pub expected: u8,
    pub data: Vec<u8>,
    pub done: bool,
}

impl XmodemReceiver {
    pub fn new() -> XmodemReceiver {
        XmodemReceiver { expected: 1, ..XmodemReceiver::default() }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<XmodemAction> {
        let mut out = Vec::new();
        for b in bytes {
            if *b == CAN {
                out.push(XmodemAction::Cancel);
                continue;
            }
            if *b == EOT {
                out.push(XmodemAction::Complete);
                self.done = true;
                continue;
            }
            self.buf.push(*b);
            let needed = match self.buf.first() {
                Some(&SOH) => 3 + 128 + 2,
                Some(&STX) => 3 + 1024 + 2,
                Some(&ACK) | Some(&NAK) | Some(&CRC_MODE) => 1,
                Some(_) => {
                    self.buf.clear();
                    continue;
                }
                None => continue,
            };
            if self.buf.len() < needed {
                continue;
            }
            if self.buf[0] == ACK || self.buf[0] == NAK || self.buf[0] == CRC_MODE {
                self.buf.clear();
                continue;
            }
            let block = std::mem::take(&mut self.buf);
            match parse_xmodem_block(&block) {
                Some((seq, data, _)) if seq == self.expected => {
                    self.data.extend_from_slice(&data);
                    self.expected = self.expected.wrapping_add(1);
                    out.push(XmodemAction::Block(seq));
                }
                _ => out.push(XmodemAction::Nak),
            }
        }
        out
    }
}

/// `xms [-f file] [-n]`: send a file's XMODEM blocks on standard output.
pub fn cmd_xms(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "xms: {e}");
            return 2;
        }
    };
    let data = match a.value('f') {
        Some(path) => match std::fs::read(path) {
            Ok(d) => d,
            Err(e) => {
                let _ = writeln!(stderr, "xms: {path}: {e}");
                return 1;
            }
        },
        None => {
            let mut d = Vec::new();
            if stdin.read_to_end(&mut d).is_err() {
                return 1;
            }
            d
        }
    };
    let blocks = xmodem_blocks(&data);
    if a.has('n') {
        let _ = writeln!(stdout, "xms: {} blocks of {} bytes", blocks.len(), data.len());
        return 0;
    }
    for block in blocks {
        if stdout.write_all(&block).is_err() {
            return 1;
        }
        let _ = stdout.flush();
        let mut ack = [0u8; 1];
        if stdin.read(&mut ack).unwrap_or(0) == 1 && ack[0] == CAN {
            return 1;
        }
    }
    let _ = stdout.write_all(&[EOT]);
    0
}

/// `xmr [-f file]`: receive XMODEM blocks from standard input.
pub fn cmd_xmr(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "xmr: {e}");
            return 2;
        }
    };
    let mut receiver = XmodemReceiver::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        for action in receiver.feed(&buf[..n]) {
            match action {
                XmodemAction::Block(_) => {
                    let _ = stdout.write_all(&[ACK]);
                    let _ = stdout.flush();
                }
                XmodemAction::Nak => {
                    let _ = stdout.write_all(&[NAK]);
                }
                XmodemAction::Complete => {
                    let _ = stdout.write_all(&[ACK]);
                    let data = receiver.data.clone();
                    return match a.value('f') {
                        Some(path) => match std::fs::write(path, data) {
                            Ok(()) => 0,
                            Err(e) => {
                                let _ = writeln!(stderr, "xmr: {path}: {e}");
                                1
                            }
                        },
                        None => {
                            let _ = stdout.write_all(&data);
                            0
                        }
                    };
                }
                XmodemAction::Cancel => {
                    let _ = writeln!(stderr, "xmr: cancelled");
                    return 1;
                }
                XmodemAction::Ack => {}
            }
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_translation() {
        let c = Console { cr_to_nl: true, strip_cr: false, echo: false };
        assert_eq!(c.translate(b"a\r\nb"), b"a\n\nb");
    }

    #[test]
    fn modem_responses() {
        assert_eq!(modem_response("OK\r"), Modem::Ok);
        assert_eq!(modem_response("CONNECT 57600"), Modem::Connect(57600));
        assert_eq!(modem_response("NO CARRIER"), Modem::NoCarrier);
        assert_eq!(modem_response("RING"), Modem::Ring);
    }

    #[test]
    fn xmodem_blocks_round_trip() {
        let data = b"hello xmodem".to_vec();
        let blocks = xmodem_blocks(&data);
        assert_eq!(blocks.len(), 1);
        let parsed = parse_xmodem_block(&blocks[0]).unwrap();
        assert_eq!(parsed.0, 1);
        assert_eq!(&parsed.1[..data.len()], &data);
        let mut receiver = XmodemReceiver::new();
        let actions = receiver.feed(&blocks[0]);
        assert_eq!(actions, vec![XmodemAction::Block(1)]);
        assert_eq!(receiver.feed(&[EOT]), vec![XmodemAction::Complete]);
        assert_eq!(&receiver.data[..data.len()], &data);
    }

    #[test]
    fn corrupt_blocks_are_naked() {
        let mut block = xmodem_block(1, b"data", true);
        let n = block.len();
        block[n - 1] ^= 0xff;
        assert!(parse_xmodem_block(&block).is_none());
    }
}
