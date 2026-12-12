//! `ecp` — a careful copy (`ecp(1)`).

use std::io::Write;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut verbose = false;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'v' => verbose = true,
                    'b' | 'c' | 'p' | 'r' | 'Z' => {}
                    'B' | 'e' | 'i' | 'o' | 's' => {
                        index += 1;
                        if args.get(index).is_none() {
                            let _ = writeln!(err, "ecp: -{letter} needs a value");
                            return 2;
                        }
                    }
                    _ => {
                        let _ = writeln!(
                            err,
                            "usage: ecp [-bcprvZ][-B blocksz][-e errs][-s sectsz] from to"
                        );
                        return 2;
                    }
                }
            }
        } else {
            names.push(argument.clone());
        }
        index += 1;
    }
    if names.len() != 2 {
        let _ = writeln!(err, "usage: ecp [-bcprvZ][-B blocksz][-e errs][-s sectsz] from to");
        return 2;
    }
    match copy(&names[0], &names[1], verbose, err) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "ecp: {error}");
            1
        }
    }
}

fn copy(from: &str, to: &str, verbose: bool, err: &mut dyn Write) -> Result<(), String> {
    let data = std::fs::read(from).map_err(|error| format!("{from}: {error}"))?;
    std::fs::write(to, &data).map_err(|error| format!("{to}: {error}"))?;
    if verbose {
        let _ = writeln!(err, "ecp: {from}: {} bytes", data.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_copies_and_checks_its_arguments() {
        let dir = crate::text::scratch("ecp");
        let from = dir.join("from");
        let to = dir.join("to");
        std::fs::write(&from, b"bytes").unwrap();
        assert_eq!(
            run(
                &[from.to_string_lossy().into_owned(), to.to_string_lossy().into_owned()],
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(&to).unwrap(), b"bytes");
        assert_eq!(run(&[], &mut Vec::new()), 2);
        assert_eq!(run(&["-B".into()], &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
