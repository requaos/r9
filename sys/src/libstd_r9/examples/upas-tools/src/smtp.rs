//! RFC 5321: the SMTP client `upas/smtp` and server `upas/smtpd`.
//!
//! The protocol engines are synchronous state machines over `Read`/`Write`
//! so the same code runs on a socket, a pipe or a test duplex.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Ipv4Addr;

/// The largest command line either side accepts.
pub const MAX_COMMAND_LINE: usize = 2048;

/// One SMTP reply: a code and its text lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// The three-digit code.
    pub code: u16,
    /// The text of each line, continuation markers removed.
    pub lines: Vec<String>,
}

impl Reply {
    /// A single-line reply.
    pub fn new(code: u16, text: impl Into<String>) -> Self {
        Self { code, lines: vec![text.into()] }
    }

    /// The whole text, lines joined by spaces.
    pub fn text(&self) -> String {
        self.lines.join(" ")
    }

    /// Whether the code is 2xx.
    pub fn is_positive(&self) -> bool {
        (200..300).contains(&self.code)
    }

    /// Whether the code is 3xx.
    pub fn is_intermediate(&self) -> bool {
        (300..400).contains(&self.code)
    }

    /// Parse a reply from its wire text (which may hold several lines).
    pub fn parse(text: &str) -> Result<Self, SmtpError> {
        let mut code = None;
        let mut lines = Vec::new();
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                continue;
            }
            let bytes = line.as_bytes();
            if bytes.len() < 3 || !bytes[..3].iter().all(u8::is_ascii_digit) {
                return Err(SmtpError::Protocol(format!("bad reply line: {line}")));
            }
            let this: u16 = line[..3].parse().map_err(|_| SmtpError::Protocol(line.to_owned()))?;
            if let Some(expected) = code {
                if expected != this {
                    return Err(SmtpError::Protocol(format!(
                        "reply code changed from {expected} to {this}"
                    )));
                }
            } else {
                code = Some(this);
            }
            let more = bytes.get(3) == Some(&b'-');
            let text = line.get(4..).unwrap_or("").to_owned();
            lines.push(text);
            if !more {
                break;
            }
        }
        let code = code.ok_or_else(|| SmtpError::Protocol(String::from("empty reply")))?;
        Ok(Self { code, lines })
    }
}

/// A client or protocol failure.
#[derive(Debug)]
pub enum SmtpError {
    /// The connection failed.
    Io(io::Error),
    /// The peer said something the protocol does not allow.
    Protocol(String),
    /// The peer refused a command.
    Reply(Reply),
}

impl fmt::Display for SmtpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "i/o: {error}"),
            Self::Protocol(text) => write!(f, "protocol: {text}"),
            Self::Reply(reply) => write!(f, "{} {}", reply.code, reply.text()),
        }
    }
}

impl std::error::Error for SmtpError {}

impl From<io::Error> for SmtpError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// An SMTP client over any duplex stream.
pub struct SmtpClient<S: Read + Write> {
    stream: BufReader<S>,
    pub hostname: String,
}

impl<S: Read + Write> SmtpClient<S> {
    /// A client over an open stream.
    pub fn new(stream: S) -> Self {
        Self { stream: BufReader::new(stream), hostname: String::from("localhost") }
    }

    /// Read one reply.
    pub fn read_reply(&mut self) -> Result<Reply, SmtpError> {
        let mut lines = String::new();
        loop {
            let mut line = String::new();
            let read = self.stream.read_line(&mut line)?;
            if read == 0 {
                return Err(SmtpError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "server closed the connection",
                )));
            }
            if line.len() > MAX_COMMAND_LINE {
                return Err(SmtpError::Protocol(String::from("reply line too long")));
            }
            let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
            let more = trimmed.as_bytes().get(3) == Some(&b'-');
            lines.push_str(&trimmed);
            lines.push('\n');
            if !more {
                break;
            }
        }
        Reply::parse(&lines)
    }

    /// Send one command line and read its reply.
    pub fn command(&mut self, line: &str) -> Result<Reply, SmtpError> {
        if line.contains(['\r', '\n']) {
            return Err(SmtpError::Protocol(String::from("newline in command")));
        }
        let stream = self.stream.get_mut();
        stream.write_all(line.as_bytes())?;
        stream.write_all(b"\r\n")?;
        stream.flush()?;
        self.read_reply()
    }

    /// Expect the greeting.
    pub fn greet(&mut self) -> Result<Reply, SmtpError> {
        self.read_reply()
    }

    /// Send EHLO, falling back to HELO when the server does not know it.
    pub fn hello(&mut self, domain: &str) -> Result<Reply, SmtpError> {
        let reply = self.command(&format!("EHLO {domain}"))?;
        if reply.is_positive() {
            return Ok(reply);
        }
        let reply = self.command(&format!("HELO {domain}"))?;
        expect_positive(reply)
    }

    /// `MAIL FROM:<sender>`.
    pub fn mail_from(&mut self, sender: &str, size: Option<usize>) -> Result<Reply, SmtpError> {
        let mut params = String::new();
        if let Some(size) = size {
            params.push_str(&format!(" SIZE={size}"));
        }
        let reply = self.command(&format!("MAIL FROM:<{}>{}", sender, params))?;
        expect_positive(reply)
    }

    /// `RCPT TO:<recipient>`.
    pub fn rcpt_to(&mut self, recipient: &str) -> Result<Reply, SmtpError> {
        let reply = self.command(&format!("RCPT TO:<{recipient}>"))?;
        expect_positive(reply)
    }

    /// `DATA`, then the message, then the final dot.
    pub fn data(&mut self, message: &[u8]) -> Result<Reply, SmtpError> {
        let reply = self.command("DATA")?;
        if !reply.is_intermediate() {
            return Err(SmtpError::Reply(reply));
        }
        let stream = self.stream.get_mut();
        write_dot_stuffed(stream, message)?;
        stream.flush()?;
        let reply = self.read_reply()?;
        expect_positive(reply)
    }

    /// Deliver one message to the listed recipients.
    pub fn send_message(
        &mut self,
        sender: &str,
        recipients: &[String],
        message: &[u8],
    ) -> Result<(), SmtpError> {
        self.hello(&self.hostname.clone())?;
        self.mail_from(sender, Some(message.len()))?;
        for recipient in recipients {
            self.rcpt_to(recipient)?;
        }
        self.data(message)?;
        Ok(())
    }

    /// `QUIT`.
    pub fn quit(&mut self) -> Result<Reply, SmtpError> {
        self.command("QUIT")
    }
}

fn expect_positive(reply: Reply) -> Result<Reply, SmtpError> {
    if reply.is_positive() { Ok(reply) } else { Err(SmtpError::Reply(reply)) }
}

/// Write a message dot-stuffed and terminated, with CRLF line endings.
pub fn write_dot_stuffed<W: Write>(out: &mut W, message: &[u8]) -> io::Result<()> {
    if message.is_empty() {
        return out.write_all(b".\r\n");
    }
    let mut lines: Vec<&[u8]> = message.split(|&byte| byte == b'\n').collect();
    if message.ends_with(b"\n") {
        lines.pop();
    }
    for line in lines {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.first() == Some(&b'.') {
            out.write_all(b".")?;
        }
        out.write_all(line)?;
        out.write_all(b"\r\n")?;
    }
    out.write_all(b".\r\n")
}

/// A server's policy.
#[derive(Clone, Debug)]
pub struct ServerConfig {
    /// The name used in the greeting and `Received` lines.
    pub hostname: String,
    /// The largest message body accepted.
    pub max_message_size: usize,
    /// The largest recipient list accepted.
    pub max_recipients: usize,
    /// Domains delivered by this host.
    pub local_domains: BTreeSet<String>,
    /// Domains this host will relay for.
    pub relay_domains: BTreeSet<String>,
    /// Whether HELO/EHLO must precede MAIL.
    pub require_helo: bool,
    /// SPF records by sender domain; an empty map disables the check.
    pub spf: BTreeMap<String, String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let mut local = BTreeSet::new();
        local.insert(String::from("localhost"));
        Self {
            hostname: String::from("r9"),
            max_message_size: 10 * 1024 * 1024,
            max_recipients: 100,
            local_domains: local,
            relay_domains: BTreeSet::new(),
            require_helo: true,
            spf: BTreeMap::new(),
        }
    }
}

/// A submission ready for delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Envelope {
    /// The reverse path, empty for a null sender.
    pub from: String,
    /// The forward paths.
    pub recipients: Vec<String>,
    /// The message bytes, CRLF line endings, dot-unstuffed.
    pub data: Vec<u8>,
    /// The client's name from EHLO/HELO.
    pub helo: String,
    /// The peer's address or name.
    pub peer: String,
}

/// What the server should do after a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Write these reply lines.
    Reply(Vec<String>),
    /// Deliver the envelope; `delivered` must be called with the outcome.
    Deliver(Box<Envelope>),
    /// The session is over after writing the reply.
    Quit(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Greeted,
    Ready,
    Mail,
    Rcpt,
    Data,
}

/// One SMTP server conversation.
pub struct Session {
    config: ServerConfig,
    state: State,
    helo: String,
    from: Option<String>,
    recipients: Vec<String>,
    data: Vec<u8>,
    too_big: bool,
    peer: String,
    received: Vec<Envelope>,
}

impl Session {
    /// A session for a peer, before the greeting is written.
    pub fn new(config: ServerConfig, peer: impl Into<String>) -> Self {
        Self {
            config,
            state: State::Greeted,
            helo: String::new(),
            from: None,
            recipients: Vec::new(),
            data: Vec::new(),
            too_big: false,
            peer: peer.into(),
            received: Vec::new(),
        }
    }

    /// The greeting line.
    pub fn greeting(&self) -> String {
        format!("220 {} ESMTP r9", self.config.hostname)
    }

    /// Envelopes delivered so far.
    pub fn received(&self) -> &[Envelope] {
        &self.received
    }

    /// Feed one line (without its line ending).
    pub fn feed_line(&mut self, line: &str) -> Action {
        if self.state == State::Data {
            return self.data_line(line);
        }
        if line.len() > MAX_COMMAND_LINE {
            return self.reply(500, "line too long");
        }
        let (verb, rest) = match line.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb.to_ascii_uppercase(), rest.trim()),
            None => (line.to_ascii_uppercase(), ""),
        };
        match verb.as_str() {
            "HELO" | "EHLO" => self.hello(&verb, rest),
            "MAIL" => self.mail(rest),
            "RCPT" => self.rcpt(rest),
            "DATA" => self.data_start(),
            "RSET" => {
                self.reset_transaction();
                self.reply(250, "ok")
            }
            "NOOP" => self.reply(250, "ok"),
            "QUIT" => {
                Action::Quit(vec![format!("221 {} closing connection", self.config.hostname)])
            }
            "VRFY" => self.reply(252, "cannot verify user"),
            "HELP" => self.reply(214, "HELO EHLO MAIL RCPT DATA RSET NOOP QUIT"),
            _ => self.reply(500, "command not recognized"),
        }
    }

    /// Tell the session how delivery went; the reply and the reset follow.
    pub fn delivered(&mut self, outcome: Result<(), String>) -> Vec<String> {
        let reply = match outcome {
            Ok(()) => vec![String::from("250 message accepted for delivery")],
            Err(error) => vec![format!("451 delivery failed: {error}")],
        };
        self.reset_transaction();
        reply
    }

    fn hello(&mut self, verb: &str, domain: &str) -> Action {
        if domain.is_empty() {
            return self.reply(501, "domain required");
        }
        self.helo = domain.to_owned();
        self.state = State::Ready;
        if verb == "EHLO" {
            Action::Reply(vec![
                format!("250-{} hello {}", self.config.hostname, domain),
                format!("250-SIZE {}", self.config.max_message_size),
                String::from("250-8BITMIME"),
                String::from("250-PIPELINING"),
                String::from("250 HELP"),
            ])
        } else {
            self.reply(250, format!("{} hello {}", self.config.hostname, domain))
        }
    }

    fn mail(&mut self, rest: &str) -> Action {
        if self.config.require_helo && self.state == State::Greeted {
            return self.reply(503, "send HELO first");
        }
        let Some(args) = rest.strip_prefix("FROM:").or_else(|| rest.strip_prefix("from:")) else {
            return self.reply(501, "syntax: MAIL FROM:<address>");
        };
        let (address, params) = split_path(args);
        let Some(address) = address else {
            return self.reply(501, "bad reverse path");
        };
        for param in params {
            if param.len() >= 5 && param[..5].eq_ignore_ascii_case("SIZE=") {
                let raw = &param[5..];
                if !raw.bytes().all(|b| b.is_ascii_digit()) || raw.is_empty() {
                    return self.reply(501, "bad SIZE parameter");
                }
                match raw.parse::<usize>() {
                    Ok(size) if size <= self.config.max_message_size => {}
                    _ => return self.reply(552, "message exceeds fixed maximum message size"),
                }
            }
        }
        if let Some(domain) =
            address.rsplit_once('@').map(|(_, domain)| domain.to_ascii_lowercase())
            && let Some(record) = self.config.spf.get(&domain)
        {
            let verdict = spf_check(&self.peer, &domain, record);
            if verdict == SpfVerdict::Fail {
                return self.reply(550, "sender not permitted by SPF");
            }
        }
        self.reset_transaction();
        self.from = Some(address);
        self.state = State::Mail;
        self.reply(250, "sender ok")
    }

    fn rcpt(&mut self, rest: &str) -> Action {
        if !matches!(self.state, State::Mail | State::Rcpt) || self.from.is_none() {
            return self.reply(503, "need MAIL first");
        }
        let Some(args) = rest.strip_prefix("TO:").or_else(|| rest.strip_prefix("to:")) else {
            return self.reply(501, "syntax: RCPT TO:<address>");
        };
        let (address, _) = split_path(args);
        let Some(address) = address else {
            return self.reply(501, "bad forward path");
        };
        if self.recipients.len() >= self.config.max_recipients {
            return self.reply(452, "too many recipients");
        }
        let domain = address
            .rsplit_once('@')
            .map(|(_, domain)| domain.to_ascii_lowercase())
            .unwrap_or_default();
        if !domain.is_empty()
            && !self.config.local_domains.contains(&domain)
            && !self.config.relay_domains.contains(&domain)
        {
            return self.reply(550, "relaying denied");
        }
        self.recipients.push(address);
        self.state = State::Rcpt;
        self.reply(250, "recipient ok")
    }

    fn data_start(&mut self) -> Action {
        if self.state != State::Rcpt {
            return self.reply(503, "need RCPT first");
        }
        self.state = State::Data;
        self.data.clear();
        self.too_big = false;
        self.reply(354, "end with <CRLF>.<CRLF>")
    }

    fn data_line(&mut self, line: &str) -> Action {
        if line == "." {
            if self.too_big {
                self.reset_transaction();
                return self.reply(552, "message exceeds fixed maximum message size");
            }
            let Some(from) = self.from.take() else {
                self.reset_transaction();
                return self.reply(451, "lost sender");
            };
            let envelope = Envelope {
                from,
                recipients: std::mem::take(&mut self.recipients),
                data: std::mem::take(&mut self.data),
                helo: self.helo.clone(),
                peer: self.peer.clone(),
            };
            return Action::Deliver(Box::new(envelope));
        }
        let line = line.strip_prefix('.').unwrap_or(line);
        let projected = self.data.len().saturating_add(line.len()).saturating_add(2);
        if projected > self.config.max_message_size {
            self.too_big = true;
            self.data.clear();
            return Action::Reply(Vec::new());
        }
        if !self.too_big {
            self.data.extend_from_slice(line.as_bytes());
            self.data.extend_from_slice(b"\r\n");
        }
        Action::Reply(Vec::new())
    }

    fn reset_transaction(&mut self) {
        self.from = None;
        self.recipients.clear();
        self.data.clear();
        self.too_big = false;
        if self.state != State::Greeted {
            self.state = State::Ready;
        }
    }

    fn reply(&self, code: u16, text: impl Into<String>) -> Action {
        Action::Reply(vec![format!("{code} {}", text.into())])
    }
}

fn split_path(args: &str) -> (Option<String>, Vec<String>) {
    let args = args.trim();
    let (path, rest) = if let Some(stripped) = args.strip_prefix('<') {
        match stripped.split_once('>') {
            Some((path, rest)) => (path.to_owned(), rest.trim()),
            None => (stripped.to_owned(), ""),
        }
    } else {
        match args.split_once(char::is_whitespace) {
            Some((path, rest)) => (path.to_owned(), rest.trim()),
            None => (args.to_owned(), ""),
        }
    };
    if path.contains(['<', '>', ' ', '\r', '\n']) {
        return (None, Vec::new());
    }
    let params = rest.split_whitespace().map(str::to_owned).collect();
    (Some(path), params)
}

/// The outcome of an SPF record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpfVerdict {
    /// The client is permitted.
    Pass,
    /// The client is not permitted.
    Fail,
    /// The record says nothing either way.
    Neutral,
}

/// Evaluate the subset of SPF that needs no DNS: `ip4`, `ip4:`, `a`, `all`.
pub fn spf_check(peer: &str, domain: &str, record: &str) -> SpfVerdict {
    let peer_ip: Option<Ipv4Addr> = peer.parse().ok();
    for mechanism in record.split_whitespace() {
        let (qualifier, mechanism) = match mechanism.as_bytes().first() {
            Some(b'+') => (SpfVerdict::Pass, &mechanism[1..]),
            Some(b'-') => (SpfVerdict::Fail, &mechanism[1..]),
            Some(b'~') => (SpfVerdict::Neutral, &mechanism[1..]),
            Some(b'?') => (SpfVerdict::Neutral, &mechanism[1..]),
            _ => (SpfVerdict::Pass, mechanism),
        };
        if mechanism == "all" {
            return qualifier;
        }
        if let Some(cidr) = mechanism.strip_prefix("ip4:") {
            if let Some(ip) = peer_ip
                && ip_in_cidr(ip, cidr)
            {
                return qualifier;
            }
        } else if (mechanism == "mx" || mechanism == "a" || mechanism.starts_with("a:"))
            && peer.eq_ignore_ascii_case(mechanism.strip_prefix("a:").unwrap_or(domain))
        {
            return qualifier;
        }
    }
    SpfVerdict::Neutral
}

fn ip_in_cidr(ip: Ipv4Addr, cidr: &str) -> bool {
    let (address, bits) = match cidr.split_once('/') {
        Some((address, bits)) => (address, bits.parse::<u32>().unwrap_or(32)),
        None => (cidr, 32),
    };
    let Ok(network) = address.parse::<Ipv4Addr>() else {
        return false;
    };
    if bits == 0 {
        return true;
    }
    if bits > 32 {
        return false;
    }
    let mask = u32::MAX << (32 - bits);
    (u32::from(ip) & mask) == (u32::from(network) & mask)
}

/// Run one conversation to end of file or QUIT.
pub fn run_session<R: BufRead, W: Write, F: FnMut(&Envelope) -> Result<(), String>>(
    mut input: R,
    mut output: W,
    config: ServerConfig,
    peer: &str,
    mut deliver: F,
) -> io::Result<()> {
    let mut session = Session::new(config, peer);
    writeln!(output, "{}\r", session.greeting())?;
    output.flush()?;
    loop {
        let mut line = String::new();
        let read = input.read_line(&mut line)?;
        if read == 0 {
            return Ok(());
        }
        if line.len() > MAX_COMMAND_LINE + 2 {
            write_reply(&mut output, &[String::from("500 line too long")])?;
            continue;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
        match session.feed_line(&trimmed) {
            Action::Reply(lines) => write_reply(&mut output, &lines)?,
            Action::Deliver(envelope) => {
                let outcome = deliver(&envelope);
                let lines = session.delivered(outcome);
                write_reply(&mut output, &lines)?;
            }
            Action::Quit(lines) => {
                write_reply(&mut output, &lines)?;
                return Ok(());
            }
        }
    }
}

fn write_reply<W: Write>(output: &mut W, lines: &[String]) -> io::Result<()> {
    for line in lines {
        writeln!(output, "{line}\r")?;
    }
    if !lines.is_empty() {
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    #[test]
    fn replies_parse_multiline() {
        let reply = Reply::parse("250-first\r\n250-second\r\n250 last\r\n").unwrap();
        assert_eq!(reply.code, 250);
        assert_eq!(reply.lines, vec!["first", "second", "last"]);
        assert!(Reply::parse("2xx nope").is_err());
        assert!(Reply::parse("250-a\n251 b").is_err());
    }

    #[test]
    fn dot_stuffing_frames_and_escapes() {
        let mut out = Vec::new();
        write_dot_stuffed(&mut out, b".leading\r\nbody\r\n.\r\n").unwrap();
        assert_eq!(out, b"..leading\r\nbody\r\n..\r\n.\r\n");
    }

    #[test]
    fn session_walks_the_state_machine() {
        let mut config = ServerConfig::default();
        config.local_domains.insert(String::from("example.com"));
        let mut session = Session::new(config, "127.0.0.1");
        assert!(
            matches!(session.feed_line("MAIL FROM:<a@b>"), Action::Reply(lines) if lines[0].starts_with("503"))
        );
        assert!(
            matches!(session.feed_line("EHLO client"), Action::Reply(lines) if lines[0].starts_with("250-"))
        );
        assert!(
            matches!(session.feed_line("MAIL FROM:<a@example.com>"), Action::Reply(lines) if lines[0].starts_with("250"))
        );
        assert!(
            matches!(session.feed_line("RCPT TO:<b@example.com>"), Action::Reply(lines) if lines[0].starts_with("250"))
        );
        assert!(
            matches!(session.feed_line("DATA"), Action::Reply(lines) if lines[0].starts_with("354"))
        );
        assert_eq!(session.feed_line("Subject: hi"), Action::Reply(Vec::new()));
        assert_eq!(session.feed_line(""), Action::Reply(Vec::new()));
        assert_eq!(session.feed_line("body"), Action::Reply(Vec::new()));
        let action = session.feed_line(".");
        let Action::Deliver(envelope) = action else { panic!("expected delivery") };
        assert_eq!(envelope.from, "a@example.com");
        assert_eq!(envelope.recipients, vec![String::from("b@example.com")]);
        assert_eq!(envelope.data, b"Subject: hi\r\n\r\nbody\r\n");
        assert!(session.delivered(Ok(()))[0].starts_with("250"));
        assert!(matches!(session.feed_line("QUIT"), Action::Quit(_)));
    }

    #[test]
    fn session_limits_size_relay_and_spf() {
        let mut config = ServerConfig::default();
        config.local_domains.insert(String::from("example.com"));
        config.max_message_size = 16;
        config.spf.insert(String::from("bad.example"), String::from("v=spf1 ip4:10.0.0.1 -all"));
        let mut session = Session::new(config, "127.0.0.1");
        session.feed_line("HELO x");
        assert!(
            matches!(session.feed_line("MAIL FROM:<a@bad.example>"), Action::Reply(lines) if lines[0].starts_with("550"))
        );
        assert!(
            matches!(session.feed_line("MAIL FROM:<a@example.com>"), Action::Reply(lines) if lines[0].starts_with("250"))
        );
        assert!(
            matches!(session.feed_line("RCPT TO:<b@elsewhere.org>"), Action::Reply(lines) if lines[0].starts_with("550"))
        );
        session.feed_line("RCPT TO:<b@example.com>");
        session.feed_line("DATA");
        session.feed_line("0123456789");
        session.feed_line("0123456789");
        let action = session.feed_line(".");
        assert!(matches!(action, Action::Reply(lines) if lines[0].starts_with("552")));
    }

    #[test]
    fn spf_rules_evaluate() {
        assert_eq!(spf_check("127.0.0.1", "x", "v=spf1 ip4:127.0.0.1 -all"), SpfVerdict::Pass);
        assert_eq!(spf_check("10.0.0.2", "x", "v=spf1 ip4:10.0.0.0/8 -all"), SpfVerdict::Pass);
        assert_eq!(spf_check("192.0.2.1", "x", "v=spf1 ip4:10.0.0.0/8 -all"), SpfVerdict::Fail);
        assert_eq!(spf_check("other", "x", "v=spf1 a:x.example ~all"), SpfVerdict::Neutral);
    }

    #[test]
    fn client_and_server_round_trip_over_tcp() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let inbox: Arc<Mutex<Vec<Envelope>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&inbox);
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut config = ServerConfig::default();
            config.local_domains.insert(String::from("example.com"));
            let reader = BufReader::new(stream.try_clone().unwrap());
            run_session(reader, stream, config, "127.0.0.1", move |envelope| {
                sink.lock().unwrap().push(envelope.clone());
                Ok(())
            })
            .unwrap();
        });
        let stream = TcpStream::connect(address).unwrap();
        let mut client = SmtpClient::new(stream);
        client.hostname = String::from("client.example");
        assert_eq!(client.greet().unwrap().code, 220);
        client
            .send_message(
                "alice@example.com",
                &[String::from("bob@example.com")],
                b"Subject: loopback\r\n\r\nhello\r\n",
            )
            .unwrap();
        assert_eq!(client.quit().unwrap().code, 221);
        server.join().unwrap();
        let messages = inbox.lock().unwrap();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].data, b"Subject: loopback\r\n\r\nhello\r\n");
    }

    #[test]
    fn session_over_a_cursor_is_scriptable() {
        let script = "HELO x\r\nMAIL FROM:<a@localhost>\r\nRCPT TO:<b@localhost>\r\nDATA\r\nSubject: s\r\n\r\nbody\r\n.\r\nQUIT\r\n";
        let mut output = Vec::new();
        let mut config = ServerConfig::default();
        config.local_domains.insert(String::from("localhost"));
        let mut delivered = 0;
        run_session(Cursor::new(script), &mut output, config, "peer", |_| {
            delivered += 1;
            Ok(())
        })
        .unwrap();
        let text = String::from_utf8(output).unwrap();
        assert!(text.starts_with("220 r9 ESMTP"));
        assert!(text.contains("354"));
        assert!(text.contains("250 message accepted"));
        assert_eq!(delivered, 1);
    }
}
