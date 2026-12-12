//! `/android/storage/*` path rules and SAF directory operations.

#![forbid(unsafe_code)]

use std::os::fd::OwnedFd;

use crate::devs::{PlatformHost, SafEntryMeta};

/// A normalized relative SAF path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SafPath {
    components: Vec<String>,
}

impl SafPath {
    /// Parse a path relative to the SAF root.
    pub fn parse(path: &str) -> Result<Self, &'static str> {
        if path.starts_with('/') {
            return Err("SAF path must be relative");
        }
        if path.as_bytes().contains(&0) {
            return Err("NUL in SAF path");
        }
        let mut components = Vec::new();
        for part in path.split('/') {
            match part {
                "" | "." => continue,
                ".." => return Err("SAF path escapes the root"),
                _ if part.len() > 255 => return Err("SAF path component over 255 bytes"),
                _ => components.push(part.to_string()),
            }
        }
        Ok(Self { components })
    }

    /// The path's components.
    pub fn components(&self) -> &[String] {
        &self.components
    }

    /// The path as `a/b/c`.
    pub fn as_string(&self) -> String {
        self.components.join("/")
    }

    /// The last component, or `""` for the root.
    pub fn name(&self) -> &str {
        self.components.last().map(String::as_str).unwrap_or("")
    }
}

/// A opened SAF file with the host's metadata.
pub struct SafFile {
    pub meta: SafEntryMeta,
    pub fd: OwnedFd,
}

/// Stat one entry under the SAF root.
pub fn stat(host: &dyn PlatformHost, path: &str) -> Result<SafEntryMeta, &'static str> {
    let path = SafPath::parse(path)?;
    host.stat_saf_path(&path.as_string())
}

/// List a directory under the SAF root.
pub fn list(host: &dyn PlatformHost, path: &str) -> Result<Vec<SafEntryMeta>, &'static str> {
    let path = SafPath::parse(path)?;
    let mut entries = host.list_saf_dir(&path.as_string())?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(entries)
}

/// Open a SAF path as a detached native descriptor.
pub fn open(
    host: &dyn PlatformHost,
    path: &str,
    mode: u8,
    create: bool,
) -> Result<SafFile, &'static str> {
    let path = SafPath::parse(path)?;
    if path.components().is_empty() && create {
        return Err("cannot create the SAF root");
    }
    let key = path.as_string();
    let meta = host.stat_saf_path(&key)?;
    let fd = host.open_saf_fd(&key, mode, create)?;
    Ok(SafFile { meta, fd })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devs::{SensorSnapshot, SyntheticNode};
    use std::fs::File;

    #[test]
    fn paths_are_relative_and_cannot_escape() {
        assert_eq!(SafPath::parse("Documents/./a.txt").unwrap().as_string(), "Documents/a.txt");
        assert_eq!(SafPath::parse("").unwrap().as_string(), "");
        assert_eq!(SafPath::parse("a//b").unwrap().components(), &["a", "b"]);
        assert_eq!(SafPath::parse("/etc/passwd"), Err("SAF path must be relative"));
        assert_eq!(SafPath::parse("a/../b"), Err("SAF path escapes the root"));
        assert_eq!(SafPath::parse("a\0b"), Err("NUL in SAF path"));
        assert_eq!(SafPath::parse(&"x".repeat(256)), Err("SAF path component over 255 bytes"));
        assert_eq!(SafPath::parse("Documents/report.pdf").unwrap().name(), "report.pdf");
    }

    struct FakeHost;

    impl PlatformHost for FakeHost {
        fn get_clipboard(&self) -> Result<String, &'static str> {
            Ok("clip".to_string())
        }
        fn set_clipboard(&self, _text: &str) -> Result<(), &'static str> {
            Ok(())
        }
        fn stat_saf_path(&self, rel_path: &str) -> Result<SafEntryMeta, &'static str> {
            Ok(SafEntryMeta {
                name: rel_path.rsplit('/').next().unwrap_or("").to_string(),
                is_dir: false,
                size: 3,
                mtime_sec: 1,
                qid_hash: 7,
            })
        }
        fn list_saf_dir(&self, _rel_path: &str) -> Result<Vec<SafEntryMeta>, &'static str> {
            Ok(vec![
                SafEntryMeta {
                    name: "b".to_string(),
                    is_dir: false,
                    size: 1,
                    mtime_sec: 0,
                    qid_hash: 2,
                },
                SafEntryMeta {
                    name: "a".to_string(),
                    is_dir: true,
                    size: 0,
                    mtime_sec: 0,
                    qid_hash: 1,
                },
            ])
        }
        fn open_saf_fd(
            &self,
            _rel_path: &str,
            _mode: u8,
            _create: bool,
        ) -> Result<OwnedFd, &'static str> {
            let file = File::open("/dev/null").map_err(|_| "no /dev/null")?;
            Ok(file.into())
        }
        fn read_sensors(&self) -> SensorSnapshot {
            SensorSnapshot::default()
        }
        fn capture_jpeg(&self, _lens: &str) -> Result<Vec<u8>, &'static str> {
            Ok(Vec::new())
        }
        fn scan_qr_once(&self) -> Result<String, &'static str> {
            Ok(String::new())
        }
        fn post_notification(&self, _title: &str, _body: &str) -> Result<(), &'static str> {
            Ok(())
        }
        fn launch_intent_uri(&self, _uri_or_mime: &str) -> Result<(), &'static str> {
            Ok(())
        }
    }

    #[test]
    fn list_is_sorted_and_open_returns_a_descriptor() {
        let host = FakeHost;
        let entries = list(&host, "Documents").expect("list");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "a");
        assert!(entries[0].is_dir);
        let file = open(&host, "Documents/report.pdf", 0, false).expect("open");
        assert_eq!(file.meta.name, "report.pdf");
        assert_eq!(SyntheticNode::SafRoot.perm(), 0o555);
    }
}
