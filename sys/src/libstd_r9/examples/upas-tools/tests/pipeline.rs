//! End-to-end host tests for the upas mail pipeline.

use std::collections::BTreeSet;
use std::io::BufReader;
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use mail_parser::MimeHeaders;
use upas_tools::addr::MailAddr;
use upas_tools::alias::AliasDb;
use upas_tools::bayes::{BayesDb, Class, tokenize_message};
use upas_tools::filter::{
    DeliverConfig, MailingList, Operation, filter_and_deliver, mlmgr, parse_filter_rules,
};
use upas_tools::imap::{ImapServer, ImapState};
use upas_tools::marshal::{Attachment, MessageBuilder};
use upas_tools::mbox::{FileMailStore, MailStore, MemMailStore};
use upas_tools::nedmail::Nedmail;
use upas_tools::pop3::{Pop3Server, Pop3State};
use upas_tools::queue::{Queue, QueueTransport, RetryPolicy};
use upas_tools::rewrite::RewriteEngine;
use upas_tools::send::{Delivery, RemoteDispatch, SendConfig};
use upas_tools::smtp::{ServerConfig, SmtpClient, run_session};
use upas_tools::util::TempDir;

struct NoRunner;

impl upas_tools::send::CommandRunner for NoRunner {
    fn run(&mut self, _command: &str, _input: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

struct Recording {
    calls: Arc<Mutex<usize>>,
    fail: bool,
}

impl RemoteDispatch for Recording {
    fn send(
        &mut self,
        _host: &str,
        _sender: &str,
        _recipients: &[String],
        _data: &[u8],
    ) -> Result<(), String> {
        *self.calls.lock().unwrap() += 1;
        if self.fail { Err(String::from("unreachable")) } else { Ok(()) }
    }
}

fn config(dir: &TempDir) -> SendConfig {
    let mut config = SendConfig::new("r9.example", dir.join("box"));
    config.queue_root = dir.join("queue");
    config.local_domains.insert(String::from("r9.example"));
    config
}

#[test]
fn marshal_send_writes_a_local_mbox() {
    let dir = TempDir::new("pipe-local").unwrap();
    let config = config(&dir);
    let raw = MessageBuilder::new("Alice <alice@r9.example>")
        .to("Bob <bob@r9.example>")
        .subject("pipeline")
        .body(b"one line\n".to_vec())
        .attach(Attachment::typed("notes.txt", "text/plain", b"attached\n".to_vec()))
        .build();
    let engine = config.engine("alice@r9.example");
    let aliases = AliasDb::new();
    let mut store = FileMailStore::new(&config.mail_root);
    let mut dispatch = Recording { calls: Arc::new(Mutex::new(0)), fail: false };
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
    let report = delivery
        .send(&MailAddr::new("alice", "r9.example"), &[MailAddr::new("bob", "r9.example")], &raw)
        .unwrap();
    assert_eq!(report.delivered, vec![String::from("bob@r9.example")]);
    let messages = store.messages("bob").unwrap();
    assert_eq!(messages.len(), 1);
    let parsed = upas::Message::parse(&messages[0].raw);
    assert_eq!(parsed.subject().as_deref(), Some("pipeline"));
    assert_eq!(parsed.parts().len(), 2);
    assert_eq!(parsed.parts()[1].decoded_body(), b"attached\n");
}

#[test]
fn utf8_subject_and_nested_attachments_survive_send_and_filter() {
    let subject = "Re: héllo wörld — 日本語 🚙";
    let binary: Vec<u8> = (0..=255u8).collect();
    let raw = MessageBuilder::new("Alice <alice@r9.example>")
        .to("Bob <bob@r9.example>")
        .subject(subject)
        .body(b"nested body\n".to_vec())
        .attach(Attachment::typed("one.txt", "text/plain", b"first\n".to_vec()))
        .attach(Attachment::typed("two.bin", "application/octet-stream", binary.clone()))
        .build();
    let dir = TempDir::new("pipe-mime").unwrap();
    let config = config(&dir);
    let engine = config.engine("alice@r9.example");
    let mut store = FileMailStore::new(&config.mail_root);
    let mut dispatch = Recording { calls: Arc::new(Mutex::new(0)), fail: false };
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
        now: 1000,
    };
    delivery
        .send(&MailAddr::new("alice", "r9.example"), &[MailAddr::new("bob", "r9.example")], &raw)
        .unwrap();
    let stored = &store.messages("bob").unwrap()[0].raw;
    let parsed = upas_tools::mail::parse(stored).unwrap();
    assert_eq!(parsed.subject(), Some(subject));
    let attachments: Vec<_> = parsed
        .attachments()
        .map(|part| {
            (part.attachment_name().unwrap_or_default().to_owned(), part.contents().to_vec())
        })
        .collect();
    assert_eq!(attachments.len(), 2);
    assert_eq!(attachments[0], (String::from("one.txt"), b"first\n".to_vec()));
    assert_eq!(attachments[1], (String::from("two.bin"), binary));

    let header_rules = parse_filter_rules(&[String::from("(?s).*héllo.*"), String::from("utf8")]);
    let mut header_store = MemMailStore::new();
    let mailbox = filter_and_deliver(
        &DeliverConfig::default(),
        &header_rules,
        &raw,
        &mut header_store,
        true,
        false,
    )
    .unwrap();
    assert_eq!(mailbox, "utf8");

    let body_rules =
        parse_filter_rules(&[String::from("(?s).*nested body.*"), String::from("bodybox")]);
    let mut body_store = MemMailStore::new();
    let mailbox = filter_and_deliver(
        &DeliverConfig::default(),
        &body_rules,
        &raw,
        &mut body_store,
        false,
        true,
    )
    .unwrap();
    assert_eq!(mailbox, "bodybox");
}

#[test]
fn smtp_loopback_delivers_to_the_local_mbox() {
    let dir = TempDir::new("pipe-smtp").unwrap();
    let root = dir.join("box");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let root_clone = root.clone();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        let mut config = ServerConfig::default();
        config.local_domains.insert(String::from("r9.example"));
        run_session(reader, stream, config, "127.0.0.1", |envelope| {
            let mut store = FileMailStore::new(&root_clone);
            for recipient in &envelope.recipients {
                let mailbox =
                    recipient.rsplit_once('@').map(|(local, _)| local).unwrap_or(recipient);
                store
                    .append(
                        mailbox,
                        &upas_tools::util::from_line(&envelope.from, 1),
                        &envelope.data,
                    )
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        })
        .unwrap();
    });
    let raw = MessageBuilder::new("alice@r9.example")
        .to("bob@r9.example")
        .subject("loopback")
        .body(b"hello smtp\n".to_vec())
        .build();
    let stream = TcpStream::connect(address).unwrap();
    let mut client = SmtpClient::new(stream);
    client.greet().unwrap();
    client.send_message("alice@r9.example", &[String::from("bob@r9.example")], &raw).unwrap();
    client.quit().unwrap();
    server.join().unwrap();
    let mut store = FileMailStore::new(root);
    let messages = store.messages("bob").unwrap();
    assert_eq!(messages.len(), 1);
    let parsed = upas::Message::parse(&messages[0].raw);
    assert_eq!(parsed.subject().as_deref(), Some("loopback"));
}

#[test]
fn queue_retries_until_the_transport_accepts() {
    let dir = TempDir::new("pipe-queue").unwrap();
    let queue = Queue::new(dir.path());
    queue
        .enqueue_at(
            "alice@r9.example",
            &[String::from("bob@example.com")],
            b"Subject: q\n\nbody\n",
            0,
        )
        .unwrap();
    let calls = Arc::new(Mutex::new(0));
    struct Flaky {
        calls: Arc<Mutex<usize>>,
    }
    impl QueueTransport for Flaky {
        fn deliver(&mut self, _entry: &upas_tools::queue::QueueEntry) -> Result<(), String> {
            let mut calls = self.calls.lock().unwrap();
            *calls += 1;
            if *calls < 3 { Err(String::from("defer")) } else { Ok(()) }
        }
    }
    let policy = RetryPolicy { initial: 10, factor: 2, max_delay: 60, max_attempts: 5 };
    let mut transport = Flaky { calls: Arc::clone(&calls) };
    queue.run_due(0, &mut transport, &policy).unwrap();
    queue.run_due(10, &mut transport, &policy).unwrap();
    let report = queue.run_due(30, &mut transport, &policy).unwrap();
    assert_eq!(report.sent, 1);
    assert!(queue.entries().unwrap().is_empty());
}

#[test]
fn pop3_and_imap_serve_the_same_mailbox() {
    let dir = TempDir::new("pipe-retrieval").unwrap();
    let mut store = FileMailStore::new(dir.path());
    store.append("bob", "From alice@r9.example", b"Subject: one\n\nbody one\n").unwrap();
    store.append("bob", "From carol@r9.example", b"Subject: two\n\nbody two\n").unwrap();
    let stored = store.messages("bob").unwrap();

    let mut pop = Pop3Server::new(
        "bob",
        "secret",
        stored.iter().map(upas_tools::pop3::Pop3Message::from_stored).collect(),
    );
    assert!(pop.command("USER bob")[0].starts_with("+OK"));
    assert!(pop.command("PASS secret")[0].starts_with("+OK"));
    assert_eq!(pop.state(), Pop3State::Transaction);
    assert_eq!(pop.command("STAT")[0].split_whitespace().nth(1), Some("2"));
    assert!(pop.command("RETR 2")[0].starts_with("+OK"));

    let mut mailbox = std::collections::BTreeMap::new();
    let imap_messages: Vec<upas_tools::imap::ImapMessage> =
        stored.iter().map(upas_tools::imap::ImapMessage::from_stored).collect();
    mailbox.insert("INBOX".to_owned(), imap_messages);
    let mut imap = ImapServer::new("bob", "secret", mailbox);
    assert!(imap.command("A1 LOGIN bob secret")[0].contains("OK"));
    assert_eq!(imap.state(), ImapState::Authenticated);
    let selected = imap.command("A2 SELECT INBOX");
    assert!(selected.iter().any(|line| line.contains("2 EXISTS")));
    let fetch = imap.command("A3 FETCH 2 (BODY.PEEK[TEXT])");
    assert!(fetch.iter().any(|line| line.contains("body two")));
}

#[test]
fn nedmail_scripts_delete_and_save() {
    let dir = TempDir::new("pipe-ned").unwrap();
    let mut store = FileMailStore::new(dir.path());
    store.append("bob", "From a@b", b"Subject: one\n\nbody one\n").unwrap();
    store.append("bob", "From c@d", b"Subject: two\n\nbody two\n").unwrap();
    let mut reader =
        Nedmail::with_runner("bob", store.messages("bob").unwrap(), Box::new(NoRunner));
    let saved = dir.join("saved");
    let output = reader.run_script(&format!("h\nd 1\ns {}\nr 2\nq", saved.display()));
    assert!(
        output
            .iter()
            .any(|line| line.contains("Subject") || line.contains("one") || line.contains("two"))
    );
    assert_eq!(reader.drafts().len(), 1);
    assert!(std::fs::read(&saved).unwrap().starts_with(b"From "));
    assert_eq!(reader.commit(&mut store).unwrap(), 1);
    assert_eq!(store.messages("bob").unwrap().len(), 1);
}

#[test]
fn bayes_training_and_mailing_lists() {
    let mut db = BayesDb::new();
    for _ in 0..4 {
        db.train_message(Class::Spam, b"Subject: buy cheap viagra\n\nlottery winner prize\n");
        db.train_message(Class::Ham, b"Subject: project meeting\n\nagenda and budget\n");
    }
    assert!(db.score(&tokenize_message(b"Subject: viagra prize\n\nbuy now\n")) > 0.9);
    assert!(db.score(&tokenize_message(b"Subject: agenda\n\nmeeting budget\n")) < 0.1);

    let dir = TempDir::new("pipe-ml").unwrap();
    mlmgr(dir.path(), "list", Operation::Create).unwrap();
    let list = mlmgr(dir.path(), "list", Operation::Add(String::from("a@b"))).unwrap();
    assert_eq!(list.expand(), vec![String::from("a@b")]);
    assert_eq!(MailingList::load(dir.path(), "list").unwrap(), list);
}

#[test]
fn rewrite_engine_routes_direct_and_remote() {
    let engine = RewriteEngine::builtin("r9");
    let mut aliases = AliasDb::new();
    let local = engine.route(&MailAddr::local("glenda"), &mut aliases, false);
    assert!(matches!(local[0], upas_tools::rewrite::Route::Local(_)));
    let remote = engine.route(&MailAddr::new("bob", "example.com"), &mut aliases, false);
    assert!(matches!(remote[0], upas_tools::rewrite::Route::Remote { .. }));
}

#[test]
fn config_env_and_local_domains_are_consistent() {
    let mut domains = BTreeSet::new();
    domains.insert(String::from("r9.example"));
    assert!(MailAddr::new("bob", "r9.example").is_local(&domains));
    assert!(!MailAddr::new("bob", "elsewhere").is_local(&domains));
}
