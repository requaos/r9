//! `markerinit` — the marker image's `/amd64/init`.
//!
//! The marker image stages `smokesleep` under init's name, so the
//! multi-call binary's `argv[0]` dispatch cannot find the probe.  This
//! entry point names it directly and keeps the probe's markers, usage and
//! failure status unchanged.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::Write;

/// The probe this entry point runs, whatever `argv[0]` says.
pub const PROBE: &str = "smokesleep";

pub const GOT_NOTE: &str = "smokesleep: got note alarm";
pub const INTERRUPTED: &str = "smokesleep: interrupted";
pub const NOT_INTERRUPTED: &str = "smokesleep: NOT interrupted (r=0 seen=0): interrupted";
pub const USAGE: &str = "usage: smokesleep";
pub const BIND_FAIL: &str = "bind-fail";

pub fn bind_failed_line(error: &str) -> String {
    format!("markerinit: bind #p at /proc failed: {error}")
}

/// Run the marker probe.  Operands are the probe's to refuse; the
/// process's own name never reaches the dispatch.
pub fn run(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    // The probe posts its alarm through `/proc/<pid>/note`; the marker
    // namespace reaches devproc only once `#p` is bound.
    #[cfg(target_os = "r9")]
    if let Err(error) = bind_proc() {
        let _ = writeln!(out, "{}", bind_failed_line(&error.to_string()));
        return Err(BIND_FAIL.to_string());
    }
    // The q35 init's seed SP sits in the page the kernel excludes from
    // note delivery.  Keep this frame 16 KiB lower so the probe's alarm
    // note lands in a writable stack extent.
    #[cfg(target_os = "r9")]
    {
        let mut margin = [0u8; 16 * 1024];
        std::hint::black_box(&mut margin);
        let result = gateprobes::probes::smoke::smokesleep(args, out);
        std::hint::black_box(&mut margin);
        result
    }
    #[cfg(not(target_os = "r9"))]
    {
        gateprobes::probes::smoke::smokesleep(args, out)
    }
}

#[cfg(target_os = "r9")]
fn bind_proc() -> std::io::Result<()> {
    use std::os::r9::{MountFlags, bind};
    use std::path::Path;
    bind(Path::new("#p"), Path::new("/proc"), MountFlags::MREPL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entrypoint_runs_the_marker_probe() {
        let mut out = Vec::new();
        assert_eq!(run(&[], &mut out), Ok(()));
        assert_eq!(String::from_utf8(out).unwrap(), format!("{GOT_NOTE}\n{INTERRUPTED}\n"));
        assert_eq!(PROBE, "smokesleep");
        assert_eq!(BIND_FAIL, "bind-fail");
        assert_eq!(
            bind_failed_line("does not exist"),
            "markerinit: bind #p at /proc failed: does not exist"
        );
    }

    #[test]
    fn operands_are_refused_with_the_probes_usage() {
        let mut out = Vec::new();
        assert_eq!(run(&["extra".to_string()], &mut out), Err(USAGE.to_string()));
        assert!(out.is_empty());
    }
}
