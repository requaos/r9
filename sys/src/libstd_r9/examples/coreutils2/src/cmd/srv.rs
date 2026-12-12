//! `srv` — post or mount a file server (`srv(1)`).
//!
//! `-e` runs a command whose standard input and output are the 9P
//! conversation; the conversation is posted under `/srv` and, with
//! `-m`, mounted.

use std::io::Write;

#[derive(Clone, Copy, Default)]
pub struct Flags {
    pub after: bool,
    pub before: bool,
    pub create: bool,
    pub cache: bool,
    pub mount: bool,
    pub quiet: bool,
    pub noauth: bool,
    pub exec: bool,
}

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let (flags, operands) = match parse(args) {
        Ok(parsed) => parsed,
        Err(message) => {
            let _ = writeln!(err, "{message}");
            return 2;
        }
    };
    if operands.is_empty() {
        let _ = writeln!(err, "usage: srv [-abcCm] [net!]host [srvname [mtpt]]");
        let _ = writeln!(err, "    or srv -e [-abcCm] command [srvname [mtpt]]");
        return 2;
    }
    let name = operands.get(1).map(String::as_str).unwrap_or("srv");
    let mountpoint = operands.get(2).map(String::as_str);
    match serve(flags, &operands[0], name, mountpoint) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "srv: {error}");
            1
        }
    }
}

fn parse(args: &[String]) -> Result<(Flags, Vec<String>), &'static str> {
    let mut flags = Flags::default();
    let mut operands = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'a' => {
                        flags.after = true;
                        flags.mount = true;
                    }
                    'b' => {
                        flags.before = true;
                        flags.mount = true;
                    }
                    'c' => {
                        flags.create = true;
                        flags.mount = true;
                    }
                    'C' => {
                        flags.cache = true;
                        flags.mount = true;
                    }
                    'm' => flags.mount = true,
                    'q' => flags.quiet = true,
                    'n' => flags.noauth = true,
                    'e' => flags.exec = true,
                    'r' => {}
                    's' => {
                        index += 1;
                        let _ = args.get(index).ok_or("srv: -s needs a value")?;
                    }
                    _ => return Err("usage: srv [-abcCm] [net!]host [srvname [mtpt]]"),
                }
            }
        } else {
            operands.push(argument.clone());
        }
        index += 1;
    }
    Ok((flags, operands))
}

#[cfg(target_os = "r9")]
fn serve(
    flags: Flags,
    command: &str,
    name: &str,
    mountpoint: Option<&str>,
) -> Result<(), String> {
    use std::os::fd::AsFd;
    use std::os::r9::{MountFlags, mount, post_service};
    use std::path::Path;
    use std::process::{Command, Stdio};

    if !flags.exec {
        return Err("dialing a host is not in this build; use -e".into());
    }
    let (server_end, speaker) = std::io::pipe().map_err(|error| error.to_string())?;
    let child_stdin = server_end.try_clone().map_err(|error| error.to_string())?;
    let child_stdout = server_end;
    let mut child = Command::new("/bin/rc")
        .args(["-c", command])
        .stdin(Stdio::from(child_stdin))
        .stdout(Stdio::from(child_stdout))
        .spawn()
        .map_err(|error| error.to_string())?;
    let _posting = post_service(name, speaker.as_fd()).map_err(|error| error.to_string())?;
    if flags.mount {
        let mountpoint = mountpoint.unwrap_or("/n/srv");
        let mut mount_flags = if flags.after {
            MountFlags::MAFTER
        } else if flags.before {
            MountFlags::MBEFORE
        } else {
            MountFlags::MREPL
        };
        if flags.create {
            mount_flags = mount_flags.union(MountFlags::MCREATE);
        }
        if flags.cache {
            mount_flags = mount_flags.union(MountFlags::MCACHE);
        }
        mount(speaker.as_fd(), None, Path::new(mountpoint), mount_flags, "")
            .map_err(|error| error.to_string())?;
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("command exited {:?}", status.code()))
    }
}

#[cfg(not(target_os = "r9"))]
fn serve(
    flags: Flags,
    _command: &str,
    _name: &str,
    _mountpoint: Option<&str>,
) -> Result<(), String> {
    let _ = flags;
    Err("posting a service is an r9 target's".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn mount_flags_are_the_donors() {
        let (flags, operands) = parse(&args(&["-abc", "-m", "host", "name", "/n/x"])).unwrap();
        assert!(flags.after && flags.before && flags.create && flags.mount);
        assert_eq!(operands, vec!["host", "name", "/n/x"]);
        assert!(parse(&args(&["-z"])).is_err());
    }

    #[test]
    fn the_host_refuses_to_serve_but_parses() {
        assert_eq!(run(&args(&[]), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["-e", "cat"]), &mut Vec::new()), 1);
        assert_eq!(run(&args(&["-s"]), &mut Vec::new()), 2);
    }
}
