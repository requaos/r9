//! samterm against the real host: sam runs in a thread on a pair of
//! in-memory pipes and samterm runs on a scripted mouse and keyboard.  A
//! scripted event is only handed over once the host is blocked waiting for
//! the terminal with nothing left unread, so runs are deterministic.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::MouseEvent;
use r9_draw::menu::{Menu, MenuHit};
use sam::host::Sam;
use sam::term::font::TermFont;
use sam::term::gfx::{Gfx, Rect};
use sam::term::io::{Cursor, Ev, Io, Script};
use sam::term::{CMD, Samterm};

#[derive(Default)]
struct Pipes {
    to_host: VecDeque<u8>,
    host_waiting: bool,
    host_gone: bool,
    from_host: VecDeque<Vec<u8>>,
    closed: bool,
}

type Shared = Arc<(Mutex<Pipes>, Condvar)>;

struct HostIn(Shared);

impl Read for HostIn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (m, cv) = &*self.0;
        let mut p = m.lock().unwrap();
        loop {
            if !p.to_host.is_empty() {
                p.host_waiting = false;
                let n = buf.len().min(p.to_host.len());
                for b in buf.iter_mut().take(n) {
                    *b = p.to_host.pop_front().unwrap();
                }
                return Ok(n);
            }
            if p.closed {
                return Ok(0);
            }
            p.host_waiting = true;
            cv.notify_all();
            p = cv.wait(p).unwrap();
        }
    }
}

struct HostOut(Shared);

impl Write for HostOut {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let (m, cv) = &*self.0;
        m.lock().unwrap().from_host.push_back(b.to_vec());
        cv.notify_all();
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The scripted world plus the live host.
struct Wired {
    pipes: Shared,
    script: Script,
}

impl Wired {
    /// Wait until the host has said all it will say for now.
    fn settle(&mut self) -> Option<Vec<u8>> {
        let (m, cv) = &*self.pipes;
        let mut p = m.lock().unwrap();
        loop {
            if let Some(b) = p.from_host.pop_front() {
                return Some(b);
            }
            if (p.host_waiting && p.to_host.is_empty()) || p.host_gone {
                return None;
            }
            p = cv.wait(p).unwrap();
        }
    }
}

impl Io for Wired {
    fn next(&mut self, allow: u32) -> Option<Ev> {
        if allow & 1 != 0 {
            if let Some(b) = self.settle() {
                return Some(Ev::Host(b));
            }
            if self.pipes.0.lock().unwrap().host_gone {
                return None;
            }
        }
        self.script.next(allow & !1)
    }
    fn poll_key(&mut self) -> Option<char> {
        self.script.poll_key()
    }
    fn poll_plumb(&mut self) -> Option<Vec<u8>> {
        None
    }
    fn host_write(&mut self, b: &[u8]) -> io::Result<()> {
        let (m, cv) = &*self.pipes;
        m.lock().unwrap().to_host.extend(b);
        cv.notify_all();
        Ok(())
    }
    fn flush(&mut self, g: &mut Gfx) {
        self.script.flush(g)
    }
    fn reattach(&mut self) -> Option<Rect> {
        self.script.reattach()
    }
    fn set_cursor(&mut self, c: Option<&Cursor>) {
        self.script.set_cursor(c)
    }
    fn snarf_swap(&mut self, fromsam: &[u8], max: usize) -> Option<Vec<u8>> {
        self.script.snarf_swap(fromsam, max)
    }
    fn can_plumb(&self) -> bool {
        false
    }
    fn plumb_send(&mut self, m: &[u8]) {
        self.script.plumb_send(m)
    }
}

const SCREEN: Rectangle = Rectangle::from_coords(0, 0, 800, 600);

struct World {
    st: Samterm<Wired>,
    dir: PathBuf,
    host: Option<std::thread::JoinHandle<()>>,
    msec: u32,
}

impl World {
    fn new(label: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("samterm-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut names = Vec::new();
        for (n, t) in files {
            fs::write(dir.join(n), t).unwrap();
            names.push(dir.join(n).to_string_lossy().into_owned());
        }
        let pipes: Shared = Arc::new((Mutex::new(Pipes::default()), Condvar::new()));
        let (hin, hout, hp) = (HostIn(pipes.clone()), HostOut(pipes.clone()), pipes.clone());
        let host = std::thread::spawn(move || {
            let mut s = Sam::new(Box::new(hin), Box::new(hout), Box::new(io::sink()));
            s.startup_remote();
            s.open_args(&names);
            s.run();
            let (m, cv) = &*hp;
            m.lock().unwrap().host_gone = true;
            cv.notify_all();
        });
        let io = Wired { pipes, script: Script::new(SCREEN, Vec::new()) };
        let st = Samterm::new(io, SCREEN, TermFont::builtin(), false, 8).unwrap();
        let mut w = World { st, dir, host: Some(host), msec: 10_000 };
        w.go();
        w
    }

    /// Run samterm until the script runs dry.
    fn go(&mut self) {
        let _ = self.st.run();
    }

    fn mouse(&mut self, x: i32, y: i32, buttons: i32) {
        self.msec += 5000;
        let m = MouseEvent { xy: Point::new(x, y), buttons, msec: self.msec, resized: false };
        self.st.io.script.feed(Ev::Mouse(m));
    }

    fn keys(&mut self, s: &str) {
        for c in s.chars() {
            self.st.io.script.feed(Ev::Key(c));
            self.go();
        }
    }

    fn click(&mut self, x: i32, y: i32) {
        self.mouse(x, y, 1);
        self.mouse(x, y, 0);
        self.go();
    }

    /// Where item `i` of a menu opened at `at` with `items` sits.
    fn menu_item(&self, items: &[String], lasthit: usize, at: Point, i: usize) -> Point {
        let fw = self.st.g.font.width();
        let fh = self.st.g.font.height();
        let mut menu = Menu { items: items.to_vec(), lasthit };
        let m = MouseEvent { xy: at, buttons: 4, msec: 0, resized: false };
        let hit =
            MenuHit::start(3, &mut menu, |s: &str| s.chars().count() as i32 * fw, fh, &m, SCREEN);
        let r = hit.layout.item_rect(i - hit.off);
        Point::new((r.min.x + r.max.x) / 2, (r.min.y + r.max.y) / 2)
    }

    fn menu3(&mut self, item: &str) {
        let at = Point::new(400, 300);
        let items = self.st.genmenu3();
        let i = items
            .iter()
            .position(|s| s.contains(item))
            .unwrap_or_else(|| panic!("{item} not in {items:?}"));
        let p = self.menu_item(&items, self.st.menu3.lasthit, at, i);
        self.mouse(at.x, at.y, 4);
        self.mouse(p.x, p.y, 4);
        self.mouse(p.x, p.y, 0);
    }

    fn menu2(&mut self, item: &str, at: Point) {
        let items = if self.st.which.map(|w| w.0) == Some(CMD) {
            self.st.genmenu2c()
        } else {
            self.st.genmenu2()
        };
        let i = items
            .iter()
            .position(|s| s == item)
            .unwrap_or_else(|| panic!("{item} not in {items:?}"));
        let lasthit = if self.st.which.map(|w| w.0) == Some(CMD) {
            self.st.menu2c.lasthit
        } else {
            self.st.menu2.lasthit
        };
        let p = self.menu_item(&items, lasthit, at, i);
        self.mouse(at.x, at.y, 2);
        self.mouse(p.x, p.y, 2);
        self.mouse(p.x, p.y, 0);
        self.go();
    }

    /// Sweep a window with button 3, as getrect wants.
    fn sweep(&mut self, r: Rectangle) {
        self.mouse(r.min.x, r.min.y, 4);
        self.mouse(r.max.x, r.max.y, 4);
        self.mouse(r.max.x, r.max.y, 0);
        self.go();
    }

    fn open(&mut self, name: &str) {
        self.menu3(name);
        self.sweep(Rectangle::from_coords(10, 150, 790, 590));
    }

    fn shown(&self, t: usize) -> String {
        let tx = self.st.texts[t].as_ref().unwrap();
        tx.l[tx.front].f.text.iter().collect()
    }

    fn cmd_text(&self) -> String {
        self.shown(CMD)
    }

    fn file_text(&self) -> usize {
        self.st.work.expect("a file window").0
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let (m, cv) = &*self.st.io.pipes;
        m.lock().unwrap().closed = true;
        cv.notify_all();
        if let Some(h) = self.host.take() {
            let _ = h.join();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn startup_binds_the_command_window_and_lists_files() {
    let w = World::new("start", &[("a.txt", "alpha\n"), ("b.txt", "beta\n")]);
    assert_eq!(w.st.hversion, 2);
    assert_eq!(w.st.txr(CMD).tag, 2, "~~sam~~ is the third file made");
    let menu: Vec<String> =
        w.st.name.iter().map(|n| String::from_utf8_lossy(&n[1..]).into_owned()).collect();
    assert_eq!(menu[0], "~~sam~~");
    assert!(menu[1].ends_with("a.txt") && menu[2].ends_with("b.txt"), "{menu:?}");
    assert_eq!(w.st.hostlock, 0, "Hunlock arrived");
}

#[test]
fn b3_opens_a_file_in_a_swept_window() {
    let mut w = World::new("open", &[("a.txt", "alpha\nbravo\ncharlie\n")]);
    w.open("a.txt");
    let t = w.file_text();
    assert_eq!(w.shown(t), "alpha\nbravo\ncharlie\n");
    let e = w.st.fl((t, 0)).entire;
    assert_eq!(e, Rectangle::from_coords(10, 150, 790, 590));
    let menu = w.st.genmenu3();
    assert!(menu.iter().any(|s| s.starts_with(" +.") && s.contains("a.txt")), "{menu:?}");
}

#[test]
fn typing_edits_and_write_saves() {
    let mut w = World::new("type", &[("a.txt", "alpha\n")]);
    w.open("a.txt");
    let t = w.file_text();
    let p = w.st.fl((t, 0)).f.ptofchar(0);
    w.click(p.x + 1, p.y + 1);
    w.keys("new ");
    assert_eq!(w.shown(t), "new alpha\n");
    w.menu3("write");
    w.mouse(400, 300, 4);
    w.mouse(400, 300, 0);
    w.go();
    assert_eq!(fs::read_to_string(w.dir.join("a.txt")).unwrap(), "new alpha\n");
    assert!(w.cmd_text().contains("a.txt: #10"), "{:?}", w.cmd_text());
}

#[test]
fn command_window_runs_sam_commands() {
    let mut w = World::new("cmd", &[("a.txt", "one\ntwo\nthree\n")]);
    w.open("a.txt");
    let c = w.st.fl((CMD, 0)).f.ptofchar(0);
    w.click(c.x + 1, c.y + 1);
    w.keys(",x/o/c/0/\n");
    let t = w.file_text();
    assert_eq!(w.shown(t), "0ne\ntw0\nthree\n");
    w.keys("=\n");
    let out = w.cmd_text();
    assert!(out.ends_with("\n") && out.rsplit("=\n").next().unwrap().contains("; #"), "{out:?}");
    w.keys("u\n");
    assert_eq!(w.shown(t), "one\ntwo\nthree\n");
}

#[test]
fn b2_cut_paste_and_snarf_exchange() {
    let mut w = World::new("b2", &[("a.txt", "hello world\n")]);
    w.open("a.txt");
    let t = w.file_text();
    let f = &w.st.fl((t, 0)).f;
    let (a, b) = (f.ptofchar(0), f.ptofchar(6));
    w.mouse(a.x + 1, a.y + 1, 1);
    w.mouse(b.x + 1, b.y + 1, 1);
    w.mouse(b.x + 1, b.y + 1, 0);
    w.go();
    assert_eq!((w.st.fl((t, 0)).p0, w.st.fl((t, 0)).p1), (0, 6));
    w.menu2("cut", Point::new(400, 400));
    assert_eq!(w.shown(t), "world\n");
    assert_eq!(w.st.snarflen, 6);
    let e = w.st.fl((t, 0)).f.ptofchar(5);
    w.click(e.x + 1, e.y + 1);
    w.menu2("paste", Point::new(400, 400));
    assert_eq!(w.shown(t), "worldhello \n");
    w.st.io.script.snarf = b"from rio".to_vec();
    w.menu2("<rio>", Point::new(400, 400));
    assert_eq!(w.st.io.script.snarf, b"hello ", "sam's snarf went to /dev/snarf");
    w.click(e.x + 1, e.y + 1);
    w.menu2("paste", Point::new(400, 400));
    assert_eq!(w.shown(t), "worldfrom riohello \n");
}

#[test]
fn b3_new_makes_an_unnamed_file_and_close_asks_first() {
    let mut w = World::new("new", &[]);
    w.menu3("new");
    w.sweep(Rectangle::from_coords(10, 150, 790, 590));
    let t = w.file_text();
    w.keys("scratch\n");
    assert_eq!(w.shown(t), "scratch\n");
    w.menu3("close");
    w.mouse(400, 300, 4);
    w.mouse(400, 300, 0);
    w.go();
    assert!(w.cmd_text().contains("?changes to \"nameless file\""), "{:?}", w.cmd_text());
    assert!(w.st.texts[t].is_some());
    w.menu3("close");
    w.mouse(400, 300, 4);
    w.mouse(400, 300, 0);
    w.go();
    assert!(w.st.texts[t].is_none(), "second close discards");
}

#[test]
fn scroll_bar_and_b2_look() {
    let text: String = (0..200).map(|i| format!("line {i}\n")).collect();
    let mut w = World::new("scroll", &[("long.txt", &text)]);
    w.open("long.txt");
    let t = w.file_text();
    assert!(w.st.fl((t, 0)).f.lastlinefull);
    let s = w.st.fl((t, 0)).scroll;
    w.mouse(s.min.x + 6, s.max.y - 5, 4);
    w.go();
    let o = w.st.fl((t, 0)).origin;
    assert!(o > 0, "B3 in the scroll bar moved the origin forward");
    assert!(w.shown(t).starts_with("line "));
    let shown = w.shown(t);
    let first: usize = shown.lines().next().unwrap()[5..].parse().unwrap();
    assert!(first > 0);
    w.mouse(s.min.x + 6, s.min.y, 2);
    w.mouse(s.min.x + 6, s.min.y, 0);
    w.go();
    assert_eq!(w.st.fl((t, 0)).origin, 0, "B2 at the top jumps to the start");
}

#[test]
fn zerox_shows_the_same_text_twice() {
    let mut w = World::new("zerox", &[("a.txt", "shared\n")]);
    w.open("a.txt");
    let t = w.file_text();
    w.menu3("zerox");
    w.mouse(400, 300, 4);
    w.mouse(400, 300, 0);
    w.sweep(Rectangle::from_coords(400, 130, 790, 400));
    assert_eq!(w.st.txr(t).nwin, 2);
    let c = w.st.fl((CMD, 0)).f.ptofchar(0);
    w.click(c.x + 1, c.y + 1);
    w.keys("1,$s/shared/both/\n");
    for i in 0..2 {
        let s: String = w.st.txr(t).l[i].f.text.iter().collect();
        assert_eq!(s, "both\n");
    }
    let menu = w.st.genmenu3();
    assert!(menu.iter().any(|s| s.starts_with("'*") && s.contains("a.txt")), "{menu:?}");
}

#[test]
fn windows_paint_in_sam_colours_and_q_exits() {
    let mut w = World::new("paint", &[("a.txt", "ink here\n")]);
    w.open("a.txt");
    let t = w.file_text();
    let f = w.st.fl((t, 0)).f.clone();
    let back = w.st.maincols[0];
    assert_eq!(back, 0xFFFFEA, "pale yellow mixed with white");
    assert_eq!(w.st.g.screen.get(f.r.max.x - 2, f.r.max.y - 2), Some(back));
    let mut ink = 0;
    for y in f.r.min.y..f.r.min.y + f.fh {
        for x in f.r.min.x..f.r.min.x + 8 * f.fw {
            if w.st.g.screen.get(x, y) == Some(0) {
                ink += 1;
            }
        }
    }
    assert!(ink > 20, "glyphs drawn: {ink}");
    let cmdback = w.st.cmdcols[0];
    let c = w.st.fl((CMD, 0)).f.r;
    assert_eq!(w.st.g.screen.get(c.max.x - 2, c.max.y - 2), Some(cmdback));
    let p = w.st.fl((CMD, 0)).f.ptofchar(0);
    w.click(p.x + 1, p.y + 1);
    w.keys("q\n");
    assert!(w.st.exiting, "Hexit: {:?}", w.cmd_text());
}
