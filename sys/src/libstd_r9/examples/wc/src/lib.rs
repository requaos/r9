//! `wc`'s core — Plan 9's word count (`wc(1)`; Harvey's `sys/src/cmd/wc.c`
//! is the C it replaces), the first userland port in the pure-core shape:
//! ordinary `std` over the readers and writers it is handed, and nothing
//! of the process's own read here.  `src/main.rs` is the shell that gives
//! it the arguments, the standard input, the files and the two output
//! streams; the host's unit tests below give it in-memory ones (`cargo
//! xtask test`'s test-user leg), and `cargo xtask std` builds the same
//! code for r9.
//!
//! What it counts, as the C does — every count in the pins below is what
//! Harvey's own `wc`, `Bgetrune`, `chartorune`, `fullrune` and
//! `isspacerune` count over the same bytes:
//!
//! * a line is a `\n`;
//! * a word is a pass from a space to a non-space, a space being what the
//!   C's `isspacerune` says: Unicode's white space as its 6.2.0 tables
//!   read it, two characters more than today's (U+180E and U+FEFF);
//! * a rune is each of the input's UTF-8 runes and, besides, each
//!   sequence that spells none.  The lead says how long a sequence is (by
//!   its top bits), those bytes are taken whether they spell a rune or
//!   not, and one that spells none is a single bad rune, whatever its
//!   later bytes would have spelled (the manual's own bug: `wc` cannot
//!   tell a suboptimal code from bytes that occur in none).  U+FFFD is a
//!   bad rune too, the C reading it as its error rune.  A bad rune is
//!   neither a word's start nor a line's end: the word's state stays as
//!   the bad rune found it;
//! * a sequence the input ends inside is nothing — `Bgetrune` answers
//!   end of file there, and `wc` stops counting — though its bytes are
//!   bytes;
//! * the bytes, all of them.
//!
//! `-lwc` are said when no letter is, a line a file in seven columns (the
//! blank before the first count cut, as the C's `line + 1`), and a
//! `total` line when there are several.  A file that cannot be opened is
//! said as the C says it, `<name>: <error>`, and the rest are counted.
//! Where the C exits with a message (`usage`, `can't open`), the exit is
//! a Rust program's on r9: the code, spelled in the message (Phase 9's
//! D-06).

use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::ops::Range;
use std::process::ExitCode;

use r9_cmdlib::ArgParser;

/// What to count and say: the five letters of `wc [-lwrbc]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// `-l`: lines.
    pub lines: bool,
    /// `-w`: words.
    pub words: bool,
    /// `-r`: runes.
    pub runes: bool,
    /// `-b`: bad runes.
    pub bad_runes: bool,
    /// `-c`: bytes.
    pub chars: bool,
}

impl Options {
    /// Every letter off.
    pub const NONE: Options =
        Options { lines: false, words: false, runes: false, bad_runes: false, chars: false };

    /// `-lwc`, what `wc` says when no letter is given.
    pub const DEFAULT: Options =
        Options { lines: true, words: true, runes: false, bad_runes: false, chars: true };

    /// Whether any letter is on.
    fn any(self) -> bool {
        self.lines || self.words || self.runes || self.bad_runes || self.chars
    }
}

/// An option letter `wc` does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unknown {
    /// The letter.
    pub letter: char,
}

impl fmt::Display for Unknown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown option -{}", self.letter)
    }
}

impl std::error::Error for Unknown {}

/// The options and the operands of a command line (its program's name
/// left off): `ARGBEGIN` over the five letters, then what is left.
pub fn parse(args: &[String]) -> Result<(Options, Vec<String>), Unknown> {
    let mut options = Options::NONE;
    let mut parser = ArgParser::new(args);
    while let Some(letter) = parser.next_flag() {
        match letter {
            'l' => options.lines = true,
            'w' => options.words = true,
            'r' => options.runes = true,
            'b' => options.bad_runes = true,
            'c' => options.chars = true,
            unknown => return Err(Unknown { letter: unknown }),
        }
    }
    if !options.any() {
        options = Options::DEFAULT;
    }
    Ok((options, parser.operands().to_vec()))
}

/// One reader's counts.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// The lines.
    pub lines: u64,
    /// The words.
    pub words: u64,
    /// The runes, the bad ones included.
    pub runes: u64,
    /// The sequences that spell no rune: one bad rune each.
    pub bad_runes: u64,
    /// The bytes.
    pub chars: u64,
}

impl Counts {
    /// This one and another, as the `total` line sums its files.
    fn total(self, other: Counts) -> Counts {
        Counts {
            lines: self.lines + other.lines,
            words: self.words + other.words,
            runes: self.runes + other.runes,
            bad_runes: self.bad_runes + other.bad_runes,
            chars: self.chars + other.chars,
        }
    }
}

/// A reader's bytes, one at a time, whatever its reads give: the C's
/// `Bgetc` over a buffer of its own.
struct Bytes<'a> {
    input: &'a mut dyn Read,
    buffer: [u8; 8192],
    /// The buffer's bytes not handed out yet.
    live: Range<usize>,
    /// The bytes handed out — the C's `Boffset`, its count of bytes.
    taken: u64,
}

impl<'a> Bytes<'a> {
    fn new(input: &'a mut dyn Read) -> Self {
        Self { input, buffer: [0; 8192], live: 0..0, taken: 0 }
    }

    /// The next byte, or `None` at the end of the input.
    fn next(&mut self) -> io::Result<Option<u8>> {
        if self.live.is_empty() {
            let read = self.input.read(&mut self.buffer)?;
            if read == 0 {
                return Ok(None);
            }
            self.live = 0..read;
        }
        let byte = self.buffer[self.live.start];
        self.live.start += 1;
        self.taken += 1;
        Ok(Some(byte))
    }
}

/// What one sequence spells.
enum Got {
    /// A rune.
    Rune(char),
    /// `Runeerror`: a sequence that spells no rune.
    Bad,
}

/// One rune off the bytes, as the C's `Bgetrune` takes it.  A byte under
/// `Runeself` is one.  Otherwise the lead says how long the sequence is
/// — two, three or four bytes by its top bits, `fullrune`'s classes — and
/// they are taken whether they spell a rune or not: one that spells none
/// is one `Runeerror`.  `None` is `Bgetrune`'s end of file: the input's
/// end, or inside a sequence the input ends in.
fn getrune(bytes: &mut Bytes<'_>) -> io::Result<Option<Got>> {
    let Some(lead) = bytes.next()? else {
        return Ok(None);
    };
    if lead < 0x80 {
        return Ok(Some(Got::Rune(lead as char)));
    }
    let len = if lead < 0xE0 {
        2
    } else if lead < 0xF0 {
        3
    } else {
        4
    };
    let mut sequence = [lead, 0, 0, 0];
    for slot in &mut sequence[1..len] {
        match bytes.next()? {
            Some(byte) => *slot = byte,
            None => return Ok(None),
        }
    }
    // `chartorune` accepts what utf8 vouches for — a sequence of its
    // lead's length that is no overlong, surrogate or above-`Runemax`
    // form — and answers Runeerror for the rest, once.
    Ok(Some(match std::str::from_utf8(&sequence[..len]) {
        Ok(text) => Got::Rune(text.chars().next().expect("the sequence is one rune")),
        Err(_) => Got::Bad,
    }))
}

/// A space, as the C's `isspacerune` says it: Unicode's white space as
/// its tables (6.2.0) read it — `char::is_whitespace`'s set, and two
/// characters the property has since let go, U+180E and U+FEFF.
fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{180E}' || c == '\u{FEFF}'
}

/// Count a reader, whatever it gives — a byte at a time or by the
/// buffer: lines, words, runes with the bad ones among them (one a
/// sequence that spells none), the bad ones, and the bytes.
pub fn count(input: &mut dyn Read) -> io::Result<Counts> {
    let mut counts = Counts::default();
    let mut in_word = false;
    let mut bytes = Bytes::new(input);
    while let Some(got) = getrune(&mut bytes)? {
        counts.runes += 1;
        let c = match got {
            Got::Bad => {
                counts.bad_runes += 1;
                continue;
            }
            Got::Rune(c) => c,
        };
        if c == '\u{FFFD}' {
            counts.bad_runes += 1;
            continue;
        }
        if c == '\n' {
            counts.lines += 1;
        }
        if is_space(c) {
            in_word = false;
        } else if !in_word {
            in_word = true;
            counts.words += 1;
        }
    }
    counts.chars = bytes.taken;
    Ok(counts)
}

/// One line of the report: each chosen count in seven columns, in the
/// order `-l -w -r -b -c`, then the name.
pub fn report(
    out: &mut dyn Write,
    counts: Counts,
    options: Options,
    name: Option<&str>,
) -> io::Result<()> {
    let mut line = String::new();
    for (chosen, count) in [
        (options.lines, counts.lines),
        (options.words, counts.words),
        (options.runes, counts.runes),
        (options.bad_runes, counts.bad_runes),
        (options.chars, counts.chars),
    ] {
        if chosen {
            line.push_str(&format!(" {count:7}"));
        }
    }
    if let Some(name) = name {
        line.push(' ');
        line.push_str(name);
    }
    // The C prints `line + 1`: the blank before the first count is cut,
    // and what is left are the columns.
    writeln!(out, "{}", line.strip_prefix(' ').unwrap_or(&line))
}

/// Where the named files come from: the shell's part, handed in — the
/// core opens nothing.
pub trait Files {
    /// The file `name` names, to be read.
    fn open(&mut self, name: &str) -> io::Result<Box<dyn BufRead>>;
}

/// Why [`run`] stopped: a stream would not give or take its bytes.
#[derive(Debug)]
pub struct ToolError(io::Error);

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "wc: {}", self.0)
    }
}

impl std::error::Error for ToolError {}

impl From<io::Error> for ToolError {
    fn from(error: io::Error) -> Self {
        Self(error)
    }
}

/// `wc` over a command line (its program's name left off): the operands'
/// files through `files`, or `input` when there is none; a line a file on
/// `stdout`, a `total` line when there are several.  An unknown letter
/// says the usage on `stderr` and fails; so does a file that cannot be
/// opened, after the rest are counted.
pub fn run<R: BufRead, F: Files, W: Write, E: Write>(
    args: &[String],
    mut input: R,
    files: &mut F,
    mut stdout: W,
    mut stderr: E,
) -> Result<ExitCode, ToolError> {
    let (options, operands) = match parse(args) {
        Ok(parsed) => parsed,
        Err(_) => {
            writeln!(stderr, "Usage: wc [-lwrbc] [file ...]")?;
            return Ok(ExitCode::FAILURE);
        }
    };
    let mut failed = false;
    if operands.is_empty() {
        let counts = count(&mut input)?;
        report(&mut stdout, counts, options, None)?;
        return Ok(ExitCode::SUCCESS);
    }
    let mut total = Counts::default();
    for name in &operands {
        let mut file = match files.open(name) {
            Ok(file) => file,
            Err(error) => {
                // The C's `perror(argv[i])`.
                writeln!(stderr, "{name}: {error}")?;
                failed = true;
                continue;
            }
        };
        let counts = count(&mut file)?;
        report(&mut stdout, counts, options, Some(name))?;
        total = total.total(counts);
    }
    if operands.len() > 1 {
        report(&mut stdout, total, options, Some("total"))?;
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn owned(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    fn count_of(mut bytes: &[u8]) -> Counts {
        count(&mut bytes).expect("in memory")
    }

    /// A reader that gives one byte a read.
    struct Dribble<'a>(&'a [u8]);

    impl Read for Dribble<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() || out.is_empty() {
                return Ok(0);
            }
            out[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }

    /// In-memory files: a name and its bytes.
    #[derive(Default)]
    struct Memory(HashMap<&'static str, &'static [u8]>);

    impl Files for Memory {
        fn open(&mut self, name: &str) -> io::Result<Box<dyn BufRead>> {
            match self.0.get(name) {
                Some(bytes) => Ok(Box::new(io::Cursor::new(bytes.to_vec()))),
                None => Err(io::Error::new(io::ErrorKind::NotFound, "no such file")),
            }
        }
    }

    /// `run` over in-memory streams and files.
    fn call(
        args: &[&str],
        input: &str,
        files: &[(&'static str, &'static [u8])],
    ) -> Result<(ExitCode, String, String), ToolError> {
        let args = owned(args);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut files = Memory(files.iter().copied().collect());
        let code = run(&args, input.as_bytes(), &mut files, &mut stdout, &mut stderr)?;
        Ok((code, String::from_utf8(stdout).unwrap(), String::from_utf8(stderr).unwrap()))
    }

    /// The five letters, clustered or apart, choose the counts; what is
    /// left is the files.
    #[test]
    fn the_letters_choose_the_counts_and_the_rest_are_the_files() {
        assert_eq!(parse(&owned(&[])), Ok((Options::DEFAULT, vec![])));
        assert_eq!(parse(&owned(&["-l"])), Ok((Options { lines: true, ..Options::NONE }, vec![])));
        let all = Options { lines: true, words: true, runes: true, bad_runes: true, chars: true };
        assert_eq!(parse(&owned(&["-lwrbc"])), Ok((all, vec![])));
        let some = Options { lines: true, bad_runes: true, chars: true, ..Options::NONE };
        assert_eq!(parse(&owned(&["-lb", "-c", "f", "-x"])), Ok((some, owned(&["f", "-x"]))));
        assert_eq!(parse(&owned(&["--", "-x"])), Ok((Options::DEFAULT, owned(&["-x"]))));
        assert_eq!(parse(&owned(&["f"])), Ok((Options::DEFAULT, owned(&["f"]))));
        assert_eq!(parse(&owned(&["-q"])), Err(Unknown { letter: 'q' }));
        assert_eq!(parse(&owned(&["-lq"])), Err(Unknown { letter: 'q' }));
    }

    #[test]
    fn lines_words_and_bytes() {
        assert_eq!(count_of(b""), Counts::default());
        assert_eq!(
            count_of(b"hello world\n"),
            Counts { lines: 1, words: 2, runes: 12, bad_runes: 0, chars: 12 }
        );
        assert_eq!(
            count_of(b"a  b\tc\n\nd  e\rf"),
            Counts { lines: 2, words: 6, runes: 14, bad_runes: 0, chars: 14 }
        );
        assert_eq!(
            count_of(b"no end of line"),
            Counts { lines: 0, words: 4, runes: 14, bad_runes: 0, chars: 14 }
        );
    }

    /// A rune is counted once, a byte that spells part of it once.
    #[test]
    fn a_rune_is_one() {
        assert_eq!(
            count_of("héllo wörld\n".as_bytes()),
            Counts { lines: 1, words: 2, runes: 12, bad_runes: 0, chars: 14 }
        );
        assert_eq!(
            count_of("日本語\n".as_bytes()),
            Counts { lines: 1, words: 1, runes: 4, bad_runes: 0, chars: 10 }
        );
        // The last rune, U+10FFFD: four bytes, one rune.
        assert_eq!(
            count_of(b"\xf4\x8f\xbf\xbd"),
            Counts { lines: 0, words: 1, runes: 1, bad_runes: 0, chars: 4 }
        );
    }

    /// A sequence that spells no rune is one bad rune — one, whatever
    /// its length — and it is neither a word's start nor a line's end.
    #[test]
    fn a_sequence_that_is_no_rune_is_one_bad_rune() {
        // The surrogate an encoding may not spell.
        assert_eq!(
            count_of(b"\xed\xa0\x80"),
            Counts { lines: 0, words: 0, runes: 1, bad_runes: 1, chars: 3 }
        );
        // A suboptimal encoding: four bytes for a rune three would spell.
        assert_eq!(
            count_of(b"\xf0\x82\x82\xac"),
            Counts { lines: 0, words: 0, runes: 1, bad_runes: 1, chars: 4 }
        );
        // Above Runemax.
        assert_eq!(
            count_of(b"\xf4\x90\x80\x80"),
            Counts { lines: 0, words: 0, runes: 1, bad_runes: 1, chars: 4 }
        );
        // Overlong, two bytes and three.
        assert_eq!(
            count_of(b"\xc0\x80"),
            Counts { lines: 0, words: 0, runes: 1, bad_runes: 1, chars: 2 }
        );
        assert_eq!(
            count_of(b"\xe0\x80\x80"),
            Counts { lines: 0, words: 0, runes: 1, bad_runes: 1, chars: 3 }
        );
        // A continuation byte where a lead belongs: two bytes, one bad rune.
        assert_eq!(
            count_of(b"\x80\x80a"),
            Counts { lines: 0, words: 1, runes: 2, bad_runes: 1, chars: 3 }
        );
        // The error rune itself, as the C reads it.
        assert_eq!(
            count_of("\u{FFFD}".as_bytes()),
            Counts { lines: 0, words: 0, runes: 1, bad_runes: 1, chars: 3 }
        );
    }

    /// The lead says how many bytes the sequence is, and they are taken
    /// whether they spell a rune or not: the line end and the letter
    /// after the bad lead are gone with it.  And the word's state stays
    /// as the bad rune found it — the `c` after it starts no word.
    #[test]
    fn a_bad_lead_takes_the_bytes_its_class_names() {
        assert_eq!(
            count_of(b"ab\xff\xfe\nx"),
            Counts { lines: 0, words: 1, runes: 3, bad_runes: 1, chars: 6 }
        );
        assert_eq!(
            count_of(b"ab\xff\xfe\n\nc d"),
            Counts { lines: 0, words: 2, runes: 6, bad_runes: 1, chars: 9 }
        );
    }

    /// The input ending inside a sequence is the end: nothing of it is
    /// counted, its bytes included in the count of bytes alone.
    #[test]
    fn the_end_inside_a_sequence_is_the_end() {
        assert_eq!(
            count_of(b"ab\xff\xfe\n"),
            Counts { lines: 0, words: 1, runes: 2, bad_runes: 0, chars: 5 }
        );
        assert_eq!(
            count_of(b"a\xe2\x82"),
            Counts { lines: 0, words: 1, runes: 1, bad_runes: 0, chars: 3 }
        );
        assert_eq!(
            count_of(b"\xe6\x97\xa5\xe6\x9c\xac\xe6"),
            Counts { lines: 0, words: 1, runes: 2, bad_runes: 0, chars: 7 }
        );
    }

    /// However the reader gives its bytes — one a read — a rune is one,
    /// and a bad sequence one bad rune.
    #[test]
    fn a_rune_split_across_reads_is_one() {
        let mut dribble = Dribble("日本語 x\n".as_bytes());
        assert_eq!(
            count(&mut dribble).unwrap(),
            Counts { lines: 1, words: 2, runes: 6, bad_runes: 0, chars: 12 }
        );

        // Across the counting buffer's own end: the first byte of the
        // rune is its last, the next two come in the next read.
        let mut data = vec![b'a'; 8191];
        data.extend_from_slice("日本".as_bytes());
        assert_eq!(
            count_of(&data),
            Counts { lines: 0, words: 1, runes: 8193, bad_runes: 0, chars: 8197 }
        );

        // A bad sequence across it, the lead the buffer's last byte: one
        // bad rune, and the `z` after it still inside the `a`'s word.
        let mut data = vec![b'a'; 8191];
        data.extend_from_slice(b"\xed\xa0\x80z");
        assert_eq!(
            count_of(&data),
            Counts { lines: 0, words: 1, runes: 8193, bad_runes: 1, chars: 8195 }
        );

        // And one the buffer's end cuts off, at the input's end too.
        let mut data = vec![b'a'; 8191];
        data.extend_from_slice(b"\xe6\x97");
        assert_eq!(
            count_of(&data),
            Counts { lines: 0, words: 1, runes: 8191, bad_runes: 0, chars: 8193 }
        );
    }

    /// A space is what the C's `isspacerune` says: Unicode's white space
    /// as its 6.2.0 tables read it — two characters more than today's.
    #[test]
    fn a_space_is_what_the_c_says() {
        // The no-break space, the em space, the line separator.
        for (text, chars) in [("a\u{a0}b", 4), ("a\u{2003}b", 5), ("a\u{85}b", 4)] {
            assert_eq!(
                count_of(text.as_bytes()),
                Counts { lines: 0, words: 2, runes: 3, bad_runes: 0, chars },
                "{text:?}"
            );
        }
        // U+180E and U+FEFF: spaces to the C's tables, no longer white
        // space.
        for text in ["a\u{180e}b", "a\u{feff}b"] {
            assert_eq!(
                count_of(text.as_bytes()),
                Counts { lines: 0, words: 2, runes: 3, bad_runes: 0, chars: 5 },
                "{text:?}"
            );
        }
        // The zero-width space never was one.
        assert_eq!(
            count_of("a\u{200b}b".as_bytes()),
            Counts { lines: 0, words: 1, runes: 3, bad_runes: 0, chars: 5 }
        );
    }

    /// A line of the report: the chosen counts in seven columns, in the
    /// order of the letters, then the name.
    #[test]
    fn a_line_says_the_chosen_counts_in_seven_columns() {
        let counts = Counts { lines: 3, words: 5, runes: 0, bad_runes: 0, chars: 42 };

        let mut out = Vec::new();
        report(&mut out, counts, Options::DEFAULT, None).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "      3       5      42\n");

        let mut out = Vec::new();
        report(&mut out, counts, Options::DEFAULT, Some("f")).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "      3       5      42 f\n");

        let all = Options { lines: true, words: true, runes: true, bad_runes: true, chars: true };
        let mut out = Vec::new();
        report(
            &mut out,
            Counts { lines: 1, words: 2, runes: 4, bad_runes: 8, chars: 1234567 },
            all,
            Some("total"),
        )
        .unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "      1       2       4       8 1234567 total\n"
        );

        let mut out = Vec::new();
        report(&mut out, counts, Options { runes: true, ..Options::NONE }, None).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "      0\n");
    }

    /// The standard input when no file is named, and no name on the line.
    #[test]
    fn the_input_when_no_file_is_named() {
        let (code, stdout, stderr) = call(&[], "a b\n", &[]).unwrap();
        assert_eq!(stdout, "      1       2       4\n");
        assert_eq!(stderr, "");
        assert_eq!(code, ExitCode::SUCCESS);

        assert_eq!(call(&[], "", &[]).unwrap().1, "      0       0       0\n");
    }

    /// A line a file, and a total when there are several.
    #[test]
    fn a_line_a_file_and_a_total() {
        let (code, stdout, _) =
            call(&["one", "two"], "", &[("one", b"x\n"), ("two", b"y z\n")]).unwrap();
        assert_eq!(
            stdout,
            "      1       1       2 one\n      1       2       4 two\n      2       3       6 total\n"
        );
        assert_eq!(code, ExitCode::SUCCESS);

        // One file, no total; the letters choose the columns.
        let (_, stdout, _) = call(&["-w", "--", "one"], "", &[("one", b"x\n")]).unwrap();
        assert_eq!(stdout, "      1 one\n");
        let (_, stdout, _) = call(&["-rbl", "one"], "", &[("one", b"x\xc3\xa9\n")]).unwrap();
        assert_eq!(stdout, "      1       3       0 one\n");
    }

    /// A file that cannot be opened is said — as the C's `perror` says
    /// it, the name and the error — the rest are counted, the total
    /// without it, and the exit fails.
    #[test]
    fn a_file_that_cannot_be_opened() {
        let (code, stdout, stderr) = call(&["one", "gone"], "", &[("one", b"x\n")]).unwrap();
        assert_eq!(stdout, "      1       1       2 one\n      1       1       2 total\n");
        assert_eq!(stderr, "gone: no such file\n");
        assert_eq!(code, ExitCode::FAILURE);
    }

    /// An unknown letter says the usage and fails, counting nothing.
    #[test]
    fn an_unknown_letter_says_the_usage() {
        let (code, stdout, stderr) = call(&["-q", "one"], "", &[("one", b"x\n")]).unwrap();
        assert_eq!(stdout, "");
        assert_eq!(stderr, "Usage: wc [-lwrbc] [file ...]\n");
        assert_eq!(code, ExitCode::FAILURE);
    }

    /// A stream that fails is the error, not a panic.
    #[test]
    fn a_failed_stream_is_the_error() {
        struct Shut;
        impl Write for Shut {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "shut"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let error = run(&[], "".as_bytes(), &mut Memory::default(), Shut, Vec::new())
            .expect_err("stdout is shut");
        assert_eq!(error.to_string(), "wc: shut");
    }
}
