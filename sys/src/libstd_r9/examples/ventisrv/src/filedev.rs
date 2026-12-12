//! The store's device over one file: `#S/sdF0/data` on r9, or any regular
//! file on the host.
//!
//! The trait's `read_at` and `write_at` are one seek and one transfer under
//! `&self`; `std::fs::File`'s `Read`/`Write`/`Seek` for `&File` keep the
//! handle uncopied.  The server is single-conversation, so two transfers
//! never interleave.  `flush` is `sync_all`; a file has no DISCARD, so
//! `trim` answers [`DevError::Unsupported`] and GC reports it (13-06).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use venti::blockdev::{BlockDevice, DevError};

/// A [`BlockDevice`] over an open file.
pub struct FileBlockDev {
    file: File,
    size: u64,
}

impl FileBlockDev {
    /// Open the device file and take its size from its end.
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<FileBlockDev> {
        let file = File::options().read(true).write(true).open(path)?;
        let size = (&file).seek(SeekFrom::End(0))?;
        Ok(FileBlockDev { file, size })
    }

    /// The file itself, for a caller that must format or inspect it.
    pub fn file(&self) -> &File {
        &self.file
    }
}

impl BlockDevice for FileBlockDev {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// A unique path under the system's temporary directory, removed by
    /// the caller.
    fn temp_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("ventisrv-{tag}-{}-{nanos}", std::process::id()))
    }

    fn temp_device(tag: &str, size: u64) -> (PathBuf, FileBlockDev) {
        let path = temp_path(tag);
        let file = File::create(&path).expect("creates the device file");
        file.set_len(size).expect("sizes the device file");
        drop(file);
        let dev = FileBlockDev::open(&path).expect("opens the device");
        (path, dev)
    }

    #[test]
    fn writes_read_back_at_their_offsets_and_past_the_end_is_refused() {
        let (path, mut dev) = temp_device("roundtrip", 8192);
        assert_eq!(dev.size(), 8192);
        dev.write_at(0, b"head").unwrap();
        dev.write_at(4096, b"middle").unwrap();
        dev.write_at(8188, b"tail").unwrap();
        let mut buf = [0u8; 4];
        dev.read_at(0, &mut buf).unwrap();
        assert_eq!(&buf, b"head");
        let mut mid = [0u8; 6];
        dev.read_at(4096, &mut mid).unwrap();
        assert_eq!(&mid, b"middle");
        let mut tail = [0u8; 4];
        dev.read_at(8188, &mut tail).unwrap();
        assert_eq!(&tail, b"tail");
        dev.flush().unwrap();
        assert_eq!(dev.read_at(8189, &mut [0u8; 4]), Err(DevError::OutOfRange));
        assert_eq!(dev.write_at(u64::MAX, b"x"), Err(DevError::OutOfRange));
        assert_eq!(dev.trim(0, 4096), Err(DevError::Unsupported));
        drop(dev);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_device_survives_reopening() {
        let (path, mut dev) = temp_device("reopen", 4096);
        dev.write_at(123, b"persisted").unwrap();
        dev.flush().unwrap();
        drop(dev);
        let dev = FileBlockDev::open(&path).unwrap();
        let mut buf = [0u8; 9];
        dev.read_at(123, &mut buf).unwrap();
        assert_eq!(&buf, b"persisted");
        drop(dev);
        let _ = std::fs::remove_file(path);
    }
}
