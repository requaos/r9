# Plan 06-07 — Legacy bounce gateway, `rfork(RFNOLEGACY)` & plan9port interop (`DIST-07`): summary

**Status (2026-12-10).**  Executed on the owner's `aarch64-darwin` host
from `main` at `2162d3db`.  `DIST-07` is **ticked**: the gateway, the
bit-18 containment and the threat-model update are built and host-pinned;
the x86_64 interop gate is committed for the Linux/CI venue and was not
runnable on this Mac.  The 9front leg remains the later owner's-host leg
of D-04.

## Commits

1. **`e852aa01`** — *docs(phase-06): plan 06-07's RED pin — no legacy
   gateway, no untrusted_wire, no RFNOLEGACY*
   `06-07-RED.log`: `legacy_9p_test` fails with `unresolved import
   port::legacy_9p`, no `set_no_legacy_hook`, and no `untrusted_wire`
   field; the old arch pin asserts bit 18 *outside* `RFORK_SUPPORTED`.
2. **`57ccfff3`** — *feat(port): the legacy 9P bounce gateway and
   RFNOLEGACY containment*
   `port/src/legacy_9p.rs`, `port/src/exportfs.rs` (shared
   `dispatch_base`), `port/src/dat.rs`, `namec.rs`, `pgrp.rs`,
   `fdgrp.rs`, the two arch `cache.rs` files, `Proc::no_legacy`, the
   live bit-18 masks, `factotum`'s `RFNOLEGACY`, and the factotumtest
   probe.
3. **`ee56df00`** — *docs(gates): record the N10 bounce boundary and add
   the legacy 9P interop gate*
   `docs/threat-model.md`, `xtask/tests/threat_model.rs`'s Phase 6
   status, `UNSAFE-AUDIT.md`, the services manifest's factotumtest entry,
   `gates/x86_64/legacy-9p.expect`, `nix/gates/legacy-9p-x64.sh` and the
   flake app.

## Gateway

`port/src/legacy_9p.rs` (`#![forbid(unsafe_code)]`) recognizes exactly
`9P2000`, `9P2000.u`, `9P2000.e` and `9P2000.L` and answers `Tversion`
with `msize[4] version[]` only — no D-05 `epoch[2]` tail, no AEAD
envelope or extension TLVs.  The base operation set is the same
`dispatch_base` the sealed `ExportSession` uses, so legacy and native
peers see one implementation.

Two bounce frames are pre-allocated at boot (`reserve_bounces`) and
retained in a pool; each frame is copied in, decoded in place, and
released by zeroizing the whole buffer (`zeroize`) and calling the
registered arch cache hook.  x86_64 probes CPUID leaf 7 EBX bit 23 and
uses `CLFLUSHOPT`, falling back to `CLFLUSH` on `qemu64`/TCG, then
`MFENCE`; aarch64 reads CTR_EL0's line size and runs `DC CIVAC` over the
range followed by `DSB ISH`.  Both routines carry `// SAFETY:` comments
and are recorded in `UNSAFE-AUDIT.md` (x86_64 2 blocks, aarch64 3).
`LegacySession::scrub_cycles` and `bounce_scrubbed` are the host-visible
proof of the ingress/egress cycle.

`mark_untrusted` sets `Chan::untrusted_wire`; `dup` and `op_clone` carry
it.  A process carrying bit 18 is refused at:
`namec::walk_one`, `walk_one_union`, `open_chan`, `redirect_clone` and
every mount crossing in `namec_walk`; `Pgrp::bind`; and `sys_mount`
(before the fd's session is used).  `sys_rfork` refuses to hand an
untrusted fd table to a child unless `RFCFDG` empties it.  The flag is
inherited across `rfork`, preserved across `exec` (no reset), and
`RFNOLEGACY` is now in both arch `RFORK_SUPPORTED` masks (`0xc3c7f`).

`factotum`'s daemon child now takes
`RFNAMEG | RFNOTEG | RFNOLEGACY` (and still `private`/`noswap`), so the
RFC §10.3 mandate is live.  `factotumtest --probe-rfno-legacy` is the
in-guest `TEST_MMU_RFNOLEGACY` probe (bit 18 accepted twice, idempotent).

## Threat model (N10)

Section 5's two legacy rows now carry the status
`implemented and host-tested in Phase 6; not used by a booted kernel`.
The row text records the zeroize + `CLFLUSHOPT`/`DC CIVAC` scrub and the
walk/open/bind/mount/inherit refusals.  Section 7 gains the N10
disposition bullet: the boundary is that cleartext exists only inside the
two pre-allocated bounce frames, scrubbed on release.  `xtask`'s
`threat_model` test grows the Phase 6 status constant but stays 10/10.

## Verification

| Check | Result |
|---|---|
| `cargo test -p port --test legacy_9p_test` | 5/5 |
| `cargo xtask test` | **1,962 passed, 0 failed, 4 ignored — twice** |
| `cargo xtask test-9p` | 24 legs / 346 tests — twice |
| `cargo xtask check` | rc=0 — twice |
| `cargo xtask clippy` | rc=0 — twice; both arch legs rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `cargo xtask std --arch {aarch64,x86-64} --program factotumtest` | rc=0 |
| `boot-r9-smoke` | ALL STAGES PASS |
| `boot-r9-std-a64` | ALL STAGES PASS, `factotumtest: PASS 12 checks` |
| `boot-r9-legacy-9p-x64` | committed; x86_64-Linux only, not run on this host |

## Deviations and notes

- The live interop gate is committed but unrun here: the flake app is
  gated to `x86_64-linux` and this host is `aarch64-darwin`.  It boots
  the services image with `hostfwd=tcp::564-:564`, runs the in-guest
  `--probe-rfno-legacy`, then mounts the guest from host plan9port `9p`.
  The services image's `exportfs` is the Harvey binary on the guest's
  own TCP stack; the Rust gateway's wire path is host-pinned by
  `legacy_9p_test`, and the gateway-on-TCP wiring rides with 06-08's
  listener.
- The probe lives in `factotumtest` (outside the plan's listed files)
  because it is already the std gate's rfork/namespace exerciser; the
  services manifest gains the binary so the legacy gate can run it.
- `port/src/legacy_9p.rs` uses the pinned `zeroize` crate
  (`default-features = false`), already in `Cargo.lock` through `crypto`;
  the only lockfile change is `port`'s dependency edge.
- `test-9p` does not pick up `legacy_9p_test` (its port-test list is
  explicit); `cargo xtask test` runs it, which is the plan's named gate.
