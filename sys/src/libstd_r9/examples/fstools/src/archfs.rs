//! archfs — mount a tar or zip archive as a 9P tree.
//!
//! The archive's format is its first bytes: `ustar` in a tar header, or a
//! zip local header.  The tree is the same one `tarfs` and `zipfs` serve,
//! so this is the one entry point for either.

use std::path::Path;

use archivetools::{tar, zip};

/// Read an archive of either format.
pub fn entries(bytes: &[u8]) -> Result<Vec<tar::Entry>, String> {
    if bytes.len() >= 512 && &bytes[257..262] == b"ustar" {
        tar::entries(bytes)
    } else if bytes.len() >= 4 && bytes[..4] == [0x50, 0x4b, 0x03, 0x04] {
        zip::entries(bytes)
    } else {
        Err("archfs: unknown archive format".into())
    }
}

/// The tree of an archive file.
pub fn open(path: &Path) -> Result<archivetools::Tree, String> {
    let bytes = std::fs::read(path).map_err(|error| format!("archfs: {}: {error}", path.display()))?;
    Ok(archivetools::Tree::from_entries(&entries(&bytes)?))
}
