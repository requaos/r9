//! Host tests: Harvey rio's `text`, `wdir`, `cursor`, `screen` and `wsys/`
//! files through the shared window server, attached by window id.

use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use r9_9p::{Msg, NOFID, Stat, VERSION, read_message, write_message};
use r9_draw::geom::Rectangle;
use rio::desktop::{srv_name, srv_user};
use rio::windev::{
    CURSOR_BYTES, WinCursor, WinDevNotice, WinDevRegistry, WinDevShared, apply_wdir, cleanname,
    serve_windows,
};

const WAIT: Duration = Duration::from_secs(5);

struct Client {
    out: io::PipeWriter,
    replies: Receiver<Msg>,
    notices: Receiver<WinDevNotice>,
    tag: u16,
}

fn window(id: u32) -> Arc<WinDevShared> {
    Arc::new(WinDevShared::new(
        id,
        format!("win.{id}"),
        Rectangle::from_coords(0, 0, 100, 50),
        format!("rc {id}"),
        Arc::new(Mutex::new(Vec::new())),
    ))
}

impl Client {
    fn new(windows: WinDevRegistry) -> Self {
        let (c_read, s_write) = io::pipe().unwrap();
        let (s_read, c_write) = io::pipe().unwrap();
        let (ntx, notices) = mpsc::channel();
        let ntx = Mutex::new(ntx);
        std::thread::spawn(move || {
            let _ = serve_windows(s_read, s_write, windows, move |n| {
                let _ = ntx.lock().unwrap().send(n);
            });
        });
        let (rtx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            let mut c_read = c_read;
            while let Ok(Some(raw)) = read_message(&mut c_read, 1 << 20) {
                let Some((msg, _)) = Msg::decode(&raw) else { break };
                if rtx.send(msg).is_err() {
                    break;
                }
            }
        });
        let mut client = Self { out: c_write, replies, notices, tag: 0 };
        let version = Msg::Tversion { tag: 0xffff, msize: 65_536, version: VERSION.to_vec() };
        assert!(matches!(client.rpc(version), Msg::Rversion { .. }));
        client
    }

    fn rpc(&mut self, msg: Msg) -> Msg {
        let mut buf = vec![0u8; msg.encoded_size().unwrap()];
        let n = msg.encode_into(&mut buf).unwrap();
        write_message(&mut self.out, &buf[..n]).unwrap();
        self.out.flush().unwrap();
        self.replies.recv_timeout(WAIT).expect("9P reply")
    }

    fn tag(&mut self) -> u16 {
        self.tag += 1;
        self.tag
    }

    fn attach(&mut self, fid: u32, win: u32) {
        let tag = self.tag();
        let aname = win.to_string().into_bytes();
        let msg = Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname };
        assert!(matches!(self.rpc(msg), Msg::Rattach { .. }));
    }

    fn walk(&mut self, fid: u32, newfid: u32, path: &[&str]) -> Msg {
        let tag = self.tag();
        let wname = path.iter().map(|p| p.as_bytes().to_vec()).collect();
        self.rpc(Msg::Twalk { tag, fid, newfid, wname })
    }

    fn open(&mut self, fid: u32, path: &[&str], mode: u8) -> Msg {
        assert!(matches!(self.walk(1, fid, path), Msg::Rwalk { .. }), "walk {path:?}");
        let tag = self.tag();
        self.rpc(Msg::Topen { tag, fid, mode })
    }

    fn read(&mut self, fid: u32, offset: i64, count: u32) -> Msg {
        let tag = self.tag();
        self.rpc(Msg::Tread { tag, fid, offset, count })
    }

    fn read_all(&mut self, fid: u32) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            match self.read(fid, out.len() as i64, 8192) {
                Msg::Rread { data, .. } if data.is_empty() => return out,
                Msg::Rread { data, .. } => out.extend_from_slice(&data),
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    fn write(&mut self, fid: u32, data: &[u8]) -> Msg {
        let tag = self.tag();
        self.rpc(Msg::Twrite { tag, fid, offset: 0, data: data.to_vec() })
    }

    fn clunk(&mut self, fid: u32) {
        let tag = self.tag();
        assert!(matches!(self.rpc(Msg::Tclunk { tag, fid }), Msg::Rclunk { .. }));
    }
}

fn names(dir: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < dir.len() {
        let size = u16::from_le_bytes([dir[at], dir[at + 1]]) as usize + 2;
        let (stat, _) = Stat::decode(&dir[at..at + size]).expect("a stat record");
        out.push(String::from_utf8(stat.name).unwrap());
        at += size;
    }
    out
}

#[test]
fn text_serves_the_windows_contents_read_only() {
    let windows = WinDevRegistry::new();
    let shared = window(4);
    shared.set_text("term% date\nWed Dec 16\nterm% ".into());
    windows.insert(Arc::clone(&shared));
    let mut c = Client::new(windows);
    c.attach(1, 4);
    assert!(matches!(c.open(2, &["text"], 0), Msg::Ropen { .. }));
    assert_eq!(c.read_all(2), b"term% date\nWed Dec 16\nterm% ");
    match c.read(2, 6, 4) {
        Msg::Rread { data, .. } => assert_eq!(data, b"date"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(c.open(3, &["text"], 1), Msg::Rerror { .. }), "text is 0400 in Harvey");
}

#[test]
fn wdir_starts_as_set_and_takes_rooted_and_relative_writes() {
    let windows = WinDevRegistry::new();
    let shared = window(5);
    shared.set_dir("/usr/glenda".into());
    windows.insert(Arc::clone(&shared));
    let mut c = Client::new(windows);
    c.attach(1, 5);
    assert!(matches!(c.open(2, &["wdir"], 2), Msg::Ropen { .. }));
    assert_eq!(c.read_all(2), b"/usr/glenda");
    assert!(matches!(c.write(2, b"lib/../bin\n"), Msg::Rwrite { count: 11, .. }));
    assert_eq!(shared.dir(), "/usr/glenda/bin");
    assert!(matches!(c.write(2, b"/tmp\n"), Msg::Rwrite { .. }));
    assert_eq!(shared.dir(), "/tmp");
    assert!(matches!(c.write(2, b"\n"), Msg::Rwrite { .. }));
    assert_eq!(shared.dir(), "/tmp", "a lone newline changes nothing");
}

#[test]
fn wdir_and_cleanname_follow_plan9() {
    assert_eq!(cleanname("/a/./b//../c"), "/a/c");
    assert_eq!(cleanname("/.."), "/");
    assert_eq!(cleanname("a/../.."), "..");
    assert_eq!(apply_wdir("/x", b"y"), Some("/x/y".into()));
    assert_eq!(apply_wdir("/x", b""), None);
}

#[test]
fn cursor_writes_set_and_reset_and_reads_are_refused() {
    let windows = WinDevRegistry::new();
    let shared = window(6);
    windows.insert(Arc::clone(&shared));
    let mut c = Client::new(windows);
    c.attach(1, 6);
    assert!(matches!(c.open(2, &["cursor"], 2), Msg::Ropen { .. }));
    let mut bytes = vec![0u8; CURSOR_BYTES];
    bytes[..4].copy_from_slice(&(-7i32).to_be_bytes());
    bytes[4..8].copy_from_slice(&(-3i32).to_be_bytes());
    bytes[8] = 0x80; // clr row 0, x 0
    bytes[40 + 2] = 0x40; // set row 1, x 1
    assert!(matches!(c.write(2, &bytes), Msg::Rwrite { .. }));
    let cursor = WinCursor::parse(&bytes).unwrap();
    assert_eq!(cursor.offset, (-7, -3));
    assert_eq!(cursor.pixel(0, 0), Some(false));
    assert_eq!(cursor.pixel(1, 1), Some(true));
    assert_eq!(cursor.pixel(2, 2), None);
    assert_eq!(shared.cursor(), Some(cursor));
    assert_eq!(
        c.notices.recv_timeout(WAIT).unwrap(),
        WinDevNotice::Cursor { win_id: 6, cursor: Some(cursor) }
    );
    assert!(matches!(c.write(2, b"short"), Msg::Rwrite { .. }));
    assert_eq!(shared.cursor(), None);
    assert_eq!(
        c.notices.recv_timeout(WAIT).unwrap(),
        WinDevNotice::Cursor { win_id: 6, cursor: None }
    );
    match c.read(2, 0, 100) {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"cursor read not implemented"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn screen_is_the_frame_snapshotted_at_open() {
    let windows = WinDevRegistry::new();
    windows.insert(window(7));
    let frames = Arc::new(Mutex::new(0u8));
    let served = Arc::clone(&frames);
    windows.set_screen_source(Arc::new(move || {
        let mut n = served.lock().unwrap();
        *n += 1;
        let mut image =
            format!("{:>11} {:>11} {:>11} {:>11} {:>11} ", "x8r8g8b8", 0, 0, 2, 1).into_bytes();
        image.extend_from_slice(&[*n; 8]);
        Some(image)
    }));
    let mut c = Client::new(windows);
    c.attach(1, 7);
    assert!(matches!(c.open(2, &["screen"], 1), Msg::Rerror { .. }), "screen is read-only");
    assert!(matches!(c.open(3, &["screen"], 0), Msg::Ropen { .. }));
    let first = c.read_all(3);
    assert_eq!(first.len(), 60 + 8);
    assert!(first.starts_with(b"   x8r8g8b8           0           0           2           1 "));
    assert_eq!(&first[60..], &[1; 8], "one snapshot for the whole read");
    assert_eq!(*frames.lock().unwrap(), 1);
}

#[test]
fn screen_without_a_source_is_harveys_error() {
    let windows = WinDevRegistry::new();
    windows.insert(window(8));
    let mut c = Client::new(windows);
    c.attach(1, 8);
    match c.open(2, &["screen"], 0) {
        Msg::Rerror { ename, .. } => assert_eq!(ename, b"no top-level screen"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_root_lists_harveys_files_and_wsys_lists_every_window() {
    let windows = WinDevRegistry::new();
    let first = window(9);
    first.set_text("first".into());
    let second = window(12);
    second.set_text("second".into());
    windows.insert(first);
    windows.insert(Arc::clone(&second));
    let mut c = Client::new(windows.clone());
    c.attach(1, 9);
    assert!(matches!(c.open(2, &[], 0), Msg::Ropen { .. }));
    let root = names(&c.read_all(2));
    for name in ["cons", "cursor", "screen", "text", "wdir", "wsys", "winid", "wctl"] {
        assert!(root.iter().any(|n| n == name), "{name} missing from {root:?}");
    }
    assert!(matches!(c.open(3, &["wsys"], 0), Msg::Ropen { .. }));
    assert_eq!(names(&c.read_all(3)), ["9", "12"]);

    // wsys/12/text is the other window's text, through this attach.
    assert!(matches!(c.open(4, &["wsys", "12", "text"], 0), Msg::Ropen { .. }));
    assert_eq!(c.read_all(4), b"second");
    assert!(matches!(c.walk(1, 5, &["wsys", "99"]), Msg::Rwalk { wqid, .. } if wqid.len() == 1));
    c.clunk(4);

    windows.delete(12);
    assert!(matches!(c.open(6, &["wsys"], 0), Msg::Ropen { .. }));
    assert_eq!(names(&c.read_all(6)), ["9"]);
}

#[test]
fn a_windows_cursor_is_drawn_at_its_offset_while_the_pointer_is_over_it() {
    use r9_desktop_config::ResolvedDesktop;
    use r9_draw::fontfile::StdFontSource;
    use r9_draw::geom::Point;
    use rio::desktop::{
        FullScenePresenter, GuiMode, SceneRenderer, SoftSurface, SurfaceOp, WindowedDesktop,
        prepare_style,
    };
    use rio::wallpaper::FsAssets;

    let screen = Rectangle::from_coords(0, 0, 480, 320);
    let prepared = prepare_style(&ResolvedDesktop::default(), &StdFontSource);
    let (mut desk, id) = WindowedDesktop::with_style(screen, prepared.style);
    let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
    let mut surface = SoftSurface::new(screen);
    let mut presenter = FullScenePresenter::new(GuiMode::Composite);
    let inside = desk.wm.window(id).unwrap().rect.min + Point::new(40, 40);

    let mut bytes = vec![0u8; CURSOR_BYTES];
    bytes[..4].copy_from_slice(&(-2i32).to_be_bytes());
    bytes[4..8].copy_from_slice(&(-2i32).to_be_bytes());
    bytes[40] = 0x80; // set: (0, 0) black
    desk.terms.get_mut(&id).unwrap().cursor = WinCursor::parse(&bytes);
    presenter.present(&mut surface, &mut renderer, &desk, inside).unwrap();
    let origin = inside - Point::new(2, 2);
    assert!(
        matches!(surface.log.last(), Some(SurfaceOp::Pointer(p)) if *p == origin),
        "{:?}",
        surface.log.last()
    );
    let px = surface.screen.pixels[origin.y as usize * 480 + origin.x as usize];
    assert_eq!((px.r, px.g, px.b, px.a), (0, 0, 0, 255));

    // A reset gives the arrow back at the pointer itself, without a move.
    desk.terms.get_mut(&id).unwrap().cursor = None;
    surface.log.clear();
    presenter.present(&mut surface, &mut renderer, &desk, inside).unwrap();
    assert!(matches!(surface.log.last(), Some(SurfaceOp::Pointer(p)) if *p == inside));

    let image = presenter.screen_image();
    assert!(image.starts_with(b"   x8r8g8b8           0           0         480         320 "));
    assert_eq!(image.len(), 60 + 480 * 320 * 4);
}

#[test]
fn text_is_the_transcript_then_the_prompt_and_input() {
    use rio::desktop::TermWindow;
    let mut term = TermWindow::default();
    term.transcript.push("one\ntwo\nterm% ");
    term.editor.set("ls", 2);
    assert_eq!(term.contents(), "one\ntwo\nterm% ls");
}

#[test]
fn the_srv_name_is_harveys_rio_user_pid() {
    assert_eq!(srv_name("glenda", 42), "rio.glenda.42");
    assert_eq!(srv_user(|| Ok(b"ada\n".to_vec())), "ada");
    assert_eq!(srv_user(|| Err(io::Error::other("no /dev/user"))), "none");
    assert_eq!(srv_user(|| Ok(b"a/b".to_vec())), "none");
}

// Harvey xfid.c Qwctl: w->screenr (border included), then current/visible.
#[test]
fn wctl_reads_the_outer_rectangle_through_wsys() {
    let windows = WinDevRegistry::new();
    let acme = window(2);
    acme.set_screen_rect(Rectangle::from_coords(64, 64, 678, 524));
    acme.set_window_state(Rectangle::from_coords(68, 68, 674, 520), false, false);
    windows.insert(window(1));
    windows.insert(acme);
    let mut c = Client::new(windows);
    c.attach(1, 1);
    assert!(matches!(c.open(2, &["wsys", "2", "wctl"], 0), Msg::Ropen { .. }));
    let text = String::from_utf8(c.read_all(2)).unwrap();
    let fields: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(fields, ["64", "64", "678", "524", "notcurrent", "visible"], "{text:?}");
    assert!(matches!(c.open(3, &["wctl"], 0), Msg::Ropen { .. }));
    let own = String::from_utf8(c.read_all(3)).unwrap();
    assert_eq!(own.split_whitespace().take(4).collect::<Vec<_>>(), ["0", "0", "100", "50"]);
}
