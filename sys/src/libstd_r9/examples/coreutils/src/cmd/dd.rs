//! `dd` — copy blocks (`dd(1)`), Plan 9's `-key value` and the classic
//! `key=value` spellings both.
//!
//! dd.c's loop: one `read` of `ibs` bytes per input record, each record
//! converted and gathered into `obs`-byte output records, so a device's
//! or a pipe's record boundaries are kept and an endless input copies
//! only `count` records.  `conv` takes `lcase`, `ucase`, `swab`, `sync`
//! and `noerror`; the EBCDIC and blocking conversions are not ported.

use std::io::{Read, Seek, SeekFrom, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let options = match Options::parse(args) {
        Ok(options) => options,
        Err(message) => {
            let _ = writeln!(err, "dd: {message}");
            return 2;
        }
    };
    let mut input_file;
    let input: &mut dyn Read = match &options.input {
        Some(name) => match std::fs::File::open(name) {
            Ok(file) => {
                input_file = file;
                if let Err(error) = seek_input(&mut input_file, &options) {
                    let _ = writeln!(err, "dd: seek {name}: {error}");
                    return 1;
                }
                &mut input_file
            }
            Err(error) => {
                let _ = writeln!(err, "dd: open {name}: {error}");
                return 1;
            }
        },
        None => stdin,
    };
    let mut output_file;
    let output: &mut dyn Write = match &options.output {
        Some(name) => {
            let opened = std::fs::OpenOptions::new()
                .write(true)
                .create(options.truncate)
                .truncate(options.truncate)
                .open(name);
            match opened {
                Ok(file) => {
                    output_file = file;
                    let target = options.oseek_bytes.unwrap_or(options.oseek * options.obs as u64);
                    if target > 0
                        && let Err(error) = output_file.seek(SeekFrom::Start(target))
                    {
                        let _ = writeln!(err, "dd: seek {name}: {error}");
                        return 1;
                    }
                    &mut output_file
                }
                Err(error) => {
                    let _ = writeln!(err, "dd: create {name}: {error}");
                    return 1;
                }
            }
        }
        None => stdout,
    };
    let mut copy = Copy::new(&options);
    let status = copy.run(input, output, err);
    if !options.quiet {
        let _ = writeln!(err, "{}+{} records in", copy.full_in, copy.partial_in);
        let _ = writeln!(err, "{}+{} records out", copy.full_out, copy.partial_out);
    }
    status
}

fn seek_input(file: &mut std::fs::File, options: &Options) -> std::io::Result<()> {
    if let Some(bytes) = options.iseek_bytes {
        file.seek(SeekFrom::Start(bytes))?;
    } else if options.iseek > 0 {
        file.seek(SeekFrom::Start(options.iseek * options.ibs as u64))?;
    }
    Ok(())
}

struct Copy<'a> {
    options: &'a Options,
    full_in: u64,
    partial_in: u64,
    full_out: u64,
    partial_out: u64,
    pending: Vec<u8>,
}

impl<'a> Copy<'a> {
    fn new(options: &'a Options) -> Copy<'a> {
        Copy {
            options,
            full_in: 0,
            partial_in: 0,
            full_out: 0,
            partial_out: 0,
            pending: Vec::with_capacity(options.obs),
        }
    }

    fn run(&mut self, input: &mut dyn Read, output: &mut dyn Write, err: &mut dyn Write) -> i32 {
        let options = self.options;
        let mut record = vec![0u8; options.ibs];
        for _ in 0..options.skip {
            if input.read(&mut record).unwrap_or(0) == 0 {
                break;
            }
        }
        let mut files = options.files;
        loop {
            if options.count.is_some_and(|count| self.full_in + self.partial_in >= count) {
                break;
            }
            if options.sync || options.noerror {
                record.fill(0);
            }
            let mut got = match input.read(&mut record) {
                Ok(got) => got,
                Err(error) => {
                    let _ = writeln!(err, "dd: read: {error}");
                    if !options.noerror {
                        let _ = self.flush(output, err);
                        return 1;
                    }
                    record.iter().rposition(|&byte| byte != 0).map_or(0, |at| at + 1)
                }
            };
            if got == 0 {
                files = files.saturating_sub(1);
                if files == 0 {
                    break;
                }
            }
            if got == options.ibs {
                self.full_in += 1;
            } else {
                self.partial_in += 1;
                if options.sync {
                    got = options.ibs;
                }
            }
            let data = &mut record[..got];
            if options.swab {
                for pair in data.chunks_exact_mut(2) {
                    pair.swap(0, 1);
                }
            }
            for byte in data.iter_mut() {
                if options.ucase {
                    byte.make_ascii_uppercase();
                }
                if options.lcase {
                    byte.make_ascii_lowercase();
                }
            }
            if let Err(code) = self.put(data, output, err) {
                return code;
            }
        }
        match self.flush(output, err) {
            Ok(()) => 0,
            Err(code) => code,
        }
    }

    /// With `ibs == obs` each input record is written as it came (dd.c's
    /// `fflag`); otherwise the bytes gather into `obs`-sized records.
    fn put(&mut self, data: &[u8], output: &mut dyn Write, err: &mut dyn Write) -> Result<(), i32> {
        if self.options.ibs == self.options.obs {
            self.pending.extend_from_slice(data);
            return self.flush(output, err);
        }
        for &byte in data {
            self.pending.push(byte);
            if self.pending.len() >= self.options.obs {
                self.flush(output, err)?;
            }
        }
        Ok(())
    }

    fn flush(&mut self, output: &mut dyn Write, err: &mut dyn Write) -> Result<(), i32> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let mut remaining = self.pending.as_slice();
        while !remaining.is_empty() {
            let error = match output.write(remaining) {
                Ok(0) => std::io::ErrorKind::WriteZero.into(),
                Ok(n) => {
                    remaining = &remaining[n..];
                    continue;
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => error,
            };
            if remaining.len() < self.pending.len() {
                self.partial_out += 1;
            }
            let _ = writeln!(err, "dd: write: {error}");
            return Err(1);
        }
        if let Err(error) = output.flush() {
            let _ = writeln!(err, "dd: write: {error}");
            return Err(1);
        }
        if self.pending.len() == self.options.obs {
            self.full_out += 1;
        } else {
            self.partial_out += 1;
        }
        self.pending.clear();
        Ok(())
    }
}

struct Options {
    input: Option<String>,
    output: Option<String>,
    ibs: usize,
    obs: usize,
    count: Option<u64>,
    skip: u64,
    iseek: u64,
    oseek: u64,
    iseek_bytes: Option<u64>,
    oseek_bytes: Option<u64>,
    files: u64,
    truncate: bool,
    quiet: bool,
    lcase: bool,
    ucase: bool,
    swab: bool,
    sync: bool,
    noerror: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Options, String> {
        let mut options = Options {
            input: None,
            output: None,
            ibs: 512,
            obs: 512,
            count: None,
            skip: 0,
            iseek: 0,
            oseek: 0,
            iseek_bytes: None,
            oseek_bytes: None,
            files: 1,
            truncate: true,
            quiet: false,
            lcase: false,
            ucase: false,
            swab: false,
            sync: false,
            noerror: false,
        };
        let mut bs = None;
        let mut index = 0;
        while index < args.len() {
            let argument = &args[index];
            let (key, value) = match argument.split_once('=') {
                Some((key, value)) if !argument.starts_with('-') => (key, value.to_string()),
                _ => {
                    index += 1;
                    let value = args
                        .get(index)
                        .cloned()
                        .ok_or_else(|| format!("arg {argument} needs a value"))?;
                    (argument.strip_prefix('-').unwrap_or(argument), value)
                }
            };
            match key {
                "if" => options.input = Some(value),
                "of" => options.output = Some(value),
                "ibs" => options.ibs = number(&value)? as usize,
                "obs" => options.obs = number(&value)? as usize,
                "bs" => bs = Some(number(&value)? as usize),
                "cbs" => {
                    number(&value)?;
                }
                "count" => options.count = Some(number(&value)?),
                "skip" => options.skip = number(&value)?,
                "iseek" => options.iseek = number(&value)?,
                "seek" | "oseek" => options.oseek = number(&value)?,
                "iseekb" => options.iseek_bytes = Some(number(&value)?),
                "oseekb" => options.oseek_bytes = Some(number(&value)?),
                "files" => options.files = number(&value)?,
                "trunc" => options.truncate = number(&value)? != 0,
                "quiet" => options.quiet = number(&value)? != 0,
                "conv" => {
                    for word in value.split(',').filter(|word| !word.is_empty()) {
                        match word {
                            "lcase" => options.lcase = true,
                            "ucase" => options.ucase = true,
                            "swab" => options.swab = true,
                            "sync" => options.sync = true,
                            "noerror" => options.noerror = true,
                            _ => return Err(format!("bad conv {value}")),
                        }
                    }
                }
                _ => return Err(format!("bad arg: {argument}")),
            }
            index += 1;
        }
        if let Some(bs) = bs {
            options.ibs = bs;
            options.obs = bs;
        }
        if options.ibs == 0 || options.obs == 0 {
            return Err("counts: cannot be zero".into());
        }
        Ok(options)
    }
}

/// dd.c's `number`: decimal, scaled by a `k`, `m` or `b` suffix, and
/// `x` multiplies by the number after it.
fn number(text: &str) -> Result<u64, String> {
    let bad = || format!("bad number {text}");
    let digits = text.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(text.len());
    let mut value: u64 = if digits == 0 { 0 } else { text[..digits].parse().map_err(|_| bad())? };
    let mut rest = &text[digits..];
    while let Some(ch) = rest.chars().next() {
        rest = &rest[1..];
        value = match ch {
            'k' => value.checked_mul(1024),
            'm' => value.checked_mul(1024 * 1024),
            'b' => value.checked_mul(512),
            'x' => return number(rest).and_then(|times| value.checked_mul(times).ok_or_else(bad)),
            _ => return Err(bad()),
        }
        .ok_or_else(bad)?;
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// Hands out one record per read, as a pipe or a device does.
    struct Records(std::collections::VecDeque<Vec<u8>>, usize);

    impl Read for Records {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.1 += 1;
            let Some(record) = self.0.pop_front() else { return Ok(0) };
            let count = record.len().min(buf.len());
            buf[..count].copy_from_slice(&record[..count]);
            Ok(count)
        }
    }

    #[test]
    fn both_spellings_copy() {
        let dir = crate::text::scratch("dd");
        let input = dir.join("in");
        std::fs::write(&input, b"abcdefgh").unwrap();
        let output = dir.join("out");
        let mut out = Vec::new();
        assert_eq!(
            run(
                &args(&[
                    "-if",
                    input.to_str().unwrap(),
                    "-of",
                    output.to_str().unwrap(),
                    "-bs",
                    "4"
                ]),
                &mut std::io::empty(),
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(&output).unwrap(), b"abcdefgh");
        let output2 = dir.join("out2");
        assert_eq!(
            run(
                &[
                    format!("if={}", input.display()),
                    format!("of={}", output2.display()),
                    "bs=4".to_string(),
                ],
                &mut std::io::empty(),
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(&output2).unwrap(), b"abcdefgh");
        crate::text::remove_scratch(&dir);
    }

    /// net-smoke's `dd -if /dev/random -bs 16 -count 1`: the old dd read
    /// the device to its (never) end and ran the guest out of memory.
    #[test]
    fn one_block_of_an_endless_device_reads_only_that_block() {
        struct Counting(usize);
        impl Read for Counting {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                buf.fill(7);
                self.0 += buf.len();
                Ok(buf.len())
            }
        }
        let mut device = Counting(0);
        let mut out = Vec::new();
        let code =
            run(&args(&["-bs", "16", "-count", "1"]), &mut device, &mut out, &mut Vec::new());
        assert_eq!(code, 0);
        assert_eq!(out.len(), 16);
        assert!(device.0 <= 16, "dd read {} bytes", device.0);
    }

    /// netip-loopback's `dd -if /net/udp/N/data -bs 512 -count 1`: one
    /// read is one datagram, a short record, and is never refilled.
    #[test]
    fn a_short_read_is_one_partial_record_not_refilled() {
        struct Chunks(usize);
        impl Read for Chunks {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.0 += 1;
                let count = buf.len().min(5);
                buf[..count].fill(b'd');
                Ok(count)
            }
        }
        let mut socket = Chunks(0);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(&["-bs", "512", "-count", "1"]), &mut socket, &mut out, &mut err);
        assert_eq!(code, 0);
        assert_eq!(socket.0, 1, "exactly one read");
        assert_eq!(out, b"ddddd");
        assert_eq!(String::from_utf8_lossy(&err), "0+1 records in\n0+1 records out\n");
    }

    #[test]
    fn a_clipped_output_counts_only_the_record_that_made_progress() {
        for (space, counts) in [(0, "0+0"), (3, "0+1"), (4, "1+0"), (6, "1+1")] {
            let mut disk = vec![0u8; space];
            let mut err = Vec::new();
            let mut input = &b"abcdefgh"[..];
            let status = run(&args(&["bs=4"]), &mut input, &mut disk.as_mut_slice(), &mut err);
            assert_eq!(status, 1);
            assert_eq!(disk, b"abcdefgh"[..space]);
            assert!(String::from_utf8(err).unwrap().ends_with(&format!("{counts} records out\n")));
        }
    }

    #[test]
    fn count_and_skip_are_blocks() {
        let mut input = std::io::Cursor::new(b"abcdefgh".to_vec());
        let mut out = Vec::new();
        assert_eq!(
            run(&args(&["bs=2", "skip=1", "count=2"]), &mut input, &mut out, &mut Vec::new()),
            0
        );
        assert_eq!(out, b"cdef");
        assert_eq!(run(&args(&["bs=0"]), &mut input, &mut Vec::new(), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["no=1"]), &mut input, &mut Vec::new(), &mut Vec::new()), 2);
    }

    #[test]
    fn an_endless_input_copies_only_count_records() {
        let mut zero = std::io::repeat(0);
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&args(&["-bs", "512", "-count", "2"]), &mut zero, &mut out, &mut err), 0);
        assert_eq!(out.len(), 1024);
        assert_eq!(String::from_utf8_lossy(&err), "2+0 records in\n2+0 records out\n");
    }

    #[test]
    fn each_read_is_a_record() {
        let mut input = Records(vec![b"ab".to_vec(), b"cdef".to_vec()].into(), 0);
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run(&args(&["-bs", "4"]), &mut input, &mut out, &mut err), 0);
        assert_eq!(out, b"abcdef");
        assert_eq!(String::from_utf8_lossy(&err), "1+1 records in\n1+1 records out\n");
        let mut input = Records(vec![b"ab".to_vec(), b"cd".to_vec()].into(), 0);
        let mut out = Vec::new();
        let code = run(
            &args(&["-ibs", "4", "-obs", "3", "-conv", "sync,ucase", "-quiet", "1"]),
            &mut input,
            &mut out,
            &mut Vec::new(),
        );
        assert_eq!(code, 0);
        assert_eq!(out, b"AB\0\0CD\0\0", "sync pads each short record to ibs");
    }

    #[test]
    fn numbers_take_dd_suffixes() {
        assert_eq!(number("2k"), Ok(2048));
        assert_eq!(number("1b"), Ok(512));
        assert_eq!(number("2x3"), Ok(6));
        assert!(number("2q").is_err());
    }
}
