# Wave LB-1: the activation, the resident supervisor and the hooks (`D-12`, `D-13`, `D-15`)

* **Worktree / branch:** `../wt-lb1` / `feat/launch-base-activation` (from `main`)
* **Exclusive scope:** `sys/src/libstd_r9/examples/r9-rebuild/src/{lib,supervisor,generation}.rs` and `tests/`, `sys/src/lib/r9-nixcfg/src/**`, `nix/modules/r9/*.nix`, `tools/nixcfg-parity/**`, `gates/nixcfg/**`, `docs/r9-nix-options-reference.md`, `nix/gates/r9pkgs-switch-r9*.sh`, `gates/{aarch64,x86_64}/r9pkgs-switch-r9.expect`, the bootstrap fixture and the `flake.nix` lines of the two new apps.
* **Depends on:** `main`. `LB-2` and `LB-3` both wait for it.

## Hard rules
- **Zero kernel edits.** Everything this wave needs from the kernel exists: `#|` (`port/src/devpipe.rs`), posting a descriptor at `/srv` by writing a decimal fd (`port/src/devsrv.rs:264-296`), `#c/sysname` (`port/src/devcons.rs:1181-1188`).
- **No output line and no subcommand of today's `r9-rebuild` changes.** `gates/aarch64/r9pkgs-switch-r9.expect`, `inst` (`examples/inst/src/wizard.rs:1023-1041`) and the host tests pin them. Commands are added; nothing is renamed; `--apply` keeps its meaning.
- **Where `docs/r9-rebuild-cmd-design.md` disagrees with the code as built, this wave keeps the code's tested form**, except where a task below says otherwise. The owner decides each of the 22 points before `LB-2` starts (`D-20`); the list is in `LB-2`'s appendix.
- **The nvram unsealing is not here.** `LB-1` ships a `boot-activate` that takes no `--nvram`; `boot.nvram.unlockPolicy = "ephemeral"` is the gate's policy.
- `#![forbid(unsafe_code)]` everywhere. No AI attribution in commits. No push without the owner's word. *(As built, for the owner: `r9-rebuild`'s library crate root is `#![deny(unsafe_code)]` — it was `forbid` on `main` — with two `#[allow(unsafe_code)]` forks in `activation.rs`; the hooks must run in `init`'s name-space group and only `std::os::r9::fork` leaves a child in it. Every other crate the wave touches is `forbid`, with no `unsafe`. `README.md` §5 lists every correction of the 2026-12-18 text.)*

## Read first (context budget ~45k tokens)
1. `docs/r9-rebuild-cmd-design.md` §5 (lines 1347–1691) and §7 (1793–2108).
2. `sys/src/libstd_r9/examples/r9-rebuild/src/{lib,supervisor}.rs` and `tests/supervisor.rs`.
3. `nix/gates/r9pkgs-switch-r9.sh` and `gates/aarch64/r9pkgs-switch-r9.expect` — the one gate that drives a configuration today, by hand.
4. `port/src/devsrv.rs:176-296`, `sys/src/libstd_r9/examples/boot/src/lib.rs:262-299`, `examples/init/src/lib.rs:186-242`.

---

## Tasks (RED → Implement → 2× GREEN)

### Task 1 — the resident supervisor (`supervisor.rs`)
1. `SUPERVISOR_SRV_PATH = "/srv/r9-sup.ctl"` and `post_srv_descriptor(path, file)`: remove a stale entry, create it OWRITE, write the decimal fd. *(As built: the std's `std::os::r9::post_service` is that function.)*
2. Open `#|/data` and `#|/data1`; post the client end at `/srv/r9-sup.ctl`; serve commands on the server end.
3. A resident state over today's `SupervisorState<HostProcessLauncher>`: root prefix, current generation, running units with a restart count, the watchdog. `activate_generation(gen, persist)` returns the summary line.
4. `run_supervisor_event_loop`: one tick a second, and each tick is `tick(now)` — watchdog revert and crashed-unit restart, both written and tested already (`supervisor.rs:515-552`) and driven by nothing today.
5. `handle_ctl_command`: `SWITCH <gen>`, `TEST <gen> <secs>`, `CONFIRM`, `STATUS`; an `ERR ` reply for every refusal. `send_supervisor_rpc(line)` writes and reads once.
6. **Pins first**, on the mock launcher: a `SWITCH` to a generation that keeps `venti` and `exportfs` running (same PIDs); a `TEST` whose watchdog reverts when no `CONFIRM` comes; a crashed unit restarted on the next tick; an unknown command answered `ERR `.

Stays as the code has it, against the design: a stop is `Child::kill()` (the design's `/proc/<pid>/notepg` is not built); the `reloaded` and `session_pending` classes stay; the `STATUS` text is the code's.

### Task 2 — the CLI (`lib.rs`)
1. `boot-activate [--gen <id>] [--root <dir>]`: the generation from the flag, else from `/cfg/r9/current`, else the named error; then the supervisor of Task 1.
2. `test --config <path> [--revert-after <secs>]`: clamp 5…3600, default 120. It stages the generation **without promoting `/cfg/r9/current`** (today's `switch` always promotes) and sends `TEST`.
3. `confirm`, `status`.
4. `switch` and `rollback` go through `/srv/r9-sup.ctl` when it is posted and fall back to today's in-process `--apply` when it is not, so the host tests and a guest without a supervisor keep working.
5. `--config` defaults to `/cfg/r9/configuration.nix`. *(As built: for every command but `test`, which takes its configuration from the flag.)*
6. `apply_sysname` on `switch`: a write to `#c/sysname`, which only the hostowner may make (`devcons.rs:766-787`); a refused write is reported, not swallowed.

### Task 3 — the hooks, on both sides of the parity gate
1. `boot.preActivationCommands`, `system.activationScripts.<name>`, `boot.postBootCommands`: lists of lines in Nix (`nix/modules/r9/*.nix`), attrs and lists in the Rust schema, projected into `normalizedSpec`, with positive and negative fixtures in `gates/nixcfg/` and `tools/nixcfg-parity`, an entry in the options audit, and a row in `docs/r9-nix-options-reference.md`.
2. `boot.kernelProfile` (a string naming a kernel package) and `boot.service` (`terminal` | `cpu`), the same way. Their host consumer is `LB-3`.
3. `generation.rs` writes `gen-NNNN/hooks/<phase>/<name>` and `hooks.manifest` (phase, order, name, hash); both enter the generation digest.
4. `boot-activate` runs the hooks through `/bin/rc` — pre-activation, activation scripts, the units, post-boot — and prints the lines of the contract (`README.md` §2). The first failing hook stops the activation unless it is declared `continueOnError`.

### Task 4 — the four generated files get their readers
Inside the activation, each pinned first: `svc/env.seed` into `#e`; `svc/timezone` where `init` reads the timezone (`init/src/lib.rs:159-185`); `svc/namespace.extra` through a stable include path that `/lib/namespace` names *(as built: applied directly, through `init`'s own `newns::add`; no include path is added to `/lib/namespace`)*; `svc/plan9.ini.frag` stays what the boot-menu writer reads.

### Task 5 — a missing package blob is an error
`package_blob` (`generation.rs:1956-1976`) writes a text placeholder as the binary when `cfg/r9/pkgs-store/<score>` is absent. It returns an error naming the score, the package and the bin instead, unless the caller is a host test (`--allow-stub-blobs`). `LB-3`'s image build stands on this.

### Task 6 — the bootstrap that `exec`s `init` (D-12)
1. `/rc/bin/r9-bootstrap`, an rc file in the base tree, named by the boot string (`init=/rc/bin/r9-bootstrap [-c|-t] [-m]`; the words of `#e/init` replace the derived command, `boot/src/lib.rs:283-296`). It follows the contract in `README.md` §2, then `exec /<objtype>/init $*`.
2. The key is spelled `r9_config=`: both kernels' parsers take any non-empty key before `=` (`x86_64/src/platform/q35/mb2.rs`, `aarch64/src/platform/virt/bootconf.rs`), and rc cannot hold a dotted name. `r9-nixcfg-rebuild-plan.md` §10.1 writes `r9.config`; recorded for the owner.
3. A root without `/cfg/r9` prints nothing and runs `init` as before.
4. The base tree carries what must resolve before `newns` — `/bin/{rc,r9-rebuild,bind,cat,test}` and `/rc/lib/rcmain` — because the bootstrap runs before `init` builds a namespace. The gates of Task 8 are its pin. *(As built: the bootstrap and the launch base's `termrc`/`cpurc` are fixtures under `xtask/fixtures/root/`, copied into the stage by the switch gates; `LB-3`'s image build puts them in the base tree. The bootstrap installs and `exec`s `init`; `termrc`/`cpurc` start `boot-activate` — `init`'s rc children share its name space, and nothing bound before its `newns` does. The pin is Task 7's gates.)*

### Task 7 — the gates
1. **The aarch64 switch gate** drops its hand-written `termrc` and boots through the bootstrap. It gains a third boot: hard kill, reboot, and `discover` running under the supervisor with the generation's binaries bound. Its `switch` and `rollback` go through `/srv/r9-sup.ctl`; it gains a `test --revert-after` leg that reverts by watchdog and one that `confirm`s.
2. **An x86_64 twin**: `nix/gates/r9pkgs-switch-r9-x64.sh` and `gates/x86_64/r9pkgs-switch-r9.expect`, the apps `boot-r9-r9pkgs-switch` and `boot-r9-r9pkgs-switch-x64`, and a CI job for each (neither has one today).
3. **A hook gate**: a configuration whose three hooks each print a marker, and a leg whose middle hook fails, where `r9-system: FAIL system.activationScripts/<name>` is the last line and the units that follow never start. *(As built: both are legs of the switch gate itself — the markers in every boot, the failing middle script its boot 3 — not a third gate.)*

---

## Verification (2× GREEN)
```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml     # each twice
cargo xtask check && cargo xtask clippy && cargo xtask test && cargo xtask test-user
cargo xtask std --arch aarch64 --program r9-rebuild
cargo xtask std --arch x86-64 --program r9-rebuild
nix run .#boot-r9-r9pkgs-switch && nix run .#boot-r9-r9pkgs-switch
nix run .#boot-r9-r9pkgs-switch-x64 && nix run .#boot-r9-r9pkgs-switch-x64
nix flake check --no-build
```
The aarch64 legs run under TCG on an x86_64 host; the owner's Darwin venue is the pass that counts for them. Record: the per-boot wall clock of each gate, before and after.

Commit cleanly on `feat/launch-base-activation` and report the commit hashes, the test counts, and the gate captures before asking for the landing word.
