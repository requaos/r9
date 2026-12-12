//! `size` — text, data, bss and total of ELF64 and Plan 9 `a.out`.

use std::io::Write;

use crate::obj::Object;

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut files: Vec<String> = args.iter().filter(|a| !a.starts_with('-')).cloned().collect();
    if files.is_empty() {
        files.push("8.out".to_string());
    }
    let mut status = 0;
    for file in &files {
        match std::fs::read(file) {
            Ok(bytes) => match Object::parse(&bytes) {
                Ok(object) => {
                    let s = object.sizes();
                    let _ = writeln!(
                        out,
                        "{}t + {}d + {}b = {}\t{}",
                        s.text,
                        s.data,
                        s.bss,
                        s.total(),
                        file
                    );
                }
                Err(e) => {
                    let _ = writeln!(err, "size: {file}: {e}");
                    status = 1;
                }
            },
            Err(e) => {
                let _ = writeln!(err, "size: {file}: {e}");
                status = 1;
            }
        }
    }
    status
}
