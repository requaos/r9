//! The oracle against Harvey's own C, not against `memgeom`: `harvey_h8/`
//! holds 224 wire-level cases from the H8 review's oracle (Harvey devdraw.c
//! `drawmesg`, libmemdraw with its real draw.c and libc qsort compiled for
//! the host; `.planning/desktop-milestone/h8-oracle/`) and their LANEFIX
//! results (draw.c with exact MUL in both word lanes, which H6 implements).
//! Every L p P e E arc s x l i case that dumps an r8g8b8a8 or k2 image other
//! than the screen is in, one in six plus every font case.  Each case must
//! give Harvey's OK/ERR per message and Harvey's pixels byte for byte.

use std::collections::BTreeMap;

use r9term_draw::devdraw_srv::DevDrawServer;

const CASES: &str = include_str!("harvey_h8/cases.txt");
const WANT: &str = include_str!("harvey_h8/lanefix.txt");
const RGBA32: u32 = 0x0818_2848;
const GREY2: u32 = 0x32;

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &x in b {
        h ^= u64::from(x);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

struct Case {
    name: String,
    /// (the case's own message rather than the shared prelude's, bytes)
    msgs: Vec<(bool, Vec<u8>)>,
    dumps: Vec<u32>,
}

fn cases() -> Vec<Case> {
    let mut pre: BTreeMap<String, Vec<Vec<u8>>> = BTreeMap::new();
    let (mut cur_pre, mut cur): (Option<String>, Option<Case>) = (None, None);
    let mut out = Vec::new();
    for line in CASES.lines() {
        if let Some(n) = line.strip_prefix("pre ") {
            cur_pre = Some(n.into());
            pre.insert(n.into(), Vec::new());
        } else if line == "endpre" {
            cur_pre = None;
        } else if let (Some(p), Some(h)) = (&cur_pre, line.strip_prefix("m ")) {
            pre.get_mut(p).unwrap().push(unhex(h));
        } else if let Some(rest) = line.strip_prefix("case ") {
            let name = rest.split(' ').next().unwrap().into();
            cur = Some(Case { name, msgs: Vec::new(), dumps: Vec::new() });
        } else if let Some(c) = cur.as_mut() {
            if let Some(n) = line.strip_prefix("use ") {
                c.msgs.extend(pre[n].iter().cloned().map(|m| (false, m)));
            } else if let Some(h) = line.strip_prefix("m ") {
                c.msgs.push((true, unhex(h)));
            } else if let Some(d) = line.strip_prefix("dump ") {
                c.dumps.push(d.parse().unwrap());
            } else if line == "end" {
                out.push(cur.take().unwrap());
            }
        }
    }
    out
}

/// case -> (OK per message, image id -> fnv of its memunload bytes)
fn wants() -> BTreeMap<String, (Vec<bool>, BTreeMap<u32, u64>)> {
    let mut out: BTreeMap<String, (Vec<bool>, BTreeMap<u32, u64>)> = BTreeMap::new();
    let mut name = String::new();
    for line in WANT.lines() {
        if let Some(n) = line.strip_prefix("case ") {
            name = n.into();
            out.insert(name.clone(), Default::default());
        } else if let Some(r) = line.strip_prefix("r ") {
            out.get_mut(&name).unwrap().0.push(r.starts_with("OK"));
        } else if let Some(rest) = line.strip_prefix("img ") {
            // id chan r a b c d clipr a b c d repl x n N fnv H
            let w: Vec<&str> = rest.split(' ').collect();
            if w[1] != "none" {
                let h = u64::from_str_radix(w[17], 16).unwrap();
                out.get_mut(&name).unwrap().1.insert(w[0].parse().unwrap(), h);
            }
        }
    }
    out
}

/// The oracle's straight R,G,B,A pixels as Plan 9 memory bytes.
fn memunload(chan: u32, width: usize, px: &[u8]) -> Option<Vec<u8>> {
    match chan {
        RGBA32 => Some(px.chunks(4).flat_map(|p| [p[3], p[2], p[1], p[0]]).collect()),
        GREY2 => {
            let bpl = (width * 2).div_ceil(8);
            let mut out = vec![0u8; bpl * (px.len() / 4) / width];
            for (i, p) in px.chunks(4).enumerate() {
                out[(i / width) * bpl + (i % width) / 4] |=
                    (p[0] >> 6) << (6 - 2 * ((i % width) % 4));
            }
            Some(out)
        }
        _ => None,
    }
}

#[test]
fn primitives_and_font_cache_match_harvey_c() {
    let wants = wants();
    let all = cases();
    assert_eq!(all.len(), 224);
    let mut bad = Vec::new();
    for case in &all {
        let (results, imgs) = &wants[&case.name];
        let mut s = DevDrawServer::new();
        let mut why = Vec::new();
        for (k, (own, m)) in case.msgs.iter().enumerate() {
            // The prelude ends `O S` + `d` into image 0, which the oracle
            // lacks; that `d` fails before drawclientop, so both are skipped
            // rather than leave S pending for the case's own message.
            if !own && (m[0] == b'O' || (m[0] == b'd' && m[1..5] == [0; 4])) {
                continue;
            }
            let got = s.apply(m);
            if *own && results.get(k).is_some_and(|&ok| ok != got.is_ok()) {
                why.push(format!(
                    "msg {k} ('{}') harvey ok={} oracle {got:?}",
                    m[0] as char, results[k]
                ));
            }
        }
        for d in &case.dumps {
            let (Some(&h), Some(img)) = (imgs.get(d), s.image(*d)) else { continue };
            let raw = memunload(img.chan, img.rect.dx() as usize, &img.pixels).expect("chan");
            if fnv(&raw) != h {
                why.push(format!("img {d} pixels differ"));
            }
        }
        if !why.is_empty() {
            bad.push(format!("{}: {}", case.name, why.join("; ")));
        }
    }
    assert!(bad.is_empty(), "{} of {} differ:\n{}", bad.len(), all.len(), bad.join("\n"));
}
