//! `postmountsrv` — lib9p's (sys/src/lib9p/post.c) for a program that
//! serves one conversation: a pipe, a detached server on one end that
//! posts `/srv/<srvname>` when named, the other end mounted at `mtpt`,
//! and the caller returns.
//!
//! Crates here forbid `unsafe`, so there is no raw fork: the detached
//! server is this image run again ([`Exec`]) with [`CHILD`] first, its
//! standard input the server's end and its standard output the end to
//! post.  The child posts (the posting lives as long as it does: a
//! `/srv` entry goes when its poster's descriptor closes), the parent
//! mounts and exits.  [`Launch`] is the seam host tests drive.

use std::io::{self, Read, Write};

/// `MREPL`: what is mounted takes the place of what was there.
pub const MREPL: u32 = 0x0000;
/// `MBEFORE`: a union, the mount tried first.
pub const MBEFORE: u32 = 0x0001;
/// `MAFTER`: a union, the mount tried last.
pub const MAFTER: u32 = 0x0002;
/// `MCREATE`: a create in the union reaches the mount.
pub const MCREATE: u32 = 0x0004;

/// The serving child's first argument: `--postmountsrv`, or
/// `--postmountsrv=<srvname>` when it posts.
pub const CHILD: &str = "--postmountsrv";

/// `postmountsrv(srv, srvname, mtpt, flag)`'s last three arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Post {
    pub srvname: Option<String>,
    pub mtpt: Option<String>,
    pub flags: u32,
}

impl Post {
    pub fn new(srvname: Option<&str>, mtpt: Option<&str>, flags: u32) -> Post {
        Post { srvname: srvname.map(str::to_string), mtpt: mtpt.map(str::to_string), flags }
    }
}

/// What the serving child was told: the name it posts, if any.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Child {
    pub srvname: Option<String>,
}

impl Child {
    /// The marker argument that starts this child.
    pub fn marker(&self) -> String {
        match &self.srvname {
            Some(name) => format!("{CHILD}={name}"),
            None => CHILD.to_string(),
        }
    }
}

/// Splits the child's marker off `args`: `Some` when this process is the
/// serving child, with the program's own arguments after it.
pub fn split_child(args: &[String]) -> (Option<Child>, &[String]) {
    match args.split_first() {
        Some((first, rest)) if first == CHILD => (Some(Child { srvname: None }), rest),
        Some((first, rest)) => match first.strip_prefix(CHILD).and_then(|r| r.strip_prefix('=')) {
            Some(name) if !name.is_empty() => {
                (Some(Child { srvname: Some(name.to_string()) }), rest)
            }
            _ => (None, args),
        },
        None => (None, args),
    }
}

/// `postmountsrv`'s two halves: start a detached server, then mount it.
pub trait Launch {
    type Client;
    /// Starts the server, which posts `/srv/<srvname>` when named, and
    /// returns the client end of its conversation.
    fn spawn(&mut self, srvname: Option<&str>) -> Result<Self::Client, String>;
    /// Mounts the client end at `mtpt` under `flags` (`MREPL` …).
    fn mount(&mut self, client: &Self::Client, mtpt: &str, flags: u32) -> Result<(), String>;
    /// Waits until `/srv/<srvname>` is posted, so a caller that only
    /// posts returns with the service there to mount.
    fn wait_posted(&mut self, srvname: &str) -> Result<(), String>;
}

/// The caller's half: start the server, post and mount it, and return.
pub fn postmountsrv<L: Launch>(launcher: &mut L, post: &Post) -> Result<(), String> {
    let client = launcher.spawn(post.srvname.as_deref())?;
    match (&post.mtpt, &post.srvname) {
        (Some(mtpt), _) => {
            launcher.mount(&client, mtpt, post.flags).map_err(|e| format!("mount {mtpt}: {e}"))
        }
        (None, Some(name)) => launcher.wait_posted(name),
        (None, None) => Ok(()),
    }
}

/// The re-exec prefix for a multi-call image: `[tool]` when the image
/// was not run by the tool's own name (`nettools cs …`), none when it was
/// (`/bin/ndb/cs`, `hcs`).  `canonical` maps a program name to its tool.
pub fn leading(exe: &str, tool: &str, canonical: fn(&str) -> Option<&str>) -> Vec<String> {
    let base = exe.rsplit('/').find(|part| !part.is_empty()).unwrap_or(exe);
    if canonical(base) == Some(tool) { Vec::new() } else { vec![tool.to_string()] }
}

/// [`start`] for `tool` of a multi-call image.
pub fn start_tool(
    post: &Post,
    tool: &str,
    canonical: fn(&str) -> Option<&str>,
    args: &[String],
) -> Result<(), String> {
    let exe = self_program()?;
    start(post, &leading(&exe.to_string_lossy(), tool, canonical), args)
}

/// The standard streams as one conversation (`-i`): descriptors 0 and 1
/// dup'd, so no lock on `io::stdin()` is taken or contended.
pub struct Stdio {
    input: std::fs::File,
    output: std::fs::File,
}

impl Stdio {
    pub fn open() -> io::Result<Stdio> {
        use std::os::fd::AsFd;
        let input = io::stdin().as_fd().try_clone_to_owned()?;
        let output = io::stdout().as_fd().try_clone_to_owned()?;
        Ok(Stdio { input: input.into(), output: output.into() })
    }
}

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

/// Serves `-i`: the conversation on the standard streams.
pub fn serve_stdio(serve: impl FnOnce(&mut Stdio) -> io::Result<()>) -> Result<(), String> {
    let mut conn = Stdio::open().map_err(|e| format!("stdio: {e}"))?;
    serve(&mut conn).map_err(|e| format!("session: {e}"))
}

/// The serving child: post the client end (standard output) when named,
/// then serve standard input until the last client goes.
#[cfg(target_os = "r9")]
pub fn serve_child(
    child: &Child,
    serve: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> Result<(), String> {
    use std::os::fd::AsFd;
    let fd = io::stdin().as_fd().try_clone_to_owned().map_err(|e| format!("stdin: {e}"))?;
    let mut conn = std::fs::File::from(fd);
    let _posting = match &child.srvname {
        Some(name) => Some(
            std::os::r9::post_service(name, io::stdout().as_fd())
                .map_err(|e| format!("post /srv/{name}: {e}"))?,
        ),
        None => None,
    };
    serve(&mut conn).map_err(|e| format!("session: {e}"))
}

#[cfg(not(target_os = "r9"))]
pub fn serve_child(
    _child: &Child,
    _serve: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> Result<(), String> {
    Err("serving a detached child is an r9 target's; use -i for stdio".into())
}

/// The caller's half on r9: re-exec this image as the serving child
/// (`leading` then the marker then `args`), post and mount, and return.
#[cfg(target_os = "r9")]
pub fn start(post: &Post, leading: &[String], args: &[String]) -> Result<(), String> {
    let mut exec = Exec::new(leading, args)?;
    postmountsrv(&mut exec, post)
}

#[cfg(not(target_os = "r9"))]
pub fn start(_post: &Post, _leading: &[String], _args: &[String]) -> Result<(), String> {
    Err("posting and mounting are an r9 target's; use -i for stdio".into())
}

/// This image's path as `argv[0]` gave it, `/bin/<name>` for a bare name.
pub fn self_program() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    if exe.components().count() == 1 { Ok(std::path::Path::new("/bin").join(exe)) } else { Ok(exe) }
}

pub use detach::Exec;

/// The donor's fork as an exec of this image; kept apart so a shared
/// detach helper can replace it.
mod detach {
    use std::path::PathBuf;

    pub struct Exec {
        pub program: PathBuf,
        pub leading: Vec<String>,
        pub args: Vec<String>,
        pub child: Option<std::process::Child>,
    }

    impl Exec {
        pub fn new(leading: &[String], args: &[String]) -> Result<Exec, String> {
            Ok(Exec {
                program: super::self_program()?,
                leading: leading.to_vec(),
                args: args.to_vec(),
                child: None,
            })
        }
    }

    #[cfg(target_os = "r9")]
    impl super::Launch for Exec {
        type Client = std::os::fd::OwnedFd;

        // Command::spawn forks under RFNAMEG|RFNOTEG: the server outlives
        // this process and keeps the name space as it was before the mount.
        fn spawn(&mut self, srvname: Option<&str>) -> Result<Self::Client, String> {
            use std::fs::File;
            use std::os::fd::OwnedFd;
            use std::process::{Command, Stdio};

            if let Some(name) = srvname {
                if std::path::Path::new("/srv").join(name).exists() {
                    return Err(format!("post /srv/{name}: exists"));
                }
            }
            let (server, client) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;
            let client = OwnedFd::from(client);
            let marker = super::Child { srvname: srvname.map(str::to_string) }.marker();
            let mut command = Command::new(&self.program);
            command
                .args(&self.leading)
                .arg(marker)
                .args(&self.args)
                .stdin(Stdio::from(File::from(OwnedFd::from(server))));
            if srvname.is_some() {
                let posted = client.try_clone().map_err(|e| format!("dup: {e}"))?;
                command.stdout(Stdio::from(File::from(posted)));
            } else {
                command.stdout(Stdio::null());
            }
            self.child = Some(command.spawn().map_err(|e| format!("starting the server: {e}"))?);
            Ok(client)
        }

        // The mount's version and attach wait on the child, which posts first.
        fn mount(&mut self, client: &Self::Client, mtpt: &str, flags: u32) -> Result<(), String> {
            use std::os::fd::AsFd;
            std::os::r9::mount(
                client.as_fd(),
                None,
                std::path::Path::new(mtpt),
                mount_flags(flags),
                "",
            )
            .map_err(|e| e.to_string())
        }

        fn wait_posted(&mut self, srvname: &str) -> Result<(), String> {
            let srv = std::path::Path::new("/srv").join(srvname);
            let child = &mut self.child;
            let posted = super::wait_until(
                || srv.exists(),
                || child.as_mut().is_none_or(|c| !matches!(c.try_wait(), Ok(None))),
                || std::thread::sleep(std::time::Duration::from_millis(10)),
            );
            if posted {
                Ok(())
            } else {
                Err(format!("post /srv/{srvname}: the server exited first"))
            }
        }
    }

    #[cfg(target_os = "r9")]
    fn mount_flags(bits: u32) -> std::os::r9::MountFlags {
        use std::os::r9::MountFlags;
        let mut flags = MountFlags::MREPL;
        if bits & super::MBEFORE != 0 {
            flags |= MountFlags::MBEFORE;
        }
        if bits & super::MAFTER != 0 {
            flags |= MountFlags::MAFTER;
        }
        if bits & super::MCREATE != 0 {
            flags |= MountFlags::MCREATE;
        }
        flags
    }
}

/// Polls `done` until it holds; false once `gone` says the server went.
pub fn wait_until(
    mut done: impl FnMut() -> bool,
    mut gone: impl FnMut() -> bool,
    mut pause: impl FnMut(),
) -> bool {
    loop {
        if done() {
            return true;
        }
        if gone() {
            return done();
        }
        pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[derive(Default)]
    struct Fake {
        calls: Vec<String>,
        refuse_spawn: bool,
        refuse_mount: bool,
    }

    impl Launch for Fake {
        type Client = u32;

        fn spawn(&mut self, srvname: Option<&str>) -> Result<u32, String> {
            self.calls.push(format!("spawn {}", srvname.unwrap_or("-")));
            if self.refuse_spawn { Err("starting the server: refused".into()) } else { Ok(7) }
        }

        fn mount(&mut self, client: &u32, mtpt: &str, flags: u32) -> Result<(), String> {
            self.calls.push(format!("mount {client} {mtpt} {flags:#x}"));
            if self.refuse_mount { Err("hungup".into()) } else { Ok(()) }
        }

        fn wait_posted(&mut self, srvname: &str) -> Result<(), String> {
            self.calls.push(format!("wait {srvname}"));
            Ok(())
        }
    }

    #[test]
    fn a_post_and_mount_spawns_then_mounts_with_the_flags() {
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(Some("cs"), Some("/net"), MAFTER)).unwrap();
        assert_eq!(fake.calls, ["spawn cs", "mount 7 /net 0x2"]);
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(None, Some("/tmp"), MREPL | MCREATE)).unwrap();
        assert_eq!(fake.calls, ["spawn -", "mount 7 /tmp 0x4"]);
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(None, Some("/dev"), MBEFORE)).unwrap();
        assert_eq!(fake.calls, ["spawn -", "mount 7 /dev 0x1"]);
    }

    #[test]
    fn a_post_alone_waits_for_the_posting_and_mounts_nothing() {
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(Some("dos"), None, MREPL)).unwrap();
        assert_eq!(fake.calls, ["spawn dos", "wait dos"]);
    }

    #[test]
    fn failures_are_the_callers() {
        let mut fake = Fake { refuse_spawn: true, ..Fake::default() };
        let err = postmountsrv(&mut fake, &Post::new(None, Some("/n"), MREPL)).unwrap_err();
        assert!(err.contains("refused"), "{err}");
        assert_eq!(fake.calls, ["spawn -"]);
        let mut fake = Fake { refuse_mount: true, ..Fake::default() };
        let err = postmountsrv(&mut fake, &Post::new(None, Some("/n"), MREPL)).unwrap_err();
        assert_eq!(err, "mount /n: hungup");
    }

    #[test]
    fn the_child_marker_round_trips() {
        let child = Child { srvname: Some("dns".into()) };
        let argv = [vec![child.marker()], args(&["-f", "db"])].concat();
        let (found, rest) = split_child(&argv);
        assert_eq!(found, Some(child));
        assert_eq!(rest, args(&["-f", "db"]));
        let argv = [vec![Child::default().marker()], args(&["x"])].concat();
        let (found, rest) = split_child(&argv);
        assert_eq!(found, Some(Child { srvname: None }));
        assert_eq!(rest, args(&["x"]));
        let argv = args(&["-f", "db"]);
        assert_eq!(split_child(&argv), (None, &argv[..]));
        let argv = args(&["--postmountsrv="]);
        assert_eq!(split_child(&argv).0, None);
        assert_eq!(split_child(&[]).0, None);
    }

    #[test]
    fn a_multi_call_image_names_its_tool_unless_run_by_it() {
        let canonical: fn(&str) -> Option<&str> = |name| match name {
            "cs" | "hcs" => Some("cs"),
            _ => None,
        };
        assert!(leading("/bin/ndb/cs", "cs", canonical).is_empty());
        assert!(leading("/amd64/bin/hcs", "cs", canonical).is_empty());
        assert_eq!(leading("/bin/nettools", "cs", canonical), ["cs"]);
    }

    #[test]
    fn waiting_ends_at_the_posting_or_the_servers_exit() {
        let mut polls = 0;
        let posted = wait_until(
            || {
                polls += 1;
                polls == 3
            },
            || false,
            || {},
        );
        assert!(posted);
        assert!(!wait_until(|| false, || true, || {}));
    }

    #[cfg(not(target_os = "r9"))]
    #[test]
    fn the_host_refuses_to_post_or_mount() {
        let err = start(&Post::new(Some("x"), None, MREPL), &[], &[]).unwrap_err();
        assert!(err.contains("-i"), "{err}");
        assert!(serve_child(&Child::default(), |_| Ok(())).is_err());
    }
}
