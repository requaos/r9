//! Address resolution helpers for `factotum`'s outbound `authsrv` dial:
//! `/net/cs` answer parsing, `/lib/ndb/local` fallback lookup, and
//! Plan 9 dial-string (`tcp!host!port` / `host!port` / `host:port`) parsing.
//!
//! Because r9's `std::net::TcpStream::connect` takes literal IP:port only,
//! `factotum` resolves `authdom=<dom>` to a `SocketAddr` here before dialing.

use std::net::{IpAddr, SocketAddr};

/// Default Plan 9 `ticket` service TCP port (`authsrv`).
pub const TICKET_PORT: u16 = 567;

/// Parse a Plan 9 dial string or host address into `(host, port)`.
/// Accepts `"tcp!127.0.0.1!567"`, `"net!127.0.0.1!ticket"`, `"127.0.0.1!567"`,
/// `"127.0.0.1:567"`, `"[::1]:567"`, or a bare host/IP (using `default_port`).
pub fn parse_dial_addr(addr: &str, default_port: u16) -> Option<(String, u16)> {
    let s = addr.trim();
    if s.is_empty() {
        return None;
    }
    if s.contains('!') {
        let parts: Vec<&str> = s.split('!').collect();
        let (host, svc) = match parts.as_slice() {
            [_, host, svc] => (*host, *svc),
            [host, svc] => (*host, *svc),
            _ => return None,
        };
        if host.is_empty() {
            return None;
        }
        let port = parse_service_port(svc, default_port)?;
        return Some((host.to_string(), port));
    }
    if let Ok(sa) = s.parse::<SocketAddr>() {
        return Some((sa.ip().to_string(), sa.port()));
    }
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some((ip.to_string(), default_port));
    }
    if let Some((host, port_str)) = s.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return Some((host.to_string(), port));
    }
    Some((s.to_string(), default_port))
}

fn parse_service_port(svc: &str, default_port: u16) -> Option<u16> {
    if svc == "ticket" {
        return Some(TICKET_PORT);
    }
    if svc.is_empty() {
        return Some(default_port);
    }
    svc.parse::<u16>().ok()
}

/// Parse one `/net/cs` answer line (`"/net/tcp/clone 127.0.0.1!567"`) into a
/// `SocketAddr`.
pub fn parse_cs_reply(reply: &str) -> Option<SocketAddr> {
    for line in reply.lines() {
        let mut parts = line.split_whitespace();
        let clone = parts.next()?;
        let dest = parts.next()?;
        if !clone.contains("tcp") {
            continue;
        }
        let (host, port) = parse_dial_addr(dest, TICKET_PORT)?;
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Some(SocketAddr::new(ip, port));
        }
    }
    None
}

/// Parse an attr-value `/net/cs` query reply (`"auth=127.0.0.1"`) for `key`.
pub fn parse_cs_attr(reply: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    for tok in reply.split_whitespace() {
        if let Some(val) = tok.strip_prefix(&prefix)
            && !val.is_empty()
        {
            return Some(val.to_string());
        }
    }
    None
}

/// Parse `/lib/ndb/local` records to find the `auth` server address for
/// `authdom` (or `dom`) and resolve `sys=<name>` -> `ip=<ip>` and optional
/// `tcp=ticket port=<p>` overrides.
pub fn lookup_ndb_auth(ndb: &str, dom: &str) -> Option<SocketAddr> {
    let records = parse_ndb_records(ndb);
    let mut ticket_port = TICKET_PORT;
    for rec in &records {
        if has_kv(rec, "tcp", "ticket")
            && let Some(p) = find_kv(rec, "port").and_then(|v| v.parse::<u16>().ok())
        {
            ticket_port = p;
        }
    }
    let auth_host = records
        .iter()
        .find(|r| has_kv(r, "authdom", dom))
        .and_then(|r| find_kv(r, "auth"))
        .or_else(|| {
            records.iter().find(|r| has_kv(r, "dom", dom)).and_then(|r| find_kv(r, "auth"))
        })?;

    if let Ok(ip) = auth_host.parse::<IpAddr>() {
        return Some(SocketAddr::new(ip, ticket_port));
    }
    if let Some((host, port)) = parse_dial_addr(auth_host, ticket_port)
        && let Ok(ip) = host.parse::<IpAddr>()
    {
        return Some(SocketAddr::new(ip, port));
    }
    // Resolve hostname via `sys=<auth_host>` or `dom=<auth_host>` record.
    for rec in &records {
        if (has_kv(rec, "sys", auth_host) || has_kv(rec, "dom", auth_host))
            && let Some(ip_str) = find_kv(rec, "ip")
            && let Ok(ip) = ip_str.parse::<IpAddr>()
        {
            return Some(SocketAddr::new(ip, ticket_port));
        }
    }
    None
}

fn parse_ndb_records(text: &str) -> Vec<Vec<(String, String)>> {
    let mut records: Vec<Vec<(String, String)>> = Vec::new();
    let mut current: Vec<(String, String)> = Vec::new();
    for raw_line in text.lines() {
        // Strip `#` comments outside single quotes.
        let line = strip_ndb_comment(raw_line);
        if line.trim().is_empty() {
            continue;
        }
        let continuation = line.starts_with(' ') || line.starts_with('\t');
        if !continuation && !current.is_empty() {
            records.push(std::mem::take(&mut current));
        }
        if let Ok(tokens) = r9_cmdlib::tokenize(line.trim()) {
            for tok in tokens {
                if let Some((k, v)) = tok.split_once('=') {
                    current.push((k.to_string(), v.to_string()));
                }
            }
        }
    }
    if !current.is_empty() {
        records.push(current);
    }
    records
}

fn strip_ndb_comment(line: &str) -> &str {
    let mut in_quote = false;
    for (i, b) in line.bytes().enumerate() {
        match b {
            b'\'' => in_quote = !in_quote,
            b'#' if !in_quote => return &line[..i],
            _ => {}
        }
    }
    line
}

fn has_kv(rec: &[(String, String)], key: &str, val: &str) -> bool {
    rec.iter().any(|(k, v)| k == key && v == val)
}

fn find_kv<'a>(rec: &'a [(String, String)], key: &str) -> Option<&'a str> {
    rec.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn parses_plan9_dial_strings_and_cs_replies() {
        assert_eq!(parse_dial_addr("tcp!127.0.0.1!ticket", 567), Some(("127.0.0.1".into(), 567)));
        assert_eq!(parse_dial_addr("10.0.2.15!5670", 567), Some(("10.0.2.15".into(), 5670)));
        assert_eq!(parse_dial_addr("127.0.0.1", 567), Some(("127.0.0.1".into(), 567)));
        assert_eq!(
            parse_cs_reply("/net/tcp/clone 127.0.0.1!567\n"),
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 567))
        );
        assert_eq!(
            parse_cs_attr("authdom=DEMO-harvey auth=127.0.0.1\n", "auth"),
            Some("127.0.0.1".into())
        );
    }

    #[test]
    fn looks_up_authdom_and_sys_ip_from_ndb() {
        let ndb = "\
# local network database
auth=harvey authdom=DEMO-harvey
sys=harvey
\tip=127.0.0.1
tcp=ticket port=567
";
        assert_eq!(
            lookup_ndb_auth(ndb, "DEMO-harvey"),
            Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 567))
        );
        assert_eq!(lookup_ndb_auth(ndb, "other"), None);
    }
}
