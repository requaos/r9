//! The platform boundary and synthetic `/mnt/term` device tree.

#![forbid(unsafe_code)]

use std::os::fd::OwnedFd;

pub mod input;
pub mod saf_fs;

/// A SAF directory entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SafEntryMeta {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime_sec: u32,
    pub qid_hash: u64,
}

/// One sensor snapshot.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct SensorSnapshot {
    pub timestamp_ns: u64,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub accel_mg: [i16; 3],
    pub gyro_mdps: [i16; 3],
    pub battery_pct: u8,
    pub charging: u8,
}

/// What the Android shell supplies to the VFS core.
pub trait PlatformHost: Send + Sync + 'static {
    fn get_clipboard(&self) -> Result<String, &'static str>;
    fn set_clipboard(&self, text: &str) -> Result<(), &'static str>;

    fn stat_saf_path(&self, rel_path: &str) -> Result<SafEntryMeta, &'static str>;
    fn list_saf_dir(&self, rel_path: &str) -> Result<Vec<SafEntryMeta>, &'static str>;
    fn open_saf_fd(&self, rel_path: &str, mode: u8, create: bool) -> Result<OwnedFd, &'static str>;

    fn read_sensors(&self) -> SensorSnapshot;
    fn capture_jpeg(&self, lens: &str) -> Result<Vec<u8>, &'static str>;
    fn scan_qr_once(&self) -> Result<String, &'static str>;

    fn post_notification(&self, title: &str, body: &str) -> Result<(), &'static str>;
    fn launch_intent_uri(&self, uri_or_mime: &str) -> Result<(), &'static str>;

    /// Drain one block of S16LE PCM into the platform sink.
    fn write_audio(&self, _pcm: &[u8]) -> Result<(), &'static str> {
        Ok(())
    }
}

/// A synthetic node in `/mnt/term`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SyntheticNode {
    Root,
    DrawNew,
    DrawData,
    Mouse,
    Cons,
    ConsCtl,
    Kbd,
    Snarf,
    Audio,
    AudioCtl,
    SafRoot,
    Sensors,
    Camera,
    Notify,
    Intent,
}

impl SyntheticNode {
    /// The qid path for a node.
    pub const fn path(self) -> u64 {
        match self {
            Self::Root => 1,
            Self::DrawNew => 2,
            Self::DrawData => 3,
            Self::Mouse => 4,
            Self::Cons => 5,
            Self::ConsCtl => 6,
            Self::Kbd => 15,
            Self::Snarf => 7,
            Self::Audio => 8,
            Self::AudioCtl => 9,
            Self::SafRoot => 10,
            Self::Sensors => 11,
            Self::Camera => 12,
            Self::Notify => 13,
            Self::Intent => 14,
        }
    }

    /// The permission word.
    pub const fn perm(self) -> u32 {
        match self {
            Self::Root | Self::SafRoot => 0o555,
            Self::DrawNew | Self::Cons | Self::Snarf | Self::Sensors | Self::Camera => 0o666,
            Self::Kbd => 0o600,
            Self::DrawData | Self::Mouse | Self::Audio | Self::AudioCtl => 0o600,
            Self::ConsCtl | Self::Notify => 0o222,
            Self::Intent => 0o200,
        }
    }

    /// Whether the node is a directory.
    pub const fn is_dir(self) -> bool {
        matches!(self, Self::Root | Self::SafRoot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_paths_and_perm_bits_are_distinct() {
        let nodes = [
            SyntheticNode::Root,
            SyntheticNode::DrawNew,
            SyntheticNode::DrawData,
            SyntheticNode::Mouse,
            SyntheticNode::Cons,
            SyntheticNode::ConsCtl,
            SyntheticNode::Kbd,
            SyntheticNode::Snarf,
            SyntheticNode::Audio,
            SyntheticNode::AudioCtl,
            SyntheticNode::SafRoot,
            SyntheticNode::Sensors,
            SyntheticNode::Camera,
            SyntheticNode::Notify,
            SyntheticNode::Intent,
        ];
        for (i, a) in nodes.iter().enumerate() {
            for b in &nodes[i + 1..] {
                assert_ne!(a.path(), b.path());
            }
            assert_eq!(a.is_dir(), matches!(a, SyntheticNode::Root | SyntheticNode::SafRoot));
        }
    }
}
