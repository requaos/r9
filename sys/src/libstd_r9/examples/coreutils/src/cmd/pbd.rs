//! `pbd` — print the working directory's last element, no newline.

use std::io::Write;

pub fn run(_args: &[String], out: &mut dyn Write) -> i32 {
    let directory = std::env::current_dir().unwrap_or_else(|_| "???".into());
    let text = directory.to_string_lossy();
    let name = match text.rfind('/') {
        None => text.as_ref(),
        Some(0) if text.len() == 1 => text.as_ref(),
        Some(index) => &text[index + 1..],
    };
    let _ = out.write_all(name.as_bytes());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_writes_a_basename_and_no_newline() {
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut out), 0);
        assert!(!out.contains(&b'\n'));
        assert!(!out.is_empty());
    }
}
