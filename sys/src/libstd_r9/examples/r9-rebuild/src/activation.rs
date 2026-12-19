//! The activation `boot-activate` runs: the generation's binaries and its
//! `svc` files, the hooks around its units, and the one line that says how
//! it ended.
//!
//! The sequence is pinned on the host through [`HookRunner`],
//! [`ServiceFiles`] and [`ResidentSystem`](crate::supervisor::ResidentSystem);
//! the live pieces are `r9`'s.  A name space belongs to a process group, and
//! a hook that binds or mounts must change the group every shell shares.
//! Only `std::os::r9::fork` leaves a child in that group (a `Command`'s
//! child gets a copy), so the hooks run from a helper process forked before
//! any thread starts, each in a child of the helper's: both forks copy a
//! memory no other thread is in.

#![deny(unsafe_code)]

use crate::generation::{Hook, PHASE_ACTIVATION, PHASE_POST_BOOT, PHASE_PRE_ACTIVATION};
use crate::supervisor::{ProcessLauncher, ResidentSystem, SupervisorState};

/// The most of a hook's exit message a console line carries.
pub const MAX_STATUS_BYTES: usize = 200;

/// A hook's exit message as the `<status>` of its console line: its words
/// on one line, cut to fit; a failure that says nothing is `failed`.
pub fn hook_status(message: &str) -> String {
    let mut status = message.split_whitespace().collect::<Vec<_>>().join(" ");
    if status.len() > MAX_STATUS_BYTES {
        let mut cut = MAX_STATUS_BYTES;
        while !status.is_char_boundary(cut) {
            cut -= 1;
        }
        status.truncate(cut);
        status.push_str("...");
    }
    if status.is_empty() { "failed".to_owned() } else { status }
}

/// Runs one hook: an rc file in this process's name space group.
pub trait HookRunner {
    /// Runs `/bin/rc <path>` and returns its exit message: empty for success.
    fn run(&mut self, path: &str) -> String;
}

/// The hooks of `phases`, in the generation's order, a console line each.
/// A hook that fails says so; `Err` names the first one whose failure stops
/// the activation — one declared `continueOnError` is passed over.
pub fn run_hooks(
    hooks: &[Hook],
    phases: &[&'static str],
    gen_dir: &str,
    runner: &mut dyn HookRunner,
    out: &mut dyn FnMut(&str),
) -> Result<(), String> {
    for hook in hooks.iter().filter(|hook| phases.contains(&hook.phase)) {
        let message = runner.run(&format!("{gen_dir}/{}", hook.relative_path()));
        if message.is_empty() {
            out(&format!("r9-hook {} ok", hook.id()));
        } else {
            out(&format!("r9-hook {} FAIL {}", hook.id(), hook_status(&message)));
            if !hook.continue_on_error {
                return Err(hook.id());
            }
        }
    }
    Ok(())
}

/// The `svc` files of the generation being activated, and the places that
/// read them.
pub trait ServiceFiles {
    /// The file at `path`, under the generation's `svc/`, as text; `None`
    /// when the generation has no such file.
    fn service_file(&self, path: &str) -> Option<String>;
    /// `#e/<name>`: the environment every process of this name space group inherits.
    fn set_env(&mut self, name: &str, value: &str) -> Result<(), String>;
    /// The lines of a namespace file, applied to this name space; the
    /// lines that failed, each skipped.
    fn add_namespace(&mut self, path: &str) -> Result<Vec<String>, String>;
    /// What `/adm/timezone/<zone>` holds, when the root has that zone.
    fn timezone(&self, zone: &str) -> Result<Option<String>, String>;
}

/// The generation's `svc` files where each is read: `env.seed` into `#e`,
/// the timezone where `init` reads it, `namespace.extra` into the name
/// space.  `plan9.ini.frag` stays what the boot-menu writer reads.  What
/// cannot be done as the file says is said, and the activation goes on.
pub fn apply_service_files(files: &mut dyn ServiceFiles, gen_dir: &str, out: &mut dyn FnMut(&str)) {
    if let Some(seed) = files.service_file(&format!("{gen_dir}/svc/env.seed")) {
        for (number, line) in seed.lines().enumerate() {
            match line.split_once('=') {
                // A variable's name is `r9-nixcfg`'s (`E_ENV_VAR_NAME`).
                Some((name, value)) if !name.is_empty() && !name.contains('/') => {
                    if let Err(error) = files.set_env(name, value) {
                        out(&format!("r9-sup: env.seed:{}: {name}: {error}", number + 1));
                    }
                }
                _ => {
                    out(&format!("r9-sup: env.seed:{}: not `name=value`; line skipped", number + 1))
                }
            }
        }
    }

    if let Some(text) = files.service_file(&format!("{gen_dir}/svc/timezone")) {
        let zone = text.trim();
        match files.timezone(zone) {
            Ok(Some(rules)) => {
                if let Err(error) = files.set_env("timezone", &rules) {
                    out(&format!("r9-sup: timezone '{zone}': {error}"));
                }
            }
            Ok(None) => out(&format!(
                "r9-sup: timezone '{zone}': the root has no /adm/timezone/{zone}; \
                 #e/timezone keeps what init set"
            )),
            Err(error) => out(&format!("r9-sup: timezone '{zone}': {error}")),
        }
    }

    let extra = format!("{gen_dir}/svc/namespace.extra");
    let has_lines = |text: String| {
        text.lines().any(|line| {
            let line = line.trim_start();
            !line.is_empty() && !line.starts_with('#')
        })
    };
    if files.service_file(&extra).is_some_and(has_lines) {
        match files.add_namespace(&extra) {
            Ok(errors) => {
                for error in errors {
                    out(&format!("r9-sup: namespace.extra: {error}"));
                }
            }
            Err(error) => out(&format!("r9-sup: namespace.extra: {error}")),
        }
    }
}

/// Activates `gen_id` in this process's name space group: its binaries, the
/// pre-activation hooks, its `svc` files, its scripts, its units, the
/// post-boot hooks, and `r9-system: ready <gen>`.  A hook that fails stops
/// it at `r9-system: FAIL <hook>`; so does a generation whose units cannot
/// start, at `r9-system: FAIL units: <why>`.  `Err` names the line's
/// `<phase>/<name>`.
pub fn activate<L: ProcessLauncher, S: ResidentSystem>(
    state: &mut SupervisorState<L>,
    system: &mut S,
    files: &mut dyn ServiceFiles,
    hooks: &[Hook],
    runner: &mut dyn HookRunner,
    gen_id: &str,
    out: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let gen_dir = format!("/cfg/r9/generations/{gen_id}");
    let stopped = |what: String, why: String, out: &mut dyn FnMut(&str)| {
        out(&format!("r9-system: FAIL {what}: {why}"));
        what
    };
    if let Err(error) = system.bind_generation(None, gen_id) {
        return Err(stopped("boot.bind".to_owned(), error.to_string(), out));
    }
    if let Err(hook) = run_hooks(hooks, &[PHASE_PRE_ACTIVATION], &gen_dir, runner, out) {
        out(&format!("r9-system: FAIL {hook}"));
        return Err(hook);
    }
    apply_service_files(files, &gen_dir, out);
    if let Err(hook) = run_hooks(hooks, &[PHASE_ACTIVATION], &gen_dir, runner, out) {
        out(&format!("r9-system: FAIL {hook}"));
        return Err(hook);
    }
    let units = match system.units(gen_id) {
        Ok(units) => units,
        Err(error) => return Err(stopped("units".to_owned(), error.to_string(), out)),
    };
    let report = match state.switch(gen_id, &units) {
        Ok(report) => report,
        Err(error) => return Err(stopped("units".to_owned(), error.to_string(), out)),
    };
    out(&format!(
        "r9-sup: OK gen={} kept={} stopped={} reloaded={} started={}",
        report.gen_id,
        report.kept.len(),
        report.stopped.len(),
        report.reloaded.len(),
        report.started.len()
    ));
    if let Err(hook) = run_hooks(hooks, &[PHASE_POST_BOOT], &gen_dir, runner, out) {
        out(&format!("r9-system: FAIL {hook}"));
        return Err(hook);
    }
    out(&format!("r9-system: ready {gen_id}"));
    Ok(())
}

#[cfg(target_os = "r9")]
mod live {
    #![deny(unsafe_code)]

    use std::fs::File;
    use std::io::{self, BufRead, BufReader, Write};
    use std::os::fd::OwnedFd;
    use std::path::{Path, PathBuf};

    use init::newns::{LiveNamespace, NamespaceOps};

    use super::{HookRunner, ServiceFiles, hook_status};

    /// An absolute path under `root`: `/` on r9.
    fn rooted(root: &Path, path: &str) -> PathBuf {
        if root == Path::new("/") {
            PathBuf::from(path)
        } else {
            root.join(path.trim_start_matches('/'))
        }
    }

    /// The hook runner: a child of the activation, forked before any of
    /// its threads, in its name space and environment groups.  Each hook
    /// runs in a child of the runner's, through `/bin/rc`, with the console.
    pub struct HookProcess {
        requests: File,
        replies: BufReader<File>,
    }

    impl HookProcess {
        pub fn start() -> Result<Self, String> {
            let (mine, runner) = io::pipe().map_err(|error| format!("pipe: {error}"))?;
            let runner = File::from(OwnedFd::from(runner));
            let requests = File::from(OwnedFd::from(mine));
            // SAFETY: the activation forks its hook runner before it starts
            // a unit, so no thread of this process is running and the child's
            // copy is a whole, still memory.  The child holds one descriptor
            // it was given, reads a pipe, forks and waits: it touches no
            // buffer of the parent's.
            #[allow(unsafe_code)]
            let forked = unsafe { std::os::r9::fork(move || serve(runner)) };
            forked.map_err(|error| format!("fork the hook runner: {error}"))?;
            let replies = BufReader::new(requests.try_clone().map_err(|error| error.to_string())?);
            Ok(Self { requests, replies })
        }
    }

    impl HookRunner for HookProcess {
        fn run(&mut self, path: &str) -> String {
            if writeln!(self.requests, "{path}").and_then(|()| self.requests.flush()).is_err() {
                return "the hook runner is gone".to_owned();
            }
            let mut reply = String::new();
            loop {
                match self.replies.read_line(&mut reply) {
                    Ok(0) => return "the hook runner is gone".to_owned(),
                    Ok(_) => {
                        return reply
                            .trim_end_matches(['\r', '\n'])
                            .strip_prefix("FAIL ")
                            .unwrap_or("")
                            .to_owned();
                    }
                    // A note that lands mid-read ends it; the read goes on.
                    Err(ref error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => return format!("the hook runner: {error}"),
                }
            }
        }
    }

    /// The runner's work: a path a line, the exit message back.
    fn serve(end: File) -> ! {
        let Ok(copy) = end.try_clone() else { std::os::r9::exit(b"hook runner: dup") };
        let mut requests = BufReader::new(copy);
        let mut replies = end;
        let mut path = String::new();
        loop {
            path.clear();
            match requests.read_line(&mut path) {
                Ok(0) => break,
                Ok(_) => {}
                Err(ref error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
            let path = path.trim_end_matches(['\r', '\n']).to_owned();
            let message = run_hook(&path);
            let line = if message.is_empty() {
                "ok".to_owned()
            } else {
                format!("FAIL {}", hook_status(&message))
            };
            if writeln!(replies, "{line}").and_then(|()| replies.flush()).is_err() {
                break;
            }
        }
        std::os::r9::exit(b"")
    }

    /// `/bin/rc <path>`, awaited: its exit message, empty for success.
    fn run_hook(path: &str) -> String {
        // SAFETY: the runner starts no thread, so its memory is its own when
        // the fork copies it; the child builds an argv and execs.
        #[allow(unsafe_code)]
        let forked = unsafe {
            std::os::r9::fork(move || {
                use std::os::r9::process::CommandExt;
                // A hook that reads the console takes a DEL alone: its group
                // is its own, not the runner's.
                let _ = std::os::r9::rfork_self(std::os::r9::Rfork::RFNOTEG);
                let error = std::process::Command::new("/bin/rc").arg(&path).exec();
                eprintln!("r9-sup: /bin/rc {path}: {error}");
                std::os::r9::exit(b"exec")
            })
        };
        let Ok(pid) = forked else {
            return "the hook runner could not fork".to_owned();
        };
        loop {
            match std::os::r9::wait() {
                Ok(Some(message)) if message.pid() == pid => {
                    // rc exits with `$status`: empty for success.
                    return if message.code() == Some(0) {
                        String::new()
                    } else {
                        String::from_utf8_lossy(message.message()).trim().to_owned()
                    };
                }
                Ok(Some(_)) => continue,
                Ok(None) => return "the hook runner has no child to await".to_owned(),
                Err(ref error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return format!("await /bin/rc: {error}"),
            }
        }
    }

    /// The `svc` files of a generation on the root, read where their
    /// consumers are: `#e`, `/adm/timezone`, and this name space.
    pub struct RootFiles {
        pub root: PathBuf,
    }

    impl ServiceFiles for RootFiles {
        fn service_file(&self, path: &str) -> Option<String> {
            std::fs::read_to_string(rooted(&self.root, path)).ok()
        }

        fn set_env(&mut self, name: &str, value: &str) -> Result<(), String> {
            LiveNamespace.set_env(name, value)
        }

        fn add_namespace(&mut self, path: &str) -> Result<Vec<String>, String> {
            let full = rooted(&self.root, path);
            let report = init::newns::add(&mut LiveNamespace, Some(&full.to_string_lossy()))
                .map_err(|error| format!("{path}: {error}"))?;
            Ok(report.errors)
        }

        fn timezone(&self, zone: &str) -> Result<Option<String>, String> {
            let path = rooted(&self.root, &format!("/adm/timezone/{zone}"));
            match std::fs::read_to_string(&path) {
                Ok(rules) => Ok(Some(rules)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(format!("{}: {error}", path.display())),
            }
        }
    }
}

#[cfg(target_os = "r9")]
pub use self::live::{HookProcess, RootFiles};
