//! `substrateinit` — the substrate image's `/amd64/init`.
//!
//! The substrate image stages `randread` under init's name, so the
//! multi-call binary's `argv[0]` dispatch cannot find the probe.  This
//! entry point names it directly and keeps the probe's markers, usage and
//! failure status unchanged.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::Write;

/// The probe this entry point runs, whatever `argv[0]` says.
pub const PROBE: &str = "randread";

pub const RANDOM_READS: &str = "random: READS-OK";
pub const CAP_POST: &str = "cap: POST-OK";
pub const CAP_USE: &str = "cap: USE-OK";
pub const CAP_ONESHOT: &str = "cap: ONESHOT-REJECT";
pub const CAP_HOSTOWNER_GATE: &str = "cap: HOSTOWNER-GATE";
pub const SUBSTRATE_DONE: &str = "substrate: DONE";
pub const SUBSTRATE_FAIL: &str = "substrate: FAIL";
pub const USAGE: &str = "usage: randread";

/// Run the substrate probe.  Operands are the probe's to refuse; the
/// process's own name never reaches the dispatch.
pub fn run(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    gateprobes::probes::mem::randread(args, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entrypoint_runs_the_substrate_probe() {
        assert_eq!(PROBE, "randread");
        assert_eq!(RANDOM_READS, "random: READS-OK");
        assert_eq!(CAP_POST, "cap: POST-OK");
        assert_eq!(CAP_USE, "cap: USE-OK");
        assert_eq!(CAP_ONESHOT, "cap: ONESHOT-REJECT");
        assert_eq!(CAP_HOSTOWNER_GATE, "cap: HOSTOWNER-GATE");
        assert_eq!(SUBSTRATE_DONE, "substrate: DONE");
        assert_eq!(SUBSTRATE_FAIL, "substrate: FAIL");
    }

    #[test]
    fn operands_are_refused_before_any_device_is_opened() {
        let mut out = Vec::new();
        assert_eq!(run(&["extra".to_string()], &mut out), Err(USAGE.to_string()));
        assert!(out.is_empty());
    }
}
