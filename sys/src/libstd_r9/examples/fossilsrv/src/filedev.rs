//! The Fossil store's device over one file: `#S/sdF0/data` on r9, or any
//! regular file on the host.
//!
//! The same seam as `ventisrv`'s: one seek and one transfer under `&self`,
//! `flush` is `sync_all`, and a file has no DISCARD, so GC's trim answers
//! [`DevError::Unsupported`] and the sweep reports it.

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
