{
  schemaVersion = "minimega.suites.v1";
  suiteOrder = [
    "control"
    "permissions.sharing"
    "permissions.leases"
    "permissions.federation"
    "permissions.isolation"
    "permissions.messaging"
    "permissions.authority"
    "permissions"
    "discovery"
    "migration.proc"
    "migration.gpu"
    "migration.vm"
    "migration"
    "cpusrv"
    "domctl-rbac"
    "roadssrv"
    "gpui"
    "fleet"
    "vm"
    "inference"
    "telemetry"
    "all"
  ];
  suites = {
    control = {
      appName = "suite-control";
      umbrella = false;
      description = "Prerequisite native minimega cc infrastructure gate; not counted among the 67 accepted source experiments.";
      members = [
        "control.native-cc"
      ];
    };
    "permissions.sharing" = {
      appName = "suite-permissions-sharing";
      umbrella = false;
      description = "Permission sharing scenarios for pair, team, RBAC reload, leadership, and dynamic group behavior.";
      members = [
        "perm.pair-share"
        "perm.team-explicit-deny"
        "perm.rbac-reload"
        "perm.group-leadership-rbac"
        "perm.dynamic-group-pair-lm"
      ];
    };
    "permissions.leases" = {
      appName = "suite-permissions-leases";
      umbrella = false;
      description = "Lease cohort revocation, pooled fencing, capability validation, and wire replay/splice defenses.";
      members = [
        "perm.lease-cohort-revoke"
        "perm.lease-pooled-fence"
        "perm.lease-capability-validation"
        "perm.wire-anti-splicing-replay"
      ];
    };
    "permissions.federation" = {
      appName = "suite-permissions-federation";
      umbrella = false;
      description = "Federation identity mapping, revocation, domain rejection, and dual-mount isolation scenarios.";
      members = [
        "perm.federation-registered"
        "perm.federation-unregistered"
        "perm.federation-revocation"
        "perm.domain-reject"
        "perm.domain-dual-mount"
      ];
    };
    "permissions.isolation" = {
      appName = "suite-permissions-isolation";
      umbrella = false;
      description = "Revised Phase 6 hardware MMU, RFNOLEGACY, and BulkPage pager isolation scenarios.";
      members = [
        "perm.mmu-rfnolegacy"
        "perm.bulkpage-pager"
      ];
    };
    "permissions.messaging" = {
      appName = "suite-permissions-messaging";
      umbrella = false;
      description = "Mail and chat ACL, live reload, direct privacy, and dual-visibility scenarios.";
      members = [
        "perm.mail-fossil-acl"
        "perm.mail-upas-acl"
        "perm.mail-live-reload"
        "perm.chat-private-room"
        "perm.chat-public-live-demotion"
        "perm.chat-direct-privacy"
        "perm.chat-dual-visibility"
      ];
    };
    "permissions.authority" = {
      appName = "suite-permissions-authority";
      umbrella = false;
      description = "Delegated authority sub-issuance, non-escalation, and emergency revocation scenarios.";
      members = [
        "perm.authority-sub-issue"
        "perm.authority-non-escalation"
        "perm.authority-emergency-revoke"
      ];
    };
    permissions = {
      appName = "suite-permissions";
      umbrella = true;
      description = "Union of the six permissions.* leaf suites (26 accepted experiments).";
      members = [
        "perm.pair-share"
        "perm.team-explicit-deny"
        "perm.rbac-reload"
        "perm.group-leadership-rbac"
        "perm.dynamic-group-pair-lm"
        "perm.lease-cohort-revoke"
        "perm.lease-pooled-fence"
        "perm.lease-capability-validation"
        "perm.wire-anti-splicing-replay"
        "perm.federation-registered"
        "perm.federation-unregistered"
        "perm.federation-revocation"
        "perm.domain-reject"
        "perm.domain-dual-mount"
        "perm.mmu-rfnolegacy"
        "perm.bulkpage-pager"
        "perm.mail-fossil-acl"
        "perm.mail-upas-acl"
        "perm.mail-live-reload"
        "perm.chat-private-room"
        "perm.chat-public-live-demotion"
        "perm.chat-direct-privacy"
        "perm.chat-dual-visibility"
        "perm.authority-sub-issue"
        "perm.authority-non-escalation"
        "perm.authority-emergency-revoke"
      ];
    };
    discovery = {
      appName = "suite-discovery";
      umbrella = false;
      description = "Core mesh discovery wire, relay, ingress, ACL, degradation, recovery, CRL, reap, and roaming scenarios.";
      members = [
        "disc.wire"
        "disc.relay-flood"
        "disc.noise-ingress"
        "disc.group-acl"
        "disc.staged-degrade"
        "disc.alt-recovery"
        "disc.roaring-crl"
        "disc.dead-reap"
        "disc.roaming-rebind"
      ];
    };
    "migration.proc" = {
      appName = "suite-migration-proc";
      umbrella = false;
      description = "Process migration scenarios C1, C2, C3, C4, and C8.";
      members = [
        "mig.c1-live-swap"
        "mig.c2-negative-security"
        "mig.c3-crl-rollback"
        "mig.c4-rekey-precopy"
        "mig.c8-proactive-drain"
      ];
    };
    "migration.gpu" = {
      appName = "suite-migration-gpu";
      umbrella = false;
      description = "Venus/GPU migration scenarios C5 and C6.";
      members = [
        "mig.c5-infer-stage"
        "mig.c6-rio-roundtrip"
      ];
    };
    "migration.vm" = {
      appName = "suite-migration-vm";
      umbrella = false;
      description = "r9SL VM migration scenario C7.";
      members = [
        "mig.c7-r9sl-wayland"
      ];
    };
    migration = {
      appName = "suite-migration";
      umbrella = true;
      description = "Union of migration.proc, migration.gpu, and migration.vm (8 accepted migration experiments).";
      members = [
        "mig.c1-live-swap"
        "mig.c2-negative-security"
        "mig.c3-crl-rollback"
        "mig.c4-rekey-precopy"
        "mig.c8-proactive-drain"
        "mig.c5-infer-stage"
        "mig.c6-rio-roundtrip"
        "mig.c7-r9sl-wayland"
      ];
    };
    cpusrv = {
      appName = "suite-cpusrv";
      umbrella = false;
      description = "CPU service cutover, group admission, and ancestral revocation scenarios.";
      members = [
        "cpu.gen1-cutover-devdraw"
        "cpu.group-admission"
        "cpu.ancestral-revocation"
      ];
    };
    "domctl-rbac" = {
      appName = "suite-domctl-rbac";
      umbrella = false;
      description = "Seven executable domctl RBAC gate scenarios.";
      members = [
        "rbac.cst-mutation"
        "rbac.atomic-publish"
        "rbac.dag-cycle"
        "rbac.stacked-inheritance"
        "rbac.precedence-provider-ceiling"
        "rbac.live-member-drop"
        "rbac.stateless-epoch"
      ];
    };
    roadssrv = {
      appName = "suite-roadssrv";
      umbrella = false;
      description = "Three compound roadssrv gate scenarios with internal assertions exposed.";
      members = [
        "roads.frost-user-service"
        "roads.flat-leaf-cheater"
        "roads.pop-pairwise-lifecycle"
      ];
    };
    gpui = {
      appName = "suite-gpui";
      umbrella = false;
      description = "Advanced GPUI Venus blit, remote vdbar, revocation, chat privacy, and unified desktop scenarios.";
      members = [
        "gpui.r9sl-venus-blit"
        "gpui.vdbar-remote-rio"
        "gpui.vdbar-revocation"
        "gpui.chat-privacy"
        "gpui.unified-desktop"
      ];
    };
    fleet = {
      appName = "suite-fleet";
      umbrella = false;
      description = "Declarative fleet join and broken-route rollback scenario over declared 13-node and optional 12-node profiles.";
      members = [
        "fleet.declarative-join-rollback"
      ];
    };
    vm = {
      appName = "suite-vm";
      umbrella = false;
      description = "Stationary multi-node r9SL window scenario.";
      members = [
        "vm.cluster-windows"
      ];
    };
    inference = {
      appName = "suite-inference";
      umbrella = false;
      description = "Baseline two-node pipeline-parallel inference and scaling scenario.";
      members = [
        "infer.two-node-pipeline"
      ];
    };
    telemetry = {
      appName = "suite-telemetry";
      umbrella = false;
      description = "Optional fleet telemetry evidence scenarios: anti-congestion quiescence, live re-quota, and sustained load.";
      members = [
        "telemetry.anti-congestion-quiescence"
        "telemetry.live-requota"
        "telemetry.sustained-load"
      ];
    };
    all = {
      appName = "suite-all";
      umbrella = true;
      description = "All 67 accepted functional experiments, excluding control.native-cc; control is a prerequisite suite that must pass first.";
      members = [
        "perm.pair-share"
        "perm.team-explicit-deny"
        "perm.rbac-reload"
        "perm.group-leadership-rbac"
        "perm.dynamic-group-pair-lm"
        "perm.lease-cohort-revoke"
        "perm.lease-pooled-fence"
        "perm.lease-capability-validation"
        "perm.wire-anti-splicing-replay"
        "perm.federation-registered"
        "perm.federation-unregistered"
        "perm.federation-revocation"
        "perm.domain-reject"
        "perm.domain-dual-mount"
        "perm.mmu-rfnolegacy"
        "perm.bulkpage-pager"
        "perm.mail-fossil-acl"
        "perm.mail-upas-acl"
        "perm.mail-live-reload"
        "perm.chat-private-room"
        "perm.chat-public-live-demotion"
        "perm.chat-direct-privacy"
        "perm.chat-dual-visibility"
        "perm.authority-sub-issue"
        "perm.authority-non-escalation"
        "perm.authority-emergency-revoke"
        "disc.wire"
        "disc.relay-flood"
        "disc.noise-ingress"
        "disc.group-acl"
        "disc.staged-degrade"
        "disc.alt-recovery"
        "disc.roaring-crl"
        "disc.dead-reap"
        "disc.roaming-rebind"
        "mig.c1-live-swap"
        "mig.c2-negative-security"
        "mig.c3-crl-rollback"
        "mig.c4-rekey-precopy"
        "mig.c8-proactive-drain"
        "mig.c5-infer-stage"
        "mig.c6-rio-roundtrip"
        "mig.c7-r9sl-wayland"
        "cpu.gen1-cutover-devdraw"
        "cpu.group-admission"
        "cpu.ancestral-revocation"
        "rbac.cst-mutation"
        "rbac.atomic-publish"
        "rbac.dag-cycle"
        "rbac.stacked-inheritance"
        "rbac.precedence-provider-ceiling"
        "rbac.live-member-drop"
        "rbac.stateless-epoch"
        "roads.frost-user-service"
        "roads.flat-leaf-cheater"
        "roads.pop-pairwise-lifecycle"
        "gpui.r9sl-venus-blit"
        "gpui.vdbar-remote-rio"
        "gpui.vdbar-revocation"
        "gpui.chat-privacy"
        "gpui.unified-desktop"
        "fleet.declarative-join-rollback"
        "vm.cluster-windows"
        "infer.two-node-pipeline"
        "telemetry.anti-congestion-quiescence"
        "telemetry.live-requota"
        "telemetry.sustained-load"
      ];
    };
  };
}
