# `inst` — dual-mode configuration synthesizer and installer design

> **Status:** Current implementation design for the first-boot installer under `sys/src/libstd_r9/examples/inst/`. Host tests and composed host seams are implemented; QEMU guest acceptance and bare-metal Raspberry Pi evidence remain pending.
> **Verified against:** 2026-12-28 canonical mesh/RBAC cutover source.
> **Scope:** Installer crate architecture, boot-generation routing, wizard/state model, hardware/storage planning, networking/package staging, desktop/layout preview, canonical mesh identity staging, frontends, and factory-reset handoff. Operator procedures and acceptance evidence are in [installer README](installer/README.md), [mesh enrollment and r9term](installer/mesh-enrollment-and-r9term.md), and [acceptance checklist](installer/acceptance.md).

This page describes the installer that exists in the repository. Earlier design sketches for the installer proposed a separate `probe.rs`/`discovery.rs`/`pairing.rs` layout, a passive in-installer beacon parser, and an interactive LAN pairing protocol. Those components are **not** present in the current crate: the canonical implementation lives under `sys/src/libstd_r9/examples/inst/`, discovery is provided by the separate canonical `beacon`/`discover` examples, and joining a domain uses canonical offline enrollment material (`R9ENROL\0` file plus `R9QR\0` / `r9enroll://` verification QR and SAS) through `meshsetup`. There is no `inst/src/discovery.rs` executable path to maintain or claim.

## 1. Current crate layout

```text
sys/src/libstd_r9/examples/inst/
├── Cargo.toml
└── src/
    ├── main.rs             # UI/auto mode selection and CLI entry
    ├── lib.rs              # argument parsing, build_core, apply/factory-reset orchestration
    ├── installer_route.rs  # gen-0000 routing and install-complete marker validation
    ├── wizard.rs           # pure WizardCore state machine, hardware probe, partition planner,
    │                       # Nix emission/validation, staging and factory-reset contracts
    ├── model.rs            # shared pure data models (users, network, desktop, layout, review)
    ├── catalog.rs          # contributors, package/source closure, dependency cascade, manifests
    ├── network.rs          # NIC/Wi-Fi/route/connectivity model and live netmgr backend
    ├── net_bridge.rs       # bridge from WizardCore network state to netmgr/vault sealing
    ├── remote_pkg.rs       # signed R9PKG01 index resolution, HTTPS/local staging, verification
    ├── secret.rs           # zeroizing SecretString and WizardSecrets (redacted, non-serializable)
    ├── preview.rs          # disposable rio desktop preview config writer/restorer
    ├── layout_editor.rs    # pure mock-rio auto-start layout editor
    ├── widget/             # shared UI state machine, widgets, rendering, positions editor
    ├── tui.rs              # /dev/cons raw TUI frontend
    └── gui.rs              # r9-gpui graphical frontend with automatic TUI fallback
```

The crate is `#![forbid(unsafe_code)]`. The graphical frontend uses the repository's own `r9-gpui` crate, `r9-draw`, `r9-font`, and the shared `widget` module; it is not an upstream `gpui`/`gpui-kit` application. The `gui` Cargo feature is an empty compatibility feature: the graphical frontend is always compiled and selected at runtime by `--gui` or display detection. Host tests live under `sys/src/libstd_r9/examples/inst/tests/`; the installer is built for r9 with `cargo xtask std --arch <arch> --program inst`.

The installer performs no direct destructive system mutation. It synthesizes and validates `/tmp/inst-stage/{hardware,configuration}.nix` and staged package/credential/vault material, then delegates system realization and factory reset to `/bin/r9-rebuild`.

## 2. Mode selection and CLI

`main.rs` detects the runtime mode:

- `--tui` forces raw `/dev/cons` mode.
- `--gui` selects `r9-gpui` when a display is available; if `#G`/`/dev/draw`/`/dev/wsys` is unavailable it prints the fallback message and uses the TUI.
- `--non-interactive`, `--dry-run`, `--help`, or `-h` forces non-interactive parsing. Without explicit UI flags and without a non-interactive request, the installer selects GUI when `display_available()` sees a draw surface and `/dev/wsys`, otherwise TUI.
- No arguments defaults to the graphical wizard when available or the TUI wizard on headless/serial consoles.

Current CLI grammar (see `lib.rs` `USAGE` and `parse_args`):

```text
inst [--tui|--gui|--non-interactive] [--dry-run] [--stage-dir <dir>]
     [--root <dir>] [--disk-device <device>] [--fossil-root <device>]
     [--sysname <name>] [--domain <domain>] [--topology 1a|1b|2]
     [--disk <index>|--diskless] [--arch <x86_64|aarch64|riscv64>]
     [--r9-rebuild <path>] [--yes]
     [--factory-reset --confirm-reset ERASE]
     [--package-source-dir <dir>|--package-index-url <url>]
     [--package-pubkey <64hex>] [--join-material-dir <dir>]
     [--join-bundle <path>] [--password-file <path>]
     [--user <name>] [--uid <n>] [--mesh-endpoint <ipv4>]
```

`--factory-reset` requires `--confirm-reset ERASE` exactly; `--uid` is validated as canonical full-width decimal; `--arch` accepts `x86_64`, `aarch64`, or `riscv64`; `--topology` accepts `1a`/`company-seed`/`seed`, `1b`/`standalone`, or `2`/`join`. Non-interactive run without `--yes` refuses normal install after writing the staged files; `--dry-run` writes the stage files and never invokes `r9-rebuild`.

## 3. Boot-generation routing and factory installer marker

`installer_route.rs` is pure boot-generation routing for the factory installer. The dedicated installer generation is always `gen-0000` at `/cfg/r9/generations/gen-0000`, labelled **`Factory installer — erases node on apply`**.

A configured node is recognized only by the explicit validated marker at `/cfg/r9/install-complete`, never by the mere existence of `/cfg/r9/current`. The marker has exactly three nonempty lines with a trailing newline:

```text
R9INSTALL01
gen-0001
<64 lowercase hex BLAKE3 digest of that generation>
```

The generation must be a configured generation (`gen-0001` or later) present in the generation listing and its digest must match the on-disk generation digest. Anything else (missing header/generation/digest, bad generation format, bad digest format, extra lines) is a torn/invalid marker. Routing decisions distinguish:

- `FirstBootInstaller`: no valid marker/current state → boot `gen-0000` and start the wizard.
- `ConfiguredBoot { generation }`: valid marker matching the configured current generation → boot normally; older/newer configured generations do not launch the installer merely because they exist.
- `ExplicitInstallerReentry`: the operator selected `gen-0000` from the boot menu → always enter the wizard; entering alone changes nothing, destructive work requires final confirmation.
- `TornState { reason, fallback }`: torn pointer, marker/current mismatch, missing `install-complete` with a stale `current`, invalid selected generation, or missing installer assets → fall back to `gen-0000` installer or configured boot according to the reason; never treat a torn pointer as installed.
- Historical fallback variants exist for boot configurations without an installer marker; they are not a licence to reuse old authenticated state.

The boot menu projection uses underscore boot keys (`r9_generation`, `r9_nvram`) and refreshes the default after generation changes/rollback. `inst` checks `reentry_detected` from the selected generation and `--root` to mark `gen-0000` re-entry in `WizardCore`.

## 4. Pure `WizardCore` state machine

`wizard.rs` implements `WizardCore` with no I/O except explicit staging calls. Both TUI and GUI drive the same state machine and render from `widget/flow.rs` state.

### Wizard steps

`WizardStep::ALL` has nine pages:

1. **Welcome & Reset Warning** — explains first-boot provisioning and destructive re-entry; no mutation.
2. **Identity & Domain Topology** — hostname, domain, topology preset (`1a` company-seed/authority, `1b` standalone full node, `2` join existing domain). Presets set default sysname/domain/unlock policy and contributor defaults; membership in the service/topology model is derived from enabled contributors. For join, the canonical path requires an authority endpoint, a selected offline `R9ENROL\0` bundle plus its `r9enroll://` verification QR, the QR's six-digit SAS check, and granted-group verification performed by `meshsetup join`; identity validation reports each missing/invalid item.
3. **First User & Networking** — username (default `glenda`), full-width decimal UID (default `1000`), password+confirmation stored only in `WizardSecrets`, home `/usr/<user>`, shell `/bin/rc`; wired/wireless NIC enumeration, Wi-Fi scan/security/password, per-NIC DHCPv4 or static IPv4/gateway/DNS, IPv6 SLAAC/RA/link-local flags, route precedence, and connectivity stages.
4. **Desktop Appearance** — schema-generated controls for theme preset, accent/palette color roles, fonts (`builtin`/`plan9`/`ttf`, primary/fallback, size, weight, antialiasing, scale), wallpaper/fit, shared window/menu drop shadow, window opacity, scroll/mouse bindings, bar, virtual-desktop/workspace, and supported desktop effects.
5. **Services** — multi-select contributor catalog with descriptions and architecture support (desktop, `cpusrv`, mesh discovery, `crlsync`, plumber, bar, audio, `webfs`, `upas`, `fossil`, `venti`, GPU/inference, migration, enrollment, and other supported roles). Selecting a service computes its package/source closure; selecting `cpusrv` offers guided mesh provisioning choices. Contributor IDs drive dependency closure and generated Nix roles.
6. **Packages & Source Trees** — local catalog/cache or remote signed `R9PKG01` index; selectable `r9pkgs` packages and source trees; dependency inheritance and reverse index; deselecting a required program warns naming every affected service and cascades to deselect dependent services; re-selection restores closures while preserving explicit choices.
7. **Auto-Start & Layout** — auto-start app selector backed by the effective package catalog (selecting an app selects its package; removing a package warns/removes/disables entries); **Positions** mock-rio layout editor.
8. **Storage & Generation Review** — target disk/layout, generation preservation, new generation ID and boot default, selected services/packages/domain topology/desktop changes, exact generated `hardware.nix` and `configuration.nix` (no secrets), and a live editable Nix buffer with `r9-nixcfg` validation.
9. **Confirm & Commit** — explicit destructive confirmation (checkbox plus typed `ERASE` on `gen-0000` re-entry), validation, staging, and handoff to `r9-rebuild factory-reset`.

### State, validation, and Nix synthesis

`WizardCore` holds `HardwareInventory`, `stage_dir`, topology/sysname/domain, unlock policy, root CA public key for join/create, join endpoints/method/bundle path and SAS/group confirmation state, contributor/enabled sets, explicit package/source sets, toolchain toggles, first-user config, `WizardSecrets`, desktop settings and placements, network state, package source, validation/error state, and reset authorization state.

Key behavior:

- `build_draft_spec()` emits a typed `NodeSpec` through `r9-nixcfg` schema types, including authority/join/security/RBAC/discovery/services/users/desktop/network/boot/storage/program fields. It sets `require_no_legacy = true`; old versioned selectors are not emitted.
- `apply_topology_preset` resets contributor choices and sets deterministic defaults. Dynamic defaults are re-evaluated on service/package changes; explicit choices toggle contributors via `set_contributor_enabled`, while dependency warnings use `catalog`.
- `regenerate_or_patch_nix` emits `hardware.nix` and `configuration.nix` via `r9-nixcfg::emit_configuration_nix`; once the user edits `configuration.nix` directly, subsequent wizard changes use `r9_nixcfg::patch_nix_attr_lossless` so comments/formatting and unrelated edits are preserved. `MemoryLoader` evaluation validates the staged pair and produces diagnostics.
- Four validation layers gate apply: (1) contributor package/source closure subset checks, (2) `r9-nixcfg` evaluation, (3) package index resolution against the target architecture's signed index/local catalog, and (4) generation compilation and unit binary requirements against the catalog. `validate_all_layers`, `validate_install_readiness`, `validate_and_stage`, and `write_stage_files` expose these checks to the frontends and tests.
- `install_argv`/`factory_reset_argv` enforce safe argument lengths (`MAX_SAFE_ARGV_LEN = 96` bytes) and refuse generated Nix/argv that exceed limits.
- Secrets live only in `WizardSecrets` (`SecretString` zeroizes and redacts `Debug`, no `Display`/serde); `secret_safety_check` and `secrets_absent_from_nix` reject any secret value appearing in generated Nix. `secret_values` covers user password, Wi-Fi passwords, and join enrollment secret.
- Factory-reset authorization is separate from `--yes`: re-entry clears all secrets/fields; confirmation requires the checkbox and exact phrase `ERASE` (or `--factory-reset --confirm-reset ERASE` in non-interactive mode); `factory_reset_authorized` gates `run_factory_reset_apply`. `factory_reset_cleanup_plan` describes what is erased (old generations/configs except gen-0000 assets, users, vaults, mesh keys/PSKs/CRLs/tickets, Wi-Fi secrets, service state, user data).

## 5. Hardware probe and storage planner

`probe_system_hardware()` (in `wizard.rs`) reads only safe standard files:

- architecture from `/dev/cputype` (arm64/aarch64 detection, else x86_64; overridable by `--arch`), RAM estimate from swap/device data, CPU core count from sysstat, GPUs/draw/VMM/audio presence from `/dev/gpu`, `/dev/draw`, `/dev/vm`, `/dev/audio`;
- disks from `/dev/sd*` or `/dev/nvme*` control/geometry files, NICs from `/net/ether*` (name, MAC, link, wireless classification), and the boot root device from kernel bootargs.

Storage planning is deterministic and aligned to `ALIGN_8K = 8192` bytes for Venti/BLAKE3 arenas and 4 KiB physical sectors. Planned partitions cover `9fat`, `r9nvram`, optional swap, `isect0`, `arenas0`, and `fossil` (or diskless/ephemeral modes). The planner keeps the boot card's `MBR/FAT/gen-0000` extents intact for same-card deployment and refuses to repartition the card hosting the running installer (`same_card_boot_conflict`). `--disk <index>` selects a probed disk; out-of-range indices fail; `--diskless` and `--fossil-root` select ephemeral/device-root modes and disable conflicting roles. The generated `hardware.nix` describes platform, drivers, boot root, boot loader/firmware (`virt`, `uefi`, `opensbi` by architecture), and storage. Host tests inject inventories; host probing is not hardware evidence.

## 6. Networking, Wi-Fi, and connectivity

`model.rs`/`network.rs` contain pure models and an injectable `NetworkBackend` implementation backed by `netmgr`; `net_bridge.rs` translates the wizard model to it and seals Wi-Fi secrets into the user's canonical vault via `meshsetup::append_user_vault_secrets` (stored as `proto=pass service=wifi ...` lines inside `R9VAULT\0`).

- Models cover wired/wireless NICs, MAC validation, per-NIC DHCPv4 or static IPv4/gateway/DNS/CIDR, IPv6 SLAAC/RA/link-local, Wi-Fi security modes (`open`, `wpa2-psk`, `wpa3-sae`, `wpa2-wpa3`), SSID scans, masked password display, mesh role (`internal`/`external`), and deterministic route precedence (wired preferred; wireless fallback).
- `check_connectivity` reports distinct stages: address assignment (DHCP/IPv6), gateway reachability, DNS resolution, and package-source reachability. Failure at a stage does not report later stages passed.
- `LiveNetwork` in `network.rs` lazily binds `#l`/`#I` to `/net` when network configuration begins, uses `/bin/ipconfig` (`nettools`), reads interface status/ifstats, and starts no remote listeners. Host tests use `MockNetwork` to assert DHCP/static/Wi-Fi/route behavior without touching hardware.
- IPv4 static/DHCP and IPv6 SLAAC/RA data are emitted into the generated `NodeSpec`/Nix; stateful DHCPv6 is not claimed.

## 7. Packages, source trees, and pre-erasure staging

`catalog.rs` is the shared catalog/reverse-index layer over `r9-pkgstore`/`r9-nixcfg::pkgs`:

- `contributors()` describes services/features with required system packages, initrd packages, source trees, binaries, and dependencies; `auto_start_apps()` describes selectable startup apps with commands/packages.
- `contributor_closure` computes inherited package/source unions; `package_rows`/`source_rows` expose selected/inherited/provenance; `dependency_warning_message` produces exact warnings naming every affected service; `confirm_package_deselection` cascades.
- `StagingContract` manages `pkgs.idx` (exact verified index bytes), `pkgs-store/<64hex-score>` blobs, `.part` files, and `pkgs.verified` commit manifest (`# r9-install pkgs.verified v1`, arch, index BLAKE3, index pubkey, sorted/deduplicated package lines). `validate_staged_packages`/`verify_staged_packages` independently re-verify index signature, architecture, closure resolution, manifest, every blob digest, and `R9TREE01` source-tree structure before use; corrupt partial `.part` files are re-verified/discarded.
- `remote_pkg.rs` accepts a local catalog directory or an HTTPS URL (with `rustls`/`rustls-rustcrypto`; HTTP only for local mock/test servers), rejects URLs containing userinfo/credentials before any request, enforces size/time limits and free-space checks, streams downloads to `.part`, verifies BLAKE3/tree digests, fsyncs, and only then renames into `pkgs-store`. The trusted Ed25519 package-index public key is supplied explicitly via `--package-pubkey`, installer manifest (`pkg_pubkey=`), or Nix configuration (`pkgIndexPubkey`), never inferred from downloaded content.
- In factory-reset apply, networking and package staging run *before* `r9-rebuild factory-reset`: stage and verify every selected package/source blob and required kernel/initrd asset, and fail closed before any destructive write. The full/tiny image difference is only where blobs come from; both verify the closure before erase.

## 8. Desktop preview and auto-start layout editor

`preview.rs` supports best-effort live appearance preview in the graphical installer: the gen-0000 session can run rio on `/tmp/r9-inst-preview.cfg`, seeded from `/cfg/r9/generations/gen-0000/svc/desktop.cfg`; desktop edits replace only `settings` while preserving launch metadata (`startupWindow`, `vdbar`, `workspaces`, `autolaunch`) so the installer window remains. Quit/reset restores the original gen-0000 config. `preview.rs` never touches `gen-0000`, `/cfg/r9/current`, or staged Nix.

`layout_editor.rs` is a pure mock-rio layout editor over `widget/editor.rs`:

- resolution presets (`1280x800`, `1920x1080`, `2560x1440`, `3840x2160`, portrait `1080x1920`, `800x1280`);
- dummy windows for selected auto-start apps; move/resize/z-order/workspace/focus interactions; keyboard controls alongside pointer; optional grid snap; bounds and minimum-size clamping warnings; normalized percentage/anchor geometry or explicit pixel mode;
- `startup_windows()` emits schema-validated `services.desktop.startupWindows` entries (`command`, `x`, `y`, `width`, `height`, `label`, `workspace`) validated by `r9_nixcfg::r9_desktop_config::validate_startup_windows`; no real app launches or window-manager I/O.

The review page shows only changed `services.desktop` values and the exact generated Nix; secret material never appears in preview or generated Nix.

## 9. Canonical mesh identity and join staging

Mesh provisioning is delegated to the canonical `meshsetup` library (see [mesh enrollment and r9term](installer/mesh-enrollment-and-r9term.md) and [discovery and enrollment](mesh/discovery-and-enrollment.md)). There is no separate installer identity stack, discovery listener, or pairing protocol.

- **Create topology:** `stage_mesh_identity` builds `meshsetup::CreateParams` with the configured domain, detected/overridden endpoint (IPv4, default port 17010), first user/UID, default groups `cpu_access,compute`, first-user password from `WizardSecrets`, kid 1, epoch 1, and calls `meshsetup::create_domain` rooted at the stage directory. This creates canonical local authority state (`/adm/mesh/<domain>/state`, `ca.key`/`ca.pub`, `dom.psk`, `server.x25519`/`server.ed25519`, canonical `R9US` directory, `R9CRL\0\0\0` CRL, exact `R9CRED\0\0` peer credentials, first-user `R9VAULT\0` vault + digest companion). The staged `configuration.nix` is patched with `mesh.authority.rootCaPub`.
- **Join topology or no-local-CA topology:** `stage_mesh_identity` requires `core.join_bundle_path` plus the paired verification QR. `--join-bundle <path>` or the wizard's join selection may provide either an exact `R9ENROL\0` offline file or an `r9enroll://` verification QR; `--join-material-dir` may supply companion files (`approved.r9join`, `bundle.r9enrol`, `enrollment.r9enrol`, `approved.r9qr`, `enrollment.qr`, `qr`) when one half is missing, and otherwise the code looks for `.r9qr`/`.qr`/`.qr` companions next to a bundle path. Both exact bundle bytes and the separate QR are required before apply; online tickets are rejected by `meshsetup::parse_offline_invite`. The parsed QR commits to the exact bundle length/digest and carries the root anchor/domain/gateway; the bundle/QR domain must match the configured domain.
- **Join material:** with `--join-material-dir`, `inst` reads authority-issued material: `server.cred` (canonical node credential), `revoked.roar` (canonical `R9CRL\0\0\0`, whose mtime is the published time), `users` + `users.sig` (canonical `R9US`), `server.x25519`, optional `server.ed25519` (else deterministic seed from `BLAKE3("r9 meshsetup join sign\0" || server_x25519)`), `dom.psk` or `psk`, optional `client.x25519` and optional `client.ed25519` (needed with the client key to seal the first-user vault), plus the first-user password from `WizardSecrets`. It calls `meshsetup::join_domain` rooted at the stage directory with the offline bundle/QR, expected SAS from the QR material, requested groups from the verified credential, configured/staged endpoint (`--mesh-endpoint` or configured IP, default port 17010), and first-user identity. Join verifies CRL/directory/credentials/SAS/groups, writes canonical state with `kind=joined` and **no `ca.key`**, and patches `mesh.join.rootCaPub`. Old/legacy invite files and pre-beta state are rejected without reset.
- **Discovery configuration is separate:** `inst` does not parse beacons or run a discovery socket. Selecting mesh discovery configures the separate `discover`/`beacon` services and Nix options (for example `mesh.discover.enable`, health timings, auto-mount/union policy); those binaries implement the canonical `MeshBeacon`/`discover` behavior described in [r9 mesh service discovery specification](r9-mesh-service-discovery.md). Older pairing/CSR/join-token designs are not part of this implementation.
- **Secret handling:** the staged mesh state contains secrets (`ca.key`, `dom.psk`, server/client seeds, vault); it is written under the stage directory with restricted permissions and must never appear in generated Nix. `secrets_absent_from_nix` is checked before apply; `factory-reset` passes the staged identity to `r9-rebuild` only after validation.

## 10. Frontends: TUI and `r9-gpui`

Both frontends project the same `widget/flow.rs` state and `WizardCore`:

- **TUI (`tui.rs`)**: opens `/dev/cons`, holds `/dev/consctl` with `rawon` in an RAII guard that always writes `rawoff` on drop, decodes Plan 9 arrow runes (`0xF000..`), provides inline line editing, masked secret fields, navigation/help, and renders through the shared widget flow. It works on serial/UART consoles; if `/dev/consctl` is absent it remains cooked. No termios/ioctl/libc is used.
- **GUI (`gui.rs`)**: uses `r9-gpui` scenes, event loop/platform events, shared theme, glyph atlas and `TextPainter` with real glyphs, hit-testing/focus/pointer translation shared with the TUI via `widget`; the layout editor view is a pure projection. It detects display availability via `/dev/draw` or `/dev/gpu/clone` plus `/dev/wsys`; without a display it prints the fallback message and runs the TUI. An optional live preview uses `preview.rs`.
- The shared `widget` module contains fields, checkboxes, choice lists, buttons, list rows, wizard flow state, cascade/warning dialogs, masked secrets, theme colors, positions editor, and rendering geometry so TUI, GUI, and host tests exercise one state machine. Host tests run widget/GUI/TUI models without a real window manager or hardware display.

## 11. Apply and factory-reset flow

`run_with` and `run_factory_reset_apply` implement the orchestration:

1. Build/validate the wizard core from CLI options and inventory. On `gen-0000` re-entry, clear secrets/identity fields and mark reentry; destructive authorization still requires explicit confirmation.
2. Interactive GUI/TUI loops validate layers and require commit; quitting returns `aborted: installer quit` with no mutation.
3. Dry-run writes `hardware.nix`/`configuration.nix` to `stage_dir`, records catalog/dependency warnings, and prints `dry-run: staged ...; r9-rebuild not invoked`.
4. Normal install (`--yes`, not factory reset) validates/stages the generation and invokes `r9-rebuild install` for the root/target; non-destructive by itself.
5. Factory-reset apply:
   - require `factory_reset_authorized`;
   - `validate_and_stage()` and `validate_layer2_nixcfg()`;
   - bring up networking for package download if needed; check connectivity and fail before erase when a remote source is configured and unreachable;
   - require/derive the package-index trust key; stage and independently verify the selected package/source closure (local or remote `R9PKG01`) into the stage directory; report only verified blobs;
   - call `stage_mesh_identity` to create or join canonical mesh state in the stage directory (offline bundle/QR/SAS and material for join; no local CA on join);
   - seal Wi-Fi/network secrets into the canonical vault via `net_bridge`;
   - reject if any secret value appears in staged Nix; revalidate buffers/generation digest;
   - refuse if target disk is the card hosting the root (same-card guard);
   - invoke `r9-rebuild factory-reset` with the staged configuration/packages/mesh identity/vault, explicit root/disk/NVRAM/arch settings, and `--confirm-reset`/`ERASE` semantics passed through the generated argv;
   - non-zero rebuild exit fails; success reports the installed generation digest.
6. `r9-rebuild factory-reset` performs the destructive phase only after its own complete stage validation: erase NVRAM/generations/users/credentials/vaults/mesh state/CRLs/tickets/Wi-Fi/service state/user data, preserve gen-0000 recovery assets, seed a minimal root without `current`, and boot live genesis to activate a fresh configured generation.

## 12. Verification and boundaries

Host tests under `sys/src/libstd_r9/examples/inst/tests/` cover CLI parsing, installer safety, routing/install-complete marker, wizard/model flow, catalog/dependency cascade, preview, layout editor, network/remote package staging, factory flow (including canonical join bundle/QR/material without local CA and legacy rejection), widget/GUI/TUI models, and installer-route behavior. See [acceptance checklist](installer/acceptance.md) for test commands and evidence rows.

Venue boundaries:

- **Host evidence:** automated suites and composed host seams above; representative CLI/dry-run and unit/integration tests are runnable on the host.
- **Composed/QEMU:** full-image guest acceptance, boot routing, factory reset/power-loss, networking/remote package matrix, GUI/layout on a real rio, and canonical mesh enrollment/r9term guest scenarios remain pending; earlier partial install-medium and historical guest rows are not a canonical full pass.
- **Bare-metal:** Raspberry Pi 4B serial/console, real wired/Wi-Fi, real rio, desktop enrollment/reconnect, and Android device/camera runs are hardware-pending; no hardware pass is claimed.
- **Historical design records:** earlier design documents for installer discovery/pairing, Nix configuration/rebuild, and related subsystems remain rationale, not current behavior. Current source under `sys/src/libstd_r9/examples/inst/`, the canonical mesh contract, and the operator guides take precedence.
