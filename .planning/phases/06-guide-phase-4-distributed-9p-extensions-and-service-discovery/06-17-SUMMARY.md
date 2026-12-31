# Plan 06-17 — Real File/Block Durability Barrier & Power-Fail Proof (`DIST-17`, `DIST-18`)

**Status (2026-12-31): IMPLEMENTATION COMPLETE; host/build verification green twice; a64 forced QEMU power-cut gate green twice; x64 live gate PASSED twice on the x86_64 Linux KVM venue (see `06-X64-KVM-HANDOFF.md` Results). `DIST-17`/`DIST-18` remain unticked for 06-24 closure. No push; owner review required before Wave 7.**

- **Baseline:** `58289e55` (owner-approved 06-16 contract freeze).
- **Verified head:** `a0babd26` on `planning/phase-6-decisions-d17-d27`, rebased onto `origin/main` `9d477937` (not pushed).
- **Plan/contract:** `06-17-PLAN.md`, `06-16-PLAN.md`, `docs/mesh/domstate.md`, `docs/architecture/storage-durability.md`.

## Delivered artifacts

- **fd 52 `SYNC` ABI + std forwarding:** raw syscall + dispatch on x86_64/aarch64/riscv64; `File::fsync`/`File::datasync` issue the real fd-based barrier instead of returning success; errors containing `not implement`/`unsupported` map to `ErrorKind::Unsupported`.
- **namec/devsd durability:** `namec::sync_chan` routes `DEV_MNT -> Mnt::sync` and `DEV_SD -> devsd::sync`; `SdDurability::{WriteThrough, Flush, Unsupported}` published per unit; virtio-blk `FLUSH` waits for real status and propagates `UNSUP`/`IOERR`; raspi4b/riscv64 SD report unsupported; lock-rank/IRQ rules preserved.
- **Reusable block trait + file servers:** `venti::blockdev::{DurabilityCapability, DurableBlockDevice, require_durable}`; Fossil/Venti `FileBlockDev` preserve `Unsupported` vs `Io` and implement host/r9 FUA barriers; `fossilsrv::Handler::sync` flushes pending FID contents and both store devices before `Rsync`; volatile loopback/ramfs refuse durable sync.
- **Client/server barrier path:** local extended mounts negotiate `FEAT_BURST_FENCED_WRITES`; `devmnt` services pending lease revokes before fenced sync (pumping readable callbacks), adopts revoke generations, and classifies non-fenced `Tsync` refusal as unsupported; `fossilsrv` advertises fenced writes and supplies `authenticated_client_id`.
- **Probe + forced-cut gates:** `fstest --durability-probe` / `--durability-verify` with ramfs refusal, raw checksummed WAL/atomic fixtures, explicit cutpoint markers that park for host SIGKILL, and per-record WAL validation; `gates/storage/durability-powerfail.expect`, `nix/gates/durability-powerfail-{a64,x64}.sh`, flake apps `boot-r9-durability-powerfail-{a64,x64}` (x64 apps in the x86_64-linux section).
- **Host pins:** `port/tests/durability_barrier.rs` (8 tests) plus devsd/virtio/NVMe/Fossil/Venti unit and integration tests.
- **Docs:** `docs/architecture/storage-durability.md` (fd 52 ABI, per-backend capability matrix, barrier sequences, error mapping, evidence tiers).

## RED evidence

`06-17-RED.log` (captured at `58289e55` before implementation): `MemDevice`/`SparseDevice` flush returned `Ok(())` while volatile; `DurableBlockDevice`/`DurabilityCapability` absent; baseline `fsync`/`datasync` returned `Ok(())`; new integration test failed to compile (missing `port::devsd::SdDurability`/`sync`, `venti` dev-dep); existing devsd tests passed (24); gate dry-run failed explicitly. No existing assertion was weakened.

## GREEN evidence — host/build twice at `a0babd26`

Both consecutive runs executed all 17 commands from the plan with exit 0 and identical counts. Raw logs: `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/wave6-verify-{1,2}.log`.

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test -p port --test durability_barrier` | 8 passed | 8 passed |
| `cargo test -p port devsd_tests` | 28 passed | 28 passed |
| `cargo test -p drivers virtio_blk_tests` | 21 passed | 21 passed |
| `cargo test -p drivers storage::nvme_tests` | 21 passed | 21 passed |
| `cargo test -p venti blockdev` | 5 passed | 5 passed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/fossilsrv/Cargo.toml --lib` | 15 passed | 15 passed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/ventisrv/Cargo.toml --lib` | 21 passed | 21 passed |
| `cargo test -p port --test aead_p0_resilience --test aead_p1_reliability --test aead_p2_multipath --test certified_export_parity --test certified_multipath` | 66 passed | 66 passed |
| `cargo xtask test-9p` | 976 passed (78 result blocks) | 976 passed |
| `cargo xtask test-user` | 1320 passed, 2 ignored (50 blocks) | 1320 passed, 2 ignored |
| `cargo xtask check` / `clippy` | exit 0 | exit 0 |
| `cargo xtask test` | 6112 passed, 0 failed, 11 ignored (288 blocks) | 6112 passed, 0 failed, 11 ignored |
| `cargo xtask build --arch x86-64` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64` | exit 0 | exit 0 |
| `cargo xtask build --arch x86-64 --config q35cpu` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64 --config virtshell` | exit 0 | exit 0 |

## Live gates

### aarch64 — PASSED twice consecutively

```sh
nix run .#boot-r9-durability-powerfail-a64
```

- Logs: `.../opencode/durability-a64-rebased-final-{1,2}.log`; matrix TSVs `.../opencode/durability-a64-rebased-matrix-{1,2}.tsv`; captures retained under `target/gates/durability-powerfail-a64/`.
- Matrix copies: `.../opencode/durability-a64-matrix-{19,20}.tsv`; identical 16 data rows (2 cache legs × 8 cuts), SHA-256 `aeab36deb6e2dff00ca3263669a448ab5a70d193dcbf8d165f77c4ef1c510fd7` both runs.
- Cache legs asserted by bind-time driver logs: `writeback` (`#S/sdF0: virtio-blk: 131072 sectors (64 MiB), a flush after every write`; CONFIG_WCE false, FLUSH true) and `writethrough` (`write-through`; CONFIG_WCE cleared).
- Cut matrix: `before-temp-data-flush`, `after-temp-flush-before-rename`, `after-rename-before-parent-sync`, `after-parent-sync`, `before-intent`, `after-intent-before-effect`, `after-effect-before-reply`, `after-reply-before-response` on both legs; every cut boot was SIGKILLed at its named cutpoint and every fresh verify boot printed `fstest: durability-recover PASS` and exited 0.
- Raw image SHA before/after every row: `3b6a07d0d404fab4e23b6d34bc6696a6a312dd92821332385e5af7c01c421351` → `8e8b26ccd71af467e812bc0d0b3e407471ee9fa744a70f1c38410cea01e458ad` (identical across both runs).

### x86_64 — PASSED twice on the KVM venue (2026-12-31)

```sh
nix run .#boot-r9-durability-powerfail-x64
```

Passed twice consecutively from the clean branch checkout (`e3810548`, `R9_ACCEL=kvm`), 16 data rows per run (`writeback`/`writethrough` × 8 cutpoints). Captures: `target/gates/x64-kvm-final-2026-12-31/durability-powerfail-x64/run{1,2}/`. The first attempt hit a `durability FAIL stale lease generation` race at the `before-intent` cutpoint; fixed in `59a124fc` (devmnt adopts the post-write `Tlease_revoke` before retrying `Tsync`). Details in `06-X64-KVM-HANDOFF.md` Results.

### Evidence boundary and limitations

This is QEMU/model forced-power-cut evidence only: no physical NVMe/SD or minimega/power-supply claim. Host `FileBlockDev` sync_all is adapter semantics, not physical power evidence. NVMe flush/FUA is host/model-tested; physical hardware and raspi4b/riscv64 SD stay explicitly unclaimed/`Unsupported`.

## Integration fixes discovered by the live gate

- Serviced/pumped readable lease-revoke callbacks before `Tsync` and adopted revoke generations in `devmnt`/`devpipe` (`2308757d`, `13e4bd43`); negotiated fenced sync on local extended mounts (`584796f6`) and classified non-fenced refusal as unsupported (`21ce1f30`).
- Gate harness: patched a64 initrd into DTB and logged named cache features (`4056fb50`), distinguished echoed failure markers (`229b2bb7`), parked guest at each named cutpoint so host SIGKILL lands at the injection point (`7cdd76c9`), recorded full cache-mode line (`80d03307`).
- Probe/verifier: validated raw records separately (`732291f2`), fixed the 7-byte `R9DURv1` magic comparison (`b17c0b82`), and validated each concatenated WAL record individually (`78e850a5`). Temporary diagnostic prints were removed before final verification.

## Ownership note

`DIST-17`/`DIST-18` remain unticked until later plans deliver Raft/domstate/journal/quota and 06-24 closes the matrix. There is no AI/Claude co-author trailer; branch is not pushed.
