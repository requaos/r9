//! `mkdir` — make directories (`mkdir(1)`).
//!
//! `mkdir [-p] [-m mode] dirname ...`; `-m` takes an octal mode, default
//! `0777`, and `-p` makes the parents and forgives an existing target.

use std::fs;
use std::io::Write;
use std::path::Path;

use crate::text;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut parents = false;
    let mut mode: Option<u32> = None;
    let mut operands = Vec::new();
    let mut options = true;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            let letters: Vec<char> = argument[1..].chars().collect();
            let mut at = 0;
            while at < letters.len() {
                match letters[at] {
                    'p' => parents = true,
                    'm' => {
                        let attached: String = letters[at + 1..].iter().collect();
                        let value = if attached.is_empty() {
                            index += 1;
                            match args.get(index) {
                                Some(value) => value.clone(),
                                None => {
                                    let _ = writeln!(err, "mkdir: option -m requires an argument");
                                    return 2;
                                }
                            }
                        } else {
                            attached
                        };
                        match text::parse_mode(&value) {
                            Some(parsed) => {
                                mode = Some(parsed);
                                at = letters.len();
                                continue;
                            }
                            None => {
                                let _ = writeln!(err, "mkdir: bad mode {value}");
                                return 2;
                            }
                        }
                    }
                    other => {
                        let _ = writeln!(err, "mkdir: unknown option -{other}");
                        return 2;
                    }
                }
                at += 1;
            }
        } else {
            operands.push(argument.as_str());
        }
        index += 1;
    }
    if operands.is_empty() {
        let _ = writeln!(err, "usage: mkdir [-p] [-m mode] dirname ...");
        return 2;
    }
    let mut failed = false;
    for name in operands {
        if let Err(error) = make(Path::new(name), parents, mode) {
            let _ = writeln!(err, "mkdir: {name}: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

fn make(path: &Path, parents: bool, mode: Option<u32>) -> std::io::Result<()> {
    let existed = fs::metadata(path).is_ok_and(|meta| meta.is_dir());
    if parents {
        fs::create_dir_all(path)?;
    } else {
        fs::create_dir(path)?;
    }
    // A bare `mkdir` creates with the server's own mode and leaves it
    // alone: only `-m` asks for a wstat, which some mounted servers
    // (ramfs through devmnt) do not implement.
    if let Some(mode) = mode
        && !existed
    {
        text::set_permission_mode(path, mode)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn run_it(parts: &[&str]) -> (i32, String) {
        let mut err = Vec::new();
        let code = run(&args(parts), &mut err);
        (code, String::from_utf8_lossy(&err).into_owned())
    }

    #[test]
    fn makes_a_directory_with_the_mode_it_is_given() {
        let dir = crate::text::scratch("mkdir");
        let made = dir.join("made");
        assert_eq!(run_it(&["-m", "0750", made.to_str().unwrap()]).0, 0);
        assert_eq!(text::permission_mode(&fs::metadata(&made).unwrap()), 0o750);
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn p_makes_parents_and_forgives_existing() {
        let dir = crate::text::scratch("mkdir-p");
        let deep = dir.join("a/b/c");
        assert_eq!(run_it(&["-p", deep.to_str().unwrap()]).0, 0);
        assert!(deep.is_dir());
        assert_eq!(run_it(&["-p", deep.to_str().unwrap()]).0, 0);
        assert_eq!(run_it(&[deep.to_str().unwrap()]).0, 1);
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn usage_and_bad_modes() {
        assert_eq!(run_it(&[]).0, 2);
        assert_eq!(run_it(&["-m", "999", "x"]).0, 2);
    }
}
