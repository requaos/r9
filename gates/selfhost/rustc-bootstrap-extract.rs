// gates/selfhost/rustc-bootstrap-extract.rs — disposable host Fossil reader
// for the Stage P5/SELF-06 Part 2 compiler-bootstrap gates.  Reads files from
// a packed fossil.img + R9VIDX01 index without mounting or modifying it.
#![forbid(unsafe_code)]

use fossil::fs::{Fs, FsOptions};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use venti::blockdev::{BlockDevice, DevError};

struct FileDev {
    file: File,
    size: u64,
}

impl FileDev {
    fn open(path: &Path) -> std::io::Result<FileDev> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(FileDev { file, size })
    }
}

impl BlockDevice for FileDev {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut handle = &self.file;
        handle.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        handle.read_exact(buf).map_err(|_| DevError::Io)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut handle = &self.file;
        handle.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        handle.write_all(buf).map_err(|_| DevError::Io)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.file.sync_all().map_err(|_| DevError::Io)
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn trim(&mut self, _offset: u64, _len: u64) -> Result<(), DevError> {
        Err(DevError::Unsupported)
    }
}

fn extract(args: &[String]) -> Result<(), String> {
    if args.len() < 4 || (args.len() - 3) % 2 != 0 {
        return Err("usage: extract <fossil.img> <index.img|-> <out-dir> <src> <dest> [...]".into());
    }
    let image = PathBuf::from(&args[0]);
    let out_dir = PathBuf::from(&args[2]);
    let budget = env::var("R9_EXTRACT_BUDGET_MIB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(384)
        * 1024
        * 1024;
    let options = FsOptions::new(budget, 4 * 1024 * 1024);
    let dev = FileDev::open(&image).map_err(|e| format!("open {}: {e}", image.display()))?;
    let mut fs = if args[1] == "-" {
        Fs::open(dev, options).map_err(|e| format!("open Fossil image: {e}"))?
    } else {
        let index_path = PathBuf::from(&args[1]);
        let index_dev = FileDev::open(&index_path)
            .map_err(|e| format!("open {}: {e}", index_path.display()))?;
        Fs::open_with_disk_index(dev, index_dev, options)
            .map_err(|e| format!("open Fossil image with index: {e}"))?
    };
    let mut i = 3;
    while i + 1 < args.len() {
        let src = &args[i];
        let dest = out_dir.join(&args[i + 1]);
        i += 2;
        let entry = fs.lookup(src.as_bytes()).map_err(|e| format!("lookup /{src}: {e}"))?;
        let mut data = vec![0u8; entry.size as usize];
        let mut offset = 0usize;
        while offset < data.len() {
            let n = fs
                .read(src.as_bytes(), offset as u64, &mut data[offset..])
                .map_err(|e| format!("read /{src} at {offset}: {e}"))?;
            if n == 0 {
                return Err(format!("short read of /{src} at {offset}"));
            }
            offset += n;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        }
        fs::write(&dest, &data).map_err(|e| format!("write {}: {e}", dest.display()))?;
        println!("fossil-extract: /{src} -> {} ({} bytes)", dest.display(), data.len());
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) != Some("extract") {
        eprintln!("usage: rustc-bootstrap-extract extract ...");
        std::process::exit(2);
    }
    if let Err(error) = extract(&args[2..]) {
        eprintln!("rustc-bootstrap-extract: {error}");
        std::process::exit(1);
    }
}
