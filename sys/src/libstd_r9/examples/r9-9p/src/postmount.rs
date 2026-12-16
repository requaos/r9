//! `postmountsrv` — lib9p's (sys/src/lib9p/post.c) for a program that
//! serves one conversation: a pipe, a detached server on one end that
//! posts `/srv/<srvname>` when named, the other end mounted at `mtpt`,
//! and the caller returns.
//!
//! The detached server is this image run again through [`crate::post`]
//! ([`Exec`]), its standard input the server's end and its standard output
//! the end it posts.  A held posting is the child's, a lasting one the
//! caller's ([`Posting`]).  [`Launch`] is the seam host tests drive.

use std::io::{self, Read, Write};

pub use crate::post::{CHILD, Child, Posting, leading, self_program, split_child, wait_until};

/// `MREPL`: what is mounted takes the place of what was there.
pub const MREPL: u32 = 0x0000;
/// `MBEFORE`: a union, the mount tried first.
pub const MBEFORE: u32 = 0x0001;
/// `MAFTER`: a union, the mount tried last.
pub const MAFTER: u32 = 0x0002;
/// `MCREATE`: a create in the union reaches the mount.
pub const MCREATE: u32 = 0x0004;

/// `postmountsrv(srv, srvname, mtpt, flag)`'s last three arguments, and
/// how the entry is posted (lib9p's `postfd` unless the donor differs).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Post {
    pub srvname: Option<String>,
    pub mtpt: Option<String>,
    pub flags: u32,
    pub posting: Posting,
}

impl Post {
    pub fn new(srvname: Option<&str>, mtpt: Option<&str>, flags: u32) -> Post {
        Post {
            srvname: srvname.map(str::to_string),
            mtpt: mtpt.map(str::to_string),
            flags,
            posting: Posting::LIB9P,
        }
    }

    /// The donor's own posting, where it is not lib9p's.
    pub fn posting(mut self, posting: Posting) -> Post {
        self.posting = posting;
        self
    }

    /// The serving child this post starts.
    pub fn child(&self) -> Child {
        Child::for_post(self.srvname.as_deref(), self.posting)
    }
}

/// `postmountsrv`'s halves: start a detached server, post, mount.
pub trait Launch {
    type Client;
    /// Starts the server, which holds `post`'s entry when the posting is
    /// [`Posting::Held`], and returns the client end of its conversation.
    fn spawn(&mut self, post: &Post) -> Result<Self::Client, String>;
    /// Posts the client end as a [`Posting::Lasting`] `/srv/<srvname>`.
    fn post(
        &mut self,
        client: &Self::Client,
        srvname: &str,
        posting: Posting,
    ) -> Result<(), String>;
    /// Mounts the client end at `mtpt` under `flags` (`MREPL` …).
    fn mount(&mut self, client: &Self::Client, mtpt: &str, flags: u32) -> Result<(), String>;
    /// Waits until the child has posted `/srv/<srvname>`, so a caller
    /// that only posts returns with the service there to mount.
    fn wait_posted(&mut self, srvname: &str) -> Result<(), String>;
}

/// The caller's half: start the server, post and mount it, and return.
pub fn postmountsrv<L: Launch>(launcher: &mut L, post: &Post) -> Result<(), String> {
    let client = launcher.spawn(post)?;
    let held = matches!(post.posting, Posting::Held(_));
    if let (Some(name), false) = (&post.srvname, held) {
        launcher.post(&client, name, post.posting).map_err(|e| format!("post /srv/{name}: {e}"))?;
    }
    match (&post.mtpt, &post.srvname) {
        (Some(mtpt), _) => {
            launcher.mount(&client, mtpt, post.flags).map_err(|e| format!("mount {mtpt}: {e}"))
        }
        (None, Some(name)) if held => launcher.wait_posted(name),
        _ => Ok(()),
    }
}

/// [`start`] for `tool` of a multi-call image.
pub fn start_tool(
    post: &Post,
    tool: &str,
    canonical: fn(&str) -> Option<&str>,
    args: &[String],
) -> Result<(), String> {
    let exe = self_program().map_err(|e| format!("current_exe: {e}"))?;
    start(post, &leading(&exe, tool, canonical), args)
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

/// The serving child: hold its posting of the client end (standard
/// output) when it has one, then serve standard input until the last
/// client goes.
#[cfg(target_os = "r9")]
pub fn serve_child(
    child: &Child,
    serve: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> Result<(), String> {
    use std::os::fd::AsFd;
    let fd = io::stdin().as_fd().try_clone_to_owned().map_err(|e| format!("stdin: {e}"))?;
    let mut conn = std::fs::File::from(fd);
    let _posting = match &child.srvname {
        Some(name) => crate::post::post(name, io::stdout().as_fd(), Posting::Held(child.mode))
            .map_err(|e| format!("post /srv/{name}: {e}"))?,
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

pub use detach::Exec;

/// The donor's fork as an exec of this image, through [`crate::post`].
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
                program: crate::post::self_program().map_err(|e| format!("current_exe: {e}"))?,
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
        fn spawn(&mut self, post: &super::Post) -> Result<Self::Client, String> {
            use std::os::fd::OwnedFd;

            if let Some(name) = &post.srvname {
                let srv = crate::post::srv_path(name).map_err(|e| format!("post {name}: {e}"))?;
                if srv.exists() {
                    return Err(format!("post /srv/{name}: exists"));
                }
            }
            let (server, client) = std::io::pipe().map_err(|e| format!("pipe: {e}"))?;
            let client = OwnedFd::from(client);
            let child = post.child();
            let posted = match child.srvname {
                Some(_) => Some(client.try_clone().map_err(|e| format!("dup: {e}"))?),
                None => None,
            };
            let args =
                self.leading.iter().cloned().chain([child.marker()]).chain(self.args.clone());
            let spawned =
                crate::post::spawn_server(&self.program, args, OwnedFd::from(server), posted)
                    .map_err(|e| format!("starting the server: {e}"))?;
            self.child = Some(spawned);
            Ok(client)
        }

        fn post(
            &mut self,
            client: &Self::Client,
            srvname: &str,
            posting: super::Posting,
        ) -> Result<(), String> {
            use std::os::fd::AsFd;
            crate::post::post(srvname, client.as_fd(), posting).map(drop).map_err(|e| e.to_string())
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
            match &mut self.child {
                Some(child) => crate::post::wait_for_posting(&srv, child),
                None => Err(format!("post /srv/{srvname}: no server")),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        calls: Vec<String>,
        refuse_spawn: bool,
        refuse_mount: bool,
    }

    impl Launch for Fake {
        type Client = u32;

        fn spawn(&mut self, post: &Post) -> Result<u32, String> {
            self.calls.push(format!("spawn {}", post.child().marker()));
            if self.refuse_spawn { Err("starting the server: refused".into()) } else { Ok(7) }
        }

        fn post(&mut self, client: &u32, srvname: &str, posting: Posting) -> Result<(), String> {
            self.calls.push(format!("post {client} {srvname} {:o}", posting.mode()));
            Ok(())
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
        let cs = Post::new(Some("cs"), Some("/net"), MAFTER).posting(Posting::Held(0o666));
        postmountsrv(&mut fake, &cs).unwrap();
        assert_eq!(fake.calls, ["spawn --child=666/cs", "mount 7 /net 0x2"]);
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(None, Some("/tmp"), MREPL | MCREATE)).unwrap();
        assert_eq!(fake.calls, ["spawn --child", "mount 7 /tmp 0x4"]);
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(None, Some("/dev"), MBEFORE)).unwrap();
        assert_eq!(fake.calls, ["spawn --child", "mount 7 /dev 0x1"]);
    }

    #[test]
    fn a_held_post_alone_waits_for_the_childs_posting() {
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(Some("dos"), None, MREPL)).unwrap();
        assert_eq!(fake.calls, ["spawn --child=600/dos", "wait dos"]);
    }

    #[test]
    fn a_lasting_post_is_the_callers_before_the_mount() {
        let lasting = Posting::Lasting(0o666);
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(Some("dns"), Some("/net"), MAFTER).posting(lasting))
            .unwrap();
        assert_eq!(fake.calls, ["spawn --child", "post 7 dns 666", "mount 7 /net 0x2"]);
        let mut fake = Fake::default();
        postmountsrv(&mut fake, &Post::new(Some("paqfs"), None, MREPL).posting(lasting)).unwrap();
        assert_eq!(fake.calls, ["spawn --child", "post 7 paqfs 666"]);
    }

    #[test]
    fn failures_are_the_callers() {
        let mut fake = Fake { refuse_spawn: true, ..Fake::default() };
        let err = postmountsrv(&mut fake, &Post::new(None, Some("/n"), MREPL)).unwrap_err();
        assert!(err.contains("refused"), "{err}");
        assert_eq!(fake.calls, ["spawn --child"]);
        let mut fake = Fake { refuse_mount: true, ..Fake::default() };
        let err = postmountsrv(&mut fake, &Post::new(None, Some("/n"), MREPL)).unwrap_err();
        assert_eq!(err, "mount /n: hungup");
    }

    #[cfg(not(target_os = "r9"))]
    #[test]
    fn the_host_refuses_to_post_or_mount() {
        let err = start(&Post::new(Some("x"), None, MREPL), &[], &[]).unwrap_err();
        assert!(err.contains("-i"), "{err}");
        assert!(serve_child(&Child::default(), |_| Ok(())).is_err());
    }
}
