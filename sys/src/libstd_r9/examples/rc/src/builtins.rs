//! `plan9.c`'s `Builtin[]` and `simple.c`'s builtins: `cd`, `whatis`,
//! `eval`, `exec`, `exit`, `shift`, `wait`, `.`, `finit`, `flag` and
//! `rfork`, installed as a [`BuiltinHook`](crate::interp::BuiltinHook).
//!
//! The donor splits the eleven across two files: `simple.c` has the ones
//! that act on the interpreter's own state (`exec`, `wait`), `plan9.c`
//! the ones that are the operating system's (`cd`'s `/dev/wdir`,
//! `finit`'s `/env`, `rfork`'s call).  Here the whole table is one
//! `dispatch`, so a command is a builtin in one place and the pins read
//! it as one table.
//!
//! The exact words are the donor's, because a script or a gate reads
//! them: `Can't cd`, `NAME: not found`, `Usage: rfork [fnesFNEm]`,
//! `rc: rfork failed`, `rc: note: ...`.  A usage line the donor prints
//! with `pfmt(err, ...)` has no `rc: ` prefix; a `Xerror1` has one and
//! its status is `error`.

use r9_cmdlib::quote_rc_bytes;

use crate::ast;
use crate::interp::Flow;
use crate::interp::Interp;
use crate::startup;
use crate::sys::{
    Fd, OpenMode, RFCENVG, RFCFDG, RFCNAMEG, RFENVG, RFFDG, RFNAMEG, RFNOTEG, STDERR, STDOUT, Sys,
};
use crate::word::Vars;

/// The donor's `Builtin[]` (`plan9.c:35-48`), in its order.
pub const BUILTIN_NAMES: [&[u8]; 11] = [
    b"cd", b"whatis", b"eval", b"exec", b"exit", b"shift", b"wait", b".", b"finit", b"flag",
    b"rfork",
];

/// The builtin table's hook: `Some(flow)` when `words[0]` is one of the
/// eleven, `None` when the command is external.
pub fn dispatch<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Option<Flow> {
    let name = words.first()?;
    Some(match name.as_slice() {
        b"cd" => cd(interp, words),
        b"whatis" => whatis(interp, words),
        b"eval" => eval(interp, words),
        b"exec" => interp.exec_builtin(&words[1..]),
        b"exit" => exit(interp, words),
        b"shift" => shift(interp, words),
        b"wait" => interp.wait_builtin(&words[1..]),
        b"." => dot(interp, words),
        b"finit" => finit(interp),
        b"flag" => flag(interp, words),
        b"rfork" => rfork(interp, words),
        _ => return None,
    })
}

fn write<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, fd: Fd, bytes: &[u8]) {
    interp.write_fd(fd, bytes);
}

fn write_raw<S: Sys>(sys: &mut S, fd: Fd, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        match sys.write(fd, bytes) {
            Ok(0) => break,
            Ok(count) => bytes = &bytes[count..],
            Err(_) => break,
        }
    }
}

/// `appfile` (`simple.c:173-188`): `dir/comp`.
fn appfile(dir: &[u8], comp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(dir.len() + 1 + comp.len());
    out.extend_from_slice(dir);
    out.push(b'/');
    out.extend_from_slice(comp);
    out
}

/// `searchpath` (`simple.c:110-126`): a name with `/`, `#`, `./` or `../`
/// in front, or an unset `$path`, is used as written.
fn search_path<V: Vars>(vars: &V, program: &[u8]) -> Vec<Vec<u8>> {
    if program.starts_with(b"/")
        || program.starts_with(b"#")
        || program.starts_with(b"./")
        || program.starts_with(b"../")
    {
        return vec![Vec::new()];
    }
    let path = vars.get(b"path");
    if path.is_empty() { vec![Vec::new()] } else { path }
}

/// `atoi` (`atoi(2)`): leading blanks, an optional sign, then digits.
fn atoi(bytes: &[u8]) -> i64 {
    let mut at = 0;
    while bytes.get(at).is_some_and(|byte| byte.is_ascii_whitespace()) {
        at += 1;
    }
    let mut negative = false;
    match bytes.get(at) {
        Some(b'-') => {
            negative = true;
            at += 1;
        }
        Some(b'+') => at += 1,
        _ => {}
    }
    let mut value: i64 = 0;
    while let Some(byte) = bytes.get(at) {
        if !byte.is_ascii_digit() {
            break;
        }
        value = value.saturating_mul(10).saturating_add(i64::from(byte - b'0'));
        at += 1;
    }
    if negative { -value } else { value }
}

/// `dochdir` (`simple.c:158-171`): `chdir`, then the `/dev/wdir` report
/// when interactive — written only when the device opens, and a no-op on
/// r9, where it does not exist.
fn dochdir<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, dir: &[u8]) -> bool {
    if interp.sys().chdir(dir).is_err() {
        return false;
    }
    if interp.flags().i {
        if let Ok(fd) = interp.sys().open(b"/dev/wdir", OpenMode::Write) {
            write_raw(interp.sys(), fd, dir);
            let _ = interp.sys().close(fd);
        }
    }
    true
}

/// `execcd` (`simple.c:190-238`).
fn cd<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Flow {
    interp.set_status(b"can't cd");
    match words.len() {
        2 => {
            let target = words[1].clone();
            let cdpath =
                if target.starts_with(b"/") { Vec::new() } else { interp.vars().get(b"cdpath") };
            let components = if cdpath.is_empty() { vec![Vec::new()] } else { cdpath };
            let mut moved = false;
            for component in components {
                let dir = if component.is_empty() {
                    target.clone()
                } else {
                    appfile(&component, &target)
                };
                if dochdir(interp, &dir) {
                    if !component.is_empty() && component != b"." {
                        let mut line = dir.clone();
                        line.push(b'\n');
                        write(interp, STDERR, &line);
                    }
                    interp.set_status(b"");
                    moved = true;
                    break;
                }
            }
            if !moved {
                let reason = interp.sys().errstr();
                let mut line = b"Can't cd ".to_vec();
                line.extend_from_slice(&target);
                line.extend_from_slice(b": ");
                line.extend_from_slice(&reason);
                line.push(b'\n');
                write(interp, STDERR, &line);
            }
        }
        1 => {
            let home = interp.vars().get(b"home");
            match home.first() {
                Some(home) => {
                    if dochdir(interp, home) {
                        interp.set_status(b"");
                    } else {
                        let reason = interp.sys().errstr();
                        let mut line = b"Can't cd ".to_vec();
                        line.extend_from_slice(home);
                        line.extend_from_slice(b": ");
                        line.extend_from_slice(&reason);
                        line.push(b'\n');
                        write(interp, STDERR, &line);
                    }
                }
                None => write(interp, STDERR, b"Can't cd -- $home empty\n"),
            }
        }
        _ => write(interp, STDERR, b"Usage: cd [directory]\n"),
    }
    Flow::Ok
}

/// `execwhatis` (`simple.c:457-528`).
fn whatis<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Flow {
    if words.len() == 1 {
        interp.error1(b"Usage: whatis name ...");
        return Flow::Stop;
    }
    interp.set_status(b"");
    for name in &words[1..] {
        let mut found = false;
        let value = interp.vars().get(name);
        if !value.is_empty() {
            let mut line = name.clone();
            line.push(b'=');
            if value.len() == 1 {
                line.extend_from_slice(&quote_rc_bytes(&value[0]));
            } else {
                line.push(b'(');
                for (index, word) in value.iter().enumerate() {
                    if index > 0 {
                        line.push(b' ');
                    }
                    line.extend_from_slice(&quote_rc_bytes(word));
                }
                line.push(b')');
            }
            line.push(b'\n');
            write(interp, STDOUT, &line);
            found = true;
        }
        if let Some(body) = interp.vars().function(name).cloned() {
            let mut line = b"fn ".to_vec();
            line.extend_from_slice(&quote_rc_bytes(name));
            line.push(b' ');
            line.extend_from_slice(&ast::print(&body));
            line.push(b'\n');
            write(interp, STDOUT, &line);
        } else if is_builtin(name) {
            let mut line = b"builtin ".to_vec();
            line.extend_from_slice(name);
            line.push(b'\n');
            write(interp, STDOUT, &line);
        } else if let Some(path) = executable(interp, name) {
            let mut line = path;
            line.push(b'\n');
            write(interp, STDOUT, &line);
        } else if !found {
            let mut line = name.clone();
            line.extend_from_slice(b": not found\n");
            write(interp, STDERR, &line);
            interp.set_status(b"not found");
        }
    }
    Flow::Ok
}

/// Whether `name` is one of the shell's builtins.
pub fn is_builtin(name: &[u8]) -> bool {
    BUILTIN_NAMES.contains(&name)
}

/// `Executable` (`plan9.c:571-582`): mode `0111` and not a directory.
fn executable<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, name: &[u8]) -> Option<Vec<u8>> {
    let path = search_path(interp.vars(), name);
    for component in path {
        let file = if component.is_empty() { name.to_vec() } else { appfile(&component, name) };
        if let Ok(stat) = interp.sys().stat(&file) {
            if stat.perm() & 0o111 != 0 && !stat.is_dir() {
                return Some(file);
            }
        }
    }
    None
}

/// `execeval` (`simple.c:319-342`).
fn eval<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Flow {
    if words.len() <= 1 {
        interp.error1(b"Usage: eval cmd ...");
        return Flow::Stop;
    }
    interp.set_eflag_ok(true);
    let mut text = crate::interp::join_words(&words[1..]);
    text.push(b'\n');
    interp.eval_text(&text)
}

/// `execexit` (`simple.c:240-250`).
fn exit<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Flow {
    match words.len() {
        2 => interp.set_status(&words[1]),
        0 | 1 => {}
        _ => {
            write(interp, STDERR, b"Usage: exit [status]\nExiting anyway\n");
            interp.set_status(&words[1]);
        }
    }
    interp.exit()
}

/// `execshift` (`simple.c:252-281`).
fn shift<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Flow {
    let n = match words.len() {
        2 => atoi(&words[1]),
        1 => 1,
        _ => {
            write(interp, STDERR, b"Usage: shift [n]\n");
            interp.set_status(b"shift usage");
            return Flow::Ok;
        }
    };
    let mut star = interp.vars().get_n(0);
    if n < 0 {
        star.clear();
    } else {
        let drop = (n as usize).min(star.len());
        star.drain(..drop);
    }
    interp.vars_mut().set_n(0, star);
    interp.set_status(b"");
    Flow::Ok
}

/// `execdot` (`simple.c:345-427`): search `$path` for the file, set `$0`
/// and `$*`, and read it — `-i` makes the body interactive.
fn dot<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Flow {
    let mut at = 1;
    let mut interactive = false;
    if words.get(at).is_some_and(|word| word == b"-i") {
        interactive = true;
        at += 1;
    }
    let Some(file) = words.get(at).cloned() else {
        interp.error1(b"Usage: . [-i] file [arg ...]");
        return Flow::Stop;
    };
    at += 1;
    let star = words[at..].to_vec();

    let mut opened = None;
    for component in search_path(interp.vars(), &file) {
        let path = if component.is_empty() { file.clone() } else { appfile(&component, &file) };
        match interp.sys().open(&path, OpenMode::Read) {
            Ok(fd) => {
                opened = Some(fd);
                break;
            }
            Err(_) => continue,
        }
    }
    let Some(fd) = opened else {
        let mut line = file.clone();
        line.extend_from_slice(b": ");
        write(interp, STDERR, &line);
        interp.error(b".: can't open");
        return Flow::Stop;
    };

    if interactive {
        let was = interp.iflag();
        interp.set_iflag(true);
        let flow = interp
            .with_script(star, file.clone(), |interp| startup::interactive(interp, fd, &file));
        interp.set_iflag(was);
        let _ = interp.sys().close(fd);
        return flow;
    }

    let mut body = Vec::new();
    let mut buffer = [0u8; 512];
    loop {
        match interp.sys().read(fd, &mut buffer) {
            Ok(0) => break,
            Ok(count) => body.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = interp.sys().close(fd);
    let mut body = body;
    if body.last() != Some(&b'\n') {
        body.push(b'\n');
    }
    let lines = match interp.parse_with_heres(&body) {
        Ok(lines) => lines,
        Err(error) => {
            let text = error.text(Some(&file), false);
            write(interp, STDERR, &text);
            interp.set_status(error.message().as_bytes());
            return Flow::Ok;
        }
    };
    interp.with_script(star, file.clone(), |interp| {
        for line in &lines {
            interp.run_lines(std::slice::from_ref(line));
        }
        Flow::Ok
    })
}

/// `execfinit` (`plan9.c:184-235`): open `/env` and run every `fn#` entry
/// as rc code.
fn finit<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>) -> Flow {
    match interp.sys().env_list() {
        Ok(entries) => {
            for (name, value) in entries {
                if !name.starts_with(b"fn#") || value.is_empty() {
                    continue;
                }
                if interp.eval_text(&value) == Flow::Stop {
                    return Flow::Stop;
                }
            }
        }
        Err(_) => {
            let reason = interp.sys().errstr();
            let mut line = b"rc: can't open /env: ".to_vec();
            line.extend_from_slice(&reason);
            line.push(b'\n');
            write(interp, STDERR, &line);
        }
    }
    Flow::Ok
}

/// `execflag` (`simple.c:429-455`).
fn flag<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Flow {
    match words.len() {
        2 => {
            let letter = words[1].first().copied().unwrap_or(0);
            let set = interp.flags().letter(letter);
            interp.set_status(if set { b"" } else { b"flag not set" });
        }
        3 => {
            let letter = &words[1];
            let value = &words[2];
            if letter.len() == 1 && (value == b"+" || value == b"-") {
                interp.flags_mut().set_letter(letter[0], value == b"+");
            } else {
                interp.error1(b"Usage: flag [letter] [+-]");
                return Flow::Stop;
            }
        }
        _ => {
            interp.error1(b"Usage: flag [letter] [+-]");
            return Flow::Stop;
        }
    }
    Flow::Ok
}

/// `execnewpgrp` (`plan9.c:50-98`): the donor's letters, and `m` refused
/// by name because r9 has no `RFNOMNT`.
fn rfork<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Flow {
    let name = words[0].clone();
    let usage = |interp: &mut Interp<'_, S, V>| {
        let mut line = b"Usage: ".to_vec();
        line.extend_from_slice(&name);
        line.extend_from_slice(b" [fnesFNEm]\n");
        write(interp, STDERR, &line);
        interp.set_status(b"rfork usage");
    };
    let mut flags = 0u32;
    match words.len() {
        1 => flags = RFENVG | RFNAMEG | RFNOTEG,
        2 => {
            let argument = &words[1];
            if argument.contains(&b'm') {
                let mut line = b"rc: rfork ".to_vec();
                line.extend_from_slice(argument);
                line.extend_from_slice(b": RFNOMNT is not implemented this era\n");
                write(interp, STDERR, &line);
                interp.set_status(b"rfork failed");
                return Flow::Ok;
            }
            for &letter in argument {
                match letter {
                    b'n' => flags |= RFNAMEG,
                    b'N' => flags |= RFCNAMEG,
                    b'e' => flags |= RFENVG,
                    b'E' => flags |= RFCENVG,
                    b's' => flags |= RFNOTEG,
                    b'f' => flags |= RFFDG,
                    b'F' => flags |= RFCFDG,
                    _ => {
                        usage(interp);
                        return Flow::Ok;
                    }
                }
            }
        }
        _ => {
            usage(interp);
            return Flow::Ok;
        }
    }
    if interp.sys().rfork_self(flags).is_err() {
        let mut line = b"rc: ".to_vec();
        line.extend_from_slice(&name);
        line.extend_from_slice(b" failed\n");
        write(interp, STDERR, &line);
        interp.set_status(b"rfork failed");
    } else {
        interp.set_status(b"");
    }
    Flow::Ok
}

#[cfg(test)]
mod tests;
