//! Harvey `awd [label]`: name the acme window after the current directory.

use std::io::{self, Write};
use std::path::Path;

pub const ACME_CTL: &str = "/dev/acme/ctl";

/// Write `name <dir>/-<label|rc>` and `dumpdir <dir>` to `ctl`, each as one
/// write; outside acme (no `ctl`) do nothing.
pub fn awd(ctl: &Path, dir: &str, label: Option<&str>) -> io::Result<()> {
    let Ok(mut fd) = std::fs::OpenOptions::new().write(true).open(ctl) else {
        return Ok(());
    };
    let dir = dir.strip_suffix('/').unwrap_or(dir);
    fd.write_all(format!("name {dir}/-{}\n", label.unwrap_or("rc")).as_bytes())?;
    fd.write_all(format!("dumpdir {dir}\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::awd;

    #[test]
    fn writes_name_and_dumpdir_or_nothing_outside_acme() {
        let dir = std::env::temp_dir().join(format!("awd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctl = dir.join("ctl");
        let run = |d: &str, label: Option<&str>| {
            std::fs::write(&ctl, b"").unwrap();
            awd(&ctl, d, label).unwrap();
            std::fs::read_to_string(&ctl).unwrap()
        };
        assert_eq!(run("/tmp/x", Some("foo")), "name /tmp/x/-foo\ndumpdir /tmp/x\n");
        assert_eq!(run("/usr/glenda/", None), "name /usr/glenda/-rc\ndumpdir /usr/glenda\n");
        assert_eq!(run("/", None), "name /-rc\ndumpdir \n");
        let missing = dir.join("absent/ctl");
        awd(&missing, "/tmp/x", None).unwrap();
        assert!(!missing.exists());
    }
}
