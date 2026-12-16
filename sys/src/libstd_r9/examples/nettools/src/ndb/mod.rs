//! `ndb/` — the network database and its resolvers: the parser, the
//! connection server, RFC 1035 DNS, and the query tools.

pub mod cs;
pub mod dns;
pub mod parse;
pub mod serve;

use std::io::{self, BufRead, Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::path::PathBuf;

use r9_9p::postmount;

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

/// The suffix `-x netmtpt` gives a service's name: the mount point with
/// each `/` a `_` (cs.c and dns.c `setext`).
pub fn net_ext(netmtpt: Option<&str>) -> String {
    netmtpt.map(|m| m.replace('/', "_")).unwrap_or_default()
}

/// Where `cs` and `dns` post and mount: `/srv/<name><ext>` and the
/// network's mount point (default `/net`), `MAFTER` (`mountinit`).  cs.c
/// posts `create(OWRITE|ORCLOSE, 0666)`, held by the server; dns.c
/// `create(OWRITE, 0666)`, closed, so `/srv/dns` outlives the process.
pub fn net_post(name: &str, netmtpt: Option<&str>) -> postmount::Post {
    let srvname = format!("{name}{}", net_ext(netmtpt));
    let posting = match name {
        "dns" => postmount::Posting::Lasting(0o666),
        _ => postmount::Posting::Held(0o666),
    };
    postmount::Post::new(Some(&srvname), Some(netmtpt.unwrap_or("/net")), postmount::MAFTER)
        .posting(posting)
}

fn finish(tool: &str, outcome: Result<(), String>, stderr: &mut dyn Write) -> i32 {
    match outcome {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "{tool}: {e}");
            1
        }
    }
}

/// cs.c's `unmount(servefile, mntpt); remove(servefile)`: a restarted
/// cs replaces the one before it.
#[cfg(target_os = "r9")]
fn retire(post: &postmount::Post) {
    if let (Some(name), Some(mtpt)) = (&post.srvname, &post.mtpt) {
        let srv = std::path::Path::new("/srv").join(name);
        let _ = std::os::r9::unmount(Some(&srv), std::path::Path::new(mtpt));
        let _ = std::fs::remove_file(&srv);
    }
}

#[cfg(not(target_os = "r9"))]
fn retire(_post: &postmount::Post) {}

/// `cs [-4dn] [-f dbfile] [-x netmtpt] [-a addr]`: cs.c's connection
/// server, posted as `/srv/cs` and mounted `MAFTER` on `/net` (`-x`
/// another network, posted `cs<ext>`); the caller returns once mounted.
/// `-n` only reads the database.  `-a addr` is r9's: 9P on a TCP
/// listener in the foreground instead.
pub fn cmd_cs(args: &[String], stderr: &mut dyn Write) -> i32 {
    let (child, args) = postmount::split_child(args);
    let a = match Args::parse(args, "fax") {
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
    if let Some(child) = child {
        let served = postmount::serve_child(&child, |conn| serve::serve(conn, query));
        return finish("cs", served, stderr);
    }
    if let Some(addr) = a.value('a') {
        return serve_tcp_9p(addr, query, stderr);
    }
    if a.has('n') {
        return 0;
    }
    let post = net_post("cs", a.value('x'));
    retire(&post);
    finish("cs", postmount::start_tool(&post, "cs", crate::canonical, args), stderr)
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

/// One request on a query file (`/net/cs`, `/net/dns`): write it at
/// the start, rewind, and read back every answer.
fn ask(file: &mut std::fs::File, request: &str) -> io::Result<Vec<String>> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let n = file.write(request.as_bytes())?;
    if n != request.len() {
        return Err(io::Error::other("short write"));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut answers = Vec::new();
    let mut buf = vec![0u8; 8192];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(answers);
        }
        let text = String::from_utf8_lossy(&buf[..n]);
        answers.push(text.strip_suffix('\n').unwrap_or(&text).to_string());
    }
}

fn open_rdwr(path: &str) -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new().read(true).write(true).open(path)
}

/// `csquery [-s] [server [addr ...]]`: csquery.c, a client of the
/// connection server's file (default `/net/cs`).  Each addr is asked and
/// its answers printed; with none, lines from standard input after a
/// `> ` prompt.  `-s` prints nothing: the status alone tells.
pub fn cmd_csquery(
    args: &[String],
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let a = match Args::parse(args, "") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "csquery: {e}");
            return 2;
        }
    };
    if a.flags().any(|flag| flag != 's') {
        let _ = writeln!(stderr, "usage: ndb/csquery [/net/cs [addr...]]");
        return 2;
    }
    let statusonly = a.has('s');
    let server = a.operand(0).unwrap_or("/net/cs");
    let query = |request: &str, stdout: &mut dyn Write, stderr: &mut dyn Write| {
        let mut file = match open_rdwr(server) {
            Ok(file) => file,
            Err(e) => {
                let _ = writeln!(stderr, "csquery: cannot open {server}: {e}");
                return Err(());
            }
        };
        match ask(&mut file, request) {
            Ok(answers) => {
                if !statusonly {
                    for answer in answers {
                        let _ = writeln!(stdout, "{answer}");
                    }
                }
                Ok(true)
            }
            Err(e) => {
                if !statusonly {
                    let _ = writeln!(stderr, "translating {request}: {e}");
                }
                Ok(false)
            }
        }
    };
    if a.operands.len() > 1 {
        let mut status = 0;
        for request in &a.operands[1..] {
            match query(request, stdout, stderr) {
                Ok(true) => {}
                Ok(false) => status = 1,
                Err(()) => return 1,
            }
        }
        return status;
    }
    let mut line = String::new();
    loop {
        let _ = write!(stdout, "> ");
        let _ = stdout.flush();
        line.clear();
        if stdin.read_line(&mut line).unwrap_or(0) == 0 {
            return 0;
        }
        if query(line.trim_end_matches('\n'), stdout, stderr).is_err() {
            return 1;
        }
    }
}

/// dnsquery.c's request: a bare name asks `ip`, a bare address `ptr`,
/// and a `ptr` not already under `.arpa` is turned into in-addr.arpa.
pub fn dnsquery_request(line: &str) -> String {
    let mut line = line.to_string();
    if !line.contains(' ') {
        if line.parse::<crate::addr::Ip>().is_ok() {
            line.push_str(" ptr");
        } else {
            line.push_str(" ip");
        }
    }
    if line.len() > 4 && line.ends_with(" ptr") && !line.to_ascii_lowercase().contains(".arpa") {
        let host = &line[..line.len() - 4];
        let reversed: Vec<&str> = host.split('.').rev().collect();
        line = format!("{}.in-addr.arpa ptr", reversed.join("."));
    }
    line
}

/// `dnsquery [-x] [dns-mount-point]`: dnsquery.c, a client of `/net/dns`.
/// When the file is not there it mounts `/srv/dns` before `/net` (`-x`:
/// `/srv/dns_net.alt` on `/net.alt`); a mount point operand turns that
/// off.  Each line of standard input is asked after a `> ` prompt.
pub fn cmd_dnsquery(
    args: &[String],
    stdin: &mut dyn BufRead,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let a = match Args::parse(args, "") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "dnsquery: {e}");
            return 2;
        }
    };
    if a.flags().any(|flag| flag != 'x') || a.operands.len() > 1 {
        let _ = writeln!(stderr, "usage: dnsquery [-x] [dns-mount-point]");
        return 2;
    }
    let (mut mtpt, dns, srv) = if a.has('x') {
        ("/net.alt", "/net.alt/dns", "/srv/dns_net.alt")
    } else {
        ("/net", "/net/dns", "/srv/dns")
    };
    let domount = a.operands.is_empty();
    if let Some(operand) = a.operand(0) {
        mtpt = operand;
    }
    let mut file = match open_rdwr(dns) {
        Ok(file) => file,
        Err(e) if !domount => {
            let _ = writeln!(stderr, "dnsquery: can't open {dns}: {e}");
            return 1;
        }
        Err(_) => match mount_dns(srv, mtpt).and_then(|()| open_rdwr(dns).map_err(|e| e.to_string())) {
            Ok(file) => file,
            Err(e) => {
                let _ = writeln!(stderr, "dnsquery: {e}");
                return 1;
            }
        },
    };
    let mut line = String::new();
    loop {
        let _ = write!(stdout, "> ");
        let _ = stdout.flush();
        line.clear();
        if stdin.read_line(&mut line).unwrap_or(0) == 0 {
            return 0;
        }
        let request = line.trim();
        if request.is_empty() {
            continue;
        }
        match ask(&mut file, &dnsquery_request(request)) {
            Ok(answers) => {
                for answer in answers {
                    let _ = writeln!(stdout, "{answer}");
                }
            }
            Err(e) => {
                let _ = writeln!(stdout, "!{e}");
            }
        }
    }
}

#[cfg(target_os = "r9")]
fn mount_dns(srv: &str, mtpt: &str) -> Result<(), String> {
    use std::os::fd::AsFd;
    use std::os::r9::{MountFlags, mount};
    let fd = open_rdwr(srv).map_err(|e| format!("can't open {srv}: {e}"))?;
    mount(fd.as_fd(), None, std::path::Path::new(mtpt), MountFlags::MBEFORE, "")
        .map_err(|e| format!("can't mount({srv}, {mtpt}): {e}"))
}

#[cfg(not(target_os = "r9"))]
fn mount_dns(srv: &str, mtpt: &str) -> Result<(), String> {
    Err(format!("can't mount({srv}, {mtpt}): mounting is an r9 target's"))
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

/// `dns [-FnorRst] [-a maxage] [-f dbfile] [-N target] [-T forwip]
/// [-x netmtpt] [-z program] [-1]`: dns.c's resolver.  `/net/dns` is
/// served on a pipe posted as `/srv/dns` and mounted `MAFTER` on `/net`
/// (`-x` another network, `dns<ext>`); a second instance is refused.
/// `-s` also answers UDP (r9: on 127.0.0.1:53, or the address `-a`
/// names when it is not a maxage number); `-T` is the upstream
/// resolver.  `-1` is r9's: answer one UDP packet in the foreground.
pub fn cmd_dns(args: &[String], stderr: &mut dyn Write) -> i32 {
    let (child, args) = postmount::split_child(args);
    let a = match Args::parse(args, "afNTxz") {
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
    let upstream = a.value('T').map(str::to_string);
    let udp_addr = a.value('a').filter(|v| !v.chars().all(|c| c.is_ascii_digit()));
    let serve_udp = a.has('s') || udp_addr.is_some();
    let udp_addr = udp_addr.unwrap_or("127.0.0.1:53").to_string();
    if a.has('1') {
        return udp_serve(&db, &udp_addr, upstream.as_deref(), true, stderr);
    }
    if let Some(child) = child {
        if serve_udp {
            let db = db.clone();
            let upstream = upstream.clone();
            std::thread::spawn(move || {
                udp_serve(&db, &udp_addr, upstream.as_deref(), false, &mut io::stderr())
            });
        }
        let file = dns::DnsFile::new(db, upstream.into_iter().collect());
        let served = postmount::serve_child(&child, |conn| serve::serve(conn, file));
        return finish("dns", served, stderr);
    }
    let post = net_post("dns", a.value('x'));
    finish("dns", postmount::start_tool(&post, "dns", crate::canonical, args), stderr)
}

/// The UDP resolver service: each query answered from the database, or
/// forwarded upstream.
fn udp_serve(
    db: &parse::Database,
    addr: &str,
    upstream: Option<&str>,
    one: bool,
    stderr: &mut dyn Write,
) -> i32 {
    let sock = match UdpSocket::bind(addr) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "dns: bind {addr}: {e}");
            return 1;
        }
    };
    let mut buf = vec![0u8; 4096];
    loop {
        let (n, from) = match sock.recv_from(&mut buf) {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(stderr, "dns: recv: {e}");
                return 1;
            }
        };
        match answer_packet(db, &buf[..n], upstream) {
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
        "csquery" => cmd_csquery(args, stdin, stdout, stderr),
        "dnsquery" => cmd_dnsquery(args, stdin, stdout, stderr),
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
    fn cs_and_dns_post_and_mount_as_the_donor() {
        let a = postmount::MAFTER;
        let held = postmount::Posting::Held(0o666);
        let lasting = postmount::Posting::Lasting(0o666);
        let cs = postmount::Post::new(Some("cs"), Some("/net"), a).posting(held);
        assert_eq!(net_post("cs", None), cs);
        assert_eq!(net_post("cs", None).child().marker(), "--child=666/cs");
        let dns = postmount::Post::new(Some("dns"), Some("/net"), a).posting(lasting);
        assert_eq!(net_post("dns", None), dns);
        assert_eq!(net_post("dns", None).child().marker(), "--child");
        assert_eq!(
            net_post("cs", Some("/net.alt")),
            postmount::Post::new(Some("cs_net.alt"), Some("/net.alt"), a).posting(held)
        );
    }

    #[test]
    fn cs_dash_n_only_reads_the_database_and_never_serves_stdio() {
        let dir = std::env::temp_dir().join(format!("nettools-cs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("local");
        std::fs::write(&f, "ip=10.0.0.1 sys=host\n").unwrap();
        let db = f.to_string_lossy().to_string();
        let mut err = Vec::new();
        assert_eq!(cmd_cs(&["-n".into(), "-f".into(), db.clone()], &mut err), 0);
        // without -n the host refuses to post and mount rather than read 9P from stdin
        let mut err = Vec::new();
        assert_eq!(cmd_cs(&["-f".into(), db], &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("-i"), "{}", String::from_utf8_lossy(&err));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn csquery_writes_the_request_and_reads_the_answers_back() {
        let dir = std::env::temp_dir().join(format!("nettools-csq-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("cs");
        std::fs::write(&f, "").unwrap();
        let server = f.to_string_lossy().to_string();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut input = std::io::Cursor::new(Vec::new());
        let args = [server.clone(), "tcp!a!b".into()];
        assert_eq!(cmd_csquery(&args, &mut input, &mut out, &mut err), 0);
        assert_eq!(String::from_utf8_lossy(&out), "tcp!a!b\n");
        let mut out = Vec::new();
        let mut input = std::io::Cursor::new(b"net!x!y\n".to_vec());
        assert_eq!(cmd_csquery(std::slice::from_ref(&server), &mut input, &mut out, &mut err), 0);
        assert_eq!(String::from_utf8_lossy(&out), "> net!x!y\n> ");
        let missing = dir.join("none").to_string_lossy().to_string();
        let args = [missing, "tcp!a!b".into()];
        assert_eq!(cmd_csquery(&args, &mut input, &mut Vec::new(), &mut err), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dnsquery_asks_as_the_donor() {
        assert_eq!(dnsquery_request("example.com"), "example.com ip");
        assert_eq!(dnsquery_request("example.com mx"), "example.com mx");
        assert_eq!(dnsquery_request("10.1.2.3"), "3.2.1.10.in-addr.arpa ptr");
        assert_eq!(dnsquery_request("3.2.1.10.in-addr.arpa ptr"), "3.2.1.10.in-addr.arpa ptr");
        let mut err = Vec::new();
        let mut input = std::io::Cursor::new(Vec::new());
        assert_eq!(cmd_dnsquery(&["-z".into()], &mut input, &mut Vec::new(), &mut err), 2);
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
