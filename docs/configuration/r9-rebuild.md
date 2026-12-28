# `r9-rebuild`: generations, activation, and recovery

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** The CLI and live r9 activation/supervisor model. Package publication and installer provisioning are covered in [Packages and installation](packages-and-installation.md); the configuration language is covered in [Nix configuration](nixcfg.md).

`r9-rebuild` evaluates declarative node configuration, realizes immutable `gen-NNNN` directories, and delegates live unit changes to a resident supervisor at `/srv/r9-sup.ctl`. Building a generation does not activate it. Normal `install`, `switch`, and `rollback` operations are additive generation flows rather than disk/root erasure; `factory-reset` is a separate, explicitly destructive path.

Implementation entry points: [`lib.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/lib.rs) and [`main.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/main.rs).

## Command reference

The default configuration is `/cfg/r9/configuration.nix` for `check`, `build`, `switch`, `install`, and `test`. The default root is `/`, the default retention is 10 generations, and `--generations` is clamped to at least 1. If `--arch` is omitted, the CLI probes `#e/cputype`, then `/env/cputype`, then falls back to the build target. Accepted architecture names are `x86_64`, `aarch64`, and `riscv64`, with `amd64` and `arm64` aliases.

Explicit flags override boot-string values. Otherwise `r9_config`, `r9_generation`, and `r9_nvram` supply defaults before the ordinary paths are used.

| Command | Current behavior |
| --- | --- |
| `check [--config PATH] [--arch ARCH]` | Evaluates and validates the configuration, compiles units in memory, and enforces the 96-byte binary/argument ceiling. Does not write a generation. Prints the sysname, domain, architecture, canonical digest, and unit count. |
| `build [--config PATH] [--root DIR] [--generations N] [--arch ARCH]` | Writes the next generation and refreshes the boot menu when `n/9fat` exists. Does not move `current` or start units. Reports when the initrd changed and must be rebuilt. |
| `switch [--config PATH] [--root DIR] [--generations N] [--apply] [--arch ARCH]` | Stages a generation and switches to it. With a posted resident, the resident always binds and reconciles it, whether or not `--apply` was supplied. Without a resident, the command moves `current` and performs the r9 `/bin` bind; `--apply` additionally runs the local process reconciler. |
| `install [--config PATH] [--root DIR] [--generations N] --yes [--arch ARCH]` | Stages a generation and promotes it to `current`. `--yes` is mandatory. Live-root install can run requested mesh genesis before the pointer moves; a mounted non-`/` root and `ram-ephemeral` skip genesis. This command does not reconcile the running unit set. |
| `test [--config PATH] [--root DIR] [--generations N] [--revert-after SECS] [--arch ARCH]` | Requires a posted resident. Stages without moving `current` or the boot menu, then sends `TEST`. The default watchdog is 120 seconds; values are clamped to 5–3600 seconds. |
| `confirm` | Confirms the resident's pending test and moves `current` to the tested generation. Without a pending test, reports `no-pending-watchdog`. Requires the resident. |
| `status` | Prints current, desired, previous, watchdog/session state, and active units from the resident. Requires the resident. |
| `rollback [--root DIR] [--to gen-NNNN] [--apply]` | Selects an existing non-installer generation and switches to it. Without `--to`, chooses the newest generation below `current`, excluding `gen-0000`. With a resident, uses its `SWITCH`; otherwise moves `current` and binds, with optional local `--apply` reconciliation. |
| `generations [--root DIR]` | Lists committed generations, marking `current`, with sysname, architecture, digest, package count, and optional initrd digest. Staging directories are ignored. |
| `boot-activate [--gen gen-NNNN] [--root DIR] [--nvram PARTITION]` | The r9 boot-time resident itself: unseals as required, activates a generation, posts `/srv/r9-sup.ctl`, and serves until `QUIT` or a fatal activation failure. It is not a one-shot activation command. |
| `agent --watch PATH [--arch ARCH]` | Runs the fleet pull daemon, watching a node Nix file such as `/n/dom/<dom>/nodes/<sys>.nix`. It does not return. |
| `unlock-ca [--nvram PARTITION]` | Prompts for the operator CA passphrase and injects the operator sub-vault into `/mnt/factotum/ctl`. The default partition is `/dev/sdC0/r9nvram`. |
| `nvram-seal --device PATH --secret-file PATH --payload FILE [--operator] [--policy POLICY]` | Seals a payload into the primary vault, or the operator sub-vault with `--operator`. Policies are `passphrase`, `platform-seed` (the default), `ephemeral`, and `dual-operator`. |
| `nvram-verify --device PATH --secret-file PATH [--operator]` | Authenticates and decrypts the newest valid record, then reports sequence, byte, and line counts. It does not inject keys into factotum. |
| `factory-reset ... --yes [--no-reboot]` | Verifies a complete stage, erases the selected NVRAM/root and optionally a whole disk, and seeds an uninstalled root. See [Factory reset](#factory-reset-and-recovery). |

`build`, `switch`, `install`, and `test` also accept `--allow-stub-blobs`. That flag writes text placeholders for missing package blobs **only for host tests**. It is not a production escape hatch and must never be used on a system.

## Generation pipeline

The following flow is the current source implementation. Evaluation, compilation, manifest handling, and much of the storage logic have host tests; the diagram is not a claim of a new QEMU or physical run.

```mermaid
flowchart TD
    A["configuration.nix and static imports"] --> B["Evaluate fixpoint and validate NodeSpec"]
    B --> C["Canonical JSON, BLAKE3 digest, frozen evaluated.nix"]
    C --> D{"Signed package index available?"}
    D -->|"yes"| E["Verify index, resolve initrd/system/source closure"]
    D -->|"no"| F["Compile without package payload"]
    E --> G["Compile units, svc files, hooks, and service.manifest"]
    F --> G
    G --> H["Fill gen-NNNN.staging-PID"]
    H --> I["Rename to a fresh gen-NNNN directory"]
    I --> J["Refresh boot menu when requested and prune old generations"]
    J --> K{"Command"}
    K -->|"build"| L["Stop: no current pointer or unit change"]
    K -->|"install/switch/rollback"| M["Bind, reconcile as applicable, then update current"]
    K -->|"test"| N["Resident TEST only: current and boot menu stay"]
```

`GenerationRoot::write_generation_numbered` fills a sibling staging directory and renames it only after the bundle is complete. Existing generation names are never replaced. Depending on configuration and package resolution, a generation contains:

- `digest.blake3`, `evaluated.nix`, and optionally `rootfs.vac`;
- `service.manifest` and generated files under `svc/`;
- compiled rc hooks and `hooks.manifest`;
- `pkgs.lock`, `gc-roots.scores`, `pkg-manifest.txt`, `initrd.digest`, and, when changed, `initrd.paq`;
- package binaries under `sw/<objtype>/` and realized source trees.

A changed initrd digest also rewrites `/cfg/r9/initrd.paq` and produces an `initrd-rebuild-required` result. Retention keeps the newest requested generations plus protected generations, always including `gen-0000` and the newly staged generation; `current` is protected when present. Boot-menu rewrites preserve the previous complete menu as `plan9.old`.

Implementation: [`generation.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/generation.rs) and the [package realization guide](packages-and-installation.md#generation-realization).

## Boot activation and the resident supervisor

On r9, `boot-activate` selects `--gen`, the boot-string generation, or `/cfg/r9/current`, in that precedence order. NVRAM selection similarly honors `--nvram`/boot data before the selected generation's manifest and frozen configuration. An `r9_unlock` or legacy `r9.unlock` value can override the unlock policy.

Unless the selected partition is `ram-ephemeral`, activation first unseals the primary vault into factotum. It then performs this sequence:

1. Bind the selected generation's `sw/<objtype>/bin` over `/bin` in the activation's shared namespace group.
2. Run `boot.preActivationCommands` hooks.
3. Apply `svc/env.seed`, timezone data, and `svc/namespace.extra`. Individual service-file application errors are reported without automatically aborting activation.
4. Run named `system.activationScripts` in name order.
5. Reconcile and start the manifest's units.
6. Run `boot.postBootCommands`, print `r9-system: ready gen-NNNN`, and post `/srv/r9-sup.ctl`.

A failing hook stops activation unless its exact reference appears in `system.activationContinueOnError`. Unit bind/read/start failures also stop activation. The two hook-related forks run before the hook runner starts threads so namespace and environment changes affect the process group shared with shells.

The resident accepts one control line and returns one `OK` or `ERR` reply: `SWITCH`, `TEST`, `CONFIRM`, `STATUS`, and `QUIT`.

- `SWITCH gen-NNNN` binds new binaries first, reconciles units, and writes `current` last. A reconciliation failure restores the old unit set where possible and rebinds the previous generation.
- Unchanged `(id, unit_hash)` units are kept. Changed `venti`, `fossil*`, and `exportfs*` units use the reload path; the live launcher implements that path as a clean stop/start. Other changed units restart. Beacons stop before daemons, daemons start before beacons, and each class is ordered by ID.
- `rio` is session-owned. The supervisor reports desktop changes as `session_pending` and never starts, stops, reloads, or crash-restarts `rio`; the logged-in session follows `current` and may require next-login changes.
- Crashed supervised units are restarted after a 30-second backoff. Standard output and error are appended to `sys/log/<unit>.log`. A graceful stop writes `term` to the process note group, allows two seconds, then kills if necessary.

Implementation: [`activation.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/activation.rs) and [`supervisor.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/supervisor.rs).

## Test, confirm, and watchdog rollback

`test` is the safe way to try a candidate on a live node. The candidate is staged, but the persistent pointer and boot menu remain on the previous generation until confirmation.

```mermaid
sequenceDiagram
    participant Op as Operator
    participant CLI as r9-rebuild test/confirm
    participant Sup as Resident supervisor
    participant FS as Generation store

    Op->>CLI: test --revert-after SECS
    CLI->>FS: Stage candidate without current or menu change
    CLI->>Sup: TEST gen-NNNN SECS
    Sup->>Sup: Bind candidate and reconcile units
    Sup-->>CLI: watchdog and revert_to
    alt Operator confirms before deadline
        Op->>CLI: confirm
        CLI->>Sup: CONFIRM
        Sup->>FS: Write current = candidate
        Sup-->>CLI: confirmed gen-NNNN
    else Watchdog expires
        Sup->>Sup: Restore previous units
        Sup->>FS: Rebind previous and restore current
    end
```

Only one test watchdog may be pending. `status` exposes the target, previous generation, deadline, remaining time, and any desktop session reload still pending. `confirm` with no pending watchdog does not invent a promotion.

## Fleet pull agent

With `system.autoUpgrade.enable = true`, generation compilation adds an `r9-cfg-agent` unit running `r9-rebuild agent --watch /n/dom/<domain>/nodes/<sysname>.nix`.

The agent polls the watched file every 10 seconds and hashes its bytes. On a content change it:

1. Evaluates the remote node configuration and skips work if its canonical digest already matches the active generation.
2. Stages a generation with retention 10.
3. Always requests `TEST <gen> 60`, never an unconditional `SWITCH`.
4. Waits 5 seconds for mounts and networking to settle.
5. Checks that `/n/dom/<domain>/revoked.roar` exists, then sends `CONFIRM`.

A failure before `TEST` leaves the current generation untouched. A failed post-`TEST` probe sends no confirmation, so the 60-second watchdog reverts. A rejected update is logged and retried on later polls while its digest differs from the last successfully confirmed (or already-current) digest. The current agent loop does not perform an automatic reboot; `system.autoUpgrade.allowReboot` is projected into the specification but is not consulted by this loop.

Implementation: [`agent.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/agent.rs).

## NVRAM vaults

The `r9nvram` format uses a fixed 112-byte authenticated header, RFC 8439 ChaCha20 encryption, and a keyed BLAKE3 MAC over the header AAD and ciphertext. It does not use Poly1305. Payloads are 1–65,536 bytes. Passphrase and dual-operator policies use a production 16 MiB, three-pass memory-hard KDF; platform-seed and ephemeral records use the HKDF-based path.

| Region | Offset and purpose |
| --- | --- |
| Primary slot A | `0x00000000`; primary node keys |
| Operator slot A | `0x00100000`; operator authority keys |
| Primary slot B | `0x00200000`; alternating A/B commit target |
| Operator slot B | `0x00300000`; operator authority keys |
| Complete region | 4 MiB; factory reset zeros and verifies every byte |

A commit authenticates the newest valid record, chooses the other/older slot, increments `tx_seq`, writes, syncs, and verifies read-back. On post-write failure it restores the target slot where possible, leaving the other valid slot available. Reads select the highest valid sequence and prefer B on a tie. A pristine vault starts at sequence 1; a non-pristine vault with no readable valid record is rejected rather than overwritten as new.

At boot, `platform-seed` reads exactly 32 bytes from the platform-seed candidates. Passphrase, dual-operator, and ephemeral policies use the console prompt when a real partition is being unlocked. The literal partition name `ram-ephemeral` skips NVRAM unlocking. `unlock-ca` handles the operator vault separately. Live secret handling attempts `noswap` and `private` process hardening and uses zeroizing buffers.

Implementation: [`nvram.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/nvram.rs) and live genesis in [`bootstrap.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/bootstrap.rs).

## Factory reset and recovery

`factory-reset` requires `--yes` (the parser also accepts `--confirm-reset` as a flag) and a complete stage. Its stage directory defaults to `/tmp/inst-stage`; its configuration defaults to `<stage-dir>/configuration.nix`. Before the first destructive write it verifies:

- `configuration.nix` and `hardware.nix`, including full evaluation and unit argument limits;
- signed `pkgs.idx`, target architecture, and the trusted package key;
- the exact `pkgs.verified` manifest and resolved package closure;
- every selected `pkgs-store/<score>` blob and every source tree.

The trusted key comes from `--pkg-pubkey`, then `system.pkgIndexPubkey`, then the authority/join root CA pin. `--root` and `--target-root` are equivalent. `--disk` optionally selects whole-disk wipe/partition/format; `--nvram` overrides the configured NVRAM device. Reboot is requested by default, and `--no-reboot` leaves it to the caller.

```mermaid
flowchart TD
    A["Complete verified stage"] --> B["Mark reset pending and remove install-complete"]
    B --> C{"Persistent NVRAM device selected?"}
    C -->|"yes"| D["Erase complete 4 MiB NVRAM"]
    C -->|"ram-ephemeral"| E["No persistent NVRAM erase"]
    D --> F{"--disk supplied?"}
    E --> F
    F -->|"yes"| G["Wipe, write partition table, format filesystems"]
    F -->|"no"| H["Leave disk layout unchanged"]
    G --> I["Wipe root except installer and recovery paths"]
    H --> I
    I --> J["Seed config, packages, staged mesh state; no current or marker"]
    J --> K["Reboot by default, or defer with --no-reboot"]
    K --> L["Live-root bootstrap installs gen-0001 and requested genesis"]
    L --> M{"boot-activate health check"}
    M -->|"pass"| N["Write install-complete, refresh menu, mark activated"]
    M -->|"fail"| O["Remove current and marker; retain gen-0000 recovery"]
```

The first mutation writes `cfg/r9/installer/factory-reset.state` and removes the install-complete marker, forcing `gen-0000` recovery if power is lost. Root wiping preserves the separate boot assets, `gen-0000`, installer state, launch-base scripts, timezone data, and architecture boot directories. Seeding copies only the verified stage and staged `adm/mesh`/`usr` material; it does not import old authenticated state.

After a later successful live activation, the health check requires matching current/desired generation, no pending watchdog, and an active-unit set identical to the manifest. Promotion writes the digest-bound `R9INSTALL01` marker, refreshes the boot menu, and marks the reset activated. Activation failure removes `current` and the marker and leaves a pending state with the error. **After erasure, the old node is not a rollback target; `gen-0000` is the supported recovery path.**

Implementation: [`factory.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/factory.rs), with storage and partition adapters in [`storage.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/storage.rs), [`partition.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/partition.rs), and [`gpt.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/gpt.rs).

## Unsafe-code policy

The crate does not have a blanket “all unsafe is forbidden everywhere” exception. `main.rs` and the generation, supervisor, fleet, factory, NVRAM, storage, partition, GPT, extents, and bootstrap modules use `#![forbid(unsafe_code)]`. The library root and activation module use `#![deny(unsafe_code)]`.

Exactly two target-r9-only blocks in `activation.rs` carry local `#[allow(unsafe_code)]`: one forks the hook runner before threads exist, and one forks an individual rc hook from that single-threaded runner. Each has a safety argument explaining why the copied memory is still and why the child stays in the required namespace group. No other `unsafe` block is present in the crate.

## Verification boundary

This page describes behavior visible in the current source. Pure evaluators, manifest codecs, reconciliation/watchdog state machines, NVRAM transactions, package staging, and factory-reset seams have host tests in the same crates. No new QEMU, minimega, or physical-hardware result is asserted by this documentation page.
