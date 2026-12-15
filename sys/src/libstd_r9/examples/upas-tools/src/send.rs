//! `upas/send`, `qer` and `runq`: route a message through the rewrite
//! rules, deliver it locally, dispatch it by SMTP, or leave it in the spool
//! for a retry.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::time::Duration;

use crate::addr::{MailAddr, parse_recipients, unique};
use crate::alias::AliasDb;
use crate::mbox::MailStore;
use crate::queue::{Queue, QueueEntry, QueueTransport, RetryPolicy};
use crate::rewrite::{Resolver, RewriteEngine, Route};
use crate::smtp::SmtpClient;
use crate::util::{from_line, now_unix};

/// How the mail system is configured.
#[derive(Clone, Debug)]
pub struct SendConfig {
    /// This host's name.
    pub hostname: String,
    /// Root of `/mail/box`.
    pub mail_root: PathBuf,
    /// Root of the spool.
    pub queue_root: PathBuf,
    /// Domains delivered locally.
    pub local_domains: BTreeSet<String>,
    /// The SMTP port used for remote delivery.
    pub smtp_port: u16,
    /// The rewrite file, when one is present.
    pub rewrite_path: Option<PathBuf>,
    /// The `namefiles` list.
    pub namefiles: Vec<PathBuf>,
    /// Retry policy for the spool.
    pub retry: RetryPolicy,
}

impl SendConfig {
    /// A configuration for a host and a local mail root.
    pub fn new(hostname: impl Into<String>, mail_root: impl Into<PathBuf>) -> Self {
        let hostname = hostname.into();
        let mut local = BTreeSet::new();
        local.insert(hostname.clone());
        local.insert(String::from("localhost"));
        Self {
            hostname,
            mail_root: mail_root.into(),
            queue_root: PathBuf::from("/mail/queue"),
            local_domains: local,
            smtp_port: 25,
            rewrite_path: None,
            namefiles: Vec::new(),
            retry: RetryPolicy::default(),
        }
    }

    /// Read the `R9_*` environment overrides.
    pub fn from_env() -> Self {
        let hostname = std::env::var("R9_HOSTNAME").unwrap_or_else(|_| String::from("r9"));
        let mail_root = std::env::var("R9_MAIL_ROOT").unwrap_or_else(|_| String::from("/mail/box"));
        let mut config = Self::new(hostname, mail_root);
        config.queue_root = PathBuf::from(
            std::env::var("R9_QUEUE_ROOT").unwrap_or_else(|_| String::from("/mail/queue")),
        );
        config.smtp_port =
            std::env::var("R9_SMTP_PORT").ok().and_then(|value| value.parse().ok()).unwrap_or(25);
        config.rewrite_path = std::env::var_os("R9_REWRITE").map(PathBuf::from);
        if let Ok(list) = std::env::var("R9_NAMEFILES") {
            config.namefiles =
                list.split(':').filter(|part| !part.is_empty()).map(PathBuf::from).collect();
        }
        if let Ok(domains) = std::env::var("R9_LOCAL_DOMAINS") {
            for domain in domains.split(',').filter(|part| !part.is_empty()) {
                config.local_domains.insert(domain.to_ascii_lowercase());
            }
        }
        config
    }

    /// The configured rewrite engine, falling back to direct delivery.
    pub fn engine(&self, sender: &str) -> RewriteEngine {
        let mut engine = match self.rewrite_path.as_ref().and_then(|path| fs::read(path).ok()) {
            Some(bytes) => RewriteEngine::parse(&String::from_utf8_lossy(&bytes), &self.hostname),
            None => RewriteEngine::builtin(&self.hostname),
        };
        for domain in &self.local_domains {
            engine.add_local_domain(domain);
        }
        engine.set_sender(sender);
        engine
    }

    /// The alias database, or an empty one.
    pub fn aliases(&self) -> AliasDb {
        if self.namefiles.is_empty() {
            return AliasDb::new();
        }
        AliasDb::load_lists(&self.namefiles).unwrap_or_default()
    }
}

struct AliasView<'a>(&'a AliasDb);

impl Resolver for AliasView<'_> {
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

/// The outcome of one send.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeliveryReport {
    /// Addresses delivered locally or by SMTP.
    pub delivered: Vec<String>,
    /// Addresses left in the spool.
    pub queued: Vec<String>,
    /// Addresses refused, with the reason.
    pub rejected: Vec<(String, String)>,
}

/// Remote SMTP dispatch.
pub trait RemoteDispatch {
    /// Send a message to one host.
    fn send(
        &mut self,
        host: &str,
        sender: &str,
        recipients: &[String],
        data: &[u8],
    ) -> Result<(), String>;
}

/// Dispatch over a TCP connection with the SMTP client.
#[derive(Clone, Debug)]
pub struct SmtpDispatch {
    /// The port to connect to.
    pub port: u16,
    /// The client name sent in EHLO.
    pub hostname: String,
}

impl SmtpDispatch {
    /// A dispatcher for a port.
    pub fn new(port: u16, hostname: impl Into<String>) -> Self {
        Self { port, hostname: hostname.into() }
    }
}

impl RemoteDispatch for SmtpDispatch {
    fn send(
        &mut self,
        host: &str,
        sender: &str,
        recipients: &[String],
        data: &[u8],
    ) -> Result<(), String> {
        let address =
            if host.contains(':') { host.to_owned() } else { format!("{host}:{}", self.port) };
        let stream = TcpStream::connect(&address).map_err(|error| error.to_string())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(60)));
        let mut client = SmtpClient::new(stream);
        client.hostname = self.hostname.clone();
        client.greet().map_err(|error| error.to_string())?;
        client.send_message(sender, recipients, data).map_err(|error| error.to_string())?;
        let _ = client.quit();
        Ok(())
    }
}

/// A command runner for `|` routes.
pub trait CommandRunner {
    /// Run a command with the message on standard input.
    fn run(&mut self, command: &str, input: &[u8]) -> Result<(), String>;
}

/// Run commands through the host shell.
#[derive(Clone, Debug, Default)]
pub struct ProcessRunner;

impl CommandRunner for ProcessRunner {
    fn run(&mut self, command: &str, input: &[u8]) -> Result<(), String> {
        let shell = std::env::var("R9_SHELL").unwrap_or_else(|_| String::from("sh"));
        let mut child = std::process::Command::new(shell)
            .arg("-c")
            .arg(command)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| error.to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(input).map_err(|error| error.to_string())?;
        }
        let output = child.wait_with_output().map_err(|error| error.to_string())?;
        if output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "command exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }
}

/// One send operation over a store, a dispatcher and the spool.
pub struct Delivery<'a> {
    /// The configuration.
    pub config: &'a SendConfig,
    /// Local mailboxes.
    pub store: &'a mut dyn MailStore,
    /// Remote SMTP.
    pub dispatch: &'a mut dyn RemoteDispatch,
    /// Pipe commands.
    pub runner: &'a mut dyn CommandRunner,
    /// The spool.
    pub queue: &'a Queue,
    /// The rewrite rules.
    pub engine: &'a RewriteEngine,
    /// Alias definitions.
    pub aliases: &'a AliasDb,
    /// The current time.
    pub now: i64,
}

impl Delivery<'_> {
    /// Route and deliver one message.
    pub fn send(
        &mut self,
        sender: &MailAddr,
        recipients: &[MailAddr],
        raw: &[u8],
    ) -> io::Result<DeliveryReport> {
        let mut report = DeliveryReport::default();
        let expanded = self.expand_recipients(recipients);
        let mut view = AliasView(self.aliases);
        let mut remote: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for recipient in &expanded {
            for route in self.engine.route(recipient, &mut view, false) {
                match route {
                    Route::Local(mailbox) => {
                        self.store.append(
                            &mailbox,
                            &from_line(&sender.address(), self.now),
                            raw,
                        )?;
                        report.delivered.push(recipient.address());
                    }
                    Route::File(path) => {
                        match append_file(&path, &from_line(&sender.address(), self.now), raw) {
                            Ok(()) => report.delivered.push(recipient.address()),
                            Err(error) => {
                                report.rejected.push((recipient.address(), error.to_string()));
                            }
                        }
                    }
                    Route::Remote { host, address } => {
                        remote.entry(host).or_default().push((recipient.address(), address));
                    }
                    Route::Pipe(command) => match self.runner.run(&command, raw) {
                        Ok(()) => report.delivered.push(recipient.address()),
                        Err(error) => report.rejected.push((recipient.address(), error)),
                    },
                    Route::Reject(reason) => report.rejected.push((recipient.address(), reason)),
                    Route::Drop => {}
                }
            }
        }
        for (host, group) in remote {
            let addresses: Vec<String> = group.iter().map(|(_, address)| address.clone()).collect();
            match self.dispatch.send(&host, &sender.address(), &addresses, raw) {
                Ok(()) => report.delivered.extend(group.into_iter().map(|(display, _)| display)),
                Err(error) => {
                    match self.queue.enqueue_at(&sender.address(), &addresses, raw, self.now) {
                        Ok(_) => {
                            report.queued.extend(group.into_iter().map(|(display, _)| display))
                        }
                        Err(queue_error) => {
                            for (display, _) in group {
                                report
                                    .rejected
                                    .push((display, format!("{error}; queue: {queue_error}")));
                            }
                        }
                    }
                }
            }
        }
        Ok(report)
    }

    fn expand_recipients(&self, recipients: &[MailAddr]) -> Vec<MailAddr> {
        let mut out = Vec::new();
        for recipient in recipients {
            self.expand_one(recipient, 0, &mut out);
        }
        unique(out)
    }

    fn expand_one(&self, address: &MailAddr, depth: usize, out: &mut Vec<MailAddr>) {
        if depth < 16
            && address.domain.is_empty()
            && self.aliases.aliases().contains_key(&address.local.to_ascii_lowercase())
        {
            for value in self.aliases.expand(&address.local) {
                if let Some(nested) = MailAddr::parse(&value) {
                    self.expand_one(&nested, depth + 1, out);
                }
            }
        } else {
            out.push(address.clone());
        }
    }
}

fn append_file(path: &str, separator: &str, raw: &[u8]) -> io::Result<()> {
    if let Some(parent) = std::path::Path::new(path).parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{separator}")?;
    file.write_all(raw)?;
    if !raw.ends_with(b"\n") {
        file.write_all(b"\n")?;
    }
    file.flush()
}

/// Add the headers a raw submission may lack.
pub fn ensure_headers(raw: &[u8], sender: &str, now: i64) -> Vec<u8> {
    let message = crate::mail::parse(raw);
    let present =
        |name: &str| message.as_ref().is_some_and(|message| message.header(name).is_some());
    let mut prefix = Vec::new();
    if !present("From") {
        let clean_sender: String = sender.chars().filter(|&c| c != '\r' && c != '\n').collect();
        prefix.extend_from_slice(format!("From: {clean_sender}\n").as_bytes());
    }
    if !present("Date") {
        prefix.extend_from_slice(
            format!("Date: {}\n", crate::util::format_rfc5322_date(now)).as_bytes(),
        );
    }
    if !present("Message-ID") {
        prefix.extend_from_slice(
            format!("Message-ID: <{:x}.{}@r9>\n", now, std::process::id()).as_bytes(),
        );
    }
    if prefix.is_empty() {
        return raw.to_vec();
    }
    let mut out = prefix;
    out.extend_from_slice(raw);
    out
}

/// A spool transport that sends by SMTP and delivers local recipients.
pub struct SpoolTransport<'a> {
    /// SMTP dispatch.
    pub dispatch: &'a mut dyn RemoteDispatch,
    /// Local mailbox store.
    pub store: &'a mut dyn MailStore,
    /// Domains delivered locally.
    pub local_domains: BTreeSet<String>,
    /// Mailbox root.
    pub mail_root: PathBuf,
    /// The clock.
    pub now: i64,
}

impl QueueTransport for SpoolTransport<'_> {
    fn deliver(&mut self, entry: &QueueEntry) -> Result<(), String> {
        let mut remote: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for recipient in &entry.recipients {
            let Some(address) = MailAddr::parse(recipient) else {
                return Err(format!("bad recipient {recipient}"));
            };
            if address.is_local(&self.local_domains) {
                let mailbox = if address.local.is_empty() {
                    String::from("none")
                } else {
                    address.local.clone()
                };
                self.store
                    .append(&mailbox, &from_line(&entry.sender, self.now), &entry.data)
                    .map_err(|error| error.to_string())?;
            } else {
                remote.entry(address.domain.clone()).or_default().push(address.address());
            }
        }
        for (host, recipients) in remote {
            self.dispatch.send(&host, &entry.sender, &recipients, &entry.data)?;
        }
        Ok(())
    }
}

/// Read a message from a reader.
pub fn read_message<R: Read>(mut reader: R) -> io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    reader.read_to_end(&mut raw)?;
    Ok(raw)
}

/// Parse recipients from command-line words.
pub fn recipients(words: &[String]) -> Vec<MailAddr> {
    parse_recipients(words)
}

/// The current time, for callers that do not carry one.
pub fn clock() -> i64 {
    now_unix()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mbox::MemMailStore;
    use crate::util::TempDir;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct RecordingDispatch {
        sent: Arc<Mutex<SentCalls>>,
        fail: Arc<Mutex<bool>>,
    }

    type SentCalls = Vec<(String, String, Vec<String>, Vec<u8>)>;

    impl RemoteDispatch for RecordingDispatch {
        fn send(
            &mut self,
            host: &str,
            sender: &str,
            recipients: &[String],
            data: &[u8],
        ) -> Result<(), String> {
            if *self.fail.lock().unwrap() {
                return Err(String::from("no route"));
            }
            self.sent.lock().unwrap().push((
                host.to_owned(),
                sender.to_owned(),
                recipients.to_vec(),
                data.to_vec(),
            ));
            Ok(())
        }
    }

    #[derive(Default)]
    struct NoRunner;

    impl CommandRunner for NoRunner {
        fn run(&mut self, _command: &str, _input: &[u8]) -> Result<(), String> {
            Ok(())
        }
    }

    fn config(dir: &TempDir) -> SendConfig {
        let mut config = SendConfig::new("r9.example", dir.join("box"));
        config.queue_root = dir.join("queue");
        config.local_domains.insert(String::from("r9.example"));
        config
    }

    #[test]
    fn local_delivery_and_alias_expansion() {
        let dir = TempDir::new("send-local").unwrap();
        let config = config(&dir);
        let mut aliases = AliasDb::new();
        aliases.insert("postmaster", vec![String::from("glenda")]);
        let engine = config.engine("alice@r9.example");
        let mut store = MemMailStore::new();
        let mut dispatch = RecordingDispatch::default();
        let mut runner = NoRunner;
        let queue = Queue::new(&config.queue_root);
        let mut delivery = Delivery {
            config: &config,
            store: &mut store,
            dispatch: &mut dispatch,
            runner: &mut runner,
            queue: &queue,
            engine: &engine,
            aliases: &aliases,
            now: 1000,
        };
        let sender = MailAddr::new("alice", "r9.example");
        let report = delivery
            .send(&sender, &[MailAddr::local("postmaster")], b"Subject: hi\n\nbody\n")
            .unwrap();
        assert_eq!(report.delivered, vec![String::from("glenda")]);
        let messages = store.messages("glenda").unwrap();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].from_line.contains("alice@r9.example"));
        assert_eq!(crate::mail::subject(&messages[0].raw).as_deref(), Some("hi"));
    }

    #[test]
    fn remote_dispatch_and_queue_on_failure() {
        let dir = TempDir::new("send-remote").unwrap();
        let config = config(&dir);
        let engine = config.engine("alice@r9.example");
        let aliases = AliasDb::new();
        let mut store = MemMailStore::new();
        let sent = RecordingDispatch::default();
        let mut dispatch = sent.clone();
        let mut runner = NoRunner;
        let queue = Queue::new(&config.queue_root);
        let sender = MailAddr::new("alice", "r9.example");
        let report = {
            let mut delivery = Delivery {
                config: &config,
                store: &mut store,
                dispatch: &mut dispatch,
                runner: &mut runner,
                queue: &queue,
                engine: &engine,
                aliases: &aliases,
                now: 2000,
            };
            delivery
                .send(&sender, &[MailAddr::new("bob", "example.com")], b"Subject: out\n\nbody\n")
                .unwrap()
        };
        assert_eq!(report.delivered, vec![String::from("bob@example.com")]);
        assert!(report.queued.is_empty());
        let calls = sent.sent.lock().unwrap();
        assert_eq!(calls[0].0, "example.com");
        assert_eq!(calls[0].2, vec![String::from("bob@example.com")]);
        drop(calls);
        // Now make the network fail: the message goes to the spool.
        *sent.fail.lock().unwrap() = true;
        let report = {
            let mut delivery = Delivery {
                config: &config,
                store: &mut store,
                dispatch: &mut sent.clone(),
                runner: &mut runner,
                queue: &queue,
                engine: &engine,
                aliases: &aliases,
                now: 3000,
            };
            delivery
                .send(
                    &sender,
                    &[MailAddr::new("carol", "example.org")],
                    b"Subject: later\n\nbody\n",
                )
                .unwrap()
        };
        assert_eq!(report.queued, vec![String::from("carol@example.org")]);
        assert_eq!(queue.entries().unwrap().len(), 1);
    }

    #[test]
    fn local_domains_route_home_and_files_can_be_targeted() {
        let dir = TempDir::new("send-rules").unwrap();
        let rules = dir.join("rewrite");
        fs::write(
            &rules,
            "local!(.*)\t>>\t/mail/box/\\1/mbox\nr9.example!(.*)\t>>\t/mail/box/\\1/mbox\n.*!(.*)\t>>\t".to_string()
                + &dir.join("catchall").to_string_lossy()
                + "\n",
        )
        .unwrap();
        let mut config = config(&dir);
        config.rewrite_path = Some(rules);
        let engine = config.engine("a@b");
        let mut store = MemMailStore::new();
        let mut dispatch = RecordingDispatch::default();
        let mut runner = NoRunner;
        let queue = Queue::new(&config.queue_root);
        let mut delivery = Delivery {
            config: &config,
            store: &mut store,
            dispatch: &mut dispatch,
            runner: &mut runner,
            queue: &queue,
            engine: &engine,
            aliases: &AliasDb::new(),
            now: 1,
        };
        let sender = MailAddr::local("x");
        let report = delivery
            .send(
                &sender,
                &[
                    MailAddr::local("glenda"),
                    MailAddr::new("bob", "r9.example"),
                    MailAddr::new("z", "far.example"),
                ],
                b"Subject: rules\n\nbody\n",
            )
            .unwrap();
        assert_eq!(report.delivered.len(), 3);
        assert_eq_subject(store.messages("glenda").unwrap().first().unwrap(), "rules");
        assert!(!fs::read(dir.join("catchall")).unwrap().is_empty());
    }

    fn assert_eq_subject(message: &crate::mbox::StoredMessage, want: &str) {
        assert_eq!(crate::mail::subject(&message.raw).as_deref(), Some(want));
    }

    #[test]
    fn spool_transport_delivers_queued_remote_mail() {
        let dir = TempDir::new("spool").unwrap();
        let config = config(&dir);
        let queue = Queue::new(&config.queue_root);
        queue
            .enqueue_at(
                "a@r9.example",
                &[String::from("b@example.com"), String::from("c@r9.example")],
                b"Subject: q\n\nbody\n",
                0,
            )
            .unwrap();
        let sent = RecordingDispatch::default();
        let mut dispatch = sent.clone();
        let mut store = MemMailStore::new();
        let mut transport = SpoolTransport {
            dispatch: &mut dispatch,
            store: &mut store,
            local_domains: config.local_domains.clone(),
            mail_root: config.mail_root.clone(),
            now: 1,
        };
        let report = queue.run_due(0, &mut transport, &RetryPolicy::default()).unwrap();
        assert_eq!(report.sent, 1);
        assert_eq!(sent.sent.lock().unwrap().len(), 1);
        assert_eq!(store.messages("c").unwrap().len(), 1);
    }
}
