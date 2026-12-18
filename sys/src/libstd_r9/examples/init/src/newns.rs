//! `/lib/namespace`: the name space a new process wakes into.
//!
//! One command a line (`bind`, `mount`, `unmount`, `cd`, `clear`,
//! `import`, and `.` for an include), options before operands, single
//! quotes grouping and `$name` expanded outside them.  The donor is
//! `sys/src/libauth/newns.c`; [`load`] is its `newns(user, file)` and
//! [`add`] its `addns`.  As there, a line that fails is skipped and the
//! file goes on; its failure is kept in the [`Report`] for the caller to
//! print, where the donor prints it only under `newnsdebug`.
//!
//! The operations are a trait — [`NamespaceOps`] — so parsing and order
//! are pinned on the host; `LiveNamespace` is `std::os::r9`'s calls.
//!
//! # Mesh mounts (login step 10)
//!
//! `mount -k keyspec source mtpt [aname]` is a sealed `9P2000.aead` mount
//! (`MAEAD`), Harvey `mount(1)`'s `-k` with r9's one identity authority:
//!
//! * `keyspec` takes `dom=<d>` (else `$dom`) and `node=<hex>`; with no
//!   `node=`, a dial-string source's node is found in the domain's tree
//!   (`meshsession::peers`);
//! * `source` is a file (`/srv/x`, `/net/tcp/N/data`) or a dial string,
//!   `tcp!host[!port]` (port 564, `9fs`, by default), which newns dials;
//! * a stale domain CRL, an unknown node or the server's refusal skips the
//!   line with a report.  A sealed line is never retried as a plain mount,
//!   and a plain line (`mount` with no `-k`, or `-n`) of a dial string is
//!   refused: plain 9P over the network stays refused.
//!
//! The kernel's `MAEAD` speaks to `/mnt/factotum/rpc` in the caller's name
//! space, so which factotum that is decides whose key mounts.  The donor
//! opens `/mnt/factotum/rpc` before its `rfork(RFCNAMEG)` ("later is
//! impossible"); here `$factotum`, the session factotum's `/srv` post set
//! by the login program, is opened before the rfork and mounted before
//! `/mnt` ahead of the first sealed line (and again after any line that
//! replaces `/mnt`), and at the end of a `newns` so the session keeps it.
//! A `newns` without `$factotum` refuses sealed lines: a session never
//! mounts with the machine's key by accident.  An `addns` without it uses
//! the caller's own `/mnt/factotum`, as the donor's `addns` does.
//!
//! The donor's `newns` reads no per-user file; `/lib/namespace` may include
//! one (`. /usr/$user/lib/namespace`), and a missing include is skipped.

/// The flags of a `bind` or `mount` line.  No `after` and no `before`
/// is `MREPL`; either is a union that tries its member first or last.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NsFlags {
    pub after: bool,
    pub before: bool,
    pub create: bool,
    pub cache: bool,
}

impl NsFlags {
    /// `MREPL`: neither union flag was given.
    pub fn replace(self) -> bool {
        !self.after && !self.before
    }
}

/// What a namespace file does to a name space.
pub trait NamespaceOps {
    /// A new, empty namespace and environment (`RFENVG|RFCNAMEG`).
    fn new_namespace(&mut self) -> Result<(), String>;
    /// A new, empty namespace, keeping the environment (`RFCNAMEG`).
    fn clear_namespace(&mut self) -> Result<(), String>;
    fn bind(&mut self, source: &str, target: &str, flags: NsFlags) -> Result<(), String>;
    /// The donor's `famount`, which on r9 is the no-auth mount: identity is
    /// the kernel's 9P2000.aead (mesh), never a Plan 9 p9any exchange here.
    fn mount(
        &mut self,
        source: &str,
        target: &str,
        aname: &str,
        flags: NsFlags,
    ) -> Result<(), String>;
    fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String>;
    fn chdir(&mut self, path: &str) -> Result<(), String>;
    /// The working directory, for the donor's "make sure we managed to cd
    /// into the new name space".
    fn cwd(&mut self) -> Option<String> {
        None
    }
    fn import(
        &mut self,
        system: &str,
        tree: &str,
        target: &str,
        flags: NsFlags,
    ) -> Result<(), String>;
    /// An include, or one of `#e`'s files for `$name`.
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String>;
    /// `#e/<name>`, the first value of a list.
    fn env(&mut self, name: &str) -> Option<String>;
    fn set_env(&mut self, name: &str, value: &str) -> Result<(), String>;
    /// Open the session factotum's `/srv` post and keep it, before the
    /// rfork that would lose `/srv`; `Ok(false)` where no session factotum
    /// is taken (a remote session's keys stay on its client).
    fn hold_factotum(&mut self, _srv: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Mount the held factotum before [`FACTOTUM_MTPT`] (`MBEFORE`).
    fn mount_held_factotum(&mut self) -> Result<(), String> {
        Err("no session factotum is held".into())
    }
    /// May a new mesh session start: the domain CRL is verified and fresh.
    fn mesh_admit(&mut self, _dom: &str) -> Result<(), String> {
        Err("this newns has no mesh client".into())
    }
    /// The node id a host is in `dom` (`meshsession::peers`).
    fn mesh_node(&mut self, _dom: &str, _host: &str) -> Result<String, String> {
        Err("this newns has no mesh client".into())
    }
    /// `mount(2)` with `MAEAD`: the sealed mount of `source` at `target`,
    /// `spec` being `dom=<d> node=<n> [aname=<a>]`.  Never a plain mount.
    fn mount_sealed(
        &mut self,
        _source: &MeshSource,
        _target: &str,
        _flags: NsFlags,
        _spec: &str,
    ) -> Result<(), String> {
        Err("this newns has no sealed mount".into())
    }
}

/// Where the session factotum is mounted; the kernel's `MAEAD` opens
/// `/mnt/factotum/rpc` (`port::mesh::FACTOTUM_RPC`).
pub const FACTOTUM_MTPT: &str = "/mnt";
/// The factotum ctl the mesh checks read (the domain authority, the CRL).
pub const FACTOTUM_CTL: &str = "/mnt/factotum/ctl";
/// The environment variable naming the session factotum's `/srv` post.
pub const FACTOTUM_ENV: &str = "factotum";
/// A dial string's default port, `9fs`.
pub const DEFAULT_PORT: u16 = 564;

/// A sealed line's source: a file, or a `tcp` dial string newns dials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MeshSource {
    File(String),
    Dial { host: String, port: u16 },
}

impl MeshSource {
    /// A rooted (`/`, `#`) or relative name without `!` is a file; anything
    /// else is a dial string, `tcp!host[!port]` (`net!` the same).
    pub fn parse(source: &str) -> Result<MeshSource, String> {
        if source.starts_with(['/', '#', '.']) || !source.contains('!') {
            return Ok(MeshSource::File(source.into()));
        }
        let (host, port) = match source.split('!').collect::<Vec<_>>().as_slice() {
            [net, host] if is_tcp(net) => (*host, DEFAULT_PORT),
            [net, host, port] if is_tcp(net) => (*host, parse_port(port)?),
            _ => return Err(format!("{source}: not a tcp dial string")),
        };
        if host.is_empty() {
            return Err(format!("{source}: no host"));
        }
        Ok(MeshSource::Dial { host: host.into(), port })
    }
}

fn is_tcp(net: &str) -> bool {
    net == "tcp" || net == "net"
}

fn parse_port(port: &str) -> Result<u16, String> {
    match port {
        "9fs" | "" => Ok(DEFAULT_PORT),
        _ => port.parse().map_err(|_| format!("bad port {port}")),
    }
}

/// `-k`'s attributes: `dom=` and `node=` only (`aname` is the operand).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct KeySpec {
    dom: Option<String>,
    node: Option<String>,
}

impl KeySpec {
    fn parse(text: &str) -> Result<KeySpec, String> {
        let mut spec = KeySpec::default();
        for word in text.split_whitespace() {
            let (key, value) = word.split_once('=').ok_or("-k wants attr=value")?;
            let slot = match key {
                "dom" => &mut spec.dom,
                "node" => &mut spec.node,
                _ => return Err(format!("-k takes dom= and node=, not {key}=")),
            };
            if slot.is_some() {
                return Err(format!("-k repeats {key}="));
            }
            if !value.is_empty() {
                *slot = Some(value.into());
            }
        }
        Ok(spec)
    }
}

/// The session factotum as newns tracks it.
#[derive(Debug, Default)]
struct Factotum {
    /// `$factotum` was opened before the rfork.
    held: bool,
    /// The held factotum is first at `/mnt` now.
    mounted: bool,
}

/// One run's state: the report, the factotum, whether this is `newns`.
struct Run {
    report: Report,
    factotum: Factotum,
    fresh: bool,
}

/// A line's longest argument, the donor's `MAXARG`.
const MAX_ARG: usize = 10 * 28;
/// The donor's `ANAMELEN`.
const MAX_NAME: usize = 28;
/// The donor's `NARG`: a line of this many words or more is skipped.
const NARG: usize = 15;
/// Includes within includes; the donor has no limit and recurses.
const MAX_DEPTH: usize = 32;

/// The lines that failed, each `file:line: what: why`, in file order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub errors: Vec<String>,
    /// The mesh lines' refusals and the session factotum's, also in
    /// `errors`: what a caller says even without `newnsdebug`.
    pub warnings: Vec<String>,
}

impl Report {
    fn warn(&mut self, line: String) {
        self.warnings.push(line.clone());
        self.errors.push(line);
    }
}

/// `newns(user, file)`: the file is opened first (a file that will not
/// open changes nothing), then a fresh namespace and environment with
/// `user` and `home`, then the file's commands.  `None` is
/// `/lib/namespace`.  Without a rooted `cd` the old directory is entered
/// again in the new name space, or `/`.
pub fn load<O: NamespaceOps>(
    ops: &mut O,
    user: &str,
    file: Option<&str>,
) -> Result<Report, String> {
    let file = file.unwrap_or("/lib/namespace");
    let bytes = ops.read_file(file).map_err(|error| format!("can't open {file}: {error}"))?;
    let dir = ops.cwd();
    let mut run = Run { report: Report::default(), factotum: Factotum::default(), fresh: true };
    hold_factotum(ops, &mut run);
    ops.new_namespace()?;
    if let Err(error) = ops.set_env("user", user) {
        run.report.errors.push(format!("setenv user: {error}"));
    }
    if let Err(error) = ops.set_env("home", &format!("/usr/{user}")) {
        run.report.errors.push(format!("setenv home: {error}"));
    }
    let cdroot = run_file(ops, file, &bytes, 0, &mut run);
    if run.factotum.held
        && !run.factotum.mounted
        && let Err(error) = ops.mount_held_factotum()
    {
        run.report.warn(format!("session factotum on {FACTOTUM_MTPT}: {error}"));
    }
    if !cdroot && dir.is_none_or(|dir| ops.chdir(&dir).is_err()) {
        let _ = ops.chdir("/");
    }
    Ok(run.report)
}

/// `addns(user, file)`: the file's commands in the namespace that is.  The
/// donor has no default file for it.
pub fn add<O: NamespaceOps>(ops: &mut O, file: Option<&str>) -> Result<Report, String> {
    let Some(file) = file else {
        return Err("no namespace file specified".into());
    };
    let bytes = ops.read_file(file).map_err(|error| format!("can't open {file}: {error}"))?;
    let mut run = Run { report: Report::default(), factotum: Factotum::default(), fresh: false };
    hold_factotum(ops, &mut run);
    run_file(ops, file, &bytes, 0, &mut run);
    Ok(run.report)
}

/// `$factotum`, opened now: after `RFCNAMEG` its `/srv` name is gone.
fn hold_factotum<O: NamespaceOps>(ops: &mut O, run: &mut Run) {
    let Some(srv) = ops.env(FACTOTUM_ENV).filter(|srv| !srv.is_empty()) else {
        return;
    };
    match ops.hold_factotum(&srv) {
        Ok(held) => run.factotum.held = held,
        Err(error) => run.report.warn(format!("session factotum {srv}: {error}")),
    }
}

/// The donor's `nsfile`: every line, whatever the one before did; true
/// when a line `cd`'d to a rooted directory.
fn run_file<O: NamespaceOps>(
    ops: &mut O,
    path: &str,
    bytes: &[u8],
    depth: usize,
    run: &mut Run,
) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let mut cdroot = false;
    for (number, line) in text.lines().enumerate() {
        let line = line.trim_start_matches([' ', '\t']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let at = format!("{path}:{}", number + 1);
        let args = split_args(line).and_then(|raw| {
            raw.iter().map(|argument| expand(ops, argument)).collect::<Result<Vec<_>, _>>()
        });
        let args = match args {
            Ok(args) => args,
            Err(error) => {
                run.report.errors.push(format!("{at}: {error}; line skipped"));
                continue;
            }
        };
        match apply(ops, &args, depth, run) {
            Ok(rooted) => cdroot |= rooted,
            Err(error) if is_mesh_line(&args) => run.report.warn(format!("{at}: {error}")),
            Err(error) => run.report.errors.push(format!("{at}: {error}")),
        }
    }
    cdroot
}

/// A line into raw arguments: space, tab and carriage return separate,
/// single quotes group and are kept for [`expand`].
fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut arguments = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut in_quote = false;
    for character in line.chars() {
        if in_quote {
            current.push(character);
            if character == '\'' {
                in_quote = false;
            }
        } else {
            match character {
                '\'' => {
                    current.push(character);
                    in_quote = true;
                    in_token = true;
                }
                ' ' | '\t' | '\r' => {
                    if in_token {
                        arguments.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                other => {
                    current.push(other);
                    in_token = true;
                }
            }
        }
    }
    if in_quote {
        return Err("unterminated quote".into());
    }
    if in_token {
        arguments.push(current);
    }
    if arguments.len() >= NARG {
        return Err(format!("more than {} words", NARG - 1));
    }
    Ok(arguments)
}

/// `$name` outside single quotes and Plan 9 unquoting in one pass, as the
/// donor's `expandarg` + `unquote`: the name runs to one of `/ . ! ' $`, an
/// unknown name is empty, expanded bytes stand literally, and a doubled quote
/// inside single quotes emits one quote.  The whole argument is at most
/// [`MAX_ARG`] bytes.
fn expand<O: NamespaceOps>(ops: &mut O, argument: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = argument;
    let mut in_quote = false;
    while !rest.is_empty() {
        if in_quote {
            let Some(index) = rest.find('\'') else {
                out.push_str(rest);
                break;
            };
            out.push_str(&rest[..index]);
            let after = &rest[index + 1..];
            if let Some(after_second) = after.strip_prefix('\'') {
                out.push('\'');
                rest = after_second;
            } else {
                in_quote = false;
                rest = after;
            }
            continue;
        }
        let Some((index, character)) = rest.char_indices().find(|&(_, c)| c == '\'' || c == '$')
        else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..index]);
        let after = &rest[index + 1..];
        if character == '\'' {
            in_quote = true;
            rest = after;
            continue;
        }
        let end = after.find(['/', '.', '!', '\'', '$']).unwrap_or(after.len());
        let name = &after[..end];
        if !name.is_empty()
            && name.len() < MAX_NAME
            && let Some(value) = ops.env(name)
        {
            let value = value.split('\0').next().unwrap_or("");
            out.push_str(value);
        }
        rest = &after[end..];
    }
    if out.len() >= MAX_ARG {
        return Err(format!("argument longer than {MAX_ARG} bytes"));
    }
    Ok(out)
}

/// A `mount` line's authentication options: `-n` (none) and `-k keyspec`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Auth {
    none: bool,
    keyspec: Option<String>,
}

/// One parsed line: its command, its flags, its `mount` options, its
/// operands.  `-k` takes the rest of its word or the next, as `ARGBEGIN`'s
/// `EARGF`.
fn command(args: &[String]) -> Option<(&str, NsFlags, Auth, &[String])> {
    let name = args.first()?.as_str();
    let mut flags = NsFlags::default();
    let mut auth = Auth::default();
    let mut index = 1;
    while index < args.len() && args[index].starts_with('-') && args[index] != "-" {
        if args[index] == "--" {
            index += 1;
            break;
        }
        let word = &args[index][1..];
        index += 1;
        for (at, letter) in word.char_indices() {
            match letter {
                'a' => flags.after = true,
                'b' => flags.before = true,
                'c' => flags.create = true,
                'C' => flags.cache = true,
                'n' if name == "mount" => auth.none = true,
                'k' if name == "mount" => {
                    let rest = &word[at + 1..];
                    auth.keyspec = Some(if rest.is_empty() {
                        index += 1;
                        args.get(index - 1)?.clone()
                    } else {
                        rest.into()
                    });
                    break;
                }
                _ => return None,
            }
        }
    }
    Some((name, flags, auth, &args[index..]))
}

/// A `mount -k` line, or a `mount` of a dial string (refused as plain).
fn is_mesh_line(args: &[String]) -> bool {
    match command(args) {
        Some(("mount", _, auth, [source, ..])) => {
            auth.keyspec.is_some() || !matches!(MeshSource::parse(source), Ok(MeshSource::File(_)))
        }
        _ => false,
    }
}

/// Whether a line with `flags` at `target` can put something before the
/// session factotum at `/mnt`.
fn covers_factotum(target: &str, flags: NsFlags) -> bool {
    let target = target.trim_end_matches('/');
    let under = target.is_empty() || target == FACTOTUM_MTPT || target.starts_with("/mnt/");
    under && !flags.after
}

/// The session factotum first at `/mnt` for a sealed line: the held one
/// (mounted now unless it still is), or in an `addns` the caller's own.
fn ready_factotum<O: NamespaceOps>(ops: &mut O, run: &mut Run) -> Result<(), String> {
    if run.factotum.held {
        if !run.factotum.mounted {
            ops.mount_held_factotum()
                .map_err(|error| format!("session factotum on {FACTOTUM_MTPT}: {error}"))?;
            run.factotum.mounted = true;
        }
        return Ok(());
    }
    if run.fresh {
        return Err(format!(
            "no session factotum (${FACTOTUM_ENV} is not set); \
             a mesh mount never uses the machine's key"
        ));
    }
    Ok(())
}

/// A `mount -k` line: the session factotum, the CRL, the node, then the
/// sealed mount.  Every refusal ends the line; none becomes a plain mount.
fn sealed_mount<O: NamespaceOps>(
    ops: &mut O,
    run: &mut Run,
    keyspec: &str,
    (source, target, aname): (&str, &str, &str),
    flags: NsFlags,
) -> Result<(), String> {
    let key = KeySpec::parse(keyspec)?;
    let source = MeshSource::parse(source)?;
    if aname.contains(char::is_whitespace) {
        return Err("an aname with a space cannot be sealed".into());
    }
    let dom = key
        .dom
        .or_else(|| ops.env("dom").filter(|dom| !dom.is_empty()))
        .ok_or("no dom= in -k and $dom is not set")?;
    ready_factotum(ops, run)?;
    ops.mesh_admit(&dom).map_err(|error| format!("mesh dial refused: {error}"))?;
    let node = match (key.node, &source) {
        (Some(node), _) => node,
        (None, MeshSource::Dial { host, .. }) => ops.mesh_node(&dom, host)?,
        (None, MeshSource::File(_)) => return Err("no node= in -k for a file source".into()),
    };
    let mut spec = format!("dom={dom} node={node}");
    if !aname.is_empty() {
        spec.push_str(" aname=");
        spec.push_str(aname);
    }
    ops.mount_sealed(&source, target, flags, &spec)
}

/// A `mount` line, plain or sealed.
fn mount_line<O: NamespaceOps>(
    ops: &mut O,
    run: &mut Run,
    auth: &Auth,
    (source, target, aname): (&str, &str, &str),
    flags: NsFlags,
) -> Result<(), String> {
    match &auth.keyspec {
        Some(_) if auth.none => Err("-n and -k: a sealed mount is never unauthenticated".into()),
        Some(keyspec) => sealed_mount(ops, run, keyspec, (source, target, aname), flags),
        None => {
            if let Ok(MeshSource::Dial { .. }) | Err(_) = MeshSource::parse(source) {
                return Err("plain 9P over the network is refused; give -k for a mesh mount".into());
            }
            ops.mount(source, target, aname, flags)
        }
    }
}

/// The donor's `nsop`: one line, answering whether it was a rooted `cd`.
/// A shape the donor does not know is skipped without a word, as there.
fn apply<O: NamespaceOps>(
    ops: &mut O,
    args: &[String],
    depth: usize,
    run: &mut Run,
) -> Result<bool, String> {
    let Some((name, flags, auth, operands)) = command(args) else {
        return Ok(false);
    };
    let what = |verb: &str, error: String| format!("{verb} {}: {error}", operands.join(" "));
    let target = match (name, operands) {
        ("bind" | "mount", [_, target] | [_, target, _]) => Some(target.as_str()),
        ("unmount", [target] | [_, target]) => Some(target.as_str()),
        ("clear", []) => Some("/"),
        _ => None,
    };
    if target.is_some_and(|target| covers_factotum(target, flags)) {
        run.factotum.mounted = false;
    }
    let verb = if auth.keyspec.is_some() { "mount -k" } else { "mount" };
    match (name, operands) {
        (".", [file]) => {
            if depth >= MAX_DEPTH {
                return Err(format!(". {file}: includes nested more than {MAX_DEPTH} deep"));
            }
            // An include that will not open is skipped silently, as the donor's.
            if let Ok(bytes) = ops.read_file(file) {
                return Ok(run_file(ops, file, &bytes, depth + 1, run));
            }
        }
        ("clear", []) => ops.clear_namespace().map_err(|error| format!("clear: {error}"))?,
        ("bind", [source, target]) => {
            ops.bind(source, target, flags).map_err(|error| what("bind", error))?
        }
        ("mount", [source, target]) => mount_line(ops, run, &auth, (source, target, ""), flags)
            .map_err(|error| what(verb, error))?,
        ("mount", [source, target, aname]) => {
            mount_line(ops, run, &auth, (source, target, aname), flags)
                .map_err(|error| what(verb, error))?
        }
        ("unmount", [target]) => {
            ops.unmount(None, target).map_err(|error| what("unmount", error))?
        }
        ("unmount", [source, target]) => {
            ops.unmount(Some(source), target).map_err(|error| what("unmount", error))?
        }
        ("cd", [path]) => {
            ops.chdir(path).map_err(|error| what("cd", error))?;
            return Ok(path.starts_with('/'));
        }
        ("import", [system, tree]) => {
            ops.import(system, tree, tree, flags).map_err(|error| what("import", error))?
        }
        ("import", [system, tree, target]) => {
            ops.import(system, tree, target, flags).map_err(|error| what("import", error))?
        }
        _ => {}
    }
    Ok(false)
}

/// The live namespace: `std::os::r9`'s calls and `#e`'s files.
#[cfg(target_os = "r9")]
pub struct LiveNamespace;

#[cfg(target_os = "r9")]
impl NamespaceOps for LiveNamespace {
    fn new_namespace(&mut self) -> Result<(), String> {
        use std::os::r9::{Rfork, rfork_self};
        rfork_self(Rfork::RFENVG | Rfork::RFCNAMEG).map_err(|error| error.to_string())
    }

    fn clear_namespace(&mut self) -> Result<(), String> {
        use std::os::r9::{Rfork, rfork_self};
        rfork_self(Rfork::RFCNAMEG).map_err(|error| error.to_string())
    }

    fn bind(&mut self, source: &str, target: &str, flags: NsFlags) -> Result<(), String> {
        use std::os::r9::bind;
        use std::path::Path;
        bind(Path::new(source), Path::new(target), mount_flags(flags))
            .map_err(|error| error.to_string())
    }

    /// No Plan 9 auth protocol: the mount is made with no auth descriptor
    /// under the kernel's rules (RFNOLEGACY refuses a legacy conversation),
    /// and a server that wants auth refuses the attach in its own words.
    fn mount(
        &mut self,
        source: &str,
        target: &str,
        aname: &str,
        flags: NsFlags,
    ) -> Result<(), String> {
        use std::os::fd::AsFd;
        use std::os::r9::mount;
        use std::path::Path;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(source)
            .map_err(|error| error.to_string())?;
        mount(file.as_fd(), None, Path::new(target), mount_flags(flags), aname)
            .map_err(|error| error.to_string())
    }

    fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String> {
        use std::os::r9::unmount;
        use std::path::Path;
        let source = source.map(Path::new);
        unmount(source, Path::new(target)).map_err(|error| error.to_string())
    }

    fn chdir(&mut self, path: &str) -> Result<(), String> {
        std::env::set_current_dir(path).map_err(|error| error.to_string())
    }

    fn cwd(&mut self) -> Option<String> {
        std::env::current_dir().ok().map(|dir| dir.display().to_string())
    }

    /// The mesh import posts its conversation (`import -s`) and the line is
    /// a mount of that post with the export's attach name.
    fn import(
        &mut self,
        system: &str,
        tree: &str,
        target: &str,
        flags: NsFlags,
    ) -> Result<(), String> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let program = ["/bin/himport", "/bin/import"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
            .ok_or("no /bin/himport")?;
        let name =
            format!("newns.import.{}.{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst));
        let status = std::process::Command::new(program)
            .args(["-s", &name, system, tree, target])
            .status()
            .map_err(|error| format!("{program}: {error}"))?;
        if !status.success() {
            return Err(format!("{program} {system} {tree}: {status}"));
        }
        let srv = format!("/srv/{name}");
        let aname = format!("/mnt/export{}", tree.trim_end_matches('/'));
        let mounted = self.mount(&srv, target, &aname, flags);
        let _ = std::fs::remove_file(&srv);
        mounted
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|error| error.to_string())
    }

    fn env(&mut self, name: &str) -> Option<String> {
        let bytes = std::fs::read(format!("#e/{name}")).ok()?;
        let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
        Some(String::from_utf8_lossy(&bytes[..end]).into_owned())
    }

    fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
        std::fs::write(format!("#e/{name}"), value).map_err(|error| error.to_string())
    }

    fn mount_sealed(
        &mut self,
        source: &MeshSource,
        target: &str,
        flags: NsFlags,
        spec: &str,
    ) -> Result<(), String> {
        use std::os::fd::AsFd;
        use std::os::r9::{MountFlags, mount};
        use std::path::Path;
        let word = mount_flags(flags) | MountFlags::MAEAD;
        let target = Path::new(target);
        match source {
            MeshSource::File(path) => {
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(path)
                    .map_err(|error| format!("can't open {path}: {error}"))?;
                mount(file.as_fd(), None, target, word, spec)
            }
            MeshSource::Dial { host, port } => {
                let conn = std::net::TcpStream::connect((host.as_str(), *port))
                    .map_err(|error| format!("can't dial tcp!{host}!{port}: {error}"))?;
                mount(conn.as_fd(), None, target, word, spec)
            }
        }
        .map_err(|error| error.to_string())
    }
}

/// The domain checks a session's mesh mounts make: the CRL and the node.
pub trait MeshPolicy {
    fn admit(&mut self, dom: &str) -> Result<(), String>;
    fn node(&mut self, dom: &str, host: &str) -> Result<String, String>;
}

/// A login session's name space: [`LiveNamespace`]'s calls, the session
/// factotum (`$factotum`) held across the rfork, and the mesh checks.
/// Remote-session builders (cpusrv, rexexec, listen) keep [`LiveNamespace`],
/// which takes no `$factotum`: their keys stay on the client.
#[cfg(target_os = "r9")]
pub struct SessionNamespace {
    pub mesh: Option<Box<dyn MeshPolicy>>,
    held: Option<std::fs::File>,
}

#[cfg(target_os = "r9")]
impl SessionNamespace {
    pub fn new(mesh: Option<Box<dyn MeshPolicy>>) -> SessionNamespace {
        SessionNamespace { mesh, held: None }
    }
}

#[cfg(target_os = "r9")]
impl NamespaceOps for SessionNamespace {
    fn new_namespace(&mut self) -> Result<(), String> {
        LiveNamespace.new_namespace()
    }

    fn clear_namespace(&mut self) -> Result<(), String> {
        LiveNamespace.clear_namespace()
    }

    fn bind(&mut self, source: &str, target: &str, flags: NsFlags) -> Result<(), String> {
        LiveNamespace.bind(source, target, flags)
    }

    fn mount(
        &mut self,
        source: &str,
        target: &str,
        aname: &str,
        flags: NsFlags,
    ) -> Result<(), String> {
        LiveNamespace.mount(source, target, aname, flags)
    }

    fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String> {
        LiveNamespace.unmount(source, target)
    }

    fn chdir(&mut self, path: &str) -> Result<(), String> {
        LiveNamespace.chdir(path)
    }

    fn cwd(&mut self) -> Option<String> {
        LiveNamespace.cwd()
    }

    fn import(
        &mut self,
        system: &str,
        tree: &str,
        target: &str,
        flags: NsFlags,
    ) -> Result<(), String> {
        LiveNamespace.import(system, tree, target, flags)
    }

    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        LiveNamespace.read_file(path)
    }

    fn env(&mut self, name: &str) -> Option<String> {
        LiveNamespace.env(name)
    }

    fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
        LiveNamespace.set_env(name, value)
    }

    fn hold_factotum(&mut self, srv: &str) -> Result<bool, String> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(srv)
            .map_err(|error| error.to_string())?;
        self.held = Some(file);
        Ok(true)
    }

    fn mount_held_factotum(&mut self) -> Result<(), String> {
        use std::os::fd::AsFd;
        use std::os::r9::{MountFlags, mount};
        let file = self.held.as_ref().ok_or("no session factotum is held")?;
        mount(file.as_fd(), None, std::path::Path::new(FACTOTUM_MTPT), MountFlags::MBEFORE, "")
            .map_err(|error| error.to_string())
    }

    fn mesh_admit(&mut self, dom: &str) -> Result<(), String> {
        self.mesh.as_mut().ok_or("this newns has no mesh client")?.admit(dom)
    }

    fn mesh_node(&mut self, dom: &str, host: &str) -> Result<String, String> {
        self.mesh.as_mut().ok_or("this newns has no mesh client")?.node(dom, host)
    }

    fn mount_sealed(
        &mut self,
        source: &MeshSource,
        target: &str,
        flags: NsFlags,
        spec: &str,
    ) -> Result<(), String> {
        LiveNamespace.mount_sealed(source, target, flags, spec)
    }
}

#[cfg(target_os = "r9")]
fn mount_flags(flags: NsFlags) -> std::os::r9::MountFlags {
    use std::os::r9::MountFlags;
    let mut result = MountFlags::MREPL;
    if flags.after {
        result = MountFlags::MAFTER;
    }
    if flags.before {
        result = result.union(MountFlags::MBEFORE);
    }
    if flags.create {
        result = result.union(MountFlags::MCREATE);
    }
    if flags.cache {
        result = result.union(MountFlags::MCACHE);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    #[derive(Default)]
    struct Mock {
        log: Vec<String>,
        files: HashMap<String, String>,
        env: HashMap<String, String>,
        failing: HashSet<String>,
        cwd: Option<String>,
        crl_refusal: Option<String>,
        sealed_refusal: Option<String>,
        nodes: HashMap<String, String>,
        /// A remote-session builder's answer: `$factotum` is not taken.
        declines_factotum: bool,
    }

    impl Mock {
        fn with(files: &[(&str, &str)]) -> Mock {
            let mut mock = Mock::default();
            for (path, text) in files {
                mock.files.insert((*path).into(), (*text).into());
            }
            mock.env.insert("user".into(), "glenda".into());
            mock.env.insert("cputype".into(), "amd64".into());
            mock.env.insert("objtype".into(), "amd64".into());
            mock
        }

        fn fails(mut self, target: &str) -> Mock {
            self.failing.insert(target.into());
            self
        }

        fn result(&self, target: &str) -> Result<(), String> {
            if self.failing.contains(target) {
                Err(format!("'{target}' does not exist"))
            } else {
                Ok(())
            }
        }
    }

    impl NamespaceOps for Mock {
        fn new_namespace(&mut self) -> Result<(), String> {
            self.log.push("new".into());
            Ok(())
        }

        fn clear_namespace(&mut self) -> Result<(), String> {
            self.log.push("clear".into());
            Ok(())
        }

        fn bind(&mut self, source: &str, target: &str, flags: NsFlags) -> Result<(), String> {
            self.log.push(format!("bind {} {} {}", flag_word(flags), source, target));
            self.result(target)
        }

        fn mount(
            &mut self,
            source: &str,
            target: &str,
            aname: &str,
            flags: NsFlags,
        ) -> Result<(), String> {
            self.log.push(format!("mount {} {} {} {}", flag_word(flags), source, target, aname));
            self.result(target)
        }

        fn unmount(&mut self, source: Option<&str>, target: &str) -> Result<(), String> {
            self.log.push(format!("unmount {} {}", source.unwrap_or("-"), target));
            self.result(target)
        }

        fn chdir(&mut self, path: &str) -> Result<(), String> {
            self.log.push(format!("cd {path}"));
            self.result(path)
        }

        fn cwd(&mut self) -> Option<String> {
            self.cwd.clone()
        }

        fn import(
            &mut self,
            system: &str,
            tree: &str,
            target: &str,
            flags: NsFlags,
        ) -> Result<(), String> {
            self.log.push(format!("import {} {system} {tree} {target}", flag_word(flags)));
            self.result(target)
        }

        fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.files
                .get(path)
                .map(|text| text.as_bytes().to_vec())
                .ok_or_else(|| format!("'{path}' does not exist"))
        }

        fn env(&mut self, name: &str) -> Option<String> {
            self.env.get(name).cloned()
        }

        fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
            self.log.push(format!("setenv {name}={value}"));
            self.env.insert(name.into(), value.into());
            Ok(())
        }

        fn hold_factotum(&mut self, srv: &str) -> Result<bool, String> {
            self.log.push(format!("hold {srv}"));
            self.result(srv).map(|()| !self.declines_factotum)
        }

        fn mount_held_factotum(&mut self) -> Result<(), String> {
            self.log.push(format!("factotum before {FACTOTUM_MTPT}"));
            self.result("factotum")
        }

        fn mesh_admit(&mut self, dom: &str) -> Result<(), String> {
            self.log.push(format!("admit {dom}"));
            match &self.crl_refusal {
                Some(why) => Err(why.clone()),
                None => Ok(()),
            }
        }

        fn mesh_node(&mut self, dom: &str, host: &str) -> Result<String, String> {
            self.log.push(format!("node {dom} {host}"));
            self.nodes
                .get(host)
                .cloned()
                .ok_or_else(|| format!("no certified mesh node for {host}; give -k node=<hex>"))
        }

        fn mount_sealed(
            &mut self,
            source: &MeshSource,
            target: &str,
            flags: NsFlags,
            spec: &str,
        ) -> Result<(), String> {
            let source = match source {
                MeshSource::File(path) => path.clone(),
                MeshSource::Dial { host, port } => format!("dial {host}:{port}"),
            };
            self.log.push(format!("sealed {} {source} {target} [{spec}]", flag_word(flags)));
            match &self.sealed_refusal {
                Some(why) => Err(why.clone()),
                None => self.result(target),
            }
        }
    }

    fn flag_word(flags: NsFlags) -> &'static str {
        match (flags.after, flags.before, flags.create, flags.cache) {
            (false, false, false, false) => "repl",
            (true, false, false, false) => "after",
            (false, true, false, false) => "before",
            (false, false, true, false) => "repl,create",
            (true, true, false, false) => "after,before",
            (true, true, true, true) => "after,before,create,cache",
            _ => "other",
        }
    }

    #[test]
    fn load_sets_the_environment_and_reads_the_file_in_order() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "# a comment\n\
             \n\
             bind -a /a /b\n\
             mount -c /srv/x /n/x aname\n\
             unmount /n/x\n\
             unmount /a /b\n\
             cd /usr/$user\n\
             clear\n",
        )]);
        let report = load(&mut mock, "glenda", None).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(
            mock.log,
            vec![
                "new",
                "setenv user=glenda",
                "setenv home=/usr/glenda",
                "bind after /a /b",
                "mount repl,create /srv/x /n/x aname",
                "unmount - /n/x",
                "unmount /a /b",
                "cd /usr/glenda",
                "clear",
            ]
        );
    }

    #[test]
    fn a_failing_line_is_reported_and_the_rest_still_runs() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "bind '#l' /net\nmount /srv/none /n/none\nbind /boot /n/b\n",
        )])
        .fails("/net")
        .fails("/n/none");
        let report = load(&mut mock, "glenda", None).unwrap();
        assert!(mock.log.contains(&"bind repl /boot /n/b".to_string()), "{:?}", mock.log);
        assert_eq!(
            report.errors,
            vec![
                "/lib/namespace:1: bind #l /net: '/net' does not exist",
                "/lib/namespace:2: mount /srv/none /n/none: '/n/none' does not exist",
            ]
        );
        assert!(report.warnings.is_empty(), "plain failures stay newnsdebug's");
    }

    #[test]
    fn a_namespace_file_that_will_not_open_changes_nothing() {
        let mut mock = Mock::with(&[]);
        let error = load(&mut mock, "glenda", Some("/lib/missing")).unwrap_err();
        assert!(error.starts_with("can't open /lib/missing"), "{error}");
        assert!(mock.log.is_empty(), "no rfork, no setenv: {:?}", mock.log);
        assert_eq!(add(&mut mock, None).unwrap_err(), "no namespace file specified");
    }

    #[test]
    fn without_a_rooted_cd_the_old_directory_is_entered_again() {
        let mut mock = Mock::with(&[("/lib/namespace", "bind /a /b\n")]);
        mock.cwd = Some("/usr/glenda".into());
        load(&mut mock, "glenda", None).unwrap();
        assert_eq!(mock.log.last().map(String::as_str), Some("cd /usr/glenda"));

        let mut gone = Mock::with(&[("/lib/namespace", "bind /a /b\n")]).fails("/old");
        gone.cwd = Some("/old".into());
        load(&mut gone, "glenda", None).unwrap();
        assert_eq!(gone.log[gone.log.len() - 2..], ["cd /old", "cd /"]);

        let mut rooted = Mock::with(&[("/lib/namespace", "cd /tmp\nbind /a /b\n")]);
        rooted.cwd = Some("/usr/glenda".into());
        load(&mut rooted, "glenda", None).unwrap();
        assert_eq!(rooted.log.last().map(String::as_str), Some("bind repl /a /b"));
    }

    #[test]
    fn an_include_is_read_where_it_stands() {
        let mut mock = Mock::with(&[
            ("/lib/namespace", "bind /a /b\n. /lib/extra\ncd /end\n"),
            ("/lib/extra", "bind -b /x /y\ncd /inner\n"),
        ]);
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["bind repl /a /b", "bind before /x /y", "cd /inner", "cd /end"]);
    }

    #[test]
    fn a_missing_include_is_skipped_like_the_donor() {
        let mut mock = Mock::with(&[("/lib/namespace", ". /lib/none\ncd /after\n")]);
        let report = add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["cd /after"]);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn an_include_loop_stops_and_is_reported() {
        let mut mock = Mock::with(&[("/lib/namespace", ". /lib/namespace\n")]);
        let report = add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert!(report.errors[0].contains("nested"));
    }

    #[test]
    fn dollar_names_expand_outside_quotes_and_stop_at_terminators() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "bind /usr/$user /n/$cputype/$objtype\n\
             bind '/usr/$user' /literal\n\
             bind /x/$unknown/y /z\n",
        )]);
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(
            mock.log,
            vec![
                "bind repl /usr/glenda /n/amd64/amd64",
                "bind repl /usr/$user /literal",
                "bind repl /x//y /z",
            ]
        );
    }

    #[test]
    fn a_doubled_quote_is_one_quote_and_flags_are_bundled() {
        let mut mock = Mock::with(&[("/lib/namespace", "bind -abcC '/a''b' /t\n")]);
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["bind after,before,create,cache /a'b /t"]);
    }

    #[test]
    fn import_mounts_at_the_tree_without_a_fourth_word() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "import tcp!x /n/remote\nimport -a tcp!y /tree /n/dest\n",
        )]);
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(
            mock.log,
            vec!["import repl tcp!x /n/remote /n/remote", "import after tcp!y /tree /n/dest",]
        );
    }

    #[test]
    fn a_wrong_arity_or_unknown_flag_is_skipped() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "bind only-one\nmount -z /a /b\nbogus /a /b\nbind /a /b /c\ncd\n",
        )]);
        let report = add(&mut mock, Some("/lib/namespace")).unwrap();
        assert!(mock.log.is_empty(), "{:?}", mock.log);
        assert!(report.errors.is_empty(), "{report:?}");
    }

    #[test]
    fn a_line_that_does_not_parse_is_skipped_and_the_next_runs() {
        let words = vec!["w"; NARG].join(" ");
        let text = format!("bind 'unterminated /a\n{words}\nbind /a /b\n");
        let mut mock = Mock::with(&[("/lib/namespace", &text)]);
        let report = add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["bind repl /a /b"]);
        assert_eq!(report.errors.len(), 2, "{report:?}");
        assert!(report.errors[0].starts_with("/lib/namespace:1: unterminated quote"));
    }

    #[test]
    fn quotes_group_spaces() {
        assert_eq!(
            split_args("bind '/a b' /c").unwrap(),
            vec!["bind".to_string(), "'/a b'".to_string(), "/c".to_string()]
        );
        assert!(split_args("bind 'unterminated").is_err());
    }

    #[test]
    fn the_argument_length_is_the_donors() {
        let mut mock = Mock::default();
        let long = "x".repeat(MAX_ARG);
        assert!(expand(&mut mock, &long).is_err());
        assert!(expand(&mut mock, &"x".repeat(MAX_ARG - 1)).is_ok());
    }

    #[test]
    fn empty_and_escaped_quotes_and_quoted_env_values_preserve_plan9_rules() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "mount /srv/x /n/x ''\n\
             bind '''' ''/t\n\
             cd /usr/$user\n",
        )]);
        mock.env.insert("user".into(), "o'neil".into());
        add(&mut mock, Some("/lib/namespace")).unwrap();
        assert_eq!(mock.log, vec!["mount repl /srv/x /n/x ", "bind repl ' /t", "cd /usr/o'neil",]);
        let quoted_near_limit = format!("'{}'", "x".repeat(MAX_ARG - 1));
        assert_eq!(expand(&mut mock, &quoted_near_limit).unwrap().len(), MAX_ARG - 1);
    }

    const NODE: &str = "00112233445566778899aabbccddeeff";

    /// A login session: `$factotum` names the user's factotum post.
    fn session(namespace: &str) -> Mock {
        let mut mock = Mock::with(&[("/lib/namespace", namespace)]);
        mock.env.insert("factotum".into(), "/srv/factotum.ada.7".into());
        mock.nodes.insert("fs".into(), NODE.into());
        mock
    }

    fn sealed_lines(mock: &Mock) -> Vec<&String> {
        mock.log.iter().filter(|line| line.starts_with("sealed")).collect()
    }

    #[test]
    fn k_and_n_parse_like_argbegin() {
        let args = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let line = args("mount -ak dom=r9 tcp!fs /n/fs");
        let (_, flags, auth, operands) = command(&line).unwrap();
        assert!(flags.after);
        assert_eq!(auth, Auth { none: false, keyspec: Some("dom=r9".into()) });
        assert_eq!(operands, ["tcp!fs", "/n/fs"]);

        let line = args("mount -cknode=ab /srv/x /n/x");
        let (_, flags, auth, operands) = command(&line).unwrap();
        assert!(flags.create);
        assert_eq!(auth.keyspec.as_deref(), Some("node=ab"));
        assert_eq!(operands, ["/srv/x", "/n/x"]);

        let line = args("mount -n /srv/x /n/x");
        assert!(command(&line).unwrap().2.none);
        assert!(command(&args("mount -k")).is_none(), "-k with no value");
        assert!(command(&args("bind -k x /a /b")).is_none(), "-k is mount's alone");
        assert!(command(&args("bind -n /a /b")).is_none(), "-n is mount's alone");
    }

    #[test]
    fn dial_strings_and_files_are_told_apart() {
        let dial = |host: &str, port| MeshSource::Dial { host: host.into(), port };
        assert_eq!(MeshSource::parse("tcp!fs!17010"), Ok(dial("fs", 17010)));
        assert_eq!(MeshSource::parse("net!10.0.0.2"), Ok(dial("10.0.0.2", DEFAULT_PORT)));
        assert_eq!(MeshSource::parse("tcp!fs!9fs"), Ok(dial("fs", 564)));
        assert_eq!(MeshSource::parse("/srv/fs"), Ok(MeshSource::File("/srv/fs".into())));
        assert_eq!(
            MeshSource::parse("/net/tcp/3/data"),
            Ok(MeshSource::File("/net/tcp/3/data".into()))
        );
        assert_eq!(MeshSource::parse("#s/boot"), Ok(MeshSource::File("#s/boot".into())));
        assert!(MeshSource::parse("il!fs!564").is_err());
        assert!(MeshSource::parse("tcp!fs!x").is_err());
        assert!(MeshSource::parse("tcp!!564").is_err());
    }

    /// The whole session order: `$factotum` is held before the rfork, the
    /// file's own `/mnt` lines run, the user's factotum goes before `/mnt`
    /// just ahead of the sealed line, then the CRL, the node and the mount.
    #[test]
    fn a_session_mounts_its_factotum_before_the_first_mesh_line() {
        let mut mock = session(
            "bind -c /root/mnt /mnt\n\
             mount -a /srv/factotum /mnt\n\
             bind -a '#I' /net\n\
             mount -k dom=r9 tcp!fs!564 /n/home /usr/$user\n\
             bind -b /n/home /usr/$user\n",
        );
        let report = load(&mut mock, "ada", None).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(
            mock.log,
            vec![
                "hold /srv/factotum.ada.7",
                "new",
                "setenv user=ada",
                "setenv home=/usr/ada",
                "bind repl,create /root/mnt /mnt",
                "mount after /srv/factotum /mnt ",
                "bind after #I /net",
                "factotum before /mnt",
                "admit r9",
                "node r9 fs",
                &format!("sealed repl dial fs:564 /n/home [dom=r9 node={NODE} aname=/usr/ada]"),
                "bind before /n/home /usr/ada",
                "cd /",
            ]
        );
    }

    #[test]
    fn a_line_that_replaces_mnt_puts_the_factotum_back_before_the_next_mesh_line() {
        let mut mock = session(
            "mount -k 'dom=r9 node=aa' /srv/a /n/a\n\
             mount -k 'dom=r9 node=bb' /srv/b /n/b\n\
             bind /other/mnt /mnt\n\
             mount -k 'dom=r9 node=cc' /srv/c /n/c\n\
             bind -b /x/mnt /mnt\n",
        );
        load(&mut mock, "ada", None).unwrap();
        let factotum: Vec<usize> = mock
            .log
            .iter()
            .enumerate()
            .filter(|(_, line)| line.starts_with("factotum"))
            .map(|(at, _)| at)
            .collect();
        assert_eq!(
            factotum.len(),
            3,
            "once, again after the /mnt bind, and at the end: {:?}",
            mock.log
        );
        assert_eq!(mock.log[factotum[1] - 1], "bind repl /other/mnt /mnt");
        assert!(mock.log[factotum[1] + 2].starts_with("sealed repl /srv/c"));
        assert_eq!(mock.log[mock.log.len() - 2..], ["factotum before /mnt", "cd /"]);
        assert!(!mock.log.iter().any(|line| line.starts_with("node")), "node= was given");
    }

    #[test]
    fn a_session_without_mesh_lines_still_ends_with_its_factotum() {
        let mut mock = session("bind -c /root/mnt /mnt\n");
        let report = load(&mut mock, "ada", None).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(mock.log[..2], ["hold /srv/factotum.ada.7", "new"]);
        assert_eq!(mock.log[mock.log.len() - 2..], ["factotum before /mnt", "cd /"]);
    }

    /// `newns` without `$factotum` (a remote session, init) refuses the
    /// mesh line and never reaches the kernel: no machine key by accident.
    #[test]
    fn without_a_session_factotum_a_newns_refuses_mesh_lines() {
        let mut mock = Mock::with(&[(
            "/lib/namespace",
            "mount -a /srv/factotum /mnt\nmount -k dom=r9 tcp!fs /n/home\nbind /a /b\n",
        )]);
        let report = load(&mut mock, "ada", None).unwrap();
        assert!(sealed_lines(&mock).is_empty(), "{:?}", mock.log);
        assert!(!mock.log.iter().any(|line| line.starts_with("admit")));
        assert_eq!(report.errors.len(), 1, "{report:?}");
        assert!(
            report.errors[0]
                .starts_with("/lib/namespace:2: mount -k tcp!fs /n/home: no session factotum"),
            "{report:?}"
        );
        assert_eq!(mock.log[mock.log.len() - 2..], ["bind repl /a /b", "cd /"]);
    }

    /// A remote-session builder declines `$factotum` silently and its newns
    /// refuses the mesh line as if there were none.
    #[test]
    fn a_declined_session_factotum_is_no_factotum() {
        let mut mock = session("mount -k dom=r9 tcp!fs /n/home\n");
        mock.declines_factotum = true;
        let report = load(&mut mock, "ada", None).unwrap();
        assert_eq!(report.warnings.len(), 1, "{report:?}");
        assert!(report.warnings[0].contains("no session factotum"), "{report:?}");
        assert!(sealed_lines(&mock).is_empty());
        assert!(!mock.log.iter().any(|line| line.starts_with("factotum")));
    }

    /// `addns` without `$factotum` uses the caller's `/mnt/factotum`.
    #[test]
    fn an_addns_uses_the_callers_factotum() {
        let mut mock =
            Mock::with(&[("/lib/namespace.mesh", "mount -k dom=r9 tcp!fs!564 /n/home\n")]);
        mock.nodes.insert("fs".into(), NODE.into());
        let report = add(&mut mock, Some("/lib/namespace.mesh")).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert_eq!(
            mock.log,
            vec![
                "admit r9",
                "node r9 fs",
                &format!("sealed repl dial fs:564 /n/home [dom=r9 node={NODE}]"),
            ]
        );
    }

    #[test]
    fn dom_comes_from_k_or_dollar_dom() {
        let mut mock = session("mount -k node=ab /srv/fs /n/fs\n");
        mock.env.insert("dom".into(), "lab.r9".into());
        load(&mut mock, "ada", None).unwrap();
        assert_eq!(sealed_lines(&mock), ["sealed repl /srv/fs /n/fs [dom=lab.r9 node=ab]"]);

        let mut mock = session("mount -k node=ab /srv/fs /n/fs\n");
        let report = load(&mut mock, "ada", None).unwrap();
        assert!(sealed_lines(&mock).is_empty());
        assert!(report.errors[0].ends_with("no dom= in -k and $dom is not set"), "{report:?}");
    }

    /// Every refusal skips the line with a report, the file goes on, and no
    /// plain mount is ever made in its place.
    #[test]
    fn stale_crl_unknown_node_and_server_refusals_skip_the_line() {
        let text = "mount -k dom=r9 tcp!fs /n/home\nbind /a /b\n";
        type Setup = fn(&mut Mock);
        let cases: [(&str, Setup); 4] = [
            ("mesh dial refused: Eperm: the domain CRL", |m| {
                m.crl_refusal = Some("Eperm: the domain CRL (epoch 3) is 72 hours old".into())
            }),
            ("no certified mesh node for fs", |m| {
                m.nodes.clear();
            }),
            ("certificate serial 9 is revoked", |m| {
                m.sealed_refusal =
                    Some("aead: peer refused: certificate serial 9 is revoked".into())
            }),
            ("not in the domain user directory", |m| {
                m.sealed_refusal = Some("aead: ada: not in the domain user directory".into())
            }),
        ];
        for (why, setup) in cases {
            let mut mock = session(text);
            setup(&mut mock);
            let report = load(&mut mock, "ada", None).unwrap();
            assert_eq!(report.errors.len(), 1, "{why}: {report:?}");
            assert!(report.errors[0].starts_with("/lib/namespace:1: mount -k tcp!fs /n/home: "));
            assert!(report.errors[0].contains(why), "{why}: {report:?}");
            assert_eq!(report.warnings, report.errors, "{why}: said without newnsdebug");
            assert!(
                !mock.log.iter().any(|line| line.starts_with("mount ")),
                "{why}: never a plain mount: {:?}",
                mock.log
            );
            assert!(mock.log.contains(&"bind repl /a /b".to_string()), "{why}: the file goes on");
        }
    }

    #[test]
    fn plain_network_mounts_stay_refused_and_plain_files_mount_as_before() {
        let mut mock = session(
            "mount tcp!fs!564 /n/fs\n\
             mount -n net!fs /n/fs\n\
             mount -n /srv/boot /root\n\
             mount /srv/cs /net\n\
             mount -n -k dom=r9 /srv/fs /n/fs\n",
        );
        let report = load(&mut mock, "ada", None).unwrap();
        assert_eq!(report.errors.len(), 3, "{report:?}");
        assert!(report.errors[0].contains("plain 9P over the network is refused"));
        assert!(report.errors[1].contains("plain 9P over the network is refused"));
        assert!(report.errors[2].contains("-n and -k"));
        assert!(mock.log.contains(&"mount repl /srv/boot /root ".to_string()));
        assert!(mock.log.contains(&"mount repl /srv/cs /net ".to_string()));
        assert!(sealed_lines(&mock).is_empty());
        assert!(!mock.log.iter().any(|line| line.contains("fs /n/fs")), "{:?}", mock.log);
    }

    #[test]
    fn bad_key_specs_are_refused_before_any_mesh_work() {
        for (line, why) in [
            ("mount -k aname=/x tcp!fs /n/fs", "-k takes dom= and node=, not aname="),
            ("mount -k 'dom=a dom=b' tcp!fs /n/fs", "-k repeats dom="),
            ("mount -k dom tcp!fs /n/fs", "-k wants attr=value"),
            ("mount -k dom=r9 /srv/fs /n/fs", "no node= in -k for a file source"),
            ("mount -k dom=r9 tcp!fs /n/fs 'a b'", "an aname with a space"),
        ] {
            let mut mock = session(&format!("{line}\n"));
            let report = load(&mut mock, "ada", None).unwrap();
            assert_eq!(report.errors.len(), 1, "{line}: {report:?}");
            assert!(report.errors[0].contains(why), "{line}: {report:?}");
            assert!(sealed_lines(&mock).is_empty(), "{line}");
        }
    }

    #[test]
    fn a_session_factotum_that_will_not_open_is_reported_and_mesh_lines_refuse() {
        let mut mock = session("mount -k dom=r9 tcp!fs /n/home\n").fails("/srv/factotum.ada.7");
        let report = load(&mut mock, "ada", None).unwrap();
        assert_eq!(report.errors.len(), 2, "{report:?}");
        assert!(report.errors[0].starts_with("session factotum /srv/factotum.ada.7: "));
        assert!(report.errors[1].contains("no session factotum"));
        assert!(!mock.log.iter().any(|line| line.starts_with("factotum")));
    }
}
