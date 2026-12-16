//! The isolated session's process flags and exec bound.  The shell itself is
//! [`crate::session_spec::shell_launch`]: Harvey's `rc -lc cmd` or `rc -li`,
//! the command one argument and never spliced into a script.

#![forbid(unsafe_code)]

/// The largest `exec(2)` argument cpusrv will pass inline.
pub const EXEC_ARG_LIMIT: usize = 96;

/// The isolated session's `rfork` flags: `RFNAMEG | RFENVG | RFNOTEG | RFNOLEGACY`.
///
/// The session gets its own name space and environment, its own note group
/// and the legacy-channel lockout.
pub const SESSION_RFORK_FLAGS: u32 = (1 << 0) | (1 << 1) | (1 << 3) | (1 << 18);

/// The bit positions above, named for diagnostics and assertions.
pub const RFNAMEG: u32 = 1 << 0;
pub const RFENVG: u32 = 1 << 1;
pub const RFNOTEG: u32 = 1 << 3;
pub const RFNOLEGACY: u32 = 1 << 18;

/// Enter the isolated session's name space, environment and note group.
/// `RFNOLEGACY` is taken separately, once `/mnt/term` is mounted.
#[cfg(target_os = "r9")]
#[allow(unexpected_cfgs)]
pub fn enter_isolated_session() -> std::io::Result<()> {
    use std::os::r9::Rfork;
    std::os::r9::rfork_self(Rfork::RFNAMEG | Rfork::RFENVG | Rfork::RFNOTEG)
}

/// Lock the session out of cleartext legacy channels.
#[cfg(target_os = "r9")]
#[allow(unexpected_cfgs)]
pub fn enter_nolegacy() -> std::io::Result<()> {
    use std::os::r9::Rfork;
    std::os::r9::rfork_self(Rfork::RFNOLEGACY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_session_keeps_the_legacy_lockout() {
        assert_eq!(SESSION_RFORK_FLAGS, RFNAMEG | RFENVG | RFNOTEG | RFNOLEGACY);
        assert_ne!(SESSION_RFORK_FLAGS & RFNOLEGACY, 0);
        assert_eq!(RFNOLEGACY, 0x4_0000, "the kernel's RFNOLEGACY bit");
    }
}
