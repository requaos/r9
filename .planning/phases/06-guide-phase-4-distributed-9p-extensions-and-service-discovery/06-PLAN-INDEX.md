# Phase 6 Execution Plan Index — Handoff Guide

**Phase:** 6 — Guide Phase 4: Distributed `9P2000.aead` Mesh Extensions & Service Discovery
**Prepared:** 2026-12-10 (on `main` at `8ea8c29a`, Phase 9 closed 20/20, Phase 6 aligned with Dec 2026 RFC & `docs/`); **follow-up split:** 2026-12-31 (D-17..D-31, `06-16`..`06-24`; DIST-20 venue closure `06-25` drafted 2027-01-01)
**Requirements:** `DIST-01`..`DIST-21` + `USER-05` (22 requirements; `06-01` x86_64 Rust `factotum` already landed; `DIST-17`..`DIST-21` are the D-17..D-31 follow-up)

---

## Standing Rules for Every Plan (Read Before Starting Any Plan)

1. **IG-V01 Verification Discipline:** Every plan follows **RED first** (committed or saved `06-XX-RED.log` proving the test/gate fails before the fix), **implementation**, **GREEN twice consecutively**, and **pin advance**. Never weaken an existing pin or skip a failing test.
2. **Golden Invariant:** `main` boots to `rio` on QEMU `q35` at every commit. Never leave a broken intermediate commit.
3. **Commit Hygiene:** **NEVER** add AI/Claude attribution trailers (`Co-Authored-By: ...`, "Generated with ..."). Keep comments concise (one-line where non-obvious; omit obvious comments).
4. **No Push Without Owner Approval:** Never run `git push` unless the owner explicitly says so.
5. **Owner Stops & `port/src` Waiver (D-01, D-15):** The per-commit `port/src` diff-first rule is waived within each wave; instead, **stop at every Owner Stop** (`06-08`, `06-11`, `06-13`, `06-14`, and the follow-up closure `06-24`), generate the cumulative `port/src` diff patch (`06-WAVE-N-PORT-DIFF.patch`), write the named owner-stop record, and wait for the owner's review before starting the next wave or pushing.
6. **Unsafe Policy (CORR-05, `UNSAFE-AUDIT.md`):**
   - `crypto/`: crate-level `#![forbid(unsafe_code)]` (0 sites).
   - `ds/`: per-module `#[forbid(unsafe_code)]` except `ds/src/tpht/` and `ds/src/setops_simd.rs` — **no third unsafe module** (`ds/src/aead_pager.rs` MUST be `#![forbid(unsafe_code)]`).
   - `port/`: per-module `#[forbid(unsafe_code)]` except the 4 named floors (`globalalloc`, `mcslock`, `devip_waker`, `framestore`) — **no fifth floor without owner approval**. All new Phase 6 `port/` modules (`exportfs`, `legacy_9p`, `lease`, `union`, `pager_bridge`) MUST carry `#[forbid(unsafe_code)]`.
   - `x86_64/` and `aarch64/`: every `unsafe` block/impl MUST carry a `// SAFETY:` comment (`clippy::undocumented_unsafe_blocks = "deny"`). Kernel SIMD MUST run inside `fpu::with_simd()`.
   - Userland (`sys/src/libstd_r9/examples/{domctl,beacon,discover,domstate}`): standalone Cargo workspaces (NEVER add to root `Cargo.toml` workspace), `#![forbid(unsafe_code)]`, native static ELF64 via `cargo xtask std --arch <arch> --program <name>`, pure core registered in `xtask/src/testuser.rs::USER_CORES`.
7. **Lock Ranks (`port/src/smp.rs::LockRank`):** Always respect strict ascending rank order:
   `DevTop(10) < DevMid(12) < DevNetStack(14) < PageCache(20) < KernelVm(25) < VmShared(30) < FidShard(40) < ProcTable(50) < SwapStore(55) < SwapIndex(56) < PageOut(57) < RunQueue(60) < PageAlloc(70) < HeapAlloc(80) < NetIrq(90) < BlkIrq(91) < Console(100)`.
   **Never allocate on the heap while holding any lock `>= HeapAlloc(80)`** (`NetIrq`, `BlkIrq`, `Console`).
8. **Scope Boundary:** Software RAM encryption, `PKEY`/`WRPKRU`, and shadow frames remain **permanently retired**. `06-14` (`DIST-16`) decrypts wire-ciphertext `MeshLane::BulkPage` DMA frames on `#PF` only.

---

## Plan Dependency & Execution Matrix

| Plan | Wave | Depends On | Requirements | Primary Deliverable | Gate / Stop |
|---|---|---|---|---|---|
| `06-01` | Pre | `09-19` | `USER-05` (x86_64) | **DONE (`afdfa67`)** — Rust `factotum` on x86_64 | Landed 2026-12-08 |
| `06-02` | 0 | `09-14` | `USER-05` (aarch64) | Enable `#¤` (`dev_cap`) in `virtshell`, pass 12-check `factotumtest` on aarch64, tick `USER-05` | `boot-r9-std-a64` |
| `06-03` | 1 | `06-02` | `DIST-13` | Multi-lane `9P2000.aead` wire, 2-stage Header/Payload MAC, 36B `StatelessCap`, `AFID_REKEY=0xFFFFFFFD`/`FID_CURRENT=0xFFFFFFFE`, callback tags, mandatory/advisory `ExtMask`, relative `EXT_DEADLINE` | `cargo xtask test-9p` + §15.C pins 1–3 |
| `06-04` | 1 | `06-03` | `DIST-14` (Part A) | `crypto/src/{noise_ik,cert}.rs`: X25519 + Ed25519, `Noise_IKpsk2`, 152B `MeshCert`, 144B `SignedCrlHeader` + `revoked.roar`, 48B `CapGrant` | `cargo xtask test-9p` + 4 crypto/cert pins |
| `06-05` | 1 | `06-04` | `DIST-14` (Part B) | `factotum` `proto=noise_ik` + `MeshCert`/CRL hot-reload; `examples/domctl` CLI (`init-ca`, `gen-node`, `issue-cert`, `pack-crl`, `inspect`) | `cargo xtask test-user` + 2 factotum/CRL pins |
| `06-06` | 1 | `06-05` | `DIST-15` (Part A) | `port/src/exportfs.rs` (`Rversion` `epoch[2]`, `H_0`, `Noise_IKpsk2`, O(1) CRL check), TCP/mesh `devmnt` (`fversion`, in-band re-key, callback demux, `Session::poll` tick hook), kernel 9P listener | Host + loopback + TCP mount tests |
| `06-07` | 1 | `06-06` | `DIST-07` | `port/src/legacy_9p.rs` (bounce frames + `CLFLUSHOPT`/`DC CIVAC`), `rfork(RFNOLEGACY)` (`bit 18`) + `Chan::untrusted_wire`, plan9port hostfwd interop gate, `docs/threat-model.md` update | `boot-r9-legacy-9p-x64` + `threat_model` |
| `06-08` | 1 | `06-07` | `DIST-15` (Part B) | Unprivileged 2-VM `-netdev socket,udp=…` harness (`x86_64` & `aarch64`), `aead_exportfs_two_vm_virtionet_mount_and_exec` | **OWNER STOP 1** (`06-OWNER-STOP-1.md`) |
| `06-09` | 2 | `06-08` | `DIST-01`, `DIST-02`, `DIST-05` | Prefix-atomic `Tcompound`, bidirectional 20B-param `Tstream`/`Rstream` + O(1) 3-lane scheduler, `Treclaim`/`Rreclaim` (30 s grace) | `cargo xtask test-9p` + 2-VM semantics tests |
| `06-10` | 2 | `06-09` | `DIST-03`, `DIST-04` | Geometric chunk spine in `framestore`, 64B `LeaseRecord` + `ClientSet` + `Tlease_revoke` (5 s per-client fencing), client `EXT_QID_VOLATILITY` caching, TCP `keepalive` + `EXT_DEADLINE` silent-drop liveness, concurrent `#m` exporter + `ChanGuard` leak fix + `devip` `NCONV=64` | Host + 2-CPU lease revoke gate |
| `06-11` | 2 | `06-10` | `DIST-06`, `DIST-08`, `DIST-12` | `port/src/union.rs` (Roaring `entry_hashes`, 32B `UnionRouteEntry`, `MNT_MESH_SOFT`), `#M` `healthy_replicas` bitmap, `#M` transport `rebind`/`endpoint` roaming (`Treclaim`/`Tstream` resume + authenticated UDP endpoint update), `#M` ring bypass (`/dev/mnt/<conn>/ring` + `segattach`), 2-CPU stress + link-drop gate | **OWNER STOP 2** (`06-OWNER-STOP-2.md`) |
| `06-12` | 3 | `06-11` | `DIST-09` (prereq) | Kernel multicast RX (`netif`/`devether`/`devip` v4+v6), `devip` background poll `kproc` (idle ARP/NDP/ICMP/RA), `VIRTIO_ISR_CONFIG` link-change IRQ + `linkgen`, `ipifc remove` stale-socket/ARP flush + IPv6 link-local/SLAAC, `meshscale=` boot token (D-13), `factotum` `MeshBeaconV1` Ed25519 sign/verify RPC | Host + net-smoke multicast, idle-L2 & link-flap tests |
| `06-13` | 3 | `06-12` | `DIST-09`, `DIST-10`, `DIST-11` | `examples/beacon` & `examples/discover` (`#![forbid(unsafe_code)]`, `libstd_r9`), 208B signed `MeshBeaconV1` with dynamic local-IP / peer-endpoint rebind (`#M` `rebind`), overlay relay, `/srv/{node_hex}_…` + `/n/dom/…`, 30s/330s multi-path lifecycle | **DONE (host evidence, `7f8bbb15`/`fa944a80`)** — Owner Stop 3 cleared 2026-12-13; the live 2-VM mount leg is an open harness defect (CI deferred) |
| `06-14` | 4 | `06-13` | `DIST-16` | `ds/src/aead_pager.rs` (`#![forbid(unsafe_code)]`), `port/src/pager_bridge.rs`, `{x86_64,aarch64}/src/aead_fault.rs`, §15.C pins 6–8, Phase 6 closing records | Final 2-VM demand-paged exec + **OWNER STOP 4** (`06-OWNER-STOP-4.md`) |
| `06-15` | set aside→completed | the canonical gate (`boot-r9-canonical-export-rexec-x64`) | — (a defect chase) | **COMPLETE on the x86_64 KVM venue 2026-12-31; landed on `main`/pushed (`d9db2a35`)** — setup wedge captured/classified and fixed (poll gate parked), interrupted-read stream corruption fixed red-first, 200-boot soak clean, two final `CANONICAL-EXPORT-REXEC-PASS` runs; `06-15-SUMMARY.md`, `06-15-RED.log` | `06-15-SUMMARY.md` |
| `06-16` | 5 | D-17..D-31 | `DIST-17`..`DIST-21` | Exact operation-id, compound, allowance, consensus, session, journal, migration and multipath contracts plus named verification matrix | Contract review before production edits |
| `06-17` | 6 | `06-16` | `DIST-17`, `DIST-18` | Real file/block flush/FUA barrier replacing r9's no-op `fsync`/`datasync` | Kill/power-loss and torn-record recovery |
| `06-23` | 6 | `06-16` | `DIST-21` | Certified BulkPage multipath over authenticated datagram routes | Round robin, affinity, failover; Metadata/Control unchanged |
| `06-18` | 7 | `06-17` | `DIST-17` | Statically provisioned three-replica Raft-style core, durable votes/log/snapshots, current-term no-op | Deterministic election/partition/restart/catch-up suite |
| `06-19` | 8 | `06-18` | `DIST-17`, `DIST-20` | `domstate` allowance/meter/session/backup/migration state machines, authenticated API/discovery and client | One replica loss survives; no quorum refuses writes |
| `06-20` | 9 | `06-19` | `DIST-17`, `DIST-19` | Kernel allowance quotas incl. FID headroom/open count, crash liability, anonymous children, congestion | Two-node aggregate quota and outage/shaping tests |
| `06-21` | 9 | `06-17`, `06-19` | `DIST-18` | Operation IDs, durable intent/completion journal, backend reconciliation, replay, compound preflight, burst/forward recovery | Full crash matrix; no duplicate mutation |
| `06-22` | 10 | `06-19`, `06-21` | `DIST-20` | Certified LIVE_SWAP through `domstate` and live `migd` | Valid handoff, old-writer fencing, CRL abort, rollback |
| `06-24` | 11 | `06-20`..`06-23` | `DIST-17`..`DIST-21` | Integrated multi-node gates, docs/requirements/roadmap/state closure and cumulative `port/src` review | **OWNER APPROVED 2027-01-02; landed on `main` and pushed at code/evidence head `aaccbd9f` (`06-OWNER-STOP-5.md`)**; host/build/docs twice; a64 HVF durability/domstate/quota/stream/multipath live twice; integrated live driver SKIPPED, x86_64 KVM/physical/minimega/live certified migration skipped or failed pre-check; `DIST-17`/`18`/`19`/`21` closed and `DIST-20` left open |
| `06-25` | 12 | `06-24` | `DIST-20` | Production authenticated `migd` authority, state/outcome hardening and three-replica certified-export live migration venue | **OWNER APPROVED 2027-01-02; landed on `main` and pushed at code/evidence head `92d8b693` (`06-OWNER-STOP-6.md`)** — production `CertifiedAuthority` as the only migration path, production state/outcome hardening, five-guest aarch64 HVF venue twice and native x86_64 Linux KVM five-guest venue twice at `720df829`; `DIST-20` closed 2027-01-02 |

---

## Follow-up execution status (2027-01-01 / 2027-01-02)

- **Wave 5–10 (`06-16`..`06-23`):** executed and recorded/landed (contract freeze; durability; multipath; replicated consensus; domain-state service; kernel quota/durable mutation; certified migration host/model). ROADMAP checkboxes updated for these plans; historical execution records and the dated `06-16` freeze remain preserved.
- **Wave 11 (`06-24`):** executed at verified code head `30608310` on branch `fix/06-24-closure`; host/build/docs matrix green twice, a64 HVF live gates green twice (multipath after harness fix in `30608310`), integrated live driver SKIPPED exit 2, x86_64 KVM venues unavailable on this host, physical/minimega unclaimed, legacy `mig-two-vm-a64` failed pre-check twice and is not a migration pass. Owner stop record: `06-OWNER-STOP-5.md`; evidence: `06-24-EVIDENCE.md`; summary: `06-24-SUMMARY.md`; cumulative diff: `06-WAVE-5-11-PORT-DIFF.patch` (38 files, +12,633/−718 from `ea148c8a`). **Owner approved 2027-01-02; merged fast-forward to `main` and pushed to `origin/main` at code/evidence head `aaccbd9f`; 06-24 checked; `DIST-20` remains open and Phase 6 remains incomplete on independent items.**
- **Requirement disposition:** `DIST-17`, `DIST-18`, `DIST-19`, `DIST-21` proposed ticked with actual limits in `REQUIREMENTS.md`; `DIST-20` remains open (host/model ticketed LIVE_SWAP green; live certified migration venue absent; production `migd --migrate` still classic transport). `DIST-15`/`06-08` open, Phase 6 not marked complete; `06-15` is complete on x86_64 KVM and landed 2026-12-31 (the earlier set-aside note was stale). Counts: original 13/14 executed + `06-15` complete; follow-up 9/9 executed; no unrelated requirement/phase statuses changed.
- **Wave 12 (`06-25`):** owner-approved and landed on `main`/`origin/main` at code/evidence head `92d8b693` (2027-01-02), executed on branch `fix/06-25-certified-live-swap` over `84a1d154` to close only the named DIST-20 gap: production authenticated `CertifiedAuthority`/`migrate_ticketed` only-path wiring (owner-removed `--legacy` flag), production nonempty state collection/validation/adoption, hardened Abort/Commit outcomes, and the five-guest aarch64 HVF live venue over vde L2 with fresh domstate + canonical protected-profile fixtures, userland certified-export daemons, production `migd --migrate --config`, refusal/retry/rollback/old-source markers, DOMSTATE retry, and 10 named `mig_orchestrator.py --selftest-certified` mutations. Fresh aarch64 HVF live venue passed twice; the required native x86_64 Linux KVM five-guest venue passed twice on 2027-01-02 from `fix/06-25-x64-kvm` at `720df829` (`/tmp/r9-cls-x1`, `/tmp/r9-cls-x2`), closing `DIST-20` (venue fixes: x64 gate shellcheck annotation, x86_64 `proc_mig` console-fd namespace-path restore, driver output drain and anchored `MIGPID` match; one intermittent migration hang observed once and reported). Evidence: `06-25-SUMMARY.md`, `06-OWNER-STOP-6.md`; no unrelated requirement/phase statuses changed.

---

## Canonical Specification Map (Read the Named Sections Only)

- **Wire, Framing, Lanes, Semantics, BulkPage:** `.planning/rfc-9p2000-aead.md` (Dec 2026 revision)
- **Kernel & Userland Architecture (11 modules + §15 harness):** `docs/factotum-mesh-bringup.md`
- **Certificates & Roaring CRL:** `docs/meshcerts_roaringbitmap_crl_integration.md`
- **Domain Authority CLI:** `docs/domctl_domain_authority_cli_libstd_r9.md`
- **Service Discovery (`MeshBeaconV1`, `beacon`, `discover`):** `docs/r9-mesh-service-discovery.md`
- **Permissions & Suite 4 Tests:** `docs/r9-mesh-permissions-and-test-plan.md`
- **Phase 6 Owner Decisions:** `.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-CONTEXT.md`
- **D-17..D-31 Follow-up Architecture:** `.planning/phases/06-guide-phase-4-distributed-9p-extensions-and-service-discovery/06-D17-D27-PLAN.md`
