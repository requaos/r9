//! `pump` — copy through a bounded buffer (`pump(1)`).
//!
//! A safe Rust copy has no ring to keep full: the options are read, and
//! the bytes go from the inputs to the output in order.

use std::io::{Read, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut output = None;
    let mut names = Vec::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "-b" | "-d" | "-i" | "-k" | "-o" | "-s" | "-S" | "-t" => {
                index += 1;
                if args.get(index).is_none() {
                    let _ = writeln!(err, "usage: pump [-b iando] [-d sleeptime] [-f ofile]");
                    return 2;
                }
            }
            "-f" => {
                index += 1;
                match args.get(index) {
                    Some(name) => output = Some(name.clone()),
                    None => {
                        let _ = writeln!(err, "usage: pump [-f ofile] [files]");
                        return 2;
                    }
                }
            }
            other if other.starts_with('-') && other != "-" => {
                let _ = writeln!(err, "usage: pump [-f ofile] [files]");
                return 2;
            }
            other => names.push(other.to_string()),
        }
        index += 1;
    }
    let mut sink: Box<dyn Write + '_> = match &output {
        Some(name) => {
            match std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(name) {
                Ok(file) => Box::new(file),
                Err(error) => {
                    let _ = writeln!(err, "pump: can't create {name}: {error}");
                    return 1;
                }
            }
        }
        None => Box::new(stdout),
    };
    let mut buffer = vec![0u8; 8192];
    if names.is_empty() {
        if let Err(error) = copy(stdin, &mut sink, &mut buffer) {
            let _ = writeln!(err, "pump: {error}");
            return 1;
        }
    } else {
        for name in &names {
            let mut file = match std::fs::File::open(name) {
                Ok(file) => file,
                Err(error) => {
                    let _ = writeln!(err, "pump: can't open {name}: {error}");
                    return 1;
                }
            };
            if let Err(error) = copy(&mut file, &mut sink, &mut buffer) {
                let _ = writeln!(err, "pump: {name}: {error}");
                return 1;
            }
        }
    }
    0
}

fn copy(input: &mut dyn Read, output: &mut dyn Write, buffer: &mut [u8]) -> std::io::Result<()> {
    loop {
        let count = input.read(buffer)?;
        if count == 0 {
            break;
        }
        output.write_all(&buffer[..count])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_goes_to_the_named_output() {
        let dir = crate::text::scratch("pump");
        let outfile = dir.join("out");
        let mut input = std::io::Cursor::new(b"pumped".to_vec());
        let mut out = Vec::new();
        assert_eq!(
            run(
                &["-f".into(), outfile.to_string_lossy().into_owned()],
                &mut input,
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(&outfile).unwrap(), b"pumped");
        assert!(out.is_empty());
        assert_eq!(run(&["-f".into()], &mut input, &mut Vec::new(), &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
