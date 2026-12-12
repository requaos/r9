//! The isolated child namespace's `/bin/rc` script builder.

#![forbid(unsafe_code)]

/// The largest `exec(2)` argument cpusrv will pass inline.
pub const EXEC_ARG_LIMIT: usize = 96;

/// A staged session script.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionScript {
    pub path: String,
    pub text: String,
}

/// Build the child script that binds the phone's devices and starts the command.
pub fn session_script(sid: u64, remote_cmd: &str) -> Result<SessionScript, &'static str> {
    if remote_cmd.is_empty() || remote_cmd.len() > 64 {
        return Err("remote command must be 1..=64 bytes");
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
    }

    #[test]
    fn exec_argv_stays_under_the_bound() {
        let script = session_script(1, "rio").unwrap();
        assert!(script.path.len() <= EXEC_ARG_LIMIT);
        assert!(script.text.lines().all(|l| l.split_whitespace().all(|a| a.len() <= 96)));
    }
}
