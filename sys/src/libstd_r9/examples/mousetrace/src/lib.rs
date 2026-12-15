//! `mousetrace`: read a mouse device with a fixed irregular chunk schedule,
//! reassemble whole records and print one line per record:
//! `m|r x y buttons msec` (legacy 49-byte) or `... mods seq [reset]` (54-byte mousex).
//! Anomalies are `!` lines; `#` lines are the header and summary.

#![forbid(unsafe_code)]

use std::fmt::Write as _;
use std::io::{self, Read, Write};

use r9_draw::input::{
    MOUSE_PACKET_LEN, MOUSEX_RECORD_LEN, parse_mouse_packet, parse_mousex_record,
};

/// Read sizes, repeated: below, at, straddling and spanning record boundaries.
pub const SCHEDULE: &[usize] = &[1, 7, 48, 49, 50, 97, 13];

pub const USAGE: &str = "usage: mousetrace [-x] [-n records] [path]";

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Mode {
    /// `/dev/mouse`: 49-byte `m`/`r` records.
    Legacy,
    /// `/dev/draw/mousex`: 54-byte records with modifiers and sequence.
    Ext,
}

impl Mode {
    pub const fn record_len(self) -> usize {
        match self {
            Mode::Legacy => MOUSE_PACKET_LEN,
            Mode::Ext => MOUSEX_RECORD_LEN,
        }
    }

    pub const fn default_path(self) -> &'static str {
        match self {
            Mode::Legacy => "/dev/mouse",
            Mode::Ext => r9_draw::input::MOUSEX_PATH,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Options {
    pub mode: Mode,
    pub limit: Option<u64>,
    pub path: String,
}

pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut mode = Mode::Legacy;
    let mut limit = None;
    let mut path = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-x" => mode = Mode::Ext,
            "-n" => {
                let n = it.next().ok_or(USAGE)?;
                limit = Some(n.parse::<u64>().map_err(|_| format!("bad -n {n}\n{USAGE}"))?);
            }
            s if s.starts_with('-') && s.len() > 1 => return Err(USAGE.to_string()),
            s if path.is_none() => path = Some(s.to_string()),
            _ => return Err(USAGE.to_string()),
        }
    }
    let path = path.unwrap_or_else(|| mode.default_path().to_string());
    Ok(Options { mode, limit, path })
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Stats {
    pub records: u64,
    pub malformed: u64,
    pub skipped: u64,
    pub dups: u64,
    pub seq_gaps: u64,
    pub reads: u64,
    pub bytes: u64,
}

/// Reassembles records from arbitrary byte splits, appending output lines to `out`.
pub struct Decoder {
    mode: Mode,
    limit: Option<u64>,
    buf: Vec<u8>,
    /// Stream offset of `buf[0]`.
    offset: u64,
    prev: Option<Vec<u8>>,
    last_seq: Option<u32>,
    pub stats: Stats,
}

impl Decoder {
    pub fn new(mode: Mode, limit: Option<u64>) -> Self {
        Self {
            mode,
            limit,
            buf: Vec::new(),
            offset: 0,
            prev: None,
            last_seq: None,
            stats: Stats::default(),
        }
    }

    pub fn done(&self) -> bool {
        self.limit.is_some_and(|n| self.stats.records >= n)
    }

    pub fn push(&mut self, bytes: &[u8], out: &mut String) {
        self.buf.extend_from_slice(bytes);
        let len = self.mode.record_len();
        while !self.done() && self.buf.len() >= len {
            let record: Vec<u8> = self.buf[..len].to_vec();
            if self.decode(&record, out) {
                self.consume(len);
            } else {
                // Resync on the next plausible opcode; with none buffered keep nothing.
                let skip = self.buf[1..]
                    .iter()
                    .position(|&b| b == b'm' || b == b'r')
                    .map_or(self.buf.len(), |p| p + 1);
                self.stats.malformed += 1;
                self.stats.skipped += skip as u64;
                let _ = writeln!(
                    out,
                    "! malformed at={} skipped={} bytes={}",
                    self.offset,
                    skip,
                    escape(&self.buf[..skip.min(len)])
                );
                self.consume(skip);
            }
        }
    }

    fn consume(&mut self, n: usize) {
        self.buf.drain(..n);
        self.offset += n as u64;
    }

    fn decode(&mut self, record: &[u8], out: &mut String) -> bool {
        let at = self.offset;
        match self.mode {
            Mode::Legacy => {
                let Ok(ev) = parse_mouse_packet(record) else { return false };
                let _ = writeln!(out, "{}", legacy_line(&ev));
            }
            Mode::Ext => {
                let Ok(ext) = parse_mousex_record(record) else { return false };
                let mut line = legacy_line(&ext.event);
                let _ = write!(line, " {} {}", ext.modifiers, ext.seq);
                if ext.reset {
                    line.push_str(" reset");
                }
                let _ = writeln!(out, "{line}");
                if let Some(last) = self.last_seq {
                    let want = last.wrapping_add(1);
                    if ext.seq == last {
                        self.stats.dups += 1;
                        let _ = writeln!(out, "! seq-dup at={at} seq={}", ext.seq);
                    } else if ext.seq != want {
                        self.stats.seq_gaps += 1;
                        let _ = writeln!(out, "! seq-gap at={at} want={want} got={}", ext.seq);
                    }
                }
                self.last_seq = Some(ext.seq);
            }
        }
        self.stats.records += 1;
        if self.mode == Mode::Legacy && self.prev.as_deref() == Some(record) {
            self.stats.dups += 1;
            let _ = writeln!(out, "! dup at={at}");
        }
        self.prev = Some(record.to_vec());
        true
    }

    /// Bytes left over that never formed a whole record.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }
}

fn legacy_line(ev: &r9_draw::input::MouseEvent) -> String {
    format!(
        "{} {} {} {} {}",
        if ev.resized { 'r' } else { 'm' },
        ev.xy.x,
        ev.xy.y,
        ev.buttons,
        ev.msec
    )
}

fn escape(bytes: &[u8]) -> String {
    bytes.iter().flat_map(|&b| std::ascii::escape_default(b)).map(char::from).collect()
}

/// Read `src` with [`SCHEDULE`] until EOF or the record limit, writing lines to `out`.
pub fn run<R: Read, W: Write>(src: &mut R, opts: &Options, out: &mut W) -> io::Result<Stats> {
    let schedule: Vec<String> = SCHEDULE.iter().map(usize::to_string).collect();
    writeln!(
        out,
        "# mousetrace path={} record={} schedule={}",
        opts.path,
        opts.mode.record_len(),
        schedule.join(",")
    )?;
    let mut dec = Decoder::new(opts.mode, opts.limit);
    let mut chunk = [0u8; 97];
    let mut lines = String::new();
    let mut end = "limit";
    'outer: for &size in SCHEDULE.iter().cycle() {
        if dec.done() {
            break;
        }
        let n = loop {
            match src.read(&mut chunk[..size]) {
                Ok(n) => break n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    writeln!(out, "! read-error after={} {e}", dec.stats.bytes)?;
                    end = "error";
                    break 'outer;
                }
            }
        };
        if n == 0 {
            end = "eof";
            break;
        }
        dec.stats.reads += 1;
        dec.stats.bytes += n as u64;
        lines.clear();
        dec.push(&chunk[..n], &mut lines);
        out.write_all(lines.as_bytes())?;
        out.flush()?;
    }
    if dec.pending() > 0 && end != "limit" {
        writeln!(out, "! partial bytes={}", dec.pending())?;
    }
    let s = &dec.stats;
    writeln!(
        out,
        "# mousetrace end={end} records={} malformed={} skipped={} dups={} seq_gaps={} reads={} bytes={}",
        s.records, s.malformed, s.skipped, s.dups, s.seq_gaps, s.reads, s.bytes
    )?;
    out.flush()?;
    if end == "error" {
        return Err(io::Error::other("read error"));
    }
    Ok(dec.stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_draw::Point;
    use r9_draw::input::{ExtMouseEvent, MouseEvent, encode_mouse_packet, encode_mousex_record};

    /// Returns at most `caps[i % caps.len()]` bytes per read, however much is asked.
    struct Stingy {
        data: Vec<u8>,
        pos: usize,
        caps: Vec<usize>,
        calls: usize,
    }

    impl Read for Stingy {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let cap = self.caps[self.calls % self.caps.len()];
            self.calls += 1;
            let n = buf.len().min(cap).min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    fn ev(i: i32) -> MouseEvent {
        MouseEvent {
            xy: Point::new(i * 3 - 7, 1000 + i),
            buttons: i % 32,
            msec: 4_000_000_000 + i as u32,
            resized: i % 11 == 5,
        }
    }

    fn legacy_stream(n: i32) -> (Vec<u8>, Vec<String>) {
        let mut data = Vec::new();
        let mut want = Vec::new();
        for i in 0..n {
            data.extend_from_slice(&encode_mouse_packet(&ev(i)).unwrap());
            want.push(legacy_line(&ev(i)));
        }
        (data, want)
    }

    fn ext_stream(seqs: &[u32]) -> Vec<u8> {
        let mut data = Vec::new();
        for (i, &seq) in seqs.iter().enumerate() {
            let rec =
                ExtMouseEvent { event: ev(i as i32), modifiers: (i % 16) as u8, reset: false, seq };
            data.extend_from_slice(&encode_mousex_record(&rec).unwrap());
        }
        data
    }

    fn records(text: &str) -> Vec<String> {
        text.lines().filter(|l| l.starts_with(['m', 'r'])).map(str::to_string).collect()
    }

    fn opts(mode: Mode, limit: Option<u64>) -> Options {
        Options { mode, limit, path: "mem".into() }
    }

    fn trace(data: Vec<u8>, caps: Vec<usize>, o: &Options) -> (String, Stats) {
        let mut src = Stingy { data, pos: 0, caps, calls: 0 };
        let mut out = Vec::new();
        let stats = run(&mut src, o, &mut out).unwrap();
        (String::from_utf8(out).unwrap(), stats)
    }

    #[test]
    fn every_two_way_split_reassembles() {
        let (data, want) = legacy_stream(3);
        for cut in 0..=data.len() {
            let mut dec = Decoder::new(Mode::Legacy, None);
            let mut out = String::new();
            dec.push(&data[..cut], &mut out);
            dec.push(&data[cut..], &mut out);
            assert_eq!(records(&out), want, "cut at {cut}");
            assert_eq!(dec.stats.malformed, 0);
            assert_eq!(dec.pending(), 0);
        }
    }

    #[test]
    fn schedule_with_every_device_cap_reassembles() {
        let (data, want) = legacy_stream(23);
        for cap in 1..=120 {
            let (text, stats) = trace(data.clone(), vec![cap], &opts(Mode::Legacy, None));
            assert_eq!(records(&text), want, "cap {cap}");
            assert_eq!((stats.malformed, stats.dups, stats.bytes), (0, 0, data.len() as u64));
            assert!(text.contains("end=eof"));
        }
    }

    #[test]
    fn schedule_with_irregular_device_caps_reassembles() {
        let (data, want) = legacy_stream(40);
        for rot in 0..SCHEDULE.len() {
            let mut caps = vec![3, 49, 5, 200, 1, 48, 50, 98];
            caps.rotate_left(rot);
            let (text, _) = trace(data.clone(), caps, &opts(Mode::Legacy, None));
            assert_eq!(records(&text), want, "rotation {rot}");
        }
    }

    #[test]
    fn ext_records_reassemble_and_report_mods_and_seq() {
        let seqs: Vec<u32> = (u32::MAX - 5..=u32::MAX).chain(0..10).collect();
        let data = ext_stream(&seqs);
        for cap in 1..=110 {
            let (text, stats) = trace(data.clone(), vec![cap], &opts(Mode::Ext, None));
            let got = records(&text);
            assert_eq!(got.len(), seqs.len(), "cap {cap}");
            for (i, line) in got.iter().enumerate() {
                let want = format!("{} {} {}", legacy_line(&ev(i as i32)), i % 16, seqs[i]);
                assert_eq!(line, &want);
            }
            assert_eq!((stats.malformed, stats.seq_gaps, stats.dups), (0, 0, 0));
        }
    }

    #[test]
    fn ext_flags_seq_gap_and_dup() {
        let (text, stats) = trace(ext_stream(&[1, 2, 2, 5]), vec![7], &opts(Mode::Ext, None));
        assert!(text.contains("! seq-dup at=108 seq=2"), "{text}");
        assert!(text.contains("! seq-gap at=162 want=3 got=5"), "{text}");
        assert_eq!((stats.records, stats.dups, stats.seq_gaps), (4, 1, 1));
    }

    #[test]
    fn junk_and_duplicated_bytes_are_flagged_and_resynced() {
        let (good, want) = legacy_stream(4);
        let mut data = good[..49].to_vec();
        data.extend_from_slice(b"xyz");
        data.extend_from_slice(&good[49..98]);
        data.extend_from_slice(&good[49..98]);
        data.extend_from_slice(&good[98..110]);
        data.extend_from_slice(&good[98..]);
        let (text, stats) = trace(data, vec![13], &opts(Mode::Legacy, None));
        assert_eq!(stats.dups, 1);
        assert!(stats.malformed >= 2, "{text}");
        assert!(text.contains("! malformed at=49 skipped=3 bytes=xyz"), "{text}");
        assert!(text.contains("! dup at="), "{text}");
        let got = records(&text);
        assert_eq!(got.first(), Some(&want[0]));
        assert_eq!(got.last(), Some(&want[3]));
        assert!(got.contains(&want[2]));
    }

    #[test]
    fn limit_stops_mid_chunk_and_partial_tail_is_reported() {
        let (data, want) = legacy_stream(10);
        let (text, stats) = trace(data.clone(), vec![usize::MAX], &opts(Mode::Legacy, Some(3)));
        assert_eq!(records(&text), want[..3]);
        assert_eq!(stats.records, 3);
        assert!(text.contains("end=limit"));

        let (text, _) = trace(data[..100].to_vec(), vec![9], &opts(Mode::Legacy, None));
        assert!(text.contains("! partial bytes=2"), "{text}");
    }

    #[test]
    fn args() {
        let a = |v: &[&str]| parse_args(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(
            a(&[]).unwrap(),
            Options { mode: Mode::Legacy, limit: None, path: "/dev/mouse".into() }
        );
        assert_eq!(
            a(&["-x", "-n", "5"]).unwrap(),
            Options { mode: Mode::Ext, limit: Some(5), path: "/dev/draw/mousex".into() }
        );
        assert_eq!(a(&["/n/m"]).unwrap().path, "/n/m");
        assert!(a(&["-n"]).is_err());
        assert!(a(&["-q"]).is_err());
        assert!(a(&["a", "b"]).is_err());
    }
}
