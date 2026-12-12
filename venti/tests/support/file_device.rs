//! A std-only sparse file `BlockDevice` for the host scale test (D-29).
//!
//! Test code, not the crate: the engine's core never sees `std::fs`.  The
//! file is created with `create_new`, truncated to its full size (a sparse
//! hole costs nothing), read and written with positional I/O, and removed
//! in `Drop` on the pass and the failure paths alike.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

use venti::blockdev::{BlockDevice, DevError};

/// A file of `len` bytes that allocates only the pages written.
pub struct FileDevice {
    file: File,
    path: PathBuf,
    len: u64,
}

impl FileDevice {
    /// Create a new sparse file at `path` of `len` bytes.
    pub fn new_sparse(path: impl AsRef<Path>, len: u64) -> io::Result<FileDevice> {
        let path = path.as_ref().to_path_buf();
        let file = OpenOptions::new().read(true).write(true).create_new(true).open(&path)?;
        if let Err(error) = file.set_len(len) {
            let _ = std::fs::remove_file(&path);
            return Err(error);
        }
        Ok(FileDevice { file, path, len })
    }

    /// The bytes the file actually occupies, from its 512-byte blocks.
    pub fn allocated_bytes(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.blocks() * 512)
    }

    /// The file's path, for a test's cleanup assertion.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl BlockDevice for FileDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        check_range(self.len, offset, buf.len())?;
        self.file.read_exact_at(buf, offset).map_err(|_| DevError::Io)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        check_range(self.len, offset, buf.len())?;
        self.file.write_all_at(buf, offset).map_err(|_| DevError::Io)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.file.sync_data().map_err(|_| DevError::Io)
    }

    fn size(&self) -> u64 {
        self.len
    }
}

impl Drop for FileDevice {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Check that `offset .. offset + len` lies inside `size`.
fn check_range(size: u64, offset: u64, len: usize) -> Result<(), DevError> {
    let end = offset.checked_add(len as u64).ok_or(DevError::OutOfRange)?;
    if end > size { Err(DevError::OutOfRange) } else { Ok(()) }
}
