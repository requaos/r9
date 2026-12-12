use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use r9_9p::{Msg, NOFID, ORDWR, OREAD, OWRITE, Qid, Stat, VERSION, read_message, stat_check};
use r9_infer::vfs::LlmServer;

struct PipeState {
    data: VecDeque<u8>,
    closed: bool,
}

struct Pipe {
    state: Mutex<PipeState>,
    ready: Condvar,
}

impl Pipe {
    fn new() -> Arc<Pipe> {
        Arc::new(Pipe {
            state: Mutex::new(PipeState { data: VecDeque::new(), closed: false }),
            ready: Condvar::new(),
        })
    }

    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closed = true;
        self.ready.notify_all();
    }

    fn read_into(&self, buf: &mut [u8]) -> io::Result<usize> {
        let mut state = self.state.lock().unwrap();
        loop {
            if !state.data.is_empty() {
                let len = state.data.len().min(buf.len());
                for slot in &mut buf[..len] {
                    *slot = state.data.pop_front().unwrap();
                }
                return Ok(len);
            }
            if state.closed {
                return Ok(0);
            }
            state = self.ready.wait(state).unwrap();
        }
    }

    fn write_from(&self, buf: &[u8]) -> io::Result<usize> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed"));
        }
        state.data.extend(buf.iter().copied());
        self.ready.notify_all();
        Ok(buf.len())
    }
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.read_into(buf)
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.write_from(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct End {
    incoming: Arc<Pipe>,
    outgoing: Arc<Pipe>,
}

impl Read for End {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.incoming.read_into(buf)
    }
}

impl Write for End {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.outgoing.write_from(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Client {
    conn: End,
    msize: usize,
    tag: u16,
}

impl Client {
    fn new(conn: End) -> Client {
        Client { conn, msize: 64 * 1024, tag: 0 }
    }

    fn call(&mut self, message: Msg) -> Msg {
        self.tag = self.tag.wrapping_add(1);
        let bytes = message.to_vec().expect("message encodes");
        self.conn.write_all(&bytes).expect("write request");
        self.conn.flush().expect("flush");
        let reply = read_message(&mut self.conn, self.msize).expect("read reply").expect("a reply");
        let (message, used) = Msg::decode(&reply).expect("reply decodes");
        assert_eq!(used, reply.len());
        message
    }

    fn version(&mut self) {
        match self.call(Msg::Tversion { tag: 0, msize: 64 * 1024, version: VERSION.to_vec() }) {
            Msg::Rversion { msize, version, .. } => {
                assert_eq!(version, VERSION);
                self.msize = msize as usize;
            }
            other => panic!("expected Rversion, got {other:?}"),
        }
    }

    fn attach(&mut self, fid: u32) {
        match self.call(Msg::Tattach {
            tag: 0,
            fid,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        }) {
            Msg::Rattach { .. } => {}
            other => panic!("expected Rattach, got {other:?}"),
        }
    }

    fn walk(&mut self, fid: u32, newfid: u32, names: &[&str]) -> Vec<Qid> {
        let wname = names.iter().map(|name| name.as_bytes().to_vec()).collect();
        match self.call(Msg::Twalk { tag: 0, fid, newfid, wname }) {
            Msg::Rwalk { wqid, .. } => wqid,
            other => panic!("expected Rwalk, got {other:?}"),
        }
    }

    fn open(&mut self, fid: u32, mode: u8) -> Qid {
        match self.call(Msg::Topen { tag: 0, fid, mode }) {
            Msg::Ropen { qid, .. } => qid,
            other => panic!("expected Ropen, got {other:?}"),
        }
    }

    fn write(&mut self, fid: u32, data: &[u8]) -> u32 {
        match self.call(Msg::Twrite { tag: 0, fid, offset: 0, data: data.to_vec() }) {
            Msg::Rwrite { count, .. } => count,
            other => panic!("expected Rwrite, got {other:?}"),
        }
    }

    fn read(&mut self, fid: u32, offset: i64, count: u32) -> Vec<u8> {
        match self.call(Msg::Tread { tag: 0, fid, offset, count }) {
            Msg::Rread { data, .. } => data,
            other => panic!("expected Rread, got {other:?}"),
        }
    }

    fn stat(&mut self, fid: u32) -> Stat {
        match self.call(Msg::Tstat { tag: 0, fid }) {
            Msg::Rstat { stat, .. } => {
                assert!(stat_check(&stat));
                Stat::decode(&stat).expect("stat decodes").0
            }
            other => panic!("expected Rstat, got {other:?}"),
        }
    }

    fn clunk(&mut self, fid: u32) {
        match self.call(Msg::Tclunk { tag: 0, fid }) {
            Msg::Rclunk { .. } => {}
            other => panic!("expected Rclunk, got {other:?}"),
        }
    }

    fn write_error(&mut self, fid: u32) -> String {
        match self.call(Msg::Twrite { tag: 0xffff, fid, offset: 0, data: b"x".to_vec() }) {
            Msg::Rwrite { .. } => panic!("write on a clunked fid must fail"),
            Msg::Rerror { ename, .. } => String::from_utf8_lossy(&ename).into_owned(),
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[test]
fn llm_namespace_serves_a_conversation() {
    let solo = {
        let mut server = LlmServer::demo().unwrap();
        server.submit_prompt("chat", b"hello").unwrap();
        server.session_output("chat").unwrap().to_vec()
    };
    assert!(!solo.is_empty());

    let client_to_server = Pipe::new();
    let server_to_client = Pipe::new();
    let server_side =
        End { incoming: Arc::clone(&client_to_server), outgoing: Arc::clone(&server_to_client) };
    let client_side =
        End { incoming: Arc::clone(&server_to_client), outgoing: Arc::clone(&client_to_server) };
    let server_thread = thread::spawn(move || {
        let mut server = LlmServer::demo().unwrap();
        let mut side = server_side;
        let result = r9_9p::serve(&mut side, &mut server);
        (result, server.session_count())
    });

    let mut client = Client::new(client_side);
    client.version();
    client.attach(0);

    // The root lists the control files.
    client.walk(0, 20, &[]);
    client.open(20, OREAD);
    let listing = client.read(20, 0, 8192);
    let mut at = 0usize;
    let mut names = Vec::new();
    while at < listing.len() {
        let (stat, used) = Stat::decode(&listing[at..]).expect("directory stat");
        names.push(String::from_utf8_lossy(&stat.name).into_owned());
        at += used;
    }
    assert_eq!(names, vec!["ctl", "status", "models"]);
    client.clunk(20);

    // A walk to an unknown root name creates a session directory.
    let session_qid = client.walk(0, 1, &["chat"]);
    assert_eq!(session_qid.len(), 1);
    assert!(session_qid[0].is_dir());
    client.walk(1, 2, &["prompt"]);
    client.open(2, ORDWR);
    assert_eq!(client.write(2, b"hello"), 5);
    assert_eq!(client.read(2, 0, 16), b"hello");
    assert_eq!(client.stat(2).length, 5);

    client.walk(1, 3, &["output"]);
    let output_qid = client.open(3, OREAD);
    let output = client.read(3, 0, 8192);
    assert_eq!(output, solo);
    assert_eq!(output_qid.vers as usize, output.len());
    assert_eq!(client.stat(3).length, output.len() as i64);
    assert_eq!(client.read(3, 0, 2), output[..2]);
    assert_eq!(client.read(3, 2, 8192), output[2..]);
    client.clunk(3);

    // The session ctl narrows the next turn to two tokens.
    client.walk(1, 4, &["ctl"]);
    client.open(4, ORDWR);
    assert_eq!(client.write(4, b"max_tokens 2\n"), 13);
    let ctl = client.read(4, 0, 4096);
    assert!(String::from_utf8_lossy(&ctl).contains("max_tokens 2"));
    client.clunk(4);
    client.clunk(2);

    client.walk(1, 11, &["prompt"]);
    client.open(11, OWRITE);
    assert_eq!(client.write(11, b"hello"), 5);
    client.clunk(11);
    client.walk(1, 12, &["output"]);
    client.open(12, OREAD);
    assert_eq!(client.read(12, 0, 8192).len(), 2);
    client.clunk(12);

    // The root ctl reports the loaded model, changes defaults, and status
    // reflects both.
    client.walk(0, 5, &["ctl"]);
    client.open(5, ORDWR);
    let usage = client.read(5, 0, 4096);
    assert!(String::from_utf8_lossy(&usage).contains("stages"));
    assert_eq!(client.write(5, b"stages 2\ntemperature 0\nmax_tokens 4\n"), 36);
    client.clunk(5);

    client.walk(0, 6, &["models"]);
    client.open(6, OREAD);
    let models = client.read(6, 0, 4096);
    assert!(String::from_utf8_lossy(&models).starts_with("demo"));
    client.clunk(6);

    client.walk(0, 7, &["status"]);
    client.open(7, OREAD);
    let status = client.read(7, 0, 8192);
    let status = String::from_utf8_lossy(&status);
    assert!(status.contains("layers=2"));
    assert!(status.contains("stages: 2"));
    assert!(status.contains("sessions: 1"));
    client.clunk(7);

    // A second session is independent.
    client.walk(0, 8, &["other"]);
    client.walk(8, 9, &["prompt"]);
    client.open(9, OWRITE);
    client.write(9, b"bye");
    client.walk(8, 10, &["output"]);
    client.open(10, OREAD);
    let other = client.read(10, 0, 8192);
    assert!(!other.is_empty());
    assert_ne!(other, solo);
    client.clunk(9);
    client.clunk(10);
    client.clunk(8);

    assert!(client.write_error(2).contains("unknown fid"));

    client.clunk(1);
    client.clunk(0);
    client_to_server.close();
    let (result, sessions) = server_thread.join().expect("server thread");
    assert!(result.is_ok());
    assert_eq!(sessions, 2);
}
