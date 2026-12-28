let
  baseCaps = [ "native-minimega" "native-cc" "kvm" ];
  allArchitectures = [ "aarch64" "x86_64" ];
  cleanupPolicy = {
    strategy = "owned-namespace";
    globalClearAllowed = false;
    removeOwnedDisks = true;
  };
  repeatPolicy2x = {
    requiredAttempts = 2;
    freshAttemptNamespace = true;
  };
in
{
  schemaVersion = "minimega.registry.v1";
  nativeCcCommit = "3284a63ba8f1486c46a88be06f8abb3fc7d15d53";
  canonicalNodes = [
    "da01"
    "fossil01"
    "venti01"
    "venti02"
    "venti03"
    "cpu01"
    "cpu02"
    "cpu03"
    "cpu04"
    "cpu05"
    "cpu06"
    "term01"
    "term02"
  ];
  compatibility12Profile = [
    "da01"
    "fossil01"
    "venti01"
    "venti02"
    "venti03"
    "cpu01"
    "cpu02"
    "cpu03"
    "cpu04"
    "cpu05"
    "cpu06"
    "term01"
  ];

  contracts = {
    result = "gates/minimega/schema/result.schema.json";
    runnerCli = "gates/minimega/schema/runner-cli.schema.json";
    renderedPlan = "gates/minimega/schema/rendered-plan.schema.json";
    registry = "gates/minimega/schema/registry.schema.json";
  };

  topologyProfiles = {
    single = "Single-node native minimega gate.";
    "mesh-13" = "Canonical 13-node superset; launch only requiredNodes.";
    "mesh-12" = "Compatibility profile: canonical 13 nodes without term02.";
    "relay-4" = "Four-node A-B-C-D discovery relay chain.";
  };

  capabilityVocabulary = {
    "native-minimega" = "Pinned minimega binary and host tooling available on a matching native architecture venue.";
    "native-cc" = "Guest r9-cc implements native minimega RON/gob vm cc interoperability.";
    "kvm" = "Native KVM acceleration is available for the target architecture.";
    "packet-capture" = "Venue permits isolated per-run packet capture for verification evidence.";
    "venus" = "Venus-capable VirtIO-GPU display/compute device and guest support are available.";
    "nested-r9sl" = "Nested r9SL microVM support is available, including /dev/vm/clone where required.";
    "display-input" = "Display and guest-driven input forwarding venue is available for GPUI experiments.";
    "gpu-venue" = "Venue provides GPU/Venus resources required by migration C5 and C6.";
    "inference-venue" = "Venue is sized for two-node inference execution, synthetic model staging, and activation streaming.";
    "fleet-venue" = "Explicitly sized multi-node fleet venue is available for join/rollback and telemetry evidence.";
    "network-fault" = "Venue supports per-run link delay, jitter, capture, tamper, or route fault injection without affecting other namespaces.";
  };

  imageRoles = {
    "minimega-control" = {
      capabilities = [ "dev_vport" "r9-cc" "writable-/tmp" "ccAgent:always" ];
      services = [ "ccAgent" ];
      packages = [ "r9-cc" "shell-tools" ];
      description = "Minimal native-cc protocol interoperability guest for the control gate.";
    };
    "minimega-da" = {
      capabilities = [ "dev_vport" "r9-cc" "writable-/tmp" "ccAgent:always" ];
      services = [ "ccAgent" "fleet-da" "domctl-policy" ];
      packages = [ "r9-cc" "nixcfg" "r9-rebuild" "domctl" ];
      description = "Domain authority node with declarative policy and fleet bootstrap tooling.";
    };
    "minimega-fossil" = {
      capabilities = [ "dev_vport" "r9-cc" "writable-/tmp" "ccAgent:always" ];
      services = [ "ccAgent" "fossil" "mesh-storage" ];
      packages = [ "r9-cc" "fossil" "mail-store" ];
      description = "Fossil storage and mail/chat backing node.";
    };
    "minimega-venti" = {
      capabilities = [ "dev_vport" "r9-cc" "writable-/tmp" "ccAgent:always" ];
      services = [ "ccAgent" "venti" ];
      packages = [ "r9-cc" "venti" ];
      description = "Venti content-addressed storage node.";
    };
    "minimega-cpu" = {
      capabilities = [ "dev_vport" "r9-cc" "writable-/tmp" "ccAgent:always" ];
      services = [ "ccAgent" "mesh-services" "cpusrv" "rio" ];
      packages = [ "r9-cc" "cpusrv" "rio" "rbac-cli" ];
      description = "General compute and mesh persona node.";
    };
    "minimega-gpu" = {
      capabilities = [ "dev_vport" "r9-cc" "writable-/tmp" "ccAgent:always" ];
      services = [ "ccAgent" "venus" "inference" "rio" ];
      packages = [ "r9-cc" "r9-gpui" "r9-infer" "rio" ];
      description = "GPU/Venus-capable compute node for migration GPU and inference scenarios.";
    };
    "minimega-term" = {
      capabilities = [ "dev_vport" "r9-cc" "writable-/tmp" "ccAgent:always" ];
      services = [ "ccAgent" "rio" "gpui" "display-input" ];
      packages = [ "r9-cc" "rio" "r9-gpui" "chat-rs" "acme" ];
      description = "Terminal/desktop host with GPUI, rio, r9SL, and input forwarding support.";
    };
  };

  experiments = [
    {
      id = "control.native-cc";
      appName = "control-native-cc";
      title = "Native minimega cc RON/gob protocol interoperability gate";
      suites = [ "control" ];
      sources = [
        { external = "minimega@3284a63ba8f1486c46a88be06f8abb3fc7d15d53"; path = "cmd/miniccc/dial.go"; }
        { external = "minimega@3284a63ba8f1486c46a88be06f8abb3fc7d15d53"; path = "internal/ron/message.go"; }
        { external = "minimega@3284a63ba8f1486c46a88be06f8abb3fc7d15d53"; path = "internal/ron/command.go"; }
        { external = "minimega@3284a63ba8f1486c46a88be06f8abb3fc7d15d53"; path = "internal/ron/file.go"; }
        { external = "minimega@3284a63ba8f1486c46a88be06f8abb3fc7d15d53"; path = "internal/ron/server.go"; }
        { path = "docs/minimega-experiments/README.md"; lines = "52-58"; }
        { path = "docs/minimega-experiments/EXPERIMENTS.md"; lines = "38"; }
        { path = "sys/src/libstd_r9/examples/r9-cc"; }
      ];
      assertions = [
        { id = "A1"; text = "Against actual pinned minimega, complete the native RON/gob handshake and readiness exchange over guest-initiated native cc (not private NDJSON/MMCC)."; }
        { id = "A2"; text = "Foreground and background exec preserves exit status, stdout, stderr, and command IDs; responses correlate to each request."; }
        { id = "A3"; text = "Kill/cancel terminates and reaps background work; reconnect resumes safely with response correlation preserved."; }
        { id = "A4"; text = "Binary and large chunked send/recv preserve bytes and executable modes end to end."; }
        { id = "A5"; text = "Run the full gate twice on both native targets (aarch64 and x86_64) with fresh attempts."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "serial/" "guest-results/" "runner.log" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" ];
      topology = "single";
      topologyProfiles = [ "single" ];
      images = [ "minimega-control" ];
      fixtures = [ ];
      dependencies = [ ];
      timeoutSec = 300;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "green"; blocker = null; };
      definition = "experiments/control/native-cc/experiment.nix";
    }

    {
      id = "perm.pair-share";
      appName = "perm-pair-share";
      title = "Pair sharing permissions with explicit no-leak oracle";
      suites = [ "permissions.sharing" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "279-299"; }
        { path = "tools/perm-suites/tests/suite1_sharing.rs"; lines = "25-73"; }
      ];
      assertions = [
        { id = "A1"; text = "Larry reads and writes owner content while Curly reads but cannot write the pair_ab shared object."; }
        { id = "A2"; text = "Moe and Eve cannot traverse or read pair_ab."; }
        { id = "A3"; text = "No unauthorized metadata leak is observed."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu01" "cpu02" "cpu03" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/larry-curly-moe-eve" "policies/pair-ab" "sharing/pair-content" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "runnable"; blocker = null; };
      definition = "experiments/permissions/pair-share/experiment.nix";
    }
    {
      id = "perm.team-explicit-deny";
      appName = "perm-team-explicit-deny";
      title = "Team write with explicit principal deny";
      suites = [ "permissions.sharing" ];
      sources = [
        { path = "tools/perm-suites/tests/suite1_sharing.rs"; lines = "75-112"; }
      ];
      assertions = [
        { id = "A1"; text = "Larry and Moe write team objects."; }
        { id = "A2"; text = "Curly inherits read but an explicit principal deny overrides inherited write; the older symmetric Curly-write variant is not accepted."; }
        { id = "A3"; text = "Eve is excluded from team objects."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu01" "cpu02" "cpu03" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/larry-curly-moe-eve" "policies/team-explicit-deny" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/sharing/team-explicit-deny/experiment.nix";
    }
    {
      id = "perm.rbac-reload";
      appName = "perm-rbac-reload";
      title = "Signed RBAC policy reload on an open fid";
      suites = [ "permissions.sharing" ];
      sources = [
        { path = "tools/perm-suites/tests/suite1_sharing.rs"; lines = "122-160"; }
      ];
      assertions = [
        { id = "A1"; text = "Signed policy sequences increase monotonically."; }
        { id = "A2"; text = "An already-open fid fails after demotion and works after promotion without reconnect."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "policies/rbac-reload" "personas/larry-curly" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/sharing/rbac-reload/experiment.nix";
    }
    {
      id = "perm.group-leadership-rbac";
      appName = "perm-group-leadership-rbac";
      title = "Leader-only signed RBAC group and policy mutation";
      suites = [ "permissions.sharing" ];
      sources = [
        { path = ".planning/r9-permissions-and-test-plan.md"; lines = "262-270"; }
      ];
      assertions = [
        { id = "A1"; text = "A leader performs signed RBAC group and policy mutation successfully."; }
        { id = "A2"; text = "A non-leader receives Eperm."; }
        { id = "A3"; text = "No dependency on legacy /adm/users or the literal not group leader error string is accepted."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/leader-nonleader" "policies/rbac-leadership" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/sharing/group-leadership-rbac/experiment.nix";
    }
    {
      id = "perm.dynamic-group-pair-lm";
      appName = "perm-dynamic-group-pair-lm";
      title = "Dynamic Larry and Moe group with pair_lm 0x0040";
      suites = [ "permissions.sharing" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "301-313"; }
        { path = "docs/minimega-experiments/EXPERIMENTS.md"; lines = "52"; }
      ];
      assertions = [
        { id = "A1"; text = "DA provisions replacement Larry and Moe certificates for new pair_lm = 0x0040 and revokes the old serials."; }
        { id = "A2"; text = "Moe is granted access through pair_lm without requiring Curly or a Fossil restart."; }
        { id = "A3"; text = "pair_ab remains 0x0004 and the dynamic group allocation does not collide."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu01" "cpu02" "cpu03" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/larry-curly-moe" "policies/dynamic-pair-lm" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/sharing/dynamic-group-pair-lm/experiment.nix";
    }

    {
      id = "perm.lease-cohort-revoke";
      appName = "perm-lease-cohort-revoke";
      title = "Lease cohort revocation and coherent dirty flush";
      suites = [ "permissions.leases" ];
      sources = [
        { path = "tools/perm-suites/tests/suite2_leases.rs"; lines = "16-100"; }
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "319-336"; }
      ];
      assertions = [
        { id = "A1"; text = "Three readers form an inline ClientSet and repeat reads avoid the wire."; }
        { id = "A2"; text = "The writer is excluded from revoke targets and acknowledgements grant the writer."; }
        { id = "A3"; text = "Dirty state flushes and the next read is coherent."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu01" "cpu02" "cpu03" "cpu04" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/larry-curly-moe-bob" "leases/client-set" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/leases/lease-cohort-revoke/experiment.nix";
    }
    {
      id = "perm.lease-pooled-fence";
      appName = "perm-lease-pooled-fence";
      title = "Pooled transport fencing of a silent lease holder";
      suites = [ "permissions.leases" ];
      sources = [
        { path = "tools/perm-suites/tests/suite2_leases.rs"; lines = "102-152"; }
      ];
      assertions = [
        { id = "A1"; text = "After 5 seconds only silent Eve is fenced and generation advances."; }
        { id = "A2"; text = "Bob remains healthy on the pooled transport."; }
        { id = "A3"; text = "The writer unblocks after fencing."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu01" "cpu04" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/larry-bob-eve" "leases/pooled-transport" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/leases/lease-pooled-fence/experiment.nix";
    }
    {
      id = "perm.lease-capability-validation";
      appName = "perm-lease-capability-validation";
      title = "Lease capability generation and client validation";
      suites = [ "permissions.leases" ];
      sources = [
        { path = "tools/perm-suites/tests/suite2_leases.rs"; lines = "154-184"; }
      ];
      assertions = [
        { id = "A1"; text = "Old-generation and wrong-client capabilities fail as stale or forged."; }
        { id = "A2"; text = "The current writer capability succeeds."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "leases/capability-vectors" "personas/larry-curly" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/leases/lease-capability-validation/experiment.nix";
    }
    {
      id = "perm.wire-anti-splicing-replay";
      appName = "perm-wire-anti-splicing-replay";
      title = "Wire replay rejection and keyed BLAKE3 AAD anti-splicing";
      suites = [ "permissions.leases" ];
      sources = [
        { path = ".planning/r9-permissions-and-test-plan.md"; lines = "296-304"; }
      ];
      assertions = [
        { id = "A1"; text = "Stale-sequence replay is dropped at the wire boundary."; }
        { id = "A2"; text = "Cross-channel payload and FID splicing is rejected by keyed BLAKE3 AAD verification."; }
        { id = "A3"; text = "This wire attack is exercised separately from lease-capability validation."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "network-fault" ];
      requiredNodes = [ "fossil01" "cpu01" "cpu02" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "wire/replay-splice-vectors" "personas/larry-curly-eve" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/leases/wire-anti-splicing-replay/experiment.nix";
    }

    {
      id = "perm.federation-registered";
      appName = "perm-federation-registered";
      title = "Registered federation partner mapping and scope access";
      suites = [ "permissions.federation" ];
      sources = [
        { path = "tools/perm-suites/tests/suite3_federation.rs"; lines = "12-69"; }
      ];
      assertions = [
        { id = "A1"; text = "Registered partner Alice maps to a high, non-anonymous federated UID."; }
        { id = "A2"; text = "Alice accesses only public and explicitly authorized federated scopes."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu06" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/alice" "federation/registered-partner" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/federation/federation-registered/experiment.nix";
    }
    {
      id = "perm.federation-unregistered";
      appName = "perm-federation-unregistered";
      title = "Unregistered federation identity attenuation";
      suites = [ "permissions.federation" ];
      sources = [
        { path = "tools/perm-suites/tests/suite3_federation.rs"; lines = "71-117"; }
        { path = ".planning/r9-permissions-and-test-plan.md"; lines = "324-332"; }
      ];
      assertions = [
        { id = "A1"; text = "A valid but actually unregistered fixture partner identity maps to local UID 9999."; }
        { id = "A2"; text = "The unregistered partner has public-only access."; }
        { id = "A3"; text = "Anonymous is further attenuated and lacks stateful and lease privileges."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu06" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/unregistered-fixture" "federation/unregistered-identity" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/federation/federation-unregistered/experiment.nix";
    }
    {
      id = "perm.federation-revocation";
      appName = "perm-federation-revocation";
      title = "FROST-signed partner CRL rejection at ingress and active capability";
      suites = [ "permissions.federation" ];
      sources = [
        { path = "tools/perm-suites/tests/suite3_federation.rs"; lines = "119-147"; }
      ];
      assertions = [
        { id = "A1"; text = "A FROST-signed partner CRL rejects the revoked leaf at ingress."; }
        { id = "A2"; text = "The revoked leaf is also rejected on an already-active capability."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu06" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "federation/partner-crl" "personas/alice" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/federation/federation-revocation/experiment.nix";
    }
    {
      id = "perm.domain-reject";
      appName = "perm-domain-reject";
      title = "Cross-domain certificate rejection with DomainMismatch";
      suites = [ "permissions.federation" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "351-358"; }
      ];
      assertions = [
        { id = "A1"; text = "An archive.r9 certificate presented to lab.r9 aborts with DomainMismatch."; }
        { id = "A2"; text = "The rejected handshake derives no session keys."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu06" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "certs/archive-r9-certificate" "domains/lab-r9" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/federation/domain-reject/experiment.nix";
    }
    {
      id = "perm.domain-dual-mount";
      appName = "perm-domain-dual-mount";
      title = "Simultaneous lab.r9 and archive.r9 mounts with isolated credentials";
      suites = [ "permissions.federation" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "360-367"; }
      ];
      assertions = [
        { id = "A1"; text = "Larry maintains simultaneous lab.r9 and archive.r9 mounts over explicitly provisioned routes."; }
        { id = "A2"; text = "Each mount uses independent factotum credentials and distinct session secrets with no key crosstalk."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/larry" "domains/lab-r9-archive-r9" "routes/dual-mount" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/federation/domain-dual-mount/experiment.nix";
    }

    {
      id = "perm.mmu-rfnolegacy";
      appName = "perm-mmu-rfnolegacy";
      title = "Hardware MMU isolation and RFNOLEGACY enforcement";
      suites = [ "permissions.isolation" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "373-382"; }
      ];
      assertions = [
        { id = "A1"; text = "Hardware MMU isolates process address spaces."; }
        { id = "A2"; text = "RFNOLEGACY survives fork/exec and rejects untrusted legacy bind/mount/open/walk/inherit operations."; }
        { id = "A3"; text = "Bounce frames are scrubbed."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "isolation/rfno-legacy-probe" "isolation/bounce-frame-pattern" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/isolation/mmu-rfnolegacy/experiment.nix";
    }
    {
      id = "perm.bulkpage-pager";
      appName = "perm-bulkpage-pager";
      title = "BulkPage authenticated pager decryption and register scrubbing";
      suites = [ "permissions.isolation" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "384-393"; }
      ];
      assertions = [
        { id = "A1"; text = "Ciphertext DMA is authenticated before decryption."; }
        { id = "A2"; text = "Decryption occurs once on fault at counter 1 + 64*page_idx and uses the required cache and non-temporal writes."; }
        { id = "A3"; text = "SIMD registers are scrubbed after pager processing."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "isolation/bulkpage-vectors" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/isolation/bulkpage-pager/experiment.nix";
    }

    {
      id = "perm.mail-fossil-acl";
      appName = "perm-mail-fossil-acl";
      title = "Fossil mailbox ACL access for Curly";
      suites = [ "permissions.messaging" ];
      sources = [
        { path = "tools/perm-suites/tests/suite5_mail_chat.rs"; lines = "16-36"; }
      ];
      assertions = [
        { id = "A1"; text = "Curly reads her Fossil mailbox."; }
        { id = "A2"; text = "Moe and anonymous are denied access to Curly's Fossil mailbox."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu02" "cpu03" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/curly-moe" "mail/fossil-mailbox" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/messaging/mail-fossil-acl/experiment.nix";
    }
    {
      id = "perm.mail-upas-acl";
      appName = "perm-mail-upas-acl";
      title = "Upas mailbox ACL fail-closed walks";
      suites = [ "permissions.messaging" ];
      sources = [
        { path = "tools/perm-suites/tests/suite5_mail_chat.rs"; lines = "38-57"; }
      ];
      assertions = [
        { id = "A1"; text = "Curly reads native upas content."; }
        { id = "A2"; text = "Moe, Eve, and anonymous mailbox walks fail closed."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu02" "cpu03" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/curly-moe-eve" "mail/upas-mailbox" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/messaging/mail-upas-acl/experiment.nix";
    }
    {
      id = "perm.mail-live-reload";
      appName = "perm-mail-live-reload";
      title = "Open upas body fid demotion and promotion without reconnect";
      suites = [ "permissions.messaging" ];
      sources = [
        { path = "tools/perm-suites/tests/suite5_mail_chat.rs"; lines = "59-81"; }
      ];
      assertions = [
        { id = "A1"; text = "An open upas body fid is denied after demotion."; }
        { id = "A2"; text = "The same fid becomes readable after promotion without reconnect."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/curly" "mail/upas-live-reload-policy" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/messaging/mail-live-reload/experiment.nix";
    }
    {
      id = "perm.chat-private-room";
      appName = "perm-chat-private-room";
      title = "Private pair_ab chat room traversal control";
      suites = [ "permissions.messaging" ];
      sources = [
        { path = "tools/perm-suites/tests/suite5_mail_chat.rs"; lines = "83-112"; }
      ];
      assertions = [
        { id = "A1"; text = "Larry posts to and Curly reads from the private pair_ab room."; }
        { id = "A2"; text = "Eve and anonymous cannot traverse the private room."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu01" "cpu02" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/larry-curly-eve" "chat/private-pair-room" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/messaging/chat-private-room/experiment.nix";
    }
    {
      id = "perm.chat-public-live-demotion";
      appName = "perm-chat-public-live-demotion";
      title = "Public chat lobby with live demotion and restoration";
      suites = [ "permissions.messaging" ];
      sources = [
        { path = "tools/perm-suites/tests/suite5_mail_chat.rs"; lines = "114-156"; }
      ];
      assertions = [
        { id = "A1"; text = "Eve can use the public lobby."; }
        { id = "A2"; text = "Removing Curly immediately denies his already-open post fid; re-adding restores access."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu02" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/curly-eve" "chat/public-lobby-live-policy" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/messaging/chat-public-live-demotion/experiment.nix";
    }
    {
      id = "perm.chat-direct-privacy";
      appName = "perm-chat-direct-privacy";
      title = "Direct chat privacy and authenticated ciphertext tamper rejection";
      suites = [ "permissions.messaging" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "397-408"; }
      ];
      assertions = [
        { id = "A1"; text = "Larry to Curly direct mail/chat is hidden from Moe."; }
        { id = "A2"; text = "Eve captures only authenticated ciphertext and tampering fails."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "network-fault" ];
      requiredNodes = [ "fossil01" "cpu01" "cpu02" "cpu03" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/larry-curly-moe-eve" "chat/direct-message" "wire/tamper-vectors" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/messaging/chat-direct-privacy/experiment.nix";
    }
    {
      id = "perm.chat-dual-visibility";
      appName = "perm-chat-dual-visibility";
      title = "Dual-view visibility for CC stooges message";
      suites = [ "permissions.messaging" ];
      sources = [
        { path = ".planning/r9-permissions-and-test-plan.md"; lines = "367-372"; }
      ];
      assertions = [
        { id = "A1"; text = "Moe to Larry CC stooges appears in Larry's user and group views and in Curly's group view."; }
        { id = "A2"; text = "Neither Bob nor Eve sees the stooges message."; }
        { id = "A3"; text = "Visibility uses the explicit dual-view fixture/API rather than an inferred substitute."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "cpu01" "cpu02" "cpu03" "cpu04" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "personas/moe-larry-curly-bob-eve" "chat/dual-visibility-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/messaging/chat-dual-visibility/experiment.nix";
    }

    {
      id = "perm.authority-sub-issue";
      appName = "perm-authority-sub-issue";
      title = "Delegated certificate sub-issuance without root key";
      suites = [ "permissions.authority" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "414-424"; }
      ];
      assertions = [
        { id = "A1"; text = "Dan issues worker99 without possession of the root key."; }
        { id = "A2"; text = "Fossil validates the worker to Dan to root chain and grants only delegated identity and groups."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "authority/worker99-delegation" "personas/dan" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/authority/authority-sub-issue/experiment.nix";
    }
    {
      id = "perm.authority-non-escalation";
      appName = "perm-authority-non-escalation";
      title = "Counterfeit authority certificate non-escalation";
      suites = [ "permissions.authority" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "426-434"; }
      ];
      assertions = [
        { id = "A1"; text = "Moe's counterfeit certificate for Eve fails with MissingRequiredRole(AUTHORITY)."; }
        { id = "A2"; text = "The connection drops after rejection."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu03" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "authority/counterfeit-certificate" "personas/moe-eve" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/authority/authority-non-escalation/experiment.nix";
    }
    {
      id = "perm.authority-emergency-revoke";
      appName = "perm-authority-emergency-revoke";
      title = "Emergency authority revocation with O(1) subordinate denial";
      suites = [ "permissions.authority" ];
      sources = [
        { path = "docs/r9-mesh-permissions-and-test-plan.md"; lines = "436-447"; }
      ];
      assertions = [
        { id = "A1"; text = "Revoking Dan denies Dan and subordinate worker sessions in O(1)."; }
        { id = "A2"; text = "Storage is not restarted and unrelated transports are not torn down."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "fossil01" "cpu01" "cpu04" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-cpu" ];
      fixtures = [ "authority/emergency-revoke" "personas/dan-worker99-bob" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/permissions/authority/authority-emergency-revoke/experiment.nix";
    }

    {
      id = "disc.wire";
      appName = "disc-wire";
      title = "MeshBeaconV1 exact encoding and malformed-bit rejection";
      suites = [ "discovery" ];
      sources = [
        { path = "docs/r9-mesh-service-discovery.md"; lines = "106-129"; }
      ];
      assertions = [
        { id = "A1"; text = "MeshBeaconV1 encodes to exactly 208 bytes with the specified endianness, alignment, and padding."; }
        { id = "A2"; text = "The TBS signature covers exactly 144 bytes."; }
        { id = "A3"; text = "Malformed bit patterns are rejected."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/mesh-beacon-v1-vectors" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/discovery/wire/experiment.nix";
    }
    {
      id = "disc.relay-flood";
      appName = "disc-relay-flood";
      title = "Four-node discovery relay flood, hop limit, and duplicate suppression";
      suites = [ "discovery" ];
      sources = [
        { path = "docs/r9-mesh-service-discovery.md"; lines = "186-187"; }
      ];
      assertions = [
        { id = "A1"; text = "Four-node A-B-C-D relay honors the hop limit."; }
        { id = "A2"; text = "Duplicate beacons are suppressed and no forwarding loops form."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" "cpu03" "cpu04" ];
      topology = "relay-4";
      topologyProfiles = [ "relay-4" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/four-node-relay" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "runnable"; blocker = null; };
      definition = "experiments/discovery/relay-flood/experiment.nix";
    }
    {
      id = "disc.noise-ingress";
      appName = "disc-noise-ingress";
      title = "Discovery service Noise ingress, certificate validation, and grant derivation";
      suites = [ "discovery" ];
      sources = [
        { path = "docs/r9-mesh-service-discovery.md"; lines = "174-178"; }
      ];
      assertions = [
        { id = "A1"; text = "A discovered service completes 1-RTT Noise and validates the certificate."; }
        { id = "A2"; text = "The handshake mints a 48-byte grant and derives matching secrets."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/noise-ingress-service" ];
      dependencies = [ "control.native-cc" "disc.wire" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/discovery/noise-ingress/experiment.nix";
    }
    {
      id = "disc.group-acl";
      appName = "disc-group-acl";
      title = "Discovery group ACL Eperm rejection";
      suites = [ "discovery" ];
      sources = [
        { path = "docs/r9-mesh-service-discovery.md"; lines = "133-136"; }
      ];
      assertions = [
        { id = "A1"; text = "A caller lacking required group 0x0004 receives Eperm."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/group-acl-policy" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/discovery/group-acl/experiment.nix";
    }
    {
      id = "disc.staged-degrade";
      appName = "disc-staged-degrade";
      title = "Staged degradation after thirty seconds of silence";
      suites = [ "discovery" ];
      sources = [
        { path = "docs/r9-mesh-service-discovery.md"; lines = "192-199"; }
      ];
      assertions = [
        { id = "A1"; text = "Thirty seconds of silence marks the peer unhealthy and clears the replica bit."; }
        { id = "A2"; text = "The active channel remains open during degradation."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" "cpu03" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/replica-health-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "unhealthy-transition-silence"; unit = "s"; target = "30"; source = "docs/r9-mesh-service-discovery.md:192-199"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/discovery/staged-degrade/experiment.nix";
    }
    {
      id = "disc.alt-recovery";
      appName = "disc-alt-recovery";
      title = "Genuine secondary relay recovery without re-keying";
      suites = [ "discovery" ];
      sources = [
        { path = "docs/r9-mesh-service-discovery.md"; lines = "197-204"; }
      ];
      assertions = [
        { id = "A1"; text = "A genuine secondary relay restores healthy state and the replica bit without re-keying."; }
        { id = "A2"; text = "Merely unblocking the original port is insufficient to pass."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "network-fault" ];
      requiredNodes = [ "cpu01" "cpu02" "cpu03" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/secondary-relay" ];
      dependencies = [ "control.native-cc" "disc.staged-degrade" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/discovery/alt-recovery/experiment.nix";
    }
    {
      id = "disc.roaring-crl";
      appName = "disc-roaring-crl";
      title = "Mid-session roaring CRL revocation and discovery record pruning";
      suites = [ "discovery" ];
      sources = [
        { path = "docs/r9-mesh-service-discovery.md"; lines = "204"; }
      ];
      assertions = [
        { id = "A1"; text = "Mid-session revocation hot-reloads and rejects the active capability in O(1)."; }
        { id = "A2"; text = "Discovery records are pruned without a crash."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" "cpu03" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/revoked-roar" "discovery/active-capability" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/discovery/roaring-crl/experiment.nix";
    }
    {
      id = "disc.dead-reap";
      appName = "disc-dead-reap";
      title = "Dead peer reaping beyond 330 seconds with zeroized grants";
      suites = [ "discovery" ];
      sources = [
        { path = ".planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-PLAN.md"; lines = "87-100"; }
      ];
      assertions = [
        { id = "A1"; text = "Beyond 330 seconds, /srv and /n/dom entries are removed and grants are zeroized."; }
        { id = "A2"; text = "meshscale is used for practical execution without weakening the 330-second state transition."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" "cpu03" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/meshscale-dead-peer" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "dead-peer-reap-threshold"; unit = "s"; target = "> 330"; source = ".planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-PLAN.md:87-100"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/discovery/dead-reap/experiment.nix";
    }
    {
      id = "disc.roaming-rebind";
      appName = "disc-roaming-rebind";
      title = "Roaming endpoint change rebind and forged update rejection";
      suites = [ "discovery" ];
      sources = [
        { path = ".planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-13-PLAN.md"; lines = "92-100"; }
      ];
      assertions = [
        { id = "A1"; text = "A valid signed IP and link-generation change re-dials and rebinds the existing mount."; }
        { id = "A2"; text = "Forged endpoint updates fail while mounted reads continue."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "network-fault" ];
      requiredNodes = [ "cpu01" "cpu02" "cpu03" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "discovery/roaming-endpoint-change" "discovery/forged-endpoint-update" ];
      dependencies = [ "control.native-cc" "disc.wire" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/discovery/roaming-rebind/experiment.nix";
    }

    {
      id = "mig.c1-live-swap";
      appName = "mig-c1-live-swap";
      title = "C1 live swap migration with Fossil leases and Venti state preservation";
      suites = [ "migration.proc" ];
      sources = [
        { path = "docs/r9-m8-cluster-verification-plan.md"; lines = "789"; }
      ];
      assertions = [
        { id = "A1"; text = "Migrate Larry's multithreaded job with Fossil leases and Venti capability using live swap."; }
        { id = "A2"; text = "Preserve BLAKE3 state, zero third-party lease revokes, and zero Venti reopens."; }
        { id = "A3"; text = "Both cpu03 and venti01 PCAPs are verified."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" "pcaps/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "packet-capture" ];
      requiredNodes = [ "fossil01" "venti01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-venti" "minimega-cpu" ];
      fixtures = [ "migration/c1-live-job" "migration/c1-lease-capability" "migration/pcap-oracle" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "live-swap-freeze"; unit = "ms"; target = "<= 15"; source = "docs/r9-m8-cluster-verification-plan.md:789"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/migration/proc/c1-live-swap/experiment.nix";
    }
    {
      id = "mig.c2-negative-security";
      appName = "mig-c2-negative-security";
      title = "C2 negative migration target security both halves";
      suites = [ "migration.proc" ];
      sources = [
        { path = "docs/r9-m8-cluster-verification-plan.md"; lines = "790"; }
      ];
      assertions = [
        { id = "A1"; text = "Reject Eve's group-mismatch migration target."; }
        { id = "A2"; text = "Reject Alice's foreign-domain migration target."; }
        { id = "A3"; text = "The source remains untouched in both negative halves, which are automated together."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "venti01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-venti" "minimega-cpu" ];
      fixtures = [ "migration/c2-eve-group-mismatch" "migration/c2-alice-foreign-domain" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/migration/proc/c2-negative-security/experiment.nix";
    }
    {
      id = "mig.c3-crl-rollback";
      appName = "mig-c3-crl-rollback";
      title = "C3 paused CRL rollback with staged frame scrub and thaw";
      suites = [ "migration.proc" ];
      sources = [
        { path = "docs/r9-m8-cluster-verification-plan.md"; lines = "791"; }
      ];
      assertions = [
        { id = "A1"; text = "Pause immediately before live swap and revoke the worker."; }
        { id = "A2"; text = "Abort with the named CRL status, scrub all staged frames, avoid FID mutations, and thaw the source."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "venti01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-venti" "minimega-cpu" ];
      fixtures = [ "migration/c3-paused-rollback" "authority/revoked-roar" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/migration/proc/c3-crl-rollback/experiment.nix";
    }
    {
      id = "mig.c4-rekey-precopy";
      appName = "mig-c4-rekey-precopy";
      title = "C4 pre-copy rekeys, retiring ticket drain, and memory digest";
      suites = [ "migration.proc" ];
      sources = [
        { path = "docs/r9-m8-cluster-verification-plan.md"; lines = "792"; }
      ];
      assertions = [
        { id = "A1"; text = "Force two AEAD rekeys during pre-copy."; }
        { id = "A2"; text = "Drain retiring tickets before scrub, lazily fault remaining pages, and match the memory digest."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "venti01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-venti" "minimega-cpu" ];
      fixtures = [ "migration/c4-rekey-schedule" "migration/memory-digest-reference" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1200;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/migration/proc/c4-rekey-precopy/experiment.nix";
    }
    {
      id = "mig.c8-proactive-drain";
      appName = "mig-c8-proactive-drain";
      title = "C8 proactive drain of eligible tasks and local private noswap refusal";
      suites = [ "migration.proc" ];
      sources = [
        { path = "docs/r9-m8-cluster-verification-plan.md"; lines = "796"; }
      ];
      assertions = [
        { id = "A1"; text = "Drain eligible compute, inference, and r9SL tasks to healthy matching peers."; }
        { id = "A2"; text = "Refuse or skip local private+noswap factotum tasks."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "fossil01" "venti01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-venti" "minimega-cpu" ];
      fixtures = [ "migration/c8-drain-tasks" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1200;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/migration/proc/c8-proactive-drain/experiment.nix";
    }

    {
      id = "mig.c5-infer-stage";
      appName = "mig-c5-infer-stage";
      title = "C5 inference stage migration with Venus pipeline replay";
      suites = [ "migration.gpu" ];
      sources = [
        { path = "docs/r9-m8-cluster-verification-plan.md"; lines = "793"; }
      ];
      assertions = [
        { id = "A1"; text = "Migrate inference stage 1 mid-token while stage 2 remains remote and skip Venti weight copying."; }
        { id = "A2"; text = "Replay Venus pipelines and preserve monotonic fences."; }
        { id = "A3"; text = "Reference tokens match bit for bit."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "venus" "gpu-venue" ];
      requiredNodes = [ "cpu01" "cpu02" "venti01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-gpu" "minimega-venti" ];
      fixtures = [ "migration/c5-stage1-model" "migration/reference-tokens" "gpu/venus-pipeline-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/migration/gpu/c5-infer-stage/experiment.nix";
    }
    {
      id = "mig.c6-rio-roundtrip";
      appName = "mig-c6-rio-roundtrip";
      title = "C6 graphical rio roundtrip with remote AEAD demotion";
      suites = [ "migration.gpu" ];
      sources = [
        { path = "docs/r9-m8-cluster-verification-plan.md"; lines = "794"; }
      ];
      assertions = [
        { id = "A1"; text = "Migrate a graphical app term01 to cpu02 and back to term01."; }
        { id = "A2"; text = "Demote to remote AEAD damage and re-promote to local zero-copy VRAM while preserving input and display."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "venus" "gpu-venue" "display-input" ];
      requiredNodes = [ "term01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-term" "minimega-gpu" ];
      fixtures = [ "migration/c6-graphical-app" "gpu/venus-resources" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1200;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/migration/gpu/c6-rio-roundtrip/experiment.nix";
    }

    {
      id = "mig.c7-r9sl-wayland";
      appName = "mig-c7-r9sl-wayland";
      title = "C7 r9SL Wayland migration continuity with mandatory /dev/vm/clone";
      suites = [ "migration.vm" ];
      sources = [
        { path = "docs/r9-m8-cluster-verification-plan.md"; lines = "795"; }
      ];
      assertions = [
        { id = "A1"; text = "Migrate a running Linux microVM with Wayland and v9fs continuity."; }
        { id = "A2"; text = "Each dirty GPA is copied at most once and the monotonic clock is preserved."; }
        { id = "A3"; text = "RFNOLEGACY remains intact and a missing /dev/vm/clone is a named failure, never a skip."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "nested-r9sl" ];
      requiredNodes = [ "cpu01" "term01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" "minimega-term" ];
      fixtures = [ "vm/wayland-r9sl-microvm" "vm/dev-vm-clone-probe" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1200;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "r9sl-migration-pause"; unit = "ms"; target = "<= 25"; source = "docs/r9-m8-cluster-verification-plan.md:795"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/migration/vm/c7-r9sl-wayland/experiment.nix";
    }

    {
      id = "cpu.gen1-cutover-devdraw";
      appName = "cpu-gen1-cutover-devdraw";
      title = "cpusrv generation-1 cutover and devdraw read path";
      suites = [ "cpusrv" ];
      sources = [
        { path = "docs/cpusrv-r9cpu-daemon-design.md"; lines = "1288-1292"; }
      ];
      assertions = [
        { id = "A1"; text = "Prove transcript continuity and the compound handshake."; }
        { id = "A2"; text = "Prove local pipe short-circuit, terminal-cap injection, and devdraw walk/open/read."; }
        { id = "A3"; text = "Prove unpadded aligned storage read."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "term01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" "minimega-term" ];
      fixtures = [ "cpusrv/gen1-transcript" "cpusrv/term-cap-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/cpusrv/gen1-cutover-devdraw/experiment.nix";
    }
    {
      id = "cpu.group-admission";
      appName = "cpu-group-admission";
      title = "cpusrv group admission rejection before Phase 2 or rfork";
      suites = [ "cpusrv" ];
      sources = [
        { path = "docs/cpusrv-r9cpu-daemon-design.md"; lines = "1293-1294"; }
      ];
      assertions = [
        { id = "A1"; text = "Reject Moe before Phase 2 or rfork when the required CPU-service group is absent."; }
        { id = "A2"; text = "Reject Eve before Phase 2 or rfork when the required CPU-service group is absent."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu03" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "cpusrv/group-admission-policy" "personas/moe-eve" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/cpusrv/group-admission/experiment.nix";
    }
    {
      id = "cpu.ancestral-revocation";
      appName = "cpu-ancestral-revocation";
      title = "cpusrv ancestral revocation with child kill and lane-key teardown";
      suites = [ "cpusrv" ];
      sources = [
        { path = "docs/cpusrv-r9cpu-daemon-design.md"; lines = "1295-1296"; }
      ];
      assertions = [
        { id = "A1"; text = "Revoking Dan revokes Dan-signed worker99's live session."; }
        { id = "A2"; text = "Lane keys are zeroized and kill is posted to the child."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-cpu" ];
      fixtures = [ "cpusrv/worker99-session" "authority/dan-revocation" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/cpusrv/ancestral-revocation/experiment.nix";
    }

    {
      id = "rbac.cst-mutation";
      appName = "rbac-cst-mutation";
      title = "RBAC lossless CST mutation, signed round-trip, and stale rejection";
      suites = [ "domctl-rbac" ];
      sources = [
        { path = "sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs"; lines = "160-245"; }
      ];
      assertions = [
        { id = "A1"; text = "Lossless edits preserve comments and signed policy round-trips."; }
        { id = "A2"; text = "Guardrail and provider rules hold, affected epochs advance, and stale policy is rejected."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "rbac/cst-policy-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/domctl-rbac/cst-mutation/experiment.nix";
    }
    {
      id = "rbac.atomic-publish";
      appName = "rbac-atomic-publish";
      title = "RBAC atomic CLI publication sequences 1 then 2";
      suites = [ "domctl-rbac" ];
      sources = [
        { path = "sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs"; lines = "247-320"; }
      ];
      assertions = [
        { id = "A1"; text = "Two CLI publications preserve comments."; }
        { id = "A2"; text = "The publications produce verified policy sequences 1 then 2 atomically."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "rbac/atomic-publish-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/domctl-rbac/atomic-publish/experiment.nix";
    }
    {
      id = "rbac.dag-cycle";
      appName = "rbac-dag-cycle";
      title = "RBAC cyclic role hierarchy rejection";
      suites = [ "domctl-rbac" ];
      sources = [
        { path = "sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs"; lines = "322-333"; }
      ];
      assertions = [
        { id = "A1"; text = "Cyclic role includes fail with CyclicRoleHierarchy."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "rbac/cyclic-role-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/domctl-rbac/dag-cycle/experiment.nix";
    }
    {
      id = "rbac.stacked-inheritance";
      appName = "rbac-stacked-inheritance";
      title = "RBAC stacked inheritance, narrowing, guardrail deny, and replacement scope";
      suites = [ "domctl-rbac" ];
      sources = [
        { path = "sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs"; lines = "335-359"; }
      ];
      assertions = [
        { id = "A1"; text = "Inherited grants, child narrowing, guardrail deny, and replacement scope semantics evaluate correctly."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "rbac/stacked-inheritance-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/domctl-rbac/stacked-inheritance/experiment.nix";
    }
    {
      id = "rbac.precedence-provider-ceiling";
      appName = "rbac-precedence-provider-ceiling";
      title = "RBAC user allow deny precedence and provider ceiling";
      suites = [ "domctl-rbac" ];
      sources = [
        { path = "sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs"; lines = "361-404"; }
      ];
      assertions = [
        { id = "A1"; text = "User allow and deny precedence holds."; }
        { id = "A2"; text = "No direct allow escapes a federated provider ceiling."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "rbac/provider-ceiling-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/domctl-rbac/precedence-provider-ceiling/experiment.nix";
    }
    {
      id = "rbac.live-member-drop";
      appName = "rbac-live-member-drop";
      title = "RBAC live member drop fencing and lease revocation";
      suites = [ "domctl-rbac" ];
      sources = [
        { path = "sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs"; lines = "406-459"; }
      ];
      assertions = [
        { id = "A1"; text = "Member removal fences only affected open stateful handles."; }
        { id = "A2"; text = "It revokes only affected QTLEASED clients."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "rbac/live-member-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/domctl-rbac/live-member-drop/experiment.nix";
    }
    {
      id = "rbac.stateless-epoch";
      appName = "rbac-stateless-epoch";
      title = "RBAC stateless epoch subtree revocation";
      suites = [ "domctl-rbac" ];
      sources = [
        { path = "sys/src/libstd_r9/examples/domctl/tests/rbac_domctl_gates.rs"; lines = "461-503"; }
      ];
      assertions = [
        { id = "A1"; text = "A scope epoch bump revokes only the affected immutable subtree."; }
        { id = "A2"; text = "Unrelated scopes remain valid."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" ];
      fixtures = [ "rbac/stateless-epoch-fixture" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 600;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/domctl-rbac/stateless-epoch/experiment.nix";
    }

    {
      id = "roads.frost-user-service";
      appName = "roads-frost-user-service";
      title = "roadssrv FROST two-of-two user leaf and service record";
      suites = [ "roadssrv" ];
      sources = [
        { path = "docs/r9-roadssrv-daemon-design.md"; lines = "1496-1657"; }
      ];
      assertions = [
        { id = "A1"; text = "Two operators complete FROST 2-of-2 ceremonies for a standard-Ed25519 user leaf without AUTHORITY."; }
        { id = "A2"; text = "A verified 256-byte service record preserves its endpoint."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-cpu" ];
      fixtures = [ "roadssrv/frost-2of2-ceremony" "roadssrv/service-record" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/roadssrv/frost-user-service/experiment.nix";
    }
    {
      id = "roads.flat-leaf-cheater";
      appName = "roads-flat-leaf-cheater";
      title = "roadssrv flat leaf authority rejection and cheater identification";
      suites = [ "roadssrv" ];
      sources = [
        { path = "docs/r9-roadssrv-daemon-design.md"; lines = "1659-1755"; }
      ];
      assertions = [
        { id = "A1"; text = "Reject AUTHORITY on a roads leaf."; }
        { id = "A2"; text = "Accept a valid NODE leaf."; }
        { id = "A3"; text = "Identify operator 2 when it submits a reused or corrupt share."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "cpu01" "cpu02" "cpu03" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-cpu" ];
      fixtures = [ "roadssrv/flat-leaf-policy" "roadssrv/reused-share-vector" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/roadssrv/flat-leaf-cheater/experiment.nix";
    }
    {
      id = "roads.pop-pairwise-lifecycle";
      appName = "roads-pop-pairwise-lifecycle";
      title = "roadssrv pairwise ticket replay, Noise PoP, pending expiry, and UID revocation";
      suites = [ "roadssrv" ];
      sources = [
        { path = "docs/r9-roadssrv-daemon-design.md"; lines = "1757-1845"; }
      ];
      assertions = [
        { id = "A1"; text = "Reject ticket replay and require Noise PoP before pairwise issuance."; }
        { id = "A2"; text = "Expire only squatted pending serials."; }
        { id = "A3"; text = "Revoke master plus both pairwise serials for a UID."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps;
      requiredNodes = [ "da01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-cpu" ];
      fixtures = [ "roadssrv/pairwise-ticket-replay" "roadssrv/noise-pop" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/roadssrv/pop-pairwise-lifecycle/experiment.nix";
    }

    {
      id = "gpui.r9sl-venus-blit";
      appName = "gpui-r9sl-venus-blit";
      title = "GPUI zero-copy r9SL Venus compositing on term01";
      suites = [ "gpui" ];
      sources = [
        { path = "docs/r9-gpui-2-rio-plan.md"; lines = "2851-2865"; }
      ];
      assertions = [
        { id = "A1"; text = "On term01, composite weston-simple-egl directly from guest Venus resources with zero guest-RAM pixel copies and correct r9SL Wayland #G badge."; }
        { id = "A2"; text = "Record 60 FPS and less than 0.2 ms composite time as separate specification benchmarks, not blocking functional assertions."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "venus" "display-input" "nested-r9sl" ];
      requiredNodes = [ "term01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-term" ];
      fixtures = [ "gpui/weston-simple-egl-r9sl" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "composite-fps"; unit = "fps"; target = ">= 60"; source = "docs/r9-gpui-2-rio-plan.md:2851-2865"; blocking = false; }
        { metric = "composite-frame-time"; unit = "ms"; target = "< 0.2"; source = "docs/r9-gpui-2-rio-plan.md:2851-2865"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/gpui/r9sl-venus-blit/experiment.nix";
    }
    {
      id = "gpui.vdbar-remote-rio";
      appName = "gpui-vdbar-remote-rio";
      title = "vdbar remote rio discovery, Noise, RRF1 rendering, and clipboard";
      suites = [ "gpui" ];
      sources = [
        { path = "docs/r9-gpui-2b-vdbar-vdesk-plan.md"; lines = "1919"; }
      ];
      assertions = [
        { id = "A1"; text = "term01 discovers and mounts cpu02 rio, completes Noise, and renders RRF1 cleanly."; }
        { id = "A2"; text = "Acme cut and paste is forwarded across the remote session."; }
        { id = "A3"; text = "Background remote frames drop to 0 B/s."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "venus" "display-input" ];
      requiredNodes = [ "term01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-term" "minimega-cpu" ];
      fixtures = [ "gpui/vdbar-remote-rio-session" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/gpui/vdbar-remote-rio/experiment.nix";
    }
    {
      id = "gpui.vdbar-revocation";
      appName = "gpui-vdbar-revocation";
      title = "vdbar RFNOLEGACY rejection and live CRL revocation";
      suites = [ "gpui" ];
      sources = [
        { path = "docs/r9-gpui-2b-vdbar-vdesk-plan.md"; lines = "1920"; }
      ];
      assertions = [
        { id = "A1"; text = "Reject legacy mount under RFNOLEGACY."; }
        { id = "A2"; text = "After CRL push, Dan becomes remote-disc and rose-red without wedging local rio."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "venus" "display-input" ];
      requiredNodes = [ "da01" "term01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-term" "minimega-cpu" ];
      fixtures = [ "gpui/revoked-roar" "gpui/vdbar-remote-rio-session" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/gpui/vdbar-revocation/experiment.nix";
    }
    {
      id = "gpui.chat-privacy";
      appName = "gpui-chat-privacy";
      title = "GPUI chat Markdown privacy, ciphertext capture, and RFNOLEGACY containment";
      suites = [ "gpui" ];
      sources = [
        { path = "docs/r9-gpui-4-chat-r9sl-plan.md"; lines = "2210-2213"; }
      ];
      assertions = [
        { id = "A1"; text = "Larry on term01 sends Markdown and fenced code to the pair channel and Curly DM; Curly on cpu02 receives and renders formatted cards."; }
        { id = "A2"; text = "Moe on term02 receives Eperm and Eve on cpu05 sees only authenticated ciphertext."; }
        { id = "A3"; text = "/n/linux is blocked by RFNOLEGACY bit 18."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "venus" "display-input" ];
      requiredNodes = [ "term01" "term02" "cpu02" "cpu05" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-term" "minimega-cpu" ];
      fixtures = [ "gpui/chat-markdown-fixture" "chat/pair-ab-dm" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [ ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/gpui/chat-privacy/experiment.nix";
    }
    {
      id = "gpui.unified-desktop";
      appName = "gpui-unified-desktop";
      title = "GPUI unified desktop with Acme, chat, Wayland r9SL, and snarf continuity";
      suites = [ "gpui" ];
      sources = [
        { path = "docs/r9-gpui-4-chat-r9sl-plan.md"; lines = "2214-2217"; }
      ];
      assertions = [
        { id = "A1"; text = "Acme, chat, and Linux Wayland coexist on term01 with correct resize and configuration dimensions."; }
        { id = "A2"; text = "Acme to Linux to chat snarf round-trip preserves monotonic /dev/snarfversion with no echo loops."; }
        { id = "A3"; text = "FPS and blit targets are reported as benchmarks separate from functional assertions."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "venus" "display-input" "nested-r9sl" ];
      requiredNodes = [ "term01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-term" ];
      fixtures = [ "gpui/unified-desktop-scene" "gpui/weston-simple-egl-r9sl" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "unified-desktop-fps"; unit = "fps"; target = ">= 60"; source = "docs/r9-gpui-4-chat-r9sl-plan.md:2214-2217"; blocking = false; }
        { metric = "unified-desktop-blit-time"; unit = "ms"; target = "< 0.2"; source = "docs/r9-gpui-4-chat-r9sl-plan.md:2214-2217"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/gpui/unified-desktop/experiment.nix";
    }

    {
      id = "fleet.declarative-join-rollback";
      appName = "fleet-declarative-join-rollback";
      title = "Declarative fleet join and broken-route automatic rollback";
      suites = [ "fleet" ];
      sources = [
        { path = "docs/r9-nixcfg-rebuild-plan.md"; lines = "582-591"; }
        { path = "docs/r9-inst-cmd-design.md"; lines = "157-164"; }
      ];
      assertions = [
        { id = "A1"; text = "da01 installs Scenario 1A; selected peers join via Scenario 2 and single-use tokens."; }
        { id = "A2"; text = "A broken cpu02 route triggers lease wakeup and automatic rollback to the prior generation within the 15 s specification target."; }
        { id = "A3"; text = "Run against the declared 13-node profile and optionally the 12-node compatibility profile as separate attempts, not separate scenario IDs."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" "serial/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "fleet-venue" ];
      requiredNodes = [ "da01" "fossil01" "venti01" "venti02" "venti03" "cpu01" "cpu02" "cpu03" "cpu04" "cpu05" "cpu06" "term01" "term02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" "mesh-12" ];
      profiles = [ "mesh-13" "mesh-12" ];
      images = [ "minimega-da" "minimega-fossil" "minimega-venti" "minimega-cpu" "minimega-term" ];
      fixtures = [ "fleet/scenario-1a-install" "fleet/scenario-2-join" "fleet/r9join-tokens" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "rollback-latency"; unit = "s"; target = "<= 15"; source = "docs/r9-nixcfg-rebuild-plan.md:582-591"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/fleet/declarative-join-rollback/experiment.nix";
    }

    {
      id = "vm.cluster-windows";
      appName = "vm-cluster-windows";
      title = "Stationary multi-node r9SL windows with remote X11 and Wayland";
      suites = [ "vm" ];
      sources = [
        { path = "docs/r9-virtual-machines-and-linux-subsystem.md"; lines = "311-320"; }
      ];
      assertions = [
        { id = "A1"; text = "Multiple compute nodes run r9SL with remote X11 and Wayland applications."; }
        { id = "A2"; text = "Dynamic window creation under /dev/wsys succeeds."; }
        { id = "A3"; text = "Less than 16 ms frame time is reported as a specification benchmark separate from functional assertions."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "nested-r9sl" ];
      requiredNodes = [ "cpu01" "cpu02" "term01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" "minimega-term" ];
      fixtures = [ "vm/r9sl-wayland-clients" "vm/x11-remote-app" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 900;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "cluster-vm-frame-time"; unit = "ms"; target = "< 16"; source = "docs/r9-virtual-machines-and-linux-subsystem.md:311-320"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/vm/cluster-windows/experiment.nix";
    }

    {
      id = "infer.two-node-pipeline";
      appName = "infer-two-node-pipeline";
      title = "Two-node pipeline-parallel inference with AEAD activations and KV-cache scaling oracle";
      suites = [ "inference" ];
      sources = [
        { path = "docs/r9-distributed-llm-plan.md"; lines = "233-241"; }
      ];
      assertions = [
        { id = "A1"; text = "Split layers 0..15 and 16..31 plus LM head across two nodes."; }
        { id = "A2"; text = "Stream activations over AEAD and verify generation output bit for bit against the defined reference."; }
        { id = "A3"; text = "Measure KV-cache scaling against a measurable oracle that must be defined before the experiment becomes runnable."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "inference-venue" ];
      requiredNodes = [ "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-gpu" ];
      fixtures = [ "inference/synthetic-model" "inference/reference-generations" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1200;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "kv-cache-scaling"; unit = "ratio"; target = "measurable oracle required before runnable"; source = "docs/r9-distributed-llm-plan.md:233-241"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/inference/two-node-pipeline/experiment.nix";
    }

    {
      id = "telemetry.anti-congestion-quiescence";
      appName = "telemetry-anti-congestion-quiescence";
      title = "Telemetry anti-congestion probe backoff and meshviz quiescence";
      suites = [ "telemetry" ];
      sources = [
        { path = "docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md"; lines = "2381-2390"; }
      ];
      assertions = [
        { id = "A1"; text = "Under 40 ms jitter and BulkPage saturation, meshviz probe intervals back off and telemetry stays within budget."; }
        { id = "A2"; text = "Eve receives bounded denial and no retry storm."; }
        { id = "A3"; text = "Switching away from meshviz yields zero remote stats packets per second within 250 ms."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" "serial/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "fleet-venue" "network-fault" ];
      requiredNodes = [ "fossil01" "venti01" "cpu01" "cpu04" "cpu05" "term01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-fossil" "minimega-venti" "minimega-cpu" "minimega-term" ];
      fixtures = [ "telemetry/jitter-40ms" "telemetry/bulkpage-saturation" "telemetry/meshviz-scene" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "jitter-injection"; unit = "ms"; target = "40"; source = "docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md:2381-2390"; blocking = false; }
        { metric = "switch-away-quiescence"; unit = "ms"; target = "<= 250"; source = "docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md:2381-2390"; blocking = false; }
        { metric = "idle-telemetry-wire"; unit = "B/s"; target = "<= 1536"; source = "docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md:2381-2390"; blocking = false; }
        { metric = "telemetry-wire-overhead"; unit = "percent"; target = "<= 0.2"; source = "docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md:2381-2390"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/telemetry/anti-congestion-quiescence/experiment.nix";
    }
    {
      id = "telemetry.live-requota";
      appName = "telemetry-live-requota";
      title = "Live policy re-quota from 50M to 4M without reconnect";
      suites = [ "telemetry" ];
      sources = [
        { path = "docs/mesh-telemetry/Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md"; lines = "1134-1135"; }
      ];
      assertions = [
        { id = "A1"; text = "Move an active stream from 50M to a 4M provider ceiling through signed policy sequence 1 to 2."; }
        { id = "A2"; text = "Measured throughput converges to 4 MiB/s within +/-10% within 300 ms without reconnect."; }
        { id = "A3"; text = "Session and policy continuity are functional; timing and throughput tolerances remain separate benchmark criteria until venue-approved."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" "serial/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "fleet-venue" ];
      requiredNodes = [ "da01" "cpu01" "cpu02" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-da" "minimega-cpu" ];
      fixtures = [ "telemetry/active-stream" "policies/requota-50m-to-4m" "telemetry/r9ms-stats-vector" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "requota-convergence"; unit = "ms"; target = "<= 300"; source = "docs/mesh-telemetry/Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md:1134-1135"; blocking = false; }
        { metric = "requota-throughput"; unit = "MiB/s"; target = "4 +/-10%"; source = "docs/mesh-telemetry/Plan r9 RBAC Feedback-Driven Rate Limiting & Congestion Control Specification.md:1134-1135"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/telemetry/live-requota/experiment.nix";
    }
    {
      id = "telemetry.sustained-load";
      appName = "telemetry-sustained-load";
      title = "Telemetry sustained-load bounded pressure and percentile reporting";
      suites = [ "telemetry" ];
      sources = [
        { path = "docs/mesh-telemetry/VERIFICATION.md"; lines = "38"; }
        { path = "docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md"; lines = "2391-2402"; }
      ];
      assertions = [
        { id = "A1"; text = "Exercise bounded ring, cache, meter, slot, atlas, and collector pressure plus malformed floods and recovery."; }
        { id = "A2"; text = "Keep memory and queues bounded, report network overhead, and report p50/p95/p99 timings."; }
        { id = "A3"; text = "Include companion full-scene, lifecycle, and backend assertions without creating separate fleet IDs."; }
      ];
      requiredArtifacts = [ "result.json" "cc-responses/" "guest-results/" "serial/" ];
      architectures = allArchitectures;
      capabilities = baseCaps ++ [ "fleet-venue" ];
      requiredNodes = [ "cpu01" "cpu02" "term01" ];
      topology = "mesh-13";
      topologyProfiles = [ "mesh-13" ];
      images = [ "minimega-cpu" "minimega-term" ];
      fixtures = [ "telemetry/sustained-load-profiles" "telemetry/malformed-flood-vectors" "telemetry/meshviz-scene" ];
      dependencies = [ "control.native-cc" ];
      timeoutSec = 1800;
      cleanup = cleanupPolicy;
      repeatPolicy = repeatPolicy2x;
      benchmarks = [
        { metric = "sustained-load-latency-percentiles"; unit = "ms"; target = "report bounded p50/p95/p99"; source = "docs/mesh-telemetry/Plan r9 Lock-Free Mesh Connection Telemetry & GPUI Visualizer Plan.md:2391-2402"; blocking = false; }
        { metric = "sustained-load-network-overhead"; unit = "percent"; target = "bounded and reported p50/p95/p99"; source = "docs/mesh-telemetry/VERIFICATION.md:38"; blocking = false; }
      ];
      implementation = { status = "defined"; blocker = null; };
      definition = "experiments/telemetry/sustained-load/experiment.nix";
    }
  ];
}
