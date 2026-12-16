//! The command-line faces of the upas tools.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use crate::addr::MailAddr;
use crate::alias::AliasDb;
use crate::bayes::{BayesDb, Class, scan, tokenize_message};
use crate::filter::{
    DeliverConfig, MailingList, Operation, PatternFile, check_token, deliver_message,
    filter_and_deliver, make_token, mlmgr, parse_filter_rules,
};
use crate::imap::{ImapServer, serve as serve_imap};
use crate::marshal::{Attachment, MessageBuilder};
use crate::mbox::{FileMailStore, MailStore};
use crate::misc::{sanitize, unescape};
use crate::nedmail::Nedmail;
use crate::news::{NewsFs, NewsSpool, NntpClient};
use crate::pop3::Pop3Client;
use crate::queue::{Queue, RetryPolicy};
use crate::rewrite::RewriteEngine;
use crate::send::{
    Delivery, ProcessRunner, SendConfig, SmtpDispatch, SpoolTransport, ensure_headers,
};
use crate::smtp::{ServerConfig, SmtpClient, run_session};
use crate::util::{now_unix, shell_quote};

/// Parsed command-line flags.
#[derive(Debug, Default)]
struct Flags {
    values: BTreeMap<char, String>,
    toggles: BTreeSet<char>,
    rest: Vec<String>,
}

impl Flags {
    fn value(&self, flag: char) -> Option<&str> {
        self.values.get(&flag).map(String::as_str)
    }

    fn toggle(&self, flag: char) -> bool {
        self.toggles.contains(&flag)
    }
}

fn parse_flags(tool: &str, args: &[String], with_value: &str, toggles: &str) -> Result<Flags, i32> {
    let mut flags = Flags::default();
    let mut at = 0;
    while at < args.len() {
        let arg = &args[at];
        at += 1;
        if arg == "--" {
            flags.rest.extend(args[at..].iter().cloned());
            break;
        }
        if arg == "-h" || arg == "--help" {
            usage(tool);
            return Err(0);
        }
        if let Some(rest) = arg.strip_prefix('-')
            && !rest.is_empty()
        {
            let mut chars = rest.chars();
            let Some(flag) = chars.next() else {
                flags.rest.push(arg.clone());
                continue;
            };
            let attached: String = chars.collect();
            if toggles.contains(flag) {
                flags.toggles.insert(flag);
                if !attached.is_empty() {
                    flags.rest.push(format!("-{attached}"));
                }
                continue;
            }
            if !with_value.contains(flag) {
                eprintln!("{tool}: unknown flag -{flag}");
                return Err(2);
            }
            let value = if attached.is_empty() {
                let Some(value) = args.get(at) else {
                    eprintln!("{tool}: -{flag} needs an argument");
                    return Err(2);
                };
                at += 1;
                value.clone()
            } else {
                attached
            };
            flags.values.insert(flag, value);
            continue;
        }
        flags.rest.push(arg.clone());
    }
    Ok(flags)
}

fn usage(tool: &str) {
    let text = match tool {
        "marshal" => "marshal [-s subject] [-f from] [-t to] [-c cc] [-a file] [recipient ...]",
        "send" => "send [-f sender] [-n] recipient ...",
        "smtp" => "smtp -s server[:port] -f sender recipient ...",
        "smtpd" => "smtpd [-p port] [-d mailroot]",
        "qer" => "qer [-q spool] [-f sender] recipient ...",
        "runq" => "runq [-q spool] [-p port]",
        "aliasmail" => "aliasmail [-n namefiles] [-f] name ...",
        "nedmail" => "nedmail [-f mailroot] [-m mailbox]",
        "pop3" => "pop3 (-s server|-S) [-u user] [-p pass] [-m mailbox] [-r number]",
        "imap4d" => "imap4d [-acpv] [-d site] [-r remotehost] [-s servername]",
        "deliver" => "deliver [-d mailbox] [-c command] [-f sender] [recipient]",
        "filter" => "filter [-h] [-b] [-f sender] recipient mailbox [regexp file] ...",
        "list" => "list add|check patternfile [address|file ...]",
        "token" => "token key [file]",
        "bayes" => "bayes [-d database] [-t spam|ham] [file ...]",
        "addhash" => "addhash [-d database] [-s|-h] file ...",
        "msgtok" => "msgtok [file ...]",
        "scanmail" => "scanmail [-d database] [-q]",
        "mlmgr" => "mlmgr [-d root] -c name | -a name address | -r name address",
        "mlowner" => "mlowner listfile [name]",
        "unesc" => "unesc",
        "vf" => "vf [-r]",
        "news" => "news -s server [-g group] [-a article] [-l]",
        "nntpfs" => "nntpfs [-a] [-s service] [-m mtpt] [-f spoolfile] [nntp.server]",
        _ => "",
    };
    println!("usage: {text}");
}

fn read_stdin() -> Result<Vec<u8>, i32> {
    let mut data = Vec::new();
    if let Err(error) = io::stdin().read_to_end(&mut data) {
        eprintln!("read: {error}");
        return Err(1);
    }
    Ok(data)
}

fn read_file_or_stdin(path: Option<&str>) -> Result<Vec<u8>, i32> {
    match path {
        Some(path) => fs::read(path).map_err(|error| {
            eprintln!("{path}: {error}");
            1
        }),
        None => read_stdin(),
    }
}

fn mail_root() -> PathBuf {
    PathBuf::from(std::env::var("R9_MAIL_ROOT").unwrap_or_else(|_| String::from("/mail/box")))
}

fn spool_root() -> PathBuf {
    PathBuf::from(std::env::var("R9_QUEUE_ROOT").unwrap_or_else(|_| String::from("/mail/queue")))
}

fn mailbox_from_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("/mail/box/")
        && let Some((user, _)) = rest.split_once('/')
    {
        return user.to_owned();
    }
    Path::new(path)
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| String::from("inbox"))
}

/// Run a tool.
pub fn dispatch(tool: &str, args: &[String]) -> i32 {
    match tool {
        "marshal" => marshal(args),
        "send" => send(args),
        "smtp" => smtp(args),
        "smtpd" => smtpd(args),
        "qer" => qer(args),
        "runq" => runq(args),
        "aliasmail" => aliasmail(args),
        "nedmail" => nedmail(args),
        "pop3" => pop3(args),
        "imap4d" => imap4d(args),
        "deliver" => deliver(args),
        "filter" => filter(args),
        "list" => list(args),
        "token" => token(args),
        "bayes" => bayes(args),
        "addhash" => addhash(args),
        "msgtok" => msgtok(args),
        "scanmail" => scanmail(args),
        "mlmgr" => mlmgr_cli(args),
        "mlowner" => mlowner(args),
        "unesc" => unesc(args),
        "vf" => vf(args),
        "news" => news(args),
        "nntpfs" => nntpfs(args),
        other => {
            eprintln!("upas-tools: unknown tool {other}");
            2
        }
    }
}

fn marshal(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("marshal", args, "sftca", "h") else { return 2 };
    let from = flags.value('f').unwrap_or("none");
    let mut builder = MessageBuilder::new(from);
    if let Some(subject) = flags.value('s') {
        builder = builder.subject(subject);
    }
    if let Some(to) = flags.value('t') {
        for recipient in to.split(',') {
            builder = builder.to(recipient.trim());
        }
    }
    if let Some(cc) = flags.value('c') {
        for recipient in cc.split(',') {
            builder = builder.cc(recipient.trim());
        }
    }
    for recipient in &flags.rest {
        builder = builder.to(recipient.clone());
    }
    let Ok(body) = read_stdin() else { return 1 };
    builder = builder.body(body);
    // -a may repeat; with_value cannot, so accept -a only once.
    if let Some(path) = flags.value('a') {
        match fs::read(path) {
            Ok(data) => builder = builder.attach(Attachment::new(path, data)),
            Err(error) => {
                eprintln!("marshal: {path}: {error}");
                return 1;
            }
        }
    }
    let mut out = io::stdout().lock();
    if out.write_all(&builder.build()).is_err() {
        return 1;
    }
    0
}

fn send(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("send", args, "f", "nh") else { return 2 };
    let config = SendConfig::from_env();
    let sender_text = flags
        .value('f')
        .map(str::to_owned)
        .unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| String::from("none")));
    let Some(sender) = MailAddr::parse(&sender_text) else {
        eprintln!("send: bad sender {sender_text}");
        return 2;
    };
    let recipients = crate::send::recipients(&flags.rest);
    if recipients.is_empty() {
        eprintln!("send: no recipients");
        return 2;
    }
    let Ok(raw) = read_stdin() else { return 1 };
    let raw = ensure_headers(&raw, &sender.address(), now_unix());
    let engine = config.engine(&sender.address());
    if flags.toggle('n') {
        let aliases = config.aliases();
        let mut resolver = AliasView(&aliases);
        for recipient in &recipients {
            for route in engine.route(recipient, &mut resolver, false) {
                println!("{} -> {route:?}", recipient.address());
            }
        }
        return 0;
    }
    let mut store = FileMailStore::new(&config.mail_root);
    let mut dispatch = SmtpDispatch::new(config.smtp_port, &config.hostname);
    let mut runner = ProcessRunner;
    let queue = Queue::new(&config.queue_root);
    let aliases = config.aliases();
    let mut delivery = Delivery {
        config: &config,
        store: &mut store,
        dispatch: &mut dispatch,
        runner: &mut runner,
        queue: &queue,
        engine: &engine,
        aliases: &aliases,
        now: now_unix(),
    };
    match delivery.send(&sender, &recipients, &raw) {
        Ok(report) => {
            for address in &report.delivered {
                println!("delivered {address}");
            }
            for address in &report.queued {
                println!("queued {address}");
            }
            for (address, reason) in &report.rejected {
                eprintln!("rejected {address}: {reason}");
            }
            if report.delivered.is_empty() && report.queued.is_empty() { 1 } else { 0 }
        }
        Err(error) => {
            eprintln!("send: {error}");
            1
        }
    }
}

struct AliasView<'a>(&'a AliasDb);

impl crate::rewrite::Resolver for AliasView<'_> {
    fn expand_alias(&mut self, name: &str) -> Vec<String> {
        if self.0.aliases().contains_key(&name.to_ascii_lowercase()) {
            self.0.expand(name)
        } else {
            Vec::new()
        }
    }

    fn translate(&mut self, name: &str) -> Vec<String> {
        self.0.translate_line(name)
    }
}

fn smtp(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("smtp", args, "sf", "h") else { return 2 };
    let Some(server) = flags.value('s').map(str::to_owned) else {
        eprintln!("smtp: -s server required");
        return 2;
    };
    let sender = flags.value('f').unwrap_or("none").to_owned();
    let recipients = flags.rest;
    if recipients.is_empty() {
        eprintln!("smtp: no recipients");
        return 2;
    }
    let Ok(raw) = read_stdin() else { return 1 };
    let address = if server.contains(':') { server.to_owned() } else { format!("{server}:25") };
    let Ok(stream) = TcpStream::connect(&address) else {
        eprintln!("smtp: cannot connect to {address}");
        return 1;
    };
    let mut client = SmtpClient::new(stream);
    match client.greet().and_then(|_| client.send_message(&sender, &recipients, &raw)) {
        Ok(()) => {
            let _ = client.quit();
            println!("sent");
            0
        }
        Err(error) => {
            eprintln!("smtp: {error}");
            1
        }
    }
}

fn smtpd(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("smtpd", args, "pd", "h") else { return 2 };
    let port: u16 = flags.value('p').and_then(|value| value.parse().ok()).unwrap_or(25);
    let root = flags.value('d').map(PathBuf::from).unwrap_or_else(mail_root);
    let mut config = ServerConfig::default();
    if let Ok(hostname) = std::env::var("R9_HOSTNAME") {
        config.hostname = hostname;
    }
    if let Ok(domains) = std::env::var("R9_LOCAL_DOMAINS") {
        for domain in domains.split(',') {
            config.local_domains.insert(domain.to_ascii_lowercase());
        }
    }
    let listener = match TcpListener::bind(("0.0.0.0", port)) {
        Ok(listener) => listener,
        Err(error) => {
            eprintln!("smtpd: bind: {error}");
            return 1;
        }
    };
    println!("smtpd: listening on {port}");
    let mut engine_config = SendConfig::new(&config.hostname, &root);
    engine_config.local_domains = config.local_domains.clone();
    let engine = engine_config.engine("postmaster");
    let aliases = AliasDb::new();
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let peer = stream.peer_addr().map(|address| address.ip().to_string()).unwrap_or_default();
        let Ok(clone) = stream.try_clone() else { continue };
        let reader = BufReader::new(clone);
        let mut store = FileMailStore::new(&root);
        let result = run_session(reader, stream, config.clone(), &peer, |envelope| {
            let mut resolver = AliasView(&aliases);
            for recipient in &envelope.recipients {
                let Some(address) = MailAddr::parse(recipient) else {
                    return Err(format!("bad recipient {recipient}"));
                };
                for route in engine.route(&address, &mut resolver, false) {
                    match route {
                        crate::rewrite::Route::Local(mailbox) => {
                            store
                                .append(
                                    &mailbox,
                                    &crate::util::from_line(&envelope.from, now_unix()),
                                    &envelope.data,
                                )
                                .map_err(|error| error.to_string())?;
                        }
                        crate::rewrite::Route::File(path) => {
                            store
                                .append(
                                    &mailbox_from_path(&path),
                                    &crate::util::from_line(&envelope.from, now_unix()),
                                    &envelope.data,
                                )
                                .map_err(|error| error.to_string())?;
                        }
                        crate::rewrite::Route::Reject(reason) => return Err(reason),
                        crate::rewrite::Route::Drop => {}
                        _ => return Err(String::from("relaying denied")),
                    }
                }
            }
            Ok(())
        });
        if let Err(error) = result {
            eprintln!("smtpd: session: {error}");
        }
    }
    0
}

fn qer(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("qer", args, "qf", "h") else { return 2 };
    let root = flags.value('q').map(PathBuf::from).unwrap_or_else(spool_root);
    let mut rest = flags.rest.clone();
    let positional = rest.len() >= 3 && rest[0].contains('/');
    if positional {
        // q-root description reply-to recipients...
        let _description = rest.remove(1);
        rest.remove(0);
    }
    let sender = flags.value('f').map(str::to_owned).unwrap_or_else(|| {
        if (positional && !rest.is_empty()) || (!positional && rest.len() >= 2) {
            rest.remove(0)
        } else {
            std::env::var("USER").unwrap_or_else(|_| String::from("none"))
        }
    });
    let recipients = rest;
    if recipients.is_empty() {
        eprintln!("qer: no recipients");
        return 2;
    }
    let Ok(raw) = read_stdin() else { return 1 };
    let data = if raw.starts_with(b"From ") {
        raw
    } else {
        let mut out = crate::util::from_line(&sender, now_unix()).into_bytes();
        out.push(b'\n');
        out.extend_from_slice(&raw);
        out
    };
    let queue = Queue::new(&root);
    match queue.enqueue(&sender, &recipients, &data) {
        Ok(id) => {
            println!("{id}");
            0
        }
        Err(error) => {
            eprintln!("qer: {error}");
            1
        }
    }
}

fn runq(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("runq", args, "qp", "h") else { return 2 };
    let root = flags.value('q').map(PathBuf::from).unwrap_or_else(spool_root);
    let port: u16 = flags.value('p').and_then(|value| value.parse().ok()).unwrap_or(25);
    let hostname = std::env::var("R9_HOSTNAME").unwrap_or_else(|_| String::from("r9"));
    let mut local = BTreeSet::new();
    local.insert(hostname.clone());
    local.insert(String::from("localhost"));
    if let Ok(domains) = std::env::var("R9_LOCAL_DOMAINS") {
        for domain in domains.split(',') {
            local.insert(domain.to_ascii_lowercase());
        }
    }
    let queue = Queue::new(&root);
    let mut dispatch = SmtpDispatch::new(port, hostname);
    let mut store = FileMailStore::new(mail_root());
    let mut transport = SpoolTransport {
        dispatch: &mut dispatch,
        store: &mut store,
        local_domains: local,
        mail_root: mail_root(),
        now: now_unix(),
    };
    match queue.run_due(now_unix(), &mut transport, &RetryPolicy::default()) {
        Ok(report) => {
            println!(
                "sent {} deferred {} failed {} waiting {}",
                report.sent, report.deferred, report.failed, report.waiting
            );
            0
        }
        Err(error) => {
            eprintln!("runq: {error}");
            1
        }
    }
}

fn aliasmail(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("aliasmail", args, "n", "fh") else { return 2 };
    let db = match flags.value('n') {
        Some(list) => AliasDb::load_lists(&[PathBuf::from(list)]).unwrap_or_default(),
        None => AliasDb::new(),
    };
    let mut out = io::stdout().lock();
    for name in &flags.rest {
        for line in db.translate_line(name) {
            let line = if flags.toggle('f') {
                match line.rsplit_once('@') {
                    Some((_, domain)) => domain.to_owned(),
                    None => line.split('!').next().unwrap_or(&line).to_owned(),
                }
            } else {
                line
            };
            let _ = writeln!(out, "{line}");
        }
    }
    0
}

fn nedmail(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("nedmail", args, "fm", "h") else { return 2 };
    let root = flags.value('f').map(PathBuf::from).unwrap_or_else(mail_root);
    let mailbox = flags
        .value('m')
        .map(str::to_owned)
        .unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| String::from("inbox")));
    let mut store = FileMailStore::new(root);
    let messages = match store.messages(&mailbox) {
        Ok(messages) => messages,
        Err(error) => {
            eprintln!("nedmail: {error}");
            return 1;
        }
    };
    let mut reader = Nedmail::new(mailbox, messages);
    let stdin = io::stdin();
    let mut out = io::stdout().lock();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        for reply in reader.execute(&line) {
            let _ = writeln!(out, "{reply}");
        }
        if reader.quitting() {
            break;
        }
    }
    if reader.quitting() {
        match reader.commit(&mut store) {
            Ok(removed) => {
                let _ = writeln!(out, "removed {removed} messages");
            }
            Err(error) => eprintln!("nedmail: {error}"),
        }
    }
    0
}

fn pop3(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("pop3", args, "supmr", "Sh") else { return 2 };
    if flags.toggle('S') {
        let user = flags.value('u').unwrap_or("glenda");
        let password = flags.value('p').unwrap_or("");
        let mailbox = flags
            .value('m')
            .map(str::to_owned)
            .unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| String::from("inbox")));
        let mut store = FileMailStore::new(mail_root());
        let stdin = io::stdin();
        let reader = BufReader::new(stdin.lock());
        let stdout = io::stdout();
        return match crate::pop3::serve(reader, stdout.lock(), &mut store, &mailbox, user, password)
        {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("pop3: {error}");
                1
            }
        };
    }
    let Some(server) = flags.value('s') else {
        eprintln!("pop3: -s server or -S required");
        return 2;
    };
    let address = if server.contains(':') { server.to_owned() } else { format!("{server}:110") };
    let Ok(stream) = TcpStream::connect(&address) else {
        eprintln!("pop3: cannot connect to {address}");
        return 1;
    };
    let mut client = Pop3Client::new(stream);
    let result = (|| -> Result<(), String> {
        client.greet().map_err(|error| error.to_string())?;
        client.user(flags.value('u').unwrap_or("glenda")).map_err(|error| error.to_string())?;
        client.pass(flags.value('p').unwrap_or("")).map_err(|error| error.to_string())?;
        if let Some(number) = flags.value('r').and_then(|value| value.parse::<usize>().ok()) {
            let raw = client.retr(number).map_err(|error| error.to_string())?;
            let mut out = io::stdout().lock();
            out.write_all(&raw).map_err(|error| error.to_string())?;
        } else {
            for (number, size) in client.list().map_err(|error| error.to_string())? {
                println!("{number} {size}");
            }
        }
        let _ = client.quit();
        Ok(())
    })();
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("pop3: {error}");
            1
        }
    }
}

fn imap4d(args: &[String]) -> i32 {
    use r9_cmdlib::auth::{FactotumRpc, Identity, live::LiveIdentity};
    use crate::imap::NoPlaintext;
    use crate::imap_auth::{FactotumLogin, Mode};

    let Ok(flags) = parse_flags("imap4d", args, "drs", "acpvh") else { return 2 };
    if flags.toggle('c') && flags.toggle('p') {
        eprintln!("imap4d: -c and -p are mutually exclusive");
        return 2;
    }
    let load = |user: &str| ImapServer::load_inbox(&mut FileMailStore::new(mail_root()), user).map_err(|e| e.to_string());
    let mut server = if flags.toggle('a') {
        let user = std::fs::read_to_string("/dev/user").unwrap_or_default();
        if let Err(error) = LiveIdentity.newns(&user, None) {
            eprintln!("imap4d: user login failed: {error}");
            return 1;
        }
        match load(&user) {
            Ok(boxes) => ImapServer::preauth(boxes),
            Err(error) => {
                eprintln!("imap4d: can't open user's mailbox: {error}");
                return 1;
            }
        }
    } else if flags.toggle('p') {
        ImapServer::new(Box::new(FactotumLogin::new(Mode::Cram, FactotumRpc::open, LiveIdentity, load)))
    } else if flags.toggle('c') {
        ImapServer::new(Box::new(FactotumLogin::new(Mode::ChallengeResponse, FactotumRpc::open, LiveIdentity, load)))
    } else {
        ImapServer::new(Box::new(NoPlaintext))
    };
    let mut store = FileMailStore::new(mail_root());
    let stdin = io::stdin();
    let reader = BufReader::new(stdin.lock());
    let stdout = io::stdout();
    match serve_imap(reader, stdout.lock(), &mut server, &mut store, "INBOX") {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("imap4d: {error}");
            1
        }
    }
}

fn deliver(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("deliver", args, "dcf", "h") else { return 2 };
    let config = DeliverConfig {
        sender: flags.value('f').unwrap_or("none").to_owned(),
        recipient: flags.rest.first().cloned().unwrap_or_else(|| String::from("inbox")),
        mailbox: flags.value('d').map(str::to_owned),
        command: flags.value('c').map(str::to_owned),
    };
    let Ok(raw) = read_stdin() else { return 1 };
    let mut store = FileMailStore::new(mail_root());
    let mut runner = ProcessRunner;
    match deliver_message(&config, &raw, &mut store, &mut runner) {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            0
        }
        Err(error) => {
            eprintln!("deliver: {error}");
            1
        }
    }
}

fn filter(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("filter", args, "f", "hbd") else { return 2 };
    if flags.rest.len() < 2 {
        eprintln!("filter: recipient and mailbox required");
        return 2;
    }
    let recipient = flags.rest[0].clone();
    let default_mailbox = mailbox_from_path(&flags.rest[1]);
    let rules = parse_filter_rules(&flags.rest[2..]);
    let config = DeliverConfig {
        sender: flags.value('f').unwrap_or("none").to_owned(),
        recipient,
        mailbox: Some(default_mailbox),
        command: None,
    };
    let Ok(raw) = read_stdin() else { return 1 };
    let mut store = FileMailStore::new(mail_root());
    match filter_and_deliver(
        &config,
        &rules,
        &raw,
        &mut store,
        flags.toggle('h'),
        flags.toggle('b'),
    ) {
        Ok(mailbox) => {
            println!("delivered to {mailbox}");
            0
        }
        Err(error) => {
            eprintln!("filter: {error}");
            1
        }
    }
}

fn list(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("list", args, "", "h") else { return 2 };
    if flags.rest.len() < 2 {
        eprintln!("list: add|check patternfile [address ...]");
        return 2;
    }
    let command = flags.rest[0].to_ascii_lowercase();
    let path = PathBuf::from(&flags.rest[1]);
    let mut patterns = PatternFile::load(&path).unwrap_or_default();
    let addresses = collect_addresses(&flags.rest[2..]);
    match command.as_str() {
        "check" => match patterns.check_all(&addresses) {
            Ok(()) => 0,
            Err(reason) => {
                println!("{reason}");
                1
            }
        },
        "add" => {
            let lines = patterns.add(&addresses);
            if let Err(error) = crate::filter::append_patterns(&path, &lines) {
                eprintln!("list: {error}");
                return 1;
            }
            println!("added {}", lines.len());
            0
        }
        _ => {
            eprintln!("list: unknown command {command}");
            2
        }
    }
}

fn collect_addresses(values: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for value in values {
        if let Ok(text) = fs::read_to_string(value) {
            for line in text.lines() {
                if let Some(address) = MailAddr::parse(line) {
                    out.push(address.address());
                }
            }
        } else if let Some(address) = MailAddr::parse(value) {
            out.push(address.address());
        }
    }
    out
}

fn token(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("token", args, "", "h") else { return 2 };
    let Some(key) = flags.rest.first() else {
        eprintln!("token: key required");
        return 2;
    };
    match flags.rest.len() {
        1 => {
            println!("{}", make_token(key, now_unix()));
            0
        }
        2 => match fs::read_to_string(&flags.rest[1]) {
            Ok(text) => {
                if check_token(key, &text, now_unix()) {
                    0
                } else {
                    eprintln!("no match");
                    1
                }
            }
            Err(error) => {
                eprintln!("token: {error}");
                1
            }
        },
        _ => {
            if check_token(key, &flags.rest[1], now_unix()) {
                0
            } else {
                eprintln!("no match");
                1
            }
        }
    }
}

fn bayes(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("bayes", args, "dt", "h") else { return 2 };
    let db_path = flags.value('d').map(PathBuf::from);
    let mut db = match db_path.as_ref() {
        Some(path) => BayesDb::load(path).unwrap_or_default(),
        None => BayesDb::new(),
    };
    let mut exit = 0;
    for file in &flags.rest {
        let Ok(raw) = fs::read(file) else {
            eprintln!("bayes: cannot read {file}");
            exit = 1;
            continue;
        };
        if let Some(class) = flags.value('t').and_then(Class::parse) {
            db.train_message(class, &raw);
        } else {
            let score = db.score(&tokenize_message(&raw));
            println!("{score:.6}");
            if score >= 0.9 {
                exit = 1;
            }
        }
    }
    if flags.rest.is_empty() {
        let Ok(raw) = read_stdin() else { return 1 };
        let score = db.score(&tokenize_message(&raw));
        println!("{score:.6}");
        if score >= 0.9 {
            exit = 1;
        }
    }
    if let Some(path) = db_path
        && let Err(error) = db.save(&path)
    {
        eprintln!("bayes: {error}");
        return 1;
    }
    exit
}

fn addhash(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("addhash", args, "d", "sh") else { return 2 };
    let path =
        flags.value('d').map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/mail/lib/bayes"));
    let class = if flags.toggle('h') { Class::Ham } else { Class::Spam };
    let mut db = BayesDb::load(&path).unwrap_or_default();
    for file in &flags.rest {
        match fs::read(file) {
            Ok(raw) => db.train_message(class, &raw),
            Err(error) => {
                eprintln!("addhash: {file}: {error}");
                return 1;
            }
        }
    }
    if flags.rest.is_empty() {
        let Ok(raw) = read_stdin() else { return 1 };
        db.train_message(class, &raw);
    }
    match db.save(&path) {
        Ok(()) => {
            println!("trained {}", class.name());
            0
        }
        Err(error) => {
            eprintln!("addhash: {error}");
            1
        }
    }
}

fn msgtok(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("msgtok", args, "", "h") else { return 2 };
    let mut out = io::stdout().lock();
    if flags.rest.is_empty() {
        let Ok(raw) = read_stdin() else { return 1 };
        for token in tokenize_message(&raw) {
            let _ = writeln!(out, "{token}");
        }
        return 0;
    }
    for file in &flags.rest {
        match fs::read(file) {
            Ok(raw) => {
                for token in tokenize_message(&raw) {
                    let _ = writeln!(out, "{token}");
                }
            }
            Err(error) => {
                eprintln!("msgtok: {file}: {error}");
                return 1;
            }
        }
    }
    0
}

fn scanmail(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("scanmail", args, "d", "qh") else { return 2 };
    let db = flags.value('d').and_then(|path| BayesDb::load(Path::new(path)).ok());
    let Ok(raw) = read_stdin() else { return 1 };
    let result = scan(&raw, db.as_ref());
    if !flags.toggle('q') {
        println!("score {:.3}", result.score);
        for reason in &result.reasons {
            println!("reason {reason}");
        }
    }
    if result.is_spam() { 1 } else { 0 }
}

fn mlmgr_cli(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("mlmgr", args, "d", "carh") else { return 2 };
    let root =
        flags.value('d').map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/mail/lib/mlists"));
    let Some(name) = flags.rest.first() else {
        eprintln!("mlmgr: list name required");
        return 2;
    };
    let operation = if flags.toggle('c') {
        Operation::Create
    } else if let Some(address) = flags.rest.get(1) {
        if flags.toggle('a') {
            Operation::Add(address.clone())
        } else if flags.toggle('r') {
            Operation::Remove(address.clone())
        } else {
            eprintln!("mlmgr: -a or -r required");
            return 2;
        }
    } else {
        eprintln!("mlmgr: -c, -a or -r required");
        return 2;
    };
    match mlmgr(&root, name, operation) {
        Ok(list) => {
            println!("{} {} members", list.name, list.members.len());
            0
        }
        Err(error) => {
            eprintln!("mlmgr: {error}");
            1
        }
    }
}

fn mlowner(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("mlowner", args, "", "h") else { return 2 };
    let Some(path) = flags.rest.first() else {
        eprintln!("mlowner: list file required");
        return 2;
    };
    let name = flags.rest.get(1).cloned().unwrap_or_else(|| mailbox_from_path(path));
    match fs::read_to_string(path) {
        Ok(text) => {
            let list = MailingList::parse(&name, &text);
            println!("{}", list.owner());
            for member in list.expand() {
                println!("{member}");
            }
            0
        }
        Err(error) => {
            eprintln!("mlowner: {error}");
            1
        }
    }
}

fn unesc(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("unesc", args, "", "h") else { return 2 };
    let input = if flags.rest.is_empty() {
        match read_stdin() {
            Ok(input) => input,
            Err(code) => return code,
        }
    } else {
        match read_file_or_stdin(flags.rest.first().map(String::as_str)) {
            Ok(input) => input,
            Err(code) => return code,
        }
    };
    let mut out = io::stdout().lock();
    if out.write_all(&unescape(&input)).is_err() { 1 } else { 0 }
}

fn vf(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("vf", args, "", "rh") else { return 2 };
    let Ok(raw) = read_stdin() else { return 1 };
    match sanitize(&raw, flags.toggle('r')) {
        Ok(report) => {
            let mut out = io::stdout().lock();
            if out.write_all(&report.message).is_err() {
                return 1;
            }
            for name in report.wrapped {
                eprintln!("vf: wrapped {name}");
            }
            0
        }
        Err(error) => {
            eprintln!("vf: {error}");
            1
        }
    }
}

fn news(args: &[String]) -> i32 {
    let Ok(flags) = parse_flags("news", args, "sga", "lh") else { return 2 };
    let Some(server) = flags.value('s') else {
        eprintln!("news: -s server required");
        return 2;
    };
    let address = if server.contains(':') { server.to_owned() } else { format!("{server}:119") };
    let Ok(stream) = TcpStream::connect(&address) else {
        eprintln!("news: cannot connect to {address}");
        return 1;
    };
    let mut client = NntpClient::new(stream);
    if let Err(error) = client.greet() {
        eprintln!("news: {error}");
        return 1;
    }
    if flags.toggle('l') {
        match client.list() {
            Ok(groups) => {
                for group in groups {
                    println!("{group}");
                }
            }
            Err(error) => {
                eprintln!("news: {error}");
                return 1;
            }
        }
    }
    if let Some(group) = flags.value('g') {
        if let Err(error) = client.group(group) {
            eprintln!("news: {error}");
            return 1;
        }
        let article = flags.value('a').unwrap_or("");
        match client.article(article) {
            Ok(raw) => {
                let _ = io::stdout().lock().write_all(&raw);
            }
            Err(error) => {
                eprintln!("news: {error}");
                return 1;
            }
        }
    }
    let _ = client.quit();
    0
}

/// nntpfs.c's post and mount: `/mnt/news` unless `-m`, posted when `-s`
/// names a service, `MREPL`.
fn nntpfs_post(flags: &Flags) -> r9_9p::postmount::Post {
    let mtpt = flags.value('m').unwrap_or("/mnt/news");
    r9_9p::postmount::Post::new(flags.value('s'), Some(mtpt), r9_9p::postmount::MREPL)
}

/// `nntpfs [-aDN] [-s service] [-m mtpt] [-u user] [-f spoolfile]
/// [nntp.server]`: the news tree served on a pipe, mounted `MREPL` on
/// `/mnt/news` and posted when `-s` names a service.  r9 serves the
/// spool `-f` names rather than dialling the server.
fn nntpfs(args: &[String]) -> i32 {
    let (child, args) = r9_9p::postmount::split_child(args);
    let Ok(flags) = parse_flags("nntpfs", args, "fsmu", "aDN") else { return 2 };
    if flags.rest.len() > 1 {
        usage("nntpfs");
        return 2;
    }
    let spool = match flags.value('f') {
        Some(path) => match fs::read_to_string(path) {
            Ok(text) => NewsSpool::parse(&text),
            Err(error) => {
                eprintln!("nntpfs: {error}");
                return 1;
            }
        },
        None => NewsSpool::new(),
    };
    let mut fs = NewsFs::new(spool);
    let outcome = match child {
        Some(child) => r9_9p::postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs)),
        None => {
            let canonical: fn(&str) -> Option<&str> =
                |name| crate::TOOLS.iter().copied().find(|tool| *tool == name);
            r9_9p::postmount::start_tool(&nntpfs_post(&flags), "nntpfs", canonical, args)
        }
    };
    match outcome {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("nntpfs: {error}");
            1
        }
    }
}

// Used by the qer positional form.
/// Quote a command word for a shell.
pub fn quoted(value: &str) -> String {
    shell_quote(value)
}

/// The current time.
pub fn clock() -> i64 {
    now_unix()
}

/// A rewrite engine from a file, for tests.
pub fn engine_from_file(path: &Path, system: &str) -> io::Result<RewriteEngine> {
    Ok(RewriteEngine::parse(&fs::read_to_string(path)?, system))
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_9p::postmount::{MREPL, Post};

    fn flags(parts: &[&str]) -> Flags {
        let args: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
        parse_flags("nntpfs", &args, "fsmu", "aDN").unwrap()
    }

    #[test]
    fn nntpfs_mounts_and_posts_as_the_donor() {
        assert_eq!(nntpfs_post(&flags(&[])), Post::new(None, Some("/mnt/news"), MREPL));
        assert_eq!(
            nntpfs_post(&flags(&["-a", "-s", "news", "-m", "/n/news", "nntp.lab"])),
            Post::new(Some("news"), Some("/n/news"), MREPL)
        );
    }

    #[test]
    fn nntpfs_never_reads_9p_from_stdin_on_the_host() {
        assert_eq!(nntpfs(&[]), 1);
        assert_eq!(nntpfs(&["a".into(), "b".into()]), 2);
    }
}
