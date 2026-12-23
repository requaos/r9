# Raspberry Pi 4B first-boot installer and node provisioning

This guide covers the first-boot installer on the default Raspberry Pi 4B image:
what the image boots, the nine-step graphical/TUI wizard, what applying it
changes, how it relates to non-destructive `r9-rebuild` operations, and how to
verify the result. The authoritative design is in
[`RASPI4B-FIRST-BOOT-INSTALLER-PLAN.md`](../../.planning/desktop-milestone/RASPI4B-FIRST-BOOT-INSTALLER-PLAN.md)
and
[`RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md`](../../.planning/desktop-milestone/RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md).

Companion guides in this directory:

- [Networking and remote packages](networking-and-remote-packages.md) — per-NIC
  DHCPv4, IPv6 SLAAC/RA, wired/wireless coexistence, connectivity stages,
  local and signed `R9PKG01` remote package sources, verification and failure
  behavior.
- [Destructive factory reset](destructive-reset.md) — the complete erase
  contract, preserved `gen-0000` recovery, activation-failure recovery, and the
  boundary between local erasure and shared domain state.
- [Mesh enrollment and r9term reconnect](mesh-enrollment-and-r9term.md) —
  `meshsetup` on the Pi, `r9term-desktop enroll --name`, SAS confirmation,
  saved-profile reconnect, adding clients, CRL recovery and security limits.
- [Acceptance checklist and negative matrix](acceptance.md) — host, composed
  and bare-metal checks, including the hardware-pending Pi evidence.

> **Integration status.** This documentation set is part of the parallel
> installer test/documentation workstream. Any exact flag, path or command
> marked *integration pending* below is an assumed spelling that the
> implementing workstreams must reconcile; the semantics come from the plans.
> In particular, the image full/tiny selector, the explicit factory-reset
> primitive, the per-NIC SLAAC/RA option, `meshsetup` endpoint override and the
> `r9term-desktop` enrolled subcommands are owned by their respective
> workstreams. See the acceptance checklist for the evidence that remains
> hardware-pending; this branch claims host checks only.

## 1. Boot model: `gen-0000` vs configured generations

The image carries a single-purpose **`gen-0000` Factory installer** generation
and, after provisioning, one or more configured **`gen-0001+`** generations.

| State | Default boot entry | Behavior |
| :--- | :--- | :--- |
| Fresh image, or no valid `install-complete` marker (including a torn `/cfg/r9/current`) | `gen-0000` | The installer starts automatically. No normal authenticated desktop session and no remote CPU/export listeners start. |
| Successful install activated | New configured generation (`gen-0001` or the next free generation) | Normal configured boot. Older configured generations do **not** re-launch the installer. |
| Operator selects `gen-0000` from the boot menu | `gen-0000` | Always enters the wizard. Merely entering it changes nothing; destructive work starts only after the final confirmation. |
| After applying from `gen-0000` | Configured generation set as default only after activation health checks pass | Reboots into the new generation. `gen-0000` remains in the menu for recovery and destructive reinstallation. |

`gen-0000` contains the kernel, drivers, minimal namespace/factotum support,
`inst`, `r9-rebuild`, `meshsetup`, and the programs/assets the wizard needs. It
has no normal authenticated desktop session and starts no remote CPU/export
listeners. The boot menu always retains it, labelled **Factory installer — erases node on apply**.

The installer uses a validated `install-complete` marker rather than merely
checking whether `/cfg/r9/current` exists, so a torn pointer cannot make a
pristine or interrupted image look installed. The boot menu projection uses
underscore boot keys (`r9_generation`, `r9_nvram`) and refreshes the default
after generation changes and rollback.

### Full installer and tiny network-only installer

Both packaging modes present the same wizard and provisioning semantics:

- **Full installer** — carries the default package set locally and can install
  fully offline. No package download is required before apply.
- **Tiny installer** — carries only the kernel/drivers, minimal GUI/TUI assets,
  `inst`, `r9-rebuild`, `meshsetup`, networking support and the remote package
  client. After networking succeeds it fetches the selected package/source
  closure from a signed `R9PKG01` index (see
  [networking and remote packages](networking-and-remote-packages.md)).

The tiny image still stages and verifies every selected package, source tree
and required kernel/initrd asset **before** the destructive phase. A network
or verification failure is a staging failure that leaves the old node
untouched.

## 2. Nine wizard steps

The wizard extends the existing `inst::wizard::WizardCore` with a `r9-gpui`
frontend and an automatic `/dev/cons` TUI fallback. Secrets are entered in
masked/protected fields and never placed in Nix, previews, logs, URLs or
process arguments.

### Step 1 — Welcome and reset warning

Explains first-boot provisioning and that applying the wizard destroys prior
state. On `gen-0000` re-entry it states explicitly that all prior users,
credentials, configurations and data will be erased. No mutation occurs on
this page.

### Step 2 — Node identity and domain topology

Fields:

- hostname (`networking.sysname`), validated live (1–63 chars of `[a-z0-9-]`);
- domain name (`networking.domain`);
- topology: **create standalone domain**, **create company/authority node**,
  or **join an existing domain**.

Create flow:

- generates a new CA and domain PSK through the `meshsetup` library; never
  reuses the test-only fixture CA or a previous installation's keys;
- configures the same domain for `cpusrv` and the guided mesh flow.

Join flow:

- selects a discovered domain or enters an authority endpoint;
- imports an offline enrollment bundle/URI or completes the existing ticket
  flow;
- never generates a new CA for a joined node;
- verifies SAS and granted groups before enabling dependent services.

### Step 3 — First user and networking

Fields:

- username and password confirmation; default UID 1000 unless a valid
  alternative is selected;
- wired and wireless interface enumeration with link/address status;
- Wi-Fi scan, SSID selection, security mode and password entry;
- per-NIC DHCPv4 enabled by default on wired and wireless interfaces, with
  per-NIC IPv6 SLAAC/RA;
- optional static address/gateway/DNS settings and deterministic wired/wireless
  route precedence;
- connectivity checks for address assignment, gateway, DNS and the selected
  remote package source.

The installer reuses the multi-NIC and Wi-Fi controller mechanisms; it may use
the network for domain joining and package downloads but starts no remote
listeners. Passwords and Wi-Fi secrets stay in protected memory and are sealed
into the new user's vault/factotum state (`proto=pass service=wifi ...` for
Wi-Fi). The first console username/password and the mesh domain PSK are
distinct credentials and remain distinct in the UI and storage model.

### Step 4 — Desktop appearance and rio behavior

Controls are generated from the existing desktop schema rather than a second
hand-written option list. They cover:

- theme preset and accent/palette/color roles;
- font source (`builtin`/`plan9`/`ttf`), primary/fallback fonts, size, weight,
  antialiasing and scale;
- wallpaper and fit mode;
- shared window/menu drop-shadow enable/radius/opacity/offset and window
  opacity;
- scrolling and mouse bindings;
- bar, virtual-desktop and startup-window presets;
- other supported `services.desktop` effects and input settings.

The review page shows exactly which `services.desktop` values changed from
defaults. The existing option contract is documented in
[the desktop customization guide](../r9-desktop-customization.md).

### Step 5 — Services

Presents a multi-select service catalog with descriptions and architecture
support: desktop, `cpusrv`, mesh discovery, `crlsync`, plumber, bar, audio,
`webfs`, `upas`, `fossil`, `venti`, GPU/inference, migration, enrollment and
other supported `services.*` roles. Selecting a service computes its required
package and source-tree closure. Selecting `cpusrv` also offers the guided mesh
provisioning flow.

### Step 6 — Packages and dependency inheritance

Choose the package source: local catalog/cache or a remote signed package
index. A tiny installer fetches the catalog after networking succeeds and
shows download/verification progress without blocking wizard editing.

All selectable `r9pkgs` packages and source trees are shown. Each row shows:

- selected/unselected state;
- which services require it;
- whether it was inherited automatically or selected explicitly by the user.

Dependency behavior:

- selecting a service selects its required packages/assets;
- deselecting a service does not force removal of packages the user may still
  want;
- deselecting a required program opens a warning naming every affected service: **“Deselecting this program also deselects services A and B. Continue?”**;
- continuing cascades: the program and all dependent services are deselected,
  so the final configuration never retains a service with a missing required
  program;
- re-selecting a service restores its required closure while preserving
  explicit user choices wherever possible;
- package/source-tree dependencies are validated again before apply.

The model keeps three independent selection sets — enabled services/programs,
explicit system packages, and explicit source trees. Derived state is computed:

```text
inherited packages = union(requirements of enabled contributors)
effective packages = explicit packages ∪ inherited packages
inherited sources  = union(source requirements of enabled contributors)
effective sources  = explicit sources ∪ inherited sources
```

A reverse index answers which enabled contributors require a package/source
tree and drives the warning dialog. The emitter preserves explicit-vs-inherited
intent rather than relying on evaluated lists.

Apply requires all four validation layers to pass:

1. every enabled contributor's required package/source set is a subset of the
   effective set;
2. `r9-nixcfg` evaluation (option types, dynamic defaults, desktop validation,
   cross-role invariants);
3. package-store resolution against the target architecture's signed index;
4. generation compilation, checking actual unit binary requirements against
   the catalog.

### Step 7 — Auto-start programs and visual layout

An auto-start selector is backed by the effective package catalog. Selecting
an auto-start application also selects its required package; removing a
package with auto-start entries warns and removes or disables those entries so
no launch command references a missing program.

A **Positions** button opens a mock-rio desktop editor:

- the canvas uses the target display's aspect ratio and offers common
  resolution previews;
- each selected app appears as a dummy window containing only its name; no
  real application is launched;
- move, resize, z-order and workspace assignment are supported, with
  keyboard-accessible move/resize controls alongside the mouse;
- optional grid snapping, minimum-size constraints and bounds checking keep
  every window usable and on screen;
- **Save** emits one `services.desktop.startupWindows` entry per selected app
  with `command`, `x`, `y`, `width`, `height`, `label` and `workspace`.

By default positions and sizes are stored as normalized percentages or
anchor-relative geometry (`left`/`center`/`right`, `top`/`middle`/`bottom`,
`full±offset`, `N%`) so they scale to the real rio display. An explicit pixel
mode may be offered for exact coordinates. Unpositioned auto-start apps get
deterministic default geometry, and all selected apps are represented in
`startupWindows` so launch behavior does not mix incompatible `autoLaunch` and
explicit-startup semantics. The editor is a pure preview/model: it never
contacts apps, services or the real window manager. Existing
`r9-desktop-config` startup-window validation and rio geometry resolution are
reused unchanged.

### Step 8 — Storage and generation review

Reuses the hardware probe and partition planner. Shows:

- target disk/layout and installer-generation preservation;
- new generation ID and boot default;
- selected services, packages, domain topology and desktop changes;
- the exact generated `hardware.nix` and `configuration.nix` with no secrets.

### Step 9 — Destructive confirmation and apply

Requires explicit destructive confirmation, including a checkbox and a typed
phrase such as `ERASE` on `gen-0000` re-entry.

Apply has three distinct phases:

1. **Validate and stage.** Build and validate the Nix configuration and package
   closure. Download and verify every selected package/source blob required by
   that closure. Generate new secrets in protected memory and use a newly
   created empty stage directory. Stage configuration and credential material
   without using old authenticated state. Any failure here leaves the existing
   node untouched.
2. **Wipe, partition, format and seed an uninstalled root.** Stop old services
   and close old authenticated namespaces/factotum sessions. Zero or discard
   the entire 4 MiB NVRAM (both A/B primary/operator records and trailing
   ciphertext, not just one header). Remove previous generations and `current`
   pointers, old CA/server/user keys, domain PSKs, vaults, Wi-Fi credentials,
   CRLs, invitation tickets, user data, temporary files and service state.
   Reuse the existing partition planner with real Plan 9 partition-table writing
   and Fossil/Venti formatting; a logical format alone is not presented as
   secure erasure, so wipe/discard persistent regions where non-recovery is
   required. Preserve installer boot assets and the `gen-0000` recovery
   environment. Seed a minimal target root with the new configuration but **no
   `current` generation** and no old credential files.
3. **Reboot into live genesis and activate.** Boot the target through the
   existing `r9-bootstrap` path with the fresh NVRAM device and no stale
   generation override. Because `current` is absent, live-root
   `r9-rebuild install` creates `gen-0001` and performs fresh genesis (mounted
   `--root` installation skips genesis and is not the credential-fresh path).
   `boot-activate` unseals the new vault and activates the configured
   generation. Set the new default generation only after activation health
   checks pass, then reboot into it.

If activation fails after the erase, `gen-0000` is the only supported recovery
path; the installer does not attempt to resurrect the old node.

## 3. Explicit `gen-0000` re-entry is factory reset

Selecting `gen-0000` from the boot menu always enters the wizard. Merely
entering changes nothing. On `gen-0000` re-entry the welcome page warns that all
prior users, credentials, configurations and data will be erased; the final
page requires the typed confirmation (`ERASE`) before applying.

Re-running the installer is a **factory reset**, not an edit or upgrade flow.
It never imports the previous `configuration.nix` as an authenticated
configuration, never reuses old CA/server/user keys, domain PSKs, vaults, Wi-Fi
credentials or enrollment tickets, and offers no “keep user data” or “take over
this node” option. Only hardware inventory and defaults carry into a new
install. Old secrets are not prefilled from an authenticated node as though
ownership had been proven.

Local erasure cannot revoke old certificates or delete shared domain state on
another node. A genuinely fresh standalone identity uses a new domain or an
explicit authority-side reset/revocation; joining an existing domain requires
newly issued enrollment material. See
[destructive-reset.md](destructive-reset.md).

## 4. Factory reset vs non-destructive `r9-rebuild`

| Operation | Purpose | Preserves node identity, vaults, users and user data? |
| :--- | :--- | :--- |
| `r9-rebuild install` | Normal additive generation install/build into a root; validates config and creates a generation. | Yes. Normal install is not a factory reset. Mounted `--root` install skips genesis. |
| `r9-rebuild switch` | Evaluate/compile/apply a changed configuration through the supervisor; unchanged units keep their PIDs. | Yes. |
| `r9-rebuild rollback` | Switch current/desired back to a previous generation and refresh the boot menu default. | Yes. |
| Installer apply / `gen-0000` re-entry | Explicit factory reset with new credentials, NVRAM erase, fresh genesis and activation. | **No. Everything listed in the destructive-reset guide is erased.** |

Common non-destructive commands (run on the configured Pi, or with `--root`
pointing at a mounted target where supported):

```rc
r9-rebuild install --config /cfg/r9/configuration.nix --yes
r9-rebuild switch --config /cfg/r9/configuration.nix --apply
r9-rebuild rollback --to gen-0001 --apply
r9-rebuild generations
r9-rebuild status
```

The destructive primitive is an explicit `factory-reset` path separate from
normal `r9-rebuild install` (WS-D; the assumed shape is
`r9-rebuild factory-reset --config <path> --yes`, **integration pending** for
the exact flag spelling). The installer maps its typed destructive
confirmation to that authorization instead of relying on the existing additive
`--yes` flag. Normal `install`, `switch` and `rollback` behavior remains
unchanged.

The wizard's non-interactive/dry-run flags currently available to `inst` are:

```text
inst --tui | --gui | --non-interactive [--dry-run] [--stage-dir <dir>]
     [--root <dir>] [--fossil-root <device>] [--sysname <name>]
     [--domain <domain>] [--topology 1a|1b|2] [--disk <index>|--diskless]
     [--arch <x86_64|aarch64>] [--r9-rebuild <path>] [--yes]
```

`--yes` authorizes the existing additive/normal install path; it is not the
factory-reset confirmation. Use the `gen-0000` wizard (or the separate
factory-reset primitive once its flags are finalized) for destructive work.

## 5. Host build and tests

From the repository root in the dev shell:

```sh
# Build and test the installer crate on the host
cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml

# Build the installer as a native r9 ELF64 for the Pi
cargo xtask std --arch aarch64 --program inst

# Host-side installer checks and dry-run composition checks
gates/installer/host-checks.sh
gates/installer/composed-checks.sh

# Focused xtask checks (inst is part of the standard userland list/shell list)
cargo test -p xtask testuser::tests
cargo check --manifest-path xtask/Cargo.toml
```

`gates/installer/host-checks.sh` sets a short `TMPDIR` on macOS so the
pre-existing 96-byte argv-ceiling tests do not fail on long default temp paths.
`gates/installer/composed-checks.sh` exercises non-destructive `inst --dry-run`
staging only; it does not claim a QEMU guest or bare-metal pass.

## 6. Bare-metal build, flash and verification (hardware-pending)

> **Status: hardware-pending.** The commands and expected evidence below are
> the required bare-metal acceptance procedure. No hardware run is recorded in
> this branch. The image full/tiny selector is **integration pending** (WS-A);
> the `--installer full|tiny` spelling below is assumed for reconciliation with
> the actual `mk-rpi4-sdcard`/image app.

Build and flash a Raspberry Pi 4B SD card from the repository root with Nix:

```sh
# Full offline installer image (assumed selector; reconcile with WS-A)
nix run .#mk-rpi4-sdcard -- --config raspi4b --installer full \
  --fetch-firmware --flash /dev/diskN

# Tiny network-only installer image (assumed selector; reconcile with WS-A)
nix run .#mk-rpi4-sdcard -- --config raspi4b --installer tiny \
  --fetch-firmware --flash /dev/diskN
```

On Linux use the card device (for example `/dev/sdX` or `/dev/mmcblkN`) in
place of `/dev/diskN`; macOS refuses `/dev/disk0`, and the script's smart-flash
path refuses the host root disk. The serial console is GPIO 14 (TX), GPIO 15
(RX), GND at **115200 8N1**.

1. Insert the card and connect the serial console. Capture the full UART log.
2. First boot: serialize the boot menu/default and installer start. Expected
   evidence:
   - the default entry is `gen-0000` / **Factory installer — erases node on
     apply**, and the wizard starts without a normal desktop login;
   - no `cpusrv`/remote listener-ready line appears during `gen-0000`.
3. Complete the nine wizard steps with a new hostname/domain, first user and
   password, wired or Wi-Fi networking, desktop settings, services, packages
   and auto-start layout. If tiny, point at the verified remote source; if
   full, confirm offline staging succeeds.
4. On the final review page confirm the generated Nix shows no password, PSK,
   private key, Wi-Fi secret or remote-source credential. Type `ERASE` and
   apply.
5. After reboot and activation, log in as the new user with the new password.
   Expected evidence on the Pi:

   ```rc
   cat /cfg/r9/current
   # gen-0001 (or the next free configured generation)

   r9-rebuild generations
   # lists the configured generation; menu retains gen-0000

   r9-rebuild status
   # state=stable and selected services running

   ls /cfg/r9
   # install-complete marker present (assumed path /cfg/r9/install-complete;
   # exact WS-A path to reconcile)
   ```

   Verify the selected `services.desktop` values in `/cfg/r9/configuration.nix`
   and `svc/desktop.cfg`, auto-start windows appear in their saved workspaces
   and scaled positions on the real desktop, and selected services run.
6. Select `gen-0000` again from the boot menu, type `ERASE`, and reinstall.
   Prove previous users/data/credentials are gone and the new setup is
   required. See [acceptance.md](acceptance.md) for the full negative matrix
   and [mesh-enrollment-and-r9term.md](mesh-enrollment-and-r9term.md) for the
   remote `r9term` enrollment/reconnect step.
