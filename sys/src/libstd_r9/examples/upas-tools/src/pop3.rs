//! RFC 1939 POP3: the client `upas/pop3` and a server over a mailbox
//! store.

use std::collections::BTreeSet;
use std::fmt;
use std::io::{self, BufRead, BufReader, Read, Write};

use crate::mbox::MailStore;

/// One message as POP3 presents it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pop3Message {
    /// The RFC 5322 bytes.
    pub raw: Vec<u8>,
    /// A stable unique id.
    pub uid: String,
}

impl Pop3Message {
    /// A message from a stored message.
    pub fn from_stored(stored: &crate::mbox::StoredMessage) -> Self {
        Self { raw: stored.raw.clone(), uid: stored.uid.to_string() }
    }

    /// The bytes with CRLF endings.
    pub fn crlf(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.raw.len() + 32);
        for line in self.raw.split(|&byte| byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
        if self.raw.ends_with(b"\n") {
            out.truncate(out.len().saturating_sub(2));
        }
        out
    }

    /// The octet count.
    pub fn size(&self) -> usize {
        self.crlf().len()
    }

    /// Dot-stuff the CRLF message.
    pub fn dot_stuffed(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size() + 8);
        for line in self.crlf().split(|&byte| byte == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.first() == Some(&b'.') {
                out.push(b'.');
            }
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b".\r\n");
        out
    }
}

/// The POP3 server state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pop3State {
    /// Waiting for USER and PASS.
    Authorization,
    /// Authenticated, messages may be read and marked.
    Transaction,
    /// QUIT was answered.
    Closed,
}

/// A POP3 server conversation over a fixed message list.
pub struct Pop3Server {
    user: String,
    password: String,
    state: Pop3State,
    offered_user: Option<String>,
    messages: Vec<Pop3Message>,
    deleted: BTreeSet<usize>,
}

impl Pop3Server {
    /// A server for one account.
    pub fn new(
        user: impl Into<String>,
        password: impl Into<String>,
        messages: Vec<Pop3Message>,
    ) -> Self {
        Self {
            user: user.into(),
            password: password.into(),
            state: Pop3State::Authorization,
            offered_user: None,
            messages,
            deleted: BTreeSet::new(),
        }
    }

    /// The current state.
    pub fn state(&self) -> Pop3State {
        self.state
    }

    /// Message indices marked for deletion, zero-based.
    pub fn deletions(&self) -> Vec<usize> {
        self.deleted.iter().copied().collect()
    }

    /// Answer one command line.
    pub fn command(&mut self, line: &str) -> Vec<String> {
        if self.state == Pop3State::Closed {
            return vec![String::from("-ERR session closed")];
        }
        let line = line.trim_end_matches(['\r', '\n']);
        let (verb, rest) = match line.split_once(char::is_whitespace) {
            Some((verb, rest)) => (verb.to_ascii_uppercase(), rest.trim()),
            None => (line.to_ascii_uppercase(), ""),
        };
        if self.state == Pop3State::Authorization {
            return self.authorization(&verb, rest);
        }
        match verb.as_str() {
            "STAT" => {
                let (count, size) = self.stat();
                vec![format!("+OK {count} {size}")]
            }
            "LIST" => self.list(rest),
            "UIDL" => self.uidl(rest),
            "RETR" => self.retr(rest),
            "TOP" => self.top(rest),
            "DELE" => self.dele(rest),
            "NOOP" => vec![String::from("+OK")],
            "RSET" => {
                self.deleted.clear();
                vec![format!("+OK {count} messages", count = self.messages.len())]
            }
            "CAPA" => vec![
                String::from("+OK capability list follows"),
                String::from("TOP"),
                String::from("UIDL"),
                String::from("USER"),
                String::from("."),
            ],
            "QUIT" => {
                self.state = Pop3State::Closed;
                vec![String::from("+OK bye")]
            }
            _ => vec![String::from("-ERR unknown command")],
        }
    }

    fn authorization(&mut self, verb: &str, rest: &str) -> Vec<String> {
        match verb {
            "USER" => {
                if rest.is_empty() {
                    return vec![String::from("-ERR user required")];
                }
                self.offered_user = Some(rest.to_owned());
                vec![String::from("+OK password required")]
            }
            "PASS" => {
                let user_ok = self
                    .offered_user
                    .as_deref()
                    .is_some_and(|user| user.eq_ignore_ascii_case(&self.user));
                if user_ok && rest == self.password {
                    self.state = Pop3State::Transaction;
                    let (count, size) = self.stat();
                    vec![format!("+OK mailbox ready, {count} messages ({size} octets)")]
                } else {
                    vec![String::from("-ERR invalid credentials")]
                }
            }
            "QUIT" => {
                self.state = Pop3State::Closed;
                vec![String::from("+OK bye")]
            }
            "CAPA" => vec![String::from("+OK"), String::from("USER"), String::from(".")],
            _ => vec![String::from("-ERR authorization required")],
        }
    }

    fn stat(&self) -> (usize, usize) {
        let count = self.messages.len() - self.deleted.len();
        let size = self
            .messages
            .iter()
            .enumerate()
            .filter(|(index, _)| !self.deleted.contains(index))
            .map(|(_, message)| message.size())
            .sum();
        (count, size)
    }

    fn message(&self, rest: &str) -> Result<usize, String> {
        let number: usize =
            rest.parse().map_err(|_| String::from("-ERR invalid message number"))?;
        if number == 0 || number > self.messages.len() {
            return Err(String::from("-ERR no such message"));
        }
        let index = number - 1;
        if self.deleted.contains(&index) {
            return Err(String::from("-ERR message deleted"));
        }
        Ok(index)
    }

    fn list(&self, rest: &str) -> Vec<String> {
        if !rest.is_empty() {
            return match self.message(rest) {
                Ok(index) => vec![format!("+OK {} {}", index + 1, self.messages[index].size())],
                Err(error) => vec![error],
            };
        }
        let mut out = vec![format!("+OK {} messages", self.messages.len() - self.deleted.len())];
        for (index, message) in self.messages.iter().enumerate() {
            if !self.deleted.contains(&index) {
                out.push(format!("{} {}", index + 1, message.size()));
            }
        }
        out.push(String::from("."));
        out
    }

    fn uidl(&self, rest: &str) -> Vec<String> {
        if !rest.is_empty() {
            return match self.message(rest) {
                Ok(index) => vec![format!("+OK {} {}", index + 1, self.messages[index].uid)],
                Err(error) => vec![error],
            };
        }
        let mut out = vec![String::from("+OK unique-id list follows")];
        for (index, message) in self.messages.iter().enumerate() {
            if !self.deleted.contains(&index) {
                out.push(format!("{} {}", index + 1, message.uid));
            }
        }
        out.push(String::from("."));
        out
    }

    fn retr(&self, rest: &str) -> Vec<String> {
        match self.message(rest) {
            Ok(index) => {
                let message = &self.messages[index];
                let mut out = vec![format!("+OK {} octets", message.size())];
                let stuffed = String::from_utf8_lossy(&message.dot_stuffed()).into_owned();
                out.extend(stuffed.lines().map(str::to_owned));
                out
            }
            Err(error) => vec![error],
        }
    }

    fn top(&self, rest: &str) -> Vec<String> {
        let mut parts = rest.split_whitespace();
        let number = parts.next().unwrap_or("");
        let lines: usize = parts.next().and_then(|value| value.parse().ok()).unwrap_or(0);
        let Ok(index) = self.message(number) else {
            return vec![String::from("-ERR no such message")];
        };
        let crlf = self.messages[index].crlf();
        let text = String::from_utf8_lossy(&crlf);
        let mut header_done = false;
        let mut body_lines = 0;
        let mut out = vec![String::from("+OK")];
        for line in text.lines() {
            let stuffed = if line.starts_with('.') { format!(".{line}") } else { line.to_owned() };
            if !header_done {
                out.push(stuffed);
                if line.is_empty() {
                    header_done = true;
                }
            } else if body_lines < lines {
                out.push(stuffed);
                body_lines += 1;
            }
        }
        out.push(String::from("."));
        out
    }

    fn dele(&mut self, rest: &str) -> Vec<String> {
        match self.message(rest) {
            Ok(index) => {
                self.deleted.insert(index);
                vec![format!("+OK message {} deleted", index + 1)]
            }
            Err(error) => vec![error],
        }
    }
}

/// A POP3 client failure.
#[derive(Debug)]
pub enum Pop3Error {
    /// The connection failed.
    Io(io::Error),
    /// The server answered `-ERR`.
    Refused(String),
    /// The wire did not have the shape the protocol requires.
    Protocol(String),
}

impl fmt::Display for Pop3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "i/o: {error}"),
            Self::Refused(text) => write!(f, "refused: {text}"),
            Self::Protocol(text) => write!(f, "protocol: {text}"),
        }
    }
}

impl std::error::Error for Pop3Error {}

impl From<io::Error> for Pop3Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// A POP3 client over a duplex stream.
pub struct Pop3Client<S: Read + Write> {
    stream: BufReader<S>,
}

impl<S: Read + Write> Pop3Client<S> {
    /// A client over an open stream.
    pub fn new(stream: S) -> Self {
        Self { stream: BufReader::new(stream) }
    }

    fn read_line(&mut self) -> Result<String, Pop3Error> {
        let mut line = String::new();
        if self.stream.read_line(&mut line)? == 0 {
            return Err(Pop3Error::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "server closed the connection",
            )));
        }
        Ok(line.trim_end_matches(['\r', '\n']).to_owned())
    }

    /// Send a command and answer the single status line.
    pub fn command(&mut self, line: &str) -> Result<String, Pop3Error> {
        if line.contains(['\r', '\n']) {
            return Err(Pop3Error::Protocol(String::from("newline in command")));
        }
        let stream = self.stream.get_mut();
        stream.write_all(line.as_bytes())?;
        stream.write_all(b"\r\n")?;
        stream.flush()?;
        let reply = self.read_line()?;
        if let Some(text) = reply.strip_prefix("+OK") {
            Ok(text.trim_start().to_owned())
        } else if let Some(text) = reply.strip_prefix("-ERR") {
            Err(Pop3Error::Refused(text.trim_start().to_owned()))
        } else {
            Err(Pop3Error::Protocol(format!("bad status line: {reply}")))
        }
    }

    fn multiline(&mut self) -> Result<Vec<String>, Pop3Error> {
        let mut out = Vec::new();
        loop {
            let line = self.read_line()?;
            if line == "." {
                return Ok(out);
            }
            out.push(line.strip_prefix("..").map(|rest| format!(".{rest}")).unwrap_or(line));
        }
    }

    /// Read the greeting.
    pub fn greet(&mut self) -> Result<String, Pop3Error> {
        let reply = self.read_line()?;
        match reply.strip_prefix("+OK") {
            Some(text) => Ok(text.trim_start().to_owned()),
            None => Err(Pop3Error::Refused(reply)),
        }
    }

    /// `USER`.
    pub fn user(&mut self, user: &str) -> Result<String, Pop3Error> {
        self.command(&format!("USER {user}"))
    }

    /// `PASS`.
    pub fn pass(&mut self, password: &str) -> Result<String, Pop3Error> {
        self.command(&format!("PASS {password}"))
    }

    /// `STAT`: message count and octets.
    pub fn stat(&mut self) -> Result<(usize, usize), Pop3Error> {
        let text = self.command("STAT")?;
        let mut parts = text.split_whitespace();
        let count = parts
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or_else(|| Pop3Error::Protocol(text.clone()))?;
        let size =
            parts.next().and_then(|value| value.parse().ok()).ok_or(Pop3Error::Protocol(text))?;
        Ok((count, size))
    }

    /// `LIST`: (number, octets) pairs.
    pub fn list(&mut self) -> Result<Vec<(usize, usize)>, Pop3Error> {
        self.command("LIST")?;
        let mut out = Vec::new();
        for line in self.multiline()? {
            let mut parts = line.split_whitespace();
            if let (Some(number), Some(size)) = (parts.next(), parts.next())
                && let (Ok(number), Ok(size)) = (number.parse(), size.parse())
            {
                out.push((number, size));
            }
        }
        Ok(out)
    }

    /// `UIDL`: (number, uid) pairs.
    pub fn uidl(&mut self) -> Result<Vec<(usize, String)>, Pop3Error> {
        self.command("UIDL")?;
        let mut out = Vec::new();
        for line in self.multiline()? {
            let mut parts = line.splitn(2, char::is_whitespace);
            if let (Some(number), Some(uid)) = (parts.next(), parts.next())
                && let Ok(number) = number.parse()
            {
                out.push((number, uid.trim().to_owned()));
            }
        }
        Ok(out)
    }

    /// `RETR`.
    pub fn retr(&mut self, number: usize) -> Result<Vec<u8>, Pop3Error> {
        self.command(&format!("RETR {number}"))?;
        let lines = self.multiline()?;
        let mut out = Vec::new();
        for line in lines {
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        Ok(out)
    }

    /// `DELE`.
    pub fn dele(&mut self, number: usize) -> Result<String, Pop3Error> {
        self.command(&format!("DELE {number}"))
    }

    /// `RSET`.
    pub fn rset(&mut self) -> Result<String, Pop3Error> {
        self.command("RSET")
    }

    /// `QUIT`.
    pub fn quit(&mut self) -> Result<String, Pop3Error> {
        self.command("QUIT")
    }
}

/// Serve one POP3 conversation and apply deletions to the store on QUIT.
pub fn serve<R: BufRead, W: Write, S: MailStore>(
    mut reader: R,
    mut writer: W,
    store: &mut S,
    mailbox: &str,
    user: &str,
    password: &str,
) -> io::Result<()> {
    let messages: Vec<Pop3Message> =
        store.messages(mailbox)?.iter().map(Pop3Message::from_stored).collect();
    let mut server = Pop3Server::new(user, password, messages);
    writeln!(writer, "+OK r9 POP3 ready\r")?;
    writer.flush()?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        let closed = line.trim().eq_ignore_ascii_case("QUIT");
        for reply in server.command(&line) {
            writeln!(writer, "{reply}\r")?;
        }
        writer.flush()?;
        if closed {
            let mut deleted = server.deletions();
            deleted.sort_unstable_by(|a, b| b.cmp(a));
            for index in deleted {
                let _ = store.remove(mailbox, index);
            }
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbox::MemMailStore;

    fn server() -> Pop3Server {
        let messages = vec![
            Pop3Message {
                raw: b"Subject: one\n\nfirst body\n.leading dot\n".to_vec(),
                uid: String::from("uid-1"),
            },
            Pop3Message {
                raw: b"Subject: two\n\nsecond body\n".to_vec(),
                uid: String::from("uid-2"),
            },
        ];
        Pop3Server::new("glenda", "secret", messages)
    }

    #[test]
    fn authorization_and_stat() {
        let mut store = server();
        let server = &mut store;
        assert!(server.command("STAT")[0].starts_with("-ERR"));
        assert!(server.command("USER nobody")[0].starts_with("+OK"));
        assert!(server.command("PASS wrong")[0].starts_with("-ERR"));
        assert_eq!(server.state(), Pop3State::Authorization);
        assert!(server.command("USER glenda")[0].starts_with("+OK"));
        assert!(server.command("PASS secret")[0].starts_with("+OK"));
        assert_eq!(server.state(), Pop3State::Transaction);
        let stat = server.command("STAT");
        assert!(stat[0].starts_with("+OK 2 "));
    }

    #[test]
    fn list_uidl_retr_and_top() {
        let mut server = server();
        login(&mut server);
        assert_eq!(server.command("LIST")[0], "+OK 2 messages");
        let list = server.command("LIST 1");
        assert!(list[0].starts_with("+OK 1 "));
        let uidl = server.command("UIDL");
        assert!(uidl.contains(&String::from("1 uid-1")));
        let retr = server.command("RETR 1");
        assert!(retr[0].starts_with("+OK"));
        assert!(retr.iter().any(|line| line == "..leading dot"));
        assert_eq!(retr.last().map(String::as_str), Some("."));
        let top = server.command("TOP 2 1");
        assert!(top.iter().any(|line| line == "Subject: two"));
        assert!(top.iter().any(|line| line == "second body"));
        assert_eq!(top.last().map(String::as_str), Some("."));
    }

    #[test]
    fn delete_reset_and_quit() {
        let mut server = server();
        login(&mut server);
        assert!(server.command("DELE 1")[0].starts_with("+OK"));
        assert!(server.command("RETR 1")[0].starts_with("-ERR"));
        let stat = server.command("STAT");
        assert!(stat[0].starts_with("+OK 1 "));
        assert_eq!(server.deletions(), vec![0]);
        assert!(server.command("RSET")[0].starts_with("+OK"));
        assert!(server.deletions().is_empty());
        assert!(server.command("DELE 1")[0].starts_with("+OK"));
        assert!(server.command("QUIT")[0].starts_with("+OK"));
        assert_eq!(server.state(), Pop3State::Closed);
        assert!(server.command("NOOP")[0].starts_with("-ERR"));
    }

    fn login(server: &mut Pop3Server) {
        server.command("USER glenda");
        server.command("PASS secret");
    }

    #[test]
    fn client_round_trip_over_tcp() {
        use std::net::{TcpListener, TcpStream};
        use std::sync::{Arc, Mutex};

        let messages =
            vec![Pop3Message { raw: b"Subject: one\n\nbody\n".to_vec(), uid: String::from("u1") }];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = Arc::new(Mutex::new(Pop3Server::new("g", "p", messages)));
        let server_handle = std::thread::spawn({
            let server = Arc::clone(&server);
            move || {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                let mut line = String::new();
                writeln!(writer, "+OK ready\r").unwrap();
                writer.flush().unwrap();
                while reader.read_line(&mut line).unwrap() > 0 {
                    let quit = line.trim().eq_ignore_ascii_case("QUIT");
                    let replies = server.lock().unwrap().command(&line);
                    for reply in replies {
                        writeln!(writer, "{reply}\r").unwrap();
                    }
                    writer.flush().unwrap();
                    line.clear();
                    if quit {
                        break;
                    }
                }
            }
        });
        let stream = TcpStream::connect(address).unwrap();
        let mut client = Pop3Client::new(stream);
        assert!(client.greet().unwrap().contains("ready"));
        client.user("g").unwrap();
        client.pass("p").unwrap();
        assert_eq!(client.stat().unwrap().0, 1);
        assert_eq!(client.list().unwrap().len(), 1);
        let raw = client.retr(1).unwrap();
        assert!(String::from_utf8_lossy(&raw).contains("Subject: one"));
        client.quit().unwrap();
        let _ = server_handle.join();
    }

    #[test]
    fn serve_applies_deletions_to_the_store() {
        use std::io::Cursor;
        let mut store = MemMailStore::new();
        store.append("glenda", "From a", b"Subject: one\n\nbody\n").unwrap();
        store.append("glenda", "From b", b"Subject: two\n\nbody\n").unwrap();
        let script = b"USER glenda\r\nPASS secret\r\nDELE 1\r\nQUIT\r\n".to_vec();
        let mut out = Vec::new();
        serve(Cursor::new(script), &mut out, &mut store, "glenda", "glenda", "secret").unwrap();
        assert_eq_subject(&store.messages("glenda").unwrap()[0], "two");
        assert!(String::from_utf8_lossy(&out).contains("deleted"));
    }

    #[test]
    fn client_rejects_command_injection_and_top_dot_stuffs() {
        use std::io::Cursor;
        struct Dummy(Cursor<Vec<u8>>);
        impl Read for Dummy {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.0.read(buf)
            }
        }
        impl Write for Dummy {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut client = Pop3Client::new(Dummy(Cursor::new(b"+OK\r\n".to_vec())));
        assert!(client.user("glenda\r\nDELE 1").is_err());

        let mut srv = server();
        login(&mut srv);
        let top = srv.command("TOP 1 5");
        assert!(
            top.iter().any(|l| l == "..leading dot"),
            "TOP must dot-stuff leading dot lines: {top:?}"
        );
    }

    fn assert_eq_subject(message: &crate::mbox::StoredMessage, want: &str) {
        assert_eq!(upas::Message::parse(&message.raw).subject().as_deref(), Some(want));
    }
}
