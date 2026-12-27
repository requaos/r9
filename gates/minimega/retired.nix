[
  {
    id = "retired.symmetric-team-append";
    label = "Older symmetric Curly/Larry team append";
    disposition = "superseded";
    reason = "Superseded by the owner-approved explicit principal deny variant; the symmetric Curly-write variant is not executable.";
    supersededBy = "perm.team-explicit-deny";
  }
  {
    id = "retired.adm-users-group-leadership";
    label = "Legacy /adm/users group leadership and literal error string";
    disposition = "superseded";
    reason = "Superseded by signed RBAC leader-only mutation and non-leader Eperm without legacy /adm/users or literal error-string dependency.";
    supersededBy = "perm.group-leadership-rbac";
  }
  {
    id = "retired.dynamic-pair-lm-0004";
    label = "Dynamic pair_lm = 0x0004";
    disposition = "invalid-collision";
    reason = "Invalid collision with pair_ab = 0x0004; corrected to pair_lm = 0x0040.";
    supersededBy = "perm.dynamic-group-pair-lm";
  }
  {
    id = "retired.rfckey-sibling-memory";
    label = "RFCKEY sibling-memory cryptographic partitioning";
    disposition = "retired";
    reason = "Retired together with the software RAM encryption design.";
    supersededBy = null;
  }
  {
    id = "retired.pkey-wrpru";
    label = "PKEY/WRPKRU read-only-base enforcement";
    disposition = "retired";
    reason = "Retired together with the PKEY design.";
    supersededBy = null;
  }
  {
    id = "retired.r9mig-nine-node-topology";
    label = "Standalone nine-node r9mig topology";
    disposition = "superseded";
    reason = "Superseded by the unified mesh topology and registry topology profiles.";
    supersededBy = null;
  }
  {
    id = "retired.adr-gate-4a-4b-4c";
    label = "ADR Gate 4a/4b/4c";
    disposition = "alias";
    reason = "Aliases of M8-C1, M8-C5, and M8-C7; not additional experiments.";
    supersededBy = [ "mig.c1-live-swap" "mig.c5-infer-stage" "mig.c7-r9sl-wayland" ];
  }
  {
    id = "retired.nix4-gate-fleet-12vm";
    label = "NIX.4 and GATE_FLEET_12VM prose";
    disposition = "consolidated";
    reason = "Consolidated into one fleet.declarative-join-rollback scenario with explicit 13-node and optional 12-node topology profiles.";
    supersededBy = "fleet.declarative-join-rollback";
  }
  {
    id = "retired.gpui4-chat-vs-suite5-1";
    label = "GPUI.4 chat versus mesh Suite 5.1";
    disposition = "separated";
    reason = "Separate variants: gpui.chat-privacy adds GPUI Markdown and RFNOLEGACY containment while perm.chat-direct-privacy retains the base mesh/mail oracle.";
    supersededBy = [ "gpui.chat-privacy" "perm.chat-direct-privacy" ];
  }
  {
    id = "retired.m8-c5-vs-inference";
    label = "M8-C5 versus distributed inference";
    disposition = "separated";
    reason = "Separate scenarios: migration correctness for inference stage migration versus baseline two-node pipeline and scaling.";
    supersededBy = [ "mig.c5-infer-stage" "infer.two-node-pipeline" ];
  }
  {
    id = "retired.m8-c7-vs-vm-windows";
    label = "M8-C7 versus vm.cluster-windows";
    disposition = "separated";
    reason = "Separate scenarios: migration continuity versus stationary multi-node window creation.";
    supersededBy = [ "mig.c7-r9sl-wayland" "vm.cluster-windows" ];
  }
  {
    id = "retired.mesh-6-3-vs-cpusrv-revocation";
    label = "cpusrv ancestral revocation versus mesh 6.3";
    disposition = "separated";
    reason = "Separate scenarios: the cpusrv experiment additionally asserts child kill and lane-key teardown.";
    supersededBy = "cpu.ancestral-revocation";
  }
  {
    id = "retired.discovery-initial-registration";
    label = "Discovery initial registration";
    disposition = "setup-assertion";
    reason = "Required setup assertion for every multi-node discovery experiment, not an additional experiment ID.";
    supersededBy = null;
  }
  {
    id = "retired.telemetry-renderer-backend-bullets";
    label = "Telemetry renderer/backend bullets";
    disposition = "assertion-folded";
    reason = "Assertions inside telemetry.anti-congestion-quiescence and telemetry.sustained-load, not independent fleet scenarios.";
    supersededBy = [ "telemetry.anti-congestion-quiescence" "telemetry.sustained-load" ];
  }
]
