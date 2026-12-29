# Plan r9 Declarative Nix Configuration (`r9-nixcfg`), Installer (`inst`), and `r9-rebuild` Activation Specification

> **Media-mobility alignment (2026-12-29):** NixOS guest systems for the media program are built by upstream Nix/`nixosSystem`; `r9-nixcfg` consumes a bounded guest/device/storage manifest and is not to be expanded into a second full Nix evaluator as a side effect. The NixOS `/nix/store` is an additive projection beside the existing generation-local `sw/` layout. `flake.nix`, schema, realizer, and shared gate edits follow `.planning/media-mobility/DEPENDENCIES.md` and wait for unrelated active RBAC work to land.

* **Document ID:** `PLAN-NIXCFG-01`
* **Date:** 2026-12-09
* **Status:** Proposed Architecture & Implementation Plan
* **Target Workspace Paths:** `sys/src/lib/r9-nixcfg/`, `sys/src/cmd/r9-rebuild/`, `sys/src/cmd/inst/`, `nix/modules/`
* **Baseline Context:** `requaos/r9` (`libstd_r9` userland -> native static ELF64, `9P2000.aead`, `MeshCert` / `revoked.roar`, BLAKE3 Venti CAS, Snapshot Fossil `QTLEASED`, `#G` VirtIO-GPU Venus, `r9-gpui`, `#V` `r9SL`, `r9-cc`)
* **Governed By:** v3.0 Standing Rules (Closed syscall table, `#![forbid(unsafe_code)]` across all new userland crates, zero `libc` / zero C++ `libnixexpr`, `UNSAFE-AUDIT.md` lockstep, symmetric `x86_64` and `aarch64` gates)

---

## 1. Executive Summary & Architectural Premise

Traditional Plan 9 administration scatters node identity and service topology across imperative files (`/lib/ndb/local`, `/rc/bin/cpurc`, `/rc/bin/termrc`, `/adm/users`, `plan9.ini`, and raw `nvram` sectors). While flexible for single-machine tinkering, imperative scripts drift rapidly across a dynamic multi-node compute mesh and force interactive installation steps that hinder automated provisioning.

Plan r9 unifies **interactive installation**, **unattended headless provisioning**, and **centralized Day-2 fleet management** around a single declarative source of truth: **Nix module expressions (`.nix`) parsed in pure safe Rust via `rnix` (`rowan` Concrete Syntax Trees)**.

1. **Interactive Installer as Configuration Synthesizer (`sys/src/cmd/inst/`):**
   Booting an installation ISO/ramdisk launches an interactive TUI or `r9-gpui` wizard supporting three topology flows:
   * **Scenario 1A — Genesis: Company Seed Domain Authority (`company-seed`):** First node in an enterprise or lab network (`da01`), minting Root Master CA `kid=1` (exported offline) + Day-to-Day Authority `kid=2`, serving `/n/dom/<dom>/`.
   * **Scenario 1B — Genesis: Independent Full-Stack Node (`standalone`):** Personal sovereign workstation or single-node homelab running the entire r9 service stack (`da`, `venti`, `fossil`, `cpu`, `gpu`, `desktop` / `rio`, optional `r9sl`) on one machine—ready to accept joining nodes later with zero reinstall.
   * **Scenario 2 — Join Existing Domain (`join`):** Node joining an existing mesh (`MeshBeaconV1` LAN SAS pairing, `r9join://` HMAC token, or air-gapped `.r9csr`/`.r9join` USB exchange) providing one or more composable service roles.
   Rather than executing ad-hoc shell mutations, `inst` commits its hardware probe and operator choices as clean, comment-preserving `/cfg/r9/hardware.nix` and `/cfg/r9/configuration.nix` files, then invokes `r9-rebuild install`.

2. **Headless Bypass & Centralized Fleet Control (`sys/src/cmd/r9-rebuild/`):**
   Headless nodes (bare-metal PXE, cloud microVMs, or 12-node `minimega` testbeds orchestrated over `/dev/virtio-ports/cc` via `r9-cc`) bypass `cmd/inst` entirely by passing a `.nix` manifest upfront (`plan9.ini` `r9.config=...` or `/n/dom/<dom>/nodes/<sysname>.nix`).

3. **Zero `/nix/store` Symlink Bloat via Venti CAS (`QTIMMUTABLE`) & Namespace Unions:**
   Plan r9 achieves NixOS-grade atomic upgrades and bootloader rollbacks without gigabytes of `/nix/store` symlink farms. System binaries and root trees reside in **Venti** as deduplicated BLAKE3 Merkle trees (`rootfs.vac`), while `/cfg/r9/generations/gen-NNNN/` pins each evaluated configuration AST, `plan9.ini` boot stanza, and supervised daemon manifest.

---

## 2. Workspace Layout & Crate Boundaries

All components compile against `sys/src/libstd_r9/` (`cargo xtask std --arch <x86-64|aarch64>`) into native static ELF64 binaries with `#![forbid(unsafe_code)]` and zero C/C++ dependencies. The kernel loads the linked ELF64 directly; no binary-format conversion is involved.

```text
sys/src/
├── lib/
│   └── r9-nixcfg/                 # Pure-Rust Nix CST parser, module evaluator & lossless emitter
│       ├── Cargo.toml             # Depends strictly on `rnix`, `rowan`, `blake3` (no libc/syn)
│       └── src/
│           ├── lib.rs             # `#![forbid(unsafe_code)]`, public API (`evaluate_node_config`)
│           ├── value.rs           # `NixValue`, `Priority` (mkDefault/Normal/mkForce), source spans
│           ├── parser.rs          # `rnix::Root::parse` wrapper + rich file:line:col diagnostics
│           ├── imports.rs         # Cycle-checked import resolver (local FS, `/n/dom/`, `venti://`)
│           ├── eval.rs            # Bounded fixed-point NixOS module evaluator (`{ config, lib, ... }:`)
│           ├── merge.rs           # Recursive attribute set deep-merge, `mkIf`, `mkMerge`, type checks
│           ├── schema.rs          # Strongly typed `NodeSpec` + cross-role invariant validator
│           └── emit.rs            # Pretty-printer & `rowan` lossless CST patcher for `cmd/inst`
├── cmd/
│   ├── r9-rebuild/                # Declarative state realizer & generation lifecycle manager
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── main.rs            # CLI: `install`, `switch`, `boot`, `test`, `check`, `rollback`
│   │       ├── disk.rs            # Idempotent `disk/prep`, 8 KiB Venti alignment, `flfmt`
│   │       ├── nvram.rs           # `r9nvram` ChaCha20-BLAKE3 AEAD key slab reader/sealer
│   │       ├── join.rs            # Headless `r9join://` token & `.r9join` enrollment driver
│   │       ├── generation.rs      # `/cfg/r9/generations/gen-NNNN/` compiler & `plan9.ini` writer
│   │       ├── supervisor.rs      # Live service diffing, `/srv` & `cmd/beacon` reconciliation
│   │       └── agent.rs           # Optional `QTLEASED` fleet pull watcher on `/n/dom/<dom>/nodes/`
│   └── inst/                      # Interactive TUI + `r9-gpui` installation synthesizer
│       ├── Cargo.toml
│       └── src/
│           ├── main.rs            # Auto-detects `#G` / `rio` (`gpui` mode) vs `#c` console (TUI mode)
│           ├── probe.rs           # Enumerates `/dev/sd*`, `/net/ether*`, `#G`, `#V`, `#A`, LAN beacons
│           ├── wizard.rs          # Deterministic DAG: Topology -> Pairing/CA -> Roles -> Storage -> Review
│           ├── tui.rs             # Raw `/dev/cons` + `/dev/consctl` keyboard wizard
│           └── gui.rs             # `r9-gpui` (`gpui-kit`) graphical wizard with live `.nix` code preview
└── nix/
    └── modules/                   # Host-side Nixpkgs/Flake mirror of the `r9-nixcfg` option schema
        └── r9-node-options.nix    # Enables `nix flake check` cluster validation on Linux/macOS hosts
```

---

## 3. `r9-nixcfg`: Supported Nix Module Language Subset

`r9-nixcfg` uses `rnix` (`v0.11+` / `rowan` `v0.15+`) to parse standard `.nix` files. Because `r9-nixcfg` evaluates OS configuration rather than building software derivations on-node, it implements a **total, terminating, side-effect-free NixOS module subset** with dual compatibility: **every valid `r9-nixcfg` configuration is 100% valid upstream Nix** and can be evaluated on a build host via `flake.nix`.

### 3.1 Supported Syntax & Builtins

| Construct | Syntax Example | Semantics in `r9-nixcfg` |
| :--- | :--- | :--- |
| **Module Function Header** | `{ config, lib, sysname, ... }:` | Pattern-matched lambda accepting standard module args (`config`, `lib`, `nodes`, `arch`). |
| **Imports List** | `imports = [ ./hardware.nix /n/dom/acme.r9/profiles/common.nix ];` | Loads relative paths, mounted `9P2000.aead` `/n/dom/` paths, or content-addressed `/n/venti/<score>` paths (cycle-checked by canonical BLAKE3 content hash). |
| **Recursive & Nested Attrsets** | `services.venti.enable = true;` or `networking = rec { ... };` | Dotted attribute paths desugar identically to nested `{ services = { venti = { enable = true; }; }; }`. |
| **Primitives & Collections** | Booleans, 64-bit Integers, Strings, Paths, `[ lists ]`, `{ sets }` | Strict schema validation at option leaves; `null` represents unset optional fields. |
| **String Interpolation** | `"tcp!*!${toString config.services.venti.port}"` | Evaluates embedded expressions into strings; rejects impure shell backticks. |
| **Local Bindings & Conditionals** | `let port = 564; in ...`, `if cond then a else b` | Lexical scoping with boolean, equality (`==`, `!=`), logical (`&&`, `\|\|`, `!`), and list membership (`builtins.elem`) operators. |
| **Priority & Conditional Combinators** | `lib.mkIf`, `lib.mkMerge`, `lib.mkDefault`, `lib.mkForce`, `lib.optional`, `lib.optionals` | `mkForce` (prio `50`) overrides normal definitions (prio `100`), which override `mkDefault` (prio `1000`), matching NixOS `evalModules` precedence. |

### 3.2 Explicitly Rejected Impure Constructs
To guarantee deterministic evaluation in `< 15 ms` with bounded memory (`<= 8 MiB` heap ceiling) and zero sandbox escapes:
* `builtins.derivation`, `builtins.fetchurl`, `builtins.fetchGit`, and `builtins.exec` return a compile-time `EvalError::ImpureBuiltinUnsupported` pointing to the exact source span.
* Evaluation enforces a maximum recursion depth of `128` frames and `16,384` thunk evaluations, catching infinite `config` self-recursion cleanly (`EvalError::InfiniteRecursion`).
* **Zero inline private keys:** Any string matching raw private key formats or placed in a `*File` / `*Ref` secret option that is not a filesystem path (`/tmp/...`, `/mnt/...`) or `nvram://` URI fails schema validation (`SchemaError::InlineSecretForbidden`).

---

## 4. Complete Plan r9 Nix Option Reference

Every Plan r9 node configuration evaluates against the root module schema defined below.

### 4.1 `system.*` & `boot.*` — Generation Pinning, Kernel & Disk Layout

| Option Path | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `system.stateVersion` | `string` | *(Required)* | Pin format version (e.g., `"2026.12"`) governing on-disk stateful layout migrations (`r9nvram` v1, Venti superblock, Fossil epoch). |
| `system.arch` | `enum ["x86_64" "aarch64"]` | Auto-probed | Target CPU architecture (`x86_64` PC/q35 or `aarch64` virt/arm64). Cross-checked against `/dev/cputype`. |
| `system.rootfsScore` | `null \| string` | Current ISO/boot score | 64-hex-character BLAKE3 Venti `vac` root score mounting immutable `/bin` and `/lib` (`QTIMMUTABLE`). |
| `system.autoUpgrade.enable` | `bool` | `false` | Watch `/n/dom/<domain>/nodes/<sysname>.nix` via `QTLEASED` read lease and auto-run `r9-rebuild switch` on lease invalidation. |
| `system.autoUpgrade.allowReboot` | `bool` | `false` | Permit automatic reboot if a fleet generation changes `boot.kernelParams` or `boot.kernelScore`. |
| `boot.loader.partition` | `path` | `"/dev/sdC0/9fat"` | Bootloader & `plan9.ini` partition (`9fat` on UEFI/BIOS `x86_64` and `aarch64` EFI/DTB boot). |
| `boot.loader.maxGenerations` | `int` | `10` | Number of rollback `[genNNNN]` stanzas retained in `plan9.ini` before garbage-collecting unpinned metadata. |
| `boot.kernelParams` | `list of string` | `[]` | Extra `plan9.ini` key-value arguments (e.g., `["console=0" "baud=115200"]`). |
| `boot.nvram.partition` | `path \| "ram-ephemeral"` | `"/dev/sdC0/r9nvram"` | Partition storing the ChaCha20-BLAKE3 AEAD key slab. Set `"ram-ephemeral"` for diskless stateless `cpu` workers. |
| `boot.nvram.unlockPolicy` | `enum ["passphrase" "platform-seed" "ephemeral" "dual-operator"]` | `"passphrase"` (`1B`), `"platform-seed"` (`2`) | Controls how `boot(8)` unseals `r9nvram` into `factotum`. `"dual-operator"` auto-unlocks node transport keys at boot while requiring an interactive passphrase to unlock `mesh_ca` `!signpriv` on `da01`. |
| `boot.disks.devices` | `attrs of DiskSpec` | `{}` | Declarative partition table synthesized into `hardware.nix` (sizes or `%` allocations for `9fat`, `r9nvram`, `swap`, `fossil`, `arenas*`, `isect*`). |
| `boot.swap.partition` | `null \| path` | `null` | Swap partition bound to `ds/` portable page-out pager (`feat(pageout)`). |

---

### 4.2 `networking.*` — Node Identity, Interfaces & Transport Policy

| Option Path | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `networking.sysname` | `string` | *(Required)* | Plan 9 `/dev/sysname` host identifier (`1..63` `[a-z0-9-]`), used in `MeshCert` principal naming and `/n/dom/<domain>/nodes/<sysname>.nix`. |
| `networking.domain` | `string` | *(Required)* | Cryptographic mesh domain name (e.g., `"acme.r9"`, `"glenda.r9"`). Hashed via BLAKE3 (`domain_hash`) into `MeshCert` and `MeshBeaconV1`. |
| `networking.interfaces.<name>.mac` | `null \| string` | `null` | Optional hardware MAC pin binding `/net/etherN` deterministically across multi-NIC VLANs (e.g., Storage VLAN 10 vs. Mesh VLAN 20). |
| `networking.interfaces.<name>.ipv4` | `enum ["dhcp" "none"] \| CidrSpec` | `"dhcp"` | IPv4 configuration (`"dhcp"`, `"none"`, or `{ address = "10.20.0.4/24"; gateway = "10.20.0.1"; }`). |
| `networking.interfaces.<name>.ipv6LinkLocal` | `bool` | `true` | Enable IPv6 link-local addressing + `[ff02::9:9]!9999` multicast `MeshBeaconV1` discovery on this interface. |
| `networking.interfaces.<name>.meshRole` | `enum ["internal" "storage" "display" "public-dmz"]` | `"internal"` | Governs `Noise_IKpsk2` PSK enforcement and `beacon` emission (`"public-dmz"` disables multicast beacons and uses zero-PSK public ingress). |
| `networking.requireNoLegacy` | `bool` | `true` | Enforce `rfork(RFNOLEGACY)` across system daemons so no cleartext `9P2000`/`9P2000.L` fallback is permitted unless `services.legacyGateway.enable = true` or `services.r9sl.enable = true` (scoped solely to VMM). |

---

### 4.3 `mesh.*` — Topology Mode (`authority` vs. `join`), Discovery & Group Registry

*Constraint:* Exactly **one** of `mesh.authority.enable` or `mesh.join.enable` MUST evaluate to `true` (unless `mesh.offlineUnjoined = true` for an air-gapped recovery shell).

#### `mesh.authority.*` (Scenarios 1A & 1B)

| Option Path | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `mesh.authority.enable` | `bool` | `false` | Configure this node as a Domain Authority serving `/n/dom/<domain>/` and signing `MeshCert` / `revoked.roar` artifacts. |
| `mesh.authority.mode` | `enum ["company-seed" "standalone" "subordinate-enroll"]` | `"standalone"` | **`"company-seed"` (1A):** Mints Root `kid=1` (prompts offline export & local wipe) + active Sub-CA `kid=2`, plus cluster `!psk`.<br>**`"standalone"` (1B):** Keeps `kid=1` sealed in local `r9nvram` and mints self `0x07` (`NODE \| USER \| AUTHORITY`, `groups = u64::MAX`) cert.<br>**`"subordinate-enroll"`:** DMZ onboarding authority holding an attenuated `0x05` cert scoped strictly to `attenuatedGroupsMask`. |
| `mesh.authority.rootCaPub` | `null \| string` | Auto-filled at genesis | 64-hex-char Ed25519 public key pin of `kid=1`. Written back to `configuration.nix` by `inst` / `r9-rebuild install` upon genesis. |
| `mesh.authority.activeSigningKid` | `int` | `2` (`company-seed`), `1` (`standalone`) | `kid` loaded into `factotum` (`proto=mesh_ca`) for day-to-day node approvals and CRL refresh signing. |
| `mesh.authority.clusterPskRef` | `null \| string` | `"nvram://cluster-psk"` | Reference to 32-byte internal `Noise_IKpsk2` pre-shared key (`null` disables cluster PSK requirement). |
| `mesh.authority.crlValidityHours` | `int` | `168` (7 days) | Refresh window before `domd` automatically increments `crl_seq` and re-signs `/n/dom/<domain>/revoked.roar`. |
| `mesh.authority.groups` | `attrs of int (0..63)` | `{ wheel = 0; compute = 1; storage = 2; gpu = 3; members = 4; }` | Symbolic-to-bit-index registry mapping human group names in `.nix` files to 64-bit `MeshCert.groups` bitmasks (`1u64 << bit`). |
| `mesh.authority.fleetNodesDir` | `null \| path` | `"/cfg/fleet/nodes"` (`company-seed`), `null` (`standalone`) | Directory exported under `/n/dom/<domain>/nodes/` containing centralized `<sysname>.nix` definitions for the cluster. |

#### `mesh.join.*` (Scenario 2)

| Option Path | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `mesh.join.enable` | `bool` | `false` | Configure this node to enroll into an existing domain authority rather than minting a new root CA. |
| `mesh.join.authorityEndpoints` | `list of string` | `["ff02::9:9!9999" "239.9.9.9!9999"]` | Unicast `ip:port` or multicast discovery addresses used during initial bootstrap and `/n/dom/<domain>` mounting. |
| `mesh.join.rootCaPub` | `string` | *(Required for headless)* | 64-hex-char Ed25519 `kid=1` public key pin of the target domain (verified before accepting `.r9join` credentials). |
| `mesh.join.enrollmentMethod` | `enum ["interactive-sas" "token-file" "offline-bundle"]` | `"interactive-sas"` | **`"interactive-sas"`:** Displays 8-hex BLAKE3 SAS code for `domctl approve` on `da01`.<br>**`"token-file"`:** Headless enrollment using single-use HMAC token at `tokenFile`.<br>**`"offline-bundle"`:** Reads pre-signed `.r9join` bundle from `bundleFile`. |
| `mesh.join.tokenFile` | `null \| path` | `null` | Ephemeral file path (e.g., `/tmp/bootstrap.r9tok`) consumed once during `r9-rebuild install` and immediately zeroized/unlinked. |
| `mesh.join.bundleFile` | `null \| path` | `null` | Path to offline `.r9join` bundle (e.g., `/n/usb/gpu04.r9join`). |
| `mesh.join.requestedGroups` | `list of string \| string` | `[]` | Group names (or `"0x..."` hex bitmask) requested in the node's CSR during enrollment. |

#### `mesh.discover.*`

| Option Path | Type | Default | Description |
| :--- | :--- | :--- | :--- |
| `mesh.discover.enable` | `bool` | `true` | Run `cmd/discover` to validate `MeshBeaconV1` frames, maintain 30s/330s replica health state, and populate `/srv/<node>_<class>_<inst>`. |
| `mesh.discover.autoMountDom` | `bool` | `true` | Automatically keep `/n/dom/<domain>` mounted from healthy `dom:authority` replicas for hot `revoked.roar` CRL updates. |

---

### 4.4 `services.*` — Composable Service Role Modules

Every service role can be toggled independently on either a **Standalone Node (1B)** or a **Joining Node (2)** (and even co-located on a Seed DA if desired).

#### 1. `services.venti.*` — Immutable BLAKE3 CAS Archival Storage
* `enable` (`bool`, default `false`): Format (on `install`) and run `venti/venti` CAS arena server.
* `listenAddr` (`string`, default `"tcp!*!17034"`): Listener address for Venti / `9P2000.aead` immutable score reads.
* `arenas` (`list of path`, required if enabled): Raw 8 KiB-aligned NVMe/blk arena partitions (e.g., `["/dev/nvme0n1/arenas0"]`).
* `index` (`list of path`, required if enabled): Index section partitions (`isect`, sized at $\ge 5\%$ of total `arenas` capacity).
* `bloomMiB` (`int`, default `256`): RAM allocated to the Venti TPHT / Bloom filter index cache.
* `compression` (`enum ["zstd:1" "zstd:3" "zstd:9" "none"]`, default `"zstd:3"`): Block compression tier.
* `beacon` (`{ enable = true; instance = "main"; requiredGroups = []; tags = ["blake3" "zstd"]; }`): Controls `cmd/beacon -r venti:<instance>`.

#### 2. `services.fossil.*` — Mutable Snapshot Filesystem & `QTLEASED` Coordinator
* `enable` (`bool`, default `false`): Format (on `install` via `flfmt`) and launch Snapshot Fossil on port `564`.
* `partition` (`path`, required if enabled): Local write-buffer block partition (e.g., `"/dev/nvme0n1/fossil"`).
* `ventiTarget` (`enum ["local" "discover" "none"] | string`, default `"local"` if `services.venti.enable` else `"discover"`): Binds archival snapshots to localhost Venti, dynamically discovered `/srv/*_venti_main`, an explicit endpoint, or standalone buffer-only mode (`"none"`).
* `snapshotInterval` (`string`, default `"15m"`): Ephemeral-to-archival Venti `vac` checkpoint cadence (`"none"` disables periodic archival).
* `listenAddr` (`string`, default `"tcp!*!564"`): `9P2000.aead` listener serving `QTLEASED` cache-coherent files and `BulkPage` zero-copy reads.
* `beacon` (`{ enable = true; instance = "main"; requiredGroups = []; tags = ["qtleased" "bulkpage"]; }`).

#### 3. `services.cpu.*` — Compute Worker & Live Process Migration (`migd`)
* `enable` (`bool`, default `false`): Export compute namespace via `exportfs` (`9P2000.aead`) on port `564` and advertise `cpu:worker`.
* `exportRoot` (`path`, default `"/"`): Root subtree exported to authorized mesh peers.
* `requiredGroups` (`list of string`, default `["compute"]`): Group mask enforced by `Noise_IKpsk2` + `EXT_CAP_TOKEN` on ingress.
* `migration.enable` (`bool`, default `true`): Launch `sys/src/cmd/migd/` and emit `beacon -r cpu:mig` (`arch=<arch>,cores=<n>,ram=<mib>`) for ADR-008 live process / `#G` / `#V` mobility.
* `migration.maxConcurrentIn` (`int`, default `4`): Maximum simultaneous incoming pre-copy `AeadStageTable` sessions.

#### 4. `services.gpu.*` — `#G` VirtIO-GPU Venus Compute & Remote Acceleration
* `enable` (`bool`, default `false`): Export `/dev/gpu` (`#G` Venus Capability Set 4) over `9P2000.aead` for distributed `r9-infer` and remote rendering.
* `devices` (`list of int`, default `[0]`): Physical/VirtIO `#G` adapter indices exposed.
* `headless` (`bool`, default `!config.services.desktop.enable`): Tags beacon `headless` vs. `display-shared`.
* `requiredGroups` (`list of string`, default `["gpu"]`): Group mask guarding `/dev/gpu` capability minting (e.g., `0x0008` / `0x0004`).
* `inferDaemon.enable` (`bool`, default `false`): Pre-launch `r9-infer` pipeline worker stage listening for `Tstream` `P0_CONTROL` activation rings.

#### 5. `services.desktop.*` — Interactive Graphical Terminal (`rio`, `r9-gpui`, `vdbar`, `acme`)
* `enable` (`bool`, default `false`): Boot into graphical `termrc` mode on local `#G` + `/dev/draw`, `/dev/mouse`, and `/dev/cons`.
* `windowManager` (`enum ["rio-gpui"]`, default `"rio-gpui"`): Starts `sys/src/cmd/rio/` (`r9-gpui` desktop compositor + `/dev/wsys` + `/dev/wsys/vdesk`).
* `vdbar.enable` (`bool`, default `true`): Dock `sys/src/cmd/vdbar/` top virtual-desktop bar (`strut top 28`) with automatic `/srv/*_rio_*` remote peer discovery.
* `vdbar.localWorkspaces` (`int`, default `4`): Initial local virtual desktop slots (`1..N`).
* `autoLaunch` (`list of string`, default `["acme"]`): Applications spawned on workspace 1 after `rio` posts `/srv/rio`.
* `exportRemoteRio` (`bool`, default `false`): Advertise `beacon -r rio:<sysname>` so authorized peers can project this desktop into `vdbar` over `9P2000.aead` `RRF1`/`RRI1` streams.
* `plumber.enableR9Enroll` (`bool`, default `true`): Wire `.r9enroll` external community/company HTTPS onboarding rules into `plumber`.

#### 6. `services.audio.*` — `#A` Network-Unified Synchronized Audio
* `enable` (`bool`, default `config.services.desktop.enable`): Initialize `/dev/audio` and `/dev/audioctl` (`48 kHz` stereo PCM).
* `exportSink` (`bool`, default `false`): Advertise `beacon -r audio:<instance>` so `audiomux` / `syncplay` can stream phase-aligned audio over `9P2000.aead`.
* `instance` (`string`, default `config.networking.sysname`): Logical room/seat name (e.g., `"desk"`, `"livingroom"`).
* `hwDelayMs` (`int`, default `12`): Calibrated DAC buffer latency published in the beacon tag (`delay_hw=12ms`).

#### 7. `services.r9sl.*` — `#V` Plan r9 Subsystem for Linux (Seamless Wayland MicroVM)
* `enable` (`bool`, default `false`): Launch `user/r9sl` over `/dev/vm` (`#V`), mounting the Linux guest at `/n/linux` and bridging Wayland windows via `r9-waybridge` into `rio`.
* `vcpus` (`int`, default `4`): Allocated hardware-virtualized guest vCPUs (VMX/SVM on `x86_64`, EL2 on `aarch64`).
* `memoryMiB` (`int`, default `4096`): Shared guest physical memory (`segattach(SG_SHARED)`).
* `kernel` (`path`, default `"/boot/linux/bzImage"` on `x86_64`, `"/boot/linux/Image"` on `aarch64`): Unmodified Linux guest kernel image (can point to Venti `/n/venti/<score>`).
* `initramfs` (`path`, default `"/boot/linux/initramfs-waybridge.cpio.zst"`): Guest initramfs bundling `r9-waybridge` (`smithay` Venus proxy) and guest 9P vsock server.
* `sharedMounts` (`attrs of path`, default `{ r9host = "/usr"; }`): Host paths exported into Linux via `virtio-9p` (`9P2000.L` scoped strictly inside the `r9sl` VMM process).
* `seamlessWayland` (`bool`, default `true`): Enable per-window `xdg_toplevel` -> `/dev/wsys/new` zero-copy `#G` Venus host-VRAM compositing.

#### 8. `services.dmz.*` — Public Onboarding, Web Ingress & Edge Gateway Roles
* `web.enable` (`bool`, default `false`): Sandboxed `RFNAMEG | RFNOLEGACY` HTTPS WebPKI front-end carrying zero mesh signing keys.
* `enroll.enable` (`bool`, default `false`): Public `.r9enroll` issuer; requires `mesh.authority.mode = "subordinate-enroll"` and `attenuatedGroups = ["members"]` (`0x0010`), mathematically incapable of minting internal company group bits.
* `edge.enable` (`bool`, default `false`): Public `exportfs` listener on port `564` accepting `psk = [0u8; 32]` strictly for `requiredGroups = ["members"]` into an isolated DMZ namespace chroot.

#### 9. `services.ccAgent.*` — `minimega` / Testbed Control Responder (`r9-cc`)
* `enable` (`enum ["auto" "always" "never"]`, default `"auto"`): `"auto"` starts `/bin/r9-cc /dev/virtio-ports/cc` whenever VirtIO multiport `org.sandia.minimega.cc` is enumerated by `#v` (`port/src/devvirtioport.rs`).

#### 10. `users.principals.*` — Local Operators & Persona Bindings
* `users.principals.<name>.uid` (`int`, required): Dense 32-bit `principal_uid` matching `MeshCert.principal_uid` (indexed by `revoked.roar`).
* `users.principals.<name>.groups` (`list of string`, default `[]`): Symbolic groups from `mesh.authority.groups`.
* `users.principals.<name>.home` (`path`, default `"/usr/${name}"`): Home directory created on Fossil during `install` / `switch`.

---

## 5. Canonical Configuration Examples Across All Three Topologies

### 5.1 Scenario 1A — First Node in Company Network (`da01.acme.r9`)

```nix
# /cfg/r9/configuration.nix
{ config, lib, ... }:
{
  imports = [ ./hardware.nix ];

  networking = {
    sysname = "da01";
    domain = "acme.r9";
    interfaces.ether0 = {
      ipv4 = { address = "10.20.0.2/24"; gateway = "10.20.0.1"; };
      meshRole = "internal";
    };
  };

  boot.nvram.unlockPolicy = "dual-operator";

  mesh.authority = {
    enable = true;
    mode = "company-seed";
    # Root kid=1 minted at install and backed up offline; kid=2 signs daily joins & CRLs
    activeSigningKid = 2;
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    clusterPskRef = "nvram://acme.r9/cluster-psk";
    fleetNodesDir = "/cfg/fleet/nodes";
    groups = {
      wheel   = 0; # 0x0001
      compute = 1; # 0x0002
      storage = 2; # 0x0004
      gpu     = 3; # 0x0008
      members = 4; # 0x0010 (DMZ public onboarding ceiling)
    };
  };

  users.principals.glenda = {
    uid = 1001;
    groups = [ "wheel" "compute" "storage" "gpu" ];
  };

  system.stateVersion = "2026.12";
}
```

### 5.2 Scenario 1B — Independent Full-Stack Single Node (`desk.glenda.r9`)

```nix
# /cfg/r9/configuration.nix
{ config, lib, ... }:
{
  imports = [ ./hardware.nix ];

  networking = {
    sysname = "desk";
    domain = "glenda.r9";
    interfaces.ether0.ipv4 = "dhcp";
  };

  boot.nvram.unlockPolicy = "passphrase";

  # Full sovereign Domain Authority locally: adding a laptop later uses Scenario 2 (Join)
  mesh.authority = {
    enable = true;
    mode = "standalone";
    activeSigningKid = 1;
    rootCaPub = "3a92b10c44e87d12f009a8b7c6d5e4f312233445566778899aabbccddeeff001";
  };

  services = {
    venti = {
      enable = true;
      arenas = [ "/dev/nvme0n1/arenas0" ];
      index  = [ "/dev/nvme0n1/isect0" ];
      compression = "zstd:3";
    };

    fossil = {
      enable = true;
      partition = "/dev/nvme0n1/fossil";
      ventiTarget = "local";
      snapshotInterval = "15m";
    };

    cpu.enable = true;
    gpu.enable = true;

    desktop = {
      enable = true;
      vdbar = { enable = true; localWorkspaces = 4; };
      autoLaunch = [ "acme" ];
    };

    audio = {
      enable = true;
      exportSink = true;
      instance = "desk";
    };

    r9sl = {
      enable = true;
      vcpus = 4;
      memoryMiB = 4096;
      seamlessWayland = true;
    };
  };

  users.principals.glenda = {
    uid = 1000;
    groups = [ "wheel" "compute" "storage" "gpu" ];
  };

  system.stateVersion = "2026.12";
}
```

### 5.3 Scenario 2 — Joining an Existing Domain (Headless Storage + GPU Compute Worker)

```nix
# /cfg/r9/configuration.nix (or /n/dom/acme.r9/nodes/gpu04.nix)
{ config, lib, ... }:
{
  imports = [
    ./hardware.nix
    /n/dom/acme.r9/profiles/datacenter-common.nix
  ];

  networking = {
    sysname = "gpu04";
    domain = "acme.r9";
    interfaces.ether0 = { ipv4 = "dhcp"; meshRole = "storage"; };
    interfaces.ether1 = { ipv4 = "dhcp"; meshRole = "internal"; };
  };

  boot.nvram.unlockPolicy = "platform-seed";
  system.autoUpgrade.enable = true; # Watches /n/dom/acme.r9/nodes/gpu04.nix via QTLEASED

  mesh.join = {
    enable = true;
    authorityEndpoints = [ "10.20.0.2:564" "ff02::9:9!9999" ];
    rootCaPub = "8f1c4d902b7e61a3c5d8091f2a4b6c8d0e1f2a3b4c5d6e7f8091a2b3c4d5e6f7";
    enrollmentMethod = "token-file";
    tokenFile = "/tmp/bootstrap.r9tok";
    requestedGroups = [ "compute" "storage" "gpu" ];
  };

  services = {
    venti = {
      enable = true;
      arenas = [ "/dev/nvme0n1/arenas0" "/dev/nvme1n1/arenas0" ];
      index  = [ "/dev/nvme0n1/isect0" ];
      beacon.tags = [ "blake3" "zstd" "tier=nvme" ];
    };

    cpu = {
      enable = true;
      migration.enable = true;
    };

    gpu = {
      enable = true;
      headless = true;
      requiredGroups = [ "gpu" ];
      inferDaemon.enable = true;
    };
  };

  system.stateVersion = "2026.12";
}
```

---

## 6. Cross-Role Validation Guardrails (`r9-nixcfg/src/schema.rs`)

Before `r9-rebuild` touches any disk sector, `factotum` key, or running daemon, `NodeSpec::validate()` enforces seven static invariants:

1. **Mutual Exclusion of Genesis vs. Join:** `mesh.authority.enable && mesh.join.enable` is a hard error (`E_TOPOLOGY_CONFLICT`).
2. **Fossil Archival Dependency Check:** If `services.fossil.enable == true` and `services.fossil.ventiTarget == "local"`, `services.venti.enable` MUST be `true` (`E_FOSSIL_MISSING_LOCAL_VENTI`). If `ventiTarget == "discover"` during `install` and no `/srv/*_venti_*` beacon is visible, `r9-rebuild` emits a structured warning and requires `--allow-pending-venti` or interactive confirmation.
3. **Venti Index-to-Arena Ratio & 8 KiB Alignment:** Validates `hardware.nix` partition sizes so `sum(index) >= 0.05 * sum(arenas)` and all offsets align to `8192` bytes.
4. **DMZ Authority Attenuation Invariant:** If `services.dmz.enroll.enable == true`, `mesh.authority.mode` MUST be `"subordinate-enroll"` and its permitted group mask MUST NOT intersect `wheel`, `compute`, `storage`, or `gpu` (`E_DMZ_PRIVILEGE_LEAK`).
5. **`RFNOLEGACY` Containment:** Enabling `networking.requireNoLegacy = true` simultaneously with `services.r9sl.enable = true` is permitted *only* because `r9sl` scopes `9P2000.L` in-process over `virtio-9p`; enabling global `services.legacyGateway.enable = true` alongside `networking.requireNoLegacy = true` fails validation unless explicit `allowedSubtrees` are declared.
6. **Hardware Capability Presence (Live Check Mode):** On target hardware (`install` / `switch`), `services.r9sl.enable` verifies `/dev/vm/ctl` (`#V`) exists, and `services.gpu.enable` or `services.desktop.enable` verifies `/dev/gpu` (`#G`) exists. (`r9-rebuild check --offline` skips `/dev` probes for host CI).
7. **Zero Inline Secrets:** Rejects hex keys in any non-public attribute; `rootCaPub` must be exactly 64 lowercase hex digits (32-byte Ed25519 public key).

---

## 7. `r9nvram` Sealed Key Slab Specification (`r9-rebuild/src/nvram.rs`)

Because `.nix` configurations live in Git and `/n/dom/`, cryptographic secrets reside exclusively in the `r9nvram` raw disk partition (4 MiB default, dual A/B transactional slots for power-fail atomic key rotation) and are loaded straight into a hardened `factotum` (`noswap`, `private`, `RFNOLEGACY`).

### 7.1 Binary Layout of `r9nvram` (Slot A at `0x000000`, Slot B at `0x200000`)

```text
Offset   Size    Field               Description
------   ----    -----               -----------
0..8     8 B     magic               *b"R9NVRAM1"
8..16    8 B     tx_seq              Monotonic u64 commit counter (higher valid MAC wins)
16..20   4 B     unlock_policy       1=Passphrase(Argon2id), 2=PlatformSeed, 3=DualOperator
20..24   4 B     ciphertext_len      Byte length of primary sealed factotum payload (<= 65536)
24..56   32 B    kdf_salt            Random 256-bit salt for Argon2id / HKDF-BLAKE3
56..80   24 B    nonce_primary       XChaCha20 / ChaCha20 nonce for primary payload
80..112  32 B    mac_primary         Keyed BLAKE3 tag over header[0..80] || primary_ciphertext
112..N   var     primary_ciphertext  ChaCha20-encrypted newline-delimited `factotum` `ctl` lines:
                                     • key proto=mesh_ca dom=<dom> kid=1 pub=<64-hex>
                                     • key proto=noise_ik dom=<dom> user=<sys> !priv=<64-hex> !psk=<64-hex> cert=<304-hex>
                                     • key proto=beacon_sig dom=<dom> serial=<u32> !signpriv=<64-hex>
```

* **`DualOperator` Secondary Vault (Offset `0x100000` within slot):** When `boot.nvram.unlockPolicy = "dual-operator"` (Scenario 1A `da01`), the node's `noise_ik` and `beacon_sig` keys live in `primary_ciphertext` so `da01` can reboot unattended after a power outage and continue serving `/n/dom/acme.r9/revoked.roar`, while `key proto=mesh_ca dom=acme.r9 kid=2 !signpriv=...` is sealed under a separate operator passphrase unlocked on demand via `domctl unlock`.

---

## 8. `r9-rebuild` Activation Pipeline & Subcommands

`sys/src/cmd/r9-rebuild/` is the single state-realization engine invoked by `cmd/inst`, human operators, `r9-cc`, and the `QTLEASED` auto-upgrade watcher.

### 8.1 CLI Surface

```text
r9-rebuild check    [--config /cfg/r9/configuration.nix] [--offline]
r9-rebuild install  [--config /tmp/install.nix] [--yes]
r9-rebuild switch   [--config /cfg/r9/configuration.nix]
r9-rebuild test     [--config /cfg/r9/configuration.nix] [--revert-after 120s]
r9-rebuild boot     [--config /cfg/r9/configuration.nix]
r9-rebuild rollback [--to <gen-id>]
```

### 8.2 Step-by-Step Pipeline Execution

```text
┌────────────────────────────────────────────────────────────────────────────┐
│ Phase 1: Parse, Import Resolution & Fixed-Point Evaluation (`r9-nixcfg`)   │
│  • Parse entry `.nix` via `rnix`, resolve local / `/n/dom` / Venti imports │
│  • Compute `config` fixpoint, apply `mkIf`/`mkForce`/`mkDefault` priorities│
│  • Deserialize & validate `NodeSpec`; compute 32B `gen_digest = BLAKE3`    │
└─────────────────────────────────────┬──────────────────────────────────────┘
                                      ▼
┌────────────────────────────────────────────────────────────────────────────┐
│ Phase 2 (`install` only): Cryptographic Genesis / Mesh Join & Disk Prep    │
│  • 1A (`company-seed`): Mint Root `kid=1` + Sub-CA `kid=2` + `!psk`;       │
│    export encrypted `kid=1` backup & zeroize `kid=1` `!signpriv` in RAM    │
│  • 1B (`standalone`): Mint personal `kid=1` + self `0x07` `MeshCert`       │
│  • 2 (`join`): Generate local X25519 + Ed25519 keys in `factotum`; run     │
│    SAS pairing, `r9join://` HMAC token exchange, or `.r9join` ingest       │
│  • Partition disks (`boot.disks`), seal `r9nvram` Slot A, format Venti/    │
│    Fossil (`flfmt`), unpack OS tree from local ISO or mesh Venti `vac`     │
└─────────────────────────────────────┬──────────────────────────────────────┘
                                      ▼
┌────────────────────────────────────────────────────────────────────────────┐
│ Phase 3: Generation Bundle Compilation (`/cfg/r9/generations/gen-NNNN/`)   │
│  • Write self-contained `evaluated.nix` (all remote imports frozen inline!)│
│  • Write `rootfs.vac` score pin & `service.manifest` (deterministic table  │
│    of supervised daemons, argv<=128B checked, env, & `cmd/beacon` records) │
│  • Atomically update `[genNNNN]` stanzas in `9fat/plan9.ini` (`boot`/`sw`) │
└─────────────────────────────────────┬──────────────────────────────────────┘
                                      ▼
┌────────────────────────────────────────────────────────────────────────────┐
│ Phase 4 (`switch` / `test`): Live Zero-Downtime Service Reconciliation     │
│  • Diff active `/srv/r9-sup/current.manifest` vs `gen-NNNN/service.manifest`│
│  • Reconcile `/dev/sysname`, IP interfaces, and `/n/dom/<dom>` mounts      │
│  • Keep unchanged services (`venti`, `fossil`, `exportfs`, `rio`) running  │
│    with zero FID disruption; stop removed roles; spawn added roles +       │
│    `cmd/beacon` heartbeats; update `/cfg/r9/current` generation pointer    │
│  • If `test` mode: arm watchdog timer; auto-revert if `r9-rebuild confirm` │
│    is not received within `--revert-after` (protects remote mesh pushes!)  │
└────────────────────────────────────────────────────────────────────────────┘
```

### 8.3 Why Freezing `evaluated.nix` Inside Each Generation Matters
When a joining node imports `/n/dom/acme.r9/profiles/datacenter-common.nix` over the network, what happens if the node reboots during a campus power restoration *before* `da01` is back online? Because Phase 3 serializes the fully resolved, import-inlined `evaluated.nix` and `service.manifest` locally inside `/cfg/r9/generations/gen-NNNN/`, **every booted generation is 100% self-sufficient offline** and never blocks early boot on a remote `/n/dom` import.

### 8.4 Respecting Plan r9's 128-Byte `exec` Argv Ceiling
Per `STATE.md` / ADR-008 Section 4.1, r9's kernel `exec` caps individual `argv` elements at 128 bytes. `r9-rebuild`'s `service.manifest` compiler statically verifies every synthesized daemon argument (`<= 96` bytes) and passes structured per-service configs via `/cfg/r9/generations/gen-NNNN/svc/<name>.cfg` files rather than oversized CLI flags.

---

## 9. Interactive Installer (`sys/src/cmd/inst/`) State Machine & Lossless Nix Emission

`cmd/inst` runs identically over a serial UART / VGA text console (TUI mode, e.g., headless server rack or `aarch64` `virt` console) and inside a graphical framebuffer (`r9-gpui` mode using `gpui-kit` cards, checkboxes, and code preview editor).

### 9.1 Wizard Screens
1. **Welcome & Mode Selection:**
   * `[1A]` *Initialize New Domain — Company / Cluster Seed Authority (`da01`)*
   * `[1B]` *Initialize Standalone Node — Independent Full Service Stack*
   * `[2]`  *Join Existing Mesh Domain — Select Node Service Roles*
   * *(Also displays a live ticker of any `MeshBeaconV1` domains already heard on `[ff02::9:9]!9999`!)*
2. **Identity & Trust Establishment:**
   * *If 1A:* Prompts domain name (`acme.r9`), `sysname` (`da01`), admin principal (`glenda`), `dual-operator` passphrase, and guides saving the encrypted Root `kid=1` recovery bundle.
   * *If 1B:* Prompts personal domain (`glenda.r9`), `sysname`, and unified boot/login passphrase.
   * *If 2:* Picks discovered domain (or unicast IP), initiates live 8-hex SAS pairing (or loads USB `.r9join` / `r9join://` token), and confirms group mask granted by `da01`.
3. **Composable Service Role Picker:**
   * Pre-populated by topology preset (`1A` -> `[da]`; `1B` -> `[da, venti, fossil, cpu, gpu, desktop, audio]`; `2` -> empty checkboxes), allowing full customization (`venti`, `fossil`, `cpu`, `gpu`, `desktop`, `audio`, `r9sl`, `dmz.web`, `dmz.enroll`, `dmz.edge`) with real-time dependency hints.
4. **Storage Layout Planner:**
   * Displays probed NVMe/VirtIO-blk drives and auto-calculates 8 KiB-aligned partitions matching the selected roles (e.g., omitting `arenas0`/`isect0` automatically if `venti` is unchecked, or offering diskless `ram-ephemeral` mode if only `cpu` is checked).
5. **Live `.nix` Review & Commit (`r9-nixcfg::emit`):**
   * Renders the exact `/cfg/r9/hardware.nix` and `/cfg/r9/configuration.nix` buffers (in an editable `gpui-kit` `syntect`-highlighted Nix editor pane in GUI mode, or `ed`/pager preview in TUI mode).
   * Clicking **Install** runs `r9-rebuild install --config /tmp/staged/configuration.nix`, streams structured progress bars, verifies local `factotum` + loopback `9P2000.aead` mount health, and reboots cleanly.

---

## 10. Centralized Fleet Operations & Headless Provisioning Flows

### 10.1 Headless First-Boot via `plan9.ini` / PXE / `minimega`
When the initrd `/rc/bin/bootrc` detects `r9.config=` in `/dev/reboot` or `#ec/r9.config` (populated from `plan9.ini` or QEMU `-append`):
* `r9.config=/tmp/install.nix`: Evaluates local initrd/virtio-cc staged file and runs `r9-rebuild install --yes` unattended.
* `r9.config=venti://<64-hex-score>@10.20.0.5:17034`: Fetches immutable Nix config tree from a seed Venti node, pairs using `r9.token=...`, formats disks, and reboots into active service.

### 10.2 Centralized GitOps Fleet Updates Over `/n/dom/<dom>/nodes/`
In a company cluster (`acme.r9`), operators manage the entire 12-to-1,000 node cluster in a single Git repository mounted or replicated onto `da01` / `fossil01` at `/n/dom/acme.r9/`:

```text
/n/dom/acme.r9/
├── revoked.roar                  # O(1) Roaring Bitmap CRL (hot-watched by exportfs/devmnt)
├── peers/                        # Node static public keys & 152B MeshCerts
├── profiles/
│   ├── datacenter-common.nix     # Shared NTP, rootfsScore pin, RFNOLEGACY policy
│   └── gpu-worker.nix            # Standard #G Venus + r9-infer role module
└── nodes/
    ├── da01.nix
    ├── fossil01.nix
    ├── venti01.nix
    └── gpu04.nix                 # Watched via QTLEASED by gpu04's `r9-rebuild agent`
```

1. **Host Pre-Flight Check:** Before committing, the admin runs `nix flake check` (or `cargo xtask nixcfg-check --dir fleet/`) on their workstation to validate every `<sysname>.nix` file and cross-node group reference offline.
2. **Atomic Cluster Rollout:** Updating `/n/dom/acme.r9/nodes/gpu04.nix` on `fossil01` triggers `QTLEASED` lease invalidation on `gpu04`. `gpu04`'s config agent runs `r9-rebuild test --revert-after 60s`, verifies `/n/dom/acme.r9` connectivity remains healthy after switching services, and promotes the generation to `switch` (or automatically rolls back to `gen-N-1` if connectivity drops).

---

## 11. Phased Implementation Roadmap & Symmetric Verification Gates

All phases enforce `#![forbid(unsafe_code)]` and must pass **2x consecutive GREEN** (`--repeat 2`) across both `x86_64` (`q35`) and `aarch64` (`virt`).

| Phase | Deliverable Scope | Target Files | Verification Exit Gate (`xtask` & `gates/`) |
| :--- | :--- | :--- | :--- |
| **Phase NIX.1** | **`r9-nixcfg` Parser, Evaluator & Emitter:** `rnix` CST parser, fixed-point module evaluator (`imports`, `let`, `mkIf`, `mkDefault`, `mkForce`, `mkMerge`), `NodeSpec` validator, and lossless CST patcher. | `sys/src/lib/r9-nixcfg/`, `nix/modules/r9-node-options.nix` | 100% pass on 45+ unit & property tests (cycle detection, priority precedence, inline-secret rejection, comment-preserving AST edits) + parity check ensuring `nix eval` and `r9-nixcfg` produce identical JSON normal forms for Scenarios 1A, 1B, and 2. |
| **Phase NIX.2** | **`r9nvram` AEAD Vault & `r9-rebuild` Core:** Dual-slot ChaCha20-BLAKE3 `r9nvram` sealer, `disk/prep` + `flfmt` driver, generation compiler (`gen-NNNN`), `plan9.ini` rollback writer, and live daemon/beacon supervisor diffing. | `sys/src/cmd/r9-rebuild/` | Single-VM QEMU gate (`x86_64` & `aarch64`): headless `r9-rebuild install` of Scenario 1B (`standalone`), cold reboot into sealed `r9nvram`, live `r9-rebuild switch` toggling `services.gpu.enable`, and `r9-rebuild rollback` verification. |
| **Phase NIX.3** | **Interactive Installer (`cmd/inst` TUI + `r9-gpui`):** Hardware prober, LAN `MeshBeaconV1` passive listener, SAS pairing client, TUI + `gpui-kit` wizard screens, and live `.nix` code review/editor pane. | `sys/src/cmd/inst/` | Automated scripted console TUI install gate on `x86_64` and `aarch64` + `r9-gpui` headless Venus render smoke gate verifying synthesized `/cfg/r9/{hardware,configuration}.nix` re-parses cleanly and boots into `rio`. |
| **Phase NIX.4** | **12-Node `minimega` Declarative Fleet Gate:** Replace imperative `domctl` shell bootstrap in `cluster_topology.mm` with declarative `.nix` manifests pushed over `r9-cc`, plus `QTLEASED` fleet pull & watchdog auto-revert test. | `gates/minimega/fleet_nix/`, `xtask/src/test_nixcfg.rs` | `da01` boots Scenario 1A; `fossil01`, `venti01..03`, `cpu01..06`, `term01..02` join autonomously via Scenario 2 `.nix` + `r9join://` tokens; breaking a network route in `cpu02.nix` via `/n/dom/` triggers `r9-rebuild test` watchdog rollback within 15s with zero operator intervention. |

---

## 12. Standing Rules & Audit Compliance Checklist

* **Closed Syscall Table:** `0` syscalls added (`r9-nixcfg`, `r9-rebuild`, and `inst` operate strictly over standard `libstd_r9` file I/O, `/dev/sd*`, `/mnt/factotum/ctl`, `/srv`, and `#|`).
* **Zero `unsafe` Footprint:** `#![forbid(unsafe_code)]` at crate root of `r9-nixcfg`, `r9-rebuild`, and `inst`; `0` new entries required in `UNSAFE-AUDIT.md`.
* **Zero `libc` / Zero C++ `libnixexpr`:** Pure Rust `rnix` + `rowan` + `blake3`; compiles to native static ELF64 via `cargo -Zbuild-std` + `rust-lld`, which the kernel loads directly.
* **128-Byte `exec` Argv Invariant:** Enforced statically during `service.manifest` generation in `r9-rebuild`.
* **Cross-Architecture Parity:** Identical option schema, `r9nvram` binary endianness (little-endian), and `xtask` verification gates on `x86_64` and `aarch64`.