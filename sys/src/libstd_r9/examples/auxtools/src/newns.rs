//! `auth/newns`: a thin adapter over `init`'s `/lib/namespace` parser.
//!
//! The grammar, quoting, `$name` expansion and includes live in
//! [`init::newns`]; this module only translates its callbacks into the
//! backend the CLI records or applies.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use init::newns as shared;

/// The flags a `bind` or `mount` line carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NsFlags {
    /// `-a`: place the new mount after the old ones.
    pub after: bool,
    /// `-b`: place it before.
    pub before: bool,
    /// `-c`: create the mount point.
    pub create: bool,
    /// `-C`: cache the mount.
    pub cache: bool,
    /// Other single-letter flags, for diagnostics.
    pub other: BTreeSet<char>,
}

impl From<shared::NsFlags> for NsFlags {
    fn from(flags: shared::NsFlags) -> Self {
        Self {
            after: flags.after,
            before: flags.before,
            create: flags.create,
            cache: flags.cache,
            other: BTreeSet::new(),
        }
    }
}

/// The operations a namespace applies to.
pub trait Backend {
    /// Mount a 9P service or file.
    fn mount(
        &mut self,
        flags: &NsFlags,
        source: &str,
        mountpoint: &str,
        spec: Option<&str>,
    ) -> Result<(), String>;
    /// Bind an existing tree.
    fn bind(&mut self, flags: &NsFlags, source: &str, mountpoint: &str) -> Result<(), String>;
    /// Remove a mount.
    fn unmount(&mut self, mountpoint: &str) -> Result<(), String>;
    /// Change the working directory.
    fn chdir(&mut self, directory: &str) -> Result<(), String>;
    /// `clear`: a new, empty namespace.
    fn clear(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// `import`: mount another machine's tree.
    fn import(
        &mut self,
        _flags: &NsFlags,
        _system: &str,
        _tree: &str,
        _target: &str,
    ) -> Result<(), String> {
        Err(String::from("import is not supported"))
    }
}

/// A parsed namespace file.
#[derive(Clone, Debug)]
pub struct Namespace {
    text: String,
    path: String,
}

impl Namespace {
    /// Parse a namespace file.  Blank lines and `#` comments are ignored.
    pub fn parse(text: &str) -> Result<Self, String> {
        Ok(Self { text: text.to_owned(), path: String::from("<memory>") })
    }

    /// Read and parse a namespace file.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        Ok(Self { text: fs::read_to_string(path)?, path: path.display().to_string() })
    }

    /// Apply the operations to a backend.
    pub fn apply(&self, backend: &mut dyn Backend) -> Result<(), String> {
        let mut ops = Ops { backend, text: Some(self.text.clone()) };
        shared::add(&mut ops, &self.path)
    }
}

struct Ops<'a> {
    backend: &'a mut dyn Backend,
    text: Option<String>,
}

impl shared::NamespaceOps for Ops<'_> {
    fn new_namespace(&mut self) -> Result<(), String> {
        self.backend.clear()
    }

    fn clear_namespace(&mut self) -> Result<(), String> {
        self.backend.clear()
    }

    fn bind(&mut self, source: &str, target: &str, flags: shared::NsFlags) -> Result<(), String> {
        self.backend.bind(&flags.into(), source, target)
    }

    fn mount(
        &mut self,
        source: &str,
        target: &str,
        aname: &str,
        flags: shared::NsFlags,
    ) -> Result<(), String> {
        let spec = (!aname.is_empty()).then_some(aname);
        self.backend.mount(&flags.into(), source, target, spec)
    }

    fn unmount(&mut self, _source: Option<&str>, target: &str) -> Result<(), String> {
        self.backend.unmount(target)
    }

    fn chdir(&mut self, path: &str) -> Result<(), String> {
        self.backend.chdir(path)
    }

    fn import(
        &mut self,
        system: &str,
        tree: &str,
        target: &str,
        flags: shared::NsFlags,
    ) -> Result<(), String> {
        self.backend.import(&flags.into(), system, tree, target)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        if let Some(text) = self.text.take() {
            return Ok(text.into_bytes());
        }
        fs::read(path).map_err(|error| error.to_string())
    }

    fn env(&mut self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn set_env(&mut self, _name: &str, _value: &str) -> Result<(), String> {
        Ok(())
    }
}

/// A backend that records operations, for `-d` and for tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordingBackend {
    /// The operations as `verb flags source mountpoint`.
    pub operations: Vec<String>,
}

impl Backend for RecordingBackend {
    fn mount(
        &mut self,
        flags: &NsFlags,
        source: &str,
        mountpoint: &str,
        spec: Option<&str>,
    ) -> Result<(), String> {
        self.operations.push(format!(
            "mount {}{} {}{}",
            flags_text(flags),
            source,
            mountpoint,
            spec.map(|spec| format!(" {spec}")).unwrap_or_default()
        ));
        Ok(())
    }

    fn bind(&mut self, flags: &NsFlags, source: &str, mountpoint: &str) -> Result<(), String> {
        self.operations.push(format!("bind {}{} {}", flags_text(flags), source, mountpoint));
        Ok(())
    }

    fn unmount(&mut self, mountpoint: &str) -> Result<(), String> {
        self.operations.push(format!("unmount {mountpoint}"));
        Ok(())
    }

    fn chdir(&mut self, directory: &str) -> Result<(), String> {
        self.operations.push(format!("cd {directory}"));
        Ok(())
    }

    fn clear(&mut self) -> Result<(), String> {
        self.operations.push(String::from("clear"));
        Ok(())
    }

    fn import(
        &mut self,
        flags: &NsFlags,
        system: &str,
        tree: &str,
        target: &str,
    ) -> Result<(), String> {
        self.operations.push(format!("import {}{} {tree} {target}", flags_text(flags), system));
        Ok(())
    }
}

fn flags_text(flags: &NsFlags) -> String {
    let mut out = String::new();
    if flags.after {
        out.push_str("-a ");
    }
    if flags.before {
        out.push_str("-b ");
    }
    if flags.create {
        out.push_str("-c ");
    }
    if flags.cache {
        out.push_str("-C ");
    }
    for flag in &flags.other {
        out.push('-');
        out.push(*flag);
        out.push(' ');
    }
    out
}

/// The default namespace file.
pub fn default_namespace() -> PathBuf {
    PathBuf::from("/lib/namespace")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMESPACE: &str = r#"
# a normal namespace
mount -ac /srv/boot /root
bind -b /usr/glenda /usr
bind /proc /proc
mount -N tcp!fs!564 /n/fs "/a spec"
unmount /n/old
cd /usr/glenda
clear
"#;

    #[test]
    fn parse_mounts_binds_and_flags() {
        let ns = Namespace::parse(NAMESPACE).unwrap();
        let mut backend = RecordingBackend::default();
        ns.apply(&mut backend).unwrap();
        assert_eq!(
            backend.operations,
            vec![
                "mount -a -c /srv/boot /root",
                "bind -b /usr/glenda /usr",
                "bind /proc /proc",
                "unmount /n/old",
                "cd /usr/glenda",
                "clear",
            ]
        );
    }

    #[test]
    fn unsupported_flags_and_shapes_are_skipped_like_the_donor() {
        let ns = Namespace::parse("bind -N /a /b\nmount -z /a /b\nbind only-one\n").unwrap();
        let mut backend = RecordingBackend::default();
        ns.apply(&mut backend).unwrap();
        assert!(backend.operations.is_empty(), "{:?}", backend.operations);
    }

    #[test]
    fn comments_and_single_quotes_are_handled() {
        let ns = Namespace::parse("# x\nbind '/a b' '/c d'\n").unwrap();
        let mut backend = RecordingBackend::default();
        ns.apply(&mut backend).unwrap();
        assert_eq!(backend.operations, vec![String::from("bind /a b /c d")]);
    }

    #[test]
    fn includes_are_read_through_the_backend() {
        let dir = crate::util::TempDir::new("newns").unwrap();
        let main = dir.join("namespace");
        let extra = dir.join("extra");
        fs::write(&main, "bind /a /b\n. ").unwrap();
        fs::write(&extra, "cd /inner\n").unwrap();
        let mut text = fs::read_to_string(&main).unwrap();
        text.push_str(&extra.display().to_string());
        text.push('\n');
        fs::write(&main, text).unwrap();
        let ns = Namespace::load(&main).unwrap();
        let mut backend = RecordingBackend::default();
        ns.apply(&mut backend).unwrap();
        assert_eq!(backend.operations, vec!["bind /a /b", "cd /inner"]);
    }
}
