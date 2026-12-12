//! `fcp` — a fast copy, one or many files (`fcp(1)`).

use std::io::Write;
use std::path::Path;

use crate::text;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut preserve = false;
    let mut names = Vec::new();
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            for letter in argument[1..].chars() {
                match letter {
                    'x' => preserve = true,
                    'g' | 'u' => {}
                    _ => {
                        let _ = writeln!(err, "usage: fcp [-gux] fromfile tofile");
                        let _ = writeln!(err, "       fcp [-x] fromfile ... todir");
                        return 2;
                    }
                }
            }
        } else {
            names.push(argument.clone());
        }
    }
    if names.len() < 2 {
        let _ = writeln!(err, "usage: fcp [-gux] fromfile tofile");
        let _ = writeln!(err, "       fcp [-x] fromfile ... todir");
        return 2;
    }
    let last = Path::new(names.last().expect("two names"));
    let to_directory = last.is_dir();
    if names.len() > 2 && !to_directory {
        let _ = writeln!(err, "fcp: {} not a directory", last.display());
        return 2;
    }
    let mut failed = false;
    for from in &names[..names.len() - 1] {
        let to = if to_directory { last.join(text::basename(from)) } else { last.to_path_buf() };
        if let Err(error) = one(from, &to, preserve) {
            let _ = writeln!(err, "fcp: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

fn one(from: &str, to: &Path, preserve: bool) -> Result<(), String> {
    let metadata = std::fs::metadata(from).map_err(|error| format!("{from}: {error}"))?;
    std::fs::copy(from, to).map_err(|error| format!("{}: {error}", to.display()))?;
    if preserve {
        text::set_permission_mode(to, text::permission_mode(&metadata))
            .map_err(|error| error.to_string())?;
        if let Ok(modified) = metadata.modified() {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .open(to)
                .and_then(|file| file.set_modified(modified));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_file_and_a_directory() {
        let dir = text::scratch("fcp");
        let one = dir.join("one");
        std::fs::write(&one, b"one").unwrap();
        let two = dir.join("two");
        assert_eq!(
            run(
                &[one.to_string_lossy().into_owned(), two.to_string_lossy().into_owned()],
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(&two).unwrap(), b"one");
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        assert_eq!(
            run(
                &[
                    "-x".into(),
                    one.to_string_lossy().into_owned(),
                    sub.to_string_lossy().into_owned()
                ],
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(sub.join("one")).unwrap(), b"one");
        assert_eq!(run(&[], &mut Vec::new()), 2);
        text::remove_scratch(&dir);
    }
}
