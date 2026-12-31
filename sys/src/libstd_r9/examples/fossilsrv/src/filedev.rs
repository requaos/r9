//! The Fossil store's device over one file: `#S/sdF0/data` on r9, or any
//! regular file on the host.
//!
//! The same seam as `ventisrv`'s: one seek and one transfer under `&self`,
//! `flush` is a real barrier (`sync_all`), and a file has no DISCARD, so GC's
//! trim answers [`DevError::Unsupported`] and the sweep reports it.
//!
//! On the host, `sync_all` is the host barrier and reports
//! [`DurabilityCapability::FlushFua`]. On r9, `sync_all` reaches the real
//! `SYNC` syscall; the open probe refuses a file whose backend cannot complete
//! that barrier, and every flush preserves `Unsupported` versus `Io`.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use venti::blockdev::{
    BlockDevice, DevError, DurabilityCapability, DurableBlockDevice, require_durable,
};

/// A [`BlockDevice`] over an open file.
pub struct FileBlockDev {
    file: File,
    size: u64,
    capability: DurabilityCapability,
}

impl FileBlockDev {
    /// Open the device file and take its size from its end.
    #[allow(unexpected_cfgs)]
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<FileBlockDev> {
        let file = File::options().read(true).write(true).open(path)?;
        let size = (&file).seek(SeekFrom::End(0))?;
        #[cfg(not(target_os = "r9"))]
        let capability = DurabilityCapability::FlushFua;
        #[cfg(target_os = "r9")]
        let capability = match file.sync_all() {
            Ok(()) => DurabilityCapability::FlushFua,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                DurabilityCapability::Unsupported
            }
            Err(error) => return Err(error),
        };
        let dev = FileBlockDev { file, size, capability };
        require_durable(&dev).map_err(|_| {
            io::Error::new(io::ErrorKind::Unsupported, "file device does not support durable sync")
        })?;
        Ok(dev)
    }

    /// The file itself, for a caller that must format or inspect it.
    pub fn file(&self) -> &File {
        &self.file
    }
}

fn map_sync_error(error: io::Error) -> DevError {
    match error.kind() {
        io::ErrorKind::Unsupported => DevError::Unsupported,
        _ => DevError::Io,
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
        DurableBlockDevice::flush(self)
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn trim(&mut self, _offset: u64, _len: u64) -> Result<(), DevError> {
        Err(DevError::Unsupported)
    }
}

impl DurableBlockDevice for FileBlockDev {
    fn capability(&self) -> DurabilityCapability {
        self.capability
    }

    fn flush(&mut self) -> Result<(), DevError> {
        match self.file.sync_all() {
            Ok(()) => {
                self.capability = DurabilityCapability::FlushFua;
                Ok(())
            }
            Err(error) => {
                let mapped = map_sync_error(error);
                if mapped == DevError::Unsupported {
                    self.capability = DurabilityCapability::Unsupported;
                }
                Err(mapped)
            }
        }
    }

    fn write_fua(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        BlockDevice::write_at(self, offset, buf)?;
        DurableBlockDevice::flush(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("fossilsrv-{tag}-{}-{nanos}", std::process::id()))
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
    fn durable_capability_and_write_fua_reach_the_file() {
        let (path, mut dev) = temp_device("fua", 8192);
        assert_eq!(dev.capability(), DurabilityCapability::FlushFua);
        assert_eq!(require_durable(&dev), Ok(DurabilityCapability::FlushFua));
        dev.write_fua(100, b"first").unwrap();
        DurableBlockDevice::flush(&mut dev).unwrap();
        BlockDevice::flush(&mut dev).unwrap();
        drop(dev);
        let mut dev = FileBlockDev::open(&path).unwrap();
        let mut buf = [0u8; 5];
        dev.read_at(100, &mut buf).unwrap();
        assert_eq!(&buf, b"first");
        assert!(DurableBlockDevice::write_fua(&mut dev, 10, b"x").is_ok());
        assert_eq!(
            DurableBlockDevice::write_fua(&mut dev, 8190, b"long"),
            Err(DevError::OutOfRange)
        );
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sync_error_mapping_preserves_unsupported() {
        let unsupported = io::Error::new(io::ErrorKind::Unsupported, "no barrier");
        assert_eq!(map_sync_error(unsupported), DevError::Unsupported);
        let other = io::Error::new(io::ErrorKind::Other, "io failed");
        assert_eq!(map_sync_error(other), DevError::Io);
        let not_found = io::Error::new(io::ErrorKind::NotFound, "missing");
        assert_eq!(map_sync_error(not_found), DevError::Io);
    }
}
