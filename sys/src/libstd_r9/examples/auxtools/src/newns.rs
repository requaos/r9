//! `auth/newns`: parse a Plan 9 `/lib/namespace` file and apply it to a
//! namespace backend, then run a command in that namespace.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// The flags a `bind` or `mount` line carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NsFlags {
    /// `-a`: place the new mount after the old ones.
    pub after: bool,
    /// `-b`: place it before.
    pub before: bool,
    /// `-c`: create the mount point.
    pub create: bool,
    /// `-C`: do not create.
    pub no_create: bool,
    /// `-N`: no authentication.
    pub no_auth: bool,
    /// Other single-letter flags, for diagnostics.
    pub other: BTreeSet<char>,
}

/// One namespace operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// `mount source mountpoint [spec]`.
    Mount {
        /// Flags.
        flags: NsFlags,
        /// The server or file to mount.
        source: String,
        /// Where it appears.
        mountpoint: String,
        /// The 9P attach specifier.
        spec: Option<String>,
    },
    /// `bind source mountpoint`.
    Bind {
        /// Flags.
        flags: NsFlags,
        /// The existing tree.
        source: String,
        /// Where it appears.
        mountpoint: String,
    },
    /// `unmount mountpoint`.
    Unmount {
        /// The mount point.
        mountpoint: String,
    },
    /// `cd directory`, applied before the command runs.
    Chdir(String),
}

/// A parsed namespace file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Namespace {
    /// The operations, in file order.
    pub ops: Vec<Op>,
}

impl Namespace {
    /// Parse a namespace file.  Blank lines and `#` comments are ignored.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut ops = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields = split_fields(line);
            if fields.is_empty() {
                continue;
            }
            let (verb, operands) = (&fields[0], &fields[1..]);
            let mut flags = NsFlags::default();
            let mut at = 0;
            while at < operands.len() && operands[at].starts_with('-') && operands[at] != "-" {
                for flag in operands[at].trim_start_matches('-').chars() {
                    match flag {
                        'a' => flags.after = true,
                        'b' => flags.before = true,
                        'c' => flags.create = true,
                        'C' => flags.no_create = true,
                        'N' => flags.no_auth = true,
                        other => {
                            flags.other.insert(other);
                        }
                    }
                }
                at += 1;
            }
            let rest = &operands[at..];
            let op = match verb.as_str() {
                "mount" => {
                    if rest.len() < 2 {
                        return Err(format!(
                            "line {}: mount needs source and mountpoint",
                            index + 1
                        ));
                    }
                    Op::Mount {
                        flags,
                        source: rest[0].clone(),
                        mountpoint: rest[1].clone(),
                        spec: rest.get(2).cloned(),
                    }
                }
                "bind" => {
                    if rest.len() < 2 {
                        return Err(format!(
                            "line {}: bind needs source and mountpoint",
                            index + 1
                        ));
                    }
                    Op::Bind { flags, source: rest[0].clone(), mountpoint: rest[1].clone() }
                }
                "unmount" => {
                    if rest.is_empty() {
                        return Err(format!("line {}: unmount needs a mountpoint", index + 1));
                    }
                    Op::Unmount { mountpoint: rest[0].clone() }
                }
                "cd" => {
                    if rest.is_empty() {
                        return Err(format!("line {}: cd needs a directory", index + 1));
                    }
                    Op::Chdir(rest[0].clone())
                }
                other => return Err(format!("line {}: unknown operation {other}", index + 1)),
            };
            ops.push(op);
        }
        Ok(Self { ops })
    }

    /// Read and parse a namespace file.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = fs::read_to_string(path)?;
        Self::parse(&text)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }

    /// Apply the operations to a backend.
    pub fn apply(&self, backend: &mut dyn Backend) -> Result<(), String> {
        for op in &self.ops {
            match op {
                Op::Mount { flags, source, mountpoint, spec } => {
                    backend.mount(flags, source, mountpoint, spec.as_deref())?
                }
                Op::Bind { flags, source, mountpoint } => {
                    backend.bind(flags, source, mountpoint)?
                }
                Op::Unmount { mountpoint } => backend.unmount(mountpoint)?,
                Op::Chdir(directory) => backend.chdir(directory)?,
            }
        }
        Ok(())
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
}

/// A backend that records operations, for `-d` and for tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecordingBackend {
    /// The operations as `verb source mountpoint`.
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
    if flags.no_create {
        out.push_str("-C ");
    }
    if flags.no_auth {
        out.push_str("-N ");
    }
    for flag in &flags.other {
        out.push('-');
        out.push(*flag);
        out.push(' ');
    }
    out
}

/// Split a namespace line, honouring quotes and backslash escapes.
pub fn split_fields(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut have = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' | '\'' if quote.is_none() => {
                quote = Some(ch);
                have = true;
            }
            ch if Some(ch) == quote => quote = None,
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                have = true;
            }
            ch if ch.is_whitespace() && quote.is_none() => {
                if have {
                    out.push(std::mem::take(&mut current));
                    have = false;
                }
            }
            _ => {
                current.push(ch);
                have = true;
            }
        }
    }
    if have {
        out.push(current);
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
"#;

    #[test]
    fn parse_mounts_binds_and_flags() {
        let ns = Namespace::parse(NAMESPACE).unwrap();
        assert_eq!(ns.ops.len(), 6);
        let Op::Mount { flags, source, mountpoint, .. } = &ns.ops[0] else { panic!("mount") };
        assert!(flags.after && flags.create && !flags.before);
        assert_eq!(source, "/srv/boot");
        assert_eq!(mountpoint, "/root");
        let Op::Bind { flags, .. } = &ns.ops[1] else { panic!("bind") };
        assert!(flags.before);
        let Op::Mount { spec, .. } = &ns.ops[3] else { panic!("mount") };
        assert_eq!(spec.as_deref(), Some("/a spec"));
        let mut backend = RecordingBackend::default();
        ns.apply(&mut backend).unwrap();
        assert_eq!(backend.operations.len(), 6);
        assert!(backend.operations[0].starts_with("mount -a -c "));
        assert_eq!(backend.operations[5], "cd /usr/glenda");
    }

    #[test]
    fn malformed_lines_are_errors() {
        assert!(Namespace::parse("mount only-source\n").is_err());
        assert!(Namespace::parse("bind one\n").is_err());
        assert!(Namespace::parse("frobnicate /a /b\n").is_err());
        assert!(Namespace::parse("unmount\n").is_err());
    }

    #[test]
    fn comments_and_quotes_are_handled() {
        let ns = Namespace::parse("# x\nbind '/a b' \"/c d\"\n").unwrap();
        let Op::Bind { source, mountpoint, .. } = &ns.ops[0] else { panic!() };
        assert_eq!(source, "/a b");
        assert_eq!(mountpoint, "/c d");
    }
}
