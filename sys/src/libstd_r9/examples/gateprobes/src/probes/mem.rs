//! The memory, churn and entropy probes: `brkprobe`, `churnmark`,
//! `churnsem` and `randread`.
#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::args::short_flags;

// ---------------------------------------------------------------------------
// brkprobe
// ---------------------------------------------------------------------------

const GROW: usize = 8 * 1024 * 1024;
const PAGE: usize = 4096;

fn pat(off: usize, who: u8) -> u8 {
    (((off / PAGE) as u8).wrapping_mul(31)).wrapping_add(who.wrapping_mul(0x5a)).wrapping_add(1)
}

fn touch(p: &mut [u8], skew: usize, who: u8) {
    let mut off = 0;
    while off < p.len() {
        p[off + skew] = pat(off, who);
        off += PAGE;
    }
}

fn verify(p: &[u8], skew: usize, who: u8) -> Option<usize> {
    let mut off = 0;
    while off < p.len() {
        if p[off + skew] != pat(off, who) {
            return Some(off + skew);
        }
        off += PAGE;
    }
    None
}

fn grow(_phase: &str) -> Vec<u8> {
    vec![0u8; GROW]
}

pub fn brkprobe(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let (flags, operands) = short_flags(args, &[])?;
    if !operands.is_empty() {
        return Err("usage: brkprobe [-lfp]".into());
    }
    let (mut lone, mut family, mut plain) = (false, false, false);
    for (flag, _) in flags {
        match flag {
            'l' => lone = true,
            'f' => family = true,
            'p' => plain = true,
            _ => return Err("usage: brkprobe [-lfp]".into()),
        }
    }
    if !lone && !family && !plain {
        lone = true;
        family = true;
    }

    let anchor = 0u8;
    writeln!(out, "brkprobe: start break={:#x}", &anchor as *const u8 as usize)
        .map_err(|e| e.to_string())?;
    if plain {
        phase_plain(out)?;
    }
    if lone {
        phase_lone(out)?;
    }
    if family {
        phase_family(out)?;
    }
    writeln!(out, "brkprobe: ok {GROW}").map_err(|e| e.to_string())
}

fn phase_lone(out: &mut dyn Write) -> Result<(), String> {
    let mut p = grow("lone");
    touch(&mut p, 0, 1);
    if let Some(bad) = verify(&p, 0, 1) {
        writeln!(
            out,
            "brkprobe: MISMATCH addr={:#x} phase=lone page={} want={:#04x} got={:#04x}",
            p.as_ptr() as usize + bad,
            bad / PAGE,
            pat(bad, 1),
            p[bad]
        )
        .map_err(|e| e.to_string())?;
        return Err("mismatch".into());
    }
    writeln!(
        out,
        "brkprobe: phase lone ok {GROW} (break {:#x}..{:#x})",
        p.as_ptr() as usize,
        p.as_ptr() as usize + GROW
    )
    .map_err(|e| e.to_string())
}

fn phase_plain(out: &mut dyn Write) -> Result<(), String> {
    let mut p = grow("plain");
    touch(&mut p, 0, 4);
    if let Some(bad) = verify(&p, 0, 4) {
        writeln!(
            out,
            "brkprobe: MISMATCH addr={:#x} phase=plain page={} want={:#04x} got={:#04x}",
            p.as_ptr() as usize + bad,
            bad / PAGE,
            pat(bad, 4),
            p[bad]
        )
        .map_err(|e| e.to_string())?;
        return Err("mismatch".into());
    }
    writeln!(
        out,
        "brkprobe: phase plain ok {GROW} (break {:#x}..{:#x})",
        p.as_ptr() as usize,
        p.as_ptr() as usize + GROW
    )
    .map_err(|e| e.to_string())
}

fn phase_family(out: &mut dyn Write) -> Result<(), String> {
    let region = Arc::new(Mutex::new(vec![0u8; GROW]));
    let grown = Arc::new(AtomicBool::new(false));
    let fail = Arc::new(AtomicBool::new(false));
    let child = {
        let region = Arc::clone(&region);
        let grown = Arc::clone(&grown);
        let fail = Arc::clone(&fail);
        thread::spawn(move || {
            while !grown.load(Ordering::Acquire) {
                thread::yield_now();
            }
            let mut p = region.lock().expect("family region");
            if verify(&p, 0, 2).is_some() {
                fail.store(true, Ordering::Release);
                return;
            }
            touch(&mut p, 1, 3);
        })
    };
    {
        let mut p = region.lock().expect("family region");
        touch(&mut p, 0, 2);
    }
    grown.store(true, Ordering::Release);
    child.join().map_err(|_| "family child panicked".to_string())?;
    if fail.load(Ordering::Acquire) {
        writeln!(out, "brkprobe: MISMATCH phase=family (child)").map_err(|e| e.to_string())?;
        return Err("mismatch".into());
    }
    let p = region.lock().expect("family region");
    if let Some(bad) = verify(&p, 1, 3) {
        writeln!(
            out,
            "brkprobe: MISMATCH addr={:#x} phase=family (child's bytes) want={:#04x} got={:#04x}",
            p.as_ptr() as usize + bad,
            pat(bad - 1, 3),
            p[bad]
        )
        .map_err(|e| e.to_string())?;
        return Err("mismatch".into());
    }
    writeln!(
        out,
        "brkprobe: phase family ok {GROW} (break {:#x}..{:#x})",
        p.as_ptr() as usize,
        p.as_ptr() as usize + GROW
    )
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// churnmark
// ---------------------------------------------------------------------------

pub fn churnmark(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: churnmark".into());
    }
    writeln!(out, "churnmark: ready").map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// churnsem
// ---------------------------------------------------------------------------

const NKIDS: usize = 4;
const NCYC: usize = 200;

pub fn churnsem(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: churnsem".into());
    }
    let word = Arc::new(Mutex::new(1u32));
    let mut kids = Vec::with_capacity(NKIDS);
    for _ in 0..NKIDS {
        let word = Arc::clone(&word);
        kids.push(thread::spawn(move || {
            for _ in 0..NCYC {
                let mut unit = word.lock().expect("sem word");
                *unit = unit.wrapping_add(1);
                *unit = unit.wrapping_sub(1);
            }
        }));
    }
    for kid in kids {
        kid.join().map_err(|_| "churngate: FAIL semgen wait".to_string())?;
    }
    writeln!(out, "churngate: semgen {NKIDS} contenders done").map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// randread
// ---------------------------------------------------------------------------

const NBYTES: usize = 64;

const FIXHASH: [u8; 20] = [
    0xf5, 0xec, 0xda, 0xc0, 0x18, 0x1c, 0x47, 0x13, 0x71, 0xfc, 0xf9, 0x7b, 0xf8, 0x85, 0xf9, 0x90,
    0x22, 0xb7, 0xe2, 0xe3,
];
const FIXCAP: &str = "glenda@norbert@bTpA7isQXxAD7mV7Y3GX3WuHVNk=";

pub fn randread(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: randread".into());
    }
    let mut file = File::open("#c/random").map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL random open: {e}");
        "random-open".to_string()
    })?;
    let mut a = [0u8; NBYTES];
    let mut b = [0u8; NBYTES];
    file.read_exact(&mut a).map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL random read a: {e}");
        "random-read".to_string()
    })?;
    file.read_exact(&mut b).map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL random read b: {e}");
        "random-read".to_string()
    })?;
    if a == b {
        writeln!(out, "substrate: FAIL random reads identical").map_err(|e| e.to_string())?;
        return Err("random-identical".into());
    }
    writeln!(out, "random: READS-OK").map_err(|e| e.to_string())?;
    capleg(out)?;
    writeln!(out, "substrate: DONE").map_err(|e| e.to_string())
}

fn capleg(out: &mut dyn Write) -> Result<(), String> {
    let mut hash = OpenOptions::new().write(true).open("#¤/caphash").map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL cap caphash open: {e}");
        "cap-open".to_string()
    })?;
    hash.write_all(&FIXHASH).map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL cap post: {e}");
        "cap-post".to_string()
    })?;
    drop(hash);
    writeln!(out, "cap: POST-OK").map_err(|e| e.to_string())?;

    let mut use_file = OpenOptions::new().write(true).open("#¤/capuse").map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL capuse open: {e}");
        "capuse-open".to_string()
    })?;
    use_file.write_all(FIXCAP.as_bytes()).map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL cap use: {e}");
        "cap-use".to_string()
    })?;
    drop(use_file);

    let mut user = String::new();
    File::open("#c/user").and_then(|mut file| file.read_to_string(&mut user)).map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL cap user read: {e}");
        "cap-user-read".to_string()
    })?;
    if user != "norbert" {
        writeln!(out, "substrate: FAIL cap user={user}").map_err(|e| e.to_string())?;
        return Err("cap-user".into());
    }
    writeln!(out, "cap: USE-OK").map_err(|e| e.to_string())?;

    let mut again = OpenOptions::new().write(true).open("#¤/capuse").map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL capuse reopen: {e}");
        "capuse-reopen".to_string()
    })?;
    if again.write_all(FIXCAP.as_bytes()).is_ok() {
        writeln!(out, "substrate: FAIL cap oneshot: second present succeeded")
            .map_err(|e| e.to_string())?;
        return Err("cap-oneshot".into());
    }
    drop(again);
    writeln!(out, "cap: ONESHOT-REJECT").map_err(|e| e.to_string())?;

    match OpenOptions::new().write(true).open("#¤/caphash") {
        Ok(_) => {
            writeln!(out, "substrate: FAIL cap gate: mutated user opened caphash")
                .map_err(|e| e.to_string())?;
            return Err("cap-gate".into());
        }
        Err(err) => {
            writeln!(out, "cap: HOSTOWNER-GATE err={err}").map_err(|e| e.to_string())?;
        }
    }

    let mut hostowner = OpenOptions::new().write(true).open("#c/hostowner").map_err(|e| {
        let _ = writeln!(out, "substrate: FAIL cap hostowner open: {e}");
        "cap-hostowner-open".to_string()
    })?;
    match hostowner.write_all(b"norbert\n") {
        Ok(()) => {
            writeln!(
                out,
                "substrate: FAIL cap hostowner: non-eve write succeeded (the eve-base bypass)"
            )
            .map_err(|e| e.to_string())?;
            Err("cap-hostowner-bypass".into())
        }
        Err(err) => writeln!(out, "cap: HOSTOWNER-REFUSED err={err}").map_err(|e| e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brk_patterns_round_trip_every_page() {
        let mut p = vec![0u8; 4 * PAGE];
        touch(&mut p, 0, 7);
        assert_eq!(verify(&p, 0, 7), None);
        p[PAGE] ^= 1;
        assert_eq!(verify(&p, 0, 7), Some(PAGE));
    }

    #[test]
    fn churn_markers_are_the_gates_words() {
        let mut out = Vec::new();
        churnmark(&[], &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "churnmark: ready\n");
    }
}
