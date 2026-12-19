# Wave LB-2: the rest of §5–§7 — the boot unsealing, `install`'s key genesis, the fleet agent (`D-14`, `D-20`)

* **Worktree / branch:** `../wt-lb2` / `feat/launch-base-genesis` (from `main` after `LB-1` lands)
* **Exclusive scope:** `sys/src/libstd_r9/examples/r9-rebuild/src/{lib,nvram}.rs`, the new `r9-rebuild/src/{bootstrap,agent}.rs` and their tests, `examples/factotum/src/**` (the ctl grammars only), `examples/inst/**` (its `install` call), `examples/fossilsrv/src/**` (the lease grant), `port/src/devcons.rs` (the platform seed, `#c` only), the `/rc/bin/{cpurc,termrc}` fixtures, the two new gates' scripts and drivers.
* **Depends on:** `LB-1`, and the owner's per-point decisions of `D-20` (below). Runs in parallel with `LB-3`.

## Hard rules
- **Kernel bytes at two named places, both in this series by the owner's word ("Build both", 2026-12-18):** `/dev/platformseed`, a new file of `#c` (`port/src/devcons.rs`), and the lease a client is granted for `/n/dom/…` — whether that second one is a kernel byte is what Task 1.2's pin decides. Each follows the owner's kernel rules (README §4, rule 3).
- **`D-20` — the 22 points where the design and the code disagree are the owner's, one by one.** Before this wave starts, the 22 are put to the owner with a recommendation each; the appendix below is the list. `LB-1` decides only the points its own tasks name.
- **`inst`'s call does not change**: `install --config <stage>/configuration.nix --yes` (`examples/inst/src/wizard.rs:1023-1041`), its argv ceiling-checked.
- **The lockout rule of the design (§6.2):** the agent activates through `test --revert-after 60` and `confirm`, never through an unconditional `switch`.
- **Verify before building.** Three things the design assumes are UNVERIFIED in the tree; each is Task 1's pins before any of it is used.
- `#![forbid(unsafe_code)]` everywhere. No AI attribution in commits. No push without the owner's word.

## Read first (context budget ~50k tokens)
1. `docs/r9-rebuild-cmd-design.md` §1 (13–53), §3 (86–586), §6 (1692–1792), §7's `boot-activate` and `unlock-ca` (1905–1961).
2. `r9-rebuild/src/nvram.rs` (the vault format and `commit_vault_record` are built and tested).
3. `examples/factotum/src/{main,rpc,meshkey}.rs` and `proto/{mesh_beacon,noise_ik}.rs`.
4. `examples/enroll/src/lib.rs`, `examples/enrollsrv/src/crl.rs`, `crypto/src/cert.rs`, `sys/src/lib/r9-nixcfg/src/emit.rs` (`patch_nix_attr_lossless`).

---

## Tasks (RED → Implement → 2× GREEN)

### Task 1 — verify the three assumptions, and pin what is true
1. **Factotum's ctl grammar.** The daemon takes `key` lines (`meshkey.rs:69-81`) and is mesh-id focused. Whether it accepts the design's `key proto=mesh_ca … pub=`, `proto=noise_ik … !priv= !psk=` and `proto=beacon_sig … !signpriv=` is not verified. Pin each line it accepts; add a grammar only where one is missing.
2. **A `QTLEASED` qid for `/n/dom/<dom>/nodes/<sysname>.nix`.** The lease machinery exists kernel-side (`port/src/lease.rs`, `devmnt.rs`, `exportfs.rs`); `examples/fossilsrv/src/` has no lease code. Pin what a client is granted today; where `fossilsrv` must grant it, grant it — in this series by the owner's word ("Build both"). Until the grant is real, the agent polls on its interval.
3. **The join names.** The design's `r9join://` scheme and `.r9join` bundle appear by those names only in `inst`'s wizard; enroll has the token claim and the bundle verify (`enroll/src/lib.rs:87,434-489`). Name the agent's inputs after what enroll parses.

### Task 2 — the boot unsealing (`nvram.rs`, `lib.rs`)
1. `harden_process_memory` over the kernel's `noswap` and `private` verbs.
2. `prompt_console_passphrase`: `/dev/cons` with `/dev/consctl` set to `rawon` (`port/src/devcons.rs:34-36,104`; factotum prompts the same way, `factotum/src/main.rs:294-311`).
3. `unlock_nvram_into_factotum(partition, kind, secret)`: the built unseal, then the `key` lines of Task 1 into `<mtpt>/factotum/ctl`.
4. `read_boot_unlock_secret`: the console passphrase, or — under the `platform-seed` policy — the seed from `/dev/platformseed`. That file does not exist (`port/src` has no such file) and is **built in this series** by the owner's word ("Build both"): a new file of `#c` in `port/src/devcons.rs`. **What feeds the seed is the owner's venue question, asked before this task starts.** Until it is answered, `passphrase`, `ephemeral` and `dual-operator` proceed.
5. `boot-activate --nvram <partition>` runs it before the supervisor; `unlock-ca [--nvram]` is the operator's sub-ca vault.
6. The design's `crypto::DefaultAeadPrimitives` and `ScrubBytes` do not exist; the code's `crypto::key::{Key, KeyCapability}` with `zeroize` is what is used (`nvram.rs:17-20`).

### Task 3 — `bootstrap.rs`: key genesis on `install`
1. **Scenario 1A** (`company-seed`): root `kid=1` and sub-authority `kid=2` Ed25519 pairs (`CertFlags::AUTHORITY`), the node's X25519 `NodeId`, the cluster `!psk`; the encrypted `kid=1` recovery bundle at `/cfg/r9/root-kid1.recovery`; `kid=1`'s `!signpriv` zeroized in memory; `rootCaPub` patched into `configuration.nix` with `patch_nix_attr_lossless`; the primary and operator vaults sealed with `commit_vault_record`; `/n/dom/<dom>/revoked.roar` started at `crl_seq = 1` (enrollsrv's `crl.rs`).
2. **Scenario 1B** (`standalone`): a personal `kid=1` CA and the full-stack `0x07` `MeshCert` (`crypto/src/cert.rs`), the same patch-back and sealing.
3. **Scenario 2** (`join`): the local X25519 and beacon Ed25519 pairs; the CSR by `tokenFile`, `bundleFile` or the 8-hex SAS; the returned `MeshCert` verified against `mesh.join.rootCaPub`; the vault sealed.
4. `install` runs it after the generation is staged and before the pointer is promoted; a failed genesis leaves no generation behind. `--yes` is the headless form; no console is needed for 1A and 2 with a token.
5. The disk formatting the rebuild plan's §8.2 names (`prep`, `flfmt`) is the installer's today and stays there.

### Task 4 — `agent.rs` and the `agent` subcommand
1. `run_fleet_pull_agent(remote_nix, arch)`: watch `/n/dom/<dom>/nodes/<sysname>.nix`; compare the active digest; on a change, `try_stage_and_verify` — stage, `TEST <gen> 60`, settle, a connectivity and CRL probe, then `CONFIRM`; on a failed probe, let the watchdog revert.
2. `agent --watch <path>` and the constants of the design (`POLL_LEASE_INTERVAL`, `POST_SWITCH_SETTLE`, `WATCHDOG_REVERT_SECS`).
3. **Fix the unit that cannot run**: `system.autoUpgrade.enable = true` emits `r9-cfg-agent` as `/bin/r9-rebuild agent --watch …` (`generation.rs:780-791`) and the subcommand does not exist today.

### Task 5 — the CLI's remainder
`probe_local_arch` from `#e/cputype` (the design's `/dev/cputype` does not exist); `status` reads the supervisor.

### Task 6 — `cpurc` and `termrc` collapse
The design's four lines (`/bin/factotum`; `r9-cc` when `/dev/virtio-ports/cc` exists — the device exists, `port/src/devvirtioport.rs:56`) move to where the bootstrap and the units put them. Factotum runs before the unsealing; `r9-cc` stays the unit `services.ccAgent` emits.

### Task 7 — the boot-string bridge
`r9.generation` and `r9.nvram` are written into the `9fat` menu by every generation (`generation.rs:1552-1556`) and nothing reads them back. Under QEMU the launcher of `LB-3` writes `r9_config=` and `r9_nvram=` into the boot string; a `plan9.ini` reader for real hardware is outside the series.

### Task 8 — the gate the rebuild plan already names (§11, NIX.2)
`boot-r9-bootstrap` and `boot-r9-bootstrap-x64`: a headless `install` of scenario 1B over a bare Fossil root; QEMU killed outright; a cold boot into the sealed `r9nvram`, the passphrase typed by the driver; a live `switch` that toggles a role and keeps `venti` and `fossil` running; `rollback`. The one gate per architecture that `D-16` keeps on the first-boot path.

---

## Verification (2× GREEN)
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml     # twice
cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml
cargo xtask check && cargo xtask clippy && cargo xtask test && cargo xtask test-user
cargo xtask std --arch aarch64 --program r9-rebuild && cargo xtask std --arch x86-64 --program r9-rebuild
nix run .#boot-r9-bootstrap && nix run .#boot-r9-bootstrap
nix run .#boot-r9-bootstrap-x64 && nix run .#boot-r9-bootstrap-x64
nix flake check --no-build
```

---

## Appendix — where the design and the code disagree
**`D-20`: each of these is the owner's decision, one by one, before this wave starts** — brought with a recommendation each. A wave's own task names the points it already decides (the right-hand column); the rest wait for the owner. At the series' close the design document is brought into line with what was decided.

| # | Point | Design | Code as built |
|---|---|---|---|
| 1 | CLI | 10 subcommands, `--config` (D:2087) | 8 commands, 12 flags, unknown flags rejected (`lib.rs:27-174`); Tasks 2–5 of both waves add the rest |
| 2 | `check` | `arch={:?}` (D:1843) | `arch=<str> … units=N` (`lib.rs:291`) |
| 3 | staging line | `Staged boot generation …` (D:1857) | `Staged … digest= units=` + the initrd line (`lib.rs:307`) |
| 4 | switch reply | `OK gen= kept= stopped= started=` (D:1506) | adds `reloaded=`, the desktop notes, `APPLIED`, `STATUS` (`lib.rs:330-363`) |
| 5 | manifest header | 4 fields (D:616) or 5 (D:1111) | 9 required fields (`generation.rs:937,1038`) |
| 6 | manifest args | split on `\|` (D:1157) | escaped and validated (`generation.rs:1193`) |
| 7 | `STATUS` | `testing(revert_to=,rem=Ns)` (D:1590) | `revert_to, deadline, remaining, session=` (`supervisor.rs:355`) |
| 8 | watchdog | default 120 s, clamp 5…3600 (D:50,1558) | `MAX_WATCHDOG_SECS` only (`supervisor.rs:14`); LB-1 Task 2 adds the clamp |
| 9 | crypto types | `DefaultAeadPrimitives`, `ScrubBytes` | `KeyCapability` + `Zeroizing` (`nvram.rs:17-20`) |
| 10 | dependencies | `r9-nixcfg`, `crypto`, `blake3` (D:78-82) | `r9-desktop-config`, `r9-nixcfg`, `r9-pkgstore`, `crypto`, `zeroize` |
| 11 | `--config` default | `/cfg/r9/configuration.nix` (D:1818) | mandatory (`lib.rs:142`); LB-1 Task 2 adds the default |
| 12 | rollback line | `Rolled back: {reply}` (D:1900) | `Rolled back to gen-NNNN kept=…` (`lib.rs:401`) |
| 13 | daemon argv | `/bin/venti/venti -c -a`, `/bin/fossil/fossil -c` (D:771,828) | `/bin/ventisrv --dev --index --listen`, `/bin/fossilsrv --dev --ctl --listen` (`generation.rs:271,336`) |
| 14 | stop | `/proc/<pid>/notepg` `term` (D:1622) | `Child::kill()` (`supervisor.rs:714-720`) |
| 15 | supervisor type | `SupervisorState` (D:1352) or `SupervisorDaemon` (D:1449) | generic `SupervisorState<B>` (`supervisor.rs:380`) |
| 16 | `test` | never persists the pointer (D:1879) | no `test`; `switch` always promotes (`lib.rs:328`); LB-1 Task 2 |
| 17 | apply | always through `/srv/r9-sup.ctl` | in-process `--apply` with `seeded` adoption (`lib.rs:345`) |
| 18 | classes | — | `reloaded` and session-owned `rio` are the code's own (`supervisor.rs:88-96`) |
| 19 | `r9-cfg-agent` | `agent` subcommand | the unit is emitted; the subcommand is absent (`generation.rs:780`); LB-2 Task 4 |
| 20 | `install --yes` | used by `bootrc` (D:2102), never specified | errors without `--yes` (`lib.rs:367`) |
| 21 | `unlock-ca` output | its line (D:1959) | the subcommand is absent; LB-2 Task 2 |
| 22 | supervisor errors | `ERR ` reply strings (D:1571,1682) | typed `SupervisorError`, never formatted (`LB-1` Task 1 formats it) |
