//! Harvey `cmd/jpg`: `png`, `jpg`, `gif`, `bmp`, `ppm`, `tga`, `yuv`,
//! `v210` and `ico` decode their format and display it, or with `-9`,
//! `-c`, `-t` or `-3` write a Plan 9 image to stdout; `topng`, `toppm`,
//! `togif` and `toico` read a Plan 9 image and write the format.

use std::io::{Read, Write};
use std::sync::OnceLock;

use crate::canvas::{Draw, text_width};
use crate::codec::{self, Format};
use crate::pixel::{Image, Rgba};

// ---------------------------------------------------------------- rgbv

/// libdraw `cmap2rgb`: the RGB of colour-map index `c` in Plan 9's rgbv map.
pub fn cmap2rgb(c: u8) -> u32 {
    let c = i32::from(c);
    let r = c >> 6;
    let v = (c >> 4) & 3;
    let j = (c - v + r) & 15;
    let (g, b) = (j >> 2, j & 3);
    let den = r.max(g).max(b);
    if den == 0 {
        let v = (v * 17) as u32;
        return (v << 16) | (v << 8) | v;
    }
    let num = 17 * (4 * den + v);
    (((r * num / den) as u32) << 16) | (((g * num / den) as u32) << 8) | (b * num / den) as u32
}

/// libdraw `rgb2cmap`: the nearest colour-map entry in RGB space.
pub fn rgb2cmap(cr: i32, cg: i32, cb: i32) -> u8 {
    let mut best = (0u8, i32::MAX);
    for i in 0..=255u8 {
        let rgb = cmap2rgb(i);
        let (r, g, b) = ((rgb >> 16) as i32 & 0xFF, (rgb >> 8) as i32 & 0xFF, rgb as i32 & 0xFF);
        let sq = (r - cr).pow(2) + (g - cg).pow(2) + (b - cb).pow(2);
        if sq < best.1 {
            best = (i, sq);
        }
    }
    best.0
}

/// `rgbv.h` `closestrgb`: the nearest entry for each 4-bit-per-channel cube cell.
pub fn closestrgb() -> &'static [u8; 4096] {
    static TABLE: OnceLock<[u8; 4096]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u8; 4096];
        for r in 0..16 {
            for g in 0..16 {
                for b in 0..16 {
                    t[b + 16 * (g + 16 * r)] =
                        rgb2cmap(r as i32 * 16 + 8, g as i32 * 16 + 8, b as i32 * 16 + 8);
                }
            }
        }
        t
    })
}

/// `torgbv`: map to rgbv indices, with Harvey's modified Floyd-Steinberg
/// diffusion (3/16 right, 3/16 below, 7/16 diagonal) unless `-e`.
pub fn torgbv(image: &Image, errdiff: bool) -> Vec<u8> {
    let closest = closestrgb();
    let (dx, dy) = (image.width as usize, image.height as usize);
    let mut out = Vec::with_capacity(dx * dy);
    if !errdiff {
        for p in &image.pixels {
            let (r, g, b) = (usize::from(p.r >> 4), usize::from(p.g >> 4), usize::from(p.b >> 4));
            out.push(closest[b + 16 * (g + 16 * r)]);
        }
        return out;
    }
    let mut e = [vec![0i32; dx + 1], vec![0i32; dx + 1], vec![0i32; dx + 1]];
    for y in 0..dy {
        let mut carry = [0i32; 3];
        for x in 0..dx {
            let p = image.pixels[y * dx + x];
            let mut v = [
                (i32::from(p.r) + e[0][x]).clamp(0, 255),
                (i32::from(p.g) + e[1][x]).clamp(0, 255),
                (i32::from(p.b) + e[2][x]).clamp(0, 255),
            ];
            let col = closest
                [(v[2] >> 4) as usize + 16 * ((v[1] >> 4) as usize + 16 * (v[0] >> 4) as usize)];
            out.push(col);
            let rgb = cmap2rgb(col);
            let got = [(rgb >> 16) as i32 & 0xFF, (rgb >> 8) as i32 & 0xFF, rgb as i32 & 0xFF];
            for k in 0..3 {
                v[k] -= got[k];
                let t = (3 * v[k]) >> 4;
                e[k][x] = t + carry[k];
                e[k][x + 1] += t;
                carry[k] = v[k] - 3 * t;
            }
        }
    }
    out
}

// ---------------------------------------------------------------- image(6)

/// The channel a decoder writes.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum OutChan {
    Cmap8,
    Grey8,
    Rgb24,
    Rgba32,
}

impl OutChan {
    pub fn name(self) -> &'static str {
        match self {
            OutChan::Cmap8 => "m8",
            OutChan::Grey8 => "k8",
            OutChan::Rgb24 => "r8g8b8",
            OutChan::Rgba32 => "r8g8b8a8",
        }
    }

    pub fn bytes(self) -> usize {
        match self {
            OutChan::Cmap8 | OutChan::Grey8 => 1,
            OutChan::Rgb24 => 3,
            OutChan::Rgba32 => 4,
        }
    }
}

/// The image's pixels in `chan`, stored as image(6) packs them.
pub fn pack(image: &Image, chan: OutChan, errdiff: bool) -> Vec<u8> {
    match chan {
        OutChan::Cmap8 => torgbv(image, errdiff),
        OutChan::Grey8 => image
            .pixels
            .iter()
            .map(|p| {
                ((299 * u32::from(p.r) + 587 * u32::from(p.g) + 114 * u32::from(p.b)) / 1000) as u8
            })
            .collect(),
        OutChan::Rgb24 => image.pixels.iter().flat_map(|p| [p.b, p.g, p.r]).collect(),
        OutChan::Rgba32 => image.pixels.iter().flat_map(|p| [p.a, p.b, p.g, p.r]).collect(),
    }
}

fn header(chan: &str, w: u32, h: u32) -> String {
    format!("{chan:>11} {:>11} {:>11} {w:>11} {h:>11} ", 0, 0)
}

/// An uncompressed image(6): the five 12-byte fields, then the rows.
pub fn write_raw(chan: OutChan, w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let mut out = header(chan.name(), w, h).into_bytes();
    out.extend_from_slice(data);
    out
}

const NMATCH: usize = 3;
const NRUN: usize = NMATCH + 31;
const NMEM: usize = 1024;
const NDUMP: usize = 128;
const NCBLOCK: usize = 6000;
const NHASH: usize = 1 << 12;
const CHAIN: usize = 64;

struct Block {
    data: Vec<u8>,
    head: Vec<Option<usize>>,
    prev: Vec<Option<usize>>,
}

impl Block {
    fn new() -> Self {
        Self { data: Vec::new(), head: vec![None; NHASH], prev: Vec::new() }
    }

    fn hash(&self, i: usize) -> usize {
        let d = &self.data;
        ((usize::from(d[i]) << 8) ^ (usize::from(d[i + 1]) << 4) ^ usize::from(d[i + 2])) % NHASH
    }

    fn insert(&mut self, i: usize, end: usize) {
        if i + NMATCH <= end {
            let h = self.hash(i);
            self.prev[i] = self.head[h];
            self.head[h] = Some(i);
        }
    }

    /// Encode one row appended at `start..end` of `data`.
    fn encode_row(&mut self, start: usize, end: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let mut dump: Vec<u8> = Vec::new();
        let flush = |out: &mut Vec<u8>, dump: &mut Vec<u8>| {
            for chunk in dump.chunks(NDUMP) {
                out.push(0x80 | (chunk.len() - 1) as u8);
                out.extend_from_slice(chunk);
            }
            dump.clear();
        };
        let mut i = start;
        while i < end {
            let mut best = (0usize, 0usize);
            if i + NMATCH <= end {
                let mut cand = self.head[self.hash(i)];
                let mut n = 0;
                while let Some(p) = cand {
                    if i - p > NMEM || n == CHAIN {
                        break;
                    }
                    let mut len = 0;
                    while len < NRUN && i + len < end && self.data[p + len] == self.data[i + len] {
                        len += 1;
                    }
                    if len > best.0 {
                        best = (len, i - p);
                    }
                    cand = self.prev[p];
                    n += 1;
                }
            }
            if best.0 >= NMATCH {
                flush(&mut out, &mut dump);
                let (len, offs) = (best.0 - NMATCH, best.1 - 1);
                out.push(((len << 2) | (offs >> 8)) as u8);
                out.push(offs as u8);
                for k in i..i + best.0 {
                    self.insert(k, end);
                }
                i += best.0;
            } else {
                dump.push(self.data[i]);
                self.insert(i, end);
                i += 1;
            }
        }
        flush(&mut out, &mut dump);
        out
    }
}

/// `writerawimage`: a compressed image(6), LZ77 blocks of whole rows.
pub fn write_compressed(chan: OutChan, w: u32, h: u32, data: &[u8]) -> Vec<u8> {
    let bpl = w as usize * chan.bytes();
    let ncblock = (2 * bpl).max(NCBLOCK);
    let mut out = b"compressed\n".to_vec();
    out.extend(header(chan.name(), w, h).into_bytes());
    let mut block = Block::new();
    let mut code = Vec::new();
    let emit = |out: &mut Vec<u8>, code: &mut Vec<u8>, maxy: usize| {
        out.extend(format!("{maxy:>11} {:>11} ", code.len()).into_bytes());
        out.append(code);
    };
    for y in 0..h as usize {
        let row = &data[y * bpl..(y + 1) * bpl];
        let start = block.data.len();
        block.data.extend_from_slice(row);
        block.prev.resize(block.data.len(), None);
        let mut rowcode = block.encode_row(start, start + bpl);
        if code.len() + rowcode.len() > ncblock {
            emit(&mut out, &mut code, y);
            block = Block::new();
            block.data.extend_from_slice(row);
            block.prev.resize(bpl, None);
            rowcode = block.encode_row(0, bpl);
        }
        code.extend(rowcode);
    }
    if !code.is_empty() || h == 0 {
        emit(&mut out, &mut code, h as usize);
    }
    out
}

// ---------------------------------------------------------------- decoders

/// The flags `png -39cdekrtv` and friends set, in Harvey's order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShowOpts {
    pub nine: bool,
    pub cflag: bool,
    pub dflag: bool,
    pub eflag: bool,
    pub jflag: bool,
    pub outchan: OutChan,
    pub defaultcolor: bool,
}

pub const DECODERS: &[&str] = &["bmp", "gif", "jpg", "png", "ppm", "tga", "v210", "yuv"];

fn usage(tool: &str) -> String {
    match tool {
        "jpg" => "usage: jpg -39cdefFkJrtv [file.jpg ...]".into(),
        "png" => "usage: png [-39cdekrtv] [file.png ...]".into(),
        "tga" => "usage: tga -39cdektv  [file ...]".into(),
        "v210" => "usage: v210 -39cdektv  [file.yuv ...]".into(),
        _ => format!("usage: {tool} -39cdektv  [file.{tool} ...]"),
    }
}

pub fn parse_show(tool: &str, args: &[String]) -> Result<(ShowOpts, Vec<String>), String> {
    let mut o = ShowOpts {
        nine: false,
        cflag: false,
        dflag: false,
        eflag: false,
        jflag: false,
        outchan: OutChan::Cmap8,
        defaultcolor: true,
    };
    let extra = match tool {
        "jpg" => "fFJry",
        "png" => "rD",
        _ => "",
    };
    let mut rest = args;
    while let Some(arg) = rest.first() {
        if arg == "--" {
            rest = &rest[1..];
            break;
        }
        let Some(flags) = arg.strip_prefix('-').filter(|f| !f.is_empty()) else { break };
        for f in flags.chars() {
            match f {
                'c' | '9' => {
                    if f == 'c' {
                        o.cflag = true
                    } else {
                        o.nine = true
                    }
                    o.dflag = true;
                    if o.defaultcolor {
                        o.outchan = OutChan::Cmap8;
                    }
                }
                'd' => o.dflag = true,
                'e' => o.eflag = true,
                'k' => {
                    o.defaultcolor = false;
                    o.outchan = OutChan::Grey8;
                }
                '3' | 't' => {
                    o.cflag = true;
                    o.dflag = true;
                    o.defaultcolor = false;
                    o.outchan = OutChan::Rgb24;
                }
                'v' => {
                    o.defaultcolor = false;
                    o.outchan = OutChan::Cmap8;
                }
                'J' if tool == "jpg" => o.jflag = true,
                f if extra.contains(f) => {}
                _ => return Err(usage(tool)),
            }
        }
        rest = &rest[1..];
    }
    Ok((o, rest.to_vec()))
}

/// Decode `data` as `tool`'s format.  yuv and v210 are 720 pixels wide.
pub fn decode_as(tool: &str, data: &[u8]) -> Result<Image, String> {
    match tool {
        "yuv" => {
            let h = (data.len() / (720 * 3 / 2)).max(1) as u32;
            codec::decode_yuv420(data, 720, h)
        }
        "v210" => {
            let h = (data.len() / (720 / 6 * 16)).max(1) as u32;
            codec::decode_v210(data, 720, h)
        }
        other => codec::decode(data, Some(Format::from_name(other).ok_or("unknown format")?)),
    }
}

/// The chan a decoded image is written in: rgbv unless `-t`/`-k`/`-v`
/// chose otherwise, with alpha kept as `r8g8b8a8`.
pub fn out_chan(image: &Image, o: &ShowOpts) -> OutChan {
    match o.outchan {
        OutChan::Cmap8 => OutChan::Cmap8,
        OutChan::Grey8 => OutChan::Grey8,
        _ if image.pixels.iter().any(|p| p.a != 255) => OutChan::Rgba32,
        _ => OutChan::Rgb24,
    }
}

/// What `-9` or `-c`/`-t` writes for `image`, if either was given.
pub fn output(image: &Image, o: &ShowOpts) -> Option<Vec<u8>> {
    if !(o.nine || o.cflag) || o.jflag {
        return None;
    }
    let chan = out_chan(image, o);
    let data = pack(image, chan, !o.eflag);
    Some(if o.nine {
        write_raw(chan, image.width, image.height, &data)
    } else {
        write_compressed(chan, image.width, image.height, &data)
    })
}

pub fn show_tool(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    let (o, files) = if tool == "ico" {
        let files: Vec<String> = args.iter().filter(|a| *a != "-d").cloned().collect();
        if files.len() > 1 || files.iter().any(|f| f.starts_with('-')) {
            return Err("usage: ico [file]".into());
        }
        (parse_show("ico", &[])?.0, files)
    } else {
        parse_show(tool, args)?
    };
    let mut inputs: Vec<(String, Vec<u8>)> = Vec::new();
    if files.is_empty() {
        let mut data = Vec::new();
        stdin.read_to_end(&mut data).map_err(|e| e.to_string())?;
        inputs.push(("<stdin>".into(), data));
    } else {
        for f in &files {
            inputs.push((f.clone(), std::fs::read(f).map_err(|e| format!("can't open {f}: {e}"))?));
        }
    }
    let mut images = Vec::new();
    for (i, (name, data)) in inputs.iter().enumerate() {
        let image = decode_as(tool, data).map_err(|e| format!("decode {name} failed: {e}"))?;
        if let Some(bytes) = output(&image, &o) {
            stdout.write_all(&bytes).map_err(|e| format!("{name}: write error {e}"))?;
            if inputs.len() > 1 && i == 0 {
                let _ = writeln!(stderr, "{tool}: exiting after one file");
                return Ok(());
            }
        }
        if !o.dflag && !o.jflag {
            images.push(image);
        }
    }
    if images.is_empty() {
        return Ok(());
    }
    view(images, tool == "ico")
}

// ---------------------------------------------------------------- display

const EDGE: i32 = 5;
const BORDER: i32 = 2;

/// The window frame: the image at `Edge+Border` inside, outlined in black.
pub fn frame(image: &Image, w: u32, h: u32) -> Image {
    let mut out = Image::filled(w.max(1), h.max(1), Rgba::WHITE);
    let (x0, y0) = (EDGE + BORDER, EDGE + BORDER);
    let (iw, ih) = (image.width as i32, image.height as i32);
    out.fill_rect(x0 - BORDER, y0 - BORDER, iw + 2 * BORDER, ih + 2 * BORDER, Rgba::BLACK);
    let mut black = Image::filled(image.width, image.height, Rgba::BLACK);
    black.blit(image, 0, 0);
    out.blit(&black, x0, y0);
    out
}

const ICO_MENU: &[&str] = &["write image", "write mask", "exit"];

/// `ico`'s "write image"/"write mask": `WxH.img` in rgbv, `WxH.mask` grey.
pub fn ico_write(image: &Image, mask: bool) -> std::io::Result<String> {
    let (w, h) = (image.width, image.height);
    let (file, bytes) = if mask {
        let alpha: Vec<u8> = image.pixels.iter().map(|p| p.a).collect();
        (format!("{w}x{h}.mask"), write_raw(OutChan::Grey8, w, h, &alpha))
    } else {
        let mut white = Image::filled(w, h, Rgba::WHITE);
        white.blit(image, 0, 0);
        (format!("{w}x{h}.img"), write_raw(OutChan::Cmap8, w, h, &torgbv(&white, false)))
    };
    std::fs::write(&file, bytes)?;
    Ok(file)
}

fn view(images: Vec<Image>, ico: bool) -> Result<(), String> {
    use r9_draw::display::{Display, FsDrawTransport};
    use r9_draw::input::{Keyboardctl, MouseEvent, Mousectl};
    use r9_draw::menu::{Menu, MenuEvent, MenuHit, MenuPaint};
    use std::sync::mpsc;

    enum Ev {
        Mouse(MouseEvent),
        Key(char),
    }
    let mut display =
        Display::<FsDrawTransport>::connect().map_err(|e| format!("initdraw failed: {e}"))?;
    let (tx, rx) = mpsc::channel();
    let mtx = tx.clone();
    let _ = std::thread::Builder::new().name("jpg-mouse".into()).spawn(move || {
        if let Ok(mut mouse) = Mousectl::open() {
            while let Ok(ev) = mouse.read() {
                if mtx.send(Ev::Mouse(ev)).is_err() {
                    break;
                }
            }
        }
    });
    let _ = std::thread::Builder::new().name("jpg-kbd".into()).spawn(move || {
        if let Ok(mut kbd) = Keyboardctl::open() {
            while let Ok(ch) = kbd.read_rune() {
                if tx.send(Ev::Key(ch)).is_err() {
                    break;
                }
            }
        }
    });
    let width = |s: &str| text_width(s, 2);
    let mut menu = Menu::new(ICO_MENU);
    for image in images {
        let mut open: Option<MenuHit> = None;
        let mut message = String::new();
        loop {
            let r = display.screen_rect();
            let mut img = frame(&image, r.dx().max(1) as u32, r.dy().max(1) as u32);
            if !message.is_empty() {
                img.text(2, 2, &message, 1, Rgba::BLACK);
            }
            if let Some(hit) = &open {
                for op in hit.paint(&menu, width) {
                    let rgb = |v: u32| Rgba::new((v >> 16) as u8, (v >> 8) as u8, v as u8);
                    match op {
                        MenuPaint::Fill { r: f, rgb: c }
                        | MenuPaint::Border { r: f, rgb: c, .. } => {
                            let f = f.sub_pt(r.min);
                            if let MenuPaint::Fill { .. } = op {
                                img.fill_rect(f.min.x, f.min.y, f.dx(), f.dy(), rgb(c));
                            } else {
                                img.fill_rect(f.min.x, f.min.y, f.dx(), 2, rgb(c));
                                img.fill_rect(f.min.x, f.max.y - 2, f.dx(), 2, rgb(c));
                                img.fill_rect(f.min.x, f.min.y, 2, f.dy(), rgb(c));
                                img.fill_rect(f.max.x - 2, f.min.y, 2, f.dy(), rgb(c));
                            }
                        }
                        MenuPaint::Text { at, text, rgb: c } => {
                            let at = at.sub(r.min);
                            img.text(at.x, at.y + 1, &text, 2, rgb(c));
                        }
                    }
                }
            }
            if r.dx() > 0 && r.dy() > 0 {
                display.screen.load_rgba(r, &img.wire_rgba()).map_err(|e| e.to_string())?;
                display.flush().map_err(|e| e.to_string())?;
            }
            let Ok(ev) = rx.recv() else { return Ok(()) };
            match ev {
                Ev::Key('q' | '\u{7f}' | '\u{4}') if !ico => return Ok(()),
                Ev::Key(_) if !ico => break,
                Ev::Key(_) => {}
                Ev::Mouse(m) if m.resized => {
                    let _ = display.reattach_winname();
                }
                Ev::Mouse(m) => {
                    if let Some(mut hit) = open.take() {
                        match hit.track(&mut menu, &m) {
                            MenuEvent::Tracking => open = Some(hit),
                            MenuEvent::Chosen(2) => return Ok(()),
                            MenuEvent::Chosen(item) => {
                                message = match ico_write(&image, item == 1) {
                                    Ok(file) => format!("created {file}"),
                                    Err(e) => format!("error writing: {e}"),
                                };
                            }
                            MenuEvent::Cancelled => {}
                        }
                    } else if ico && m.buttons & 4 != 0 {
                        open = Some(MenuHit::start(3, &mut menu, width, 16, &m, r));
                    }
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- writers

fn read_plan9(file: Option<&String>, stdin: &mut dyn Read) -> Result<(Image, String), String> {
    let (data, name) = match file {
        Some(f) => (std::fs::read(f).map_err(|e| format!("can't open {f}: {e}"))?, f.clone()),
        None => {
            let mut d = Vec::new();
            stdin.read_to_end(&mut d).map_err(|e| e.to_string())?;
            (d, "<stdin>".into())
        }
    };
    let image = codec::decode_plan9(&data).map_err(|e| format!("can't readimage {name}: {e}"))?;
    Ok((image, name))
}

type Flags<'a> = (Vec<(char, String)>, &'a [String]);

/// Split `-x value` flags (or `-xvalue`) from operands, as ARGF does.
fn flags_with_values<'a>(
    args: &'a [String],
    takes: &str,
    plain: &str,
    usage: &str,
) -> Result<Flags<'a>, String> {
    let mut flags = Vec::new();
    let mut rest = args;
    while let Some(arg) = rest.first() {
        let Some(body) = arg.strip_prefix('-').filter(|b| !b.is_empty()) else { break };
        rest = &rest[1..];
        for (i, f) in body.char_indices() {
            if plain.contains(f) {
                flags.push((f, String::new()));
            } else if takes.contains(f) {
                let tail = &body[i + 1..];
                let value = if tail.is_empty() {
                    let v = rest.first().ok_or_else(|| usage.to_string())?.clone();
                    rest = &rest[1..];
                    v
                } else {
                    tail.to_string()
                };
                flags.push((f, value));
                break;
            } else {
                return Err(usage.into());
            }
        }
    }
    Ok((flags, rest))
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[4..]);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// `topng [-c comment] [-g gamma] [file]`: gAMA and `Comment` tEXt follow IHDR.
pub fn topng(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    const USAGE: &str = "usage: topng [-c 'comment'] [-g 'gamma'] [file]";
    let (flags, files) = flags_with_values(args, "cg", "t", USAGE)?;
    let (image, _) = read_plan9(files.first(), stdin)?;
    let mut png = codec::encode(&image, Format::Png);
    let mut extra = Vec::new();
    for (f, v) in flags {
        match f {
            'g' => {
                let gamma: f64 = v.parse().ok().filter(|g| *g != 0.0).ok_or(USAGE)?;
                extra.extend(png_chunk(b"gAMA", &((gamma * 100000.0) as u32).to_be_bytes()));
            }
            'c' => {
                let mut text = b"Comment\0".to_vec();
                text.extend_from_slice(v.as_bytes());
                extra.extend(png_chunk(b"tEXt", &text));
            }
            _ => {}
        }
    }
    let ihdr_end = 8 + 8 + 13 + 4;
    png.splice(ihdr_end..ihdr_end, extra);
    stdout.write_all(&png).map_err(|e| e.to_string())
}

/// `toppm [-c comment] [file]`: Harvey's ASCII P3 (P2 for grey images).
pub fn toppm(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    const USAGE: &str = "usage: toppm [-c 'comment'] [file]";
    let (flags, files) = flags_with_values(args, "c", "", USAGE)?;
    if files.len() > 1 {
        return Err(USAGE.into());
    }
    let mut comment = flags.into_iter().find(|(f, _)| *f == 'c').map(|(_, v)| v);
    if comment.as_ref().is_some_and(|c| c.contains('\n')) {
        return Err("ppm: comment cannot contain newlines".into());
    }
    if comment.is_none()
        && let Some(f) = files.first()
    {
        comment = Some(format!("Converted by Plan 9 from {f}"));
    }
    let (image, _) = read_plan9(files.first(), stdin)?;
    let grey = image.pixels.iter().all(|p| p.r == p.g && p.g == p.b);
    stdout.write_all(&ppm_text(&image, grey, comment.as_deref())).map_err(|e| e.to_string())
}

/// `writeppm0`: magic, `# comment`, size, maxval, then samples wrapped
/// before column 70.
pub fn ppm_text(image: &Image, grey: bool, comment: Option<&str>) -> Vec<u8> {
    let mut s = String::from(if grey { "P2\n" } else { "P3\n" });
    if let Some(c) = comment.filter(|c| !c.is_empty()) {
        s.push_str(&format!("# {c}\n"));
    }
    s.push_str(&format!("{} {}\n255\n", image.width, image.height));
    let (limit, mut col) = (if grey { 70 - 5 } else { 70 - 13 }, 0);
    for p in &image.pixels {
        let item = if grey { format!("{} ", p.r) } else { format!("{} {} {}", p.r, p.g, p.b) };
        col += item.len();
        s.push_str(&item);
        if col >= limit {
            s.push('\n');
            col = 0;
        } else {
            s.push(' ');
            col += 1;
        }
    }
    s.push('\n');
    s.into_bytes()
}

/// `togif [-l loopcount] [-c comment] [-d ms] [-t index] [file ... [-d ms] file ...]`.
pub fn togif(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    use image::codecs::gif::{GifEncoder, Repeat};
    const USAGE: &str = "usage: togif [-l loopcount] [-c 'comment'] [-d Δt (ms)] [-t transparency-index] [file ... [-d Δt] file ...]";
    let (flags, rest) = flags_with_values(args, "lcdt", "", USAGE)?;
    let mut dt: Option<u32> = None;
    let mut loop_count: Option<i32> = None;
    for (f, v) in &flags {
        match f {
            'l' => loop_count = Some(v.parse().map_err(|_| USAGE)?),
            'd' => dt = Some(v.parse().map_err(|_| USAGE)?),
            't' => {
                let t: u32 = v.parse().map_err(|_| USAGE)?;
                if t > 255 {
                    return Err(USAGE.into());
                }
            }
            _ => {}
        }
    }
    let mut frames = Vec::new();
    if rest.is_empty() {
        frames.push((read_plan9(None, stdin)?.0, dt));
    } else {
        let mut i = 0;
        while i < rest.len() {
            if let Some(v) = rest[i].strip_prefix("-d") {
                let v = if v.is_empty() {
                    i += 1;
                    rest.get(i).ok_or(USAGE)?.as_str()
                } else {
                    v
                };
                dt = Some(v.parse().map_err(|_| USAGE)?);
                if i + 1 == rest.len() {
                    return Err(USAGE.into());
                }
            } else {
                frames.push((read_plan9(Some(&rest[i]), stdin)?.0, dt));
            }
            i += 1;
        }
    }
    let repeat = match loop_count.unwrap_or(if frames.len() == 1 { -1 } else { 0 }) {
        n if n < 0 => None,
        0 => Some(Repeat::Infinite),
        n => Some(Repeat::Finite(n as u16)),
    };
    let mut out = Vec::new();
    {
        let mut enc = GifEncoder::new(&mut out);
        if let Some(repeat) = repeat {
            enc.set_repeat(repeat).map_err(|e| e.to_string())?;
        }
        for (image, dt) in frames {
            let delay = image::Delay::from_numer_denom_ms(dt.unwrap_or(0), 1);
            let frame = image::Frame::from_parts(image.to_rgba_image(), 0, 0, delay);
            enc.encode_frame(frame).map_err(|e| e.to_string())?;
        }
    }
    stdout.write_all(&out).map_err(|e| e.to_string())
}

/// `toico [file ...]`: one icon per Plan 9 image.
pub fn toico(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    use image::codecs::ico::{IcoEncoder, IcoFrame};
    let mut images = Vec::new();
    if args.is_empty() {
        images.push(read_plan9(None, stdin)?.0);
    }
    for f in args {
        images.push(read_plan9(Some(f), stdin)?.0);
    }
    let frames = images
        .iter()
        .map(|i| {
            IcoFrame::as_png(&i.wire_rgba(), i.width, i.height, image::ExtendedColorType::Rgba8)
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    IcoEncoder::new(&mut out).encode_images(&frames).map_err(|e| e.to_string())?;
    stdout.write_all(&out).map_err(|e| e.to_string())
}
