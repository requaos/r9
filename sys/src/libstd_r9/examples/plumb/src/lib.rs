//! `plumb`: Harvey's `sys/src/cmd/plumb/plumb.c`. Its flags as the
//! donor's ARGBEGIN reads them; `main.rs` opens the port and sends.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use r9_plumb::{Plumbmsg, addattr, unpackattr};

/// The donor's usage line.
pub const USAGE: &str = "usage:  plumb [-p plumbfile] [-a 'attr=value ...'] [-s src] [-d dst] [-t type] [-w wdir] -i | data1";

/// What the command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opts {
    /// `-p`: the file written instead of the plumber's `send`.
    pub plumbfile: Option<String>,
    /// `-i`: the data is the standard input.
    pub input: bool,
    /// The message, its data aside.
    pub msg: Plumbmsg,
    /// One message's data per word.
    pub data: Vec<String>,
}

/// The flags of `args` (the command's name not among them), with `wdir`
/// the working directory; `None` is the donor's usage. Unknown flags are
/// passed over, as the donor's switch has no default.
pub fn parse(args: &[String], wdir: &str) -> Option<Opts> {
    let mut o = Opts {
        plumbfile: None,
        input: false,
        msg: Plumbmsg {
            src: b"plumb".to_vec(),
            wdir: wdir.as_bytes().to_vec(),
            r#type: b"text".to_vec(),
            ..Plumbmsg::default()
        },
        data: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() && args[i].starts_with('-') && args[i].len() > 1 {
        if args[i] == "--" {
            i += 1;
            break;
        }
        let flags: Vec<char> = args[i][1..].chars().collect();
        let mut j = 0;
        while j < flags.len() {
            let c = flags[j];
            j += 1;
            let mut argf = || -> Option<String> {
                let rest: String = flags[j..].iter().collect();
                j = flags.len();
                if !rest.is_empty() {
                    Some(rest)
                } else if i + 1 < args.len() {
                    i += 1;
                    Some(args[i].clone())
                } else {
                    None
                }
            };
            match c {
                'a' => addattr(&mut o.msg.attr, unpackattr(argf()?.as_bytes())),
                'd' => o.msg.dst = argf()?.into_bytes(),
                'i' => o.input = true,
                't' | 'k' => o.msg.r#type = argf()?.into_bytes(),
                'p' => o.plumbfile = Some(argf()?),
                's' => o.msg.src = argf()?.into_bytes(),
                'w' => o.msg.wdir = argf()?.into_bytes(),
                _ => {}
            }
        }
        i += 1;
    }
    o.data = args[i..].to_vec();
    if (o.input && !o.data.is_empty()) || (!o.input && o.data.is_empty()) {
        return None;
    }
    Some(o)
}

/// The messages the command sends: one per word, or with `-i` the input
/// as one, marked `action=showdata` unless it names an action.
pub fn messages(o: &Opts, input: Option<Vec<u8>>) -> Vec<Plumbmsg> {
    if o.input {
        let mut m = o.msg.clone();
        m.data = input.unwrap_or_default();
        if m.lookup("action").is_none() {
            addattr(&mut m.attr, unpackattr(b"action=showdata"));
        }
        return vec![m];
    }
    o.data
        .iter()
        .map(|d| {
            let mut m = o.msg.clone();
            m.data = d.as_bytes().to_vec();
            m
        })
        .collect()
}

/// Opens the `-p` file, or with `None` the plumber's `send`.
pub type Opener<'a> = dyn FnMut(Option<&str>) -> io::Result<Box<dyn Write>> + 'a;

/// Why the command stops: the exit string and what it prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub status: &'static str,
    pub message: String,
}

/// The donor's `main`: parse, open the `-p` file or the plumber's `send`
/// (`open(None)`), read the input for `-i`, and send.
pub fn run(
    args: &[String],
    wdir: &str,
    stdin: &mut dyn Read,
    open: &mut Opener<'_>,
) -> Result<(), Exit> {
    let exit = |status, message: String| Exit { status, message };
    let opts = parse(args, wdir).ok_or_else(|| exit("usage", USAGE.to_string()))?;
    let mut fd = open(opts.plumbfile.as_deref())
        .map_err(|e| exit("open", format!("plumb: can't open plumb file: {e}")))?;
    let input = if opts.input {
        let mut data = Vec::new();
        stdin
            .read_to_end(&mut data)
            .map_err(|e| exit("read", format!("plumb: i/o error on input: {e}")))?;
        Some(data)
    } else {
        None
    };
    for m in messages(&opts, input) {
        r9_plumb::send(&mut fd, &m)
            .map_err(|e| exit("error", format!("plumb: can't send message: {e}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_plumb::Plumbattr;
    use std::sync::{Arc, Mutex};

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|c| format!("{c:02x}")).collect()
    }

    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// `tests/golden/cli.out`: Harvey's plumb.c run over `cli.cases` with
    /// `-p <file>` first (by `plumber/tests/golden/oracle/cli.py`).
    #[test]
    fn the_command_line_is_harveys() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
        let cases = std::fs::read_to_string(dir.join("cli.cases")).unwrap();
        let want = std::fs::read_to_string(dir.join("cli.out")).unwrap();
        assert_eq!(cases.lines().count(), want.lines().count());
        for (n, (case, want)) in cases.lines().zip(want.lines()).enumerate() {
            let (a, i) = case.split_once(' ').unwrap();
            let mut argv = vec!["-p".to_string(), "OUT".to_string()];
            if !a.is_empty() {
                argv.extend(
                    unhex(a).split(|&b| b == 0).map(|w| String::from_utf8(w.to_vec()).unwrap()),
                );
            }
            let input = if i == "-" { Vec::new() } else { unhex(i) };
            let file = Arc::new(Mutex::new(Vec::new()));
            let mut open = |path: Option<&str>| -> io::Result<Box<dyn Write>> {
                match path {
                    Some("OUT") => Ok(Box::new(Shared(file.clone()))),
                    _ => Err(io::Error::new(io::ErrorKind::NotFound, "file does not exist")),
                }
            };
            let result = run(&argv, "/cwd", &mut &input[..], &mut open);
            let mut err = result.as_ref().err().map(|e| e.message.clone()).unwrap_or_default();
            if err.matches(':').count() >= 2 {
                err = err.split(':').take(2).collect::<Vec<_>>().join(":");
            }
            let got = format!(
                "exit={} out={} err={}",
                u8::from(result.is_err()),
                hex(&file.lock().unwrap()),
                hex(err.as_bytes())
            );
            assert_eq!(got, want, "case {}: {argv:?}", n + 1);
        }
    }

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|a| a.to_string()).collect()
    }

    #[test]
    fn flags_take_their_argument_joined_or_next() {
        let o =
            parse(&args(&["-dedit", "-s", "me", "-tx", "-w/tmp", "-a", "a=1 b='2 3'", "f"]), "/")
                .unwrap();
        assert_eq!(o.msg.dst, b"edit");
        assert_eq!(o.msg.src, b"me");
        assert_eq!(o.msg.r#type, b"x");
        assert_eq!(o.msg.wdir, b"/tmp");
        assert_eq!(o.msg.attr, [Plumbattr::new("a", "1"), Plumbattr::new("b", "2 3")]);
        assert_eq!(o.data, ["f"]);
    }

    #[test]
    fn usage_is_data_and_i_together_or_neither() {
        assert!(parse(&args(&["-i", "x"]), "/").is_none());
        assert!(parse(&args(&[]), "/").is_none());
        assert!(parse(&args(&["-d"]), "/").is_none());
        assert!(parse(&args(&["-i"]), "/").is_some());
        assert!(parse(&args(&["-z", "x"]), "/").is_some());
        assert_eq!(parse(&args(&["--", "-x"]), "/").unwrap().data, ["-x"]);
    }

    #[test]
    fn input_is_one_message_marked_showdata() {
        let o = parse(&args(&["-i"]), "/w").unwrap();
        let m = messages(&o, Some(b"body".to_vec()));
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].lookup("action"), Some(&b"showdata"[..]));
        let o = parse(&args(&["-i", "-a", "action=showfile"]), "/w").unwrap();
        assert_eq!(messages(&o, None)[0].attr, [Plumbattr::new("action", "showfile")]);
        let o = parse(&args(&["a", "b"]), "/w").unwrap();
        assert_eq!(messages(&o, None).len(), 2);
    }
}
