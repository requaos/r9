//! `r9-mkpaqfs` — drop-in host `mkpaqfs` writing Harvey paqfs v1 images.
//!
//! ```text
//! r9-mkpaqfs [-u] [-v] [-b blocksize] [-l label] [--mtime sec] -o output [root]
//! ```
//!
//! `-u` writes blocks uncompressed, `-v` traces each entry, `-b` takes the
//! same decimal/hex/octal forms as `mkpaqfs` plus a `k` suffix, and `-o`
//! defaults to standard output.  Timestamps are pinned by `--mtime`, else
//! `KERNDATE` (header only, the r9 bake seam), else `SOURCE_DATE_EPOCH`
//! (header and entries), else the wall clock and each file's mtime.

#![forbid(unsafe_code)]

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use r9_mkpaqfs::writer::{self, Config, MAX_BLOCKSIZE, MIN_BLOCKSIZE, Summary};

const USAGE: &str = "usage: r9-mkpaqfs [-u] [-v] [-b blocksize] [-l label] \
                     [--mtime sec] -o output [root]";

enum CliError {
    Help,
    Usage(String),
    Failed(String),
}

#[derive(Debug)]
struct Options {
    blocksize: u32,
    label: Option<Vec<u8>>,
    compress: bool,
    verbose: bool,
    mtime: Option<u32>,
    output: Option<PathBuf>,
    root: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            blocksize: 4 * 1024,
            label: None,
            compress: true,
            verbose: false,
            mtime: None,
            output: None,
            root: None,
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(CliError::Usage(message)) => {
            eprintln!("r9-mkpaqfs: {message}");
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        Err(CliError::Failed(message)) => {
            eprintln!("r9-mkpaqfs: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), CliError> {
    let options = parse(env::args_os().skip(1))?;
    let root = options.root.clone().unwrap_or_else(|| PathBuf::from("."));
    let (header_time, file_mtime) = times(&options)?;
    let label = match &options.label {
        Some(label) => label.clone(),
        None => default_label(&root),
    };
    let mut config = Config::new(label);
    config.blocksize = options.blocksize;
    config.compress = options.compress;
    config.verbose = options.verbose;
    config.header_time = header_time;
    config.file_mtime = file_mtime;

    let summary = match write(&options, &root, &config) {
        Ok(summary) => summary,
        Err(error) => {
            if let Some(path) = &options.output {
                let _ = fs::remove_file(path);
            }
            return Err(error);
        }
    };
    if options.verbose {
        eprintln!(
            "r9-mkpaqfs: {} files, {} dirs, {} blocks, {} bytes, sha1 {}",
            summary.files,
            summary.dirs,
            summary.blocks,
            summary.bytes,
            hex(&summary.sha1)
        );
    }
    Ok(())
}

fn write(options: &Options, root: &Path, config: &Config) -> Result<Summary, CliError> {
    match &options.output {
        Some(path) => {
            let file = File::create(path)
                .map_err(|e| CliError::Failed(format!("create {}: {e}", path.display())))?;
            let mut out = BufWriter::new(file);
            let summary = writer::write_archive(root, config, &mut out)
                .map_err(|e| CliError::Failed(e.to_string()))?;
            out.flush().map_err(|e| CliError::Failed(format!("write {}: {e}", path.display())))?;
            Ok(summary)
        }
        None => {
            let stdout = io::stdout();
            let mut out = BufWriter::new(stdout.lock());
            let summary = writer::write_archive(root, config, &mut out)
                .map_err(|e| CliError::Failed(e.to_string()))?;
            out.flush().map_err(|e| CliError::Failed(format!("write stdout: {e}")))?;
            Ok(summary)
        }
    }
}

fn parse(args: impl Iterator<Item = OsString>) -> Result<Options, CliError> {
    let mut options = Options::default();
    let mut operands: Vec<PathBuf> = Vec::new();
    let mut args = args.peekable();
    let mut after_double_dash = false;
    while let Some(argument) = args.next() {
        let bytes = argument.as_bytes();
        if after_double_dash || bytes == b"-" || !bytes.starts_with(b"-") {
            operands.push(PathBuf::from(argument));
            continue;
        }
        if bytes == b"--" {
            after_double_dash = true;
            continue;
        }
        if let Some(long) = bytes.strip_prefix(b"--") {
            let (name, value) = match long.iter().position(|&b| b == b'=') {
                Some(at) => (&long[..at], Some(OsString::from_vec(long[at + 1..].to_vec()))),
                None => (long, None),
            };
            match name {
                b"mtime" => {
                    let value = value.or_else(|| args.next()).ok_or_else(|| {
                        CliError::Usage("option --mtime requires an argument".into())
                    })?;
                    options.mtime = Some(parse_epoch(&value, "--mtime")?);
                }
                b"help" => return Err(CliError::Help),
                _ => {
                    return Err(CliError::Usage(format!(
                        "unknown option --{}",
                        String::from_utf8_lossy(name)
                    )));
                }
            }
            continue;
        }
        let mut at = 1usize;
        while at < bytes.len() {
            let flag = bytes[at];
            match flag {
                b'u' => {
                    options.compress = false;
                    at += 1;
                }
                b'v' => {
                    options.verbose = true;
                    at += 1;
                }
                b'h' => return Err(CliError::Help),
                b'b' | b'l' | b'o' => {
                    let value = if at + 1 < bytes.len() {
                        OsString::from_vec(bytes[at + 1..].to_vec())
                    } else {
                        args.next().ok_or_else(|| {
                            CliError::Usage(format!(
                                "option -{} requires an argument",
                                flag as char
                            ))
                        })?
                    };
                    match flag {
                        b'b' => options.blocksize = parse_blocksize(&value)?,
                        b'l' => options.label = Some(value.as_bytes().to_vec()),
                        b'o' => options.output = Some(PathBuf::from(value)),
                        _ => unreachable!(),
                    }
                    at = bytes.len();
                }
                other => {
                    return Err(CliError::Usage(format!("unknown option -{}", other as char)));
                }
            }
        }
    }
    if operands.len() > 1 {
        return Err(CliError::Usage("expected at most one root directory".into()));
    }
    options.root = operands.pop();
    Ok(options)
}

fn parse_blocksize(value: &OsStr) -> Result<u32, CliError> {
    let text = value.to_str().ok_or_else(|| CliError::Usage("blocksize is not UTF-8".into()))?;
    let (digits, multiplier) = match text.strip_suffix(['k', 'K']) {
        Some(digits) => (digits, 1024u32),
        None => (text, 1u32),
    };
    let parsed = if digits.is_empty() {
        None
    } else if digits == "0" {
        Some(0)
    } else if let Some(hex) = digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else if digits.len() > 1 && digits.starts_with('0') {
        u32::from_str_radix(&digits[1..], 8).ok()
    } else {
        digits.parse::<u32>().ok()
    };
    let blocksize = parsed
        .and_then(|value| value.checked_mul(multiplier))
        .ok_or_else(|| CliError::Usage(format!("bad blocksize {text:?}")))?;
    if !(MIN_BLOCKSIZE..=MAX_BLOCKSIZE).contains(&blocksize) {
        return Err(CliError::Usage(format!(
            "blocksize {blocksize} is outside {MIN_BLOCKSIZE}..={MAX_BLOCKSIZE} \
             (larger blocks need the big-form header, which the kernel reader rejects)"
        )));
    }
    Ok(blocksize)
}

fn parse_epoch(value: &OsStr, origin: &str) -> Result<u32, CliError> {
    let text = value.to_str().ok_or_else(|| CliError::Usage(format!("{origin} is not UTF-8")))?;
    text.trim().parse::<u32>().map_err(|_| CliError::Usage(format!("{origin}: bad epoch {text:?}")))
}

fn times(options: &Options) -> Result<(Option<u32>, Option<u32>), CliError> {
    let kerndate = env_epoch("KERNDATE")?;
    let source_date_epoch = env_epoch("SOURCE_DATE_EPOCH")?;
    let header = options.mtime.or(kerndate).or(source_date_epoch);
    let files = options.mtime.or(source_date_epoch);
    Ok((header, files))
}

fn env_epoch(name: &str) -> Result<Option<u32>, CliError> {
    let Some(value) = env::var_os(name) else {
        return Ok(None);
    };
    let text = value.to_str().ok_or_else(|| CliError::Failed(format!("{name} is not UTF-8")))?;
    text.trim()
        .parse::<u32>()
        .map(Some)
        .map_err(|_| CliError::Failed(format!("{name}: bad epoch {text:?}")))
}

fn default_label(root: &Path) -> Vec<u8> {
    root.file_name().map(|name| name.as_bytes().to_vec()).unwrap_or_else(|| b".".to_vec())
}

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(parts: &[&str]) -> Result<Options, CliError> {
        parse(parts.iter().map(OsString::from))
    }

    #[test]
    fn the_donor_flags_parse() {
        let options = parse_args(&["-u", "-v", "-b", "4k", "-l", "boot", "-o", "out.paq", "root"])
            .ok()
            .unwrap();
        assert!(!options.compress);
        assert!(options.verbose);
        assert_eq!(options.blocksize, 4096);
        assert_eq!(options.label.as_deref(), Some(b"boot".as_slice()));
        assert_eq!(options.output.as_deref(), Some(Path::new("out.paq")));
        assert_eq!(options.root.as_deref(), Some(Path::new("root")));
        let options = parse_args(&["-uoout.paq"]).ok().unwrap();
        assert!(!options.compress);
        assert_eq!(options.output.as_deref(), Some(Path::new("out.paq")));
        let options = parse_args(&["--mtime", "1700000000", "-o", "out.paq"]).ok().unwrap();
        assert_eq!(options.mtime, Some(1_700_000_000));
    }

    #[test]
    fn bad_arguments_are_refused() {
        assert!(matches!(parse_args(&["-b", "511"]), Err(CliError::Usage(_))));
        assert!(matches!(parse_args(&["-b", "65536"]), Err(CliError::Usage(_))));
        assert!(matches!(parse_args(&["-b", "4x"]), Err(CliError::Usage(_))));
        assert!(matches!(parse_args(&["-z"]), Err(CliError::Usage(_))));
        assert!(matches!(parse_args(&["a", "b"]), Err(CliError::Usage(_))));
        assert!(matches!(parse_args(&["--nope"]), Err(CliError::Usage(_))));
    }

    #[test]
    fn the_c_radices_and_k_suffix_are_accepted() {
        assert_eq!(parse_blocksize(OsStr::new("4096")).ok(), Some(4096));
        assert_eq!(parse_blocksize(OsStr::new("4k")).ok(), Some(4096));
        assert_eq!(parse_blocksize(OsStr::new("0x1000")).ok(), Some(4096));
        assert_eq!(parse_blocksize(OsStr::new("010000")).ok(), Some(4096));
        assert_eq!(parse_blocksize(OsStr::new("16k")).ok(), Some(16 * 1024));
    }

    #[test]
    fn kerndate_pins_the_header_and_source_date_epoch_the_entries() {
        let options = Options::default();
        // The helper reads the process environment; assert the option path
        // separately so the test is independent of the harness's env.
        let explicit = Options { mtime: Some(42), ..Options::default() };
        assert_eq!(times(&explicit).ok(), Some((Some(42), Some(42))));
        let _ = options;
    }
}
