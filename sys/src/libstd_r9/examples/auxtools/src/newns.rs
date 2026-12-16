//! `auth/newns`: a thin adapter over `init`'s `/lib/namespace` parser.
//!
//! The grammar, quoting, `$name` expansion and includes live in
//! [`init::newns`]; this module only translates its callbacks into the
//! backend the CLI records or applies.  [`main`] is `auth/newns` itself.

#![allow(unexpected_cfgs)]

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

    /// Apply the operations to a backend; a line that fails is skipped and
    /// named in the report.
    pub fn apply(&self, backend: &mut dyn Backend) -> Result<shared::Report, String> {
        let mut ops = Ops { backend, text: Some(self.text.clone()) };
        shared::add(&mut ops, Some(&self.path))
    }
}

/// `newns [-ad] [-n namespace] [cmd [args...]]`, as `ARGBEGIN` reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    /// `-a`: `addns` over the name space that is, not `newns`.
    pub add: bool,
    /// `-d`: the donor's `newnsdebug`: each line and each failure on stderr.
    pub debug: bool,
    pub file: String,
    /// The command, `/bin/rc -i` when none is given.
    pub argv: Vec<String>,
}

pub const USAGE: &str = "usage: newns [-ad] [-n namespace] [cmd [args...]]";

/// The options up to the first operand, then the command.
pub fn parse(args: &[String]) -> Result<Invocation, String> {
    let mut invocation =
        Invocation { add: false, debug: false, file: "/lib/namespace".into(), argv: Vec::new() };
    let mut at = 0;
    while at < args.len() {
        let arg = &args[at];
        if arg == "--" {
            at += 1;
            break;
        }
        let Some(letters) = arg.strip_prefix('-').filter(|letters| !letters.is_empty()) else {
            break;
        };
        at += 1;
        for (index, letter) in letters.char_indices() {
            match letter {
                'a' => invocation.add = true,
                'd' => invocation.debug = true,
                'n' => {
                    let rest = &letters[index + 1..];
                    invocation.file = if rest.is_empty() {
                        let value = args.get(at).ok_or_else(|| USAGE.to_string())?;
                        at += 1;
                        value.clone()
                    } else {
                        rest.to_string()
                    };
                    break;
                }
                _ => return Err(USAGE.into()),
            }
        }
    }
    invocation.argv = args[at..].to_vec();
    if invocation.argv.is_empty() {
        invocation.argv = vec!["/bin/rc".into(), "-i".into()];
    }
    Ok(invocation)
}

/// The donor's `rooted`: a name exec takes as it is, with no `/bin` tried.
pub fn rooted(name: &str) -> bool {
    name.starts_with('/') || name.starts_with("./") || name.starts_with("../")
}

/// `newnsdebug`'s trace: each operation on stderr before it is made.
pub struct Traced<'a, O: shared::NamespaceOps> {
    pub inner: &'a mut O,
    pub debug: bool,
}

impl<O: shared::NamespaceOps> Traced<'_, O> {
    fn trace(&self, line: std::fmt::Arguments<'_>) {
        if self.debug {
            eprintln!("{line}");
        }
    }
}

fn flag_letters(flags: shared::NsFlags) -> String {
    let mut out = String::new();
    for (set, letter) in
        [(flags.after, 'a'), (flags.before, 'b'), (flags.create, 'c'), (flags.cache, 'C')]
    {
        if set {
            if out.is_empty() {
                out.push('-');
            }
            out.push(letter);
        }
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out
}

impl<O: shared::NamespaceOps> shared::NamespaceOps for Traced<'_, O> {
    fn new_namespace(&mut self) -> Result<(), String> {
        self.inner.new_namespace()
    }

    fn clear_namespace(&mut self) -> Result<(), String> {
        self.trace(format_args!("clear"));
        self.inner.clear_namespace()
    }

    fn bind(&mut self, source: &str, target: &str, flags: shared::NsFlags) -> Result<(), String> {
        self.trace(format_args!("bind {}{source} {target}", flag_letters(flags)));
        self.inner.bind(source, target, flags)
    }

    fn mount(
        &mut self,
        source: &str,
        target: &str,
        aname: &str,
        flags: shared::NsFlags,
    ) -> Result<(), String> {
        self.trace(format_args!("mount {}{source} {target} {aname}", flag_letters(flags)));
        self.inner.mount(source, target, aname, flags)
    }

    fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String> {
        self.trace(format_args!(
            "unmount {}{target}",
            source.map(|s| format!("{s} ")).unwrap_or_default()
        ));
        self.inner.unmount(source, target)
    }

    fn chdir(&mut self, path: &str) -> Result<(), String> {
        self.trace(format_args!("cd {path}"));
        self.inner.chdir(path)
    }

    fn cwd(&mut self) -> Option<String> {
        self.inner.cwd()
    }

    fn import(
        &mut self,
        system: &str,
        tree: &str,
        target: &str,
        flags: shared::NsFlags,
    ) -> Result<(), String> {
        self.trace(format_args!("import {}{system} {tree} {target}", flag_letters(flags)));
        self.inner.import(system, tree, target, flags)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        self.inner.read_file(path)
    }

    fn env(&mut self, name: &str) -> Option<String> {
        self.inner.env(name)
    }

    fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
        self.inner.set_env(name, value)
    }

    fn hold_factotum(&mut self, srv: &str) -> Result<bool, String> {
        self.inner.hold_factotum(srv)
    }

    fn mount_held_factotum(&mut self) -> Result<(), String> {
        self.trace(format_args!("mount -b $factotum {}", shared::FACTOTUM_MTPT));
        self.inner.mount_held_factotum()
    }

    fn mesh_admit(&mut self, dom: &str) -> Result<(), String> {
        self.inner.mesh_admit(dom)
    }

    fn mesh_node(&mut self, dom: &str, host: &str) -> Result<String, String> {
        self.inner.mesh_node(dom, host)
    }

    fn mount_sealed(
        &mut self,
        source: &shared::MeshSource,
        target: &str,
        flags: shared::NsFlags,
        spec: &str,
    ) -> Result<(), String> {
        self.trace(format_args!("mount -k {}{source:?} {target}", flag_letters(flags)));
        self.inner.mount_sealed(source, target, flags, spec)
    }
}

/// The domain's checks for a session's mesh mounts: the CRL through the
/// session factotum's `mesh_ca`/`mesh_crl` keys, the node from the
/// domain's tree.
pub struct DomainMesh;

impl shared::MeshPolicy for DomainMesh {
    fn admit(&mut self, dom: &str) -> Result<(), String> {
        meshsession::LiveCrl::for_domain(dom, shared::FACTOTUM_CTL)?.admit_new()
    }

    fn node(&mut self, dom: &str, host: &str) -> Result<String, String> {
        let addrs = meshsession::peers::host_addrs(host);
        meshsession::peers::lookup_node(&meshsession::peers::dom_root(dom), host, &addrs)
    }
}

/// `newns` or `addns` over `ops` for `user`, as the invocation asks; the
/// report's lines go to stderr under `-d`, as the donor's do, and its mesh
/// warnings always.
pub fn build<O: shared::NamespaceOps>(
    ops: &mut O,
    invocation: &Invocation,
    user: &str,
) -> Result<shared::Report, String> {
    let mut traced = Traced { inner: ops, debug: invocation.debug };
    let report = if invocation.add {
        shared::add(&mut traced, Some(&invocation.file))?
    } else {
        shared::load(&mut traced, user, Some(&invocation.file))?
    };
    let said = if invocation.debug { &report.errors } else { &report.warnings };
    for line in said {
        eprintln!("newns: {line}");
    }
    Ok(report)
}

/// The donor's `main`: `rfork(RFNAMEG)`, newns or addns for `getuser()`,
/// then exec the command, with `/bin/` tried for a name that is not rooted.
#[cfg(target_os = "r9")]
pub fn main(args: &[String]) -> i32 {
    use std::os::r9::process::CommandExt;
    use std::os::r9::{Rfork, rfork_self};
    use std::process::Command;

    let invocation = match parse(args) {
        Ok(invocation) => invocation,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    if let Err(error) = rfork_self(Rfork::RFNAMEG) {
        eprintln!("newns: rfork: {error}");
        return 1;
    }
    let user = fs::read("/dev/user")
        .map(|bytes| String::from_utf8_lossy(&bytes).trim_end().to_string())
        .unwrap_or_else(|_| "none".into());
    let mut live = shared::SessionNamespace::new(Some(Box::new(DomainMesh)));
    if let Err(error) = build(&mut live, &invocation, &user) {
        eprintln!("newns: {error}");
    }
    let (program, rest) = invocation.argv.split_first().expect("parse gives a command");
    let error = Command::new(program).args(rest).exec();
    if !rooted(program) {
        let error = Command::new(format!("/bin/{program}")).args(rest).exec();
        eprintln!("newns: exec: {program}: {error}");
        return 1;
    }
    eprintln!("newns: exec: {program}: {error}");
    1
}

#[cfg(not(target_os = "r9"))]
pub fn main(args: &[String]) -> i32 {
    if let Err(usage) = parse(args) {
        eprintln!("{usage}");
        return 2;
    }
    eprintln!("newns: a new name space is an r9 target's");
    1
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

    fn strings(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn options_stop_at_the_command_and_rc_is_the_default() {
        let invocation = parse(&strings(&["-n", "/tmp/ns", "rc", "-c", "date"])).unwrap();
        assert_eq!(invocation.file, "/tmp/ns");
        assert_eq!(invocation.argv, strings(&["rc", "-c", "date"]));
        assert!(!invocation.add && !invocation.debug);

        let invocation = parse(&strings(&["-ad", "-n/lib/x"])).unwrap();
        assert!(invocation.add && invocation.debug);
        assert_eq!(invocation.file, "/lib/x");
        assert_eq!(invocation.argv, strings(&["/bin/rc", "-i"]));

        assert_eq!(parse(&strings(&["-z"])).unwrap_err(), USAGE);
        assert_eq!(parse(&strings(&["-n"])).unwrap_err(), USAGE);
        assert!(rooted("/bin/rc") && rooted("./x") && rooted("../x") && !rooted("rc"));
    }

    struct Live {
        log: Vec<String>,
        file: String,
    }

    impl shared::NamespaceOps for Live {
        fn new_namespace(&mut self) -> Result<(), String> {
            self.log.push("rfork".into());
            Ok(())
        }
        fn clear_namespace(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn bind(&mut self, source: &str, target: &str, _: shared::NsFlags) -> Result<(), String> {
            self.log.push(format!("bind {source} {target}"));
            if target == "/net" { Err("no device".into()) } else { Ok(()) }
        }
        fn mount(&mut self, _: &str, _: &str, _: &str, _: shared::NsFlags) -> Result<(), String> {
            Ok(())
        }
        fn unmount(&mut self, _: Option<&str>, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn chdir(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn import(&mut self, _: &str, _: &str, _: &str, _: shared::NsFlags) -> Result<(), String> {
            Ok(())
        }
        fn read_file(&mut self, _: &str) -> Result<Vec<u8>, String> {
            Ok(self.file.clone().into_bytes())
        }
        fn env(&mut self, _: &str) -> Option<String> {
            None
        }
        fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
            self.log.push(format!("{name}={value}"));
            Ok(())
        }
    }

    #[test]
    fn build_makes_a_new_name_space_and_goes_past_a_failed_line() {
        let mut live =
            Live { log: Vec::new(), file: "bind '#l' /net\nbind /tmp/marker /n/m\n".into() };
        let invocation = parse(&strings(&["-n", "/tmp/ns.test", "ls"])).unwrap();
        let report = build(&mut live, &invocation, "ada").unwrap();
        assert_eq!(
            live.log,
            strings(&[
                "rfork",
                "user=ada",
                "home=/usr/ada",
                "bind #l /net",
                "bind /tmp/marker /n/m"
            ])
        );
        assert_eq!(report.errors.len(), 1);

        let mut added = Live { log: Vec::new(), file: "bind /a /b\n".into() };
        let invocation = parse(&strings(&["-a", "-n", "/tmp/ns.test"])).unwrap();
        build(&mut added, &invocation, "ada").unwrap();
        assert_eq!(added.log, strings(&["bind /a /b"]));
    }

    /// `-d`'s tracer forwards the session factotum and the mesh calls, so
    /// `auxtools newns` makes the sealed mount the shared core asks for.
    struct Session {
        log: Vec<String>,
    }

    impl shared::NamespaceOps for Session {
        fn new_namespace(&mut self) -> Result<(), String> {
            self.log.push("rfork".into());
            Ok(())
        }
        fn clear_namespace(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn bind(&mut self, _: &str, _: &str, _: shared::NsFlags) -> Result<(), String> {
            Ok(())
        }
        fn mount(&mut self, s: &str, _: &str, _: &str, _: shared::NsFlags) -> Result<(), String> {
            self.log.push(format!("plain {s}"));
            Ok(())
        }
        fn unmount(&mut self, _: Option<&str>, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn chdir(&mut self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn import(&mut self, _: &str, _: &str, _: &str, _: shared::NsFlags) -> Result<(), String> {
            Ok(())
        }
        fn read_file(&mut self, _: &str) -> Result<Vec<u8>, String> {
            Ok(b"mount -k dom=r9 tcp!fs!17010 /n/home /usr/ada\nmount tcp!fs /n/x\n".to_vec())
        }
        fn env(&mut self, name: &str) -> Option<String> {
            (name == "factotum").then(|| "/srv/factotum.ada.1".into())
        }
        fn set_env(&mut self, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn hold_factotum(&mut self, srv: &str) -> Result<bool, String> {
            self.log.push(format!("hold {srv}"));
            Ok(true)
        }
        fn mount_held_factotum(&mut self) -> Result<(), String> {
            self.log.push("factotum".into());
            Ok(())
        }
        fn mesh_admit(&mut self, dom: &str) -> Result<(), String> {
            self.log.push(format!("admit {dom}"));
            Ok(())
        }
        fn mesh_node(&mut self, _: &str, host: &str) -> Result<String, String> {
            Ok(format!("node-of-{host}"))
        }
        fn mount_sealed(
            &mut self,
            source: &shared::MeshSource,
            target: &str,
            _: shared::NsFlags,
            spec: &str,
        ) -> Result<(), String> {
            self.log.push(format!("sealed {source:?} {target} {spec}"));
            Ok(())
        }
    }

    #[test]
    fn build_forwards_the_session_factotum_and_the_sealed_mount() {
        let mut session = Session { log: Vec::new() };
        let invocation = parse(&strings(&["-d", "rc"])).unwrap();
        let report = build(&mut session, &invocation, "ada").unwrap();
        assert_eq!(
            session.log,
            strings(&[
                "hold /srv/factotum.ada.1",
                "rfork",
                "factotum",
                "admit r9",
                "sealed Dial { host: \"fs\", port: 17010 } /n/home \
                 dom=r9 node=node-of-fs aname=/usr/ada",
            ])
        );
        assert_eq!(report.warnings.len(), 1, "the plain tcp line: {report:?}");
        assert!(report.warnings[0].contains("plain 9P over the network is refused"));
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
