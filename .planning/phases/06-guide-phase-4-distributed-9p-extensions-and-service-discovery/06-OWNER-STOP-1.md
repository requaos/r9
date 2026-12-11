# Phase 6 — Owner Stop 1 (Wave 1, plans 06-02 … 06-08)

**Prepared:** 2026-12-10 on the owner's `aarch64-darwin` host, at
`1a497233` over the phase base `8ea8c29a`.  Nothing in this wave has
been pushed.

**Read this with:** `06-WAVE-1-PORT-DIFF.patch` (the cumulative
`port/src` diff, 13 files, +1,814/−297), `06-02-SUMMARY.md` …
`06-07-SUMMARY.md`, and `06-08-RED.log` / `06-08-SUMMARY.md` for the
open blocker.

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
| 06-08 | `DIST-15` Part B | **Blocked** (section 3). |

**Requirements status:** `DIST-07`, `DIST-13`, `DIST-14` ticked;
`DIST-15` Part A built, Part B blocked; `USER-05` remains ticked.

## 2. Cumulative `port/src` diff

`06-WAVE-1-PORT-DIFF.patch` is `git diff 8ea8c29a..HEAD -- port/src/`:

```
port/src/chan.rs           |  67 ++++-
port/src/chan/tlv.rs       | 152 +++++++----
port/src/chan/transport.rs | 633 +++++++++++++++++++++++++++++--------------
port/src/chan/wire.rs      | 194 ++++++++++++++++--
port/src/dat.rs            |   8 +
port/src/devmnt.rs         | 160 +++++++++++++++-
port/src/exportfs.rs       | 445 +++++++++++++++++++++++++++++++
port/src/fdgrp.rs          |   6 +
port/src/fid.rs            |  51 ++----
port/src/legacy_9p.rs      | 328 +++++++++++++++++++++++++++++++
port/src/lib.rs            |   2 +
port/src/namec.rs          |  62 +++++++-
port/src/pgrp.rs           |   3 +
13 files changed, 1814 insertions(+), 297 deletions(-)
```

Every new Phase 6 `port/` module is `#![forbid(unsafe_code)]`
(`exportfs.rs`, `legacy_9p.rs`).  No fifth unsafe floor was added.

**Unsafe delta:** `x86_64/src/cache.rs` (2 blocks: CPUID-gated
CLFLUSHOPT/CLFLUSH, MFENCE) and `aarch64/src/cache.rs` (3 blocks:
CTR_EL0, DC CIVAC, DSB ISH), every site `// SAFETY:`-commented and
recorded in `UNSAFE-AUDIT.md`.

## 3. Open blocker — `DIST-15` Part B / 06-08

The two-VM gate needs a Node A that accepts `9P2000.aead` on TCP 564
and a Node B `devmnt` that finishes the AEAD handshake over a TCP fd.
Neither exists: 06-06 deferred the in-kernel listener adapter and the
live TCP/AEAD mount path to 06-08, and that half was not built.  The
responder core, the client bootstrap driver and the `ConnectionListener`
seam are present; the adapter and mount wiring are the gap.

No two-VM harness scripts, flake apps or CI jobs were committed,
because they would fail at Node A's first service stage and red
`main`/CI.  `06-08-RED.log` records the topology and asks for one of
three landing orders:

1. authorize the missing half as 06-08's implementation (touches
   `port/src/{exportfs,devmnt,devip,aead_loop}.rs` and the arch mount
   paths);
2. move the missing half to a dedicated plan before 06-09; or
3. keep the host-pinned evidence and defer live two-VM to the phase's
   closing plan, proceeding to Wave 2.

## 4. Evidence at this stop

| Check | Result |
|---|---|
| `cargo xtask test` | 1,962 passed, 0 failed, 4 ignored — twice |
| `cargo xtask test-9p` | 24 legs / 346 tests — twice |
| `cargo xtask check` / `clippy` | rc=0 — twice; both arch clippy legs rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `cargo xtask std --arch {aarch64,x86-64} --program factotumtest` | rc=0 |
| `boot-r9-smoke` | ALL STAGES PASS |
| `boot-r9-std-a64` | ALL STAGES PASS, `factotumtest: PASS 12 checks` |
| `boot-r9-legacy-9p-x64` | committed; x86_64-Linux venue, unrun here |
| two-VM gate | not written; blocked |

The q35/x86_64 live gates remain CI/Linux-host tasks (the established
venue rule); this host ran the aarch64 live gates.

## 5. What the owner is asked to approve

- The cumulative `port/src` diff in `06-WAVE-1-PORT-DIFF.patch`.
- The Wave 1 requirement ticks (`DIST-07`, `DIST-13`, `DIST-14`) and
  `DIST-15`'s partial state.
- One of the three landing orders for the missing listener/AEAD mount
  half before Wave 2.

**Work is paused here.  No Wave 2 plan has started, and nothing has
been pushed.**
