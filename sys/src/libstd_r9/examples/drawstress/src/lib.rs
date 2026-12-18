//! `drawstress`: the load in DRAW-SLEEPLOCK-PROPOSAL.md's test plan.
//!
//! `drawstress draw` opens `/dev/draw/new` and loops one write of full-screen
//! `d` packets (alpha source, so each takes the compositing path) until its
//! time is up; `-w` draws on its rio window and flushes, otherwise on an
//! off-screen image the size of the screen. `drawstress fork` runs a program
//! (default `/bin/echo`) over and over, each run printing one line; with
//! `-u file` it keeps going until every such file exists (`-t` caps it), so
//! it covers the whole load however long the draw clients wait for DRAW.
//! Every progress line carries the epoch milliseconds, so the host can line
//! up the clients' writes and the forks from the serial log.

#![forbid(unsafe_code)]

use r9_draw::geom::{Rectangle, ZP};
use r9_draw::wire;

pub const USAGE: &str = "usage: drawstress draw [-w] [-t secs] [-b bytes] [-c rrggbbaa] [-n name] [-s ready peer]\n       drawstress fork [-t secs] [-p prog] [-u file]...";

/// devdraw's `MAX_IO_PIN`: the largest write it takes in one hold.
pub const MAX_WRITE: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawOpts {
    pub secs: u64,
    pub window: bool,
    pub bytes: usize,
    pub color: u32,
    pub name: String,
    pub sync: Option<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkOpts {
    pub secs: u64,
    pub prog: String,
    pub until: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Draw(DrawOpts),
    Fork(ForkOpts),
}

pub fn parse_args(args: &[String]) -> Result<Mode, String> {
    let (mode, rest) = args.split_first().ok_or(USAGE)?;
    let mut secs = 60;
    let mut window = false;
    let mut bytes = MAX_WRITE;
    let mut color = 0x4080_C080;
    let mut name = String::from("draw");
    let mut sync = None;
    let mut prog = String::from("/bin/echo");
    let mut until = Vec::new();
    let mut it = rest.iter();
    while let Some(flag) = it.next() {
        let mut value =
            || it.next().ok_or_else(|| format!("drawstress: {flag} wants a value\n{USAGE}"));
        match (mode.as_str(), flag.as_str()) {
            (_, "-t") => {
                secs = value()?.parse().map_err(|_| format!("drawstress: bad -t\n{USAGE}"))?
            }
            ("draw", "-w") => window = true,
            ("draw", "-b") => {
                bytes = value()?.parse().map_err(|_| format!("drawstress: bad -b\n{USAGE}"))?;
                if bytes == 0 || bytes > MAX_WRITE {
                    return Err(format!("drawstress: -b wants 1..={MAX_WRITE}"));
                }
            }
            ("draw", "-c") => {
                color = u32::from_str_radix(value()?, 16)
                    .map_err(|_| format!("drawstress: bad -c\n{USAGE}"))?
            }
            ("draw", "-n") => name = value()?.clone(),
            ("draw", "-s") => {
                let ready = value()?.clone();
                let peer = value()?.clone();
                if ready == peer || sync.is_some() {
                    return Err(USAGE.into());
                }
                sync = Some((ready, peer));
            }
            ("fork", "-p") => prog = value()?.clone(),
            ("fork", "-u") => until.push(value()?.clone()),
            _ => return Err(USAGE.into()),
        }
    }
    match mode.as_str() {
        "draw" => Ok(Mode::Draw(DrawOpts { secs, window, bytes, color, name, sync })),
        "fork" => Ok(Mode::Fork(ForkOpts { secs, prog, until })),
        _ => Err(USAGE.into()),
    }
}

/// As many whole `d` packets over `r` as fit in `bytes` (at least one).
pub fn draw_batch(dst: u32, src: u32, mask: u32, r: Rectangle, bytes: usize) -> Vec<u8> {
    let one = wire::encode_draw(dst, src, mask, r, ZP, ZP);
    one.repeat((bytes / one.len()).max(1))
}

/// The longest interval between successive marks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gaps {
    last: Option<u64>,
    pub max: u64,
}

impl Gaps {
    pub fn mark(&mut self, t: u64) {
        if let Some(last) = self.last {
            self.max = self.max.max(t.saturating_sub(last));
        }
        self.last = Some(t);
    }
}

pub fn epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn a_full_batch_is_whole_d_packets_under_the_pin_limit() {
        let r = Rectangle::from_coords(0, 0, 1024, 768);
        let batch = draw_batch(0, 11, 12, r, MAX_WRITE);
        assert_eq!(batch.len(), 5825 * 45);
        assert!(batch.len() <= MAX_WRITE);
        let one = wire::encode_draw(0, 11, 12, r, ZP, ZP);
        for packet in batch.chunks(45) {
            assert_eq!(packet, one.as_slice());
        }
        assert_eq!(one[0], b'd');
        assert_eq!(draw_batch(0, 1, 2, r, 10).len(), 45);
    }

    #[test]
    fn draw_and_fork_options_parse() {
        assert_eq!(
            parse_args(&args(&[
                "draw", "-w", "-t", "30", "-c", "c0804080", "-n", "win", "-s", "a", "b"
            ])),
            Ok(Mode::Draw(DrawOpts {
                secs: 30,
                window: true,
                bytes: MAX_WRITE,
                color: 0xC080_4080,
                name: "win".into(),
                sync: Some(("a".into(), "b".into())),
            }))
        );
        assert_eq!(
            parse_args(&args(&["fork", "-t", "5"])),
            Ok(Mode::Fork(ForkOpts { secs: 5, prog: "/bin/echo".into(), until: vec![] }))
        );
        assert_eq!(
            parse_args(&args(&["fork", "-t", "600", "-u", "/tmp/a", "-u", "/tmp/b"])),
            Ok(Mode::Fork(ForkOpts {
                secs: 600,
                prog: "/bin/echo".into(),
                until: vec!["/tmp/a".into(), "/tmp/b".into()]
            }))
        );
    }

    #[test]
    fn bad_options_are_refused() {
        for bad in [
            &["draw", "-b", "0"][..],
            &["draw", "-b", "262145"],
            &["draw", "-t"],
            &["fork", "-w"],
            &["draw", "-p", "x"],
            &["draw", "-u", "x"],
            &["draw", "-s", "a"],
            &["draw", "-s", "a", "a"],
            &["fork", "-u"],
            &["spin"],
            &[],
        ] {
            assert!(parse_args(&args(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn gaps_keep_the_longest_interval() {
        let mut g = Gaps::default();
        for t in [100, 150, 900, 950] {
            g.mark(t);
        }
        assert_eq!(g.max, 750);
    }
}
