//! The `/net` file surface behind a trait: the real tree for r9, an
//! in-memory tree for host tests.  Nothing above this module opens a
//! `/net` path directly, so every control-string builder is testable.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Read, write and list the files of one network stack.
pub trait NetFs {
    fn read(&mut self, path: &str) -> io::Result<Vec<u8>>;
    fn write(&mut self, path: &str, data: &[u8]) -> io::Result<()>;
    fn list(&self, dir: &str) -> io::Result<Vec<String>>;

    fn read_str(&mut self, path: &str) -> io::Result<String> {
        Ok(String::from_utf8_lossy(&self.read(path)?).into_owned())
    }

    fn write_str(&mut self, path: &str, s: &str) -> io::Result<()> {
        self.write(path, s.as_bytes())
    }
}

/// The mounted tree, normally `/net`.
#[derive(Debug, Clone)]
pub struct RealNet {
    pub root: PathBuf,
}

impl RealNet {
    pub fn new(root: impl Into<PathBuf>) -> RealNet {
        RealNet { root: root.into() }
    }

    pub fn net() -> RealNet {
        RealNet::new("/net")
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }
}

impl NetFs for RealNet {
    fn read(&mut self, path: &str) -> io::Result<Vec<u8>> {
        fs::read(self.path(path))
    }

    fn write(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
        use std::io::Write;
        let mut f = fs::OpenOptions::new().write(true).open(self.path(path))?;
        f.write_all(data)
    }

    fn list(&self, dir: &str) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(self.path(dir))? {
            out.push(entry?.file_name().to_string_lossy().into_owned());
        }
        out.sort();
        Ok(out)
    }
}

/// A `/net` tree in memory.  `clone` files answer the next conversation
/// number, as devip's do.
#[derive(Debug, Default, Clone)]
pub struct MockNet {
    pub files: BTreeMap<String, Vec<u8>>,
    pub dirs: BTreeSet<String>,
    pub clones: BTreeMap<String, u32>,
}

impl MockNet {
    pub fn new() -> MockNet {
        MockNet::default()
    }

    pub fn with_file(mut self, path: &str, data: impl Into<Vec<u8>>) -> MockNet {
        self.set(path, data);
        self
    }

    pub fn set(&mut self, path: &str, data: impl Into<Vec<u8>>) {
        self.files.insert(path.trim_matches('/').into(), data.into());
        let mut p = Path::new(path.trim_matches('/')).parent();
        while let Some(dir) = p {
            if !dir.as_os_str().is_empty() {
                self.dirs.insert(dir.to_string_lossy().into_owned());
            }
            p = dir.parent();
        }
    }

    pub fn get(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path.trim_matches('/')).map(Vec::as_slice)
    }

    /// Preload a protocol's `clone` file.
    pub fn proto(&mut self, proto: &str) {
        self.set(&format!("{proto}/clone"), "0");
        self.clones.insert(proto.into(), 0);
    }

    pub fn writes(&self) -> impl Iterator<Item = (&String, &Vec<u8>)> {
        self.files.iter()
    }
}

impl NetFs for MockNet {
    fn read(&mut self, path: &str) -> io::Result<Vec<u8>> {
        let key = path.trim_matches('/');
        if let Some(proto) = key.strip_suffix("/clone") {
            let n = self.clones.entry(proto.into()).or_insert(0);
            *n += 1;
            return Ok(n.to_string().into_bytes());
        }
        self.files.get(key).cloned().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("no such file: {path}"))
        })
    }

    fn write(&mut self, path: &str, data: &[u8]) -> io::Result<()> {
        let key = path.trim_matches('/').to_string();
        self.set(&key, data.to_vec());
        Ok(())
    }

    fn list(&self, dir: &str) -> io::Result<Vec<String>> {
        let dir = dir.trim_matches('/');
        let mut out = BTreeSet::new();
        for path in self.files.keys() {
            if let Some(rest) = path.strip_prefix(&format!("{dir}/"))
                && !rest.is_empty() {
                    out.insert(rest.split('/').next().unwrap().to_string());
                }
        }
        if out.is_empty() && !self.dirs.contains(dir) && !self.files.contains_key(dir) {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("no such dir: {dir}")));
        }
        Ok(out.into_iter().collect())
    }
}

/// Open a protocol clone and return the conversation directory
/// (`tcp/3`) it names.
pub fn clone_conv(fs: &mut dyn NetFs, proto: &str) -> io::Result<String> {
    let text = fs.read_str(&format!("{proto}/clone"))?;
    let n = text.trim();
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_digit()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "clone did not name a conversation"));
    }
    Ok(format!("{proto}/{n}"))
}

/// The first whitespace-separated field of each line of a file.
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_number_up() {
        let mut net = MockNet::new();
        net.proto("tcp");
        assert_eq!(clone_conv(&mut net, "tcp").unwrap(), "tcp/1");
        assert_eq!(clone_conv(&mut net, "tcp").unwrap(), "tcp/2");
    }

    #[test]
    fn writes_are_readable_again() {
        let mut net = MockNet::new();
        net.write_str("ipifc/0/ctl", "add 10.0.0.2 255.255.255.0").unwrap();
        assert_eq!(net.read_str("ipifc/0/ctl").unwrap(), "add 10.0.0.2 255.255.255.0");
        assert_eq!(net.list("ipifc/0").unwrap(), vec!["ctl".to_string()]);
    }
}
