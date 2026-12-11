# Phase 6 — Owner Stop 1 (Wave 1, plans 06-02 … 06-08)

**Prepared:** 2026-12-10 on the owner's `aarch64-darwin` host, at
`1a497233` over the phase base `8ea8c29a`.  Nothing in this wave has
been pushed.

**Read this with:** `06-WAVE-1-PORT-DIFF.patch` (the cumulative
`port/src` diff, 13 files, +1,814/−297), `06-02-SUMMARY.md` …
`06-07-SUMMARY.md`, and `06-08-RED.log` / `06-08-SUMMARY.md` for the
open blocker.

> **Post-stop update (2026-12-11).** The owner pushed the wave.  The
> certified `Noise_IKpsk2` + `MeshCert` leg is now green on the aarch64
> `socket_vmnet` bridge (`b6d1da0f`, with the `ec37b4d3` kstack fix);
> the fixed-seam slirp gate remains green.  The body below is retained
> as the stop-time snapshot; `DIST-15` is not ticked pending the x86_64
> CI leg and the owner's review.

---

## 1. What is done

| Plan | Requirement | Outcome |
|---|---|---|
| 06-02 | `USER-05` (aarch64) | `#¤` (`dev_cap`) in the standard boot; the 12-check `factotumtest` leg in `boot-r9-std-a64`; Rust `factotum` replaces both arm64 C paths in bootfs/swap/suite. Ticked. |
| 06-03 | `DIST-13` | Multi-lane wire, 19-byte HKDF info, two-stage Header/Payload MAC, 44-byte minimum, 36B `StatelessCap`, `AFID_REKEY`/`FID_CURRENT`, callback-tag partition, mandatory/advisory `ExtMask`, relative `EXT_DEADLINE`. Ticked. |
| 06-04 | `DIST-14` Part A | `Noise_IKpsk2` (296B/112B), 152B `MeshCert`, 144B `SignedCrlHeader`, 48B `CapGrant`; X25519/Ed25519 pinned. |
| 06-05 | `DIST-14` Part B | factotum `proto=noise_ik`, `mesh_ca`/`mesh_id`/`mesh_peer`/`mesh_crl`, cert/CRL verification with hot reload, `domctl`. `DIST-14` ticked. |
| 06-06 | `DIST-15` Part A | `port/src/exportfs.rs` (`ServerBootstrapDriver` with `msize/version/epoch[2]`, full-frame `H_0`, `FactotumRpcChan` Noise completion, `ExportSession`, O(1) `verify_active_cap_entry`, listener seam); `devmnt` `ClientBootstrapDriver`, `DEV_IP` fversion, callback queue, `poll_sessions` on both arch ticks. |
| 06-07 | `DIST-07` | `port/src/legacy_9p.rs` four cleartext dialects over two pre-allocated bounce frames (zeroize + `CLFLUSHOPT`/`CLFLUSH`+`MFENCE` / `DC CIVAC`+`DSB ISH`); `Chan::untrusted_wire` refused at walk/open/bind/mount/inherit under bit 18; factotum takes `RFNOLEGACY`; N10 recorded. Ticked. |
| 06-08 | `DIST-15` Part B | **Transport half GREEN**: `#m` listener/dialer, slirp two-guest gate, sealed mount and remote ELF64 exec (a64 HVF ×2 / TCG ×2); the certified `Noise_IKpsk2`+`MeshCert`+CRL leg remains open. |

**Requirements status:** `DIST-07`, `DIST-13`, `DIST-14` ticked;
`DIST-15` Part A built, Part B blocked; `USER-05` remains ticked.

## 2. Cumulative `port/src` diff

`06-WAVE-1-PORT-DIFF.patch` is `git diff 8ea8c29a..HEAD -- port/src/`:

```
17 files changed, 2600+ insertions(+), 335 deletions(-)
```

The new files are `exportfs.rs`, `legacy_9p.rs` and `mesh.rs`; the
largest deltas are `chan/transport.rs`, `chan/wire.rs`, `devmnt.rs`,
`exportfs.rs`, `mesh.rs` and `devip/proto.rs`.

Every new Phase 6 `port/` module is `#![forbid(unsafe_code)]`
(`exportfs.rs`, `legacy_9p.rs`).  No fifth unsafe floor was added.

**Unsafe delta:** `x86_64/src/cache.rs` (2 blocks: CPUID-gated
CLFLUSHOPT/CLFLUSH, MFENCE) and `aarch64/src/cache.rs` (3 blocks:
CTR_EL0, DC CIVAC, DSB ISH), every site `// SAFETY:`-commented and
recorded in `UNSAFE-AUDIT.md`.

## 3. Open blocker — `DIST-15` Part B / 06-08

The owner chose option 1, and the missing half is built:
`port/src/mesh.rs` (`#m` export/mount), the shared sealed client, the
fid-aware `ExportVfs::walk`, the D-05 epoch tail in
`negotiate_dialect`, and the devip pre-established read fix.

The live TWRITE fault was the ~2 KiB BLAKE3 transcript in
`ServerBootstrapDriver` overrunning the deep serve stack; boxing the
driver fixed it (`06-08-RED.log` has the stage-4 halt and the
host-driven reproduction).  The slirp two-guest gate now mounts and
executes the remote ELF64 on aarch64 (HVF ×2, TCG ×2).  The
`Noise_IKpsk2`/`MeshCert`/CRL certified variant remains open; the gate
uses the D-16 seam.

## 4. Evidence at this stop

| Check | Result |
|---|---|
| `cargo xtask test` | 1,962 passed, 0 failed, 4 ignored (twice on 06-07; again on the option-1 tip) |
| `cargo xtask test-9p` | 24 legs / 346 tests (twice on 06-07; again on the tip) |
| `cargo xtask check` / `clippy` | rc=0 (twice on 06-07; again on the tip) |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `cargo xtask std --arch {aarch64,x86-64} --program factotumtest` | rc=0 |
| `boot-r9-smoke` | ALL STAGES PASS |
| `boot-r9-std-a64` | ALL STAGES PASS, `factotumtest: PASS 12 checks` |
| `boot-r9-legacy-9p-x64` | committed; x86_64-Linux venue, unrun here |
| `boot-r9-mesh-two-vm-a64` | **HVF ×2 + TCG ×2 PASS**, remote `hello from std on r9` |
| `boot-r9-mesh-two-vm-x64` | committed; Linux/CI venue, unrun here |

The q35/x86_64 live gates remain CI/Linux-host tasks (the established
venue rule); this host ran the aarch64 live gates.

## 5. What the owner is asked to approve

- The cumulative `port/src` diff in `06-WAVE-1-PORT-DIFF.patch`.
- The Wave 1 requirement ticks (`DIST-07`, `DIST-13`, `DIST-14`) and
  `DIST-15`'s partial state.
- Direction on the certified (`Noise_IKpsk2` + `MeshCert` + CRL) leg
  versus starting Wave 2; the transport commits are local
  (`8cf7f79c`…`e6e75d12`), not pushed.

**Work is paused here.  No Wave 2 plan has started, and nothing has
been pushed.**

---

## Post-stop note 2 (2026-12-11) — CI venue

The certified gate now also runs on QEMU's `stream` netdev
(`boot-r9-mesh-two-vm-stream-a64`, explicit TCG in
`.github/workflows/gates.yml`) — no socket_vmnet daemon, no root, no
host bridge.  Locally green under HVF and TCG (`f346e7b1`).  The
owner's `vmnet` app remains the bridged venue.

---

## Post-stop note 3 (2026-12-11) — revoked client and re-key switch

The live stream gate now has a fail-closed revoked-client direction
(`boot-r9-mesh-two-vm-stream-crl-a64`, explicit TCG in CI): A carries
an inline `mesh_crl` for B's serial, B's mount is refused, and no ELF64
runs.  The signed `pack-crl` file form is a host pin
(`factotum_noise_ik_loads_a_signed_crl_file_and_revokes`).

`mesh_rekey_after=N` boot plumbing is in (`e97fa3b8`), but the live
re-key pump is not: `Session::rekey_step` still has no production
caller, so the re-key criterion remains the 31 `aead_transport_rekey_*`
host pins.

---

## Post-stop note 4 (2026-12-11) — live in-band re-key

The re-key pump is now real (`229f6999`): factotum-backed
`SessionExchange`, the client pump over both raw halves, server
multi-packet dispatch, and the cached-secret reset.  The
`boot-r9-mesh-two-vm-stream-rekey-a64` app (threshold 8, explicit TCG
in CI) passes under HVF and TCG and asserts both generation advances
while the mount/ELF64 continue.  The two-VM driver is split into A/B
expect processes for clean per-guest logs.  `DIST-15` is eligible to
tick after the x86_64 CI leg and the owner's review.

---

## Post-stop note 5 (2026-12-11) — three-host vde chain

The second L2 venue is in (`37487974`): A exports to B, B re-exports to
C, and C executes B's ELF64 over an unprivileged `vde_switch`.  The
`boot-r9-mesh-three-vm-vde-a64` app, its TCG CI job and
`cargo xtask gate --three-vm-vde` are green under HVF and TCG.  This
sits beside the QEMU `stream` venue, so both L2 setups now have live
coverage.
