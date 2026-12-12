//! The `httpd` helpers: imagemaps, manual pages, directory listings,
//! WebSocket framing and the form-saving tools.

use std::io::{Read, Write};
use std::path::Path;

use crate::cli::Args;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapRegion {
    Rect { url: String, x1: i32, y1: i32, x2: i32, y2: i32 },
    Circle { url: String, x: i32, y: i32, r: i32 },
    Poly { url: String, points: Vec<(i32, i32)> },
    Point { url: String, x: i32, y: i32 },
    Default(String),
}

fn nums(s: &str) -> Vec<i32> {
    s.split(',').filter_map(|n| n.trim().parse().ok()).collect()
}

/// Parse an NCSA imagemap.
pub fn parse_imagemap(text: &str) -> Vec<MapRegion> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(kind) = fields.first().map(|s| s.to_ascii_lowercase()) else { continue };
        let n: Vec<i32> = fields.iter().skip(2).flat_map(|f| nums(f)).collect();
        match kind.as_str() {
            "rect" if fields.len() >= 3 && n.len() >= 4 => {
                out.push(MapRegion::Rect { url: fields[1].into(), x1: n[0], y1: n[1], x2: n[2], y2: n[3] });
            }
            "circle" if fields.len() >= 3 && n.len() >= 3 => {
                out.push(MapRegion::Circle { url: fields[1].into(), x: n[0], y: n[1], r: n[2] });
            }
            "poly" if fields.len() >= 3 && n.len() >= 6 => {
                let points = n.chunks_exact(2).map(|p| (p[0], p[1])).collect();
                out.push(MapRegion::Poly { url: fields[1].into(), points });
            }
            "point" if fields.len() >= 3 && n.len() >= 2 => {
                out.push(MapRegion::Point { url: fields[1].into(), x: n[0], y: n[1] });
            }
            "default" if fields.len() >= 2 => out.push(MapRegion::Default(fields[1].into())),
            _ => {}
        }
    }
    out
}

pub fn imagemap_lookup(regions: &[MapRegion], x: i32, y: i32) -> Option<String> {
    let mut default = None;
    for r in regions {
        match r {
            MapRegion::Rect { url, x1, y1, x2, y2 } => {
                let (lo_x, hi_x) = ((*x1).min(*x2), (*x1).max(*x2));
                let (lo_y, hi_y) = ((*y1).min(*y2), (*y1).max(*y2));
                if (lo_x..=hi_x).contains(&x) && (lo_y..=hi_y).contains(&y) {
                    return Some(url.clone());
                }
            }
            MapRegion::Circle { url, x: cx, y: cy, r } => {
                let dx = x - cx;
                let dy = y - cy;
                if dx * dx + dy * dy <= r * r {
                    return Some(url.clone());
                }
            }
            MapRegion::Poly { url, points } if points.len() >= 3 => {
                if point_in_poly(x, y, points) {
                    return Some(url.clone());
                }
            }
            MapRegion::Point { url, x: px, y: py } => {
                if (x - px).abs() <= 2 && (y - py).abs() <= 2 {
                    return Some(url.clone());
                }
            }
            MapRegion::Default(url) => default = Some(url.clone()),
            _ => {}
        }
    }
    default
}

fn point_in_poly(x: i32, y: i32, pts: &[(i32, i32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// `imagemap [-f map] -x x -y y`: resolve a point.
pub fn cmd_imagemap(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "fxy") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "imagemap: {e}");
            return 2;
        }
    };
    let Some(path) = a.value('f') else {
        let _ = writeln!(stderr, "usage: imagemap [-f map] -x x -y y");
        return 2;
    };
    let x = a.value('x').and_then(|v| v.parse().ok()).unwrap_or(0);
    let y = a.value('y').and_then(|v| v.parse().ok()).unwrap_or(0);
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(stderr, "imagemap: {path}: {e}");
            return 1;
        }
    };
    match imagemap_lookup(&parse_imagemap(&text), x, y) {
        Some(url) => {
            let _ = writeln!(stdout, "{url}");
            0
        }
        None => 1,
    }
}

/// Render the subset of `man(1)`'s roff that manual pages use as HTML.
pub fn man2html(text: &str, title: &str) -> String {
    let mut out = format!(
        "<!doctype html><html><head><title>{}</title></head><body><pre>",
        crate::web::http::html_escape(title)
    );
    let mut in_paragraph = false;
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(head) = line.strip_prefix(".SH ") {
            if in_paragraph {
                out.push_str("</p>\n");
                in_paragraph = false;
            }
            out.push_str(&format!("\n<h2>{}</h2>\n", crate::web::http::html_escape(head)));
        } else if let Some(head) = line.strip_prefix(".TH ") {
            let name = head.split_whitespace().next().unwrap_or(title);
            out = format!(
                "<!doctype html><html><head><title>{}</title></head><body><pre>",
                crate::web::http::html_escape(name)
            );
        } else if let Some(rest) = line.strip_prefix(".B ") {
            out.push_str(&format!("<b>{}</b>\n", crate::web::http::html_escape(rest)));
        } else if let Some(rest) = line.strip_prefix(".I ") {
            out.push_str(&format!("<i>{}</i>\n", crate::web::http::html_escape(rest)));
        } else if line == ".PP" || line == ".LP" || line == ".P" {
            if in_paragraph {
                out.push_str("</p>\n");
            }
            out.push_str("<p>");
            in_paragraph = true;
        } else {
            out.push_str(&render_inline(line));
            out.push('\n');
        }
    }
    if in_paragraph {
        out.push_str("</p>\n");
    }
    out.push_str("</pre></body></html>\n");
    out
}

fn render_inline(line: &str) -> String {
    let mut out = String::new();
    let mut bold = false;
    let mut italic = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('f') => match chars.next() {
                    Some('B') | Some('3') => {
                        out.push_str(if bold { "</b>" } else { "<b>" });
                        bold = !bold;
                    }
                    Some('I') | Some('2') => {
                        out.push_str(if italic { "</i>" } else { "<i>" });
                        italic = !italic;
                    }
                    Some('R') | Some('P') | Some('1') => {
                        if bold {
                            out.push_str("</b>");
                            bold = false;
                        }
                        if italic {
                            out.push_str("</i>");
                            italic = false;
                        }
                    }
                    Some(other) => out.push(other),
                    None => out.push('\\'),
                },
                Some('-') => out.push_str("&minus;"),
                Some('e') => out.push('\\'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else if c == '<' {
            out.push_str("&lt;");
        } else if c == '>' {
            out.push_str("&gt;");
        } else if c == '&' {
            out.push_str("&amp;");
        } else {
            out.push(c);
        }
    }
    if bold {
        out.push_str("</b>");
    }
    if italic {
        out.push_str("</i>");
    }
    out
}

/// `man2html [-t title] [file]`: manual page to HTML.
pub fn cmd_man2html(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "t") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "man2html: {e}");
            return 2;
        }
    };
    let title = a.value('t').unwrap_or("manual");
    let text = match a.operand(0) {
        Some(path) => match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                let _ = writeln!(stderr, "man2html: {path}: {e}");
                return 1;
            }
        },
        None => {
            let mut t = String::new();
            let _ = stdin.read_to_string(&mut t);
            t
        }
    };
    let _ = stdout.write_all(man2html(&text, title).as_bytes());
    0
}

/// `webls [-p prefix] dir`: an HTML listing, as httpd's index.
pub fn cmd_webls(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "p") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "webls: {e}");
            return 2;
        }
    };
    let dir = a.operand(0).unwrap_or(".");
    let path = Path::new(dir);
    let mut entries: Vec<_> = match std::fs::read_dir(path) {
        Ok(r) => r.flatten().collect(),
        Err(e) => {
            let _ = writeln!(stderr, "webls: {dir}: {e}");
            return 1;
        }
    };
    entries.sort_by_key(|e| e.file_name());
    let _ = writeln!(stdout, "<!doctype html><html><body><ul>");
    for e in entries {
        let name = e.file_name().to_string_lossy().into_owned();
        let slash = if e.path().is_dir() { "/" } else { "" };
        let _ = writeln!(
            stdout,
            "<li><a href=\"{}{}\">{}{}</a></li>",
            crate::web::http::html_escape(&name),
            slash,
            crate::web::http::html_escape(&name),
            slash
        );
    }
    let _ = writeln!(stdout, "</ul></body></html>");
    0
}

// RFC 6455 framing stays local: tungstenite's non-optional `rand` pulls
// `getrandom`'s OS backend, which has no libstd_r9 target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opcode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl Opcode {
    fn from_u8(v: u8) -> Option<Opcode> {
        Some(match v {
            0 => Opcode::Continuation,
            1 => Opcode::Text,
            2 => Opcode::Binary,
            8 => Opcode::Close,
            9 => Opcode::Ping,
            10 => Opcode::Pong,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame {
    pub fin: bool,
    pub opcode: Opcode,
    pub payload: Vec<u8>,
}

impl WsFrame {
    pub fn text(text: &str) -> WsFrame {
        WsFrame { fin: true, opcode: Opcode::Text, payload: text.as_bytes().to_vec() }
    }

    pub fn close(code: u16) -> WsFrame {
        WsFrame { fin: true, opcode: Opcode::Close, payload: code.to_be_bytes().to_vec() }
    }

    pub fn encode(&self, mask: bool, mask_key: [u8; 4]) -> Vec<u8> {
        let mut out = vec![(self.fin as u8) << 7 | self.opcode as u8];
        let len = self.payload.len();
        let mask_bit = if mask { 0x80 } else { 0 };
        if len < 126 {
            out.push(mask_bit | len as u8);
        } else if len <= u16::MAX as usize {
            out.push(mask_bit | 126);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            out.push(mask_bit | 127);
            out.extend_from_slice(&(len as u64).to_be_bytes());
        }
        let mut payload = self.payload.clone();
        if mask {
            out.extend_from_slice(&mask_key);
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask_key[i % 4];
            }
        }
        out.extend_from_slice(&payload);
        out
    }

    pub fn decode(buf: &[u8]) -> Option<(WsFrame, usize)> {
        if buf.len() < 2 {
            return None;
        }
        let fin = buf[0] & 0x80 != 0;
        let opcode = Opcode::from_u8(buf[0] & 0x0f)?;
        let masked = buf[1] & 0x80 != 0;
        let mut len = (buf[1] & 0x7f) as usize;
        let mut p = 2;
        if len == 126 {
            len = u16::from_be_bytes(buf.get(p..p + 2)?.try_into().ok()?) as usize;
            p += 2;
        } else if len == 127 {
            len = u64::from_be_bytes(buf.get(p..p + 8)?.try_into().ok()?) as usize;
            p += 8;
        }
        let key = if masked {
            let k: [u8; 4] = buf.get(p..p + 4)?.try_into().ok()?;
            p += 4;
            Some(k)
        } else {
            None
        };
        let mut payload = buf.get(p..p + len)?.to_vec();
        if let Some(k) = key {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= k[i % 4];
            }
        }
        Some((WsFrame { fin, opcode, payload }, p + len))
    }
}

/// RFC 6455's `Sec-WebSocket-Accept` for a client key.
pub fn accept_key(key: &str) -> String {
    let mut data = key.trim().as_bytes().to_vec();
    data.extend_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    base64(&sha1(&data))
}

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let temp = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for i in 0..5 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { ALPHABET[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { ALPHABET[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// `websocket -k key`: print the accept value for a handshake.
pub fn cmd_websocket(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "k") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "websocket: {e}");
            return 2;
        }
    };
    let Some(key) = a.value('k').or_else(|| a.operand(0)) else {
        let _ = writeln!(stderr, "usage: websocket -k key");
        return 2;
    };
    let _ = writeln!(stdout, "{}", accept_key(key));
    0
}

/// Parse `application/x-www-form-urlencoded` into pairs.
pub fn parse_form(body: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(body);
    text.split('&')
        .filter_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            Some((url_decode(k), url_decode(v)))
        })
        .collect()
}

pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `save [-d dir]`: write each form field to `dir/name`.
pub fn cmd_save(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "d") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "save: {e}");
            return 2;
        }
    };
    let dir = a.value('d').unwrap_or(".");
    let mut body = Vec::new();
    let _ = stdin.read_to_end(&mut body);
    if body.is_empty()
        && let Some(path) = a.operand(0)
            && let Ok(b) = std::fs::read(path) {
                body = b;
            }
    for (k, v) in parse_form(&body) {
        if k.contains('/') || k.contains("..") {
            continue;
        }
        let path = Path::new(dir).join(&k);
        if std::fs::write(&path, v.as_bytes()).is_err() {
            let _ = writeln!(stderr, "save: {path:?}");
            return 1;
        }
    }
    let _ = writeln!(stdout, "saved");
    0
}

/// `wikipost [-d dir]`: append a form's `text` to its `page`.
pub fn cmd_wikipost(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "d") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "wikipost: {e}");
            return 2;
        }
    };
    let dir = a.value('d').unwrap_or(".");
    let mut body = Vec::new();
    let _ = stdin.read_to_end(&mut body);
    let form = parse_form(&body);
    let page = form.iter().find(|(k, _)| k == "page").map(|(_, v)| v.clone()).unwrap_or_else(|| "index".into());
    let text = form.iter().find(|(k, _)| k == "text").map(|(_, v)| v.clone()).unwrap_or_default();
    if page.contains('/') || page.contains("..") {
        let _ = writeln!(stderr, "wikipost: bad page name");
        return 1;
    }
    let path = Path::new(dir).join(format!("{page}.html"));
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let updated = format!("{old}\n<p>{}</p>\n", crate::web::http::html_escape(&text));
    if let Err(e) = std::fs::write(&path, updated) {
        let _ = writeln!(stderr, "wikipost: {path:?}: {e}");
        return 1;
    }
    let _ = writeln!(stdout, "{page}");
    0
}

fn history_path(args: &Args) -> Option<String> {
    args.value('f').map(str::to_string).or_else(|| {
        std::env::var("home").or_else(|_| std::env::var("HOME")).ok().map(|h| format!("{h}/lib/web/history"))
    })
}

/// `netlib_history [-f file] [url...]`: print or append history entries.
pub fn cmd_netlib_history(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "netlib_history: {e}");
            return 2;
        }
    };
    let Some(path) = history_path(&a) else {
        let _ = writeln!(stderr, "netlib_history: no history file");
        return 1;
    };
    if a.operands.is_empty() {
        match std::fs::read_to_string(&path) {
            Ok(t) => {
                let _ = stdout.write_all(t.as_bytes());
                0
            }
            Err(e) => {
                let _ = writeln!(stderr, "netlib_history: {path}: {e}");
                1
            }
        }
    } else {
        let mut text = std::fs::read_to_string(&path).unwrap_or_default();
        for url in &a.operands {
            text.push_str(url);
            text.push('\n');
        }
        match std::fs::write(&path, text) {
            Ok(()) => 0,
            Err(e) => {
                let _ = writeln!(stderr, "netlib_history: {path}: {e}");
                1
            }
        }
    }
}

/// `netlib_find [-f file] pattern`: matching history entries, newest first.
pub fn cmd_netlib_find(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "netlib_find: {e}");
            return 2;
        }
    };
    let Some(pattern) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: netlib_find [-f file] pattern");
        return 2;
    };
    let Some(path) = history_path(&a) else {
        return 1;
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return 1;
    };
    let needle = pattern.to_ascii_lowercase();
    let mut found = 0;
    for line in text.lines().rev() {
        if line.to_ascii_lowercase().contains(&needle) {
            let _ = writeln!(stdout, "{line}");
            found += 1;
        }
    }
    if found == 0 {
        let _ = writeln!(stderr, "netlib_find: no match");
        1
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_maps_resolve() {
        let map = "default /home\nrect /a 0,0 10,10\ncircle /b 50,50 5\npoly /c 0,20 10,20 5,30\n";
        let r = parse_imagemap(map);
        assert_eq!(imagemap_lookup(&r, 5, 5).unwrap(), "/a");
        assert_eq!(imagemap_lookup(&r, 50, 52).unwrap(), "/b");
        assert_eq!(imagemap_lookup(&r, 5, 25).unwrap(), "/c");
        assert_eq!(imagemap_lookup(&r, 100, 100).unwrap(), "/home");
    }

    #[test]
    fn man_pages_render() {
        let html = man2html(".TH LS 1\n.SH NAME\nls \\- list files\n.SH OPTIONS\n.B -l\nlong\n", "ls");
        assert!(html.contains("<h2>NAME</h2>"));
        assert!(html.contains("<b>-l</b>"));
        assert!(html.contains("&minus; list"));
    }

    #[test]
    fn websocket_accept_matches_rfc6455() {
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn websocket_frames_mask_and_parse() {
        let f = WsFrame::text("hello");
        let wire = f.encode(true, [1, 2, 3, 4]);
        assert_eq!(WsFrame::decode(&wire).unwrap(), (f, wire.len()));
        let big = WsFrame { fin: true, opcode: Opcode::Binary, payload: vec![7; 70000] };
        let wire = big.encode(false, [0; 4]);
        assert_eq!(WsFrame::decode(&wire).unwrap().0, big);
    }

    #[test]
    fn forms_decode_and_save() {
        let form = parse_form(b"page=Home&text=hello+world%21");
        assert_eq!(form[0], ("page".into(), "Home".into()));
        assert_eq!(form[1], ("text".into(), "hello world!".into()));
    }
}
