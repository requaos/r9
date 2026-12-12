//! `chmod` — change a file's mode (`chmod(1)`).
//!
//! Both the octal word and the symbolic `[who]op[perm]` clauses, with
//! Plan 9's `a` (append), `l` (exclusive) and `t` (temporary) flags.

use std::io::Write;

pub const DMAPPEND: u32 = 0x4000_0000;
pub const DMEXCL: u32 = 0x2000_0000;
pub const DMTMP: u32 = 0x0400_0000;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    if args.len() < 2 {
        let _ = writeln!(err, "usage: chmod 0777 file ... or chmod [who]op[rwxalt] file ...");
        return 2;
    }
    let spec = &args[0];
    let (mask, mode) = if let Some(mode) = crate::text::parse_mode(spec) {
        (0o777, mode)
    } else {
        match parse_symbolic(spec) {
            Some(parsed) => parsed,
            None => {
                let _ = writeln!(err, "chmod: bad mode: {spec}");
                return 1;
            }
        }
    };
    let mut failed = false;
    for file in &args[1..] {
        match apply(file, mask, mode) {
            Ok(()) => {}
            Err(error) => {
                let _ = writeln!(err, "chmod: {file}: {error}");
                failed = true;
            }
        }
    }
    if failed { 1 } else { 0 }
}

/// The donor's `parsemode`: the bits to keep from the old mode and the
/// bits to put in their place.
pub fn parse_symbolic(spec: &str) -> Option<(u32, u32)> {
    let mut mask = DMAPPEND | DMEXCL | DMTMP;
    let mut mode = 0u32;
    let bytes: Vec<char> = spec.chars().collect();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == ',' {
            index += 1;
            continue;
        }
        let mut who = 0u32;
        while index < bytes.len() {
            match bytes[index] {
                'u' => who |= 0o700,
                'g' => who |= 0o070,
                'o' => who |= 0o007,
                'a' => who |= 0o777,
                _ => break,
            }
            index += 1;
        }
        if who == 0 {
            who = 0o777;
        }
        let operator = *bytes.get(index)?;
        if !matches!(operator, '+' | '-' | '=') {
            return None;
        }
        index += 1;
        let start = index;
        let mut bits = 0u32;
        let mut special = 0u32;
        while index < bytes.len()
            && !matches!(bytes[index], 'u' | 'g' | 'o' | 'a' | '+' | '-' | '=' | ',')
        {
            match bytes[index] {
                'r' => bits |= 0o444,
                'w' => bits |= 0o222,
                'x' => bits |= 0o111,
                'a' => special |= DMAPPEND,
                'l' => special |= DMEXCL,
                't' => special |= DMTMP,
                _ => return None,
            }
            index += 1;
        }
        if index == start {
            return None;
        }
        let bits = (bits & who) | special;
        match operator {
            '+' => {
                mask |= bits;
                mode |= bits;
            }
            '-' => {
                mask |= bits;
                mode &= !bits;
            }
            '=' => {
                mask |= who | special;
                mode = (mode & !(who | special)) | bits;
            }
            _ => unreachable!(),
        }
    }
    Some((mask, mode))
}

fn apply(path: &str, mask: u32, mode: u32) -> Result<(), String> {
    let metadata = std::fs::metadata(path).map_err(|error| error.to_string())?;
    let current = crate::text::mode_word(&metadata);
    let wanted = (current & !mask) | (mode & mask);
    crate::text::set_mode_word(std::path::Path::new(path), wanted)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn symbolic_modes_are_the_donors() {
        let special = DMAPPEND | DMEXCL | DMTMP;
        assert_eq!(parse_symbolic("u+x"), Some((special | 0o100, 0o100)));
        assert_eq!(parse_symbolic("go-w"), Some((special | 0o022, 0)));
        assert_eq!(parse_symbolic("a=rw"), Some((special | 0o777, 0o666)));
        assert_eq!(parse_symbolic("u=rw,go=r"), Some((special | 0o777, 0o644)));
        assert_eq!(parse_symbolic("+x"), Some((special | 0o111, 0o111)));
        assert_eq!(parse_symbolic("a+t"), Some((special | DMTMP, DMTMP)));
        assert_eq!(parse_symbolic("u+z"), None);
        assert_eq!(parse_symbolic("u+"), None);
        assert_eq!(parse_symbolic("u"), None);
    }

    #[test]
    fn octal_and_symbolic_both_reach_the_file() {
        let dir = crate::text::scratch("chmod");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(run(&args(&["0640", path]), &mut Vec::new()), 0);
        assert_eq!(crate::text::permission_mode(&std::fs::metadata(&file).unwrap()), 0o640);
        assert_eq!(run(&args(&["u+x", path]), &mut Vec::new()), 0);
        assert_eq!(crate::text::permission_mode(&std::fs::metadata(&file).unwrap()), 0o740);
        assert_eq!(run(&args(&["a-w", path]), &mut Vec::new()), 0);
        assert_eq!(crate::text::permission_mode(&std::fs::metadata(&file).unwrap()), 0o540);
        assert_eq!(run(&args(&["0644"]), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["bad", path]), &mut Vec::new()), 1);
        crate::text::remove_scratch(&dir);
    }
}
