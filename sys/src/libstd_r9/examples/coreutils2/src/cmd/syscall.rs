//! `syscall` — Plan 9's system-call table (`syscall(1)`).
//!
//! A safe program cannot make an arbitrary kernel call, so this lists
//! the calls and refuses an invocation by name or number.

use std::io::Write;

const CALLS: &[(&str, &str)] = &[
    ("open", "fd = open(name, mode)"),
    ("create", "fd = create(name, mode, perm)"),
    ("read", "n = read(fd, buf, count)"),
    ("write", "n = write(fd, buf, count)"),
    ("close", "close(fd)"),
    ("seek", "off = seek(fd, off, whence)"),
    ("stat", "n = stat(name, buf, count)"),
    ("wstat", "n = wstat(name, buf, count)"),
    ("fstat", "n = fstat(fd, buf, count)"),
    ("bind", "bind(name, old, flags)"),
    ("mount", "mount(fd, afd, old, flags, aname)"),
    ("unmount", "unmount(name, old)"),
    ("rfork", "rfork(flags)"),
    ("exec", "exec(name, argv)"),
    ("await", "n = await(buf)"),
    ("pipe", "pipe(fd)"),
    ("dup", "dup(old, new)"),
    ("chdir", "chdir(name)"),
    ("brk_", "brk_(addr)"),
    ("sleep", "sleep(ms)"),
    ("notify", "notify(handler)"),
    ("noted", "noted(action)"),
    ("alarm", "alarm(ms)"),
    ("rendezvous", "rendezvous(tag, value)"),
    ("semacquire", "semacquire(sem)"),
    ("semrelease", "semrelease(sem)"),
    ("segattach", "segattach(attr, class, addr, len)"),
    ("segfree", "segfree(addr, len)"),
];

pub fn run(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    if args.is_empty() || args.iter().all(|argument| argument == "-l") {
        for (name, signature) in CALLS {
            let _ = writeln!(out, "{name}: {signature}");
        }
        return 0;
    }
    if args[0].starts_with('-') {
        let _ = writeln!(err, "usage: syscall [-l] [name [args...]]");
        return 2;
    }
    let requested = &args[0];
    if CALLS.iter().any(|(name, _)| name == requested) {
        let _ = writeln!(
            err,
            "syscall: {requested}: the call is not made from safe code; the std's own interface is"
        );
        1
    } else {
        let _ = writeln!(err, "syscall: unknown call {requested}");
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_printable_and_calls_are_refused() {
        let mut out = Vec::new();
        assert_eq!(run(&["-l".into()], &mut out, &mut Vec::new()), 0);
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("bind: bind(name, old, flags)"));
        assert!(text.contains("await:"));
        let mut err = Vec::new();
        assert_eq!(run(&["open".into()], &mut Vec::new(), &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("not made from safe code"));
        assert_eq!(run(&["bogus".into()], &mut Vec::new(), &mut Vec::new()), 1);
    }
}
