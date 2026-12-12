//! `unmount` — unmount a file server (`unmount(1)`).

use std::io::Write;

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let (source, target) = match args {
        [target] => (None, target.as_str()),
        [source, target] => (Some(source.as_str()), target.as_str()),
        _ => {
            let _ = writeln!(err, "usage: unmount mountpoint");
            let _ = writeln!(err, "       unmount mounted mountpoint");
            return 2;
        }
    };
    match unmount(source, target) {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(err, "unmount: {target}: {error}");
            1
        }
    }
}

#[cfg(target_os = "r9")]
fn unmount(source: Option<&str>, target: &str) -> Result<(), String> {
    use std::os::r9::unmount;
    use std::path::Path;
    unmount(source.map(Path::new), Path::new(target)).map_err(|error| error.to_string())
}

#[cfg(not(target_os = "r9"))]
fn unmount(_source: Option<&str>, _target: &str) -> Result<(), String> {
    Err("unmount is an r9 target's".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_are_one_or_two_names() {
        assert_eq!(run(&[], &mut Vec::new()), 2);
        assert_eq!(run(&["a".into(), "b".into(), "c".into()], &mut Vec::new()), 2);
        // The host has no name space to change.
        assert_eq!(run(&["/n/x".into()], &mut Vec::new()), 1);
    }
}
