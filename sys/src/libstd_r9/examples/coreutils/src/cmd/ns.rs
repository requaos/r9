//! `ns` — display a name space (`ns(1)`).
//!
//! Reads `/proc/<pid>/ns` and rewrites each line as the rc command that
//! would make it.  Unless `-r`, a mount of `/net/<net>/<port>/data` is
//! shown as the connection it is, `net!remote`.

use std::io::Write;
use std::path::Path;

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    run_in(Path::new("/proc"), std::process::id(), args, out, err)
}

pub fn run_in(
    proc_root: &Path,
    default_pid: u32,
    args: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut raw = false;
    let mut pid = default_pid;
    for argument in args {
        if argument == "-r" {
            raw = true;
        } else if argument.starts_with('-') && argument.len() > 1 {
            let _ = writeln!(err, "usage: ns [-r] [pid]");
            return 2;
        } else {
            match argument.parse::<u32>() {
                Ok(value) if value != 0 => pid = value,
                _ => {
                    let _ = writeln!(err, "usage: ns [-r] [pid]");
                    return 2;
                }
            }
        }
    }
    let path = proc_root.join(pid.to_string()).join("ns");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            let _ = writeln!(err, "ns: open {}: {error}", path.display());
            return 2;
        }
    };
    match format_ns(&text, raw, Path::new("/net")) {
        Ok(answer) => {
            if out.write_all(answer.as_bytes()).is_err() {
                1
            } else {
                0
            }
        }
        Err(error) => {
            let _ = writeln!(err, "ns: {error}");
            2
        }
    }
}

/// Rewrite an ns file; `net_root` is where the network conversations
/// live (the real `/net` in service, a fixture in tests).
pub fn format_ns(text: &str, raw: bool, net_root: &Path) -> Result<String, String> {
    let mut out = String::new();
    for (number, line) in text.lines().enumerate() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.is_empty() {
            continue;
        }
        let (cmd, flag, new, old, spec) = match fields.len() {
            2 if fields[0] == "cd" => {
                out.push_str(&format!("cd {}\n", quote(fields[1])));
                continue;
            }
            3 => (fields[0], "", fields[1], fields[2], ""),
            4 if fields[1].starts_with('-') => (fields[0], fields[1], fields[2], fields[3], ""),
            4 => (fields[0], "", fields[1], fields[2], fields[3]),
            5 => (fields[0], fields[1], fields[2], fields[3], fields[4]),
            _ => return Err(format!("unrecognized ns format on line {}", number + 1)),
        };
        let new = if !raw && cmd == "mount" {
            translate_mount(new, net_root).unwrap_or_else(|| new.to_string())
        } else {
            new.to_string()
        };
        out.push_str(&format!("{} {} {} {} {}\n", cmd, flag, quote(&new), quote(old), quote(spec)));
    }
    Ok(out)
}

fn translate_mount(path: &str, net_root: &Path) -> Option<String> {
    let rest = path.strip_prefix("/net/")?;
    let mut parts = rest.splitn(3, '/');
    let net = parts.next()?;
    let port = parts.next()?;
    if parts.next()? != "data" {
        return None;
    }
    let remote = std::fs::read_to_string(net_root.join(net).join(port).join("remote")).ok()?;
    let remote = remote.trim_end_matches('\n');
    if remote.is_empty() || remote.len() > 256 {
        return None;
    }
    Some(format!("{net}!{remote}"))
}

/// Plan 9's `quote`: a word the rc lexer reads back as itself.  A quote
/// inside is doubled, as `'` ends and restarts a quoted run.
fn quote(word: &str) -> String {
    if !word.chars().any(|ch| matches!(ch, ' ' | '\'' | '\\' | '\t' | '#' | '$')) {
        return word.to_string();
    }
    let mut out = String::from("'");
    for ch in word.chars() {
        if ch == '\'' {
            out.push('\'');
        }
        out.push(ch);
    }
    out.push('\'');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn lines_are_reordered_and_quoted() {
        let ns = "cd /n/x\nbind -b /a /b\nmount /c /d spec\n";
        let text = format_ns(ns, true, Path::new("/net")).unwrap();
        assert_eq!(text, "cd /n/x\nbind -b /a /b \nmount  /c /d spec\n");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it''s'");
        assert_eq!(quote("plain"), "plain");
    }

    #[test]
    fn a_network_mount_becomes_its_remote() {
        let net = crate::text::scratch("ns-net");
        std::fs::create_dir_all(net.join("tcp/7")).unwrap();
        std::fs::write(net.join("tcp/7/remote"), "1.2.3.4\n").unwrap();
        let text = format_ns("mount /net/tcp/7/data /mnt tcp\n", false, &net).unwrap();
        assert_eq!(text, "mount  tcp!1.2.3.4 /mnt tcp\n");
        let text = format_ns("mount /net/tcp/7/data /mnt tcp\n", true, &net).unwrap();
        assert_eq!(text, "mount  /net/tcp/7/data /mnt tcp\n");
        crate::text::remove_scratch(&net);
    }

    #[test]
    fn a_fake_proc_serves_self_and_a_named_pid() {
        let root = crate::text::scratch("ns-proc");
        std::fs::create_dir_all(root.join("42")).unwrap();
        std::fs::write(root.join("42/ns"), b"cd /tmp\n").unwrap();
        let mut out = Vec::new();
        let mut err = Vec::new();
        assert_eq!(run_in(&root, 42, &args(&[]), &mut out, &mut err), 0);
        assert_eq!(out, b"cd /tmp\n");
        let mut out = Vec::new();
        assert_eq!(run_in(&root, 42, &args(&["42"]), &mut out, &mut err), 0);
        assert_eq!(out, b"cd /tmp\n");
        assert_eq!(run_in(&root, 42, &args(&["0"]), &mut Vec::new(), &mut err), 2);
        assert_eq!(run_in(&root, 42, &args(&["99"]), &mut Vec::new(), &mut err), 2);
        crate::text::remove_scratch(&root);
    }
}
