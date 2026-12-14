//! The multi-call dispatch: `argv[0]`, a probe name, and `-l`.
#![forbid(unsafe_code)]

/// What `argv` asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invocation {
    /// `-l`/`--list`: print [`PROBES`](crate::PROBES).
    List,
    /// A named probe and its operands.
    Run { probe: String, args: Vec<String> },
    /// No probe named.
    Usage,
    /// A name no probe answers to.
    Unknown(String),
}

/// Parse `argv`, `argv[0]` included.
///
/// A program run under a probe's own name is that probe; otherwise the
/// first argument names it.  The C probes were staged under their own
/// names, and the multi-call binary is also reachable as
/// `gateprobes <probe>`; both spellings are the same call.  A repeated
/// probe word (`fpprobe fpprobe -e`, the exec leg's self-call) is folded.
pub fn parse(argv: &[String]) -> Invocation {
    let invoked = argv.first().map(|name| basename(name)).unwrap_or("gateprobes");
    let rest = &argv[1..];
    if let Some(probe) = crate::canonical(invoked) {
        if let Some(internal) =
            rest.first().filter(|first| crate::INTERNAL.contains(&first.as_str()))
        {
            return Invocation::Run { probe: internal.clone(), args: rest[1..].to_vec() };
        }
        let rest = match rest.first() {
            Some(first) if first == invoked => &rest[1..],
            _ => rest,
        };
        return Invocation::Run { probe: probe.to_string(), args: rest.to_vec() };
    }
    match rest.first().map(String::as_str) {
        Some("-l") | Some("--list") => Invocation::List,
        Some(name) if crate::is_known(name) => {
            let probe = crate::canonical(name).unwrap_or(name).to_string();
            let args = match rest.get(1) {
                Some(again) if again == name => rest[2..].to_vec(),
                _ => rest[1..].to_vec(),
            };
            Invocation::Run { probe, args }
        }
        Some(other) => Invocation::Unknown(other.to_string()),
        None => Invocation::Usage,
    }
}

/// The last non-empty path component, as `argv[0]` carries it.
pub fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

/// One parsed short flag and its value, where it takes one.
pub type Flag = (char, Option<String>);

/// Plan 9 `ARGBEGIN`'s short flags, one letter at a time (`-lfp`, `-l -f`).
/// A flag that takes a value consumes the rest of its word or the next
/// argument.  Returns the flags in order and the operands.
pub fn short_flags(
    args: &[String],
    takes_value: &[char],
) -> Result<(Vec<Flag>, Vec<String>), String> {
    let mut flags = Vec::new();
    let mut operands = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let word = &args[i];
        if word == "--" {
            operands.extend_from_slice(&args[i + 1..]);
            break;
        }
        if let Some(body) = word.strip_prefix('-').filter(|body| !body.is_empty()) {
            let mut chars = body.char_indices().peekable();
            while let Some((at, flag)) = chars.next() {
                if takes_value.contains(&flag) {
                    let value = if let Some((_next, _)) = chars.peek() {
                        body[at + flag.len_utf8()..].to_string()
                    } else {
                        i += 1;
                        match args.get(i) {
                            Some(value) => value.clone(),
                            None => return Err(format!("-{flag} needs a value")),
                        }
                    };
                    flags.push((flag, Some(value)));
                    break;
                }
                flags.push((flag, None));
            }
        } else {
            operands.push(word.clone());
        }
        i += 1;
    }
    Ok((flags, operands))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn the_program_name_is_the_probe_name() {
        assert_eq!(
            parse(&argv(&["/bin/tcpecho"])),
            Invocation::Run { probe: "tcpecho".into(), args: vec![] }
        );
        assert_eq!(
            parse(&argv(&["tcpblast", "10.0.0.1", "7", "3"])),
            Invocation::Run { probe: "tcpblast".into(), args: argv(&["10.0.0.1", "7", "3"]) }
        );
    }

    #[test]
    fn the_binary_names_the_probe_first() {
        assert_eq!(
            parse(&argv(&["gateprobes", "fpprobe", "-n", "2"])),
            Invocation::Run { probe: "fpprobe".into(), args: argv(&["-n", "2"]) }
        );
        assert_eq!(parse(&argv(&["gateprobes", "-l"])), Invocation::List);
        assert_eq!(parse(&argv(&["gateprobes"])), Invocation::Usage);
        assert_eq!(parse(&argv(&["gateprobes", "nope"])), Invocation::Unknown("nope".into()));
    }

    #[test]
    fn a_staged_probe_still_reaches_its_internal_arm() {
        assert_eq!(
            parse(&argv(&["/smokefork", "smokefork-child"])),
            Invocation::Run { probe: "smokefork-child".into(), args: vec![] }
        );
        assert_eq!(
            parse(&argv(&["/bin/rcloseprobe", "rcloseprobe-exit-child", "/srv/x"])),
            Invocation::Run { probe: "rcloseprobe-exit-child".into(), args: argv(&["/srv/x"]) }
        );
    }

    /// The create arm's self-call names the probe before `-C`, and the fold
    /// leaves `-C` and the three fds: the shape `cexecprobe` dispatches on.
    #[test]
    fn the_cexec_create_self_call_keeps_its_three_fds() {
        assert_eq!(
            parse(&argv(&["/bin/cexecprobe", "cexecprobe", "-C", "5", "6", "7"])),
            Invocation::Run { probe: "cexecprobe".into(), args: argv(&["-C", "5", "6", "7"]) }
        );
    }

    #[test]
    fn the_h_prefixed_staging_names_answer() {
        assert_eq!(
            parse(&argv(&["/amd64/bin/hauthprobe", "127.0.0.1", "DEMO", "bootes", "norbert"])),
            Invocation::Run {
                probe: "authprobe".into(),
                args: argv(&["127.0.0.1", "DEMO", "bootes", "norbert"]),
            }
        );
        assert_eq!(
            parse(&argv(&["gateprobes", "hsvctcpecho", "-c", "tcp!127.0.0.1!567"])),
            Invocation::Run {
                probe: "svctcpecho".into(),
                args: argv(&["-c", "tcp!127.0.0.1!567"]),
            }
        );
        assert_eq!(
            parse(&argv(&["/arm64/bin/hdisktest", "/tmp/diskimg"])),
            Invocation::Run { probe: "disktest".into(), args: argv(&["/tmp/diskimg"]) }
        );
        assert_eq!(
            parse(&argv(&["/arm64/bin/htdraw", "0", "0", "8", "8", "32"])),
            Invocation::Run { probe: "tdraw".into(), args: argv(&["0", "0", "8", "8", "32"]) }
        );
        assert_eq!(
            parse(&argv(&["gateprobes", "hdisktest", "/tmp/diskimg"])),
            Invocation::Run { probe: "disktest".into(), args: argv(&["/tmp/diskimg"]) }
        );
        assert_eq!(
            parse(&argv(&["gateprobes", "tdraw", "0", "0", "8", "8", "32"])),
            Invocation::Run { probe: "tdraw".into(), args: argv(&["0", "0", "8", "8", "32"]) }
        );
    }

    #[test]
    fn a_repeated_probe_word_is_folded() {
        assert_eq!(
            parse(&argv(&["fpprobe", "fpprobe", "-e"])),
            Invocation::Run { probe: "fpprobe".into(), args: argv(&["-e"]) }
        );
        assert_eq!(
            parse(&argv(&["gateprobes", "fpprobe", "fpprobe", "-e"])),
            Invocation::Run { probe: "fpprobe".into(), args: argv(&["-e"]) }
        );
    }

    #[test]
    fn basenames_and_short_flags() {
        assert_eq!(basename("/arm64/bin/brkprobe"), "brkprobe");
        assert_eq!(basename("brkprobe"), "brkprobe");
        assert_eq!(basename("/bin/"), "bin");
        let (flags, operands) = short_flags(&argv(&["-lfp", "x", "-n", "9", "y"]), &['n']).unwrap();
        assert_eq!(flags, vec![('l', None), ('f', None), ('p', None), ('n', Some("9".into())),]);
        assert_eq!(operands, argv(&["x", "y"]));
        assert!(short_flags(&argv(&["-n"]), &['n']).is_err());
    }
}
