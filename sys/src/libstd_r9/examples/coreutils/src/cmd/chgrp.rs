//! `chgrp` — change a file's group, or with `-u` its owner (`chgrp(1)`).
//!
//! As Harvey's `chgrp.c`, the group is a name, written by a `dirwstat`
//! of a null record carrying only the gid (the uid under `-u`); the file
//! server judges it.  Each file that cannot be changed is reported and
//! the rest still are.

use std::io::Write;

const USAGE: &str = "usage: chgrp [ -uo ] group file ....";

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut owner = false;
    let mut operands = Vec::new();
    let mut options = true;
    for argument in args {
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument.len() > 1 {
            for letter in argument[1..].chars() {
                match letter {
                    'u' | 'o' => owner = true,
                    _ => {
                        let _ = writeln!(err, "{USAGE}");
                        return 2;
                    }
                }
            }
        } else {
            options = false;
            operands.push(argument.as_str());
        }
    }
    let Some((group, files)) = operands.split_first() else {
        let _ = writeln!(err, "{USAGE}");
        return 2;
    };
    let mut failed = false;
    for file in files {
        if let Err(error) = change(file, group, owner) {
            let _ = writeln!(err, "chgrp: can't wstat {file}: {error}");
            failed = true;
        }
    }
    if failed { 1 } else { 0 }
}

/// r9's std has no wstat of a record's owners, only of its name, mode
/// and length, so the change is refused there until it grows one.
#[cfg(target_os = "r9")]
fn change(path: &str, _name: &str, _owner: bool) -> Result<(), String> {
    std::fs::metadata(path).map_err(|error| error.to_string())?;
    Err("the std has no wstat of a file's owners".into())
}

/// A host names owners by number: the name is looked up in the host's
/// group or password file, and a number is taken as one.
#[cfg(all(unix, not(target_os = "r9")))]
fn change(path: &str, name: &str, owner: bool) -> Result<(), String> {
    let table = if owner { "/etc/passwd" } else { "/etc/group" };
    let id = match name.parse::<u32>() {
        Ok(id) => id,
        Err(_) => host_id(table, name).ok_or_else(|| format!("unknown name {name}"))?,
    };
    let (uid, gid) = if owner { (Some(id), None) } else { (None, Some(id)) };
    std::os::unix::fs::chown(path, uid, gid).map_err(|error| error.to_string())
}

#[cfg(all(unix, not(target_os = "r9")))]
fn host_id(table: &str, name: &str) -> Option<u32> {
    let text = std::fs::read_to_string(table).ok()?;
    text.lines().filter(|line| !line.starts_with('#')).find_map(|line| {
        let mut fields = line.split(':');
        (fields.next()? == name).then(|| fields.nth(1)?.parse().ok())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn usage() {
        assert_eq!(run(&args(&[]), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["-z", "sys", "f"]), &mut Vec::new()), 2);
        assert_eq!(
            run(&args(&["sys"]), &mut Vec::new()),
            0,
            "a group and no files is nothing to do"
        );
    }

    #[test]
    fn a_group_is_a_name_and_each_file_is_tried() {
        let dir = crate::text::scratch("chgrp");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        let mut err = Vec::new();
        let code = run(&args(&["sys", "/no/such/file", file.to_str().unwrap()]), &mut err);
        let text = String::from_utf8_lossy(&err);
        assert_eq!(code, 1);
        assert!(text.contains("can't wstat /no/such/file"), "{text}");
        assert!(!text.contains("unknown group"), "a name is not refused for being a name: {text}");
        crate::text::remove_scratch(&dir);
    }

    #[cfg(all(unix, not(target_os = "r9")))]
    #[test]
    fn the_host_takes_its_own_group_back() {
        use std::os::unix::fs::MetadataExt;
        let dir = crate::text::scratch("chgrp-own");
        let file = dir.join("f");
        std::fs::write(&file, b"x").unwrap();
        let gid = std::fs::metadata(&file).unwrap().gid().to_string();
        assert_eq!(run(&args(&[&gid, file.to_str().unwrap()]), &mut Vec::new()), 0);
        crate::text::remove_scratch(&dir);
    }
}
