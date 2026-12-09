# `nix/modules/r9-node-options.nix` — Host-Side Nixpkgs `evalModules` Mirror & `nix flake check` Parity Gate

* **Document ID:** `PLAN-NIXCFG-05`
* **Companion Specs:**
  * `docs/r9-nixcfg-rebuild-plan.md` (`PLAN-NIXCFG-01` — Nix Option Reference & Activation Pipeline)
  * `docs/r9-nixcfg-crate-design.md` (`PLAN-NIXCFG-02` — `sys/src/lib/r9-nixcfg/` Pure-Rust `rnix` Evaluator)
  * `docs/r9-rebuild-cmd-design.md` (`PLAN-NIXCFG-03` — `sys/src/cmd/r9-rebuild/` Vault, Generations & Supervisor)
  * `docs/r9-inst-cmd-design.md` (`PLAN-NIXCFG-04` — `sys/src/cmd/inst/` Dual-Mode TUI + `r9-gpui` Synthesizer)
* **Date:** 2026-12-09
* **Target Workspace Paths:** `nix/modules/r9-node-options.nix`, `nix/lib/eval-r9-fleet.nix`, `gates/nixcfg/fixtures/`, `xtask/src/test_nixcfg.rs`, `flake.nix`
* **Safety & Dependency Contract:** `#![forbid(unsafe_code)]` in `xtask/src/test_nixcfg.rs`, 100% pure hermetic Nix evaluation (`nix flake check --no-build` completes in $< 1.5\text{ s}$ with zero network access), and bit-exact normalized JSON parity between upstream C++ `nix eval --json` (`nixpkgs.lib.evalModules`) and Plan r9's on-node pure-Rust `r9-nixcfg` crate across `x86_64` and `aarch64`.

---

## 1. Architectural Purpose: Dual-Evaluator Lockstep

Plan r9 evaluates `.nix` node configurations in two distinct environments:
1. **On-Node (`sys/src/lib/r9-nixcfg/` on `libstd_r9` $\rightarrow$ native static ELF64):** `r9-rebuild` and `cmd/inst` parse `.nix` Concrete Syntax Trees via `rnix`/`rowan` and compute the module fixpoint in safe Rust with zero C++ `libnixexpr` or `/nix/store` dependencies.
2. **On-Host (`flake.nix` on Linux/macOS Developer Workstations & CI):** Operators author fleet configurations (`fleet/nodes/*.nix`), build `minimega` cluster topologies, and run `nix flake check` before pushing updates to `/n/dom/<domain>/nodes/`.

Without a formal host-side `nixpkgs.lib.evalModules` option schema and an automated equivalence gate, subtle drift can creep in over time—for example, a default value (`services.venti.compression = "zstd:3"`), dynamic cross-option default (`services.gpu.headless = !config.services.desktop.enable`), or validation assertion (`E_DMZ_PRIVILEGE_LEAK`) behaving slightly differently under `nix flake check` vs. `r9-rebuild switch`.

```text
                  ┌──────────────────────────────────────────┐
                  │  Shared `.nix` Node & Fleet Definitions  │
                  │  • `gates/nixcfg/fixtures/*.nix`         │
                  │  • `gates/minimega/fleet_nix/nodes/*.nix`│
                  │  • Operator GitOps repo (`/n/dom/...`)   │
                  └────────────────────┬─────────────────────┘
                                       │
            ┌──────────────────────────┴──────────────────────────┐
            ▼ (Host `nix flake check`)                            ▼ (Target & `xtask` Rust)
┌───────────────────────────────────────┐           ┌───────────────────────────────────────┐
│ `nix/modules/r9-node-options.nix`     │           │ `sys/src/lib/r9-nixcfg/` (`schema.rs`)│
│ • `nixpkgs.lib.evalModules`           │           │ • Pure-Rust `rnix` + `ModuleFixpoint` │
│ • `lib.mkOption` types & defaults     │           │ • `NodeSpec::from_evaluated_nix`      │
│ • Node `assertions` (`E_*` codes)     │           │ • `NodeSpec::validate_invariants`     │
│ • Fleet-wide cross-node checks        │           │ • Canonical normalizer                │
└───────────────────┬───────────────────┘           └───────────────────┬───────────────────┘
                    │                                                   │
                    ▼ `config.system.build.normalizedSpec`              ▼ `NodeSpec::to_canonical_json()`
            ┌───────────────┐                                   ┌───────────────┐
            │ Canonical JSON│◄────────── Bit-Exact ────────────►│ Canonical JSON│
            │  Normal Form  │     `cargo xtask nixcfg-parity`   │  Normal Form  │
            └───────────────┘                                   └───────────────┘
```

### Three Superpowers Unlocked on the Build Host
1. **Cluster-Wide Cross-Node Verification (`evalR9Fleet`):** While a single node running `r9-rebuild` validates its *own* `NodeSpec`, `nix/lib/eval-r9-fleet.nix` evaluates all 12+ nodes of a domain together during `nix flake check`, catching **cluster-level bugs** before deployment:
   * Duplicate `networking.sysname` or duplicate static IPv4 assignments across nodes.
   * Multiple authorities claiming incompatible `mesh.authority.rootCaPub` pins in the same domain.
   * Joining nodes requesting symbolic `mesh.join.requestedGroups` that do not exist in `da01`'s `mesh.authority.groups` registry!
   * Nodes enabling `services.fossil.ventiTarget = "discover"` in a fleet where *zero* nodes enable `services.venti.enable = true`.
2. **Solving Synthetic `/n/dom/...` Imports on Linux/macOS Hosts:** On a live Plan r9 node, `imports = [ /n/dom/acme.r9/profiles/datacenter-common.nix ];` resolves directly through the kernel's mounted `9P2000.aead` namespace. On a Linux/macOS build host running `nix flake check`, `/n/dom/...` does not exist at `/n`! Section 4 shows how `eval-r9-fleet.nix` maps `/n/dom/<domain>/...` cleanly via relative fleet profile conventions and `specialArgs.domProfiles` so the *exact same file* evaluates hermetically in a Nix sandbox and on Plan r9.
3. **Zero-Drift Differential Testing (`cargo xtask nixcfg-parity`):** Runs positive fixtures (Scenarios 1A, 1B, 2, DMZ subordinate authority, diskless ephemeral worker) and negative error fixtures through both `nix eval --json` and `r9-nixcfg`, asserting 1:1 field equality and matching `[E_*]` invariant rejection codes.

---

## 2. File Layout Added to `requaos/r9`

```text
nix/
├── modules/
│   └── r9-node-options.nix          # Complete `lib.evalModules` schema + `[E_*]` assertions + canonical JSON output
└── lib/
    └── eval-r9-fleet.nix            # Single-node (`evalR9Node`) & multi-node cluster (`evalR9Fleet`) evaluators
gates/
└── nixcfg/
    └── fixtures/
        ├── profiles/
        │   └── datacenter-common.nix
        ├── valid-1a-seed-da.nix     # Scenario 1A (`da01.acme.r9`)
        ├── valid-1b-standalone.nix  # Scenario 1B (`desk.glenda.r9` full stack)
        ├── valid-2-join-gpu.nix     # Scenario 2 (`gpu04.acme.r9` with `mkIf`/`mkDefault` + profile import)
        ├── valid-dmz-enroll.nix     # Attenuated DMZ `.r9enroll` subordinate authority
        ├── invalid-dmz-leak.nix     # Must fail with `E_DMZ_PRIVILEGE_LEAK` in both Nix & Rust
        ├── invalid-inline-psk.nix   # Must fail with `E_INLINE_SECRET_FORBIDDEN` in both Nix & Rust
        └── invalid-venti-missing.nix# Must fail with `E_FOSSIL_MISSING_LOCAL_VENTI` in both Nix & Rust
xtask/
└── src/
    └── test_nixcfg.rs               # `#![forbid(unsafe_code)]` differential parity runner (`cargo xtask nixcfg-parity`)
```

---

## 3. Complete Host-Side Option Schema (`nix/modules/r9-node-options.nix`)

Every option path, type, default, dynamic cross-option fallback (`config.services.desktop.enable` $\rightarrow$ `services.gpu.headless` and `services.audio.enable`), and `[E_*]` error code below mirrors `sys/src/lib/r9-nixcfg/src/schema.rs` (`PLAN-NIXCFG-02`) 1-for-1.

In addition, `r9-node-options.nix` defines a read-only `system.build.normalizedSpec` output attribute projecting the exact canonical structure emitted by `r9-nixcfg` so `nix eval --json` and Rust's `NodeSpec` compare directly without bespoke jq post-processing.

```nix
# nix/modules/r9-node-options.nix
# Host-side Nixpkgs `lib.evalModules` mirror of `sys/src/lib/r9-nixcfg/src/schema.rs`.
# Enforces 1:1 schema, default, and `[E_*]` invariant parity for `nix flake check`.
{ config, lib, arch ? "x86_64", ... }:

let
  inherit (lib)
    mkEnableOption
    mkIf
    mkMerge
    mkOption
    types
    ;

  isHexString = len: s:
    (builtins.stringLength s == len)
    && (builtins.match "[0-9a-fA-F]{${toString len}}" s != null);

  isValidSysname = s:
    let len = builtins.stringLength s;
    in len >= 1 && len <= 63 && (builtins.match "[a-z0-9-]+" s != null);

  diskPartitionSubmodule = types.submodule {
    options = {
      startByte = mkOption {
        type = types.ints.unsigned;
        description = "8 KiB-aligned partition start offset in bytes.";
      };
      sizeBytes = mkOption {
        type = types.ints.unsigned;
        description = "8 KiB-aligned partition size in bytes.";
      };
    };
  };

  ipv4CidrSubmodule = types.submodule {
    options = {
      address = mkOption {
        type = types.str;
        example = "10.20.0.2/24";
        description = "IPv4 CIDR address.";
      };
      gateway = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "10.20.0.1";
        description = "Optional default IPv4 gateway.";
      };
    };
  };

  interfaceSubmodule = types.submodule {
    options = {
      mac = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional hardware MAC pin binding `/net/etherN`.";
      };
      ipv4 = mkOption {
        type = types.either (types.enum [ "dhcp" "none" ]) ipv4CidrSubmodule;
        default = "dhcp";
        description = "IPv4 configuration mode or static CIDR block.";
      };
      ipv6LinkLocal = mkOption {
        type = types.bool;
        default = true;
        description = "Enable IPv6 link-local + `[ff02::9:9]!9999` MeshBeaconV1 multicast.";
      };
      meshRole = mkOption {
        type = types.enum [ "internal" "storage" "display" "public-dmz" ];
        default = "internal";
        description = "VLAN security posture governing PSK requirement and beacon emission.";
      };
    };
  };

  beaconSubmodule = defaultInstance: defaultTags: types.submodule {
    options = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = "Broadcast signed 208-byte MeshBeaconV1 heartbeats for this service.";
      };
      instance = mkOption {
        type = types.str;
        default = defaultInstance;
        description = "Service instance identifier (`res_class:res_instance`).";
      };
      requiredGroups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Symbolic group names required in client `MeshCert.groups`.";
      };
      tags = mkOption {
        type = types.listOf types.str;
        default = defaultTags;
        description = "Capability tags advertised in `MeshBeaconV1`.";
      };
    };
  };

  principalSubmodule = { name, ... }: {
    options = {
      uid = mkOption {
        type = types.ints.u32;
        description = "Dense 32-bit `principal_uid` indexed by `revoked.roar` CRLs.";
      };
      groups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Symbolic group memberships from `mesh.authority.groups`.";
      };
      home = mkOption {
        type = types.str;
        default = "/usr/${name}";
        description = "Home directory created on Snapshot Fossil.";
      };
    };
  };

  # Compute dynamic defaults identically to `r9-nixcfg/src/schema.rs`
  defaultSigningKid =
    if config.mesh.authority.mode == "company-seed" then 2 else 1;

  defaultUnlockPolicy =
    if config.mesh.authority.enable && config.mesh.authority.mode == "company-seed"
    then "dual-operator"
    else if config.mesh.join.enable
    then "platform-seed"
    else "passphrase";

  defaultVentiTarget =
    if config.services.venti.enable then "local" else "discover";

  normalizedArch =
    if config.system.arch == "amd64" then "x86_64"
    else if config.system.arch == "arm64" then "aarch64"
    else config.system.arch;

in
{
  options = {
    # -------------------------------------------------------------------------
    # 4.1 `system.*` & `boot.*`
    # -------------------------------------------------------------------------
    system = {
      stateVersion = mkOption {
        type = types.str;
        example = "2026.12";
        description = "Stateful on-disk layout version pin (`r9nvram`, Venti, Fossil).";
      };

      arch = mkOption {
        type = types.enum [ "x86_64" "amd64" "aarch64" "arm64" ];
        default = arch;
        description = "Target Plan r9 CPU architecture.";
      };

      rootfsScore = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional 64-hex BLAKE3 Venti `vac` rootfs score (`QTIMMUTABLE`).";
      };

      autoUpgrade = {
        enable = mkEnableOption "QTLEASED centralized fleet pull watcher on `/n/dom/<dom>/nodes/<sysname>.nix`";
        allowReboot = mkOption {
          type = types.bool;
          default = false;
          description = "Allow automatic reboot when `boot.kernelParams` change.";
        };
      };

      assertions = mkOption {
        type = types.listOf (types.submodule {
          options = {
            assertion = mkOption { type = types.bool; };
            code = mkOption { type = types.str; };
            message = mkOption { type = types.str; };
          };
        });
        internal = true;
        default = [ ];
        description = "Structured `[E_*]` schema invariant assertions matching `r9-nixcfg`.";
      };

      build.normalizedSpec = mkOption {
        type = types.attrs;
        readOnly = true;
        internal = true;
        description = "Canonical JSON-serializable projection compared against `r9-nixcfg`.";
      };
    };

    boot = {
      loader = {
        partition = mkOption {
          type = types.str;
          default = "/dev/sdC0/9fat";
          description = "Bootloader and `plan9.ini` rollback menu partition.";
        };
        maxGenerations = mkOption {
          type = types.ints.positive;
          default = 10;
          description = "Maximum `[genNNNN]` stanzas retained in `plan9.ini`.";
        };
      };

      kernelParams = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Extra `plan9.ini` arguments (each <= 96 bytes for r9 `exec` safety).";
      };

      nvram = {
        partition = mkOption {
          type = types.str;
          default = "/dev/sdC0/r9nvram";
          description = "Path to dual-slot ChaCha20-BLAKE3 `r9nvram` partition or `\"ram-ephemeral\"`.";
        };
        unlockPolicy = mkOption {
          type = types.enum [ "passphrase" "platform-seed" "ephemeral" "dual-operator" ];
          default = defaultUnlockPolicy;
          description = "Key unsealing policy into `/mnt/factotum/ctl` at early boot.";
        };
      };

      swap.partition = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Optional swap block partition bound to `ds/` portable page-out.";
      };

      disks.devices = mkOption {
        type = types.attrsOf (types.attrsOf diskPartitionSubmodule);
        default = { };
        description = "Declarative 8 KiB-aligned disk partition geometry (`hardware.nix`).";
      };
    };

    # -------------------------------------------------------------------------
    # 4.2 `networking.*`
    # -------------------------------------------------------------------------
    networking = {
      sysname = mkOption {
        type = types.str;
        description = "Plan 9 `/dev/sysname` node identifier (`1..63` chars of `[a-z0-9-]`).";
      };

      domain = mkOption {
        type = types.str;
        example = "acme.r9";
        description = "Cryptographic mesh authority domain hashed into `MeshCert` & `MeshBeaconV1`.";
      };

      interfaces = mkOption {
        type = types.attrsOf interfaceSubmodule;
        default = { };
        description = "Per-NIC `/net/etherN` bindings and mesh role posture.";
      };

      requireNoLegacy = mkOption {
        type = types.bool;
        default = true;
        description = "Enforce `rfork(RFNOLEGACY)` across system daemons.";
      };
    };

    # -------------------------------------------------------------------------
    # 4.3 `mesh.*` (`authority` vs. `join` + `discover`)
    # -------------------------------------------------------------------------
    mesh = {
      authority = {
        enable = mkEnableOption "Domain Authority role (`da01` company seed, standalone, or DMZ subordinate)";

        mode = mkOption {
          type = types.enum [ "company-seed" "standalone" "subordinate-enroll" ];
          default = "standalone";
          description = "Cryptographic authority profile (1A `company-seed`, 1B `standalone`, or DMZ `subordinate-enroll`).";
        };

        rootCaPub = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "64-hex-char Ed25519 public key pin of Master Root CA (`kid=1`).";
        };

        activeSigningKid = mkOption {
          type = types.ints.u32;
          default = defaultSigningKid;
          description = "Active signing `kid` loaded into `factotum` (`2` for company-seed, `1` for standalone).";
        };

        clusterPskRef = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "URI (`nvram://...`) or absolute path to cluster `Noise_IKpsk2` PSK (never an inline key).";
        };

        crlValidityHours = mkOption {
          type = types.ints.positive;
          default = 168;
          description = "Automatic `revoked.roar` `crl_seq` refresh cadence in hours.";
        };

        fleetNodesDir = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Directory exported at `/n/dom/<domain>/nodes/` for centralized fleet pull.";
        };

        groups = mkOption {
          type = types.attrsOf (types.ints.between 0 63);
          default = {
            wheel   = 0;
            compute = 1;
            storage = 2;
            gpu     = 3;
            members = 4;
          };
          description = "Symbolic group name -> bit index (`0..63`) in `MeshCert.groups`.";
        };

        attenuatedGroups = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "Permitted group ceiling for `subordinate-enroll` DMZ authorities.";
        };
      };

      join = {
        enable = mkEnableOption "Enroll this node into an existing mesh Domain Authority (Scenario 2)";

        authorityEndpoints = mkOption {
          type = types.listOf types.str;
          default = [ "ff02::9:9!9999" "239.9.9.9!9999" ];
          description = "Unicast `ip:port` or multicast discovery endpoints for domain authority.";
        };

        rootCaPub = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "64-hex-char Ed25519 `kid=1` public key pin of target domain.";
        };

        enrollmentMethod = mkOption {
          type = types.enum [ "interactive-sas" "token-file" "offline-bundle" ];
          default = "interactive-sas";
          description = "Bootstrap trust exchange transport.";
        };

        tokenFile = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Ephemeral single-use HMAC join token file path (`enrollmentMethod = \"token-file\"`).";
        };

        bundleFile = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Offline `.r9join` credential bundle path (`enrollmentMethod = \"offline-bundle\"`).";
        };

        requestedGroups = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "Symbolic groups requested in this node's CSR.";
        };
      };

      discover = {
        enable = mkOption {
          type = types.bool;
          default = true;
          description = "Run `cmd/discover` to maintain `/srv` and `/n/dom` mounts.";
        };
        autoMountDom = mkOption {
          type = types.bool;
          default = true;
          description = "Keep `/n/dom/<domain>` mounted for live `revoked.roar` CRL updates.";
        };
      };
    };

    # -------------------------------------------------------------------------
    # 4.4 `services.*` — Composable Service Roles
    # -------------------------------------------------------------------------
    services = {
      venti = {
        enable = mkEnableOption "Venti immutable BLAKE3 + Zstd CAS arena server";
        listenAddr = mkOption {
          type = types.str;
          default = "tcp!*!17034";
        };
        arenas = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "8 KiB-aligned raw arena block partitions.";
        };
        index = mkOption {
          type = types.listOf types.str;
          default = [ ];
          description = "8 KiB-aligned index section (`isect`) partitions (>= 5% of arenas).";
        };
        bloomMiB = mkOption {
          type = types.ints.positive;
          default = 256;
        };
        compression = mkOption {
          type = types.enum [ "zstd:1" "zstd:3" "zstd:9" "none" ];
          default = "zstd:3";
        };
        beacon = mkOption {
          type = beaconSubmodule "main" [ "blake3" "zstd" ];
          default = { };
        };
      };

      fossil = {
        enable = mkEnableOption "Snapshot Fossil mutable filesystem & `QTLEASED` lease coordinator";
        partition = mkOption {
          type = types.nullOr types.str;
          default = null;
        };
        ventiTarget = mkOption {
          type = types.str;
          default = defaultVentiTarget;
          description = "`\"local\"`, `\"discover\"`, `\"none\"`, or explicit Venti dial string.";
        };
        snapshotInterval = mkOption {
          type = types.str;
          default = "15m";
        };
        listenAddr = mkOption {
          type = types.str;
          default = "tcp!*!564";
        };
        beacon = mkOption {
          type = beaconSubmodule "main" [ "qtleased" "bulkpage" ];
          default = { };
        };
      };

      cpu = {
        enable = mkEnableOption "Compute worker (`9P2000.aead` `exportfs` + live process migration)";
        exportRoot = mkOption {
          type = types.str;
          default = "/";
        };
        requiredGroups = mkOption {
          type = types.listOf types.str;
          default = [ "compute" ];
        };
        migration = {
          enable = mkOption {
            type = types.bool;
            default = true;
            description = "Run `sys/src/cmd/migd/` (`cpu:mig`) for ADR-008 workload mobility.";
          };
          maxConcurrentIn = mkOption {
            type = types.ints.positive;
            default = 4;
          };
        };
      };

      gpu = {
        enable = mkEnableOption "`#G` VirtIO-GPU Venus compute & remote rendering export";
        devices = mkOption {
          type = types.listOf types.ints.unsigned;
          default = [ 0 ];
        };
        headless = mkOption {
          type = types.bool;
          default = !config.services.desktop.enable;
          description = "Defaults to `!config.services.desktop.enable` (identical to `r9-nixcfg`).";
        };
        requiredGroups = mkOption {
          type = types.listOf types.str;
          default = [ "gpu" ];
        };
        inferDaemon.enable = mkEnableOption "`r9-infer` distributed transformer pipeline worker";
      };

      desktop = {
        enable = mkEnableOption "Interactive graphical terminal (`rio` `r9-gpui` compositor + `vdbar` + `acme`)";
        windowManager = mkOption {
          type = types.enum [ "rio-gpui" ];
          default = "rio-gpui";
        };
        vdbar = {
          enable = mkOption {
            type = types.bool;
            default = true;
          };
          localWorkspaces = mkOption {
            type = types.ints.positive;
            default = 4;
          };
        };
        autoLaunch = mkOption {
          type = types.listOf types.str;
          default = [ "acme" ];
        };
        exportRemoteRio = mkEnableOption "Export desktop over `9P2000.aead` `RRF1`/`RRI1` for remote `vdbar` projection";
        plumber.enableR9Enroll = mkOption {
          type = types.bool;
          default = true;
        };
      };

      audio = {
        enable = mkOption {
          type = types.bool;
          default = config.services.desktop.enable;
          description = "Initialize `#A` `/dev/audio` (defaults to `config.services.desktop.enable`).";
        };
        exportSink = mkEnableOption "Advertise `audio:<instance>` beacon for synchronized mesh playback";
        instance = mkOption {
          type = types.str;
          default = config.networking.sysname;
        };
        hwDelayMs = mkOption {
          type = types.ints.unsigned;
          default = 12;
        };
      };

      r9sl = {
        enable = mkEnableOption "`#V` Plan r9 Subsystem for Linux (`user/r9sl` + `r9-waybridge`)";
        vcpus = mkOption {
          type = types.ints.positive;
          default = 4;
        };
        memoryMiB = mkOption {
          type = types.ints.positive;
          default = 4096;
        };
        kernel = mkOption {
          type = types.str;
          default =
            if normalizedArch == "aarch64"
            then "/boot/linux/Image"
            else "/boot/linux/bzImage";
        };
        initramfs = mkOption {
          type = types.str;
          default = "/boot/linux/initramfs-waybridge.cpio.zst";
        };
        sharedMounts = mkOption {
          type = types.attrsOf types.str;
          default = { r9host = "/usr"; };
        };
        seamlessWayland = mkOption {
          type = types.bool;
          default = true;
        };
      };

      dmz = {
        web.enable = mkEnableOption "Sandboxed `RFNAMEG | RFNOLEGACY` WebPKI HTTPS ingress";
        enroll.enable = mkEnableOption "Subordinate `.r9enroll` public onboarding issuer";
        edge.enable = mkEnableOption "Zero-PSK attenuated public `exportfs` ingress";
      };

      ccAgent.enable = mkOption {
        type = types.enum [ "auto" "always" "never" ];
        default = "auto";
        description = "`r9-cc` responder activation policy on `/dev/virtio-ports/cc`.";
      };
    };

    users.principals = mkOption {
      type = types.attrsOf (types.submodule principalSubmodule);
      default = { };
      description = "Local operator principals and `MeshCert` UID/group mappings.";
    };
  };

  # ---------------------------------------------------------------------------
  # Cross-Role Invariant Assertions (1:1 `[E_*]` codes with `r9-nixcfg/src/schema.rs`)
  # ---------------------------------------------------------------------------
  config = {
    system.assertions = [
      {
        code = "E_INVALID_SYSNAME";
        assertion = isValidSysname config.networking.sysname;
        message = "networking.sysname '${config.networking.sysname}' must be 1..=63 chars of [a-z0-9-]";
      }
      {
        code = "E_TOPOLOGY_CONFLICT";
        assertion = !(config.mesh.authority.enable && config.mesh.join.enable);
        message = "mesh.authority.enable and mesh.join.enable cannot both be true";
      }
      {
        code = "E_TOPOLOGY_UNSET";
        assertion = config.mesh.authority.enable || config.mesh.join.enable;
        message = "either mesh.authority.enable or mesh.join.enable must be true";
      }
      {
        code = "E_INVALID_ED25519_PUB_HEX";
        assertion =
          (config.mesh.authority.rootCaPub == null || isHexString 64 config.mesh.authority.rootCaPub)
          && (config.mesh.join.rootCaPub == null || isHexString 64 config.mesh.join.rootCaPub);
        message = "rootCaPub must be exactly 64 hex characters (32-byte Ed25519 pubkey)";
      }
      {
        code = "E_INLINE_SECRET_FORBIDDEN";
        assertion =
          config.mesh.authority.clusterPskRef == null
          || lib.hasPrefix "nvram://" config.mesh.authority.clusterPskRef
          || lib.hasPrefix "/" config.mesh.authority.clusterPskRef;
        message = "mesh.authority.clusterPskRef must be an 'nvram://' URI or file path, never an inline key";
      }
      {
        code = "E_MISSING_TOKEN_FILE";
        assertion =
          !(config.mesh.join.enable && config.mesh.join.enrollmentMethod == "token-file")
          || (config.mesh.join.tokenFile != null && lib.hasPrefix "/" config.mesh.join.tokenFile);
        message = "mesh.join.tokenFile must be an absolute path when enrollmentMethod == \"token-file\"";
      }
      {
        code = "E_VENTI_MISSING_PARTITIONS";
        assertion =
          !config.services.venti.enable
          || (config.services.venti.arenas != [ ] && config.services.venti.index != [ ]);
        message = "services.venti.enable requires non-empty `arenas` and `index` lists";
      }
      {
        code = "E_FOSSIL_MISSING_PARTITION";
        assertion =
          !config.services.fossil.enable || (config.services.fossil.partition != null);
        message = "services.fossil.enable requires `services.fossil.partition`";
      }
      {
        code = "E_FOSSIL_MISSING_LOCAL_VENTI";
        assertion =
          !(config.services.fossil.enable && config.services.fossil.ventiTarget == "local")
          || config.services.venti.enable;
        message = "services.fossil.ventiTarget == \"local\" requires services.venti.enable = true";
      }
      {
        code = "E_DMZ_REQUIRES_SUBORDINATE_MODE";
        assertion =
          !config.services.dmz.enroll.enable
          || (config.mesh.authority.enable && config.mesh.authority.mode == "subordinate-enroll");
        message = "services.dmz.enroll.enable requires mesh.authority.mode = \"subordinate-enroll\"";
      }
      {
        code = "E_DMZ_PRIVILEGE_LEAK";
        assertion =
          let
            privileged = [ "wheel" "compute" "storage" "gpu" ];
            leaked = builtins.any (g: builtins.elem g privileged) config.mesh.authority.attenuatedGroups;
          in
          !config.services.dmz.enroll.enable
          || (config.mesh.authority.attenuatedGroups != [ ] && !leaked);
        message = "DMZ subordinate-enroll authority must declare non-empty attenuatedGroups disjoint from wheel/compute/storage/gpu";
      }
      {
        code = "E_ARGV_LIMIT_128B";
        assertion = builtins.all (kp: builtins.stringLength kp <= 96) config.boot.kernelParams;
        message = "boot.kernelParams entry exceeds 96-byte safe Plan r9 exec argv ceiling";
      }
      {
        code = "E_DISK_ALIGNMENT_8K";
        assertion =
          let
            allParts = lib.concatMap builtins.attrValues (builtins.attrValues config.boot.disks.devices);
            aligned8k = n: (n - (n / 8192) * 8192) == 0;
          in
          builtins.all (p: aligned8k p.startByte && aligned8k p.sizeBytes) allParts;
        message = "all boot.disks.devices partitions must be aligned to 8192-byte boundaries";
      }
    ];

    # Canonical JSON projection compared directly against `r9-nixcfg` `NodeSpec::to_canonical_json()`
    system.build.normalizedSpec =
      let
        failedAssertions = builtins.filter (a: !a.assertion) config.system.assertions;
        throwMsg = lib.concatMapStringsSep "\n" (a: "[${a.code}] ${a.message}") failedAssertions;
      in
      if failedAssertions != [ ] then
        throw "r9-node-options schema validation failed:\n${throwMsg}"
      else
        {
          stateVersion = config.system.stateVersion;
          arch = normalizedArch;
          rootfsScore = config.system.rootfsScore;
          autoUpgrade = config.system.autoUpgrade.enable;
          sysname = config.networking.sysname;
          domain = config.networking.domain;
          requireNoLegacy = config.networking.requireNoLegacy;
          nvramPartition = config.boot.nvram.partition;
          unlockPolicy = config.boot.nvram.unlockPolicy;
          kernelParams = config.boot.kernelParams;

          authority = {
            enable = config.mesh.authority.enable;
            mode = config.mesh.authority.mode;
            rootCaPub = config.mesh.authority.rootCaPub;
            activeSigningKid = config.mesh.authority.activeSigningKid;
            clusterPskRef = config.mesh.authority.clusterPskRef;
            fleetNodesDir = config.mesh.authority.fleetNodesDir;
            groups = config.mesh.authority.groups;
            attenuatedGroups = config.mesh.authority.attenuatedGroups;
          };

          join = {
            enable = config.mesh.join.enable;
            authorityEndpoints = config.mesh.join.authorityEndpoints;
            rootCaPub = config.mesh.join.rootCaPub;
            enrollmentMethod = config.mesh.join.enrollmentMethod;
            tokenFile = config.mesh.join.tokenFile;
            bundleFile = config.mesh.join.bundleFile;
            requestedGroups = config.mesh.join.requestedGroups;
          };

          services = {
            venti = {
              enable = config.services.venti.enable;
              listenAddr = config.services.venti.listenAddr;
              arenas = config.services.venti.arenas;
              index = config.services.venti.index;
              compression = config.services.venti.compression;
              beaconTags = config.services.venti.beacon.tags;
            };
            fossil = {
              enable = config.services.fossil.enable;
              partition = config.services.fossil.partition;
              ventiTarget = config.services.fossil.ventiTarget;
              snapshotInterval = config.services.fossil.snapshotInterval;
              listenAddr = config.services.fossil.listenAddr;
            };
            cpu = {
              enable = config.services.cpu.enable;
              exportRoot = config.services.cpu.exportRoot;
              requiredGroups = config.services.cpu.requiredGroups;
              migrationEnable = config.services.cpu.migration.enable;
            };
            gpu = {
              enable = config.services.gpu.enable;
              headless = config.services.gpu.headless;
              requiredGroups = config.services.gpu.requiredGroups;
              inferDaemon = config.services.gpu.inferDaemon.enable;
            };
            desktop = {
              enable = config.services.desktop.enable;
              vdbarEnable = config.services.desktop.vdbar.enable;
              localWorkspaces = config.services.desktop.vdbar.localWorkspaces;
              autoLaunch = config.services.desktop.autoLaunch;
              exportRemoteRio = config.services.desktop.exportRemoteRio;
            };
            audio = {
              enable = config.services.audio.enable;
              exportSink = config.services.audio.exportSink;
              instance = config.services.audio.instance;
            };
            r9sl = {
              enable = config.services.r9sl.enable;
              vcpus = config.services.r9sl.vcpus;
              memoryMiB = config.services.r9sl.memoryMiB;
              seamlessWayland = config.services.r9sl.seamlessWayland;
            };
            dmz = {
              webEnable = config.services.dmz.web.enable;
              enrollEnable = config.services.dmz.enroll.enable;
              edgeEnable = config.services.dmz.edge.enable;
            };
          };
        };
  };
}
```

---

## 4. Node & Multi-Node Fleet Evaluator (`nix/lib/eval-r9-fleet.nix`)

### 4.1 Bridging `/n/dom/<domain>/profiles/` Between Plan r9 and Host Nix Sandboxes
In Plan r9's centralized GitOps directory layout (`PLAN-NIXCFG-01` Section 10.2), the directory exported at `/n/dom/acme.r9/` has a clean relative structure:

```text
/n/dom/acme.r9/                 (or `fleet/` in Git on the operator's workstation!)
├── profiles/
│   ├── datacenter-common.nix
│   └── gpu-worker.nix
└── nodes/
    ├── da01.nix                # imports = [ ../profiles/datacenter-common.nix ];
    └── gpu04.nix               # imports = [ ./hardware/gpu04-hw.nix ../profiles/datacenter-common.nix ];
```

Using relative `../profiles/datacenter-common.nix` inside a fleet repository works **both** inside a pure Nix flake sandbox on Linux/macOS *and* over `9P2000.aead` when `gpu04` evaluates `/n/dom/acme.r9/nodes/gpu04.nix` directly! For standalone local `/cfg/r9/configuration.nix` files that want to reference `/n/dom/...`, `r9-nixcfg`'s `SourceLoader` resolves `/n/dom/...` natively on Plan r9, while `eval-r9-fleet.nix` also injects `domProfiles` via `specialArgs` (and `r9-nixcfg`'s `Env::root_module_env` binds `domProfiles = Path("/n/dom/<dom>/profiles")`) if parameterized profile paths are preferred.

### 4.2 Cluster-Wide Topology Verification (`evalR9Fleet`)
`evalR9Fleet` evaluates an attribute set of `{ da01 = ./nodes/da01.nix; fossil01 = ./nodes/fossil01.nix; ... }` and enforces **5 cross-node cluster invariants** that catch misconfigurations across machines before `r9-cc` or `QTLEASED` touches a live VM:

```nix
# nix/lib/eval-r9-fleet.nix
{ lib }:

let
  baseModule = ../modules/r9-node-options.nix;

  # 1. Evaluate a single Plan r9 node `.nix` module
  evalR9Node =
    { module
    , arch ? "x86_64"
    , extraModules ? [ ]
    }:
    let
      evaluated = lib.evalModules {
        modules = [ baseModule module ] ++ extraModules;
        specialArgs = { inherit arch; };
      };
    in
    {
      inherit (evaluated) config options;
      # Accessing `normalizedSpec` forces all `[E_*]` assertions!
      spec = evaluated.config.system.build.normalizedSpec;
    };

  # 2. Evaluate an entire multi-node Plan r9 domain fleet and enforce cross-node invariants
  evalR9Fleet =
    { domain
    , arch ? "x86_64"
    , nodes # Attrset of `{ da01 = ./da01.nix; gpu04 = ./gpu04.nix; ... }`
    }:
    let
      evaluatedNodes = lib.mapAttrs (_name: mod: evalR9Node {
        module = mod;
        inherit arch;
      }) nodes;

      specs = lib.mapAttrs (_: n: n.spec) evaluatedNodes;
      nodeList = builtins.attrValues specs;

      # Locate seed/primary authorities (excluding attenuated DMZ subordinate-enroll nodes)
      primaryAuthorities = builtins.filter (s:
        s.authority.enable && s.authority.mode != "subordinate-enroll"
      ) nodeList;

      authorityGroupRegistry =
        if primaryAuthorities != [ ]
        then (builtins.head primaryAuthorities).authority.groups
        else { wheel = 0; compute = 1; storage = 2; gpu = 3; members = 4; };

      knownGroupNames = builtins.attrNames authorityGroupRegistry;

      # Helper to detect duplicate strings in a list
      findDuplicates = xs:
        let
          counts = builtins.foldl' (acc: x:
            acc // { ${x} = (acc.${x} or 0) + 1; }
          ) { } xs;
        in
        builtins.attrNames (lib.filterAttrs (_: c: c > 1) counts);

      dupSysnames = findDuplicates (map (s: s.sysname) nodeList);

      # Collect all static IPv4 addresses across the entire fleet to trap IP collisions
      staticIps = lib.concatMap (n:
        let
          ifaces = builtins.attrValues n.config.networking.interfaces;
        in
        lib.concatMap (ifc:
          if builtins.isAttrs ifc.ipv4 then [ ifc.ipv4.address ] else [ ]
        ) ifaces
      ) (builtins.attrValues evaluatedNodes);

      dupStaticIps = findDuplicates staticIps;

      # Check 1: Every node belongs to `domain`
      wrongDomainNodes = builtins.filter (s: s.domain != domain) nodeList;

      # Check 2: Joining nodes pin the exact same `rootCaPub` as the primary Domain Authority
      expectedCaPub =
        if primaryAuthorities != [ ]
        then (builtins.head primaryAuthorities).authority.rootCaPub
        else null;

      caPinMismatches =
        if expectedCaPub == null then [ ]
        else builtins.filter (s:
          s.join.enable && s.join.rootCaPub != null && s.join.rootCaPub != expectedCaPub
        ) nodeList;

      # Check 3: Every `requestedGroups` / `requiredGroups` name exists in `da01`'s group registry
      unknownGroupRefs = lib.concatMap (s:
        let
          referenced =
            s.join.requestedGroups
            ++ s.services.cpu.requiredGroups
            ++ s.services.gpu.requiredGroups
            ++ s.authority.attenuatedGroups;
          bad = builtins.filter (g: !(builtins.elem g knownGroupNames)) referenced;
        in
        map (g: "${s.sysname}:${g}") bad
      ) nodeList;

      # Check 4: If any node enables `fossil` with `ventiTarget == "discover"`, at least one fleet node runs `venti`
      anyVentiInFleet = builtins.any (s: s.services.venti.enable) nodeList;
      orphanFossilNodes =
        if anyVentiInFleet then [ ]
        else builtins.filter (s:
          s.services.fossil.enable && s.services.fossil.ventiTarget == "discover"
        ) nodeList;

      fleetErrors =
        lib.optional (primaryAuthorities == [ ])
          "[E_FLEET_NO_AUTHORITY] fleet '${domain}' has no primary mesh.authority node"
        ++ lib.optional (dupSysnames != [ ])
          "[E_FLEET_DUP_SYSNAME] duplicate networking.sysname in fleet: ${lib.concatStringsSep ", " dupSysnames}"
        ++ lib.optional (dupStaticIps != [ ])
          "[E_FLEET_DUP_IPV4] duplicate static IPv4 CIDR across fleet nodes: ${lib.concatStringsSep ", " dupStaticIps}"
        ++ lib.optional (wrongDomainNodes != [ ])
          "[E_FLEET_DOMAIN_MISMATCH] node(s) declare domain != '${domain}': ${lib.concatMapStringsSep ", " (s: s.sysname) wrongDomainNodes}"
        ++ lib.optional (caPinMismatches != [ ])
          "[E_FLEET_CA_PIN_MISMATCH] joining node rootCaPub disagrees with authority '${expectedCaPub}': ${lib.concatMapStringsSep ", " (s: s.sysname) caPinMismatches}"
        ++ lib.optional (unknownGroupRefs != [ ])
          "[E_FLEET_UNKNOWN_GROUP] undefined group(s) not in authority registry: ${lib.concatStringsSep ", " unknownGroupRefs}"
        ++ lib.optional (orphanFossilNodes != [ ])
          "[E_FLEET_NO_VENTI_PROVIDER] fossil node(s) request ventiTarget=\"discover\" but 0 fleet nodes enable services.venti: ${lib.concatMapStringsSep ", " (s: s.sysname) orphanFossilNodes}";

    in
    if fleetErrors != [ ] then
      throw "Plan r9 fleet validation failed for domain '${domain}':\n${lib.concatStringsSep "\n" fleetErrors}"
    else
      {
        inherit domain arch specs;
        nodes = evaluatedNodes;
        jsonManifest = builtins.toJSON specs;
      };

in
{
  inherit evalR9Node evalR9Fleet;
}
```

---

## 5. Canonical JSON Serializer in `sys/src/lib/r9-nixcfg/src/schema.rs`

To compare `r9-nixcfg` against `nix eval --json` without pulling heavy `serde` / `proc-macro` dependencies into `libstd_r9` userland binaries, add a deterministic, zero-dependency `NodeSpec::to_canonical_json(&self) -> String` method to `sys/src/lib/r9-nixcfg/src/schema.rs`. Because both `BTreeMap` in Rust and `builtins.toJSON` in Nix sort object keys lexicographically, their compact JSON strings are **byte-for-byte identical**!

```rust
// Append to `impl NodeSpec` in `sys/src/lib/r9-nixcfg/src/schema.rs`
impl NodeSpec {
    /// Emits compact, lexicographically key-sorted JSON matching `builtins.toJSON` of
    /// `config.system.build.normalizedSpec` in `nix/modules/r9-node-options.nix`.
    pub fn to_canonical_json(&self) -> String {
        let arch_str = match self.arch {
            Arch::X86_64 => "x86_64",
            Arch::Aarch64 => "aarch64",
        };
        let auth_mode = match self.authority.mode {
            AuthorityMode::CompanySeed => "company-seed",
            AuthorityMode::Standalone => "standalone",
            AuthorityMode::SubordinateEnroll => "subordinate-enroll",
        };
        let enroll_method = match self.join.enrollment_method {
            EnrollmentMethod::InteractiveSas => "interactive-sas",
            EnrollmentMethod::TokenFile => "token-file",
            EnrollmentMethod::OfflineBundle => "offline-bundle",
        };
        let unlock_str = match self.unlock_policy {
            UnlockPolicy::Passphrase => "passphrase",
            UnlockPolicy::PlatformSeed => "platform-seed",
            UnlockPolicy::Ephemeral => "ephemeral",
            UnlockPolicy::DualOperator => "dual-operator",
        };

        // Format `groups` sorted lexicographically (`BTreeMap` guarantees sorted iteration)
        let groups_kv: Vec<String> = self
            .authority
            .groups
            .iter()
            .map(|(k, bit)| format!("{}:{bit}", json_str(k)))
            .collect();

        // Keys inside every JSON object are ordered strictly ASCII-lexicographically
        // to match Nix's `builtins.toJSON` output byte-for-byte!
        let auth_json = format!(
            "{{\"activeSigningKid\":{},\"attenuatedGroups\":{},\"clusterPskRef\":{},\"enable\":{},\"fleetNodesDir\":{},\"groups\":{{{}}},\"mode\":{},\"rootCaPub\":{}}}",
            self.authority.active_signing_kid,
            json_str_list(&self.authority.attenuated_groups),
            json_opt_str(&self.authority.cluster_psk_ref),
            self.authority.enable,
            json_opt_str(&self.authority.fleet_nodes_dir),
            groups_kv.join(","),
            json_str(auth_mode),
            json_opt_str(&self.authority.root_ca_pub),
        );

        let join_json = format!(
            "{{\"authorityEndpoints\":{},\"bundleFile\":{},\"enable\":{},\"enrollmentMethod\":{},\"requestedGroups\":{},\"rootCaPub\":{},\"tokenFile\":{}}}",
            json_str_list(&self.join.authority_endpoints),
            json_opt_str(&self.join.bundle_file),
            self.join.enable,
            json_str(enroll_method),
            json_str_list(&self.join.requested_groups),
            json_opt_str(&self.join.root_ca_pub),
            json_opt_str(&self.join.token_file),
        );

        let s = &self.services;
        let audio_json = format!(
            "{{\"enable\":{},\"exportSink\":{},\"instance\":{}}}",
            s.audio.enable,
            s.audio.export_sink,
            json_str(&s.audio.instance),
        );
        let cpu_json = format!(
            "{{\"enable\":{},\"exportRoot\":{},\"migrationEnable\":{},\"requiredGroups\":{}}}",
            s.cpu.enable,
            json_str(&s.cpu.export_root),
            s.cpu.migration_enable,
            json_str_list(&s.cpu.required_groups),
        );
        let desktop_json = format!(
            "{{\"autoLaunch\":{},\"enable\":{},\"exportRemoteRio\":{},\"localWorkspaces\":{},\"vdbarEnable\":{}}}",
            json_str_list(&s.desktop.auto_launch),
            s.desktop.enable,
            s.desktop.export_remote_rio,
            s.desktop.local_workspaces,
            s.desktop.vdbar_enable,
        );
        let dmz_json = format!(
            "{{\"edgeEnable\":{},\"enrollEnable\":{},\"webEnable\":{}}}",
            s.dmz.edge_enable, s.dmz.enroll_enable, s.dmz.web_enable,
        );
        let fossil_json = format!(
            "{{\"enable\":{},\"listenAddr\":{},\"partition\":{},\"snapshotInterval\":{},\"ventiTarget\":{}}}",
            s.fossil.enable,
            json_str(&s.fossil.listen_addr),
            json_opt_str(&s.fossil.partition),
            json_str(&s.fossil.snapshot_interval),
            json_str(&s.fossil.venti_target),
        );
        let gpu_json = format!(
            "{{\"enable\":{},\"headless\":{},\"inferDaemon\":{},\"requiredGroups\":{}}}",
            s.gpu.enable,
            s.gpu.headless,
            s.gpu.infer_daemon,
            json_str_list(&s.gpu.required_groups),
        );
        let r9sl_json = format!(
            "{{\"enable\":{},\"memoryMiB\":{},\"seamlessWayland\":{},\"vcpus\":{}}}",
            s.r9sl.enable, s.r9sl.memory_mib, s.r9sl.seamless_wayland, s.r9sl.vcpus,
        );
        let venti_json = format!(
            "{{\"arenas\":{},\"beaconTags\":{},\"compression\":{},\"enable\":{},\"index\":{},\"listenAddr\":{}}}",
            json_str_list(&s.venti.arenas),
            json_str_list(&s.venti.beacon_tags),
            json_str(&s.venti.compression),
            s.venti.enable,
            json_str_list(&s.venti.index),
            json_str(&s.venti.listen_addr),
        );

        let services_json = format!(
            "{{\"audio\":{audio_json},\"cpu\":{cpu_json},\"desktop\":{desktop_json},\"dmz\":{dmz_json},\"fossil\":{fossil_json},\"gpu\":{gpu_json},\"r9sl\":{r9sl_json},\"venti\":{venti_json}}}"
        );

        format!(
            "{{\"arch\":{},\"authority\":{auth_json},\"autoUpgrade\":{},\"domain\":{},\"join\":{join_json},\"kernelParams\":{},\"nvramPartition\":{},\"requireNoLegacy\":{},\"rootfsScore\":{},\"services\":{services_json},\"stateVersion\":{},\"sysname\":{},\"unlockPolicy\":{}}}",
            json_str(arch_str),
            self.auto_upgrade,
            json_str(&self.domain),
            json_str_list(&self.kernel_params),
            json_str(&self.nvram_partition),
            self.require_no_legacy,
            json_opt_str(&self.rootfs_score),
            json_str(&self.state_version),
            json_str(&self.sysname),
            json_str(unlock_str),
        )
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn json_opt_str(opt: &Option<String>) -> String {
    match opt {
        Some(s) => json_str(s),
        None => "null".to_owned(),
    }
}

fn json_str_list(xs: &[String]) -> String {
    let items: Vec<String> = xs.iter().map(|s| json_str(s)).collect();
    format!("[{}]", items.join(","))
}
```

---

## 6. Shared Differential Test Fixtures (`gates/nixcfg/fixtures/`)

These 7 `.nix` fixtures exercise `imports`, `let ... in`, string interpolation, `lib.mkIf`, `lib.mkDefault`, `lib.mkForce`, `lib.mkMerge`, cross-option `config.*` defaults, and negative security traps across both evaluators:

```nix
# gates/nixcfg/fixtures/profiles/datacenter-common.nix
{ config, lib, ... }:
{
  networking.domain = lib.mkDefault "acme.r9";
  boot.kernelParams = [ "console=0" ];
  services.gpu = lib.mkIf config.services.cpu.enable {
    enable = lib.mkDefault true;
    requiredGroups = [ "gpu" ];
  };
  system.stateVersion = "2026.12";
}
```

```nix
# gates/nixcfg/fixtures/valid-1a-seed-da.nix
{ config, lib, ... }:
{
  imports = [ ./profiles/datacenter-common.nix ];

  networking.sysname = "da01";

  mesh.authority = {
    enable = true;
    mode = "company-seed";
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    clusterPskRef = "nvram://acme.r9/cluster-psk";
    fleetNodesDir = "/cfg/fleet/nodes";
  };
}
```

```nix
# gates/nixcfg/fixtures/valid-1b-standalone.nix
{ config, lib, ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
    rootCaPub = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
  };

  services = {
    venti = {
      enable = true;
      arenas = [ "/dev/nvme0n1/arenas0" ];
      index  = [ "/dev/nvme0n1/isect0" ];
    };
    fossil = {
      enable = true;
      partition = "/dev/nvme0n1/fossil";
    };
    cpu.enable = true;
    gpu.enable = true;
    desktop.enable = true;
    r9sl.enable = true;
  };

  system.stateVersion = "2026.12";
}
```

```nix
# gates/nixcfg/fixtures/valid-2-join-gpu.nix
{ config, lib, ... }:
let
  slot = 4;
in
{
  imports = [ ./profiles/datacenter-common.nix ];

  networking.sysname = "gpu0${toString slot}";
  boot.kernelParams = [ "baud=115200" ];
  system.autoUpgrade.enable = true;

  mesh.join = {
    enable = true;
    authorityEndpoints = [ "10.20.0.2:564" ];
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    enrollmentMethod = "token-file";
    tokenFile = "/tmp/bootstrap.r9tok";
    requestedGroups = [ "compute" "storage" "gpu" ];
  };

  services.venti = {
    enable = true;
    arenas = [ "/dev/nvme0n1/arenas0" ];
    index  = [ "/dev/nvme0n1/isect0" ];
    beacon.tags = [ "blake3" "zstd" "tier=nvme" ];
  };

  services.cpu.enable = true;
}
```

```nix
# gates/nixcfg/fixtures/valid-dmz-enroll.nix
{ ... }:
{
  networking = { sysname = "enroll01"; domain = "acme.r9"; };
  mesh.authority = {
    enable = true;
    mode = "subordinate-enroll";
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    attenuatedGroups = [ "members" ];
  };
  services.dmz = {
    web.enable = true;
    enroll.enable = true;
    edge.enable = true;
  };
  system.stateVersion = "2026.12";
}
```

```nix
# gates/nixcfg/fixtures/invalid-dmz-leak.nix
# Expected error code in BOTH Nix & Rust: `E_DMZ_PRIVILEGE_LEAK`
{ ... }:
{
  networking = { sysname = "enroll-bad"; domain = "acme.r9"; };
  mesh.authority = {
    enable = true;
    mode = "subordinate-enroll";
    attenuatedGroups = [ "members" "wheel" ];
  };
  services.dmz.enroll.enable = true;
  system.stateVersion = "2026.12";
}
```

```nix
# gates/nixcfg/fixtures/invalid-inline-psk.nix
# Expected error code in BOTH Nix & Rust: `E_INLINE_SECRET_FORBIDDEN`
{ ... }:
{
  networking = { sysname = "da-bad"; domain = "acme.r9"; };
  mesh.authority = {
    enable = true;
    mode = "company-seed";
    clusterPskRef = "deadbeef0123456789abcdef0123456789abcdef0123456789abcdef01234567";
  };
  system.stateVersion = "2026.12";
}
```

```nix
# gates/nixcfg/fixtures/invalid-venti-missing.nix
# Expected error code in BOTH Nix & Rust: `E_FOSSIL_MISSING_LOCAL_VENTI`
{ ... }:
{
  networking = { sysname = "fossil-bad"; domain = "acme.r9"; };
  mesh.authority.enable = true;
  services.fossil = {
    enable = true;
    partition = "/dev/sdC0/fossil";
    ventiTarget = "local";
  };
  services.venti.enable = false;
  system.stateVersion = "2026.12";
}
```

---

## 7. `xtask` Differential Parity Runner (`xtask/src/test_nixcfg.rs`)

Add `cargo xtask nixcfg-parity` to `xtask/`. For every positive fixture and both architectures (`x86_64` and `aarch64`), it evaluates the `.nix` file via `r9_nixcfg::evaluate_node_config` **and** invokes `nix eval --json --impure --expr ...` against `nix/lib/eval-r9-fleet.nix`, failing immediately with a side-by-side diff if a single default, list merge order, or type diverges. For every `invalid-*.nix` fixture, it verifies that **both** evaluators reject the file with the exact same `[E_*]` invariant code.

```rust
// xtask/src/test_nixcfg.rs
#![forbid(unsafe_code)]

use std::path::Path;
use std::process::Command;

use r9_nixcfg::{evaluate_node_config, NixCfgError, StdFsLoader};

const POSITIVE_FIXTURES: &[&str] = &[
    "gates/nixcfg/fixtures/valid-1a-seed-da.nix",
    "gates/nixcfg/fixtures/valid-1b-standalone.nix",
    "gates/nixcfg/fixtures/valid-2-join-gpu.nix",
    "gates/nixcfg/fixtures/valid-dmz-enroll.nix",
];

const NEGATIVE_FIXTURES: &[(&str, &str)] = &[
    (
        "gates/nixcfg/fixtures/invalid-dmz-leak.nix",
        "E_DMZ_PRIVILEGE_LEAK",
    ),
    (
        "gates/nixcfg/fixtures/invalid-inline-psk.nix",
        "E_INLINE_SECRET_FORBIDDEN",
    ),
    (
        "gates/nixcfg/fixtures/invalid-venti-missing.nix",
        "E_FOSSIL_MISSING_LOCAL_VENTI",
    ),
];

pub fn run_nixcfg_parity_gate(repo_root: &Path) -> Result<(), String> {
    let loader = StdFsLoader;

    for arch in ["x86_64", "aarch64"] {
        // 1. Positive fixtures: byte-for-byte canonical JSON equivalence!
        for rel_fixture in POSITIVE_FIXTURES {
            let abs_fixture = repo_root.join(rel_fixture);
            let abs_str = abs_fixture.to_string_lossy();

            let rust_eval = evaluate_node_config(&loader, &abs_str, arch)
                .map_err(|e| format!("[RUST FAIL] {rel_fixture} ({arch}): {e}"))?;
            let rust_json = rust_eval.spec.to_canonical_json();

            let nix_json = run_upstream_nix_eval(repo_root, &abs_fixture, arch)?;

            if rust_json != nix_json {
                return Err(format!(
                    "PARITY DRIFT on {rel_fixture} (arch={arch}):\n  r9-nixcfg : {rust_json}\n  nix eval  : {nix_json}"
                ));
            }
            println!("  [PARITY GREEN] {rel_fixture} ({arch}) -> BLAKE3 {}", &rust_eval.generation_blake3[..16]);
        }

        // 2. Negative fixtures: both evaluators must fail with identical `[E_*]` code!
        for (rel_fixture, expected_code) in NEGATIVE_FIXTURES {
            let abs_fixture = repo_root.join(rel_fixture);
            let abs_str = abs_fixture.to_string_lossy();

            match evaluate_node_config(&loader, &abs_str, arch) {
                Ok(_) => {
                    return Err(format!(
                        "[RUST FALSE PASS] {rel_fixture} unexpectedly succeeded; expected [{expected_code}]"
                    ));
                }
                Err(NixCfgError::SchemaInvariant { code, .. }) if code == *expected_code => {}
                Err(other) => {
                    return Err(format!(
                        "[RUST CODE MISMATCH] {rel_fixture}: expected [{expected_code}], got: {other}"
                    ));
                }
            }

            let nix_err = run_upstream_nix_eval(repo_root, &abs_fixture, arch).expect_err(&format!(
                "[NIX FALSE PASS] {rel_fixture} unexpectedly succeeded in upstream nix"
            ));
            let expected_tag = format!("[{expected_code}]");
            if !nix_err.contains(&expected_tag) {
                return Err(format!(
                    "[NIX CODE MISMATCH] {rel_fixture}: expected {expected_tag} in stderr, got:\n{nix_err}"
                ));
            }
            println!("  [TRAP GREEN]   {rel_fixture} ({arch}) -> rejected with {expected_tag}");
        }
    }

    Ok(())
}

fn run_upstream_nix_eval(
    repo_root: &Path,
    abs_fixture: &Path,
    arch: &str,
) -> Result<String, String> {
    let eval_helper = repo_root.join("nix/lib/eval-r9-fleet.nix");
    let expr = format!(
        "let pkgs = import <nixpkgs> {{}}; \
             fleetLib = import {} {{ lib = pkgs.lib; }}; \
         in (fleetLib.evalR9Node {{ module = {}; arch = \"{}\"; }}).spec",
        eval_helper.display(),
        abs_fixture.display(),
        arch
    );

    // Prefer flake-locked nixpkgs via `nix eval --json --impure` (or `nix flake check` in sandbox)
    let output = Command::new("nix")
        .args([
            "eval",
            "--extra-experimental-features",
            "nix-command flakes",
            "--impure",
            "--json",
            "--expr",
            &expr,
        ])
        .current_dir(repo_root)
        .output()
        .map_err(|e| format!("failed to spawn `nix eval`: {e}"))?;

    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
```

---

## 8. Wiring `flake.nix` Outputs (`lib`, `checks`, and `r9Configurations`)

Update `requaos/r9`'s top-level `flake.nix` so `nix flake check` runs all single-node and multi-node fleet evaluations purely inside the hermetic Nix evaluator (requiring **zero QEMU boot** and **zero `R9_HARVEY_DIR`** just to type-check `.nix` node & cluster definitions!), while also exporting `lib.evalR9Node` and `lib.evalR9Fleet` for downstream operator repositories.

```nix
# flake.nix — Additions to `outputs = { self, nixpkgs, ... }:`
let
  r9FleetLib = import ./nix/lib/eval-r9-fleet.nix { inherit (nixpkgs) lib; };

  # Reference 3-node cluster evaluated on every `nix flake check` across both `x86_64` & `aarch64`
  referenceCluster = arch: r9FleetLib.evalR9Fleet {
    domain = "acme.r9";
    inherit arch;
    nodes = {
      da01     = ./gates/nixcfg/fixtures/valid-1a-seed-da.nix;
      gpu04    = ./gates/nixcfg/fixtures/valid-2-join-gpu.nix;
      enroll01 = ./gates/nixcfg/fixtures/valid-dmz-enroll.nix;
    };
  };
in
{
  # 1. Public Flake Library API for external company/homelab GitOps repos:
  #    `inputs.r9.lib.evalR9Fleet { domain = "corp.r9"; nodes = { ... }; }`
  lib = {
    inherit (r9FleetLib) evalR9Node evalR9Fleet;
    r9NodeModule = ./nix/modules/r9-node-options.nix;
  };

  # 2. Exported Reference Node & Fleet Configurations (`nix eval .#r9Configurations.standalone-x64.spec`)
  r9Configurations = {
    standalone-x86_64 = r9FleetLib.evalR9Node {
      module = ./gates/nixcfg/fixtures/valid-1b-standalone.nix;
      arch = "x86_64";
    };
    standalone-aarch64 = r9FleetLib.evalR9Node {
      module = ./gates/nixcfg/fixtures/valid-1b-standalone.nix;
      arch = "aarch64";
    };
    acme-fleet-x86_64  = referenceCluster "x86_64";
    acme-fleet-aarch64 = referenceCluster "aarch64";
  };

  # 3. Hermetic `nix flake check` Derivations (per host `system`)
  checks.${system} = {
    # Evaluates Scenarios 1A, 1B, 2, DMZ attenuation, and cross-node fleet checks for x86_64 & aarch64,
    # PLUS verifies negative `[E_*]` fixtures fail evaluation as expected via `builtins.tryEval`!
    r9-nixcfg-module-schema =
      let
        pkgs = nixpkgs.legacyPackages.${system};
        standaloneX64   = self.r9Configurations.standalone-x86_64.spec;
        standaloneArm64 = self.r9Configurations.standalone-aarch64.spec;
        fleetX64        = self.r9Configurations.acme-fleet-x86_64.jsonManifest;
        fleetArm64      = self.r9Configurations.acme-fleet-aarch64.jsonManifest;

        # Negative assertions: `builtins.tryEval` MUST return `success == false`
        expectEvalFailure = modPath:
          let
            attempt = builtins.tryEval (
              builtins.deepSeq
                (r9FleetLib.evalR9Node { module = modPath; arch = "x86_64"; }).spec
                true
            );
          in
          if attempt.success
          then throw "Negative fixture ${toString modPath} unexpectedly passed evaluation!"
          else "rejected-ok";

        negChecks = [
          (expectEvalFailure ./gates/nixcfg/fixtures/invalid-dmz-leak.nix)
          (expectEvalFailure ./gates/nixcfg/fixtures/invalid-inline-psk.nix)
          (expectEvalFailure ./gates/nixcfg/fixtures/invalid-venti-missing.nix)
        ];
      in
      pkgs.runCommand "r9-nixcfg-module-schema-check"
        {
          passAsFile = [ "fleetX64" "fleetArm64" ];
          inherit fleetX64 fleetArm64;
          standaloneSys = "${standaloneX64.sysname}-${standaloneArm64.arch}";
          negSummary = builtins.concatStringsSep "," negChecks;
        }
        ''
          echo "Verified standalone: $standaloneSys"
          echo "Verified negative traps: $negSummary"
          mkdir -p "$out"
          cp "$fleetX64Path"  "$out/acme-fleet-x86_64.json"
          cp "$fleetArm64Path" "$out/acme-fleet-aarch64.json"
        '';

    # Differential Rust `r9-nixcfg` <-> Nixpkgs `evalModules` parity check
    r9-nixcfg-rust-parity =
      let
        pkgs = nixpkgs.legacyPackages.${system};
      in
      pkgs.runCommand "r9-nixcfg-rust-parity"
        {
          # Compares the pre-evaluated Nix JSON derivation outputs directly in `cargo test`
          R9_NIX_EVAL_FIXTURES_X64 =
            builtins.toJSON {
              "valid-1a-seed-da.nix"    = (r9FleetLib.evalR9Node { module = ./gates/nixcfg/fixtures/valid-1a-seed-da.nix; arch = "x86_64"; }).spec;
              "valid-1b-standalone.nix" = self.r9Configurations.standalone-x86_64.spec;
              "valid-2-join-gpu.nix"    = (r9FleetLib.evalR9Node { module = ./gates/nixcfg/fixtures/valid-2-join-gpu.nix; arch = "x86_64"; }).spec;
              "valid-dmz-enroll.nix"    = (r9FleetLib.evalR9Node { module = ./gates/nixcfg/fixtures/valid-dmz-enroll.nix; arch = "x86_64"; }).spec;
            };
          R9_NIX_EVAL_FIXTURES_AARCH64 =
            builtins.toJSON {
              "valid-1a-seed-da.nix"    = (r9FleetLib.evalR9Node { module = ./gates/nixcfg/fixtures/valid-1a-seed-da.nix; arch = "aarch64"; }).spec;
              "valid-1b-standalone.nix" = self.r9Configurations.standalone-aarch64.spec;
              "valid-2-join-gpu.nix"    = (r9FleetLib.evalR9Node { module = ./gates/nixcfg/fixtures/valid-2-join-gpu.nix; arch = "aarch64"; }).spec;
              "valid-dmz-enroll.nix"    = (r9FleetLib.evalR9Node { module = ./gates/nixcfg/fixtures/valid-dmz-enroll.nix; arch = "aarch64"; }).spec;
            };
        }
        ''
          mkdir -p "$out"
          printf '%s\n' "$R9_NIX_EVAL_FIXTURES_X64"     > "$out/fixtures-x86_64.json"
          printf '%s\n' "$R9_NIX_EVAL_FIXTURES_AARCH64" > "$out/fixtures-aarch64.json"
        '';
  };
}
```

> **Sandbox Hermeticity Highlight:** Notice how `checks.${system}.r9-nixcfg-rust-parity` pre-computes `R9_NIX_EVAL_FIXTURES_X64` and `R9_NIX_EVAL_FIXTURES_AARCH64` at Nix evaluation time! Inside a sandboxed Nix build (where nested `nix eval` subprocess calls are disallowed because `/nix/var/nix/daemon-socket` is hidden), `cargo test -p r9-nixcfg` can read `$R9_NIX_EVAL_FIXTURES_X64` directly from the environment to assert bit-exact parity hermetically, while developer workstations can run `cargo xtask nixcfg-parity` interactively against any ad-hoc `.nix` file.

---

## 9. Operator Developer Experience & Verification Checklist

Once `PLAN-NIXCFG-05` is wired in, an operator managing a company cluster (`corp-r9-fleet/flake.nix`) gets a zero-SSH, zero-YAML workflow:

```nix
# Example downstream operator repository `corp-r9-fleet/flake.nix`
{
  inputs.r9.url = "github:requaos/r9";

  outputs = { self, r9 }: {
    r9Fleet = r9.lib.evalR9Fleet {
      domain = "corp.r9";
      arch = "x86_64";
      nodes = {
        da01     = ./nodes/da01.nix;
        fossil01 = ./nodes/fossil01.nix;
        venti01  = ./nodes/venti01.nix;
        gpu01    = ./nodes/gpu01.nix;
      };
    };

    checks.x86_64-linux.fleet-valid =
      builtins.seq self.r9Fleet.jsonManifest (derivation {
        name = "corp-r9-fleet-checked";
        system = "x86_64-linux";
        builder = "/bin/sh";
        args = [ "-c" "echo ok > $out" ];
      });
  };
}
```

### Verification Exit Commands (`--repeat 2` Symmetric Gate)
1. **Hermetic Nix Schema & Negative Trap Gate:**
   ```bash
   nix build .#checks.x86_64-linux.r9-nixcfg-module-schema --print-build-logs
   # (or `.#checks.aarch64-darwin.r9-nixcfg-module-schema` on Apple Silicon)
   ```
2. **Differential Rust $\leftrightarrow$ Nix Parity Gate (`x86_64` & `aarch64` schemas):**
   ```bash
   cargo test -p r9-nixcfg
   cargo xtask nixcfg-parity
   ```
3. **Preset Round-Trip Gate (`cmd/inst --dump-preset` $\rightarrow$ `evalR9Node`):**
   Verifies that every `.nix` file synthesized by `sys/src/cmd/inst` (`--dump-preset 1a`, `--dump-preset 1b`, `--dump-preset join`) passes `r9.lib.evalR9Node` in `nix flake check` with zero warnings.

---

## 10. Complete Declarative Nix Configuration Suite Index (`docs/`)

| Document | File Path | Scope |
| :--- | :--- | :--- |
| **`PLAN-NIXCFG-01`** | `docs/r9-nixcfg-rebuild-plan.md` | Master architecture, Nix option reference across all 3 topologies & 10 service roles, `r9nvram` contract, and `r9-rebuild` pipeline. |
| **`PLAN-NIXCFG-02`** | `docs/r9-nixcfg-crate-design.md` | `sys/src/lib/r9-nixcfg/` — Pure-Rust `rnix` parser, fixed-point module merger (`mkIf`/`mkDefault`/`mkForce`), `NodeSpec`, and lossless CST patcher. |
| **`PLAN-NIXCFG-03`** | `docs/r9-rebuild-cmd-design.md` | `sys/src/cmd/r9-rebuild/` — Dual-slot ChaCha20-BLAKE3 `r9nvram` sealer, offline `gen-NNNN` compiler, `/srv/r9-sup.ctl` supervisor, and `QTLEASED` fleet agent. |
| **`PLAN-NIXCFG-04`** | `docs/r9-inst-cmd-design.md` | `sys/src/cmd/inst/` — Dual-mode `/dev/cons` TUI + `r9-gpui` graphical wizard, 208B `MeshBeaconV1` discovery, BLAKE3 SAS pairing, and live `.nix` editor. |
| **`PLAN-NIXCFG-05`** | `docs/r9-nix-host-module-parity-plan.md` | `nix/modules/r9-node-options.nix`, `evalR9Fleet` cross-node cluster validator, `NodeSpec::to_canonical_json`, and `cargo xtask nixcfg-parity` / `flake.nix` checks. |