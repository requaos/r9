//! Harvey `samterm/menu.c`: the button-2 edit menu, the button-3 file menu
//! and the file list behind it, and libdraw's `menuhit` over
//! `r9_draw::menu::MenuHit`.

use r9_draw::menu::{Menu, MenuEvent, MenuHit, MenuPaint};

use super::gfx::{Canvas, ImgId};
use super::io::{Io, T};
use super::{BULLSEYE, CMD, DOWN, NL, Samterm, Text, UP};
use crate::mesg::Tmesg;

const CUT: i32 = 0;
const PASTE: i32 = 1;
const SNARF: i32 = 2;
const PLUMB: i32 = 3;
const LOOK: i32 = 4;
const EXCH: i32 = 5;
const SEARCH: i32 = 6;
const NMENU2: usize = 6;
const NMENU2C: usize = 7;

const NEW: i32 = 0;
const ZEROX: i32 = 1;
const RESIZE: i32 = 2;
const CLOSE: i32 = 3;
const WRITE: i32 = 4;
pub const NMENU3: usize = 5;

const MENU3STR: [&str; NMENU3] = ["new", "zerox", "resize", "close", "write"];
const NBUF: usize = 64;

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Which {
    M2,
    M2c,
    M3,
}

pub fn paren(s: &str) -> String {
    format!("({s})")
}

impl<I: Io> Samterm<I> {
    fn menu2str(&self, n: usize) -> String {
        match n {
            0 => "cut".into(),
            1 => "paste".into(),
            2 => "snarf".into(),
            3 => self.plumb_label.into(),
            4 => "look".into(),
            5 => "<rio>".into(),
            _ => self.pat.clone().unwrap_or_default(),
        }
    }

    fn locked(&self) -> bool {
        let t = self.which.map_or(CMD, |w| w.0);
        self.hostlock != 0 || self.txr(t).lock != 0
    }

    pub fn genmenu2(&self) -> Vec<String> {
        let n = NMENU2 + self.pat.is_some() as usize;
        (0..n)
            .map(|i| {
                let p = self.menu2str(i);
                if !self.locked() || i == SEARCH as usize || i == LOOK as usize {
                    p
                } else {
                    paren(&p)
                }
            })
            .collect()
    }

    pub fn genmenu2c(&self) -> Vec<String> {
        (0..NMENU2C)
            .map(|i| {
                let p = if i == SEARCH as usize { "send".into() } else { self.menu2str(i) };
                if !self.locked() { p } else { paren(&p) }
            })
            .collect()
    }

    pub fn genmenu3(&mut self) -> Vec<String> {
        let mut out: Vec<String> = MENU3STR
            .iter()
            .map(|s| if self.hostlock != 0 { paren(s) } else { s.to_string() })
            .collect();
        for n in 0..self.name.len() {
            out.push(self.genmenu3_name(n));
        }
        out
    }

    fn genmenu3_name(&mut self, n: usize) -> String {
        let name = String::from_utf8_lossy(&self.name[n][1..]).into_owned();
        if n == 0 {
            return name;
        }
        if self.mw == -1 {
            self.mw = 7;
            for i in 1..self.name.len() {
                let w = String::from_utf8_lossy(&self.name[i][1..]).chars().count() as i32 + 4;
                if w > self.mw {
                    self.mw = w;
                }
            }
        }
        if self.mw > NBUF as i32 {
            self.mw = NBUF as i32;
        }
        let mut flags = [self.name[n][0] as char, '-', ' ', ' '];
        if let Some(t) = self.text[n] {
            let nwin = self.txr(t).nwin;
            if nwin == 1 {
                flags[1] = '+';
            } else if nwin > 1 {
                flags[1] = '*';
            }
            if self.work.is_some_and(|w| w.0 == t) {
                flags[2] = '.';
                if self.modified {
                    flags[0] = '\'';
                }
            }
        }
        let mut buf: String = flags.iter().collect();
        let chars: Vec<char> = name.chars().collect();
        let l = chars.len();
        if l > NBUF - 4 - 2 {
            let head = NBUF / 2 - 4;
            buf.extend(&chars[..head]);
            buf.push_str("...");
            let mut i = NBUF / 2;
            let mut k = head;
            while l - i >= NBUF / 2 - 4 {
                k += 1;
                i += 1;
            }
            buf.extend(&chars[k..]);
        } else {
            buf.push_str(&name);
        }
        let mut i = buf.chars().count() as i32;
        while i < self.mw && buf.len() < NBUF * 4 - 1 {
            buf.push(' ');
            i += 1;
        }
        buf
    }

    fn menu_of(&mut self, w: Which) -> &mut Menu {
        match w {
            Which::M2 => &mut self.menu2,
            Which::M2c => &mut self.menu2c,
            Which::M3 => &mut self.menu3,
        }
    }

    /// libdraw `menuhit`: track button `but` over `items` until release;
    /// the chosen index or -1.
    pub fn menuhit(&mut self, but: u32, w: Which, items: Vec<String>) -> T<i32> {
        let fw = self.g.font.width();
        let fh = self.g.font.height();
        let width = move |s: &str| s.chars().count() as i32 * fw;
        let screen = self.g.screen.r;
        let m = self.mouse;
        let mut menu = std::mem::take(self.menu_of(w));
        menu.items = items;
        let mut hit = MenuHit::start(but, &mut menu, width, fh, &m, screen);
        let under = self.g.screen.read(hit.layout.menur).map(|(r, pix)| Canvas { r, pix });
        let result;
        loop {
            for op in hit.paint(&menu, width) {
                match op {
                    MenuPaint::Fill { r, rgb } => self.g.fill(ImgId::Screen, r, rgb),
                    MenuPaint::Border { r, width, rgb } => {
                        self.g.border(ImgId::Screen, r, width, rgb)
                    }
                    MenuPaint::Text { at, text, rgb } => {
                        self.g.string(ImgId::Screen, at, &text, rgb, screen)
                    }
                }
            }
            self.io.flush(&mut self.g);
            if let Err(h) = self.getmouse() {
                *self.menu_of(w) = menu;
                return Err(h);
            }
            let m = self.mouse;
            match hit.track(&mut menu, &m) {
                MenuEvent::Tracking => continue,
                MenuEvent::Chosen(i) => {
                    result = i as i32;
                    break;
                }
                MenuEvent::Cancelled => {
                    result = -1;
                    break;
                }
            }
        }
        if let Some(c) = under {
            self.g.copy_canvas(ImgId::Screen, &c);
        }
        *self.menu_of(w) = menu;
        Ok(result)
    }

    pub fn menu2hit(&mut self) -> T<()> {
        let which = self.which.expect("menu2hit");
        let (t, w) = which;
        if self.hversion == 0 || !self.io.can_plumb() {
            self.plumb_label = "(plumb)";
        }
        let (mw, items) =
            if t == CMD { (Which::M2c, self.genmenu2c()) } else { (Which::M2, self.genmenu2()) };
        let m = self.menuhit(2, mw, items)?;
        if self.hostlock != 0 || self.txr(t).lock != 0 {
            return Ok(());
        }
        let tag = self.txr(t).tag;
        let (p0, p1) = (self.fl(which).p0, self.fl(which).p1);
        match m {
            CUT => self.cut(t, w, true, true)?,
            PASTE => self.paste(t, w)?,
            SNARF => self.snarf(t, w)?,
            PLUMB => {
                if self.hversion > 0 {
                    self.out_tsll(Tmesg::Tplumb, tag, p0, p1)?;
                }
            }
            EXCH => {
                self.snarf(t, w)?;
                self.out_t0(Tmesg::Tstartsnarf)?;
                self.setlock();
            }
            LOOK => {
                self.out_tsll(Tmesg::Tlook, tag, p0, p1)?;
                self.setlock();
            }
            SEARCH => {
                self.outcmd()?;
                if t == CMD {
                    self.out_tsll(Tmesg::Tsend, 0, p0, p1)?;
                } else {
                    self.out_t0(Tmesg::Tsearch)?;
                }
                self.setlock();
            }
            _ => {}
        }
        Ok(())
    }

    pub fn menu3hit(&mut self) -> T<()> {
        self.mw = -1;
        let items = self.genmenu3();
        let m = self.menuhit(3, Which::M3, items)?;
        match m {
            -1 => {}
            NEW => {
                if self.hostlock == 0 {
                    self.sweeptext(true, 0)?;
                }
            }
            ZEROX | RESIZE => {
                if self.hostlock == 0 {
                    self.setcursor(Some(BULLSEYE));
                    self.buttons(DOWN)?;
                    let l = self.flwhich(self.mouse.xy);
                    if self.mouse.buttons & 4 != 0
                        && let Some(l) = l
                    {
                        if let Some(r) = self.getr()? {
                            self.duplicate(l, r, m == RESIZE)?;
                        } else {
                            let c = self.cursor;
                            self.setcursor(c);
                        }
                    } else {
                        let c = self.cursor;
                        self.setcursor(c);
                    }
                    self.buttons(UP)?;
                }
            }
            CLOSE => {
                if self.hostlock == 0 {
                    self.setcursor(Some(BULLSEYE));
                    self.buttons(DOWN)?;
                    if self.mouse.buttons & 4 != 0
                        && let Some(l) = self.flwhich(self.mouse.xy)
                        && self.hostlock == 0
                    {
                        let t = l.0;
                        if self.txr(t).nwin > 1 {
                            self.closeup(l)?;
                        } else if t != CMD {
                            let tag = self.txr(t).tag;
                            self.out_ts(Tmesg::Tclose, tag)?;
                            self.setlock();
                        }
                    }
                    let c = self.cursor;
                    self.setcursor(c);
                    self.buttons(UP)?;
                }
            }
            WRITE => {
                if self.hostlock == 0 {
                    self.setcursor(Some(BULLSEYE));
                    self.buttons(DOWN)?;
                    if self.mouse.buttons & 4 != 0
                        && let Some(l) = self.flwhich(self.mouse.xy)
                    {
                        let tag = self.txr(l.0).tag;
                        self.out_ts(Tmesg::Twrite, tag)?;
                        self.setlock();
                    } else {
                        let c = self.cursor;
                        self.setcursor(c);
                    }
                    self.buttons(UP)?;
                }
            }
            m => {
                let n = m as usize - NMENU3;
                if let Some(t) = self.text[n] {
                    let mut i = self.txr(t).front;
                    if self.txr(t).nwin == 0 || !self.txr(t).l[i].textfn {
                        return Ok(());
                    }
                    if self.txr(t).nwin > 1 && self.which == Some((t, i)) {
                        loop {
                            i += 1;
                            if i == NL {
                                i = 0;
                            }
                            if i == self.txr(t).front || self.txr(t).l[i].textfn {
                                break;
                            }
                        }
                    }
                    self.current(Some((t, i)))?;
                } else if self.hostlock == 0 {
                    let tag = self.tag[n];
                    self.sweeptext(false, tag)?;
                }
            }
        }
        Ok(())
    }

    pub fn sweeptext(&mut self, new: bool, tag: i64) -> T<Option<usize>> {
        let Some(r) = self.getr()? else { return Ok(None) };
        let t = self.texts.len();
        self.texts.push(Some(Text::new()));
        self.current(None)?;
        self.flnew((t, 0), 0);
        let cols = self.maincols;
        self.flinit((t, 0), r, cols);
        self.tx(t).nwin = 1;
        if new {
            self.startnewfile(Tmesg::Tstartnewfile, t)?;
        } else {
            self.tx(t).tag = tag;
            self.startfile(t)?;
        }
        Ok(Some(t))
    }

    pub fn whichmenu(&self, tg: i64) -> Option<usize> {
        self.tag.iter().position(|&t| t == tg)
    }

    pub fn menuins(&mut self, n: usize, s: &[u8], t: Option<usize>, m: u8, tg: i64) {
        let mut name = vec![m];
        name.extend_from_slice(s);
        self.name.insert(n, name);
        self.text.insert(n, t);
        self.tag.insert(n, tg);
        self.menu3.lasthit = n + NMENU3;
    }

    pub fn menudel(&mut self, n: usize) {
        assert!(n < self.name.len() && self.text[n].is_none(), "menudel");
        self.name.remove(n);
        self.text.remove(n);
        self.tag.remove(n);
    }

    pub fn setpat(&mut self, s: &[u8]) {
        let s = String::from_utf8_lossy(s);
        let head: String = s.chars().take(15).collect();
        self.pat = Some(format!("/{head}"));
    }
}
