//! H8c-1 characterization: scripted multi-client devdraw scenarios whose every
//! reply, read and pixel hash is pinned in `fixtures/devdraw_characterization.golden`.
//!
//! Each step runs on a fresh local `DrawDevice` (state hashes, reads) and is
//! mirrored on the live `#i` entry points (`port::devdraw::{open,write,close}`)
//! so the scanout hook sees what `v` presents. Regenerate the golden from the
//! kernel under test with
//! `DEVDRAW_CHARACTERIZATION_BLESS=1 cargo test -p port --test devdraw_characterization`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Mutex;

use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::devdraw::{
    self as dd, BlitCmd, CHAN_CMAP8, CHAN_GREY1, CHAN_GREY8, CHAN_RGB16, CHAN_RGBA32, CHAN_XRGB32,
    DrawDevice, Framebuffer2D, HostBlit, OP_S, Point, Rect, chan_to_str, qid_client,
};

const W: u32 = 48;
const H: u32 = 32;
const PROBE: &[u32] = &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 99, 1000, u32::MAX];
const REFUSED_RES: u32 = 666;

const RED: u32 = 0xFF00_00FF;
const GREEN: u32 = 0x00FF_00FF;
const BLUE: u32 = 0x0000_FFFF;
const BLACK: u32 = 0x0000_00FF;
const WHITE: u32 = 0xFFFF_FFFF;
const HALF: u32 = 0x8080_8080;
const CLEAR: u32 = 0x0000_0000;

const fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::from_coords(x0, y0, x1, y1)
}

const HUGE: Rect = r(-9999, -9999, 9999, 9999);

// -- hashing and formatting ---------------------------------------------------

fn fnv(words: impl IntoIterator<Item = u32>) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for w in words {
        for b in w.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn fnv_bytes(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn fb_hash(fb: &Framebuffer2D) -> u64 {
    fnv([fb.width(), fb.height()].into_iter().chain(fb.pixels().iter().copied()))
}

fn rs(x: Rect) -> String {
    format!("({},{})-({},{})", x.min.x, x.min.y, x.max.x, x.max.y)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn res<T: std::fmt::Display>(r: &port::Result<T>) -> String {
    match r {
        Ok(v) => format!("ok {v}"),
        Err(e) => format!("err {e:?}"),
    }
}

fn le_i32(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().expect("4"))
}

// -- packets (draw(3) layouts) -----------------------------------------------

fn rect_bytes(p: &mut Vec<u8>, x: Rect) {
    for v in [x.min.x, x.min.y, x.max.x, x.max.y] {
        p.extend_from_slice(&v.to_le_bytes());
    }
}

fn b_full(
    id: u32,
    screen: u32,
    chan: u32,
    repl: bool,
    rect: Rect,
    clip: Rect,
    color: u32,
) -> Vec<u8> {
    let mut p = vec![b'b'];
    p.extend_from_slice(&id.to_le_bytes());
    p.extend_from_slice(&screen.to_le_bytes());
    p.push(0);
    p.extend_from_slice(&chan.to_le_bytes());
    p.push(u8::from(repl));
    rect_bytes(&mut p, rect);
    rect_bytes(&mut p, clip);
    p.extend_from_slice(&color.to_le_bytes());
    assert_eq!(p.len(), 51);
    p
}

fn b(id: u32, chan: u32, rect: Rect, color: u32) -> Vec<u8> {
    b_full(id, 0, chan, false, rect, HUGE, color)
}

fn b_repl(id: u32, chan: u32, rect: Rect, clip: Rect, color: u32) -> Vec<u8> {
    b_full(id, 0, chan, true, rect, clip, color)
}

fn c(id: u32, repl: bool, clip: Rect) -> Vec<u8> {
    let mut p = vec![b'c'];
    p.extend_from_slice(&id.to_le_bytes());
    p.push(u8::from(repl));
    rect_bytes(&mut p, clip);
    p
}

fn d(dst: u32, src: u32, mask: u32, rect: Rect, sp: Point, mp: Point) -> Vec<u8> {
    let mut p = vec![b'd'];
    for id in [dst, src, mask] {
        p.extend_from_slice(&id.to_le_bytes());
    }
    rect_bytes(&mut p, rect);
    for v in [sp.x, sp.y, mp.x, mp.y] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p
}

fn draw(dst: u32, src: u32, rect: Rect) -> Vec<u8> {
    d(dst, src, 0, rect, rect.min, rect.min)
}

fn f(id: u32) -> Vec<u8> {
    let mut p = vec![b'f'];
    p.extend_from_slice(&id.to_le_bytes());
    p
}

fn n(id: u32, name: &[u8]) -> Vec<u8> {
    let mut p = vec![b'n'];
    p.extend_from_slice(&id.to_le_bytes());
    p.push(name.len() as u8);
    p.extend_from_slice(name);
    p
}

fn big_n(id: u32, publish: bool, name: &[u8]) -> Vec<u8> {
    let mut p = vec![b'N'];
    p.extend_from_slice(&id.to_le_bytes());
    p.push(u8::from(publish));
    p.push(name.len() as u8);
    p.extend_from_slice(name);
    p
}

fn o(id: u32, min: Point, scr: Point) -> Vec<u8> {
    let mut p = vec![b'o'];
    p.extend_from_slice(&id.to_le_bytes());
    for v in [min.x, min.y, scr.x, scr.y] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p
}

fn op(byte: u8) -> Vec<u8> {
    vec![b'O', byte]
}

fn y_raw(id: u32, rect: Rect, wire: &[u8]) -> Vec<u8> {
    let mut p = vec![b'y'];
    p.extend_from_slice(&id.to_le_bytes());
    rect_bytes(&mut p, rect);
    p.extend_from_slice(wire);
    p
}

fn y_fill(id: u32, rect: Rect, color: u32) -> Vec<u8> {
    let wire: Vec<u8> = (0..rect.dx() * rect.dy()).flat_map(|_| color.to_le_bytes()).collect();
    y_raw(id, rect, &wire)
}

fn y_ramp(id: u32, rect: Rect, seed: u32) -> Vec<u8> {
    let wire: Vec<u8> = (0..(rect.dx() * rect.dy()) as u32)
        .flat_map(|i| {
            ((seed.wrapping_mul(0x9E37_79B9) ^ i.wrapping_mul(0x0101_0101)) | 0xFF).to_le_bytes()
        })
        .collect();
    y_raw(id, rect, &wire)
}

fn big_y(id: u32, rect: Rect, compressed: &[u8]) -> Vec<u8> {
    let mut p = vec![b'Y'];
    p.extend_from_slice(&id.to_le_bytes());
    rect_bytes(&mut p, rect);
    p.extend_from_slice(compressed);
    p
}

fn rd(id: u32, rect: Rect) -> Vec<u8> {
    let mut p = vec![b'r'];
    p.extend_from_slice(&id.to_le_bytes());
    rect_bytes(&mut p, rect);
    p
}

fn cat(parts: &[Vec<u8>]) -> Vec<u8> {
    parts.concat()
}

// -- hooks ---------------------------------------------------------------------

type Scanout = (u64, u32, u32, Option<Rect>);

static SCANOUTS: Mutex<Vec<Scanout>> = Mutex::new(Vec::new());

fn scanout(fb: &Framebuffer2D, dirty: Option<Rect>) -> port::Result<()> {
    SCANOUTS.lock().expect("scanouts").push((fb_hash(fb), fb.width(), fb.height(), dirty));
    Ok(())
}

struct LocalBlit(Rc<RefCell<Vec<BlitCmd>>>);

impl HostBlit for LocalBlit {
    fn blit(&mut self, cmd: &BlitCmd, _rows: &mut Vec<u8>) -> port::Result<()> {
        if cmd.src_res == REFUSED_RES {
            return Err("hostblit: refused");
        }
        self.0.borrow_mut().push(*cmd);
        Ok(())
    }

    fn blob_len(&self, _res: u32) -> Option<u64> {
        Some(64 * 1024)
    }
}

struct GlobalBlit;

impl HostBlit for GlobalBlit {
    fn blit(&mut self, cmd: &BlitCmd, _rows: &mut Vec<u8>) -> port::Result<()> {
        if cmd.src_res == REFUSED_RES { Err("hostblit: refused") } else { Ok(()) }
    }

    fn blob_len(&self, _res: u32) -> Option<u64> {
        Some(64 * 1024)
    }
}

// -- the harness --------------------------------------------------------------

#[derive(Clone, Copy)]
enum Kind {
    Ctl,
    Data,
    Refresh,
    Damage,
    Colormap,
}

struct Handle {
    local: Chan,
    global: Option<Chan>,
    open: bool,
}

struct Harness {
    dev: DrawDevice,
    blits: Rc<RefCell<Vec<BlitCmd>>>,
    out: String,
    step: u32,
    handles: Vec<Handle>,
    gid: BTreeMap<u32, u32>,
    prev: BTreeMap<(u32, Option<u32>), String>,
    verbose: bool,
}

impl Harness {
    fn scenario(out: &mut String, name: &str, body: impl FnOnce(&mut Harness)) {
        let blits = Rc::new(RefCell::new(Vec::new()));
        let mut dev = DrawDevice::with_screen(W, H);
        dev.set_host_blit(Box::new(LocalBlit(Rc::clone(&blits))));
        let mut h = Harness {
            dev,
            blits,
            out: format!("## {name}\n"),
            step: 0,
            handles: Vec::new(),
            gid: BTreeMap::new(),
            prev: BTreeMap::new(),
            verbose: true,
        };
        body(&mut h);
        h.verbose = true;
        for i in 0..h.handles.len() {
            if h.handles[i].open {
                h.close(i);
            }
        }
        assert_eq!(h.dev.client_count(), 0, "{name}: teardown left clients");
        out.push_str(&h.out);
        out.push('\n');
    }

    fn begin(&mut self, what: &str) {
        self.step += 1;
        SCANOUTS.lock().expect("scanouts").clear();
        let _ = writeln!(self.out, "[{}] {what}", self.step);
    }

    fn line(&mut self, text: &str) {
        let _ = writeln!(self.out, "  {text}");
    }

    fn end(&mut self) {
        let scans = std::mem::take(&mut *SCANOUTS.lock().expect("scanouts"));
        for (hash, w, h, dirty) in scans {
            let who: Vec<String> = self
                .gid
                .keys()
                .filter(|&&id| {
                    self.dev.client(id).is_some_and(|c| fb_hash(c.framebuffer()) == hash)
                })
                .map(|id| format!("c{id}"))
                .collect();
            let dirty = dirty.map_or("all".into(), rs);
            let who = if who.is_empty() { "?".into() } else { who.join(",") };
            self.line(&format!("scanout {w}x{h} #{hash:016x} rect={dirty} fb={who}"));
        }
        let blits = std::mem::take(&mut *self.blits.borrow_mut());
        for cmd in blits {
            self.line(&format!(
                "blit src_res={} dst_res={} src={} dst=({},{})",
                cmd.src_res,
                cmd.dst_res,
                rs(cmd.src_rect),
                cmd.dst_point.x,
                cmd.dst_point.y
            ));
        }
        let mut state = BTreeMap::new();
        for &id in self.gid.keys() {
            let Some(client) = self.dev.client(id) else { continue };
            let fb = client.framebuffer();
            let s = client.screen();
            state.insert(
                (id, None),
                format!(
                    "fb {}x{} #{:016x} screen r={} clip={} repl={} origin=({},{}) chan={} gpu={:?}",
                    fb.width(),
                    fb.height(),
                    fb_hash(fb),
                    rs(s.rect),
                    rs(s.clipr),
                    u8::from(s.repl),
                    s.origin.x,
                    s.origin.y,
                    chan_to_str(s.chan).unwrap_or_default(),
                    s.gpu_res_id,
                ),
            );
            for &k in PROBE {
                if let Some(img) = client.image(k) {
                    state.insert(
                        (id, Some(k)),
                        format!(
                            "id={} r={} clip={} repl={} origin=({},{}) chan={} gpu={:?} px={} #{:016x}",
                            img.id,
                            rs(img.rect),
                            rs(img.clipr),
                            u8::from(img.repl),
                            img.origin.x,
                            img.origin.y,
                            chan_to_str(img.chan).unwrap_or_default(),
                            img.gpu_res_id,
                            img.pixels.len(),
                            fnv(img.pixels.iter().copied()),
                        ),
                    );
                }
            }
        }
        let digest = fnv_bytes(format!("{state:?}").as_bytes());
        self.line(&format!("clients {} state #{digest:016x}", self.dev.client_count()));
        let prev = std::mem::take(&mut self.prev);
        if self.verbose {
            let label = |&(id, k): &(u32, Option<u32>)| match k {
                None => format!("c{id}"),
                Some(k) => format!("c{id} img {k}"),
            };
            for (key, text) in &state {
                if prev.get(key) != Some(text) {
                    self.line(&format!("{} {text}", label(key)));
                }
            }
            for key in prev.keys().filter(|k| !state.contains_key(k)) {
                self.line(&format!("{} gone", label(key)));
            }
        }
        self.prev = state;
    }

    fn global_id(&self, local: u32) -> u32 {
        self.gid.get(&local).copied().unwrap_or(0x00FF_FFF0 + local % 8)
    }

    fn push(&mut self, local: Chan, global: Option<Chan>) -> usize {
        self.handles.push(Handle { local, global, open: true });
        self.handles.len() - 1
    }

    /// Opens `new`: returns the client id and its ctl handle.
    fn new_client(&mut self) -> Option<(u32, usize)> {
        self.begin("open new ORDWR");
        let root = self.dev.attach();
        let walked = self.dev.walk(&root, b"new").expect("walk new");
        let local = self.dev.open(&walked, ORDWR);
        let groot = dd::attach().expect("global attach");
        let gwalked = dd::walk(&groot, b"new").expect("global walk new");
        let global = dd::open(&gwalked, ORDWR);
        let out = match (local, global) {
            (Ok(l), Ok(g)) => {
                let id = qid_client(l.qid.path);
                self.gid.insert(id, qid_client(g.qid.path));
                self.line(&format!("ok client c{id}"));
                let hd = self.push(l, Some(g));
                Some((id, hd))
            }
            (Err(le), Err(ge)) => {
                assert_eq!(le, ge, "local/global new diverged");
                self.line(&format!("err {le:?}"));
                None
            }
            (l, g) => panic!("local/global new diverged: {:?} vs {:?}", l.is_ok(), g.is_ok()),
        };
        self.end();
        out
    }

    fn walk_local(&self, client: u32, name: &[u8]) -> port::Result<Chan> {
        let root = self.dev.attach();
        let dir = self.dev.walk(&root, client.to_string().as_bytes())?;
        self.dev.walk(&dir, name)
    }

    fn walk_global(&self, client: u32, name: &[u8]) -> port::Result<Chan> {
        let root = dd::attach()?;
        let dir = dd::walk(&root, self.global_id(client).to_string().as_bytes())?;
        dd::walk(&dir, name)
    }

    fn open(&mut self, client: u32, name: &str, mode: u32) -> Option<usize> {
        self.begin(&format!("c{client} open {name} mode={mode}"));
        let local =
            self.walk_local(client, name.as_bytes()).and_then(|ch| self.dev.open(&ch, mode));
        let global = self.walk_global(client, name.as_bytes()).and_then(|ch| dd::open(&ch, mode));
        let out = match (local, global) {
            (Ok(l), Ok(g)) => {
                self.line("ok");
                Some(self.push(l, Some(g)))
            }
            (Err(le), Err(ge)) => {
                assert_eq!(le, ge, "local/global open diverged");
                self.line(&format!("err {le:?}"));
                None
            }
            (l, g) => panic!("local/global open diverged: {:?} vs {:?}", l.err(), g.err()),
        };
        self.end();
        out
    }

    fn walk_only(&mut self, path: &[&str]) {
        self.begin(&format!("walk {}", path.join("/")));
        let mut ch = self.dev.attach();
        let mut result = Ok(());
        for p in path {
            match self.dev.walk(&ch, p.as_bytes()) {
                Ok(next) => ch = next,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        let text = match result {
            Ok(()) => "ok".to_string(),
            Err(e) => format!("err {e:?}"),
        };
        self.line(&text);
        self.end();
    }

    fn dup(&mut self, hd: usize) -> usize {
        self.begin(&format!("dup h{hd}"));
        let local = self.handles[hd].local.dup();
        self.dev.ref_open(local.qid.path);
        let global = self.handles[hd].global.as_ref().map(|g| {
            let g2 = g.dup();
            dd::ref_open(g2.qid.path);
            g2
        });
        let out = self.push(local, global);
        self.line(&format!("ok h{out}"));
        self.end();
        out
    }

    fn close(&mut self, hd: usize) {
        self.begin(&format!("close h{hd}"));
        let handle = &mut self.handles[hd];
        assert!(handle.open, "h{hd} closed twice");
        handle.open = false;
        self.dev.close(&handle.local);
        if let Some(g) = &handle.global {
            dd::close(g);
        }
        self.end();
    }

    fn write(&mut self, hd: usize, bytes: &[u8], what: &str) {
        self.begin(&format!("h{hd} write {what} ({} bytes)", bytes.len()));
        let local = self.dev.write(&mut self.handles[hd].local, bytes, 0);
        if let Some(g) = self.handles[hd].global.as_mut() {
            let global = dd::write(g, bytes, 0);
            assert_eq!(local, global, "local/global write diverged at {what}");
        }
        self.line(&res(&local));
        self.end();
    }

    fn ctl(&mut self, hd: usize, text: &str) {
        self.write(hd, text.as_bytes(), &format!("ctl {:?}", text.trim_end()));
    }

    fn set_info(&mut self, hd: usize, id: u32) {
        self.write(hd, &id.to_le_bytes(), &format!("ctl infoid {id}"));
    }

    fn read(&mut self, hd: usize, len: usize, kind: Kind) {
        let name = match kind {
            Kind::Ctl => "ctl",
            Kind::Data => "data",
            Kind::Refresh => "refresh",
            Kind::Damage => "damage",
            Kind::Colormap => "colormap",
        };
        self.begin(&format!("h{hd} read {name} len={len}"));
        let mut buf = vec![0u8; len];
        let got = self.dev.read(&mut self.handles[hd].local, &mut buf, 0);
        match got {
            Err(e) => self.line(&format!("err {e:?}")),
            Ok(count) => {
                let bytes = &buf[..count as usize];
                let body = match kind {
                    Kind::Ctl => format!("{:?}", String::from_utf8_lossy(bytes)),
                    Kind::Data if bytes.len() <= 64 => hex(bytes),
                    Kind::Data => format!("#{:016x}", fnv_bytes(bytes)),
                    Kind::Refresh => bytes
                        .chunks(20)
                        .map(|rec| {
                            let id = u32::from_le_bytes(rec[0..4].try_into().expect("4"));
                            let x =
                                r(le_i32(rec, 4), le_i32(rec, 8), le_i32(rec, 12), le_i32(rec, 16));
                            format!("{id}:{}", rs(x))
                        })
                        .collect::<Vec<_>>()
                        .join(" "),
                    Kind::Damage => bytes
                        .chunks(16)
                        .map(|rec| match rec.len() {
                            16 => rs(r(
                                le_i32(rec, 0),
                                le_i32(rec, 4),
                                le_i32(rec, 8),
                                le_i32(rec, 12),
                            )),
                            _ => format!("partial:{}", hex(rec)),
                        })
                        .collect::<Vec<_>>()
                        .join(" "),
                    Kind::Colormap => format!(
                        "#{:016x} line1={:?}",
                        fnv_bytes(bytes),
                        String::from_utf8_lossy(
                            bytes.split(|&b| b == b'\n').nth(1).unwrap_or_default()
                        )
                    ),
                };
                self.line(&format!("ok {count} {body}"));
            }
        }
        self.end();
    }

    fn resize(&mut self, w: u32, h: u32, res: u32) {
        self.begin(&format!("resize screen {w}x{h} res={res}"));
        self.dev.resize_screen(w, h, res);
        dd::resize_live_screen(w, h, res);
        self.end();
    }
}

// -- scenarios -----------------------------------------------------------------

fn alloc_free_and_ids(h: &mut Harness) {
    let (c1, ctl) = h.new_client().expect("c1");
    let data = h.open(c1, "data", ORDWR).expect("data");
    h.read(ctl, 143, Kind::Ctl);
    h.read(ctl, 144, Kind::Ctl);
    h.read(ctl, 144, Kind::Ctl);
    h.write(data, &b(1, CHAN_RGBA32, r(0, 0, 8, 8), RED), "b 1 rgba32 8x8 red");
    h.write(data, &b(1, CHAN_RGBA32, r(0, 0, 4, 4), BLUE), "b 1 again (in use)");
    h.write(data, &b(0, CHAN_RGBA32, r(0, 0, 4, 4), BLUE), "b 0 (screen id)");
    h.write(data, &b_full(2, 1, CHAN_RGBA32, false, r(0, 0, 4, 4), HUGE, BLUE), "b 2 screen 1");
    h.write(
        data,
        &b_full(2, 0x1_0000, CHAN_RGBA32, false, r(0, 0, 4, 4), HUGE, BLUE),
        "b 2 screen 0x10000 (low 16 bits zero)",
    );
    h.write(data, &f(2), "f 2");
    h.write(data, &b(2, 0x4444, r(0, 0, 4, 4), BLUE), "b 2 bad chan");
    h.write(data, &b(2, CHAN_RGBA32, r(4, 4, 4, 8), BLUE), "b 2 empty rect");
    h.write(data, &b(2, CHAN_RGBA32, r(4, 4, 2, 8), BLUE), "b 2 inverted rect");
    h.write(data, &b(2, CHAN_RGBA32, r(0, 0, 16385, 1), BLUE), "b 2 too wide");
    h.write(data, &b(2, CHAN_RGBA32, r(0, 0, 4097, 4097), BLUE), "b 2 too many pixels");
    h.write(
        data,
        &b_repl(2, CHAN_RGBA32, r(0, 0, 1, 1), r(-100, -100, 100, 100), BLUE),
        "b 2 repl 1x1",
    );
    h.write(
        data,
        &b_full(3, 0, CHAN_RGBA32, false, r(2, 2, 10, 10), r(0, 0, 5, 5), GREEN),
        "b 3 clip intersect",
    );
    h.write(
        data,
        &b_full(4, 0, CHAN_RGBA32, false, r(0, 0, 4, 4), r(10, 10, 20, 20), GREEN),
        "b 4 disjoint clip",
    );
    h.write(data, &b(5, CHAN_GREY8, r(0, 0, 4, 4), 0x4080_C0FF), "b 5 grey8");
    h.write(data, &b(6, CHAN_CMAP8, r(0, 0, 4, 4), 0x3030_30FF), "b 6 cmap8");
    h.write(data, &b(7, CHAN_RGB16, r(-2, -2, 3, 3), 0x1234_56FF), "b 7 rgb16 negative origin");
    h.write(data, &b(8, CHAN_GREY1, r(0, 0, 13, 3), WHITE), "b 8 grey1");
    h.write(data, &b(1000, CHAN_XRGB32, r(0, 0, 2, 2), HALF), "b 1000 xrgb32");
    h.write(data, &b(u32::MAX, CHAN_RGBA32, r(0, 0, 1, 1), HALF), "b u32::MAX");
    h.set_info(ctl, 3);
    h.read(ctl, 144, Kind::Ctl);
    h.set_info(ctl, 99);
    h.read(ctl, 144, Kind::Ctl);
    h.set_info(ctl, 2);
    h.read(ctl, 200, Kind::Ctl);
    h.write(data, &f(0), "f 0 (no-op)");
    h.write(data, &f(99), "f 99 unknown");
    h.write(data, &f(3), "f 3");
    h.write(data, &f(3), "f 3 again");
    h.set_info(ctl, 3);
    h.read(ctl, 144, Kind::Ctl);
    h.write(data, &b(3, CHAN_GREY8, r(1, 1, 3, 9), 0x2020_20FF), "b 3 reuse with new geometry");
    h.set_info(ctl, 3);
    h.read(ctl, 144, Kind::Ctl);
    h.write(data, &c(1, true, r(-5, -5, 50, 50)), "c 1 repl on, wide clip");
    h.write(data, &c(1, false, r(2, 2, 50, 50)), "c 1 repl off, clip intersects");
    h.write(data, &c(1, false, r(20, 20, 30, 30)), "c 1 disjoint clip");
    h.write(data, &c(0, true, r(1, 1, 40, 30)), "c 0 screen");
    h.write(data, &c(99, false, r(0, 0, 1, 1)), "c 99 unknown");
    h.write(data, &o(4, Point::new(10, 10), Point::new(1, 2)), "o 4 move");
    h.write(data, &o(0, Point::new(3, 3), Point::new(5, 6)), "o 0 screen origin");
    h.write(data, &o(99, Point::new(0, 0), Point::new(0, 0)), "o 99 unknown");
    h.write(data, &o(4, Point::new(i32::MAX - 1, 0), Point::new(0, 0)), "o 4 overflow");
    h.set_info(ctl, 4);
    h.read(ctl, 144, Kind::Ctl);
    h.set_info(ctl, 0);
    h.read(ctl, 144, Kind::Ctl);
    h.write(data, &[b'D', 1], "D 1");
    h.write(data, b"D", "D short (buffered)");
    h.write(data, &[0], "D completed");
    let fpkt = f(5);
    h.write(data, &fpkt[..3], "f 5 first 3 bytes (buffered)");
    h.write(data, &fpkt[3..], "f 5 rest");
    h.write(data, &cat(&[f(6), f(99), f(7)]), "f 6, f 99, f 7 in one write");
    h.write(data, b"z", "unknown opcode z");
    let pkt = n(1, b"");
    h.write(data, &pkt, "n with empty name");
    h.write(data, &big_n(1, true, b""), "N with empty name");
    h.write(data, &cat(&[vec![b'c'], vec![0; 4]]), "c partial (buffered)");
    h.write(data, b"v", "v after pending c bytes");
    h.write(data, &vec![b'D'; 4 * 1024 * 1024 + 1], "stream buffer overflow");
    h.write(data, &cat(&[op(OP_S), f(7)]), "O S then f 7");
}

fn draw_and_readback(h: &mut Harness) {
    let (c1, ctl) = h.new_client().expect("c1");
    let data = h.open(c1, "data", ORDWR).expect("data");
    h.write(data, &b(1, CHAN_RGBA32, r(0, 0, 8, 8), RED), "b 1 red");
    h.write(data, &b_repl(2, CHAN_RGBA32, r(0, 0, 1, 1), HUGE, BLUE), "b 2 repl blue");
    h.write(data, &b_repl(3, CHAN_GREY8, r(0, 0, 1, 1), HUGE, HALF | 0xFF), "b 3 repl grey8 mask");
    h.write(data, &b(4, CHAN_RGBA32, r(0, 0, 8, 8), HALF), "b 4 half alpha");
    h.write(data, &b_repl(5, CHAN_RGBA32, r(0, 0, 1, 1), HUGE, CLEAR), "b 5 repl clear");
    h.write(data, &b(6, CHAN_GREY8, r(0, 0, 6, 3), BLACK), "b 6 grey8");
    h.write(data, &b(7, CHAN_GREY1, r(1, 0, 12, 2), BLACK), "b 7 grey1");
    h.write(data, &b(8, CHAN_RGBA32, r(0, 0, 4, 2), BLACK), "b 8 Y target");
    h.write(data, &draw(0, 1, r(0, 0, 8, 8)), "d screen <- 1");
    h.write(
        data,
        &d(0, 2, 3, r(8, 0, 16, 8), Point::new(0, 0), Point::new(0, 0)),
        "d screen <- 2 mask 3",
    );
    h.write(
        data,
        &d(0, 4, 0, r(16, 0, 24, 8), Point::new(0, 0), Point::new(0, 0)),
        "d screen <- 4 SoverD alpha",
    );
    h.write(data, &y_ramp(1, r(2, 2, 6, 6), 7), "y 1 ramp");
    h.write(
        data,
        &d(0, 1, 0, r(24, 0, 32, 8), Point::new(0, 0), Point::new(0, 0)),
        "d screen <- 1 (after y)",
    );
    h.write(data, b"v", "v presents itself");
    h.write(data, b"v", "v nothing dirty");
    h.write(data, &draw(4, 1, r(0, 0, 8, 8)), "d 4 <- 1 (offscreen)");
    h.write(data, b"v", "v offscreen only");
    let o0 = Point::new(0, 0);
    h.write(data, &cat(&[op(OP_S), d(0, 4, 0, r(0, 8, 8, 16), o0, o0)]), "O S, d screen <- 4");
    h.write(data, &cat(&[op(0xFF), d(0, 1, 0, r(8, 8, 16, 16), o0, o0)]), "O 0xff, d skipped");
    h.write(data, &d(0, 1, 0, r(8, 8, 16, 16), o0, o0), "d after op reset");
    h.write(
        data,
        &cat(&[op(1), draw(0, 5, r(16, 8, 24, 16))]),
        "O DoutS with clear source (skipped)",
    );
    h.write(data, &draw(99, 1, r(0, 0, 1, 1)), "d bad dst");
    h.write(data, &draw(0, 99, r(0, 0, 1, 1)), "d bad src");
    h.write(data, &d(0, 1, 99, r(0, 0, 1, 1), Point::new(0, 0), Point::new(0, 0)), "d bad mask");
    h.write(data, &d(98, 99, 97, r(0, 0, 1, 1), Point::new(0, 0), Point::new(0, 0)), "d all bad");
    h.write(data, &draw(0, 1, r(100, 100, 110, 110)), "d clipped away");
    h.write(
        data,
        &d(6, 1, 0, r(0, 0, 6, 3), Point::new(1, 1), Point::new(0, 0)),
        "d grey8 <- rgba",
    );
    h.write(data, &d(7, 0, 0, r(1, 0, 12, 2), o0, o0), "d grey1 <- screen");
    h.write(
        data,
        &d(1, 1, 0, r(1, 1, 8, 8), o0, o0),
        "d 1 <- 1 overlapping (dst below-right of src)",
    );
    h.write(
        data,
        &d(1, 1, 0, r(0, 0, 6, 6), Point::new(2, 2), o0),
        "d 1 <- 1 overlapping (dst above-left of src)",
    );
    h.write(data, &d(0, 0, 0, r(4, 4, 28, 12), o0, o0), "d screen <- screen overlapping");
    let lit: Vec<u8> =
        [0x83u8, 0x11, 0x22, 0x33, 0xFF].into_iter().chain([((28 - 3) << 2) as u8, 3]).collect();
    h.write(data, &big_y(8, r(0, 0, 4, 2), &lit), "Y 8 literal+copy");
    h.write(data, &big_y(8, r(0, 0, 4, 2), &lit[..3]), "Y 8 truncated (buffered)");
    h.write(data, &lit[3..], "Y 8 rest");
    h.write(data, &big_y(99, r(0, 0, 4, 2), &lit), "Y bad id");
    h.write(data, &y_fill(99, r(0, 0, 1, 1), RED), "y bad id");
    h.write(data, &y_fill(1, r(4, 4, 9, 9), RED), "y outside image");
    h.write(data, &y_fill(1, r(4, 4, 4, 9), RED), "y empty rect");
    h.write(
        data,
        &y_raw(
            6,
            r(0, 0, 6, 3),
            &[
                0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 1, 2, 3, 4, 5, 6, 0xF0, 0xE0, 0xD0, 0xC0, 0xB0,
                0xA0,
            ],
        ),
        "y grey8",
    );
    h.write(
        data,
        &y_raw(7, r(1, 0, 12, 2), &[0b1010_1010, 0b1100_0000, 0b0101_0101, 0b0011_0000]),
        "y grey1",
    );
    h.write(data, &y_ramp(0, r(40, 20, 44, 24), 3), "y screen");
    h.write(data, b"v", "v after y screen");
    h.write(data, &rd(1, r(0, 0, 4, 2)), "r 1");
    h.read(data, 64, Kind::Data);
    h.read(data, 64, Kind::Data);
    h.write(data, &rd(0, r(0, 0, W as i32, H as i32)), "r screen whole");
    h.read(data, 16, Kind::Data);
    h.read(data, (W * H * 4) as usize, Kind::Data);
    h.write(data, &rd(6, r(0, 0, 6, 3)), "r grey8");
    h.read(data, 64, Kind::Data);
    h.write(data, &rd(7, r(1, 0, 12, 2)), "r grey1");
    h.read(data, 64, Kind::Data);
    h.write(data, &rd(8, r(0, 0, 4, 2)), "r Y target");
    h.read(data, 64, Kind::Data);
    h.write(data, &rd(1, r(0, 0, 9, 1)), "r outside");
    h.read(data, 64, Kind::Data);
    h.write(data, &rd(99, r(0, 0, 1, 1)), "r bad id");
    h.write(data, &rd(1, r(3, 3, 3, 3)), "r empty");
    h.read(data, 64, Kind::Data);
    let cmap = h.open(c1, "colormap", ORDWR).expect("colormap");
    h.read(cmap, 256 * 48, Kind::Colormap);
    h.write(cmap, b"1 255 0 0\n2 0x10 020 30\n", "colormap 1 red, 2 mixed bases");
    h.write(cmap, b"300 1 2 3\n", "colormap index out of range");
    h.read(cmap, 256 * 48, Kind::Colormap);
    h.write(data, &b(9, CHAN_CMAP8, r(0, 0, 2, 2), RED), "b 9 cmap8 red (nearest index)");
    h.write(data, &rd(9, r(0, 0, 2, 2)), "r 9");
    h.read(data, 64, Kind::Data);
    h.write(
        data,
        &d(9, 1, 0, r(0, 0, 2, 2), Point::new(0, 0), Point::new(0, 0)),
        "d cmap8 <- rgba",
    );
    h.write(data, &rd(9, r(0, 0, 2, 2)), "r 9 after draw");
    h.read(data, 64, Kind::Data);
    h.set_info(ctl, 9);
    h.read(ctl, 144, Kind::Ctl);
}

fn named_legacy_mirror(h: &mut Harness) {
    let (c1, _) = h.new_client().expect("c1");
    let d1 = h.open(c1, "data", OWRITE).expect("d1");
    let (c2, ctl2) = h.new_client().expect("c2");
    let d2 = h.open(c2, "data", ORDWR).expect("d2");
    let (c3, _) = h.new_client().expect("c3");
    let d3 = h.open(c3, "data", OWRITE).expect("d3");
    h.write(d1, &b(1, CHAN_RGBA32, r(4, 4, 20, 20), BLACK), "c1 b 1");
    h.write(d1, &b(2, CHAN_RGBA32, r(0, 0, 8, 8), GREEN), "c1 b 2");
    h.write(d1, &draw(0, 1, r(4, 4, 20, 20)), "c1 d screen <- 1");
    h.write(d1, &big_n(1, true, b"win.1"), "c1 N publish 1 win.1");
    h.write(d1, &big_n(0, true, b"screen.1"), "c1 N publish screen");
    h.write(d1, &big_n(99, true, b"bogus"), "c1 N publish unknown id");
    h.write(d2, &n(5, b"win.1"), "c2 n 5 win.1");
    h.read(ctl2, 144, Kind::Ctl);
    h.read(ctl2, 144, Kind::Ctl);
    h.write(d2, &n(6, b"nosuch"), "c2 n 6 nosuch");
    h.write(d2, &n(0, b"win.1"), "c2 n 0 win.1");
    h.write(d2, &n(0, b"nosuch"), "c2 n 0 nosuch (name checked first)");
    h.write(d2, &n(5, b"win.1"), "c2 n 5 again (id in use)");
    h.write(d2, &b(3, CHAN_RGBA32, r(0, 0, 4, 4), BLUE), "c2 b 3");
    h.write(d2, &n(3, b"win.1"), "c2 n onto existing b id");
    h.write(d2, &y_fill(5, r(6, 6, 10, 10), RED), "c2 y 5 (mirrors into c1 img 1 + screen)");
    h.write(
        d2,
        &d(5, 3, 0, r(10, 10, 14, 14), Point::new(0, 0), Point::new(0, 0)),
        "c2 d 5 <- 3 (mirrors)",
    );
    h.write(d2, &draw(0, 3, r(0, 0, 2, 2)), "c2 d own screen");
    h.write(
        d2,
        &d(3, 5, 0, r(0, 0, 4, 4), Point::new(6, 6), Point::new(0, 0)),
        "c2 d 3 <- 5 (alias as source)",
    );
    h.write(d2, &c(5, false, r(6, 6, 12, 12)), "c2 c 5 (clip on alias, not mirrored)");
    h.write(
        d2,
        &d(5, 0, 0, r(4, 4, 20, 20), Point::new(0, 0), Point::new(0, 0)),
        "c2 d 5 <- own screen, clipped by alias clipr (mirrors)",
    );
    h.write(d2, &c(5, false, r(0, 0, 99, 99)), "c2 c 5 back to full");
    h.write(d2, b"v", "c2 v (presents c1)");
    h.write(d2, &y_fill(5, r(2, 2, 3, 3), RED), "c2 y outside image 5");
    h.write(d2, &o(5, Point::new(0, 0), Point::new(0, 0)), "c2 o 5 to origin");
    h.write(d2, &y_fill(5, r(0, 0, 6, 6), WHITE), "c2 y 5 after o (mirror intersects owner rect)");
    h.write(d2, b"v", "c2 v");
    h.write(d2, &n(7, b"screen.1"), "c2 n 7 screen.1 (screen copy)");
    h.set_info(ctl2, 7);
    h.read(ctl2, 144, Kind::Ctl);
    h.write(d2, &y_fill(7, r(30, 20, 34, 24), BLUE), "c2 y 7 (mirrors into c1 screen only)");
    h.write(d2, b"v", "c2 v");
    h.write(d3, &b(1, CHAN_RGBA32, r(0, 0, 4, 4), RED), "c3 b 1");
    h.write(d3, &big_n(1, true, b"win.1"), "c3 N publish win.1 (name in use)");
    h.write(d3, &big_n(1, false, b"win.1"), "c3 N unpublish c1's name");
    h.write(d1, &big_n(1, true, b"alias"), "c1 N publish 1 alias");
    h.write(d1, &big_n(1, false, b"win.1"), "c1 N unpublish win.1 (alias keeps link)");
    h.write(d2, &y_fill(5, r(1, 1, 3, 3), GREEN), "c2 y 5 still mirrors");
    h.write(d1, &big_n(2, false, b"alias"), "c1 N unpublish alias wrong id");
    h.write(d1, &big_n(1, false, b"gone"), "c1 N unpublish unknown name");
    h.write(d1, &big_n(1, false, b"alias"), "c1 N unpublish alias (cuts 5)");
    h.write(d2, &y_fill(5, r(1, 1, 3, 3), BLUE), "c2 y 5 no longer mirrors");
    h.write(d2, b"v", "c2 v (dirty 5 is unlinked: nothing)");
    h.write(d1, &big_n(2, true, b"win.1"), "c1 N publish 2 win.1");
    h.write(d1, &big_n(1, true, b"win.1"), "c1 N republish win.1 to 1 (same owner)");
    h.write(d3, &n(4, b"win.1"), "c3 n 4 win.1");
    h.write(d3, &n(5, b"alias"), "c3 n 5 alias (gone)");
    h.write(d1, &f(1), "c1 f 1 while c3 aliases it");
    h.write(d3, &y_fill(4, r(4, 4, 8, 8), RED), "c3 y 4 after owner free");
    h.write(d3, b"v", "c3 v (dirty 4 is unlinked: nothing)");
    h.write(d1, &big_n(2, true, b"self"), "c1 N publish 2 self");
    h.write(d1, &n(10, b"self"), "c1 n 10 its own name");
    h.write(d1, &y_fill(10, r(0, 0, 2, 2), WHITE), "c1 y 10 (self link, no mirror)");
    h.write(d1, b"v", "c1 v");
    h.write(d2, &f(5), "c2 f 5 (cut alias)");
    h.write(d2, &f(7), "c2 f 7 (cut screen alias)");
    h.write(d2, b"v", "c2 v (no screen writes: nothing)");
    h.write(d2, &n(5, b"screen.1"), "c2 n 5 screen.1 (id reuse)");
    h.write(d2, &n(6, b"self"), "c2 n 6 self");
    h.write(d2, &y_fill(6, r(0, 0, 3, 3), RED), "c2 y 6 mirrors into c1 img 2 + screen");
    h.write(d2, b"v", "c2 v (first link is 5 -> c1 screen)");
}

fn composite_damage_and_hostblit(h: &mut Harness) {
    let (c1, ctl1) = h.new_client().expect("c1");
    let d1 = h.open(c1, "data", OWRITE).expect("d1");
    h.ctl(ctl1, "composite off\n");
    h.ctl(ctl1, "composite on extra\n");
    h.ctl(ctl1, "composite on\nlabel  rio main \ntop\nresize\n");
    h.ctl(ctl1, "frobnicate\n");
    let dmg = h.open(c1, "damage", OREAD).expect("damage");
    h.open(c1, "damage", ORDWR);
    h.read(dmg, 512, Kind::Damage);
    h.write(d1, &b(1, CHAN_RGBA32, r(0, 0, 24, 24), BLACK), "c1 b 1 window");
    h.write(d1, &b(2, CHAN_RGBA32, r(0, 0, 24, 24), WHITE), "c1 b 2 window");
    h.write(d1, &big_n(1, true, b"win.1"), "c1 N win.1");
    h.write(d1, &big_n(2, true, b"win.2"), "c1 N win.2");
    let (c2, ctl2) = h.new_client().expect("c2");
    let d2 = h.open(c2, "data", OWRITE).expect("d2");
    h.write(d2, &n(5, b"win.1"), "c2 n 5 win.1");
    h.write(d2, &y_fill(5, r(2, 2, 6, 6), RED), "c2 y 5 (backing + damage)");
    h.write(d2, &y_fill(5, r(6, 6, 8, 8), RED), "c2 y 5 touching");
    h.write(d2, &y_fill(5, r(20, 20, 22, 22), GREEN), "c2 y 5 disjoint");
    h.write(d2, b"v", "c2 v (managed: no scanout)");
    h.read(dmg, 512, Kind::Damage);
    h.read(dmg, 512, Kind::Damage);
    h.write(d1, &draw(0, 1, r(0, 0, 24, 24)), "c1 d screen <- 1");
    h.write(d1, b"v", "c1 v");
    h.read(dmg, 512, Kind::Damage);
    for i in 0..33 {
        let x = (i % 11) * 2;
        let y = (i / 11) * 2;
        h.verbose = false;
        if i == 32 {
            h.verbose = true;
        }
        h.write(d2, &y_fill(5, r(x, y, x + 1, y + 1), BLUE), &format!("c2 scatter {i}"));
    }
    h.read(dmg, 8, Kind::Damage);
    h.read(dmg, 512, Kind::Damage);
    h.read(dmg, 512, Kind::Damage);
    h.ctl(ctl2, "bind-gpu 5 7\n");
    h.write(d2, &b(8, CHAN_XRGB32, r(0, 0, 4, 4), GREEN), "c2 b 8 xrgb");
    h.ctl(ctl2, "bind-gpu 8 9\n");
    h.ctl(ctl2, "bind-gpu 99 9\n");
    h.ctl(ctl2, "bind-gpu 8\n");
    h.ctl(ctl2, "bind-gpu x 1\n");
    h.write(
        d2,
        &d(5, 8, 0, r(10, 10, 14, 14), Point::new(0, 0), Point::new(0, 0)),
        "c2 d 5 <- 8 host blit (damage only)",
    );
    h.read(dmg, 512, Kind::Damage);
    h.write(d2, b"v", "c2 v after blit");
    h.ctl(ctl2, "bind-gpu 8 666\n");
    h.write(d2, &draw(5, 8, r(0, 0, 4, 4)), "c2 d host blit refused");
    h.ctl(ctl2, "unbind-gpu 8\n");
    h.ctl(ctl2, "unbind-gpu 99\n");
    h.ctl(ctl2, "unbind-gpu\n");
    h.write(d2, &draw(5, 8, r(0, 0, 4, 4)), "c2 d 5 <- 8 software");
    h.ctl(ctl2, "bind-gpu 0 11\n");
    h.ctl(ctl2, "bind-gpu 8 12\n");
    h.write(d2, &draw(0, 8, r(0, 0, 4, 4)), "c2 d screen <- 8 host blit");
    h.write(
        d2,
        &cat(&[op(OP_S), d(0, 8, 0, r(4, 4, 8, 8), Point::new(0, 0), Point::new(0, 0))]),
        "c2 O S, d screen <- 8 host blit",
    );
    h.ctl(ctl2, "unbind-gpu 0\n");
    h.read(dmg, 512, Kind::Damage);
    let (c3, ctl3) = h.new_client().expect("c3");
    let d3 = h.open(c3, "data", OWRITE).expect("d3");
    h.write(d3, &n(1, b"win.2"), "c3 n 1 win.2");
    h.write(d3, &y_fill(1, r(0, 0, 4, 4), RED), "c3 y 1 (damage)");
    h.write(d1, &big_n(1, false, b"win.1"), "c1 N unpublish win.1 (win.2 keeps damage)");
    h.read(dmg, 512, Kind::Damage);
    h.write(d3, &y_fill(1, r(8, 8, 9, 9), RED), "c3 y 1 again");
    h.write(d1, &f(2), "c1 f 2 (last published image: damage dropped)");
    h.read(dmg, 512, Kind::Damage);
    h.write(d3, &n(3, b"win.2"), "c3 n 3 win.2 (name went with the image)");
    h.write(d3, &y_fill(1, r(1, 1, 2, 2), GREEN), "c3 y 1 after its source was freed");
    h.write(d2, &y_fill(5, r(0, 0, 2, 2), RED), "c2 y 5 after cut");
    h.write(d2, b"v", "c2 v presents itself");
    h.write(d1, &big_n(0, true, b"screen"), "c1 N publish screen (image 0)");
    h.write(d3, &n(2, b"screen"), "c3 n 2 screen");
    h.write(
        d3,
        &y_fill(2, r(0, 0, 3, 3), GREEN),
        "c3 y 2 (composite owner, image 0: screen mirror)",
    );
    h.write(d3, b"v", "c3 v presents c1");
    h.ctl(ctl3, "bind-gpu 2 21\n");
    h.write(d3, &b(9, CHAN_XRGB32, r(0, 0, 4, 4), BLUE), "c3 b 9 xrgb");
    h.ctl(ctl3, "bind-gpu 9 22\n");
    h.write(
        d3,
        &draw(2, 9, r(0, 0, 4, 4)),
        "c3 d 2 <- 9 host blit into a screen alias (no damage, no mirror)",
    );
    h.write(d3, b"v", "c3 v after blit presents c1");
    h.read(dmg, 512, Kind::Damage);
}

fn teardown_and_refs(h: &mut Harness) {
    let (c1, ctl1) = h.new_client().expect("c1");
    let d1 = h.open(c1, "data", OWRITE).expect("d1");
    h.open(c1, "ctl", ORDWR);
    h.write(d1, &b(1, CHAN_RGBA32, r(0, 0, 16, 16), RED), "c1 b 1");
    h.write(d1, &draw(0, 1, r(0, 0, 16, 16)), "c1 d screen <- 1");
    h.write(d1, &big_n(1, true, b"win"), "c1 N win");
    h.write(d1, &big_n(0, true, b"scr"), "c1 N scr");
    let (c2, ctl2) = h.new_client().expect("c2");
    let d2 = h.open(c2, "data", OWRITE).expect("d2");
    let (c3, _) = h.new_client().expect("c3");
    let d3 = h.open(c3, "data", OWRITE).expect("d3");
    h.write(d2, &n(5, b"win"), "c2 n 5 win");
    h.write(d3, &n(5, b"win"), "c3 n 5 win");
    h.write(d3, &n(6, b"scr"), "c3 n 6 scr");
    h.write(d2, &y_fill(5, r(0, 0, 4, 4), BLUE), "c2 y 5");
    h.write(d3, &y_fill(5, r(4, 4, 8, 8), GREEN), "c3 y 5");
    h.write(d3, &y_fill(6, r(40, 0, 44, 4), WHITE), "c3 y 6 (mirrors into c1 screen)");
    h.write(d3, b"v", "c3 v presents c1 (dirty 5 and 6)");
    h.close(ctl1);
    let ctl1b = h.open(c1, "ctl", ORDWR).expect("ctl reopens once the new chan is closed");
    h.open(c1, "ctl", ORDWR);
    h.close(d1);
    h.write(d2, &y_fill(5, r(8, 8, 9, 9), WHITE), "c2 y 5 (owner still alive)");
    h.close(ctl1b);
    h.walk_only(&["1", "data"]);
    h.open(c1, "data", OWRITE);
    h.write(d2, &y_fill(5, r(9, 9, 12, 12), WHITE), "c2 y 5 after owner close (no mirror)");
    h.write(d2, b"v", "c2 v (only off-screen writes: nothing)");
    h.write(
        d2,
        &d(0, 5, 0, r(0, 0, 16, 16), Point::new(0, 0), Point::new(0, 0)),
        "c2 d screen <- 5",
    );
    h.write(d2, b"v", "c2 v presents itself");
    h.write(d3, &y_fill(6, r(0, 0, 2, 2), RED), "c3 y 6 after owner close");
    h.write(d3, &y_ramp(0, r(0, 0, 3, 3), 5), "c3 y screen");
    h.write(d3, b"v", "c3 v presents itself");
    h.write(d3, &n(7, b"win"), "c3 n 7 win (name gone)");
    h.write(d3, &f(5), "c3 f 5 (orphaned alias)");
    h.write(d3, &f(6), "c3 f 6");
    let (c4, ctl4) = h.new_client().expect("c4 gets a fresh id");
    let d4 = h.open(c4, "data", OWRITE).expect("d4");
    h.write(d4, &b(1, CHAN_RGBA32, r(0, 0, 2, 2), WHITE), "c4 b 1");
    h.write(d4, &big_n(1, true, b"win"), "c4 N win (name free again)");
    h.write(d2, &n(6, b"win"), "c2 n 6 win (c4's)");
    h.close(d2);
    h.write(d4, &y_fill(1, r(0, 0, 1, 1), RED), "c4 y 1 after child data close");
    h.close(ctl2);
    h.write(d4, &big_n(1, false, b"win"), "c4 N unpublish after child close");
    let refresh = h.open(c4, "refresh", OREAD).expect("refresh");
    h.open(c4, "refresh", OWRITE);
    h.open(c4, "colormap", 3);
    h.walk_only(&["4", "bogus"]);
    h.walk_only(&["bogus"]);
    h.walk_only(&["4", "data", "x"]);
    h.close(refresh);
    let stale = h.open(c4, "data", OREAD).expect("second data chan");
    h.close(d4);
    h.close(ctl4);
    h.write(stale, &f(1), "write on the last ref (client still alive)");
    h.close(stale);
    h.walk_only(&["4"]);
}

fn refresh_and_resize(h: &mut Harness) {
    let (c1, ctl1) = h.new_client().expect("c1");
    let d1 = h.open(c1, "data", ORDWR).expect("d1");
    let (c2, ctl2) = h.new_client().expect("c2");
    let d2 = h.open(c2, "data", OWRITE).expect("d2");
    let rf1 = h.open(c1, "refresh", OREAD).expect("rf1");
    let rf2 = h.open(c2, "refresh", ORDWR).expect("rf2");
    h.read(rf1, 20, Kind::Refresh);
    h.read(rf1, 10, Kind::Refresh);
    h.write(d1, &b(1, CHAN_RGBA32, r(0, 0, 10, 10), RED), "c1 b 1");
    h.write(
        d1,
        &d(0, 1, 0, r(30, 20, 40, 30), Point::new(0, 0), Point::new(0, 0)),
        "c1 d screen <- 1 near the corner",
    );
    h.write(d1, &big_n(0, true, b"scr"), "c1 N scr");
    h.write(d2, &y_ramp(0, r(0, 0, 8, 8), 9), "c2 y screen");
    h.resize(40, 24, 3);
    h.read(rf1, 40, Kind::Refresh);
    h.read(rf1, 40, Kind::Refresh);
    h.resize(56, 40, 4);
    h.resize(20, 10, 5);
    h.read(rf2, 100, Kind::Refresh);
    h.set_info(ctl1, 0);
    h.read(ctl1, 144, Kind::Ctl);
    h.write(d2, &n(3, b"scr"), "c2 n 3 scr after resize");
    h.write(d2, &b(4, CHAN_RGBA32, r(0, 0, 4, 4), GREEN), "c2 b 4");
    h.ctl(ctl2, "bind-gpu 4 8\n");
    h.write(
        d2,
        &cat(&[op(OP_S), draw(3, 4, r(0, 0, 4, 4))]),
        "c2 O S, d 3 <- 4 (both bound: host blit)",
    );
    h.write(d2, b"v", "c2 v");
    h.write(d1, &draw(0, 1, r(0, 0, 10, 10)), "c1 d screen <- 1 (screen bound, 1 unbound)");
    h.write(d1, b"v", "c1 v");
    h.resize(20, 10, 6);
    h.read(rf2, 20, Kind::Refresh);
    h.read(rf2, 20, Kind::Refresh);
    let (c3, ctl3) = h.new_client().expect("c3 after resize binds the scanout");
    let d3 = h.open(c3, "data", OWRITE).expect("d3");
    h.set_info(ctl3, 0);
    h.read(ctl3, 144, Kind::Ctl);
    h.write(d3, &n(1, b"scr"), "c3 n 1 scr");
    h.write(d3, &y_fill(1, r(18, 8, 20, 10), WHITE), "c3 y 1 (mirrors into c1 screen)");
    h.write(d3, b"v", "c3 v presents c1");
}

fn client_limit(h: &mut Harness) {
    h.verbose = false;
    let mut opened = Vec::new();
    while let Some(client) = h.new_client() {
        opened.push(client);
    }
    let (first, first_ctl) = opened[0];
    h.close(first_ctl);
    h.walk_only(&[&first.to_string()]);
    let again = h.new_client().expect("a slot is free again");
    h.verbose = true;
    h.line(&format!("reopened as c{}", again.0));
}

fn dup_refs(h: &mut Harness) {
    let (c1, ctl1) = h.new_client().expect("c1");
    let d1 = h.open(c1, "data", OWRITE).expect("d1");
    h.write(d1, &b(1, CHAN_RGBA32, r(0, 0, 8, 8), RED), "c1 b 1");
    h.write(d1, &big_n(1, true, b"win"), "c1 N win");
    let (c2, _) = h.new_client().expect("c2");
    let d2 = h.open(c2, "data", OWRITE).expect("d2");
    h.write(d2, &n(5, b"win"), "c2 n 5 win");
    let ctl_dup = h.dup(ctl1);
    let data_dup = h.dup(d1);
    h.close(ctl1);
    h.open(c1, "ctl", ORDWR);
    h.close(ctl_dup);
    let ctl_again = h.open(c1, "ctl", ORDWR).expect("ctl free once both refs closed");
    h.close(d1);
    h.close(ctl_again);
    h.write(d2, &y_fill(5, r(0, 0, 2, 2), BLUE), "c2 y 5 (owner alive through the data dup)");
    h.close(data_dup);
    h.write(d2, &y_fill(5, r(2, 2, 4, 4), BLUE), "c2 y 5 after the last owner ref");
    h.write(d2, &n(6, b"win"), "c2 n 6 win (gone with the owner)");
}

fn transcript() -> String {
    dd::publish_screen(W, H, None);
    dd::set_scanout_hook(scanout);
    dd::install_host_blit(Box::new(GlobalBlit));
    let mut out = String::from(
        "# devdraw characterization (H8c-1); regenerate with DEVDRAW_CHARACTERIZATION_BLESS=1\n\n",
    );
    Harness::scenario(&mut out, "alloc, free, ids, packet framing", alloc_free_and_ids);
    Harness::scenario(&mut out, "draw, load, readback, colormap", draw_and_readback);
    Harness::scenario(&mut out, "named images across clients (legacy mirror)", named_legacy_mirror);
    Harness::scenario(
        &mut out,
        "composite owner, damage, host blit",
        composite_damage_and_hostblit,
    );
    Harness::scenario(&mut out, "teardown, refs, stale chans", teardown_and_refs);
    Harness::scenario(&mut out, "dup chans and refs", dup_refs);
    Harness::scenario(&mut out, "client limit", client_limit);
    Harness::scenario(&mut out, "refresh records and resize", refresh_and_resize);
    out
}

#[test]
fn devdraw_matches_the_golden_transcript() {
    let actual = transcript();
    let path =
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/devdraw_characterization.golden");
    if std::env::var_os("DEVDRAW_CHARACTERIZATION_BLESS").is_some() {
        std::fs::write(path, &actual).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(path)
        .expect("golden missing: run with DEVDRAW_CHARACTERIZATION_BLESS=1");
    if actual == expected {
        return;
    }
    let dump = concat!(env!("CARGO_TARGET_TMPDIR"), "/devdraw_characterization.actual");
    std::fs::write(dump, &actual).expect("write actual");
    let (exp, act): (Vec<&str>, Vec<&str>) = (expected.lines().collect(), actual.lines().collect());
    let at = exp.iter().zip(&act).position(|(a, b)| a != b).unwrap_or(exp.len().min(act.len()));
    let header = |lines: &[&str]| {
        lines[..at.min(lines.len())]
            .iter()
            .rev()
            .find(|l| l.starts_with("## "))
            .map(|s| s.to_string())
    };
    let step = |lines: &[&str]| {
        lines[..at.min(lines.len())]
            .iter()
            .rev()
            .find(|l| l.starts_with('['))
            .map(|s| s.to_string())
    };
    panic!(
        "devdraw diverged from the golden at line {} in {:?} {:?}\n  expected: {:?}\n  actual:   {:?}\nfull transcript: {dump}\ndiff with: diff {path} {dump}",
        at + 1,
        header(&exp),
        step(&exp),
        exp.get(at),
        act.get(at),
    );
}
