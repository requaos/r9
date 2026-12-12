//! `authprobe` — the p9sk1 speaks-for client (the 18-05 leg-2 shape).
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::TcpStream;

use crate::args::short_flags;
use crate::auth::des;
use crate::auth::wire::{AUTH_ERR, AUTH_OK, AUTH_OKVAR, AUTH_TC, TICKETLEN, Ticket, Ticketreq};

pub fn authprobe(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let (flags, operands) = short_flags(args, &[])?;
    let mut deny = false;
    for (flag, _) in flags {
        match flag {
            'd' => deny = true,
            _ => return usage(),
        }
    }
    if operands.len() != 4 {
        return usage();
    }
    let (addr, dom, speaker, user) = (&operands[0], &operands[1], &operands[2], &operands[3]);

    if speaker == user {
        let why = format!(
            "authprobe: speaker == user ({speaker}): the speaksfor form needs hostid != uid \
             (auth/debug owns the self-speaks probe)"
        );
        eprintln!("{why}");
        return Err(why);
    }

    let password = readcons("password")?;
    let key = des::passtokey(&password);

    let tr = Ticketreq {
        r#type: 1,
        authid: speaker.as_bytes().to_vec(),
        authdom: dom.as_bytes().to_vec(),
        chal: [0xAA; 8],
        hostid: speaker.as_bytes().to_vec(),
        uid: user.as_bytes().to_vec(),
    };
    let trbuf = tr.encode();

    let (host, port) = parse_auth_addr(addr);
    let mut stream = TcpStream::connect((host.as_str(), port)).map_err(|e| {
        let why = format!("authprobe: dial {addr}: {e}");
        eprintln!("{why}");
        why
    })?;
    stream.write_all(&trbuf).map_err(|e| {
        let why = format!("authprobe: _asgetticket: {e}");
        eprintln!("{why}");
        why
    })?;
    let tbuf = asrdresp(&mut stream, 2 * TICKETLEN).map_err(|e| {
        let why = format!("authprobe: _asgetticket: {e}");
        eprintln!("{why}");
        why
    })?;
    drop(stream);

    let wire: [u8; TICKETLEN] = tbuf[..TICKETLEN].try_into().expect("TICKETLEN");
    let ticket = Ticket::decode(&wire, Some(&key));
    match verdict(&ticket, &tr, user, deny) {
        Verdict::Ok => {
            writeln!(out, "authprobe: SPEAKSFOR-OK {speaker} for {user}").map_err(|e| e.to_string())
        }
        Verdict::Denied => {
            writeln!(out, "authprobe: SPEAKSFOR-DENIED {user}").map_err(|e| e.to_string())
        }
        Verdict::Bad(why) => {
            let why = format!("authprobe: {why}");
            eprintln!("{why}");
            Err(why)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Ok,
    Denied,
    Bad(String),
}

/// The donor's pass/deny decision over the decrypted ticket.
pub fn verdict(ticket: &Ticket, tr: &Ticketreq, user: &str, deny: bool) -> Verdict {
    if deny {
        return if ticket.num == AUTH_TC {
            Verdict::Bad(format!(
                "deny arm: the ticket DECRYPTED (t.num==AuthTc) for uid={user} — the uid=! row \
                 did not bite (the gate has no teeth)"
            ))
        } else {
            Verdict::Denied
        };
    }
    if ticket.num != AUTH_TC {
        return Verdict::Bad(format!(
            "ticket does not decrypt with the speaker's key (t.num={:#04x})",
            ticket.num
        ));
    }
    if ticket.cuid != user.as_bytes() {
        return Verdict::Bad(format!(
            "ticket cuid={}, want {user}",
            String::from_utf8_lossy(&ticket.cuid)
        ));
    }
    if ticket.suid != user.as_bytes() {
        return Verdict::Bad(format!(
            "ticket suid={}, want {user} — the speaksfor grant did not name the spoken-for user",
            String::from_utf8_lossy(&ticket.suid)
        ));
    }
    if ticket.chal != tr.chal {
        return Verdict::Bad("bad challenge from auth server — rogue".into());
    }
    Verdict::Ok
}

fn usage() -> Result<(), String> {
    Err("usage: authprobe [-d] addr dom speaker user".into())
}

/// `addr`, `net!addr!service` or `host:port`; the ticket service is 567.
pub fn parse_auth_addr(text: &str) -> (String, u16) {
    let parts: Vec<&str> = text.split('!').collect();
    match parts.as_slice() {
        [_, host, service] | [host, service] => (host.to_string(), service_port(service)),
        [host] => match host.split_once(':') {
            Some((host, port)) => (host.to_string(), service_port(port)),
            None => (host.to_string(), 567),
        },
        _ => (text.to_string(), 567),
    }
}

fn service_port(service: &str) -> u16 {
    match service {
        "ticket" => 567,
        other => other.parse().unwrap_or(567),
    }
}

fn readcons(prompt: &str) -> Result<Vec<u8>, String> {
    eprint!("authprobe: {prompt}: ");
    let _ = io::stderr().flush();
    let mut reader: Box<dyn Read> = match File::open("/dev/cons") {
        Ok(file) => Box::new(file),
        Err(_) => Box::new(io::stdin()),
    };
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => {
                let why = "authprobe: password read failed: readcons: EOF".to_string();
                eprintln!("{why}");
                return Err(why);
            }
            Ok(_) => {
                if byte[0] == b'\n' || byte[0] == b'\r' {
                    return Ok(line);
                }
                if line.len() >= 127 {
                    line.clear();
                } else {
                    line.push(byte[0]);
                }
            }
            Err(e) => {
                let why = format!("authprobe: password read failed: {e}");
                eprintln!("{why}");
                return Err(why);
            }
        }
    }
}

/// `_asrdresp`: a one-byte status, then `len` bytes or the server's words.
pub fn asrdresp<R: Read>(reader: &mut R, len: usize) -> Result<Vec<u8>, String> {
    let mut status = [0u8; 1];
    reader.read_exact(&mut status).map_err(|_| "AS protocol botch".to_string())?;
    match status[0] {
        AUTH_OK => {
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf).map_err(|_| "AS protocol botch".to_string())?;
            Ok(buf)
        }
        AUTH_ERR => {
            let mut error = [0u8; 64];
            reader.read_exact(&mut error).map_err(|_| "AS protocol botch".to_string())?;
            let end = error.iter().position(|&b| b == 0).unwrap_or(error.len());
            Err(format!("remote: {}", String::from_utf8_lossy(&error[..end])))
        }
        AUTH_OKVAR => {
            let mut digits = [0u8; 5];
            reader.read_exact(&mut digits).map_err(|_| "AS protocol botch".to_string())?;
            let n: usize = std::str::from_utf8(&digits)
                .ok()
                .and_then(|text| text.trim().parse().ok())
                .ok_or_else(|| "AS protocol botch".to_string())?;
            if n == 0 || n > len {
                return Err("AS protocol botch".into());
            }
            let mut buf = vec![0u8; len];
            reader.read_exact(&mut buf[..n]).map_err(|_| "AS protocol botch".to_string())?;
            Ok(buf)
        }
        _ => Err("AS protocol botch".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn the_auth_address_forms_agree() {
        assert_eq!(parse_auth_addr("127.0.0.1"), ("127.0.0.1".into(), 567));
        assert_eq!(parse_auth_addr("tcp!127.0.0.1!ticket"), ("127.0.0.1".into(), 567));
        assert_eq!(parse_auth_addr("127.0.0.1!567"), ("127.0.0.1".into(), 567));
        assert_eq!(parse_auth_addr("127.0.0.1:7777"), ("127.0.0.1".into(), 7777));
    }

    #[test]
    fn asrdresp_reads_the_three_statuses() {
        let mut ok = Cursor::new([&[AUTH_OK][..], &[1, 2, 3, 4][..]].concat());
        assert_eq!(asrdresp(&mut ok, 4).unwrap(), vec![1, 2, 3, 4]);

        let mut err = Cursor::new([&[AUTH_ERR][..], &[b'n'; 64][..]].concat());
        assert!(asrdresp(&mut err, 4).unwrap_err().starts_with("remote: nnn"));

        let mut var = Cursor::new([&[AUTH_OKVAR][..], b"00009", &[7; 9][..]].concat());
        assert_eq!(asrdresp(&mut var, 9).unwrap(), vec![7; 9]);
    }

    #[test]
    fn the_verdict_is_the_donor_arms() {
        let tr = Ticketreq {
            r#type: 1,
            authid: b"bootes".to_vec(),
            authdom: b"DEMO".to_vec(),
            chal: [0xAA; 8],
            hostid: b"bootes".to_vec(),
            uid: b"norbert".to_vec(),
        };
        let ticket = Ticket {
            num: AUTH_TC,
            chal: [0xAA; 8],
            cuid: b"norbert".to_vec(),
            suid: b"norbert".to_vec(),
            key: [1; 7],
        };
        assert_eq!(verdict(&ticket, &tr, "norbert", false), Verdict::Ok);
        assert!(matches!(verdict(&ticket, &tr, "norbert", true), Verdict::Bad(_)));
        let mut denied = ticket.clone();
        denied.num = 0;
        assert_eq!(verdict(&denied, &tr, "sys", true), Verdict::Denied);
    }
}
