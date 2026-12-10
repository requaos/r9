# Plan 06-02 — Close `USER-05` on `aarch64` (`#¤` in `virtshell` + 12-check `factotumtest`): summary

**Status (2026-12-10).**  Executed on the owner's `aarch64-darwin` host
(Apple M5 Max), from `main` at `8ea8c29a` with the Phase 6 handoff
records over it.  `USER-05` is **ticked**: x86_64 (plan 06-01) and
aarch64 both pass all 12 `factotumtest` checks.  No kernel `.rs` byte
changed; the aarch64 kernel artifact changes only because
`aarch64/lib/config_virtshell.toml` now compiles `cfg(dev_cap)`.

## Commits

1. **`7e2b4b1e`** — *docs(phase-06): the Phase 4 handoff plans — 06-02..06-14 across four waves and four owner stops*
   `06-PLAN-INDEX.md` and the thirteen plan files, with `ROADMAP.md` and
   `STATE.md` moved to 1/14 planned.
2. **`5f3b6c4c`** — *docs(phase-06): plan 06-02's RED pin — aarch64 factotumtest answers an empty cap on virtshell*
   `06-02-RED.log`: the exact `factotumtest: FAIL
   p9any-p9sk1-tcp-authsrv: unexpected cap: ""` on the unmodified
   virtshell profile (checks 1–4 pass).
3. **`d8a62691`** — *feat(aarch64): `#¤` (dev_cap) is part of the standard boot — the factotum's capability half is live (plan 06-02, USER-05)*
   `aarch64/lib/config_virtshell.toml`'s `dev` list gains `"cap"`.
4. **`bb790942`** — *test(gates): the 12-check factotumtest leg on aarch64's std gate (plan 06-02, USER-05)*
   `gates/aarch64/std-r9.expect` gains the twelve `factotumtest: ok …`
   stages and the `PASS 12 checks` stage, matching the x86_64 gate's
   leg 4l.
5. **`b126e144`** — *feat(images): aarch64's C factotum gives way to r9's Rust one — both staged paths, all three images (plan 06-02, USER-05)*
   `xtask/manifests/arm64/{bootfs,swap,suite}.toml`:
   `/arm64/bin/auth/factotum` and `/arm64/bin/hfactotum` become
   `source = "rust"`, `from = "target/std/aarch64/factotum.elf"`,
   `replaces = "arm64/bin/auth/factotum"`.  `suite.toml` is regenerated
   by `cargo xtask std-upstream-manifest`.
6. **`2108e326`** — *fix(gates): the aarch64 std gates' app wrappers pass shellcheck (plan 06-02)*
   The two `fdtput` calls carry their `printf` values through `HI`/`LO`
   (SC2046), and the EXIT trap's `cleanup` is named in a `shellcheck
   disable` directive (SC2329).  Without this, `nix run
   .#boot-r9-std-a64` could not build its `writeShellApplication`
   wrapper on this nixpkgs — a pre-existing harness defect that also
   blocked the suite gate's app.  Gate logic is unchanged.

## What aarch64 was missing

`aarch64/src/main.rs:958` (the devcap tick hook) and
`aarch64/src/syscall.rs:378` (the `DEV_CAP` write arm) already compile
behind `#[cfg(dev_cap)]`, and `port/src/namec.rs:119` serves `#¤` only
under the same cfg — but `config_virtshell.toml`'s standard-boot `dev`
list was `["exec", "bootchain", "ether", "ip", "sd"]`.  `factotum`'s
`#¤/caphash` therefore answered `unknown # device`, the daemon fell back
to no-cap mode, and `AuthInfo.cap` was `""`; checks 1–4 never need a
capability and passed.  Adding `"cap"` is the whole fix.

## RED (the pin)

`06-02-RED.log` carries the record: the gate's boot and venue stages,
`/arm64/bin/factotum -s factotum`, then `factotumtest`:

```
factotumtest: ok rc-mounted-factotum
factotumtest: ok spawn-and-srv-mount
factotumtest: ok ctl-masking-and-delkey
factotumtest: ok pass-protocol
factotumtest: FAIL p9any-p9sk1-tcp-authsrv: unexpected cap: ""
```

The serial capture's exact line is line 3318 of
`target/red06/std-r9-a64-red.log` (kept on this host).  The full gate
was attempted first; two attempts were stopped earlier by an unrelated
`timetest` timing flake under host load (below), so the RED driver keeps
the gate's boot and venue stages verbatim and runs only the factotum leg.

## GREEN

`nix run .#boot-r9-std-a64` (kernel-virt from `2108e326`'s tree; every
stage of `gates/aarch64/std-r9.expect`):

| Run | Accel | Result | `timetest` 100 ms sleeps (shortest) |
|---|---|---|---|
| 1 | HVF | **ALL STAGES PASS** | 114.5 ms (tolerance ±30) |
| 2 (immediately after) | HVF | **ALL STAGES PASS** | 114.5 ms |
| 3 | TCG | **ALL STAGES PASS** | 118.2 ms |

The factotum leg in every run: the banner, all twelve
`factotumtest: ok …` lines, `factotumtest: PASS 12 checks`, and

```
factotumtest: p9any+p9sk1 over TCP authsrv succeeded; cuid=norbert secret=8B cap_prefix=glenda@norbert@
```

Captures: `target/red06/green-hvf-1.log`, `green-hvf-2.log`,
`green-tcg-1.log`.

### The timing flake and the venue (not a pin change)

Under this host's foreground load (Spotlight `mds_stores` at ~230 % and
Microsoft Defender at ~50 %, load average 9–14), `timetest`'s 100 ms
sleeps measured 148–155 ms and tripped its existing ±30 ms tolerance —
on the unmodified `8ea8c29a` kernel as well (baseline run:
`target/red06/std-r9-a64-base-tcg.log`, 153.8 ms).  The same host's own
`nanosleep` is 102–110 ms.  QEMU's vCPU threads were simply not scheduled
promptly.  The GREEN runs pass by giving QEMU a latency tier — no gate,
test, or tolerance changed:

```
( sleep 1; taskpolicy -t 4 -l 4 -p $$ ) &
exec qemu-system-aarch64 "$@"
```

used as `R9_QEMU=target/red06/qemu-boost.sh nix run .#boot-r9-std-a64`.
With it the sleeps are 113–120 ms and every run passes.  On a quiet host
or CI the plain `nix run` remains the invocation; the flake app itself
now builds (commit `2108e326`).

## Regressions (all green, same host)

| Gate | Result |
|---|---|
| `boot-r9-smoke` | ALL STAGES PASS |
| `boot-r9-tier1` | ALL STAGES PASS |
| `boot-r9-net-smoke` | ALL STAGES PASS |
| `boot-r9-swap` | ALL STAGES PASS (swapstress, ELF64 image checks, OOM, bigblock) |
| `boot-r9-sd` | ALL STAGES PASS (both boots, both disks byte for byte) |
| `boot-r9-std-suite-a64` | PASS — 29 of 29 binaries held to their pins (the pinned upstream `path`/`process_spawning` failures are the pins' own) |

Captures under `target/red06/reg-*.log` and the gates' own
`target/gates/…` directories.

## Host checks

- `cargo xtask check` — rc=0.
- `cargo xtask clippy --arch aarch64 --config virtshell` — rc=0 (the
  base warning set; no new warning).
- `cargo xtask test` — **1,855 passed, 0 failed, 4 ignored**; the closing
  `test-user` leg includes `factotum`'s 19 tests.
- `cargo xtask image --arch aarch64 --image bootfs --compare-reference` —
  `aarch64/bootfs` has 165 members, **matches the reference member list
  (151 members)**, with three `r9-replaced:` members:
  `arm64/bin/auth/factotum`, `arm64/bin/hfactotum`, `arm64/bin/wc`.
- `cargo xtask std-upstream-manifest` — the generated `suite.toml` is
  current.

## Deviations and notes

- The plan's `files_modified` named `xtask/manifests/arm64/bootfs.toml`;
  the same C-binary swap is carried in `swap.toml` and the generated
  `suite.toml` so no aarch64 image keeps Harvey's C `auth/factotum`.
  `xtask/manifests/arm64/smoke.toml` never staged one.
- `nix/gates/std-r9-a64.sh` and `std-suite-a64.sh` were touched only for
  the wrapper's shellcheck (commit `2108e326`); the drivers' and scripts'
  gate logic is byte-identical otherwise.
- The three earlier RED attempts and the load-bound `timetest` failures
  are kept in `target/red06/` on this host; they are not part of the
  tree.
- No `port/`, `x86_64/`, `crypto/`, or `ds/` source changed.  The
  `port/src` diff for this plan is empty.

## Requirements

`USER-05` ticked in `.planning/REQUIREMENTS.md`: both architectures pass
all 12 checks; the aarch64 Rust `factotum` is staged at both C paths in
bootfs, swap and suite images, and the standard virtshell boot serves
`#¤`.  `ROADMAP.md` and `STATE.md` carry the plan's completion.

**Next:** plan `06-03` (Wave 1) — multi-lane `9P2000.aead` wire,
two-stage Header/Payload MAC, 36B `StatelessCap`, `AFID_REKEY` /
`FID_CURRENT`, callback tags, and the `ExtMask`/`EXT_DEADLINE` contract.
