//! Window descriptors and teardown: one `/dev` connection serves every window,
//! and a closed window's state and rio's descriptors for it are reclaimed while
//! background children still hold the other ends.

use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::Duration;

use r9_9p::{Msg, NOFID, VERSION, read_message, write_message};
use r9_draw::geom::Rectangle;
use rio::desktop::{NoteGroup, OutputPipe, SharedFile};
use rio::windev::{EDELETED, WinDevRegistry, WinDevShared, serve_windows};

const WAIT: Duration = Duration::from_secs(5);

// Descriptor counts are per process, so these tests take turns.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn open_fds() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

fn window(id: u32) -> Arc<WinDevShared> {
    Arc::new(WinDevShared::new(
        id,
        format!("win.{id}"),
        Rectangle::from_coords(0, 0, 100, 100),
        format!("rc {id}"),
        Arc::new(Mutex::new(Vec::new())),
    ))
}

/// A client of the shared connection, standing in for every window's shell and its children.
struct Conn {
    out: io::PipeWriter,
    replies: Receiver<Msg>,
    server: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    tag: u16,
}

impl Conn {
    fn new(devs: &WinDevRegistry) -> Self {
        let (c_read, s_write) = io::pipe().unwrap();
        let (s_read, out) = io::pipe().unwrap();
        let devs = devs.clone();
        let server = std::thread::spawn(move || {
            let _ = serve_windows(s_read, s_write, devs, |_| {});
        });
        let (rtx, replies) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            let mut c_read = c_read;
            while let Ok(Some(raw)) = read_message(&mut c_read, 65_536) {
                let Some((msg, _)) = Msg::decode(&raw) else { break };
                if rtx.send(msg).is_err() {
                    break;
                }
            }
        });
        let mut conn = Self { out, replies, server: Some(server), reader: Some(reader), tag: 0 };
        conn.send(Msg::Tversion { tag: 0xffff, msize: 16384, version: VERSION.to_vec() });
        assert!(matches!(conn.reply(), Msg::Rversion { .. }));
        conn
    }

    fn tag(&mut self) -> u16 {
        self.tag += 1;
        self.tag
    }

    fn send(&mut self, msg: Msg) {
        let mut buf = vec![0u8; msg.encoded_size().unwrap()];
        let n = msg.encode_into(&mut buf).unwrap();
        write_message(&mut self.out, &buf[..n]).unwrap();
        self.out.flush().unwrap();
    }

    fn reply(&self) -> Msg {
        self.replies.recv_timeout(WAIT).expect("9P reply")
    }

    fn rpc(&mut self, msg: Msg) -> Msg {
        self.send(msg);
        self.reply()
    }

    fn attach(&mut self, fid: u32, win: u32) -> Msg {
        let tag = self.tag();
        self.rpc(Msg::Tattach {
            tag,
            fid,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: win.to_string().into_bytes(),
        })
    }

    fn walk(&mut self, root: u32, fid: u32, name: &str) -> Msg {
        let tag = self.tag();
        self.rpc(Msg::Twalk { tag, fid: root, newfid: fid, wname: vec![name.as_bytes().to_vec()] })
    }

    fn open(&mut self, fid: u32, mode: u8) -> Msg {
        let tag = self.tag();
        self.rpc(Msg::Topen { tag, fid, mode })
    }

    fn start_read(&mut self, fid: u32) -> u16 {
        let tag = self.tag();
        self.send(Msg::Tread { tag, fid, offset: 0, count: 64 });
        tag
    }

    fn read(&mut self, fid: u32) -> Msg {
        self.start_read(fid);
        self.reply()
    }

    fn write(&mut self, fid: u32, data: &[u8]) -> Msg {
        let tag = self.tag();
        self.rpc(Msg::Twrite { tag, fid, offset: 0, data: data.to_vec() })
    }

    fn clunk(&mut self, fid: u32) -> Msg {
        let tag = self.tag();
        self.rpc(Msg::Tclunk { tag, fid })
    }

    /// Attach `win` at `base` and open its cons with a read pending, as a background child would.
    fn linger(&mut self, base: u32, win: u32) -> u16 {
        assert!(matches!(self.attach(base, win), Msg::Rattach { .. }));
        assert!(matches!(self.walk(base, base + 1, "cons"), Msg::Rwalk { .. }));
        assert!(matches!(self.open(base + 1, 2), Msg::Ropen { .. }));
        let pending = self.start_read(base + 1);
        // Requests are served in order: once this answers, the read is pending.
        let tag = self.tag();
        assert!(matches!(self.rpc(Msg::Tstat { tag, fid: base }), Msg::Rstat { .. }));
        pending
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        let (_, dead) = io::pipe().unwrap();
        drop(std::mem::replace(&mut self.out, dead));
        let _ = self.server.take().map(JoinHandle::join);
        let _ = self.reader.take().map(JoinHandle::join);
    }
}

fn deleted(msg: &Msg) -> bool {
    matches!(msg, Msg::Rerror { ename, .. } if ename == EDELETED.as_bytes())
}

fn freed(window: &Weak<WinDevShared>) -> bool {
    (0..500).any(|_| {
        let gone = window.upgrade().is_none();
        if !gone {
            std::thread::sleep(Duration::from_millis(2));
        }
        gone
    })
}

#[test]
fn a_closed_windows_lingering_client_is_answered_window_deleted_and_its_state_is_freed() {
    let _turn = serial();
    let devs = WinDevRegistry::new();
    let shared = window(5);
    let state = Arc::downgrade(&shared);
    devs.insert(shared);
    let mut child = Conn::new(&devs);
    let pending = child.linger(1, 5);
    assert!(matches!(child.walk(1, 3, "label"), Msg::Rwalk { .. }));
    assert!(matches!(child.open(3, 1), Msg::Ropen { .. }));

    assert!(devs.delete(5));

    assert_eq!(child.reply(), Msg::Rread { tag: pending, data: Vec::new() }, "pending read ends at EOF");
    assert!(deleted(&child.read(2)), "later reads fail");
    assert!(deleted(&child.write(2, b"echo\n")), "writes to cons fail");
    assert!(deleted(&child.write(3, b"title")), "writes to an open fid fail");
    assert!(matches!(child.walk(1, 4, "wctl"), Msg::Rwalk { .. }));
    assert!(deleted(&child.open(4, 0)), "opens fail");
    assert!(devs.is_empty());
    assert!(freed(&state), "the window's state goes while the child still holds its fids");

    for fid in [2, 3, 4, 1] {
        assert!(matches!(child.clunk(fid), Msg::Rclunk { .. }));
    }
    assert!(matches!(child.attach(9, 5), Msg::Rerror { .. }), "a deleted window takes no attach");

    devs.insert(window(6));
    assert!(matches!(child.attach(10, 6), Msg::Rattach { .. }), "the connection serves other windows");
    assert!(matches!(child.walk(10, 11, "winid"), Msg::Rwalk { .. }));
    assert!(matches!(child.open(11, 0), Msg::Ropen { .. }));
    assert!(matches!(child.read(11), Msg::Rread { data, .. } if data == b"6\n"));
}

#[test]
fn twenty_windows_closed_under_lingering_clients_keep_descriptors_and_state_bounded() {
    let _turn = serial();
    let devs = WinDevRegistry::new();
    let mut child = Conn::new(&devs);
    let baseline = open_fds();
    let mut states = Vec::new();
    for win in 1..=20u32 {
        let shared = window(win);
        states.push(Arc::downgrade(&shared));
        devs.insert(shared);
        let pending = child.linger(win * 10, win);
        assert!(devs.delete(win));
        assert_eq!(child.reply(), Msg::Rread { tag: pending, data: Vec::new() });
    }
    assert!(devs.is_empty());
    assert!(states.iter().all(freed), "no closed window's state survives its lingering fids");
    assert_eq!(open_fds(), baseline, "windows cost the shared connection no descriptors");
}

fn output(reader: io::PipeReader, waker: io::PipeWriter) -> (OutputPipe, JoinHandle<()>, Receiver<String>) {
    let (tx, text) = mpsc::channel();
    let (pipe, handle) =
        OutputPipe::spawn("rio-rc-test".into(), reader, waker, move |t| tx.send(t).is_ok()).unwrap();
    (pipe, handle, text)
}

#[test]
fn a_closed_window_closes_its_output_pipe_while_a_background_child_holds_the_other_end() {
    let _turn = serial();
    let baseline = open_fds();
    let (reader, waker) = io::pipe().unwrap();
    let mut child = waker.try_clone().unwrap();
    let (mut pipe, handle, text) = output(reader, waker);
    child.write_all(b"hello").unwrap();
    assert_eq!(text.recv_timeout(WAIT).unwrap(), "hello");
    assert_eq!(open_fds(), baseline + 3);

    pipe.hangup();
    handle.join().unwrap();
    assert_eq!(open_fds(), baseline + 1, "only the child's end is left");
    assert!(child.write_all(b"late").is_err(), "the child's writes fail once rio has gone");
    assert!(text.try_recv().is_err());
    drop(child);
    assert_eq!(open_fds(), baseline);
}

#[test]
fn twenty_output_pipes_closed_under_lingering_children_leave_rio_no_descriptors() {
    let _turn = serial();
    let baseline = open_fds();
    let mut children = Vec::new();
    for _ in 0..20 {
        let (reader, waker) = io::pipe().unwrap();
        children.push(waker.try_clone().unwrap());
        let (pipe, handle, _) = output(reader, waker);
        drop(pipe);
        handle.join().unwrap();
    }
    assert_eq!(open_fds(), baseline + children.len());
    children.clear();
    assert_eq!(open_fds(), baseline);
}

#[test]
fn one_descriptor_serves_reads_and_writes() {
    let _turn = serial();
    let file = Arc::new(File::options().read(true).write(true).open("/dev/null").unwrap());
    let mut reader = SharedFile(Arc::clone(&file));
    let mut writer = reader.clone();
    writer.write_all(b"Rversion").unwrap();
    writer.flush().unwrap();
    assert_eq!(reader.read(&mut [0; 4]).unwrap(), 0);
    assert_eq!(Arc::strong_count(&file), 3);
}

/// A fake `/proc`: `<root>/<pid>/notepg` as a plain file that records what rio writes.
fn fake_proc(tag: &str, pid: u32, with_notepg: bool) -> std::path::PathBuf {
    let root = std::env::temp_dir().join(format!("rio-notepg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(pid.to_string())).unwrap();
    if with_notepg {
        File::create(root.join(pid.to_string()).join("notepg")).unwrap();
    }
    root
}

#[test]
fn window_close_posts_hangup_to_the_shell_note_group_once() {
    let _turn = serial();
    let root = fake_proc("posted", 42, true);
    let baseline = open_fds();
    let mut group = NoteGroup::open(&root, 42);
    assert_eq!(open_fds(), baseline + 1, "notepg is held open from the shell's start");
    group.hangup();
    group.hangup();
    assert_eq!(open_fds(), baseline, "the close releases it");
    assert_eq!(std::fs::read(root.join("42/notepg")).unwrap(), b"hangup");
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_kernel_without_notepg_leaves_window_close_as_before() {
    let _turn = serial();
    let root = fake_proc("absent", 42, false);
    let baseline = open_fds();
    let mut group = NoteGroup::open(&root, 42);
    group.hangup();
    assert_eq!(open_fds(), baseline);
    assert!(!root.join("42/notepg").exists(), "nothing is created");
    std::fs::remove_dir_all(root).unwrap();
}
