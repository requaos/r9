//! `ndb/` — the network database and its resolvers: the parser, the
//! connection server, RFC 1035 DNS, and the query tools.

pub mod cs;
pub mod dns;
pub mod parse;
pub mod serve;

use std::io::{self, BufRead, Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::path::PathBuf;

use crate::cli::{number, Args};
use crate::netio::{clone_conv, NetFs, RealNet};

/// `query [-am] [-f ndbfile] attr value [returned-attr [reps]]`
pub fn cmd_query(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "query: {e}");
            return 2;
        }
    };
    let db = match open_cli(&a, stderr) {
        Some(db) => db,
        None => return 1,
    };
    let Some(attr) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: query [-am] [-f ndbfile] attr value [returned-attr [reps]]");
        return 2;
    };
    let Some(val) = a.operand(1) else {
        let _ = writeln!(stderr, "usage: query [-am] [-f ndbfile] attr value [returned-attr [reps]]");
        return 2;
    };
    let rattr = a.operand(2);
    let reps = a.operand(3).and_then(|s| number(s).ok()).unwrap_or(1) as usize;
    let mut matched = false;
    match rattr {
        Some(r) if !a.has('a') => {
            if let Some(v) = db.get_value(attr, val, r) {
                matched = true;
                if a.has('m') {
                    for v in db.get_values(attr, val, r).into_iter().take(reps) {
                        let _ = writeln!(stdout, "{v}");
                    }
                } else {
                    let _ = writeln!(stdout, "{v}");
                }
            }
        }
        Some(r) => {
            for t in db.search(attr, val) {
                let vals: Vec<&str> = t.values(r).collect();
                if vals.is_empty() {
                    continue;
                }
                matched = true;
                for v in vals.into_iter().take(if a.has('m') { usize::MAX } else { 1 }) {
                    let _ = writeln!(stdout, "{v}");
                }
            }
        }
        None => {
            for t in db.search(attr, val) {
                matched = true;
                let pairs: Vec<String> =
                    t.pairs.iter().map(|p| format!("{}={} ", p.attr, p.val)).collect();
                let _ = writeln!(stdout, "{}", pairs.concat().trim_end());
            }
        }
    }
    if matched {
        0
    } else {
        1
    }
}

/// `ipquery [-f ndb-root] attr value rattribute...`
pub fn cmd_ipquery(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "ipquery: {e}");
            return 2;
        }
    };
    if a.operands.len() < 3 {
        let _ = writeln!(stderr, "usage: ipquery [-f ndb-root] attr value rattribute...");
        return 2;
    }
    let db = match open_cli(&a, stderr) {
        Some(db) => db,
        None => return 1,
    };
    let out = db.ipinfo(&a.operands[0], &a.operands[1], &a.operands[2..]);
    if out.is_empty() {
        let _ = writeln!(stderr, "ipquery: no match");
        return 1;
    }
    let line: Vec<String> = out.iter().map(|(k, v)| format!("{k}={v} ")).collect();
    let _ = writeln!(stdout, "{}", line.concat().trim_end());
    0
}

fn open_cli(a: &Args, stderr: &mut dyn Write) -> Option<parse::Database> {
    let path = a.value('f').map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/lib/ndb/local"));
    match parse::Database::open(&path) {
        Ok(db) => Some(db),
        Err(e) => {
            let _ = writeln!(stderr, "ndb: {path:?}: {e}");
            None
        }
    }
}

/// `mkhash file attribute`: a text index over one attribute, the portable
/// shape of the on-disk hash `mkhash` writes for libndb.
pub fn cmd_mkhash(args: &[String], stdout: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "") {
        Ok(a) => a,
        Err(_) => return 2,
    };
    if a.operands.len() != 2 {
        let _ = writeln!(stdout, "usage: mkhash file attribute");
        return 2;
    }
    let Ok(db) = parse::Database::open(&a.operands[0]) else {
        let _ = writeln!(stdout, "mkhash: cannot open {}", a.operands[0]);
        return 1;
    };
    let attr = &a.operands[1];
    for t in &db.tuples {
        for p in &t.pairs {
            if p.attr == *attr {
                let _ = writeln!(stdout, "{}\t{}\t{}", p.val, p.line, t.render().trim_end());
            }
        }
    }
    0
}

fn is_ip(s: &str) -> bool {
    s.parse::<crate::addr::Ip>().is_ok()
}

fn is_domain(s: &str) -> bool {
    s.contains('.') && s.chars().any(|c| c.is_ascii_alphabetic())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

/// `mkdb`: normalise a stream of entries, inferring the bare first field's
/// attribute (`ip=`, `dom=` or `sys=`).
pub fn cmd_mkdb(_args: &[String], stdin: &mut dyn BufRead, stdout: &mut dyn Write) -> i32 {
    let mut tuple: Vec<String> = Vec::new();
    let flush = |tuple: &mut Vec<String>, out: &mut dyn Write| {
        if tuple.is_empty() {
            return;
        }
        for (i, field) in tuple.iter().enumerate() {
            let text = if !field.contains('=') && !field.starts_with('#') {
                let attr = if is_ip(field) {
                    "ip"
                } else if is_domain(field) {
                    "dom"
                } else {
                    "sys"
                };
                format!("{}{attr}={field}", if i == 0 { "" } else { "\t" })
            } else if i == 0 {
                field.clone()
            } else {
                format!("\t{field}")
            };
            let _ = writeln!(out, "{text}");
        }
        tuple.clear();
    };
    for line in stdin.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            flush(&mut tuple, stdout);
            continue;
        }
        let fields: Vec<String> = line.split_whitespace().map(str::to_string).collect();
        if line.starts_with(|c: char| !c.is_whitespace()) {
            flush(&mut tuple, stdout);
        }
        tuple.extend(fields);
    }
    flush(&mut tuple, stdout);
    0
}

/// `mkhosts [domain] [file...]`: hosts(5) lines from the `ip`/`sys`/`dom`
/// tuples of one domain.
pub fn cmd_mkhosts(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "") {
        Ok(a) => a,
        Err(_) => return 2,
    };
    let domain = a.operand(0).unwrap_or("local");
    let files: Vec<String> = if a.operands.len() > 1 {
        a.operands[1..].to_vec()
    } else {
        vec!["/lib/ndb/local".into()]
    };
    for f in files {
        let Ok(db) = parse::Database::open(&f) else {
            let _ = writeln!(stderr, "mkhosts: cannot open {f}");
            continue;
        };
        for t in &db.tuples {
            let Some(ip) = t.get("ip") else { continue };
            if !t.values("dom").any(|d| d.ends_with(&format!(".{domain}")) || d == domain) {
                continue;
            }
            let mut names: Vec<&str> = t.values("dom").collect();
            names.extend(t.values("sys"));
            let _ = writeln!(stdout, "{ip}\t{}", names.join(" "));
        }
    }
    0
}

/// `inform [-x netmtpt]`: publish the stack's local addresses as NDB
/// tuples, appended to `/net/ndb`.
pub fn cmd_inform(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "x") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "inform: {e}");
            return 2;
        }
    };
    let root = a.value('x').unwrap_or("/net");
    let mut net = RealNet::new(root);
    let protos = match net.list("ipifc") {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(stderr, "inform: {root}/ipifc: {e}");
            return 1;
        }
    };
    let mut tuples = String::new();
    for conv in protos {
        if !conv.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let path = format!("ipifc/{conv}/local");
        let Ok(text) = net.read_str(&path) else { continue };
        for line in text.lines() {
            let addr = line.split_whitespace().next().unwrap_or("");
            if addr.parse::<crate::addr::Ip>().is_ok() {
                tuples.push_str(&format!("ip={addr} sys={}\n", hostname()));
            }
        }
    }
    if tuples.is_empty() {
        let _ = writeln!(stderr, "inform: no configured addresses");
        return 1;
    }
    let _ = stdout.write_all(tuples.as_bytes());
    if let Err(e) = net.write_str("ndb", &tuples) {
        let _ = writeln!(stderr, "inform: /net/ndb: {e}");
        return 1;
    }
    0
}

fn hostname() -> String {
    std::env::var("site").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "r9".into())
}

/// `cs [-f db] [-d] [-a addr]`: serve the connection server's 9P file.
pub fn cmd_cs(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "fa") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "cs: {e}");
            return 2;
        }
    };
    let db = match open_cli(&a, stderr) {
        Some(db) => db,
        None => return 1,
    };
    let mut query = cs::Cs::new(db, hostname());
    query.debug = a.has('d');
    if let Some(addr) = a.value('a') {
        return serve_tcp_9p(addr, query, stderr);
    }
    let mut stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    let mut conn = Duplex { input: &mut stdin, output: &mut stdout };
    match serve::serve(&mut conn, query) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "cs: {e}");
            1
        }
    }
}

struct Duplex<'a> {
    input: &'a mut dyn Read,
    output: &'a mut dyn Write,
}

impl Read for Duplex<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Duplex<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn serve_tcp_9p<Q: serve::Query + Clone>(addr: &str, query: Q, stderr: &mut dyn Write) -> i32 {
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "cs: listen {addr}: {e}");
            return 1;
        }
    };
    for conn in listener.incoming() {
        match conn {
            Ok(mut stream) => {
                let q = query.clone();
                if let Err(e) = serve::serve(&mut stream, q) {
                    let _ = writeln!(stderr, "cs: {e}");
                }
            }
            Err(e) => {
                let _ = writeln!(stderr, "cs: accept: {e}");
                return 1;
            }
        }
    }
    0
}

/// `csquery [-f db] addr...`: translate dial strings and print the answers.
pub fn cmd_csquery(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "csquery: {e}");
            return 2;
        }
    };
    let db = match open_cli(&a, stderr) {
        Some(db) => db,
        None => return 1,
    };
    let cs = cs::Cs::new(db, hostname());
    if a.operands.is_empty() {
        let mut stdin = io::stdin().lock();
        let mut line = String::new();
        while stdin.read_line(&mut line).unwrap_or(0) > 0 {
            let request = line.trim_end().to_string();
            match cs.translate(&request) {
                Ok(ts) => for t in ts {
                    let _ = writeln!(stdout, "{}", t.text());
                },
                Err(e) => {
                    let _ = writeln!(stderr, "csquery: {request}: {e}");
                }
            }
            line.clear();
        }
        return 0;
    }
    let mut status = 0;
    for request in &a.operands {
        match cs.translate(request) {
            Ok(ts) => for t in ts {
                let _ = writeln!(stdout, "{}", t.text());
            },
            Err(e) => {
                let _ = writeln!(stderr, "csquery: {request}: {e}");
                status = 1;
            }
        }
    }
    status
}

/// `dnsquery [-f db] [-s server] name [type]`: ask the local database,
/// then the resolver.
pub fn cmd_dnsquery(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "fs") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "dnsquery: {e}");
            return 2;
        }
    };
    let Some(name) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: dnsquery [-f db] [-s server] name [type]");
        return 2;
    };
    let qtype = dns::type_number(a.operand(1).unwrap_or("A")).unwrap_or(dns::TYPE_A);
    let db = match open_cli(&a, stderr) {
        Some(db) => db,
        None => return 1,
    };
    let servers: Vec<String> = a
        .value('s')
        .map(|s| s.split(',').map(str::to_string).collect())
        .unwrap_or_default();
    let file = dns::DnsFile::new(db, servers);
    match file.answer_name(name, qtype) {
        Ok(records) => {
            for r in records {
                let _ = writeln!(stdout, "{}", r.text());
            }
            0
        }
        Err(e) => {
            let _ = writeln!(stderr, "dnsquery: {name}: {e}");
            1
        }
    }
}

/// `dnsdebug [-f db] [-r] [@server] domain [type]`: the resolver's view,
/// with the raw header fields when `-r` is asked for.
pub fn cmd_dnsdebug(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "dnsdebug: {e}");
            return 2;
        }
    };
    let mut operands = a.operands.clone();
    let mut server = None;
    if let Some(first) = operands.first()
        && let Some(s) = first.strip_prefix('@') {
            server = Some(s.to_string());
            operands.remove(0);
        }
    let Some(name) = operands.first() else {
        let _ = writeln!(stderr, "usage: dnsdebug [-f db] [-r] [@server] domain [type]");
        return 2;
    };
    let qtype = dns::type_number(operands.get(1).map(String::as_str).unwrap_or("A")).unwrap_or(dns::TYPE_A);
    let db = match open_cli(&a, stderr) {
        Some(db) => db,
        None => return 1,
    };
    let records = dns::db_answer(&db, name, qtype);
    if records.is_empty() {
        if a.has('r') || server.is_some() {
            let servers =
                server.map(|s| vec![s]).unwrap_or_else(|| vec!["127.0.0.1".into()]);
            let mut r = dns::Resolver::new(servers, dns::UdpTransport::new());
            match r.resolve(name, qtype) {
                Ok(msg) => {
                    let _ = writeln!(stdout, "id {} flags 0x{:04x} qd {} an {}", msg.id, msg.flags, msg.questions.len(), msg.answers.len());
                    for rec in msg.answers {
                        let _ = writeln!(stdout, "{}", rec.text());
                    }
                    return 0;
                }
                Err(e) => {
                    let _ = writeln!(stderr, "dnsdebug: {name}: {e}");
                    return 1;
                }
            }
        }
        let _ = writeln!(stderr, "dnsdebug: name does not exist: {name}");
        return 1;
    }
    for r in records {
        let _ = writeln!(stdout, "{}", r.text());
    }
    0
}

/// Answer one DNS query packet from the database, forwarding when it has
/// no answer and `upstream` is given.
pub fn answer_packet(db: &parse::Database, packet: &[u8], upstream: Option<&str>) -> Result<Vec<u8>, String> {
    let query = dns::Message::decode(packet)?;
    if query.is_response() {
        return Err("a response is not a query".into());
    }
    let Some(q) = query.questions.first() else {
        return Err("query has no question".into());
    };
    let mut answers = dns::db_answer(db, &q.name, q.qtype);
    if answers.is_empty() {
        if let Some(server) = upstream {
            let mut r = dns::Resolver::new(vec![server.into()], dns::UdpTransport::new());
            let mut forwarded = r.resolve(&q.name, q.qtype)?;
            forwarded.id = query.id;
            return forwarded.encode();
        }
        let msg = dns::Message::response(&query, Vec::new(), 3);
        return msg.encode();
    }
    answers.sort_by_key(|r| r.rtype);
    dns::Message::response(&query, answers, 0).encode()
}

/// `dns [-f db] [-s upstream] [-a addr] [-1]`: the UDP resolver service.
pub fn cmd_dns(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "fsa") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "dns: {e}");
            return 2;
        }
    };
    let db = match open_cli(&a, stderr) {
        Some(db) => db,
        None => return 1,
    };
    let addr = a.value('a').unwrap_or("127.0.0.1:53");
    let upstream = a.value('s');
    let sock = match UdpSocket::bind(addr) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "dns: bind {addr}: {e}");
            return 1;
        }
    };
    let one = a.has('1');
    let mut buf = vec![0u8; 4096];
    loop {
        let (n, from) = match sock.recv_from(&mut buf) {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(stderr, "dns: recv: {e}");
                return 1;
            }
        };
        match answer_packet(&db, &buf[..n], upstream) {
            Ok(reply) => {
                let _ = sock.send_to(&reply, from);
            }
            Err(e) => {
                let _ = writeln!(stderr, "dns: {from}: {e}");
            }
        }
        if one {
            return 0;
        }
    }
}

/// `dnstcp [-f db] [-s upstream] [-a addr] [-1]`: RFC 1035 over TCP.
pub fn cmd_dnstcp(args: &[String], stderr: &mut dyn Write) -> i32 {
    use std::io::Read as _;
    let a = match Args::parse(args, "fsa") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "dnstcp: {e}");
            return 2;
        }
    };
    let db = match open_cli(&a, stderr) {
        Some(db) => db,
        None => return 1,
    };
    let addr = a.value('a').unwrap_or("127.0.0.1:53");
    let upstream = a.value('s');
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "dnstcp: bind {addr}: {e}");
            return 1;
        }
    };
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let mut len = [0u8; 2];
        if stream.read_exact(&mut len).is_err() {
            continue;
        }
        let mut q = vec![0u8; u16::from_be_bytes(len) as usize];
        if stream.read_exact(&mut q).is_err() {
            continue;
        }
        if let Ok(reply) = answer_packet(&db, &q, upstream)
            && let Ok(n) = u16::try_from(reply.len()) {
                let _ = stream.write_all(&n.to_be_bytes());
                let _ = stream.write_all(&reply);
            }
        if a.has('1') {
            return 0;
        }
    }
    0
}

/// `dhcpleases`-style access to the stack's interface table, shared by
/// `inform` and `netstat`.
pub fn local_addresses(net: &mut dyn NetFs) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    for name in net.list("ipifc")? {
        if !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let text = net.read_str(&format!("ipifc/{name}/local"))?;
        for line in text.lines() {
            if let Some(addr) = line.split_whitespace().next()
                && addr.parse::<crate::addr::Ip>().is_ok() {
                    out.push(addr.to_string());
                }
        }
    }
    Ok(out)
}

/// `6in4`'s tunnel control: the local and remote outer addresses.
pub fn clone_path(fs: &mut dyn NetFs, proto: &str) -> io::Result<String> {
    clone_conv(fs, proto)
}

/// Run one of the NDB tools; `None` when the name is not this family's.
pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Option<i32> {
    Some(match tool {
        "query" => cmd_query(args, stdout, stderr),
        "ipquery" => cmd_ipquery(args, stdout, stderr),
        "mkdb" => cmd_mkdb(args, stdin, stdout),
        "mkhash" => cmd_mkhash(args, stdout),
        "mkhosts" => cmd_mkhosts(args, stdout, stderr),
        "inform" => cmd_inform(args, stdout, stderr),
        "csquery" => cmd_csquery(args, stdout, stderr),
        "dnsquery" => cmd_dnsquery(args, stdout, stderr),
        "dnsdebug" => cmd_dnsdebug(args, stdout, stderr),
        "cs" => cmd_cs(args, stderr),
        "dns" => cmd_dns(args, stderr),
        "dnstcp" => cmd_dnstcp(args, stderr),
        _ => return None,
    })
}

/// The names this family answers to, for `-l`.
pub const TOOLS: &[&str] = &[
    "query", "ipquery", "mkdb", "mkhash", "mkhosts", "inform", "csquery", "dnsquery", "dnsdebug",
    "cs", "dns", "dnstcp",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_prints_a_value() {
        let dir = std::env::temp_dir().join(format!("nettools-ndb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("local");
        std::fs::write(&f, "ip=10.0.0.1 sys=host dom=host.lab\n").unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = cmd_query(&["-f".into(), f.to_string_lossy().into(), "sys".into(), "host".into(), "ip".into()], &mut out, &mut err);
        assert_eq!(code, 0);
        assert_eq!(out, b"10.0.0.1\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mkdb_infers_attributes() {
        let mut input = std::io::Cursor::new(b"10.0.0.1 host.lab host\n".to_vec());
        let mut out = Vec::new();
        assert_eq!(cmd_mkdb(&[], &mut input, &mut out), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("ip=10.0.0.1"), "{text}");
        assert!(text.contains("dom=host.lab"), "{text}");
        assert!(text.contains("sys=host"), "{text}");
    }

    #[test]
    fn dns_packet_answering() {
        let db = parse::Database::parse("ip=10.0.0.9 sys=mail dom=mail.lab\n").unwrap();
        let q = dns::Message::query(3, "mail.lab", dns::TYPE_A).encode().unwrap();
        let reply = answer_packet(&db, &q, None).unwrap();
        let msg = dns::Message::decode(&reply).unwrap();
        assert_eq!(msg.id, 3);
        assert_eq!(msg.answers.len(), 1);
    }
}
