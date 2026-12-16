//! samterm: a port of Harvey `sys/src/cmd/samterm`, the terminal sam runs
//! on a pipe.  It draws in its rio window through `/dev/draw` (r9-draw),
//! reads `/dev/mouse` and `/dev/cons`, and keeps a [`rasp::Rasp`] of each
//! file it shows.  Each submodule ports the C file of the same name; this
//! one is `main.c` and `io.c`.

pub mod flayer;
pub mod font;
pub mod frame;
pub mod gfx;
pub mod io;
pub mod menu;
pub mod mesg;
pub mod rasp;

use r9_draw::geom::Point;
use r9_draw::input::MouseEvent;
use r9_draw::keyboard::{KEND, KHOME, KLEFT, KPGDOWN, KPGUP, KRIGHT, KUP, KVIEW};
use r9_draw::menu::Menu;

use crate::mesg::{Tmesg, VERSION};
use flayer::{FLMARGIN, Flayer, Vis};
use font::TermFont;
use frame::NCOL;
use gfx::{Gfx, ImgId, Rect, WHITE};
use io::{Cursor, Ev, Halt, Io, RHOST, RKEYBOARD, RMOUSE, RPLUMB, RRESIZE, T};
use rasp::Rasp;

pub const NL: usize = 5;
pub const UNTAGGED: i64 = 65535;
pub const CMD: usize = 0;
const CLICKTIME: u32 = 1000;
const UP: bool = false;
const DOWN: bool = true;

const ESC: i64 = 0x1B;
const LINEEND: i64 = 0x05;
const LINESTART: i64 = 0x01;
const KSTX: i64 = 0x02;
const SCROLLKEY: i64 = KVIEW as i64;
const BACKSCROLLKEY: i64 = KUP as i64;

/// A flayer: the text (index into `texts`) and which of its `l[NL]`.
pub type FlId = (usize, usize);

pub struct Text {
    pub rasp: Rasp,
    pub nwin: i32,
    pub front: usize,
    pub tag: i64,
    pub lock: i32,
    pub l: Vec<Flayer>,
}

impl Text {
    fn new() -> Self {
        Self {
            rasp: Rasp::default(),
            nwin: 0,
            front: 0,
            tag: 0,
            lock: 0,
            l: (0..NL).map(|_| Flayer::default()).collect(),
        }
    }
}

pub const BULLSEYE: Cursor = Cursor {
    offset: (-7, -7),
    clr: [
        0x1F, 0xF8, 0x3F, 0xFC, 0x7F, 0xFE, 0xFB, 0xDF, 0xF3, 0xCF, 0xE3, 0xC7, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xE3, 0xC7, 0xF3, 0xCF, 0x7B, 0xDF, 0x7F, 0xFE, 0x3F, 0xFC,
        0x1F, 0xF8,
    ],
    set: [
        0x00, 0x00, 0x0F, 0xF0, 0x31, 0x8C, 0x21, 0x84, 0x41, 0x82, 0x41, 0x82, 0x41, 0x82, 0x7F,
        0xFE, 0x7F, 0xFE, 0x41, 0x82, 0x41, 0x82, 0x41, 0x82, 0x21, 0x84, 0x31, 0x8C, 0x0F, 0xF0,
        0x00, 0x00,
    ],
};

pub const DEADMOUSE: Cursor = Cursor {
    offset: (-7, -7),
    clr: [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x00, 0x8E, 0x1D,
        0xC7, 0xFF, 0xE3, 0xFF, 0xF3, 0xFF, 0xFF, 0x7F, 0xFE, 0x3F, 0xF8, 0x17, 0xF0, 0x03, 0xE0,
        0x00, 0x00,
    ],
    set: [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x04, 0x00,
        0x82, 0x04, 0x41, 0xFF, 0xE1, 0x5F, 0xF1, 0x3F, 0xFE, 0x17, 0xF0, 0x03, 0xE0, 0x00, 0x00,
        0x00, 0x00,
    ],
};

pub const LOCKARROW: Cursor = Cursor {
    offset: (-7, -7),
    clr: [0; 32],
    set: [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0F, 0xC0, 0x0F,
        0xC0, 0x03, 0xC0, 0x07, 0xC0, 0x0E, 0xC0, 0x1C, 0xC0, 0x38, 0x00, 0x70, 0x00, 0xE0, 0xDB,
        0xC0, 0xDB,
    ],
};

pub const SWEEP: Cursor = Cursor {
    offset: (-7, -7),
    clr: [
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xE0, 0x07, 0xE0, 0x07, 0xE0, 0x07, 0xE3, 0xF7, 0xE3,
        0xF7, 0xE3, 0xE7, 0xE3, 0xF7, 0xE3, 0xFF, 0xE3, 0x7F, 0xE0, 0x3F, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF,
    ],
    set: [
        0x00, 0x00, 0x7F, 0xFE, 0x40, 0x02, 0x40, 0x02, 0x40, 0x02, 0x40, 0x02, 0x40, 0x02, 0x41,
        0xE2, 0x41, 0xC2, 0x41, 0xE2, 0x41, 0x72, 0x40, 0x38, 0x40, 0x1C, 0x40, 0x0E, 0x7F, 0xE6,
        0x00, 0x00,
    ],
};

/// All of samterm's globals.
pub struct Samterm<I: Io> {
    pub io: I,
    pub g: Gfx,
    pub texts: Vec<Option<Text>>,
    pub llist: Vec<FlId>,
    pub ldrect: Rect,
    pub which: Option<FlId>,
    pub work: Option<FlId>,

    pub name: Vec<Vec<u8>>,
    pub text: Vec<Option<usize>>,
    pub tag: Vec<i64>,
    pub mw: i32,
    pub menu2: Menu,
    pub menu2c: Menu,
    pub menu3: Menu,
    pub pat: Option<String>,
    pub plumb_label: &'static str,

    pub snarflen: i64,
    pub typestart: i64,
    pub typeend: i64,
    pub typeesc: i64,
    pub modified: bool,
    pub hostlock: i32,
    pub hasunlocked: bool,
    pub maxtab: i32,
    pub autoindent: bool,
    pub cursor: Option<Cursor>,

    pub got: u32,
    pub block: u32,
    pub kbdc: i64,
    pub resized: bool,
    pub hostbuf: Vec<u8>,
    pub hostp: usize,
    pub plumbbuf: Vec<u8>,
    pub plumbp: usize,
    pub kpeekc: i64,
    pub mouse: MouseEvent,
    pub hversion: i64,
    pub exiting: bool,
    pub rd: crate::mesg::Reader,
    pub errs: i32,

    pub scrtmp: Option<ImgId>,
    pub scrback: Option<ImgId>,
    pub maincols: [u32; NCOL],
    pub cmdcols: [u32; NCOL],
}

impl<I: Io> Samterm<I> {
    /// `getscreen`, `iconinit`, `initio` and `flstart`, then the cmd window
    /// in the top fifth of the screen and `Tversion`/`Tstartcmdfile`.
    pub fn new(io: I, screen: Rect, font: TermFont, autoindent: bool, maxtab: i32) -> T<Self> {
        let mut s = Self {
            io,
            g: Gfx::new(screen, font),
            texts: vec![Some(Text::new())],
            llist: Vec::new(),
            ldrect: screen,
            which: None,
            work: None,
            name: Vec::new(),
            text: Vec::new(),
            tag: Vec::new(),
            mw: 0,
            menu2: Menu::default(),
            menu2c: Menu::default(),
            menu3: Menu::default(),
            pat: None,
            plumb_label: "plumb",
            snarflen: 0,
            typestart: -1,
            typeend: -1,
            typeesc: -1,
            modified: false,
            hostlock: 1,
            hasunlocked: false,
            maxtab,
            autoindent,
            cursor: None,
            got: 0,
            block: 0,
            kbdc: -1,
            resized: false,
            hostbuf: Vec::new(),
            hostp: 0,
            plumbbuf: Vec::new(),
            plumbp: 0,
            kpeekc: -1,
            mouse: MouseEvent::default(),
            hversion: 0,
            exiting: false,
            rd: Default::default(),
            errs: 0,
            scrtmp: None,
            scrback: None,
            maincols: [0; NCOL],
            cmdcols: [0; NCOL],
        };
        s.g.fill(ImgId::Screen, screen, WHITE);
        let mut r = screen;
        r.max.y = r.min.y + r.dy() / 5;
        s.flstart(screen);
        s.flnew((CMD, 0), 1);
        let cols = s.cmdcols;
        s.flinit((CMD, 0), r, cols);
        s.tx(CMD).nwin = 1;
        s.which = Some((CMD, 0));
        s.tx(CMD).tag = UNTAGGED;
        s.out_ts(Tmesg::Tversion, VERSION as i64)?;
        s.startnewfile(Tmesg::Tstartcmdfile, CMD)?;
        Ok(s)
    }

    pub fn tx(&mut self, t: usize) -> &mut Text {
        self.texts[t].as_mut().expect("freed text")
    }

    pub fn txr(&self, t: usize) -> &Text {
        self.texts[t].as_ref().expect("freed text")
    }

    pub fn fl(&self, l: FlId) -> &Flayer {
        &self.txr(l.0).l[l.1]
    }

    pub fn flm(&mut self, l: FlId) -> &mut Flayer {
        &mut self.tx(l.0).l[l.1]
    }

    pub fn setcursor(&mut self, c: Option<Cursor>) {
        self.io.set_cursor(c.as_ref());
    }

    /// The main loop of `threadmain`.
    pub fn run(&mut self) -> T<()> {
        let mut got = 0;
        loop {
            if self.hasunlocked && self.resized_now() {
                self.resize()?;
            }
            if got & (1 << RHOST) != 0 {
                self.rcv()?;
            }
            if got & (1 << RPLUMB) != 0 {
                let i = (0..NL).find(|&i| self.txr(CMD).l[i].textfn).expect("cmd layer");
                self.current(Some((CMD, i)))?;
                let n = self.txr(CMD).rasp.nrunes;
                let w = self.which.expect("which");
                self.flsetselect(w, n, n);
                self.type_(w, RPLUMB)?;
            }
            if got & (1 << RKEYBOARD) != 0 {
                match self.which {
                    Some(w) => self.type_(w, RKEYBOARD)?,
                    None => self.kbdblock(),
                }
            }
            if got & (1 << RMOUSE) != 0 {
                let m = self.mouse;
                if self.hostlock == 2 || !self.g.screen.r.contains(m.xy) {
                    self.mouseunblock();
                    got = self.waitforio()?;
                    continue;
                }
                let nwhich = self.flwhich(m.xy);
                let scr = self.which.is_some_and(|w| self.fl(w).scroll.contains(m.xy));
                if m.buttons != 0 {
                    self.flushtyping(true)?;
                }
                if m.buttons & 1 != 0 {
                    if let Some(nw) = nwhich {
                        if Some(nw) != self.which {
                            self.current(Some(nw))?;
                        } else if scr {
                            self.scroll(nw, 1)?;
                        } else {
                            let t = nw.0;
                            if self.flselect(nw)? {
                                let (tag, p0) = (self.txr(t).tag, self.fl(nw).p0);
                                self.out_tsl(Tmesg::Tdclick, tag, p0)?;
                                self.tx(t).lock += 1;
                            } else if t != CMD {
                                self.outcmd()?;
                            }
                        }
                    }
                } else if m.buttons & 2 != 0 && self.which.is_some() {
                    if scr {
                        self.scroll(self.which.unwrap(), 2)?;
                    } else {
                        self.menu2hit()?;
                    }
                } else if m.buttons & 4 != 0 {
                    if scr {
                        self.scroll(self.which.unwrap(), 3)?;
                    } else {
                        self.menu3hit()?;
                    }
                } else if m.buttons & 8 != 0 {
                    if let Some(w) = self.which {
                        self.scroll(w, 4)?;
                    }
                } else if m.buttons & 16 != 0
                    && let Some(w) = self.which
                {
                    self.scroll(w, 5)?;
                }
                self.mouseunblock();
            }
            got = self.waitforio()?;
        }
    }

    pub fn resize(&mut self) -> T<()> {
        let r = self.g.screen.r;
        self.flresize(r)?;
        for i in 0..self.name.len() {
            if self.text[i].is_some() {
                let tag = self.tag[i];
                self.hcheck(tag)?;
            }
        }
        Ok(())
    }

    pub fn current(&mut self, nw: Option<FlId>) -> T<()> {
        if let Some(w) = self.which {
            self.flborder(w, false);
        }
        if let Some(nw) = nw {
            self.flushtyping(true)?;
            self.flupfront(nw);
            self.flborder(nw, true);
            self.buttons(UP)?;
            self.tx(nw.0).front = nw.1;
            if nw.0 != CMD {
                self.work = Some(nw);
            }
        }
        self.which = nw;
        Ok(())
    }

    pub fn closeup(&mut self, l: FlId) -> T<()> {
        let t = l.0;
        let tag = self.txr(t).tag;
        let Some(m) = self.whichmenu(tag) else { return Ok(()) };
        self.flclose(l);
        if Some(l) == self.which {
            self.which = None;
            let w = self.flwhich(Point::new(0, 0));
            self.current(w)?;
        }
        if Some(l) == self.work {
            self.work = None;
        }
        self.tx(t).nwin -= 1;
        if self.txr(t).nwin == 0 {
            if t != CMD {
                self.texts[t] = None;
            } else {
                self.tx(t).rasp.clear();
            }
            self.text[m] = None;
        } else if l.1 == self.txr(t).front {
            for m in 0..NL {
                if self.txr(t).l[m].textfn {
                    self.tx(t).front = m;
                    return Ok(());
                }
            }
            panic!("close");
        }
        Ok(())
    }

    fn findl(&self, t: usize) -> Option<usize> {
        (0..NL).find(|&i| !self.txr(t).l[i].textfn)
    }

    pub fn duplicate(&mut self, l: FlId, r: Rect, close: bool) -> T<()> {
        let t = l.0;
        if let Some(i) = self.findl(t) {
            let nl = (t, i);
            let u0 = self.fl(l).user0;
            self.flnew(nl, u0);
            let cols = self.fl(l).f.cols;
            self.flinit(nl, r, cols);
            let origin = self.fl(l).origin;
            self.flm(nl).origin = origin;
            let n = self.fl(l).f.nchars as i64;
            let rp = self.gettext(l, n);
            self.flinsert(nl, &rp, origin);
            let (p0, p1) = (self.fl(l).p0, self.fl(l).p1);
            self.flsetselect(nl, p0, p1);
            if close {
                self.flclose(l);
                if Some(l) == self.which {
                    self.which = None;
                }
            } else {
                self.tx(t).nwin += 1;
            }
            self.current(Some(nl))?;
            let tag = self.txr(t).tag;
            self.hcheck(tag)?;
        }
        let c = self.cursor;
        self.setcursor(c);
        Ok(())
    }

    pub fn buttons(&mut self, updown: bool) -> T<()> {
        while (self.mouse.buttons & 7 != 0) != updown {
            self.getmouse()?;
        }
        Ok(())
    }

    /// libdraw `getrect`: sweep a rectangle with button `but`.
    pub fn getrect(&mut self, but: i32) -> T<Rect> {
        let but = 1 << (but - 1);
        self.setcursor(Some(SWEEP));
        while self.mouse.buttons != 0 {
            self.getmouse()?;
        }
        let mut rc = Rect::default();
        let mut ok = true;
        while self.mouse.buttons & but == 0 {
            self.getmouse()?;
            if self.mouse.buttons & (7 ^ but) != 0 {
                ok = false;
                break;
            }
        }
        if ok {
            let mut r = Rect::new(self.mouse.xy, self.mouse.xy);
            loop {
                rc = r.canonical();
                let saved = self.drawgetrect(rc);
                self.io.flush(&mut self.g);
                self.getmouse()?;
                for c in saved {
                    self.g.copy_canvas(ImgId::Screen, &c);
                }
                r.max = self.mouse.xy;
                if self.mouse.buttons != but {
                    break;
                }
            }
        }
        self.setcursor(None);
        if self.mouse.buttons & (7 ^ but) != 0 {
            rc = Rect::default();
            while self.mouse.buttons != 0 {
                self.getmouse()?;
            }
        }
        Ok(rc)
    }

    fn drawgetrect(&mut self, rc: Rect) -> Vec<gfx::Canvas> {
        const W: i32 = 4;
        let mut r = rc;
        if r.dx() < 2 * W {
            r.max.x = r.min.x + 2 * W;
        }
        if r.dy() < 2 * W {
            r.max.y = r.min.y + 2 * W;
        }
        let rects = [
            Rect::from_coords(r.min.x, r.min.y, r.max.x, r.min.y + W),
            Rect::from_coords(r.min.x, r.max.y - W, r.max.x, r.max.y),
            Rect::from_coords(r.min.x, r.min.y + W, r.min.x + W, r.max.y - W),
            Rect::from_coords(r.max.x - W, r.min.y + W, r.max.x, r.max.y - W),
        ];
        let mut saved = Vec::new();
        for q in rects {
            if let Some((rr, px)) = self.g.screen.read(q) {
                saved.push(gfx::Canvas { r: rr, pix: px });
            }
            self.g.fill(ImgId::Screen, q, gfx::RED);
        }
        saved
    }

    pub fn getr(&mut self) -> T<Option<Rect>> {
        let mut rp = self.getrect(3)?;
        let screen = self.g.screen.r;
        if rp.max.x != 0 && rp.max.x - rp.min.x <= 5 && rp.max.y - rp.min.y <= 5 {
            let p = rp.min;
            let front = self.txr(CMD).front;
            let r = self.txr(CMD).l[front].entire;
            rp = screen;
            if self.txr(CMD).nwin == 1 {
                if p.y <= r.min.y {
                    rp.max.y = r.min.y;
                } else if p.y >= r.max.y {
                    rp.min.y = r.max.y;
                }
                if p.x <= r.min.x {
                    rp.max.x = r.min.x;
                } else if p.x >= r.max.x {
                    rp.min.x = r.max.x;
                }
            }
        }
        Ok(rp.intersect(screen).filter(|r| r.dx() > 100 && r.dy() > 40))
    }

    pub fn snarf(&mut self, t: usize, w: usize) -> T<()> {
        let (p0, p1) = (self.txr(t).l[w].p0, self.txr(t).l[w].p1);
        if p1 > p0 {
            self.snarflen = p1 - p0;
            let tag = self.txr(t).tag;
            self.out_tsll(Tmesg::Tsnarf, tag, p0, p1)?;
        }
        Ok(())
    }

    pub fn cut(&mut self, t: usize, w: usize, save: bool, check: bool) -> T<()> {
        let (p0, p1) = (self.txr(t).l[w].p0, self.txr(t).l[w].p1);
        if p0 == p1 {
            return Ok(());
        }
        assert!(p0 >= 0, "cut");
        if save {
            self.snarf(t, w)?;
        }
        let tag = self.txr(t).tag;
        self.out_tsll(Tmesg::Tcut, tag, p0, p1)?;
        self.flsetselect((t, w), p0, p0);
        self.tx(t).lock += 1;
        self.hcut(tag, p0, p1 - p0);
        if check {
            self.hcheck(tag)?;
        }
        Ok(())
    }

    pub fn paste(&mut self, t: usize, w: usize) -> T<()> {
        if self.snarflen != 0 {
            self.cut(t, w, false, false)?;
            self.tx(t).lock += 1;
            let (tag, p0) = (self.txr(t).tag, self.txr(t).l[w].p0);
            self.out_tsl(Tmesg::Tpaste, tag, p0)?;
        }
        Ok(())
    }

    pub fn scrorigin(&mut self, l: FlId, but: i32, p0: i64) -> T<()> {
        let tag = self.txr(l.0).tag;
        match but {
            1 => {
                let o = self.fl(l).origin;
                self.out_tsll(Tmesg::Torigin, tag, o, p0)?;
            }
            2 => self.out_tsll(Tmesg::Torigin, tag, p0, 1)?,
            3 => self.horigin(tag, p0)?,
            _ => {}
        }
        Ok(())
    }

    fn raspc(&self, t: usize, p: i64) -> i64 {
        self.txr(t).rasp.c(p)
    }

    fn ctlw(&self, t: usize, o: i64, mut p: i64) -> i64 {
        p -= 1;
        if p < o {
            return o;
        }
        if self.raspc(t, p) == '\n' as i64 {
            return p;
        }
        while p >= o {
            let c = self.raspc(t, p);
            if alnum(c) {
                break;
            }
            if c == '\n' as i64 {
                return p + 1;
            }
            p -= 1;
        }
        while p > o && alnum(self.raspc(t, p - 1)) {
            p -= 1;
        }
        if p >= o { p } else { o }
    }

    fn ctlu(&self, t: usize, o: i64, mut p: i64) -> i64 {
        p -= 1;
        if p < o {
            return o;
        }
        if self.raspc(t, p) == '\n' as i64 {
            return p;
        }
        while p > o && self.raspc(t, p - 1) != '\n' as i64 {
            p -= 1;
        }
        if p >= o { p } else { o }
    }

    pub fn center(&mut self, l: FlId, mut a: i64) -> T<bool> {
        let t = l.0;
        let (origin, n) = (self.fl(l).origin, self.fl(l).f.nchars as i64);
        if self.txr(t).lock == 0 && (a < origin || origin + n < a) {
            a = a.min(self.txr(t).rasp.nrunes);
            let tag = self.txr(t).tag;
            self.out_tsll(Tmesg::Torigin, tag, a, 2)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn onethird(&mut self, l: FlId, mut a: i64) -> T<bool> {
        let t = l.0;
        let (origin, n) = (self.fl(l).origin, self.fl(l).f.nchars as i64);
        if self.txr(t).lock == 0 && (a < origin || origin + n < a) {
            a = a.min(self.txr(t).rasp.nrunes);
            let s = self.fl(l).scroll.inset(1);
            let mut lines = ((s.max.y - s.min.y) / self.g.font.height() + 1) / 3;
            if lines < 2 {
                lines = 2;
            }
            let tag = self.txr(t).tag;
            self.out_tsll(Tmesg::Torigin, tag, a, lines as i64)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn flushtyping(&mut self, clearesc: bool) -> T<()> {
        if clearesc {
            self.typeesc = -1;
        }
        if self.typestart == self.typeend {
            self.modified = false;
            return Ok(());
        }
        let Some(w) = self.which else { return Ok(()) };
        let t = w.0;
        if t != CMD {
            self.modified = true;
        }
        let s = self.txr(t).rasp.load(self.typestart, self.typeend);
        if t == CMD && self.typeend == self.txr(t).rasp.nrunes && s.last() == Some(&'\n') {
            self.setlock();
            self.outcmd()?;
        }
        let tag = self.txr(t).tag;
        let ts = self.typestart;
        self.out_tsl_s(Tmesg::Ttype, tag, ts, &s)?;
        self.typestart = -1;
        self.typeend = -1;
        Ok(())
    }

    /// `type`: what a bloody mess this is.
    pub fn type_(&mut self, l0: FlId, res: u32) -> T<()> {
        let mut l = l0;
        let t = l.0;
        let mut buf: Vec<char> = Vec::new();
        let scrollkey = res == RKEYBOARD && nontypingkey(self.kbdc);
        if self.hostlock != 0 || self.txr(t).lock != 0 {
            self.kbdblock();
            return Ok(());
        }
        let mut a = self.fl(l).p0;
        if a != self.fl(l).p1 && !scrollkey {
            self.flushtyping(true)?;
            let front = self.txr(t).front;
            self.cut(t, front, true, true)?;
            return Ok(());
        }
        let mut backspacing = false;
        let mut c;
        loop {
            c = self.kbdchar();
            if c <= 0 {
                break;
            }
            if res == RKEYBOARD {
                if nontypingkey(c) || c == ESC {
                    break;
                }
                if c == 0x08 || c == 0x15 || c == 0x17 || c == 0x7F {
                    backspacing = true;
                    break;
                }
            }
            buf.push(char::from_u32(c as u32).unwrap_or('\u{FFFD}'));
            if self.autoindent && c == '\n' as i64 {
                let mut cursor = self.ctlu(t, 0, a + buf.len() as i64 - 1);
                while buf.len() < 100 {
                    let ch = self.raspc(t, cursor);
                    cursor += 1;
                    if ch == ' ' as i64 || ch == '\t' as i64 {
                        buf.push(ch as u8 as char);
                    } else {
                        break;
                    }
                }
            }
            if c == '\n' as i64 || buf.len() >= 100 {
                break;
            }
        }
        if !buf.is_empty() {
            if self.typestart < 0 {
                self.typestart = a;
            }
            if self.typeesc < 0 {
                self.typeesc = a;
            }
            let tag = self.txr(t).tag;
            self.hgrow(tag, a, buf.len() as i64, false)?;
            self.tx(t).lock += 1;
            self.hdatarune(tag, a, &buf);
            a += buf.len() as i64;
            self.flm(l).p0 = a;
            self.flm(l).p1 = a;
            self.typeend = a;
            if c == '\n' as i64 || self.typeend - self.typestart > 100 {
                self.flushtyping(false)?;
            }
            self.onethird(l, a)?;
        }
        if c == SCROLLKEY || c == KPGDOWN as i64 {
            self.flushtyping(false)?;
            let x = self.fl(l).origin + self.fl(l).f.nchars as i64 + 1;
            self.center(l, x)?;
        } else if c == BACKSCROLLKEY || c == KPGUP as i64 {
            self.flushtyping(false)?;
            let a0 = (self.fl(l).origin - self.fl(l).f.nchars as i64).max(0);
            self.center(l, a0)?;
        } else if c == KRIGHT as i64 {
            self.flushtyping(false)?;
            let mut a0 = self.fl(l).p0;
            if a0 < self.txr(t).rasp.nrunes {
                a0 += 1;
            }
            self.flsetselect(l, a0, a0);
            self.center(l, a0)?;
        } else if c == KLEFT as i64 {
            self.flushtyping(false)?;
            let mut a0 = self.fl(l).p0;
            if a0 > 0 {
                a0 -= 1;
            }
            self.flsetselect(l, a0, a0);
            self.center(l, a0)?;
        } else if c == KHOME as i64 {
            self.flushtyping(false)?;
            self.center(l, 0)?;
        } else if c == KEND as i64 {
            self.flushtyping(false)?;
            let n = self.txr(t).rasp.nrunes;
            self.center(l, n)?;
        } else if c == LINESTART || c == LINEEND {
            self.flushtyping(true)?;
            if c == LINESTART {
                while a > 0 && self.raspc(t, a - 1) != '\n' as i64 {
                    a -= 1;
                }
            } else {
                while a < self.txr(t).rasp.nrunes && self.raspc(t, a) != '\n' as i64 {
                    a += 1;
                }
            }
            self.flm(l).p0 = a;
            self.flm(l).p1 = a;
            for i in 0..NL {
                if self.txr(t).l[i].textfn {
                    let (p0, p1) = (self.txr(t).l[i].p0, self.txr(t).l[i].p1);
                    self.flsetselect((t, i), p0, p1);
                }
            }
        } else if backspacing && self.hostlock == 0 {
            if self.fl(l).f.p0 > 0 && a > 0 {
                let origin = self.fl(l).origin;
                match c {
                    0x08 | 0x7F => self.flm(l).p0 = a - 1,
                    0x15 => self.flm(l).p0 = self.ctlu(t, origin, a),
                    0x17 => self.flm(l).p0 = self.ctlw(t, origin, a),
                    _ => {}
                }
                self.flm(l).p1 = a;
                let (p0, p1) = (self.fl(l).p0, self.fl(l).p1);
                if p1 != p0 {
                    if self.typestart <= p0 && p1 <= self.typeend {
                        self.tx(t).lock += 1;
                        let tag = self.txr(t).tag;
                        self.hcut(tag, p0, p1 - p0);
                        self.hcheck(tag)?;
                    } else {
                        self.flushtyping(false)?;
                        let front = self.txr(t).front;
                        self.cut(t, front, false, true)?;
                    }
                }
                let p0 = self.fl(l).p0;
                if self.typeesc >= p0 {
                    self.typeesc = p0;
                }
                if self.typestart >= 0 {
                    if self.typestart >= p0 {
                        self.typestart = p0;
                    }
                    self.typeend = p0;
                    if self.typestart == self.typeend {
                        self.typestart = -1;
                        self.typeend = -1;
                        self.modified = false;
                    }
                }
            }
        } else if self.mouse.buttons & 8 != 0 {
            if let Some(w) = self.which {
                self.scroll(w, 4)?;
            }
        } else if self.mouse.buttons & 16 != 0 {
            if let Some(w) = self.which {
                self.scroll(w, 5)?;
            }
        } else if c == KSTX {
            let i = (0..NL).find(|&i| self.txr(CMD).l[i].textfn).expect("cmd layer");
            l = (CMD, i);
            self.current(Some(l))?;
            self.flushtyping(false)?;
            let a = self.txr(CMD).rasp.nrunes;
            self.flsetselect(l, a, a);
            self.center(l, a)?;
        } else {
            if c == ESC && self.typeesc >= 0 {
                self.flm(l).p0 = self.typeesc;
                self.flm(l).p1 = a;
                self.flushtyping(true)?;
            }
            for i in 0..NL {
                if self.txr(t).l[i].textfn {
                    let (p0, p1) = (self.txr(t).l[i].p0, self.txr(t).l[i].p1);
                    self.flsetselect((t, i), p0, p1);
                }
            }
        }
        Ok(())
    }

    pub fn outcmd(&mut self) -> T<()> {
        if let Some(w) = self.work {
            let (tag, p0, p1) = (self.txr(w.0).tag, self.fl(w).p0, self.fl(w).p1);
            self.out_tsll(Tmesg::Tworkfile, tag, p0, p1)?;
        }
        Ok(())
    }

    /// `gettext`: the runes the flayer shows, from the rasp.
    pub fn gettext(&self, l: FlId, n: i64) -> Vec<char> {
        let o = self.fl(l).origin;
        self.txr(l.0).rasp.load(o, o + n)
    }

    pub fn scrtotal(&self, l: FlId) -> i64 {
        self.txr(l.0).rasp.nrunes
    }

    // io.c

    pub fn getmouse(&mut self) -> T<()> {
        loop {
            match self.io.next((1 << RMOUSE) | (1 << RRESIZE)) {
                None => return Err(Halt),
                Some(Ev::Mouse(m)) => {
                    self.mouse = m;
                    return Ok(());
                }
                Some(Ev::Resize) => self.resized = true,
                Some(_) => {}
            }
        }
    }

    pub fn mouseunblock(&mut self) {
        self.got &= !(1 << RMOUSE);
    }

    pub fn kbdblock(&mut self) {
        self.block = (1 << RKEYBOARD) | (1 << RPLUMB);
    }

    pub fn button(&mut self, but: i32) -> T<bool> {
        self.getmouse()?;
        Ok(self.mouse.buttons & (1 << (but - 1)) != 0)
    }

    fn externload(&mut self, b: Vec<u8>) {
        self.plumbbuf = b;
        self.plumbp = 0;
        self.got |= 1 << RPLUMB;
    }

    pub fn waitforio(&mut self) -> T<u32> {
        loop {
            if self.got & !self.block != 0 {
                return Ok(self.got & !self.block);
            }
            self.io.flush(&mut self.g);
            let allow = !self.block & 0x1F;
            let Some(e) = self.io.next(allow) else { return Err(Halt) };
            let ty = e.res();
            match e {
                Ev::Host(b) => {
                    self.hostbuf = b;
                    self.hostp = 0;
                    self.block = 0;
                    if self.hostbuf.is_empty() {
                        continue;
                    }
                }
                Ev::Plumb(b) => {
                    self.externload(b);
                }
                Ev::Key(c) => self.kbdc = c as i64,
                Ev::Mouse(m) => self.mouse = m,
                Ev::Resize => {
                    self.resized = true;
                    if self.hasunlocked && self.block == 0 && self.resized_now() {
                        self.resize()?;
                    }
                    continue;
                }
            }
            self.got |= 1 << ty;
            return Ok(self.got);
        }
    }

    pub fn rcvchar(&mut self) -> i64 {
        if self.got & (1 << RHOST) == 0 {
            return -1;
        }
        let c = self.hostbuf[self.hostp] as i64;
        self.hostp += 1;
        if self.hostp >= self.hostbuf.len() {
            self.got &= !(1 << RHOST);
        }
        c
    }

    pub fn getch(&mut self) -> T<i64> {
        loop {
            let c = self.rcvchar();
            if c != -1 {
                return Ok(c);
            }
            self.block = !(1 << RHOST);
            self.waitforio()?;
            self.block = 0;
        }
    }

    fn externchar(&mut self) -> i64 {
        loop {
            if self.got & ((1 << RPLUMB) & !self.block) != 0 {
                let (r, w) = crate::utf::chartorune(&self.plumbbuf[self.plumbp..]);
                self.plumbp += w;
                if self.plumbp >= self.plumbbuf.len() {
                    self.got &= !(1 << RPLUMB);
                }
                if r == 0 {
                    continue;
                }
                return r as i64;
            }
            return -1;
        }
    }

    fn ecankbd(&mut self) -> bool {
        if self.kpeekc >= 0 {
            return true;
        }
        if let Some(c) = self.io.poll_key() {
            self.kpeekc = c as i64;
            return true;
        }
        false
    }

    fn ekbd(&mut self) -> i64 {
        let c = self.kpeekc;
        self.kpeekc = -1;
        c
    }

    pub fn kbdchar(&mut self) -> i64 {
        let c = self.externchar();
        if c > 0 {
            return c;
        }
        if self.got & (1 << RKEYBOARD) != 0 {
            let c = self.kbdc;
            self.kbdc = -1;
            self.got &= !(1 << RKEYBOARD);
            return c;
        }
        while let Some(b) = self.io.poll_plumb() {
            self.externload(b);
            let c = self.externchar();
            if c > 0 {
                return c;
            }
        }
        if !self.ecankbd() {
            return -1;
        }
        self.ekbd()
    }

    /// `RESIZED`.
    pub fn resized_now(&mut self) -> bool {
        if self.resized {
            if let Some(r) = self.io.reattach() {
                self.g.screen = gfx::Canvas::new(r, WHITE);
                self.g.dirty = Some(r);
            }
            self.resized = false;
            return true;
        }
        false
    }
}

pub fn nontypingkey(c: i64) -> bool {
    [
        BACKSCROLLKEY,
        KEND as i64,
        KHOME as i64,
        KLEFT as i64,
        LINEEND,
        LINESTART,
        KPGDOWN as i64,
        KPGUP as i64,
        KRIGHT as i64,
        SCROLLKEY,
        KSTX,
    ]
    .contains(&c)
}

pub fn alnum(c: i64) -> bool {
    crate::host::mesg::alnum(c)
}

/// `plumbformat`: a plumb message for the edit port as the text samterm
/// types into the command window, `B file` and the address.
pub fn plumbformat(data: &[u8]) -> Option<Vec<u8>> {
    let m = crate::plumb::unpack(data)?;
    if m.data.is_empty() {
        return None;
    }
    if let Some(act) = crate::plumb::lookup(&m.attr, "action")
        && act != "showfile"
    {
        return None;
    }
    let addr = crate::plumb::lookup(&m.attr, "addr").filter(|a| !a.is_empty()).map(str::to_string);
    let mut out = b"B ".to_vec();
    out.extend_from_slice(&m.data);
    if out.last() != Some(&b'\n') {
        out.push(b'\n');
    }
    if let Some(a) = addr {
        out.extend_from_slice(a.as_bytes());
        out.push(b'\n');
    }
    Some(out)
}

/// `samterm [-a]` in the rio window.
pub fn main(args: &[String]) -> std::process::ExitCode {
    let mut autoindent = false;
    for a in args {
        if a == "-a" {
            autoindent = true;
        } else {
            eprintln!("usage: samterm [-a]");
            return std::process::ExitCode::from(1);
        }
    }
    let maxtab = std::env::var("tabstop").ok().and_then(|t| t.trim().parse().ok()).unwrap_or(8);
    run_live(autoindent, maxtab)
}

#[cfg(target_os = "r9")]
fn run_live(autoindent: bool, maxtab: i32) -> std::process::ExitCode {
    let live = match io::Live::open() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("samterm: initdraw: {e}");
            return std::process::ExitCode::from(1);
        }
    };
    let r = live.display.screen_rect();
    let (font, warn) = TermFont::open(std::env::var("font").ok().as_deref());
    if let Some(w) = warn {
        eprintln!("samterm: {w}");
    }
    match Samterm::new(live, r, font, autoindent, maxtab) {
        Ok(mut s) => {
            let _ = s.run();
            std::process::ExitCode::SUCCESS
        }
        Err(_) => std::process::ExitCode::SUCCESS,
    }
}

#[cfg(not(target_os = "r9"))]
fn run_live(_autoindent: bool, _maxtab: i32) -> std::process::ExitCode {
    eprintln!("samterm: needs an r9 rio window (/dev/draw)");
    std::process::ExitCode::from(1)
}

#[allow(dead_code)]
const _M: i32 = FLMARGIN;
#[allow(dead_code)]
fn _vis(v: Vis) -> Vis {
    v
}
