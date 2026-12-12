//! `netstat` — the conversations `/net/{tcp,udp,icmp}/N` describe, read
//! from `status`, `local` and `remote`.

use std::io::Write;

use crate::netio::NetFs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conn {
    pub proto: String,
    pub conv: String,
    pub local: String,
    pub remote: String,
    pub state: String,
    pub qin: u64,
    pub qout: u64,
}

fn field<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    fields
        .windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1])
        .or({
            // The tcp status packs "qin 0 qout 0"; the state is the first word.
            None
        })
}

/// `tcpstatus`: `Established qin 0 qout 0 rq ...`; `udpstatus`:
/// `Open qin 0 qout 0`.
pub fn parse_status(proto: &str, conv: &str, local: &str, remote: &str, status: &str) -> Conn {
    let state = status.split_whitespace().next().unwrap_or("Closed").to_string();
    Conn {
        proto: proto.into(),
        conv: conv.into(),
        local: local.trim().to_string(),
        remote: remote.trim().to_string(),
        state,
        qin: field(status, "qin").and_then(|v| v.parse().ok()).unwrap_or(0),
        qout: field(status, "qout").and_then(|v| v.parse().ok()).unwrap_or(0),
    }
}

/// Every numbered conversation of `proto` under `root`.
pub fn scan(net: &mut dyn NetFs, root: &str, proto: &str) -> std::io::Result<Vec<Conn>> {
    let dir = format!("{root}/{proto}");
    let entries = net.list(&dir)?;
    let mut out = Vec::new();
    for conv in entries {
        if !conv.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let base = format!("{dir}/{conv}");
        let Ok(status) = net.read_str(&format!("{base}/status")) else { continue };
        let local = net.read_str(&format!("{base}/local")).unwrap_or_default();
        let remote = net.read_str(&format!("{base}/remote")).unwrap_or_default();
        out.push(parse_status(proto, &conv, &local, &remote, &status));
    }
    out.sort_by_key(|c| (c.proto.clone(), c.conv.parse::<u32>().unwrap_or(0)));
    Ok(out)
}

/// `netstat [-an] [-p proto] [-x root]`: one line per conversation.
pub fn cmd_netstat(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match crate::cli::Args::parse(args, "px") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "netstat: {e}");
            return 2;
        }
    };
    let root = a.value('x').unwrap_or("/net");
    let protos: Vec<String> = match a.value('p') {
        Some(p) => p.split(',').map(str::to_string).collect(),
        None => vec!["tcp".into(), "udp".into(), "icmp".into(), "icmpv6".into()],
    };
    let mut net = crate::netio::RealNet::new(root);
    let mut all = Vec::new();
    for p in &protos {
        match scan(&mut net, "", p) {
            Ok(mut v) => all.append(&mut v),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                let _ = writeln!(stderr, "netstat: {p}: {e}");
            }
        }
    }
    if all.is_empty() {
        let _ = writeln!(stderr, "netstat: no conversations");
        return 1;
    }
    let _ = writeln!(stdout, "{:<6} {:<5} {:<24} {:<24} {:<12} {:>6} {:>6}", "proto", "conv", "local", "remote", "state", "qin", "qout");
    for c in &all {
        if !a.has('a') && (c.state == "Listen" || c.state == "Closed" || c.state == "Idle") && c.remote.is_empty() {
            continue;
        }
        let display = |s: &str| if a.has('n') { numeric(s) } else { s.to_string() };
        let _ = writeln!(
            stdout,
            "{:<6} {:<5} {:<24} {:<24} {:<12} {:>6} {:>6}",
            c.proto,
            c.conv,
            display(&c.local),
            display(&c.remote),
            c.state,
            c.qin,
            c.qout
        );
    }
    0
}

fn numeric(addr: &str) -> String {
    addr.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::netio::MockNet;

    #[test]
    fn tcp_and_udp_status_parse() {
        let c = parse_status(
            "tcp",
            "3",
            "10.0.0.2!8080",
            "10.0.0.9!41234",
            "Established qin 12 qout 34 rq 0.0 srtt 1 mdev 0 sst 0 cwin 0 swin 0>>0 rwin 0>>0\n",
        );
        assert_eq!(c.state, "Established");
        assert_eq!((c.qin, c.qout), (12, 34));
        let u = parse_status("udp", "1", "0.0.0.0!7", "", "Open qin 0 qout 0\n");
        assert_eq!(u.state, "Open");
    }

    #[test]
    fn scan_walks_conversations() {
        let mut net = MockNet::new()
            .with_file("tcp/clone", "0")
            .with_file("tcp/1/local", "10.0.0.2!7")
            .with_file("tcp/1/remote", "10.0.0.3!5555")
            .with_file("tcp/1/status", "Established qin 1 qout 2\n")
            .with_file("udp/1/local", "0.0.0.0!69")
            .with_file("udp/1/remote", "")
            .with_file("udp/1/status", "Open qin 0 qout 0\n");
        let conns = scan(&mut net, "", "tcp").unwrap();
        assert_eq!(conns.len(), 1);
        assert_eq!(conns[0].state, "Established");
        assert_eq!(conns[0].qout, 2);
    }
}
