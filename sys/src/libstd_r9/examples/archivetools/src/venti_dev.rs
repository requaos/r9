//! A Venti block device over a host file: the CLI's `-f` store.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use venti::blockdev::{BlockDevice, DevError};

/// An open host file as a byte-addressed device.
pub struct FileDev {
    file: File,
    size: u64,
}

impl FileDev {
    /// Open an existing Venti image.
    pub fn open(path: &Path) -> Result<FileDev, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|error| format!("venti: {}: {error}", path.display()))?;
        let size = file
            .metadata()
            .map_err(|error| format!("venti: {}: {error}", path.display()))?
            .len();
        Ok(FileDev { file, size })
    }

    /// Create a zeroed image of `size` bytes.
    pub fn create(path: &Path, size: u64) -> Result<FileDev, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)
            .map_err(|error| format!("venti: {}: {error}", path.display()))?;
        file.set_len(size)
            .map_err(|error| format!("venti: {}: {error}", path.display()))?;
        Ok(FileDev { file, size })
    }
}

impl BlockDevice for FileDev {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut file = &self.file;
        file.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        file.read_exact(buf).map_err(|_| DevError::Io)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        self.file.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        self.file.write_all(buf).map_err(|_| DevError::Io)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.file.sync_all().map_err(|_| DevError::Io)
    }

    fn size(&self) -> u64 {
        self.size
    }
}
