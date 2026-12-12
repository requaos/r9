//! Plan 9's quoted strings (quote(2), `%q`) and libc's `tokenize`: the
//! form rc reads, the form the control files take, and the split between.
//!
//! A quoted string is in single quotes, a quote inside it doubled:
//! `Don't worry!` is `'Don''t worry!'`, and the empty string is `''`.  A
//! string needs no quotes when it holds no quote, blank or control
//! character, and [`quote`] leaves that one as it is.  rc reads more
//! characters specially (`#`, `|`, `$`, `;`, …), so a word written FOR rc
//! goes through [`quote_rc`], which quotes those too (libc's
//! `needsrcquote`).
//!
//! [`tokenize`] splits a line into words the way libc's `tokenize` does —
//! on space, tab, return and newline; a single quote opens a quoted run
//! in which separators are literal and `''` is one quote — with one
//! difference: a quote left open is [`Unterminated`], where the C reads
//! the word on to the end of the line.

use std::borrow::Cow;
use std::fmt;

/// What libc's `tokenize` splits on.
const SEPARATORS: [char; 4] = [' ', '\t', '\r', '\n'];

/// The characters rc(1) reads specially, beyond the blanks and the quote
/// (libc's `needsrcquote`).
const RC_SPECIAL: &str = "`^#*[]=|\\?${}()'<>&;";

/// A quote that no quote closed: where it opens, as a byte offset into
/// the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unterminated {
    /// The byte offset of the quote left open — the first of the run, if
    /// several were open.
    pub at: usize,
}

impl fmt::Display for Unterminated {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unterminated quoted string at byte {}", self.at)
    }
}

impl std::error::Error for Unterminated {}

/// The words of a line, as libc's `tokenize` splits it: on blanks and
/// line ends, a single quote opening a quoted run and a doubled quote
/// being one quote (`'foo''bar'` is `foo'bar`).  An empty quoted run is
/// a word (`''` is the empty word).
pub fn tokenize(line: &str) -> Result<Vec<String>, Unterminated> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quoting = false;
    let mut opened = 0;
    let mut at = 0;
    while at < line.len() {
        let c = line[at..].chars().next().expect("at is a char boundary");
        let after = at + c.len_utf8();
        if quoting {
            if c == '\'' {
                if line[after..].starts_with('\'') {
                    // A doubled quote is one quote, inside the run.
                    word.push('\'');
                    at = after + 1;
                    continue;
                }
                // Any other quote closes the run.
                quoting = false;
            } else {
                word.push(c);
            }
        } else if c == '\'' {
            quoting = true;
            opened = at;
            in_word = true;
        } else if SEPARATORS.contains(&c) {
            if in_word {
                words.push(std::mem::take(&mut word));
                in_word = false;
            }
        } else {
            word.push(c);
            in_word = true;
        }
        at = after;
    }
    if quoting {
        return Err(Unterminated { at: opened });
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// `%q`'s rule (quote(2)): a quote, a blank or a control character.
fn needs_quotes(c: char) -> bool {
    c <= ' ' || c == '\''
}

/// rc's rule: a character special to rc too.
fn needs_quotes_rc(c: char) -> bool {
    needs_quotes(c) || RC_SPECIAL.contains(c)
}

/// In single quotes, each quote doubled.
fn quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            out.push('\'');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// `s` in the form [`tokenize`] reads back as one word — `%q` (quote(2)):
/// unchanged when it holds no quote, blank or control character, and in
/// single quotes with each quote doubled otherwise.  The empty string is
/// two quotes.
pub fn quote(s: &str) -> Cow<'_, str> {
    if s.is_empty() || s.chars().any(needs_quotes) {
        Cow::Owned(quoted(s))
    } else {
        Cow::Borrowed(s)
    }
}

/// [`quote`] for a word rc(1) will read: the characters special to rc
/// are quoted too.
pub fn quote_rc(s: &str) -> Cow<'_, str> {
    if s.is_empty() || s.chars().any(needs_quotes_rc) {
        Cow::Owned(quoted(s))
    } else {
        Cow::Borrowed(s)
    }
}

/// `%q` over bytes: the same rule as [`quote_rc`], for a word that need
/// not be UTF-8 (`ls`, `rc`).  A byte is quoted when it is a blank or a
/// control (`<= ' '`) or one of `needsrcquote`'s; a byte at or above
/// `0x80` is not special to rc and is left as it is, as the C's
/// `utfrune` leaves an undecodable one.
pub fn quote_rc_bytes(word: &[u8]) -> Cow<'_, [u8]> {
    if word.is_empty() || word.iter().any(|&b| needs_quotes_rc_byte(b)) {
        let mut out = Vec::with_capacity(word.len() + 2);
        out.push(b'\'');
        for &b in word {
            if b == b'\'' {
                out.push(b'\'');
            }
            out.push(b);
        }
        out.push(b'\'');
        Cow::Owned(out)
    } else {
        Cow::Borrowed(word)
    }
}

/// `needsrcquote` over a byte: a blank or control, or one of `RC_SPECIAL`.
fn needs_quotes_rc_byte(b: u8) -> bool {
    b <= b' ' || RC_SPECIAL.as_bytes().contains(&b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        tokenize(line).expect("every quote is closed")
    }

    #[test]
    fn words_are_split_on_blanks_and_line_ends() {
        assert_eq!(words("a b\tc\r\nd  e"), ["a", "b", "c", "d", "e"]);
        assert_eq!(words("  one  "), ["one"]);
        assert!(words("").is_empty());
        assert!(words(" \t\r\n").is_empty());
    }

    #[test]
    fn a_quote_groups_and_a_doubled_quote_is_one_quote() {
        assert_eq!(words("'foo''bar'"), ["foo'bar"]);
        assert_eq!(words("'foo bar' baz"), ["foo bar", "baz"]);
        assert_eq!(words("a'b c'd"), ["ab cd"]);
        assert_eq!(words("''"), [""]);
        assert_eq!(words("''''"), ["'"]);
        assert_eq!(words("a''b"), ["ab"]);
        // `''` inside a run is one quote, as it is to rc — never two runs joined.
        assert_eq!(words("'a b''c d' x"), ["a b'c d", "x"]);
        assert_eq!(words("word 'x  y'\tz"), ["word", "x  y", "z"]);
    }

    #[test]
    fn a_quote_left_open_is_an_error_at_the_quote() {
        assert_eq!(tokenize("'abc"), Err(Unterminated { at: 0 }));
        assert_eq!(tokenize("a 'b c"), Err(Unterminated { at: 2 }));
        assert_eq!(tokenize("a'b"), Err(Unterminated { at: 1 }));
        // Five quotes: a doubled pair, a doubled pair, one open.
        assert_eq!(tokenize("'''''"), Err(Unterminated { at: 0 }));
        assert_eq!(tokenize("''''''"), Ok(vec!["''".to_string()]));
        assert_eq!(Unterminated { at: 2 }.to_string(), "unterminated quoted string at byte 2");
    }

    #[test]
    fn a_word_needs_quotes_for_a_blank_a_control_character_or_a_quote() {
        assert_eq!(quote("hello"), "hello");
        assert!(matches!(quote("hello"), Cow::Borrowed(_)));
        assert_eq!(quote(""), "''");
        assert_eq!(quote("hello world"), "'hello world'");
        assert_eq!(quote("Don't worry!"), "'Don''t worry!'");
        assert_eq!(quote("a\tb"), "'a\tb'");
        assert_eq!(quote("a\nb"), "'a\nb'");
        assert_eq!(quote("a\u{0}b"), "'a\u{0}b'");
        assert_eq!(quote("日本語"), "日本語");
        assert_eq!(quote("a|b"), "a|b", "a pipe is nothing to %q");
    }

    #[test]
    fn rc_quotes_its_own_special_characters_too() {
        assert_eq!(quote_rc("a|b"), "'a|b'");
        assert_eq!(quote_rc("$x"), "'$x'");
        assert_eq!(quote_rc("#c/cons"), "'#c/cons'");
        assert_eq!(quote_rc("a b'c"), "'a b''c'");
        assert_eq!(quote_rc("abc"), "abc");
        assert!(matches!(quote_rc("abc"), Cow::Borrowed(_)));
        assert_eq!(quote_rc("/amd64/bin/rc"), "/amd64/bin/rc");
        for special in RC_SPECIAL.chars() {
            // The quote comes doubled inside its own quotes, as always.
            let spelled = if special == '\'' { "''".to_string() } else { special.to_string() };
            assert_eq!(quote_rc(&format!("a{special}b")), format!("'a{spelled}b'"), "{special:?}");
        }
    }

    #[test]
    fn every_quoted_word_reads_back_as_itself() {
        let every = [
            "",
            "a",
            "hello world",
            "Don't worry!",
            "a\tb",
            "x\ny",
            "'quoted'",
            "日本語",
            "a''b",
            "$home",
            "#c/cons",
            "a|b;c",
            "it's",
        ];
        for word in every {
            assert_eq!(tokenize(&quote(word)), Ok(vec![word.to_string()]), "%q: {word:?}");
            assert_eq!(tokenize(&quote_rc(word)), Ok(vec![word.to_string()]), "for rc: {word:?}");
        }
        let line = format!("{} {}", quote("two words"), quote_rc("a|b"));
        assert_eq!(tokenize(&line), Ok(vec!["two words".to_string(), "a|b".to_string()]));
    }

    /// The use: a conversation's control line and a wait message.
    #[test]
    fn a_control_line_reads_back() {
        assert_eq!(words("'127.0.0.1!80' announce"), ["127.0.0.1!80", "announce"]);
        assert_eq!(words("0 pid 4242 'it''s a message'"), ["0", "pid", "4242", "it's a message"]);
    }

    /// `%q` over bytes quotes exactly `needsrcquote`'s set and the
    /// blanks and controls, and borrows everything else — including a
    /// byte that is not UTF-8.
    #[test]
    fn bytes_are_quoted_by_the_same_rule() {
        fn q(word: &[u8]) -> Vec<u8> {
            quote_rc_bytes(word).into_owned()
        }
        assert_eq!(q(b"abc"), b"abc");
        assert!(matches!(quote_rc_bytes(b"abc"), Cow::Borrowed(_)));
        assert_eq!(q(b""), b"''");
        assert_eq!(q(b"a b"), b"'a b'");
        assert_eq!(q(b"a\tb"), b"'a\tb'");
        assert_eq!(q(b"a\x00b"), b"'a\x00b'");
        assert_eq!(q(b"Don't"), b"'Don''t'");
        assert_eq!(q(b"/amd64/bin/rc"), b"/amd64/bin/rc");
        assert_eq!(q(b"\xff\xfe"), b"\xff\xfe", "a byte above ASCII is not special to rc");
        assert!(matches!(quote_rc_bytes(b"\xff\xfe"), Cow::Borrowed(_)));
        for special in RC_SPECIAL.bytes() {
            let spelled: &[u8] = if special == b'\'' { b"''" } else { &[special] };
            let mut want = vec![b'\''];
            want.extend_from_slice(b"a");
            want.extend_from_slice(spelled);
            want.extend_from_slice(b"b");
            want.push(b'\'');
            let mut have = b"a".to_vec();
            have.push(special);
            have.extend_from_slice(b"b");
            assert_eq!(q(&have), want, "{special:#04x}");
        }
    }
}
