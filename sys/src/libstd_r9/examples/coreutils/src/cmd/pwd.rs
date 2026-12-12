//! `pwd` — print the working directory (`pwd(1)`).

use std::io::Write;

pub fn run(_args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    match std::env::current_dir() {
        Ok(path) => {
            let _ = writeln!(out, "{}", path.display());
            0
        }
        Err(error) => {
            let _ = writeln!(err, "pwd: {error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_prints_the_directory_it_is_in() {
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut out, &mut Vec::new()), 0);
        let printed = String::from_utf8(out).unwrap();
        assert_eq!(printed.trim_end(), std::env::current_dir().unwrap().display().to_string());
    }
}
