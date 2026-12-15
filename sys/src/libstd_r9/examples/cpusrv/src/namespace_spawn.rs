//! The isolated child namespace's `/bin/rc` script builder.

#![forbid(unsafe_code)]

/// The largest `exec(2)` argument cpusrv will pass inline.
pub const EXEC_ARG_LIMIT: usize = 96;

/// The isolated child's `rfork` flags: `RFNAMEG | RFENVG | RFNOTEG | RFNOLEGACY`.
///
/// The child gets a fresh name space and environment, its own note group and
/// the legacy-channel lockout; `RFFDG` is deliberately the caller's choice so
/// the bridge can hand it exactly the `#|` descriptors it must inherit.
pub const SESSION_RFORK_FLAGS: u32 = (1 << 0) | (1 << 1) | (1 << 3) | (1 << 15);

/// The bit positions above, named for diagnostics and assertions.
pub const RFNAMEG: u32 = 1 << 0;
pub const RFENVG: u32 = 1 << 1;
pub const RFNOTEG: u32 = 1 << 3;
pub const RFNOLEGACY: u32 = 1 << 15;

/// Enter the isolated session's name space and note group in the child.
///
/// The actual `rfork(RFPROC)` happens at the caller's safe fork seam; this
/// helper applies the remaining flags through `std::os::r9`'s safe wrapper.
#[cfg(target_os = "r9")]
#[allow(unexpected_cfgs)]
pub fn enter_isolated_session() -> std::io::Result<()> {
    use std::os::r9::Rfork;
    std::os::r9::rfork_self(Rfork::RFNAMEG | Rfork::RFENVG | Rfork::RFNOTEG | Rfork::RFNOLEGACY)
}

/// A staged session script.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionScript {
    pub path: String,
    pub text: String,
}

fn is_safe_remote_cmd(cmd: &str) -> bool {
    !cmd.is_empty()
        && cmd.len() <= 64
        && !cmd.starts_with('-')
        && !cmd.contains("..")
        && cmd
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/'))
}

/// Build the child script that binds the phone's devices and starts the command.
pub fn session_script(sid: u64, remote_cmd: &str) -> Result<SessionScript, &'static str> {
    if remote_cmd.is_empty() || remote_cmd.len() > 64 {
        return Err("remote command must be 1..=64 bytes");
    }
    if !is_safe_remote_cmd(remote_cmd) {
        return Err("remote command contains disallowed characters");
    }
    for arg in ["/mnt/term/dev", "/dev", "/mnt/term/android", "/n/android", "/bin/rc"] {
        if arg.len() > EXEC_ARG_LIMIT {
            return Err("exec argument over the 96-byte bound");
        }
    }
    if remote_cmd.len() + 9 > EXEC_ARG_LIMIT {
        return Err("remote command and exec prefix over the 96-byte bound");
    }
    let path = format!("/tmp/cpusrv/s_{sid}.rc");
    let text = format!(
        "bind -b /mnt/term/dev /dev\nbind -c /mnt/term/android /n/android\nexec {remote_cmd}\n"
    );
    Ok(SessionScript { path, text })
}

/// Whether a child command must be staged to a script rather than passed inline.
pub fn needs_staging(remote_cmd: &str) -> bool {
    remote_cmd.len() > 64
}

/// The argv cpusrv may pass to `exec /bin/rc`: the script path alone.
pub fn script_argv(script: &SessionScript) -> Result<[String; 2], &'static str> {
    if script.path.len() > EXEC_ARG_LIMIT {
        return Err("script path over the 96-byte bound");
    }
    Ok(["/bin/rc".to_string(), script.path.clone()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_binds_the_phone_and_stages_the_command() {
        let script = session_script(7, "rio").expect("script");
        assert_eq!(script.path, "/tmp/cpusrv/s_7.rc");
        assert!(script.text.contains("bind -b /mnt/term/dev /dev"));
        assert!(script.text.contains("bind -c /mnt/term/android /n/android"));
        assert!(script.text.ends_with("exec rio\n"));
        assert_eq!(script_argv(&script).unwrap(), ["/bin/rc", "/tmp/cpusrv/s_7.rc"]);
    }

    #[test]
    fn long_commands_are_staged_or_refused() {
        assert!(!needs_staging("rio"));
        assert!(needs_staging(&"x".repeat(65)));
        assert_eq!(session_script(1, ""), Err("remote command must be 1..=64 bytes"));
        assert_eq!(session_script(1, &"x".repeat(65)), Err("remote command must be 1..=64 bytes"));
        assert!(session_script(1, "acme").is_ok());
        assert!(session_script(1, "/amd64/bin/rio").is_ok());
        for bad in ["rio;id", "rio|sh", "rio&", "rio\nid", "rio $(id)", "../bin/sh", "-flag"] {
            assert_eq!(
                session_script(1, bad),
                Err("remote command contains disallowed characters"),
                "must reject {bad:?}"
            );
        }
    }

    #[test]
    fn exec_argv_stays_under_the_bound() {
        let script = session_script(1, "rio").unwrap();
        assert!(script.path.len() <= EXEC_ARG_LIMIT);
        assert!(script.text.lines().all(|l| l.split_whitespace().all(|a| a.len() <= 96)));
    }

    #[test]
    fn isolated_session_keeps_the_legacy_lockout() {
        assert_eq!(SESSION_RFORK_FLAGS, RFNAMEG | RFENVG | RFNOTEG | RFNOLEGACY);
        assert_ne!(SESSION_RFORK_FLAGS & RFNOLEGACY, 0);
        assert_ne!(SESSION_RFORK_FLAGS & RFNAMEG, 0);
        assert_ne!(SESSION_RFORK_FLAGS & RFENVG, 0);
        assert_ne!(SESSION_RFORK_FLAGS & RFNOTEG, 0);
    }
}
