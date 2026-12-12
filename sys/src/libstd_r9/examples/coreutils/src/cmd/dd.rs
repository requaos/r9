//! `dd` — copy blocks, Plan 9 and classic spellings both.

use std::io::{Read, SeekFrom, Write};

pub fn run(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let options = match Options::parse(args) {
        Ok(options) => options,
        Err(message) => {
            let _ = writeln!(err, "dd: {message}");
            return 2;
        }
    };
    let mut data = Vec::new();
    if let Some(name) = &options.input {
        match std::fs::read(name) {
            Ok(bytes) => data = bytes,
            Err(error) => {
                let _ = writeln!(err, "dd: {name}: {error}");
                return 1;
            }
        }
    } else if let Err(error) = stdin.read_to_end(&mut data) {
        let _ = writeln!(err, "dd: {error}");
        return 1;
    }
    let skip = options.skip.saturating_mul(options.block as u64);
    let start = usize::try_from(skip).unwrap_or(usize::MAX).min(data.len());
    let count = options
        .count
        .map(|blocks| {
            usize::try_from(blocks.saturating_mul(options.block as u64)).unwrap_or(usize::MAX)
        })
        .unwrap_or(usize::MAX);
    let body = &data[start..start.saturating_add(count).min(data.len())];
    let seek = options.seek.saturating_mul(options.block as u64) as usize;
    let mut output: Box<dyn Write + '_> = match &options.output {
        Some(name) => {
            match std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(name) {
                Ok(mut file) => {
                    if seek > 0 {
                        use std::io::Seek;
                        let _ = file.seek(SeekFrom::Start(seek as u64));
                    }
                    Box::new(file)
                }
                Err(error) => {
                    let _ = writeln!(err, "dd: {name}: {error}");
                    return 1;
                }
            }
        }
        None => Box::new(stdout),
    };
    if let Err(error) = output.write_all(body) {
        let _ = writeln!(err, "dd: write: {error}");
        return 1;
    }
    let _ = output.flush();
    if !options.quiet {
        let blocks = body.len() / options.block;
        let partial = usize::from(body.len() % options.block != 0);
        let _ = writeln!(err, "{blocks}+{partial} records in");
        let _ = writeln!(err, "{blocks}+{partial} records out");
    }
    0
}

struct Options {
    input: Option<String>,
    output: Option<String>,
    block: usize,
    count: Option<u64>,
    skip: u64,
    seek: u64,
    quiet: bool,
}

impl Options {
    fn parse(args: &[String]) -> Result<Options, String> {
        let mut options = Options {
            input: None,
            output: None,
            block: 512,
            count: None,
            skip: 0,
            seek: 0,
            quiet: false,
        };
        let mut index = 0;
        while index < args.len() {
            let argument = &args[index];
            let (key, value) = if let Some((key, value)) = argument.split_once('=') {
                (key.to_string(), Some(value.to_string()))
            } else {
                let key = argument.trim_start_matches('-').to_string();
                match key.as_str() {
                    "if" | "of" | "bs" | "ibs" | "obs" | "count" | "skip" | "seek" | "iseek"
                    | "oseek" => {
                        index += 1;
                        let value = args
                            .get(index)
                            .cloned()
                            .ok_or_else(|| format!("arg {argument} needs a value"))?;
                        (key, Some(value))
                    }
                    "quiet" => (key, None),
                    _ => (key, None),
                }
            };
            match key.as_str() {
                "if" => options.input = value,
                "of" => options.output = value,
                "bs" | "ibs" | "obs" => {
                    options.block = number(&value.or_zero())? as usize;
                }
                "count" => options.count = Some(number(&value.or_zero())?),
                "skip" | "iseek" => options.skip = number(&value.or_zero())?,
                "seek" | "oseek" => options.seek = number(&value.or_zero())?,
                "quiet" => options.quiet = true,
                other => return Err(format!("unknown key {other}")),
            }
            index += 1;
        }
        if options.block == 0 {
            return Err("block size is zero".into());
        }
        Ok(options)
    }
}

trait OrDefault {
    fn or_zero(self) -> String;
}

impl OrDefault for Option<String> {
    fn or_zero(self) -> String {
        self.unwrap_or_default()
    }
}

fn number(text: &str) -> Result<u64, String> {
    crate::text::parse_number(text, 10, true).ok_or_else(|| format!("bad number {text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn both_spellings_copy() {
        let dir = crate::text::scratch("dd");
        let input = dir.join("in");
        std::fs::write(&input, b"abcdefgh").unwrap();
        let output = dir.join("out");
        let mut out = Vec::new();
        assert_eq!(
            run(
                &args(&["if", input.to_str().unwrap(), "of", output.to_str().unwrap(), "bs", "4"]),
                &mut std::io::empty(),
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(&output).unwrap(), b"abcdefgh");
        let output2 = dir.join("out2");
        assert_eq!(
            run(
                &[
                    format!("if={}", input.display()),
                    format!("of={}", output2.display()),
                    "bs=4".to_string(),
                ],
                &mut std::io::empty(),
                &mut out,
                &mut Vec::new()
            ),
            0
        );
        assert_eq!(std::fs::read(&output2).unwrap(), b"abcdefgh");
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn count_and_skip_are_blocks() {
        let mut input = std::io::Cursor::new(b"abcdefgh".to_vec());
        let mut out = Vec::new();
        assert_eq!(
            run(&args(&["bs=2", "skip=1", "count=2"]), &mut input, &mut out, &mut Vec::new()),
            0
        );
        assert_eq!(out, b"cdef");
        assert_eq!(run(&args(&["bs=0"]), &mut input, &mut Vec::new(), &mut Vec::new()), 2);
        assert_eq!(run(&args(&["no=1"]), &mut input, &mut Vec::new(), &mut Vec::new()), 2);
    }
}
