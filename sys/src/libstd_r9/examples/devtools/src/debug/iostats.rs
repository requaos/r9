//! `iostats` — a transparent 9P2000 proxy over `r9-9p` that tallies each
//! request opcode's count, bytes and latency, and reports the summary.
//!
//! The proxy is one synchronous conversation: a request is read from the
//! client, forwarded unchanged to the server, its reply read back and
//! forwarded unchanged; only the counters change.

use std::io::{self, Read, Write};
use std::time::Instant;

/// One opcode's totals.
#[derive(Clone, Debug, Default)]
pub struct OpStats {
    pub requests: u64,
    pub request_bytes: u64,
    pub reply_bytes: u64,
    pub total_ns: u128,
    pub max_ns: u128,
    pub min_ns: u128,
}

/// Everything the proxy measured.
#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub ops: std::collections::BTreeMap<u8, OpStats>,
    pub requests: u64,
    pub replies: u64,
    pub request_bytes: u64,
    pub reply_bytes: u64,
}

impl Stats {
    fn request(&mut self, kind: u8, bytes: usize) {
        self.requests += 1;
        self.request_bytes += bytes as u64;
        let entry = self.ops.entry(kind).or_default();
        entry.requests += 1;
        entry.request_bytes += bytes as u64;
        if entry.min_ns == 0 {
            entry.min_ns = u128::MAX;
        }
    }

    fn reply(&mut self, kind: u8, bytes: usize, latency_ns: u128) {
        self.replies += 1;
        self.reply_bytes += bytes as u64;
        let entry = self.ops.entry(kind).or_default();
        entry.reply_bytes += bytes as u64;
        entry.total_ns += latency_ns;
        entry.max_ns = entry.max_ns.max(latency_ns);
        entry.min_ns = entry.min_ns.min(latency_ns);
    }

    pub fn report(&self) -> Vec<String> {
        let mut lines =
            vec!["opcode          count    req-B    rep-B   avg-us   max-us".to_string()];
        for (kind, entry) in &self.ops {
            if entry.requests == 0 && entry.reply_bytes == 0 {
                continue;
            }
            let avg = if entry.requests == 0 {
                0.0
            } else {
                entry.total_ns as f64 / entry.requests as f64 / 1000.0
            };
            let max = entry.max_ns as f64 / 1000.0;
            let min = if entry.min_ns == u128::MAX { 0 } else { entry.min_ns };
            let _ = min;
            lines.push(format!(
                "{:<14} {:6} {:8} {:8} {:8.1} {:8.1}",
                op_name(*kind),
                entry.requests,
                entry.request_bytes,
                entry.reply_bytes,
                avg,
                max
            ));
        }
        lines.push(format!(
            "{:<14} {:6} {:8} {:8}",
            "total", self.requests, self.request_bytes, self.reply_bytes
        ));
        lines
    }
}

/// The message type's Plan 9 name.
pub fn op_name(kind: u8) -> &'static str {
    match kind {
        100 => "Tversion",
        101 => "Rversion",
        102 => "Tauth",
        103 => "Rauth",
        104 => "Tattach",
        105 => "Rattach",
        107 => "Rerror",
        108 => "Tflush",
        109 => "Rflush",
        110 => "Twalk",
        111 => "Rwalk",
        112 => "Topen",
        113 => "Ropen",
        114 => "Tcreate",
        115 => "Rcreate",
        116 => "Tread",
        117 => "Rread",
        118 => "Twrite",
        119 => "Rwrite",
        120 => "Tclunk",
        121 => "Rclunk",
        122 => "Tremove",
        123 => "Rremove",
        124 => "Tstat",
        125 => "Rstat",
        126 => "Twstat",
        127 => "Rwstat",
        _ => "unknown",
    }
}

/// Proxy one 9P conversation in both directions.
pub fn pump<CI, CO, SI, SO>(
    client_in: &mut CI,
    client_out: &mut CO,
    server_in: &mut SI,
    server_out: &mut SO,
    limit: Option<usize>,
) -> io::Result<Stats>
where
    CI: Read,
    CO: Write,
    SI: Read,
    SO: Write,
{
    let mut stats = Stats::default();
    let mut seen = 0usize;
    loop {
        if limit.is_some_and(|limit| seen >= limit) {
            break;
        }
        let Some(request_bytes) = r9_9p::read_message(client_in, 1 << 20)? else {
            break;
        };
        let Some((request, _)) = r9_9p::Msg::decode(&request_bytes) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a 9P request"));
        };
        let request_kind = request.kind() as u8;
        stats.request(request_kind, request_bytes.len());
        server_out.write_all(&request_bytes)?;
        server_out.flush()?;

        let started = Instant::now();
        let Some(reply_bytes) = r9_9p::read_message(server_in, 1 << 20)? else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "server closed the conversation",
            ));
        };
        let elapsed = started.elapsed().as_nanos();
        let Some((reply, _)) = r9_9p::Msg::decode(&reply_bytes) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a 9P reply"));
        };
        stats.reply(reply.kind() as u8, reply_bytes.len(), elapsed);
        client_out.write_all(&reply_bytes)?;
        client_out.flush()?;
        seen += 1;
    }
    Ok(stats)
}

/// Tally a recorded message stream (requests and replies interleaved).
pub fn tally_stream(bytes: &[u8]) -> Stats {
    let mut stats = Stats::default();
    let mut cursor = io::Cursor::new(bytes);
    while let Ok(Some(message)) = r9_9p::read_message(&mut cursor, 1 << 20) {
        let Some((msg, _)) = r9_9p::Msg::decode(&message) else {
            break;
        };
        let kind = msg.kind() as u8;
        if kind.is_multiple_of(2) {
            stats.request(kind, message.len());
        } else {
            stats.reply(kind, message.len(), 0);
        }
    }
    stats
}

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-f" => {
                i += 1;
                if i < args.len() {
                    file = Some(args[i].clone());
                }
            }
            "-d" | "-r" => {}
            arg if arg.starts_with('-') && arg.len() > 1 => {
                let _ = writeln!(err, "usage: iostats [-f logfile]");
                return 2;
            }
            arg => file = Some(arg.to_string()),
        }
        i += 1;
    }
    let bytes = if let Some(file) = file {
        match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = writeln!(err, "iostats: {file}: {e}");
                return 1;
            }
        }
    } else {
        let mut bytes = Vec::new();
        if std::io::stdin().read_to_end(&mut bytes).is_err() {
            let _ = writeln!(err, "iostats: cannot read stdin");
            return 1;
        }
        bytes
    };
    let stats = tally_stream(&bytes);
    if stats.requests == 0 {
        let _ = writeln!(err, "iostats: no 9P messages");
        return 1;
    }
    for line in stats.report() {
        let _ = writeln!(out, "{line}");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(message: &r9_9p::Msg) -> Vec<u8> {
        let mut buf = vec![0u8; 8192];
        let n = message.encode_into(&mut buf).unwrap();
        buf.truncate(n);
        buf
    }

    #[test]
    fn proxy_counts_a_version_exchange() {
        let request = encoded(&r9_9p::Msg::Tversion {
            tag: 0xffff,
            msize: 8192,
            version: b"9P2000".to_vec(),
        });
        let reply = encoded(&r9_9p::Msg::Rversion {
            tag: 0xffff,
            msize: 8192,
            version: b"9P2000".to_vec(),
        });
        let mut client_in = io::Cursor::new(request.clone());
        let mut client_out = Vec::new();
        let mut server_in = io::Cursor::new(reply.clone());
        let mut server_out = Vec::new();
        let stats = pump(&mut client_in, &mut client_out, &mut server_in, &mut server_out, Some(1))
            .unwrap();
        assert_eq!(stats.requests, 1);
        assert_eq!(stats.replies, 1);
        assert_eq!(stats.ops[&100].requests, 1);
        assert_eq!(server_out, request);
        assert_eq!(client_out, reply);
    }

    #[test]
    fn opcode_names_are_the_wire_names() {
        assert_eq!(op_name(100), "Tversion");
        assert_eq!(op_name(127), "Rwstat");
    }
}
