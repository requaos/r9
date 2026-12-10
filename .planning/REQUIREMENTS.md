# Requirements: r9

**Defined:** 2026-11-22
**Core Value:** The OS boots to rio on QEMU q35 at every commit.

Source tags in parentheses point at `.planning/intel/constraints.md` entries (IG = implementation guide, AC = architecture compendium, RFC, PT = permissions and test plan) or at owner direction. "Phase N" always means the GSD phase number in ROADMAP.md; where the source documents use their own label it is written "guide Phase N". Open questions W1, W2, W4 and W7 to W10 were settled as recorded in PROJECT.md Key Decisions; the Phase 4 wire set (W1, W2, W4) closed on 2026-11-24.

Standing constraint on every requirement below: the golden invariant (boots to rio on QEMU q35) holds at every commit, and the verification discipline of IG-V01 applies (RED pin, implementation, GREEN twice, pin advance).

## Carried forward

**Carried forward:** 2026-11-25, after milestone v3.0 closed with 38 of 38 requirements
complete. The shipped set (HARN, DSGN, CRYP, DS, LINT, WIRE) is archived at
`.planning/milestones/v3.0-REQUIREMENTS.md`. This file carries the requirements for Phases 5-16 as rescoped on 2026-11-25
for Phases 5-16, the deferred v2 set, and the out-of-scope table.

**Milestone v3.1 (started 2026-11-25, rescoped the same day; Phase 6 aligned 2026-12-10 with the December 2026 RFC & `docs/` mesh specs):** Early SMP and Cluster Fabric covers
Phase 5 (CORR-01 to CORR-05, DEBT-01 to DEBT-05, SMP-01 to SMP-04, SMP-07 to SMP-09, SMP-11 to SMP-13,
MEM-07, MEM-08, MEM-10, MEM-14 to MEM-18), Phase 6 (DIST-01 to DIST-16) and Phase 7 (PROC-04, RV-01,
RV-02): 47 requirements.

**Phase 5 discussion of 2026-11-25.** The owner's choices at `/gsd-discuss-phase 5` reworded CORR-03,
SMP-03, SMP-08, SMP-09, MEM-07 and MEM-10 and added SMP-11 to SMP-13 and MEM-14 to MEM-18. The decisions
are D-07 to D-35 in `.planning/phases/05-guide-phase-3-early-smp-course-correction-and-memory-pools/05-CONTEXT.md`.

**Rescope of 2026-11-25.** The owner's v3.0 documents (`docs/plan_r9_architecture_code_compendium_v3_0.md`,
`docs/r9_implementation_guide_for_agentic_developers_v3_0.md`) dropped software cryptographic memory,
moved `FidTable` to a sharded generational slab, pulled SMP forward and removed the Rust port of the
C compilers. Requirements retired by that rescope are listed under "Retired" below with their reason;
their IDs are not reused. Source tags "v3.0 guide" and "v3.0 compendium" point at those two documents.

## v1 Requirements

### Early SMP, Course Correction and Memory Pools (v3.0 guide Phase 3 and the Phase 0-2 delta)

Course correction (v3.0 guide section 1):

- [ ] **CORR-01**: CI on `main` is green: the workflow failing at `900f58b` is repaired before any refactor lands (v3.0 guide task 1)
- [ ] **CORR-02**: `boot-iso` in `flake.nix` is a standard pure derivation built from workspace inputs, with no fixed-output `outputHash` to maintain (v3.0 guide task 2)
- [x] **CORR-03**: `FidTable` is a sharded generational slab in safe Rust, built on a generic slab in `ds/src/slab.rs` (`#![forbid(unsafe_code)]`) that `port/src/fid.rs` wraps. The 8-byte `StatefulHandle` is server-assigned, with wire order `slot_idx(2) gen(2) shard_id(1) flags(1) epoch(2)`, little endian; the generation starts at 1 and skips 0, `from_wire` rejects `gen == 0`, so a stateful handle is never all zero. Each slot is a 64-byte seqlock slot (one `AtomicU64` state word holding `WRITING`, `OCCUPIED`, the generation and a write sequence, plus seven payload words): `resolve` takes no lock, reads one cache line and returns a consistent snapshot; `alloc`, `clunk` and the sweep take a shard-local mutex over the free list and the Roaring active and reclaimed sets. `resolve`, `clunk` and `mark_reclaimed` check the owning client. Each shard is a flat power-of-two slot array sized at construction (up to 256 shards of at most 65,536 slots), a full shard falls over to the next, and allocation cannot fail on hash clustering. `FlattenedTphtShard` is no longer used by `FidTable`, the table-wide insert lock of `6fd201c` and its all-shard probe are removed, `ds/src/tpht/` stays intact for later consumers, and every `cargo xtask test-9p` leg stays green (v3.0 guide task 3, v3.0 compendium section 4; supersedes the TPHT-backed table of WIRE-07 to WIRE-09; amended 2026-11-25 by Phase 5 D-07 to D-13, which differ from the compendium listing in keeping the client check and in the lock-free slot)
- [ ] **CORR-04**: `RFCKEY`, `RFROBASE` and `RFRANDMEM` are removed from `port::rfork`, `RFNOLEGACY` is `1 << 18`, bits 19 to 21 are free, and `sys/include/rfork.h` is regenerated; runtime behaviour is unchanged (v3.0 guide task 4; bit position by owner decision 2026-11-25)
- [x] **CORR-05**: The unsafe policy is stated the same way in `docs/`, the lint contract and `UNSAFE-AUDIT.md`, and matches the tree: `crypto/` crate-wide `forbid(unsafe_code)`; `ds/` per-module forbid with `ds/src/tpht/` the audited exception; `port/` per-module forbid with the three named floor modules (`globalalloc`, `mcslock`, `devip_waker`); `undocumented_unsafe_blocks = deny` on `ds/src/tpht/` and the arch crates, with `x86_64` opted in and its sites, and the 7 open aarch64 sites, documented and audited (v3.0 guide task 5 and rule 3; the guide's "crate-wide" wording for `port/` is corrected by owner decision 2026-11-25; carries the lint half of the retired MEM-11, note N2)

v3.0 audit follow-ups:

- [ ] **DEBT-01**: `cargo xtask test-9p` and `cargo test -p xtask` run in CI and as part of `cargo xtask test` (v3.0 audit INT-03, INT-04)
- [ ] **DEBT-02**: `04-VALIDATION.md` is reconciled from `draft` to a completed validation record (v3.0 audit)
- [ ] **DEBT-03**: The Phase 4 boot-iso evidence text no longer claims the fixes moved the linked kernel bytes (v3.0 audit INT-02)
- [x] **DEBT-04**: The TPHT home-hit property is measured at production bank sizes and the bank-sizing rule is written down before the first default-bank TPHT consumer is built (v3.0 audit INT-05; `FidTable` no longer uses TPHT after CORR-03, so the consumers are the union dcache and any page cache)
- [ ] **DEBT-05**: `docs/threat-model.md` matches the rescope: software protection of pages at rest and the stale-frame, shadow-frame and sibling-key items are removed from scope, hardware MMU isolation is stated as the memory boundary, and the `rfork` text says bits 18 to 20 were retired and `RFNOLEGACY` is bit 18 (v3.0 review WR-04, widened by the rescope)

Two-CPU SMP:

- [ ] **SMP-01**: r9 boots on QEMU q35 x86_64 with `-smp 2`: the second CPU is started by INIT-SIPI-SIPI from the ACPI MADT, both CPUs reach the scheduler loop, and the boot-to-rio gate stays green (v3.0 guide Phase 3, v3.0 compendium section 6; amended from the multi-CPU wording, whose scale-out part is SMP-10)
- [ ] **SMP-02**: Per-CPU state exists on both architectures: an x86_64 per-CPU `Mach` mapping, and aarch64 per-CPU current frame, kernel stack and proc pointers; FP ownership stays per-CPU (`CpuFp`) (HANDOFF SMP prerequisites)
- [ ] **SMP-03**: Every single-CPU invariant in the kernel is audited and replaced by fine-grained SMP-safe locking or a per-CPU copy before the second CPU schedules, with no big kernel lock; this includes the allocator, page tables, the segment and page-cache structures, the scheduler and the arch-crate global statics (IG section 8, owner direction; amended 2026-11-25 by Phase 5 D-22)
- [ ] **SMP-04**: aarch64 virt boots with `-smp 2` under HVF and TCG: the second CPU is started by PSCI `CPU_ON` and both reach the scheduler loop (v3.0 guide Phase 3, v3.0 compendium section 6)
- [ ] **SMP-07**: Locks taken in interrupt context use an interrupt-disabling guard (`IrqSpinLock`), and a TLB shootdown IPI (x86_64 LAPIC vector, aarch64 GIC SGI) reaches the other CPU (v3.0 compendium section 6)
- [ ] **SMP-08**: A two-CPU stress gate runs a user workload on both CPUs that drives opens, reads and clunks through a `9P2000.aead` mount served by the real `FidTable`, plus exec churn through the TPHT page cache, with timer interrupts on both CPUs, and completes with zero deadlocks, as a CI gate on both architectures (v3.0 guide Phase 3 exit gate; amended 2026-11-25 by Phase 5 D-27)
- [ ] **SMP-09**: Every new kernel boot gate runs with `-smp 2` on QEMU q35 and virt, and once both CPUs schedule every existing gate moves to `-smp 2`, which becomes the golden invariant; one smoke leg per architecture stays at `-smp 1` (v3.0 guide rule 2; amended 2026-11-25 by Phase 5 D-24)
- [ ] **SMP-11**: Each CPU has its own run queue and an idle CPU steals runnable processes from the other; the shared scheduler logic lives in `port/` and is host-tested (owner, Phase 5 D-23, D-25; more than two CPUs is SMP-10)
- [ ] **SMP-12**: Every kernel lock has a rank in one documented table; debug and gate builds assert that a CPU takes locks only in increasing rank and panic naming both locks, and a per-CPU progress watchdog reports the stuck CPU and the lock it waits on; release builds carry neither (owner, Phase 5 D-26)
- [ ] **SMP-13**: A boot switch starts an in-kernel `9P2000.aead` server end backed by the real `FidTable` over a loopback link with an injected test secret, mounted by the kernel's own client engine, for the stress gate only; a default boot starts no such server and still speaks plain 9P2000 (owner, Phase 5 D-28)

Memory pools (moved here by the owner on 2026-11-25, without their cryptographic parts):

- [ ] **MEM-07**: The page allocator keeps clean, dirty and pinned Roaring pools over 256MB chunks with the address expression `(((chunk as usize) << 16) | (offset as usize)) * 4096`, full-container materialization in `fallback_difference`, pinned frames excluded from eviction, `Evictable = Dirty \ (Pinned | Active)`, and a High-Water Pager holding about 15% pre-cleared frames. With no backing store, eviction means zeroing freed frames and, under pressure, dropping re-readable pages (MEM-15); dirty anonymous memory is never taken from a process (IG-A01 items 8-9, IG-D10; v3.0 compendium section 3; moved to Phase 5 without its cryptographic parts by the owner on 2026-11-25; amended 2026-11-25 by Phase 5 D-14)
- [ ] **MEM-08**: `SuperpageResidency` is exactly 64 bytes and supports bit clearing and atomic counter reset on large-page demotion (IG-A01 item 10)
- [ ] **MEM-10**: `UserSlice` / `UserSliceMut` enforce residency on demand behind `UserAddressSpace` and carry a pin guard released on drop with a per-frame pin count; every `port/` path that holds user memory across a sleep point (devmnt, pipes, the network devices, console) is audited and pins its frames against the evictor (IG-A01 item 17, IG-V02 risk 2; amended 2026-11-25 by Phase 5 D-21)
- [ ] **MEM-14**: x86_64 exec no longer maps images eagerly: text, data and bss pages are loaded at first touch by a fault-time pager, as on aarch64, and the boot-to-rio gate stays green (owner, Phase 5 D-16)
- [ ] **MEM-15**: User text is mapped read-only on both architectures, per-page dirty tracking exists on both, and the evictor drops text pages and initialised-data pages that have not been written, which fault back in intact from their image. The evictor is live in every boot and acts below a low-water mark; a small-memory `-smp 2` gate on both architectures triggers drops deterministically and shows that a pinned frame is never chosen (owner, Phase 5 D-14, D-15, D-17)
- [ ] **MEM-16**: Image pages are found through a Flattened-TPHT page cache (`palloc.hash`) keyed by image and page, so shared text maps one frame into every process running the image; DEBT-04 is complete before it is built (v3.0 compendium section 3; owner, Phase 5 D-18)
- [ ] **MEM-17**: The Roaring set kernels have AVX2 (x86_64) and NEON (aarch64) implementations in the one reserved unsafe-holding module in `ds/`, behind `ds/src/setops.rs`, reached through `with_simd()`, chosen by CPU feature at boot, with a scalar path kept and scalar and vector outputs pinned identical (v3.0 compendium section 3; owner, Phase 5 D-19)
- [ ] **MEM-18**: On x86_64, AVX is enabled where CPUID reports it and per-process FP state is saved with XSAVE there, so user `ymm` state survives a switch, `rfork`, exec reset and note delivery; on a CPU without XSAVE the FXSAVE path is unchanged; one boot line names the format in use. This is for set algebra and user programs, not page encryption (owner, Phase 5 D-20)

### Scale targets (owner, 2026-11-27; outside the v3.1 count)

- [x] **SCALE-01**: The x86_64 kernel uses a machine's RAM whatever its size, to at least 128 GiB: every frame the allocator manages has a kernel address (a direct map of the RAM above the first gibibyte, built at boot from the firmware memory map); no kernel structure grows with the machine's RAM size from the fixed kernel heap; the frame pools' targets are absolute sizes; and a process can own gigabytes (the pager's per-page records live outside the kernel heap and are found by address, not by a scan). Verified by a large-memory boot leg under KVM at 8, 32, 100 and 128 GiB (the last two on a sparse file-backed guest): the kernel boots to the prompt, reports the whole RAM managed, hands out frames above 4 GiB, and a user process writes and reads back 1 GiB intact; the 1 GiB gates are unchanged (owner, 2026-11-27; `.planning/SCALE-AUDIT.md` section 7). The leg is the gate `boot-r9-large-memory-x64` (2026-11-29: the 8G boot leg under TCG in CI, `R9_LARGEMEM_LOAD=0`; the full leg at 8, 32, 100 and 128 GiB on a KVM host, `R9_MEM_SIZES="8G 32G 100G 128G"`, each guest backed by memory or a sparse file as the host's memory allows), which also holds the kernel heap's cursor to one value across the sizes; `.planning/SCALE-AUDIT.md` section 10
- [x] **SCALE-02**: A file path or name longer than 2048 characters works everywhere the kernel takes one from user memory: a named bound, `PATHMAX`, replaces `ERRMAX` at every path or name argument (13 call sites on x86_64, and the same on aarch64); exec takes arguments by total size rather than 32 of 128 bytes; a process name is not cut at 27 bytes; and every kernel device server's element bound is checked and stated. Verified by host tests for each bound and an in-guest leg with a path and an argument beyond 2048 characters (owner, 2026-11-27; `.planning/SCALE-AUDIT.md` P1 to P5).  Corrected 2026-12-06: the name's clause held on x86_64 alone — aarch64's name was still Plan 9's `[u8; 28]`, cut at 27 characters, and the cut past the bound was a byte cut on both — until `proc-names-parity`, on `main` 2026-12-06 at the owner's word (`724f12a`..`95c98b2`; Phase 5's deferred items)
- **SCALE-03** is counted with the storage engine, Phase 13, and is met when its parts are: see **SCALE-03** under Storage Engine (guide Phase 6) below and STOR-08 to STOR-13. It stood here from 2026-11-27 as "verification to be planned with the storage engine"; the owner asked on 2026-11-28 that it be recorded in the storage section so that following the plan to Phase 13 satisfies it.

### Distributed 9P Extensions and Service Discovery (guide Phase 4)

*Amended 2026-11-29, before planning, by the owner's fifteen decisions for this phase (`06-CONTEXT.md` in the phase's directory, D-01 to D-15): the notes on DIST-04, DIST-05, DIST-06, DIST-08, DIST-09 and DIST-10 below.  The Rust std (Phase 9) is built before this phase and factotum is its first consumer (D-03).*
*Aligned 2026-12-10 with the December 2026 RFC update (`.planning/rfc-9p2000-aead.md`, commit `d5ebd728`), the owner's 2026-12-06 answers (`09-CONTEXT.md` D-21: `noise_ik` in its own plan after 06-01, the sealed-frame `BulkPage` pager last after sessions exist), and the mesh specifications in `docs/` (`factotum-mesh-bringup.md`, `meshcerts_roaringbitmap_crl_integration.md`, `domctl_domain_authority_cli_libstd_r9.md`, `r9-mesh-service-discovery.md`, `r9-mesh-permissions-and-test-plan.md`): DIST-01..DIST-11 carry dated alignment notes and DIST-13..DIST-16 capture the added multi-lane wire, Noise/MeshCert/CRL/`domctl`, `exportfs`/two-VM harness, and `BulkPage` sealed-frame pager deliverables.*

- [ ] **DIST-01**: `Tcompound` / `Rcompound` run multi-op scripts on `MeshLane::Metadata` using the ephemeral `FID_CURRENT` register (`0xFFFF_FFFE`, formerly `NOFID_CURRENT`), stop on first error, and report `num_completed` alongside completed prefix results. *Aligned 2026-12-10 (RFC §4.3, §6.3.1):* enforces NFSv4-style prefix execution (arbitrary non-mutating prefix ops `Twalk`/`Tstat`, at most one state-mutating op `Topen`/`Tcreate`/`Twrite`/`Tremove`/`Twstat`, plus optional `Tread`/`Tclunk` on `FID_CURRENT`) rather than promising kernel-wide rollback across non-reversible synthetic Plan 9 devices (RFC-P07)
- [ ] **DIST-02**: `Tstream` / `Rstream` provide bidirectional sliding-window bulk transfers over `MeshLane::BulkPage` using `EXT_STREAM_PRIO` credits (senders never exceed granted credit; window updates are empty `Rstream` frames) and O(1) scheduling across the three lanes (`Control=0`, `Metadata=1`, `BulkPage=2`). *Aligned 2026-12-10 (RFC §6.2, §6.3.2):* uses the 20-byte `StreamParamBlock` (`stream_id_le[4]`, `offset_le[8]`, `count_le[4]`, `stream_flags_le[2]` with `OPEN_READ=0x01 | OPEN_WRITE=0x02 | DATA=0x04 | CREDIT=0x08 | FIN=0x10`, `reserved[2]`) and resumes interrupted mesh streams cleanly from the last committed 4 KiB offset (RFC-P07, RFC-P04, IG-D10)
- [ ] **DIST-03**: Server `LeaseRecord` (64-byte, in a `FlattenedTphtShard`) tracks readers with `ClientSet`; `Tlease_revoke` goes to exactly the other sharers on `MeshLane::Control` using server callback tags (`0x8000..=0xFFFE`); the server blocks the conflicting write until `Rlease_ack` arrives or `LEASE_ACK_TIMEOUT` (default 5 s) expires; clients flush `dirty_blocks & revoked_range`. *Aligned 2026-12-10 (RFC §4.3, §6.3.3, §11.4):* on timeout, the server bumps `lease_generation` and fences **only the unresponsive `client_id`'s lease table state** — preserving the shared pooled node-to-node transport connection for all other users and processes (replaces dropping the whole client channel) (AC-P02, RFC-P07, RFC-P10)
- [ ] **DIST-04**: Clients honor the volatility classes of the `EXT_QID_VOLATILITY` record (amended 2026-11-29, D-07: the class is in its own byte and never in the Qid type byte, Phase 4's D-27): `Immutable` (`0x20`) cached indefinitely with no revalidation (and eligible for 2 MiB superpage promotion and verified mesh-peer cache fetches under `MNT_MESH_SOFT`, RFC §5.2, §7), `Leased` (`0x40`) cached until revoked, `Volatile` (`0x80`) never cached, read ahead, or directory-cached and transmitted unpadded (`PAGE_ALIGNED == 0`, RFC §6.2, §7) (RFC-P08)
- [ ] **DIST-05**: `Treclaim` / `Rreclaim` work on `MeshLane::Control` with an incremented `server_epoch` in `Rversion` (its body `msize[4] version[] epoch[2]`, amended 2026-11-29, D-05; an `Rversion` without the field is epoch 0) and a configurable 30-second grace period; clients replay active `StatefulHandle` descriptors alongside `EXT_CAP_TOKEN`; restored FIDs enter `reclaimed_fids` and `active_fids \ reclaimed_fids` are swept and scrubbed in bulk at window close (RFC §6.3.4, RFC-P07)
- [ ] **DIST-06**: Union mounts (`port/src/union.rs`) keep an exact Roaring `entry_hashes` per layer, probe matching static and dynamic layers (`dynamic_layer_mask`) with speculative parallel `Twalk`, and commit the highest-priority hit — among layers of the same priority, the earliest answer (amended 2026-11-29, D-11) — to a 32-byte `UnionRouteEntry` in a quotiented TPHT. *Aligned 2026-12-10 (RFC §4.3, §8):* supports partition-isolated soft mounts (`MNT_MESH_SOFT` / `FrameFlags::SOFT_MOUNT`) that mark peers exceeding `EXT_DEADLINE` degraded, bypass them on union walks until keepalives restore health, and return `Etimedout`/`Eio` on isolated mounts instead of wedging caller procs (AC-P04)
- [ ] **DIST-07**: The legacy gateway (`port/src/legacy_9p.rs`, invoked from `port/src/exportfs.rs`) negotiates `9P2000`, `9P2000.u`, `9P2000.e` and `9P2000.L` via `Tversion`, handles plaintext only in pre-pinned non-pageable bounce frames zeroized with cache-line clean/invalidate after use (`CLFLUSHOPT` on x86_64, `DC CIVAC + DSB ISH` on aarch64; RFC §9.2, §10), and `rfork(RFNOLEGACY)` (bit 18 after CORR-04; mandatory for `factotum` alongside `private` and `noswap`) forbids binding, mounting, walking or inheriting `CHAN_UNTRUSTED_WIRE` channels; plan9port and 9front interoperability verified (IG-P03, AC-P05, RFC-P09)
- [ ] **DIST-08**: Ring-bypass nodes under `#M` (`/dev/mnt/<conn>/ring`) can be mapped with `segattach(SG_SHARED, ...)` for lock-free transfer between application buffers and the NIC (AC-P01); placement in this phase is the roadmapper's judgement, as the guide's Phase 4 row does not name it — confirmed by the owner 2026-11-29 (D-12): designed and built here; `segattach`/`segdetach`/`segfree` are already armed by Phase 9 (`STD-K03`)
- [ ] **DIST-09**: Signed 208-byte `MeshBeaconV1` (`magic b"R9MSH1"`, version 1, 144B TBS body + 64B Ed25519 signature under `"r9 mesh beacon sig"`, carrying `beacon_epoch`, monotonic `nonce`, `node_id[16]`, `domain_hash[16]`, `res_class[16]`, `res_instance[16]`, `req_group: u64`, `cert_serial: u32`, `hop_limit: u8`, `net_addr[16]`, `port: u16`, `addr_family: u8` = 4/6/9) is emitted by `cmd/beacon` (Rust on `libstd_r9`, D-09) every 5 seconds over IPv6 link-local `[ff02::9:9]!9999`, IPv4 `239.9.9.9!9999` (TTL 2), IPv6 site-local `[ff05::9:9]!9999`, and `/net/mesh/<peer>/data` overlay relays with hop-limit decrement and 60 s `(node_id, nonce)` duplicate suppression. *Aligned 2026-12-10 (`docs/r9-mesh-service-discovery.md` §§2–4):* supersedes the old unauthenticated `DiscoveryBeaconV2` layout (keeping the 208-byte size of W7/D-02) and closes threat-model beacon spoofing (IG-P04, AC-P03, IG-D13)
- [ ] **DIST-10**: `cmd/discover` (Rust on `libstd_r9`, D-09) validates incoming `MeshBeaconV1` frames (length/magic, `domain_hash`, O(1) `revoked.roar` CRL check, Ed25519 signature, anti-replay nonce), listens on IPv4/IPv6/mesh (reading the 52-byte UDP header where applicable), runs 1-RTT `Noise_IKpsk2` + `MeshCert` authentication via Rust `factotum`, posts `/srv/{node_hex}_{res_class}_{res_instance}` (with `.status`), and projects `/n/dom/{domain}/services/{res_class}/{res_instance}/{node_hex}`. *Aligned 2026-12-10 (`docs/r9-mesh-service-discovery.md` §§2.3, 3.3, 5):* replaces hostname-keyed `/srv/{hostname}_{class}_{instance}` with cryptographic `node_hex` and domain hierarchy projection (IG-P04, AC-P03)
- [ ] **DIST-11**: The staged multi-path lifecycle uses wall-clock time (with a boot-token scale factor for gates, D-13): Healthy 0–30 s (`.status` reads `healthy route=…`, bit set in `#M` `healthy_replicas`); Unhealthy 30–330 s (`.status` reads `unhealthy`, `healthy_replicas` bit cleared, channel kept open while in-flight work drains, out-of-band unicast probes on alternate mesh relays restore Healthy without re-keying); Dead beyond 330 s (channel closed, `/srv` entries unlinked, `/n/dom` service pruned, peer reaped and cached capability grants zeroized) (`docs/r9-mesh-service-discovery.md` §6, IG-P04, IG-D13)
- [ ] **DIST-12**: `#M` exposes the `healthy_replicas` Roaring bitmap and invalidates it on every state transition (IG-D13, IG-V01)
- [ ] **DIST-13**: Multi-lane `9P2000.aead` wire framing, two-stage Header/Payload MAC, and volume-scoped 128-bit `StatelessCap` (*added 2026-12-10 from `.planning/rfc-9p2000-aead.md` §§3.3, 4.1–4.5, 5.2, 6.2, 6.3.5, Appendix A and `docs/factotum-mesh-bringup.md` §§3, 5–7*): optional 40B `MeshRouteHeader` (`dst_node`, `src_node`, `payload_len_le`, `path_epoch_le`, `lane`, `hop_limit`), `AeadHeader` `FrameFlags` (`PAGE_ALIGNED | HAS_PAYLOAD | SOFT_MOUNT | REKEY_EXCHANGE`), 16B pre-allocation Keyed BLAKE3 Header MAC (`"r9 hdr mac"`) verified before buffer allocation + 32B Payload MAC (`"r9 pkt mac"`), 3-lane HKDF (`Control=0`, `Metadata=1`, `BulkPage=2`) with 19B info label and `ReliableOrdered` vs 64-packet `DatagramSlidingWindow` replay modes, disambiguated `AFID_REKEY = 0xFFFF_FFFD` / `FID_CURRENT = 0xFFFF_FFFE` / `NOFID = 0xFFFF_FFFF` (settling D-06) and server callback tags `0x8000..=0xFFFE`, mandatory (`0x00FF`) vs skippable advisory (`0xFF00`) `ExtMask` zones, relative nanosecond `EXT_DEADLINE` hop budget, 36B `StatelessCap` (`authority_id_le` + 128-bit `"r9 stateless cap"` tag), and coordinated multi-lane `Trekey`/`Rrekey` (`"r9 rekey ack"`); pinned by RFC Appendix A.2 gate vectors
- [ ] **DIST-14**: `Noise_IKpsk2` mutual authentication, Ed25519 `MeshCert`, Roaring Bitmap CRLs, and `domctl` (*added 2026-12-10 from `.planning/rfc-9p2000-aead.md` §3.2, owner 2026-12-06 `09-CONTEXT.md` D-21, `docs/factotum-mesh-bringup.md` §§2, 4, 8–9, `docs/meshcerts_roaringbitmap_crl_integration.md`, `docs/domctl_domain_authority_cli_libstd_r9.md`*): `crypto/src/{lane,noise_ik,cert}.rs` (`#![no_std]`, `#![forbid(unsafe_code)]`), 1-RTT `Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3` in `libstd_r9` `factotum` (296B Msg1 carrying encrypted 152B `MeshCert` + 112B Msg2 carrying 48B `CapGrant` and 32B `EXT_CAP_TOKEN`), `CertFlags` (`NODE | USER | AUTHORITY`) with delegated authority chain verification, 144B `SignedCrlHeader` (`R9CR`, monotonic `crl_seq`) + serialized Roaring `revoked.roar` CRL hot-reloaded on `QTLEASED` version bump with O(1) `EXT_CAP_TOKEN` revocation, and `sys/src/cmd/domctl` (`#![forbid(unsafe_code)]`, `libstd_r9`: `init-ca`, `gen-node`, `issue-cert`, `pack-crl`, `inspect`)
- [ ] **DIST-15**: Real `#M` server (`port/src/exportfs.rs`), TCP/mesh-capable `devmnt`, and unprivileged two-VM `virtio-net` harness (*added 2026-12-10 from `docs/factotum-mesh-bringup.md` §§10–11, 15 and Phase 6 D-01/D-04/D-08*): `exportfs` responder driving `Noise_IKpsk2` + `FidTable` + legacy gateway delegation + automatic `Metadata`/`BulkPage` routing; `devmnt` accepting TCP/mesh fds, running bootstrap (`H_0`) and in-band `NOTAG`+`AFID_REKEY` re-key (`H_{g+1}`) over `/mnt/factotum/rpc`, and demuxing server-pushed callbacks (`0x8000..=0xFFFE`); unprivileged two-QEMU `-netdev socket,udp=…` gate (`aead_exportfs_two_vm_virtionet_mount_and_exec`) mounting `/n/remote` and executing an ELF64 `libstd_r9` binary on both x86_64 and aarch64
- [ ] **DIST-16**: `BulkPage` zero-copy sealed-frame demand pager (*added 2026-12-10 from `.planning/rfc-9p2000-aead.md` §9, `docs/factotum-mesh-bringup.md` §§12–14, and owner 2026-12-06 `09-CONTEXT.md` D-21 — ordered last in Phase 6, after live sessions exist*): `ds/src/aead_pager.rs` (`SealedPageTicket` SMP-safe CAS `EMPTY -> SEALED -> DECRYPTING -> RESIDENT` and epoch-quiescent retiring-generation drain on `Trekey`), `port/src/pager_bridge.rs`, and symmetric `{x86_64,aarch64}/src/aead_fault.rs` decrypting wire-ciphertext `BulkPage` DMA frames at ChaCha20 counter `1 + 64i` on fault (cache-hot 64B fault line + non-temporal bulk stores + SIMD register scrub before user return); distinct from the permanently retired software RAM encryption / PKEYs / shadow frames

### Process Lifecycle, Stack-Safe Notes and riscv64 Sync (v3.0 guide Phase 5)

- [ ] **PROC-04**: Note delivery requires `SegKind::Stack` and uses checked arithmetic that keeps the frame strictly within stack bounds; forged non-stack frames are refused (IG-A01 item 16)
- [ ] **RV-01**: The riscv64 kernel takes its `rfork` flags from `port::rfork` and implements the SMP traits the other architectures implement, with no architecture-specific assumption added to `port/` (v3.0 guide Phase 5, v3.0 compendium section 1)
- [ ] **RV-02**: The riscv64 kernel builds and passes a boot smoke on QEMU (v3.0 guide Phase 5 exit gate)

### SMP Scale-Out and Deferred Verification (Phase 8)

- [ ] **SMP-05**: The full arm64 HVF series (smoke 1753, net-smoke 36, tier-1 10, cpu 36, plus 3 TCG each) runs and is green; the owner deferred it to this milestone (HANDOFF)
- [ ] **SMP-06**: WINDOWS #70 (aarch64 scheduler resume skips note delivery) and #66 (x86_64 triple fault under 8-way soak) are fixed and #49 (I-cache) is closed after the full series, with the open-entry ledger re-homed to a live file because the original is frozen under `.planning/legacy/` (HANDOFF)
- [ ] **SMP-10**: r9 boots on QEMU q35 x86_64 with more than two CPUs, all online and scheduling, reaches rio repeatedly, and shows zero contention deadlocks under an 8-way soak (the scale-out part of the original SMP-01)
- [ ] **SMP-14**: `#c/sysstat`'s last three numbers are accounted on every processor — the load (Plan 9's milli-CPUs, decayed), the idle time and the interrupt time (cons(3)) — and the cost of the accounting is measured against `perfbench` and read by the owner before it lands.  When — the owner, 2026-12-04: "load, idle and interrupt do eventually need to land, but I'm not sure that now is that time. Let's at least define when it will be addressed": with this phase and no later than SMP-10's soak, whose reading per processor (the idle and the interrupt share) is their first reader; a reader that asks for them sooner pulls them forward.  Nothing has to be built first: both architectures take a tick (x86_64 at 100 Hz, aarch64 at 1 kHz), the donor's accounting is per tick (`accounttime`, proc.c), and a time base answers on both; the cost to measure is the clock read at every trap's entry and exit and at the idle window's edges.  Until then the three stand at 0 on every line: `#c/sysstat` took Plan 9's shape on 2026-12-04 — one line per processor, ten numbers in fields twelve wide, 0666, a write resets the counts; the four named memory-counter lines it held are `#c/swap`'s.  The sixth number, TLB faults, stands at 0 on both architectures and is not this item's: neither has the event, both TLBs being walked by hardware, so a mapping that is present never faults

### Native Standard Library (Milestone STD)

*Order (owner, 2026-11-29): this milestone runs before Phase 6, and factotum is the std's first consumer — Phase 6's `06-CONTEXT.md`, D-03.*
*Amended 2026-11-29, before planning, by the owner's ten decisions for this phase (`.planning/phases/09-milestone-std-libstd-r9-native-standard-library/09-CONTEXT.md`, D-01 to D-10): the notes on STD-01, STD-03, STD-04, STD-05, STD-06 and STD-07 below, 
*Amended 2026-12-06, before plan 09-18, by the owner's reversal of the `a.out`-only decision (Phase 9's `09-CONTEXT.md`, D-21): the notes on STD-01 and SELF-02, and the prerequisite row STD-K06 after STD-K05.*

- [x] **STD-01**: A Rust program built for an r9 userland target is converted to `a.out` by `xtask/src/elf2aout.rs` and loaded by the kernel with no ELF loader (IG-D02, IG-D04). Amended 2026-11-29: the target is upstream `std` with the r9 overlay under `sys/src/libstd_r9/` (D-01); x86_64 is proven first and aarch64 in the same phase (D-09); r9-built programs enter the chain image (D-07).  Amended 2026-12-06 (D-21, plan 09-18): no conversion — the program is linked as the ELF64 itself, with its symbols and no DWARF, and the kernel loads it by its program headers (STD-K06); `xtask/src/elf2aout.rs` is deleted.  *Done 2026-12-10 (`09-01`, `09-18`, `09-13`, `09-14`, `09-15`): native static ELF64 `libstd_r9` binaries build and run on both `x86_64` (`boot-r9-std-x64`, `boot-r9-std-suite-x64`) and `aarch64` (`boot-r9-std-a64`, `boot-r9-std-suite-a64` HVF & TCG); `09-OWNER-STOP.md`.*
- [x] **STD-02**: `std::fs` works over 9P: open, read, write, seek, stat, remove, `ReadDir` via `dirread(2)`, permission bits `0o777`, `DMDIR`, `DMAPPEND`, `DMEXCL` (IG-L01).  Progress 2026-12-04 (plan 09-07): on x86_64 — open, read, write, seek, stat, remove and `ReadDir` by directory reads (`pread` of whole stat records; r9 has no `dirread(2)`) over a 9P-served directory and the kernel's devices in the std gate's leg, thirty-two checks; the permission bits `0o777` and `DMDIR` map; DMAPPEND and DMEXCL are recognised in the bits, and nothing can ask for them (no `OpenOptionsExt` without an `std::os::r9`; the kernel defines neither).  rename, permission and time changes answer the kernel's `wstat` refusal — no device implements `wstat` — a recorded limit (`09-07-SUMMARY.md`); the suite covers the backend in plan 09-13 and aarch64 is plan 09-14's.  Progress 2026-12-08 (plan 09-19, landed on `main` and pushed at the owner's word, `10794b4`..`256908f`; no kernel byte): `std::os::fd` (upstream's types/traits over r9's descriptors), `std::os::r9` (`bind`, `unmount`, `mount`, `rfork_self`, `post_service`, `OpenOptionsExt`, `PermissionsExt`), and `r9-9p` (9P2000 codecs, framing and `serve` loop, `#![forbid(unsafe_code)]`, pinned against Harvey's C: 516,929 codec cases and 64,190 serve conversations, 0 differences) — `srvtest` mounts a Rust 9P server on `/mnt` and exercises it through `std::fs` (64 KiB each way; 28 checks, leg 4k of the x86_64 std gate, 323 stages KVM and TCG; three kernel findings pinned live — head-only union listing, unmount-by-name refused, kernel holds mounted pipe end past unmount — each fixed 2026-12-08 by plan 13-01's deferred fix list, its items 1, 5 and 6 (`13-01-DEFERRED-SUMMARY.md`); `09-19-SUMMARY.md`).  *Done 2026-12-10 (`09-13`, `09-14`, `09-15`): `fstest` (32 checks), `srvtest` (28 checks), and `stdsuite` green on both `x86_64` and `aarch64` (HVF & TCG); `09-OWNER-STOP.md`.*
- [x] **STD-03**: `std::net` works over `/net/tcp` and `/net/udp` (clone, ctl, data, listen; UDP `headers` 52-byte frames) with IPv6 and IPv4 dial forms (IG-L01). Amended 2026-11-29 (D-05): TCP and UDP over IPv6 join the stack in this phase (STD-K04), so the IPv6 leg is live here; the dial text is the kernel's unbracketed form (`fec0::15!80`) unless STD-K04 makes the bracketed form parse as well.  Progress 2026-12-05 (plan 09-12): built on x86_64, landed on `main` the same day at the owner's word ("Please land the kernel fix") and not pushed — `TcpStream`, `TcpListener` and `UdpSocket` over the kernel's conversations (`1be878c` the backend, after the RED `354033e`): `/net/<protocol>` where the name space has it and the kernel's ip device by its own name where it does not (the chain image binds nothing at `/net`), a listener `announce` and `N/listen`, a connect `connect <ip>!<port>` answering when the handshake does, UDP in `headers` mode with the 52-byte header, v4 and v6 in the kernel's unbracketed dial text; fifteen checks in the std gate's leg (174 stages under KVM and TCG) on a loopback venue the gate sets itself.  The kernel half it needed — devip's blocking loops lost a wake, and x86_64's net sweep was handed the tick count, each observed in a held guest (`09-12-SUMMARY.md`) — and the leg are on `main` with it (`b9da6f6` and `6e1e3fa`), and the landed tip ran the gate's 174 stages under KVM twice and TCG once from a clean worktree.  Refused or absent, as recorded limits: the timeouts, non-blocking mode, resolved names and `keepalive` (no door in `std` in this toolchain).  The stress after it (2026-12-05, `09-12-SUMMARY.md`): three more defects in devip — a connect's four-tuple taken by a lingering socket on a reused local port, a wake that reached one waiter of a conversation and not every, and a connect that slept to its deadline when the peer had closed already — fixed and landed on `main` 2026-12-06.  *Done on both architectures 2026-12-10 (`09-14`, `09-15`): `nettest` (15 checks) and `stdsuite` green on `x86_64` and `aarch64` (HVF & TCG).*
- [x] **STD-04**: `std::thread` and `std::sync` work: `rfork(RFPROC | RFMEM | RFNOWAIT | RFSTACK)` threads — processes of the caller's descriptor group, which is shared — with `segattach` stacks and a read-only guard page below each, TLS through the pointer in the thread's own Tos page (the kernel gives every process a private one; `has-thread-local` is false), uncontended CAS in user space and contended sleep on `rendezvous` (IG-L01). Amended 2026-11-29 (D-03, D-04): "TLS via `%gs` / `FS_BASE`" replaced — the kernel offers no way to set either, and user GS must stay 0; `segattach` joins the table in this phase (STD-K03)  Amended 2026-12-08 (the owner's decision of that day, "Make sure STD-04 follows what is actually built"; Phase 13's `13-CONTEXT.md`, D-07): "`rfork(RFPROC | RFMEM | RFFDG)` threads" replaced — a thread takes no flag for the descriptor group, which is the family's and so shared (fork(2): neither `RFFDG` nor `RFCFDG` shares it), and `RFNOWAIT` and `RFSTACK` are its own since plans 09-08 and 09-16  Progress 2026-12-04 (plan 09-08): on x86_64 — `std::thread` spawns and joins threads as `rfork(RFPROC|RFMEM|RFNOWAIT)` processes (a stack of `segattach` pages with a read-only guard below each; the join a rendezvous on a packet of the shared heap) and `thread_local!` keeps a table per thread through the pointer in the top eight bytes of the thread's own Tos page, its destructors run at its exit, in the std gate's leg (fifteen checks, a guard page's death named by its pid among them).  `std::sync` landed with plan 09-09 (2026-12-04: `7d742c7`..`a76e58d`): the uncontended path a compare-exchange in user space and the contended one a sleep in `rendezvous` — on a tag only the waiter uses, the kernel's rendezvous being symmetric — in the std gate's leg `synctest` (eleven checks); no clock is read (plan 09-10), so a timed wait is a `sleep(2)` its waker ends with a note (`09-09-SUMMARY.md`).  The descriptor group is shared, a descriptor being the family's — this line read `RFFDG` there until the owner's decision of 2026-12-08 (the amendment above).  `available_parallelism` answers `#c/sysstat`'s line count since 2026-12-04 (`b2aebff`), on the owner's decisions of that day (`bb3e85c`): the file is Plan 9's (cons(3)) — one line per processor, ten numbers in fields twelve wide, 0666, a write resets the counts — and the four named memory-counter lines it held are `#c/swap`'s; thrtest's sixteenth check reads it.  The std gap closed 2026-12-05 (plan 09-16, at the owner's word "The std gap needs to be closed in the kernel"): a scoped thread's borrow of a local of the stack it was spawned from was a copy — the fork copied the stack while it shared the heap — and `RFSTACK` (r9's own, `1 << 19`) shares the parent's stack pages with the child and starts it on the stack pointer of its second argument. Four commits landed on `main` 2026-12-06 (`56b036a`, `100c9f5`, `331b5d3`, `2e68179`; `09-16-SUMMARY.md`). Amended 2026-12-09 (plan 09-13, following what is built; `09-13-SUMMARY.md`): a join answers a thread that died without its last step — `#p/<pid>/ctl`'s `waitstop` (the donor's `procstopwait`; on r9 the write returns at the exit, there being no stop) — and a program's exit ends its threads: the note `kill` to each, a bounded wait, and the program's descriptors closed where a thread is left.  Two a `kill` does not end, the suite pins: a thread parked in `rendezvous(2)`, which the kernel's note does not reach (the donor's `postnote` readies the sleeper — the owner's to decide), and a thread a killed spawner never named.  thrtest's checks are twenty-five; the std's own suite holds the backend's behaviour in `sys/src/libstd_r9/tests` (152 tests: 137 run, 15 `#[ignore]`d fixtures).  *Done 2026-12-10 (`09-14`, `09-15`): `waitstop`, `RFSTACK`, `thrtest` (25 checks), `synctest` (12 checks), `stdsuite`, and upstream `thread`/`thread_local`/`sync` green on both `x86_64` and `aarch64` (HVF & TCG); `09-OWNER-STOP.md`.*
- [x] **STD-05**: `std::process`, `std::env`, `std::io` and stdio work: `rfork` plus `exec(a.out)`, exit status through `await(2)` (a Rust process spells its code in its exit message: 0 is the empty message, N its decimal), `pipe(2)` stdio, `/env/<name>` 1:1, fd 0, 1, 2 (IG-L01). Amended 2026-11-29 (D-06): "`#c/wait` or `/proc/<pid>/wait`" replaced — neither exists on r9, and `await` is the wait  Progress 2026-12-05 (plan 09-11, its std half, on x86_64): `std::process`, `std::env` and `std::io`'s pipes work — a child is a fork and an exec (`RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND`; its streams dup'd onto 0, 1 and 2, every other descriptor closed, its directory and its environment written in groups of its own; whether the exec took is learned through a pipe whose write end the child holds close-on-exec), its exit status is the exit message read from `await(2)`'s record by a waiter thread of the child's own, `Child::kill` is the note `kill` to `/proc/<pid>/note`, `std::env` is `/env` and `io::pipe()` is `pipe(2)`, in the std gate's leg `proctest` (thirteen checks; fourteen on the kernel half's branch).  Ticked 2026-12-05 at the owner's word on the kernel half, landed (`a277368`, `1e786c4`, `d99f628`): the exec's note reset before its close-on-exec sweep, so a kill posted at once after a spawn ends the child (twenty of twenty in the leg); and what the owner asked of a child keeping descriptors 0, 1 and 2 alone is checked (`388d7df`): such a child spawns and awaits a child of its own, and a status's message reaches a file.  proctest's sixteen checks in the std gate (146 stages, KVM and TCG).  Progress 2026-12-08 (plan 09-19, landed on `main` and pushed at the owner's word, `ce15ec9`, `3f6a2a2`, `256908f`): added `std::os::r9::{fork, wait, WaitMsg}` (`rfork(RFPROC|RFFDG|RFREND)` as a closure; child detaches parent's shared arena via `alloc::left_the_parent()`; `await(2)` reusing `waitmsg.rs`), exercised by `srvtest`'s two leading checks (`fork-child-is-waited`, `fork-arenas-apart`) in the std gate (323 stages KVM and TCG; `09-19-SUMMARY.md`).  *Done on both architectures 2026-12-10 (`09-14`, `09-15`): `proctest` (16 checks), `srvtest` fork checks, and `stdsuite` green on `x86_64` and `aarch64` (HVF & TCG).*
- [x] **STD-06**: `std::alloc` and `std::time` work: `sbrk(2)` heap with large buffers via `segattach(2)`, `Instant` from calibrated `RDTSC`, `SystemTime` from `#c/bintime` (IG-L01). Amended 2026-11-29 (D-05): `#c/bintime` and the x86_64 wall clock are this phase's (STD-K02).  Amended 2026-11-30 (D-15): plan 09-10 carries `#c/bintime`'s writes too (D-12 — set the time, trim it over a period, set the frequency)  Progress 2026-12-05 (plan 09-10, its std half, on x86_64): `Instant` is the TSC at the rate the kernel publishes in the Tos (`tos->cyclefreq`; no syscall) and `SystemTime` is `#c/bintime`'s nanoseconds since the epoch, in the std gate's leg `timetest` (nine checks on `main`; eleven on the kernel half's branch).  2026-12-05, the owner's word on the kernel diff: landed as `60dce53`, `fb67103`, `0386e26` and verified with plan 09-11's halves on one tree (timetest's eleven checks in the std gate's 146 stages).  Built 2026-12-06 (plan 09-17, at the owner's word "Build the STD-06 allocator half"): a layout of two mebibytes or more is whole pages of one `shared` segment with `SG_CEXEC`, `segattach(2)`'d once at a process's first allocation — grown and cut in place, its pages the kernel's again at the free (`segfree(2)`), in every thread's page tables, and copied by no fork made to exec; dlmalloc over `brk_` stays for everything else (`fa0d0d0`, `c49fa64`, `alloctest` 12 checks; RED in `09-17-RED.log`).  *Done on both architectures 2026-12-10 (`09-14`, `09-15`): `timetest` (11 checks, `CNTVCT_EL0`/`#c/bintime`), `alloctest` (12 checks), and `stdsuite` green on `x86_64` and `aarch64` (HVF & TCG).*
- [x] **STD-07**: A `std` test suite passes on r9 under multi-CPU, and idiomatic Rust binaries run without `#![no_std]` (IG section 8 gate). Amended 2026-11-29 (D-10): the suite is r9's own tests of every backend plus the upstream `library/tests` files that build for r9, each file's result recorded; on x86_64 first, then aarch64 (D-09).  *Done 2026-12-10 (`09-13` x86_64, `09-14` aarch64, `09-15`): on x86_64 `boot-r9-std-suite-x64` holds 29/29 binaries (`stdsuite` 137/0/15, upstream 28: 461/3/35; KVM & TCG; q35 1 ms tick fix `ac8d41bc` resolves the `mpsc` timeout aliasing); on aarch64 `boot-r9-std-suite-a64` holds 29/29 binaries (`stdsuite` 137/0/15, upstream 28: 460/3/35 with x86-only `run-time-detect` pinned 0; HVF & TCG); `sys/src/libstd_r9/upstream/RESULTS.md` and `09-OWNER-STOP.md`.*

#### Phase 9's kernel prerequisites (STD-K)

*Added 2026-11-29 by the owner's decision D-02 (Phase 9's `09-CONTEXT.md`): kernel work no STD requirement named, without which the std's threads and processes cannot run.  Each is its own plan and its own gate in Phase 9, before the backends that need it.*

- [x] **STD-K01**: The exit sweep: an exited process's table slot is reused once its CPU has left it and its parent has its record, on x86_64 and aarch64; a boot forks more processes than the table holds (more than 2048 under the churn profile) without "proc: table full"; no entry of a dead process remains in the page cache's reverse map or the mapping log (`09-RESEARCH.md` §2.5: "slots are never REAPED this era").  Done 2026-11-30: x86_64 in plan 09-02, aarch64 in plan 09-03 — on each, the sweep is the deferred reap's last step, the mapping log and the page cache's reverse map are asserted empty before a slot is given back, and a gate forks past the table in one boot (the x86_64 std gate 2,176 times at the churn profile's 2,048 slots; the aarch64 smoke gate 640 times at the virtshell kernel's 512).  On aarch64 a process's kernel stack lives in its slot's own window of kernel addresses, mapped at build and unmapped at the reap.  The aarch64 HVF pass is the owner's, on the Mac (`09-02-SUMMARY.md`, `09-03-SUMMARY.md`)
- [x] **STD-K02**: A wall clock on x86_64 and `#c/bintime` on both architectures: `nsec()` answers on x86_64 from the RTC read at boot (Phase 6's D-13, moved here by D-05), and `#c/bintime` serves the donor's binary time — a read returns 24 bytes, three 8-byte numbers in the processor's native byte order: nanoseconds since the epoch, the fast clock's ticks, its frequency, and reads do not move the offset (Harvey cons(3)) — so `SystemTime` has a source.  Amended 2026-11-30 (the owner, on plan 09-04's diff): the numbers are in the processor's NATIVE byte order — little-endian on x86_64 and on aarch64 as r9 runs it, verified — where the first wording said big-endian with cons(3)'s page against the donor's own code (`09-CONTEXT.md`, D-11); the ticks are the fast clock's, as the donor reports them.  Done 2026-11-30 (plan 09-04): the x86_64 clock in `9eca3b6` (the RTC read once at boot; `tos->cyclefreq` too), `#c/bintime` on both in `2e9b314`.  Open by the owner's direction: the donor's three writes to the file (set the time, trim it, set the frequency) are a feature to build soon (`09-CONTEXT.md`, D-12)
- [x] **STD-K03**: `segattach(attr, class, va, len)`, `segdetach(addr)` and `segfree(va, len)` join the syscall table — slots 30, 31, 32, by the owner's decision of 2026-11-29 (IG-D03 amended; the dated row is in PROJECT.md) — with the donor's semantics (Harvey segattach(2)): classes `memory` and `shared`; attributes `SG_RONLY` (0040) and `SG_CEXEC`; `va` rounded down and `va+len` up; no overlap; `va` 0 lets the kernel choose; a shared segment is inherited by children and survives `rfork`, and `exec` releases one that overlaps the new image; `segdetach` frees; `segfree` releases physical memory within a span and leaves the range valid, zero-filled at next touch.  The loud-`None` pins on slots 30 and 31 change on purpose.  (The ring they were amended for stays Phase 6's.)
  *Done 2026-11-30 (plan 09-05): on both architectures — `9af4f47` and `fcb52eb` (x86_64), `b263d7c` and `9c8411e` (both) — with the gate leg on x86_64 (`/bin/segtest`, a raw program, `270b887`); aarch64's leg lands with plan 09-14, whose userland target it needs.  Two facts recorded with it: `attr` and `len` are 32-bit on the wire, and `SG_RONLY` is the segment's — a read-only guard page is a one-page segment of its own below the stack.*
- [x] **STD-K04**: TCP and UDP over IPv6 in the kernel's stack (Phase 6's third wave, moved here by D-05): `connect`, `announce`, `listen` and the UDP `headers` mode over v6 addresses, shown in a gate on a v6-capable venue (done 2026-12-01 by plan 09-06: the venue is ::1 on the loopback medium; the dial text both bracketed and unbracketed; `09-06-SUMMARY.md`)
- [x] **STD-K05**: The image manifest stages an r9-built program at a new path: a `rust` entry needs no `replaces` when no Harvey member occupies its path and must be built from this tree (the provenance check, extended); the chain image carries this phase's programs (HARN-05 amended by the owner, 2026-11-29, D-07: the default image is no longer all-Harvey; no Harvey binary is replaced)
  *Done 2026-11-29 (plan 09-01, `fbed249`): the chain image's first r9-built member at a new path — a `rust` entry built from this tree, no Harvey member replaced — and the raw programs after it (`segtest`, plan 09-05; `segshare`, plan 09-05b).  Ticked 2026-12-01 at the owner's word.*
- [x] **STD-K06**: The kernel loads a static ELF64 natively, beside Plan 9's `a.out`: any static executable, by its program headers as one image table (at most sixteen loadable segments), each load with exactly its own permission — the text executable, the read-only data not, the data and the bss writable and not executable — and every image r9 does not run refused by name before any page is mapped (a program interpreter, a dynamic section, thread-local storage, a position-independent executable, not an ELF64, not little-endian, another machine, more than sixty-four program headers or sixteen loads, a load at or above `USTOP`, a private page above 16 TiB, a segment both writable and executable, loads that overlap or disagree), on x86_64 and aarch64 (IG-D02 amended by the owner's reversal of 2026-12-06; the dated row is in PROJECT.md)
  *Built 2026-12-07 (plan 09-18) on the branch `plan-09-18-elf64`, twelve commits, its kernel half one diff for the owner's word (`09-18-ELF64-DIFF.patch`), each commit verified from a clean worktree; the legs in the std gate on x86_64 and in the swap gate on aarch64, red first under kernel mutations (`09-18-RED.log`).  Landed 2026-12-07 at the owner's word ("I approve the kernel diff, make sure you push after landing it"): `main` fast-forwarded to the branch's tip, every commit keeping its hash; ticked.*

### Memory Reclaim (Phase 17)

*Added 2026-12-01 by the owner's eighteen decisions for the phase (`.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-CONTEXT.md`, D-01 to D-18): the clock sweep in the page cache, anonymous swap to compressed RAM, and the 2 MiB block class.  The owner called it "foundational to our goals"; it runs beside Phase 9, whose remaining plans wait for it.*

- [x] **MEM-19**: The page cache chooses its victims by a clock over the Flattened TPHT's home blocks — the coldest entry of a block in one cache line, a second chance of fifteen sweeps, an unmapped page before a mapped one — with no FIFO queue and no walk of one; its table stops doubling at a cap (one block per twelve managed frames) and evicts in place there; the arch evictor's three outcomes, the reverse map's rules and the one IPI round a victim are unchanged (D-15; plan 17-01)
- [x] **MEM-20**: A kernel process is created by a call any kernel worker can make — a process-table slot, a stack from the arena, a table with the kernel half alone, and a context the scheduler's one switch enters — and it blocks and wakes through one registry the pipe's hooks share; the `dev_churn` seed is lifted out of its profile on both architectures.  The recorded decision that reverses "r9 has no kprocs by design" (D-05, D-16; plan 17-02; done 2026-12-02, `6150849`)
- [x] **MEM-21**: Anonymous memory pages out to a compressed pool in RAM and comes back byte for byte — private pages (bss, brk, stack, Tos) and a shared segment's pages — by a kernel pager that keeps free frames above a high-water mark and by a fault's bounded fallback that takes the faulting process's own pages first; every compressed unit is LZ4 with a CRC32C and a unit that fails it is never mapped; an incompressible page or a full pool leaves a page resident, and a process whose fault finds nothing to page dies naming the tier; a fork's child sees its parent's swapped pages (a copy without RFMEM, shared with it); exit, `exec`, a release and `segfree` drain them; a gate on both architectures dirties 1.4 times the managed frames and ends with the pool empty (D-01, D-02, D-09 to D-13; plan 17-02; done 2026-12-02, `c23947b`, `4056a92`, `1d485fc`, `4b715f4`, `fe37b0a`, `e9c9f94`, `51fae46`, `cd86953`)
- [x] **MEM-22**: `#c/swap` is the donor's file — a status block to read whose swap line is in pages, `start` to kick the pager once, a decimal fd to attach a block device (hostowner only; `swap: no block device` until Phase 13's driver) — and a boot token `zram=<size>` sizes the pool, with defaults by machine class (D-03, D-11, D-20; plan 17-02; done 2026-12-02, `1d485fc`, `f5bab97`, `fe37b0a`)
- [x] **MEM-23**: A frame the pager clears is purged in three layers — the cache entry, every holder's leaf, every CPU's translation — before it is overwritten or returned to the clean pool: an explicit syscall keeps the eager IPI round, and page-out goes by a zero-IPI epoch that each CPU acknowledges at its table reload or its tick, the frame waiting in a quarantine until every CPU has (D-08; plan 17-02; done 2026-12-02, `b83bba3`, `4b715f4`, `fe37b0a`, `dcd8600`)
- [x] **MEM-24**: The frame allocator has a 2 MiB block class — an aligned run of 512 frames found through the residency line MEM-08 built, taken and returned as one, with a reserve — and a 2 MiB window of a shared segment takes a block at its 64th fault, one leaf for every holder on both architectures; a block-class page leaves and returns to swap as one unit, and only a `segfree` or an exec partition that cuts a window demotes it, in place — or, with zram alone, a page-out of a block whose units do not fit the pool (amended 2026-12-03 by plan 17-03; confirmed by the owner the same day: until block-backed swap exists) (D-06, D-14; plan 17-03; done 2026-12-03, `44e11be`, `c454bb4`, `dfc35f8`, `4d85b74`, `fbd593a`, `db5d708`, `f38848a`)

### Track P Stage P1: Kernel Devices

- [ ] **KDEV-01**: A device-parity inventory comparing Harvey's devtab with r9 `port/src` is committed for `#c`, `#d`, `#e`, `#s`, `#|`, `#I`, `#p`, with every gap closed (several already exist in Rust at HEAD)
- [ ] **KDEV-02**: `#c`, `#d`, `#e`, `#s` and `#|` expose the files and semantics Harvey userland relies on (including `rendezvous`, `bintime`, `wait`), shown by Harvey tier sweeps staying green
- [ ] **KDEV-03**: `#I` exposes the `/net` conversation interface (clone, ctl, data, listen, UDP headers) as `libstd_r9` and Harvey userland use it
- [ ] **KDEV-04**: `#p` exposes the `/proc/<pid>` files (ctl, status, note, wait) that process tools use
- [ ] **KDEV-05**: These seven devices have no `unsafe` in device logic (module-level `forbid(unsafe_code)`), with any floor exceptions documented

### Track P Stage P2: Base CLI

- [ ] **CLI-01**: `rc` runs as a Rust binary and executes Harvey's boot and rc scripts unmodified (IG-D05)
- [ ] **CLI-02**: `bind` runs as a Rust binary with Harvey namespace semantics
- [ ] **CLI-03**: `mount` runs as a Rust binary with Harvey semantics
- [ ] **CLI-04**: `cat` runs as a Rust binary
- [ ] **CLI-05**: `echo` runs as a Rust binary
- [ ] **CLI-06**: `ls` runs as a Rust binary
- [ ] **CLI-07**: Each ported tool is removed from the xtask Harvey fallback manifest in the same commit that swaps it in, and the golden gate is green at every such commit (owner direction; HARN-04)

### Track P Stage P3: Complex Userland

- [ ] **USER-01**: `sam` runs as a Rust binary
- [ ] **USER-02**: `rio` runs as a Rust binary and the golden gate reaches a rio session on q35 with it
- [ ] **USER-03**: `upas` (mail send, filesystem and transport pieces needed by the system) runs as Rust binaries
- [x] **USER-05**: `auth/factotum` runs as a Rust binary (AC places it in Track P; Phase 4 depends on factotum, note N5; pulled forward into Phase 6 on 2026-11-29 as the std's first consumer — Phase 6's D-03 — and met there: Phase 12 inherits its completion)
  *Progress 2026-12-08 (plan 06-01, branch `plan-06-01-factotum` `28197eb`..`286887b`, zero kernel bytes changed, landed on `main` and pushed 2026-12-08 at the owner's word): x86_64 Rust `factotum` (`sys/src/libstd_r9/examples/factotum/`, `#![forbid(unsafe_code)]` core + thin r9 shell with one `unsafe` `fork` block) replaces Harvey's `/amd64/bin/hfactotum` across all four x86_64 manifests (`cpu`, `auth`, `services`, `tier`), pinned by host C oracles (140,920 crypto/wire + 22,094 protocol/RPC cases, 0 diffs) and verified live end to end across `cargo xtask gate` KVM/TCG (`drawterm` -> `cpu -R` -> Rust `factotum` -> `rio` + `-G`), `auth`, `services`, `tier1`, `smoke`, and `std` KVM/TCG (340 stages, leg 4l `factotumtest` 12 checks); `USER-05` stays unticked until `aarch64` parity is complete (`06-CONTEXT.md` D-16).*
  *Progress 2026-12-10 (plan 09-14, landed and pushed `6b08a144`): aarch64 `bootfs` stages the ELF64 Rust `factotum` built on `libstd_r9` and starts the daemon cleanly under HVF and TCG, while `factotumtest` `p9any-p9sk1-tcp-authsrv` still returns an empty cap on aarch64 (first 4 of 12 checks pass); `USER-05` remains unticked until that aarch64 auth check passes. `Noise_IKpsk2` + `MeshCert` + Roaring CRL protocol support in `factotum` is tracked separately under `DIST-14` (`09-CONTEXT.md` D-21: `noise_ik` in its own plan after 06-01).*
  *Progress 2026-12-10 (plan 06-02, aarch64 `USER-05` closed): `aarch64/lib/config_virtshell.toml`'s standard-boot `dev` list gains `"cap"`, so `#¤` (`dev_cap`) is served and `factotum`'s `#¤/caphash` → `#¤/capuse` path is live.  `gates/aarch64/std-r9.expect` carries the full 12-check `factotumtest` leg (the x86_64 gate's leg 4l) and is green under HVF twice consecutively and TCG once — `p9any-p9sk1-tcp-authsrv` mints `glenda@norbert@…`, every check prints its `ok`, and `factotumtest: PASS 12 checks`.  Both `/arm64/bin/auth/factotum` and `/arm64/bin/hfactotum` are r9's Rust ELF64 in `bootfs`, `swap` and the generated `suite` image (`replaces`, `--compare-reference` reports three `r9-replaced:` members).  `boot-r9-smoke`, `tier1`, `net-smoke`, `swap`, `sd` and `std-suite-a64` are green; host suite 1,855/0/4.  `USER-05` ticked: both x86_64 (06-01) and aarch64 pass all 12 checks.  `06-02-SUMMARY.md`.*
- [ ] **USER-06**: All remaining Harvey userland commands and the 35 libraries are ported or explicitly retired with a recorded reason, and the fallback manifest holds no C userland binary or library object except the named bootstrap set (Harvey's `6c`, `6a`, `6l` and classic APE); the system boots to rio (Track P gate, amended 2026-11-25 by the v3.0 documents)

### Storage Engine (guide Phase 6)

- [ ] **STOR-01**: Venti scores are `BLAKE3(plaintext)` over uncompressed blocks (hash-before-compression), using parallel BLAKE3 Merkle digests, so dedup and Merkle roots stay stable across compression and re-encoding (IG-S01)
- [ ] **STOR-02**: `VentiTphtIndex` is a Chained-TPHT with a 16MB head array and wait-free lookups; a 64-bit folded key is only a hint and the full 32-byte BLAKE3 score is verified on candidate match (IG-S01, IG-A01 item 12)
- [ ] **STOR-03**: On-disk layout uses 64KB data super-blocks (16 contiguous 4KB pages, aligned to flash erase boundaries) and 1KB tag slabs of sixteen 64-byte `TagEntry` records with bounds-checked `TagTable`; the `nonce` and `_reserved` fields (AC superset) are decided at planning (IG-S02)
- [ ] **STOR-04**: Compression is two-tier Zstd: level 3 in flight and in the background; `COMPRESS_NONE` when `compressed_size >= original_size`; decompression scratch sized from `original_size`; re-encoding to Zstd 9-15 only during consolidation of arenas below 40% occupancy (IG-S03)
- [ ] **STOR-05**: Fossil commits send surviving BLAKE3 roots to Venti with daily (Son) and weekly (Father) snapshots retained at level 3 (IG-S04, IG-S03)
- [ ] **STOR-06**: Mark-and-sweep GC computes `ReferencedBlocks` as a Roaring bitmap and `PurgeSet = ArenaPresence \ ReferencedBlocks`, and issues NVMe Dataset Management (TRIM) for contiguous purged runs (IG-S04)
- [ ] **STOR-07**: Venti block deduplication is green: identical content written twice is stored once and reads back by score (IG section 8 gate)

The owner's scale target for storage (set 2026-11-27, recorded here 2026-11-28). It is a requirement of this phase, not a note beside it: the plan for Phase 13 carries STOR-08 to STOR-13 with STOR-01 to STOR-07, and the evidence for each is in `.planning/SCALE-AUDIT.md` section 9.

- [ ] **SCALE-03**: Storage is sized for the owner's target — hundreds of terabytes, with names longer than 2048 characters: the engine addresses a store of that size end to end, its structures are sized for the machine rather than the boot image, it stores the names and directories the kernel already accepts, and it runs on the machine the memory model targets. It is met when STOR-08 to STOR-13 are (owner, 2026-11-27 and 2026-11-28)
- [ ] **STOR-08**: 64-bit addresses, offsets and sizes end to end in the engine: every on-disk and in-memory field that names a block, an arena, an offset or a size is 64 bits wide — the 9P wire already carries `u64` offsets, cursors and Qid paths, and `Chan.offset` is `u64` — and a size field can name a block of the engine's largest block size. The guide's tag record has `compressed_size: u16` and `original_size: u16`, which cap a block at 65535 bytes, one short of a 64 KiB super-block: the record is decided again against this. Verified by host tests through the real on-disk encode and decode with values past 32 bits (a block number of 2^33, an offset past 4 GiB, the largest block size), and by the STOR-09 leg (IG-S02; `.planning/SCALE-AUDIT.md` S2, section 9)
- [ ] **STOR-09**: A store of hundreds of terabytes is addressed and read back correct. A file past 4 GiB is written at offsets across the store (near its start, past 4 GiB and in its last terabyte), read back whole and removed on a store of at least 256 TiB — the smallest store whose 64 KiB block numbers pass 2^32. Verified by a live leg on a sparse file-backed device image of 300 TiB (the development host's filesystem accepts sparse files past 1 PiB, and only the blocks written occupy disk), every byte compared (`.planning/SCALE-AUDIT.md` section 9)
- [ ] **STOR-10**: The engine is sized for the machine, not the boot image: every structure whose size depends on the store's or the machine's size (the score index's head array, the Fossil cache, metadata and mark-and-sweep structures) takes that size at mount or boot by a stated rule with a stated floor, and is allocated outside the fixed 32 MiB kernel heap, so that nothing per block of a store with billions of blocks comes from it — the memory model's rule (SCALE-01) applied to the engine. The guide's 16 MB head array is the floor, not the size: at 64 KiB blocks a 100 TiB store holds about 1.7 billion of them against at most 16 million heads. Verified by mount or boot lines naming each structure's size and what set it, read at two store or machine sizes, and by the kernel heap's use not growing with the store's block count (IG-S01, IG-S04; `.planning/SCALE-AUDIT.md` M6, M10)
- [ ] **STOR-11**: Names and paths on disk: the on-disk directory format stores an element name of at least `PATHMAX` bytes (16 KiB; 9P strings carry a `u16` length, and the kernel takes paths to `PATHMAX` since SCALE-02), and a path and an element name longer than 2048 characters are created, found, renamed and removed on a writable filesystem. Verified by a host test of the directory codec with a 16 KiB name and an in-guest leg with a path and an element name of 2100 characters — the leg the paths work could not run, the boot filesystem being read-only (`.planning/SCALE-AUDIT.md` P5, section 9)
- [ ] **STOR-12**: Large directories: a directory with more entries than one block or one index node holds is created, listed, looked up entry by entry and pruned back to empty with no entry lost or duplicated. Verified by an in-guest leg with at least 10,000 entries (`.planning/SCALE-AUDIT.md` section 9)
- [ ] **STOR-13**: The engine runs on the target machine: device memory is mapped wherever the firmware places it (BARs at or above 4 GiB panic today), by a mapping facility for MMIO built on the direct map's table helpers; and DMA reaches every frame the allocator manages, above 4 GiB included (there is no IOMMU, and whether every DMA path is 64-bit has not been checked). Verified by a guest whose storage device's BAR lies above 4 GiB, or, if no QEMU device can be placed there, by the mapping facility's tests at such addresses, and by I/O through buffers the allocator places above 4 GiB. How a disk-backed root boots on a large machine (UEFI; today's boot is BIOS + GRUB from an ISO, untested there) is decided at planning and the decision recorded (`.planning/SCALE-AUDIT.md` M8, M12, M13). Progress recorded 2026-11-29, outside this phase (`.planning/SCALE-AUDIT.md` section 10): device memory is mapped wherever firmware places it (`boot-r9-net-smoke-high-bar-x64`, and the UEFI and 8G legs' own firmware placements); DMA addresses are 64 bits end to end and every frame above 4 GiB is reached (`boot-r9-net-smoke-high-frames-x64`); the kernel reads the IOMMU the firmware reports (`boot-r9-net-smoke-iommu-x64`); the ISO boots by EFI under OVMF (`boot-r9-net-smoke-uefi-x64`). What stays here is the storage device's own BAR and DMA on the target machine.  Progress 2026-12-07 (plan 13-01, STOR-14's row below, landed on `main` the same day): a storage device's own BAR is mapped above 4 GiB and its DMA reaches the frames the allocator places there — `boot-r9-sd-high-frames-x64` writes through a virtio-blk disk whose BAR and DMA pages lie above 4 GiB and finds each byte after the guest is killed.  What stays is the engine's own run on the target machine and its root's boot, decided at the engine's planning.
- [x] **STOR-14**: A block device: virtio-blk disks on both architectures through the modern interface, and `#S` as Harvey's `devsd.c` behaves — `sdctl`, `sdF<n>/{ctl,data}` and the named partitions — with a guest's bytes persisting across a kill. Verified by gates that write through `#S` to raw images, kill QEMU outright and find each disk byte for byte the host's model, again after a second boot that wrote nothing: on x86_64 through `sdtest` (`boot-r9-sd-x64`), in an 8 GiB guest with the disk's BAR and its DMA pages above 4 GiB (`boot-r9-sd-high-frames-x64`), and on aarch64 through Plan 9's own tools typed at rc's prompt (`boot-r9-sd`); the device's and the transport's rules by host tests, red first under mutations (`13-01-RED.log`)
  *Built 2026-12-07 (plan 13-01) on the branch `plan-13-01-virtio-blk`, nine commits, its kernel half one diff for the owner's word (`13-01-DIFF.patch`), each commit verified from a clean worktree; its two x86_64 gates green under KVM and TCG and its aarch64 gate under TCG, each red first (`13-01-RED.log`).  Landed 2026-12-07 at the owner's word ("let's get everything into main and then push"): the branch onto the records before it and `main` fast-forwarded to it, every commit its branch commit's patch by patch-id, the landed tip verified from a clean worktree; ticked.*
  *Progress 2026-12-08 (plan 13-01's deferred fix list): `#S` bound into `/dev` lists with the union (aarch64's storage gate lists `/dev` after its bind), and a refused name under `#S` carries its path and the device's words (`'#S/sdF0/p' devsd: file does not exist`); open — `#S` with no driver published refuses to list, where the donor lists `sdctl` (`13-01-DEFERRED-SUMMARY.md`).*

### Cluster Permission Suites (PT)

- [ ] **PERM-01**: A minimega testbed (12 nodes, VLANs 10, 20, 30) and the persona and `/adm/users` fixtures exist, with fixture defects W8, W9 and W10 settled (PT-C01, PT-C02)
- [ ] **PERM-02**: Suite 1 (discretionary file sharing: asymmetric pair sharing, symmetric team collaboration, group leadership) passes (PT-T01)
- [ ] **PERM-03**: Suite 2 (concurrent read leases with inline `ClientSet` and zero network packets on repeat reads, `Tlease_revoke` flow, anti-splicing and replay on the wire) passes (PT-T02)
- [ ] **PERM-04**: Suite 3 (multi-domain federation: two-key factotum negotiation with distinct transient keys, and unregistered cross-domain attenuation to UID 9999) passes (PT-T03)
- [ ] **PERM-05**: Suite 5 (mail and chat visibility: direct message isolation and dual visibility) passes, once `chat-rs` is defined or this suite is deferred (note N6) (PT-T05)

### Graphics (guide Phase 7)

- [ ] **GFX-01**: A 2D framebuffer and kernel `devdraw` let rio draw natively on q35 without a drawterm client (IG section 8)
- [ ] **GFX-02**: VirtIO-GPU negotiates feature bits 0, 3, 4 (`VIRGL`, `BLOB`, `CONTEXT_INIT`) and selects Venus capset 4 (IG-A01 item 14, AC-G01)
- [ ] **GFX-03**: `#G` exposes `/dev/gpu/clone`, `<id>/ctl`, `cmd`, `blob`, `fence`, with the context id packed into the QID path and every VirtIO packet header built and validated by the kernel (IG-D12, IG-A01 item 15)
- [ ] **GFX-04**: The `draw(3)` bridge binds a window to a host resource (`Image.gpu_res_id`) and composites in host VRAM via host blit when both images have resource ids, falling back to CPU memdraw otherwise (AC-G01)
- [ ] **GFX-05**: A hardware-rendered triangle appears in a rio window on QEMU (IG section 8 gate)

### Self-Hosting Toolchain (guide Phase 8)

- [ ] **SELF-01**: `rustc` runs natively on r9, with its `memmap2` metadata loader falling back to whole-file read buffers so no new kernel mapping call is added (IG-T01)
- [ ] **SELF-02**: `rust-lld` runs natively on r9 and its static ELF output is wrapped into `a.out` by the in-tree conversion tool (IG-T01, IG-D02).  Amended 2026-12-06 (D-21): nothing wraps it — the kernel loads the static ELF64 itself (STD-K06)
- [ ] **SELF-03**: APEX (Harvey-OS/apex, MIT, musl-based, no `mmap`) is vendored at `vendor/apex/` with syscall stubs generated from `sys/src/libc/9syscall/sys.h` (IG-D06)
- [ ] **SELF-04**: Modern C++/LLVM tooling builds via Clang against `vendor/apex/` and runs on r9 (IG-D06, IG-T01)
- [ ] **SELF-05**: Harvey's `6c`/`6a`/`6l` and classic APE run on r9 as carried bootstrap and compatibility binaries and still build native Plan 9 C software; they are not rewritten in Rust, and the two C runtimes are never mixed in one binary (IG-D06; amended 2026-11-25 by the v3.0 compendium section 7)
- [ ] **SELF-06**: r9 compiles its own kernel and userland on r9, and the result boots to rio (IG section 8 gate)

### Harvey Retirement (Final)

- [ ] **RETIRE-01**: Every device in the devtab is safe Rust, confirmed by an inventory scan covering devices beyond the seven in Stage P1 (owner deprecation checklist)
- [ ] **RETIRE-02**: The root image contains no Harvey C binary other than the named bootstrap set (`6c`, `6a`, `6l` and classic APE), confirmed by the fallback manifest and an image scan (owner deprecation checklist, amended 2026-11-25)
- [ ] **RETIRE-03**: With the Harvey tree absent (not merely unused), `rustc` and `rust-lld` run natively, modern C++/LLVM builds via Clang against `vendor/apex/`, and the bootstrap set r9 carries still builds native Plan 9 C software (owner deprecation checklist, amended 2026-11-25)
- [ ] **RETIRE-04**: Every composed gate previously hosted in Harvey's flake (boot-r9-x64 smokes, net smoke, auth, drawterm, rio) runs from the r9 repo without Harvey, and the golden-invariant gate is green (derived; the gates themselves move to r9's flake in Phase 1 under HARN-08, so what remains here is running them with no Harvey tree at all; note N4)
- [ ] **RETIRE-05**: `vendor/harvey/` is removed, the Harvey repository is archived read-only, and the r9 README carries the banner (owner deprecation checklist)


## Retired by the 2026-11-25 rescope

Not built. IDs are kept so that older documents still resolve.

| Requirement | What it was | Why retired |
|-------------|-------------|-------------|
| MEM-01, MEM-02, MEM-03, MEM-04 | `UninitializedFrame` and `ShadowFrame`, Encrypt-then-MAC page sealing, dual-path stores, the `ymm0`-`ymm5` vector path | Software cryptographic memory dropped (v3.0 compendium section 1) |
| MEM-05, MEM-06 | `StrideTracker` crypto prefetch, KeyID frame recycling and `CLFLUSHOPT` scrub | Same |
| MEM-09 | `9P2000.aead` pages placed in frames undecrypted, decrypted at fault | Frames are verified and decrypted on receive (v3.0 compendium section 5) |
| MEM-11 | `q35lowmem` and `q35crypt` profiles; x86_64 lint opt-in | Profiles dropped with sealed paging; the lint opt-in is carried by CORR-05 |
| MEM-12, MEM-13 | In-flight fault de-duplication, cold-fault benchmark | No fault-time decrypt to de-duplicate or measure |
| PROC-01, PROC-02, PROC-03 | `RFCKEY`, `RFROBASE`, `RFRANDMEM` live | Flags removed (CORR-04) |
| PROC-05 | PT Suite 4, crypto sibling isolation | Depends on the removed flags |
| USER-04 | `6c`, `6a`, `6l` as Rust binaries | No Rust rewrite of the C compilers (v3.0 guide rule 4); they stay as bootstrap binaries |

## v2 Requirements

Deferred. Tracked but not in the current roadmap.

### Discovery and Wire Extensions

- **SITE-01**: IPv6 site-local discovery group `[ff05::9:9]!9999` for routed datacenter fabrics (AC-only extension; INGEST-CONFLICTS I2)
- **OBIN-01**: Producers of `EXT_OBINARY` aligned binary structures from `/proc`, `#G`, `/net` and `telescope` (the wire bit itself is parsed in WIRE-02)

### Storage

- **TELE-01**: `telescope`, batch-built immutable full-text indexes over Venti snapshots using Elastic Hashing (IG-M08)


## Out of Scope

| Feature | Reason |
|---------|--------|
| POSIX emulation, `mmap` extensions, any new syscall | The system call list is closed (IG-D03) |
| Kernel loading of a dynamic ELF — a program interpreter, a dynamic section, thread-local storage | The kernel loads a static ELF64 itself since the owner's reversal of 2026-12-06 (IG-D02 amended; `09-CONTEXT.md` D-21, STD-K06); what needs a program interpreter, a dynamic section or a thread pointer is refused by name, and the syscall list stays closed (IG-D03) |
| Physical DRAM bus probing, cold boot, kernel-context code execution | Outside the threat model (AC-T01); SEV-SNP or TDX is the remedy |
| Funnel Hashing on primary paths | Replaced by TPHT; scratchpad only (IG-D09) |
| Mixing APE and APEX in one binary | Dual C runtime isolation (IG-D06) |
| Writing Harvey userland in `#![no_std]` first | Double rewrite that Milestone STD before Track P avoids (IG section 9.1) |
| Copying AC appendix listings verbatim | Non-normative; several contradict the guide (INGEST-CONFLICTS I5) |
| Raspberry Pi hardware | No phase targets it (riscv64 on QEMU is back in scope, Phase 7) |
| Software RAM encryption, `PKEY`/`WRPKRU` page-fault hooks, `rfork` crypto flags | Dropped by the v3.0 documents; hardware MMU isolation only; a deviation needs a recorded owner decision first |
| Rust rewrites of `6c`/`6a`/`6l` and of classic APE | Harvey's C compilers and APE stay as bootstrap and compatibility binaries (v3.0 documents) |
| Editing the Harvey tree | Read-only reference; the Phase 2 flag reservation is r9-only (owner decision 2026-11-22) |


## Traceability

Which phases cover which requirements. Each requirement maps to exactly one phase.

| Requirement | Phase | Status |
|-------------|-------|--------|
| CORR-01 | Phase 5 | Pending |
| CORR-02 | Phase 5 | Pending |
| CORR-03 | Phase 5 | Complete |
| CORR-04 | Phase 5 | Pending |
| CORR-05 | Phase 5 | Complete |
| DEBT-01 | Phase 5 | Pending |
| DEBT-02 | Phase 5 | Pending |
| DEBT-03 | Phase 5 | Pending |
| DEBT-04 | Phase 5 | Complete |
| DEBT-05 | Phase 5 | Pending |
| SMP-01 | Phase 5 | Pending |
| SMP-02 | Phase 5 | Pending |
| SMP-03 | Phase 5 | Pending |
| SMP-04 | Phase 5 | Pending |
| SMP-07 | Phase 5 | Pending |
| SMP-08 | Phase 5 | Pending |
| SMP-09 | Phase 5 | Pending |
| SMP-11 | Phase 5 | Pending |
| SMP-12 | Phase 5 | Pending |
| SMP-13 | Phase 5 | Pending |
| MEM-07 | Phase 5 | Pending |
| MEM-08 | Phase 5 | Pending |
| MEM-10 | Phase 5 | Pending |
| MEM-14 | Phase 5 | Pending |
| MEM-15 | Phase 5 | Pending |
| MEM-16 | Phase 5 | Pending |
| MEM-17 | Phase 5 | Pending |
| MEM-18 | Phase 5 | Pending |
| DIST-01 | Phase 6 | Pending |
| DIST-02 | Phase 6 | Pending |
| DIST-03 | Phase 6 | Pending |
| DIST-04 | Phase 6 | Pending |
| DIST-05 | Phase 6 | Pending |
| DIST-06 | Phase 6 | Pending |
| DIST-07 | Phase 6 | Pending |
| DIST-08 | Phase 6 | Pending |
| DIST-09 | Phase 6 | Pending |
| DIST-10 | Phase 6 | Pending |
| DIST-11 | Phase 6 | Pending |
| DIST-12 | Phase 6 | Pending |
| DIST-13 | Phase 6 | Pending (added 2026-12-10: Dec 2026 RFC multi-lane wire, Header MAC, 36B `StatelessCap`, `AFID_REKEY`/`FID_CURRENT`) |
| DIST-14 | Phase 6 | Pending (added 2026-12-10: `Noise_IKpsk2`, Ed25519 `MeshCert`, Roaring CRLs, `domctl`; owner 2026-12-06 `noise_ik` plan after 06-01) |
| DIST-15 | Phase 6 | Pending (added 2026-12-10: `exportfs`, TCP/mesh `devmnt`, unprivileged two-VM `virtio-net` gate) |
| DIST-16 | Phase 6 | Pending (added 2026-12-10: `BulkPage` sealed-frame demand pager; owner 2026-12-06 — last, after live sessions exist) |
| PROC-04 | Phase 7 | Pending |
| RV-01 | Phase 7 | Pending |
| RV-02 | Phase 7 | Pending |
| SMP-05 | Phase 8 | Pending |
| SMP-06 | Phase 8 | Pending |
| SMP-10 | Phase 8 | Pending |
| SMP-14 | Phase 8 | Deferred by the owner 2026-12-04, its point defined — lands with this phase, no later than SMP-10's soak, the cost measured first; until then the three numbers stand at 0 |
| STD-01 | Phase 9 | Done 2026-12-10 (`09-01`, `09-18`, `09-13`, `09-14`, `09-15`: native ELF64 `libstd_r9` binaries on both x86_64 and aarch64) |
| STD-02 | Phase 9 | Done 2026-12-10 (`09-07`, `09-19`, `09-13`, `09-14`, `09-15`: `std::fs`, `std::os::fd`, `std::os::r9`, `r9-9p`, `fstest` 32, `srvtest` 28, `stdsuite` on x86_64 and aarch64) |
| STD-03 | Phase 9 | Done 2026-12-10 (`09-12` + stress fixes, `09-13`, `09-14`, `09-15`: `TcpStream`/`TcpListener`/`UdpSocket` v4+v6, `nettest` 15, `stdsuite` on x86_64 and aarch64) |
| STD-04 | Phase 9 | Done 2026-12-10 (`09-08`, `09-09`, `09-16`, `09-13`, `09-14`, `09-15`: `std::thread`, `std::sync`, `RFSTACK`, `waitstop`, `thrtest` 25, `synctest` 12, `stdsuite` on x86_64 and aarch64) |
| STD-05 | Phase 9 | Done 2026-12-10 (`09-11`, `09-19`, `09-13`, `09-14`, `09-15`: `std::process`, `std::env`, `io::pipe`, `std::os::r9::{fork,wait}`, `proctest` 16, `srvtest`, `stdsuite` on x86_64 and aarch64) |
| STD-06 | Phase 9 | Done 2026-12-10 (`09-10`, `09-17`, `09-13`, `09-14`, `09-15`: `Instant`, `SystemTime`, `#c/bintime` writes, `>= 2 MiB` `segattach` arena, `timetest` 11, `alloctest` 12, `stdsuite` on x86_64 and aarch64) |
| STD-07 | Phase 9 | Done 2026-12-10 (`09-13` x86_64, `09-14` aarch64, `09-15`: `stdsuite` 137/0/15 + 28 upstream binaries 29/29 held on both x86_64 KVM/TCG and aarch64 HVF/TCG; `09-OWNER-STOP.md`) |
| STD-K01 | Phase 9 | Done 2026-11-30 (plans 09-02, 09-03) |
| STD-K02 | Phase 9 | Done 2026-11-30 (plan 09-04) |
| STD-K03 | Phase 9 | Done 2026-11-30 (plans 09-05, 09-05b; aarch64 userland leg proven in 09-14) |
| STD-K04 | Phase 9 | Done 2026-12-01 (plan 09-06; the v6 leg in both net gates; the ether venue for v6 stays Phase 6's) |
| STD-K05 | Phase 9 | Done 2026-11-29 (plan 09-01; ticked 2026-12-01) |
| STD-K06 | Phase 9 | Done 2026-12-07 (plan 09-18; landed and ticked the same day at the owner's word) |
| MEM-19 | Phase 17 | Done 2026-12-02 (plan 17-01, `17-01-SUMMARY.md`: `b660255`, `25f97d7`, `67b4107`) |
| MEM-20 | Phase 17 | Done 2026-12-02 (plan 17-02, `17-02-SUMMARY.md`: `6150849`) |
| MEM-21 | Phase 17 | Done 2026-12-02 (plan 17-02, `17-02-SUMMARY.md`: `c23947b`, `4056a92`, `1d485fc`, `4b715f4`, `fe37b0a`, `e9c9f94`, `51fae46`, `cd86953`) |
| MEM-22 | Phase 17 | Done 2026-12-02 (plan 17-02, `17-02-SUMMARY.md`: `1d485fc`, `f5bab97`, `fe37b0a`) |
| MEM-23 | Phase 17 | Done 2026-12-02 (plan 17-02, `17-02-SUMMARY.md`: `b83bba3`, `4b715f4`, `fe37b0a`, `dcd8600`) |
| MEM-24 | Phase 17 | Done 2026-12-03 (plan 17-03, `17-03-SUMMARY.md`: `44e11be`, `c454bb4`, `dfc35f8`, `4d85b74`, `fbd593a`, `db5d708`, `f38848a`; one clause amended by the plan and confirmed by the owner; pushed with its records at `8383fc6`) |
| KDEV-01 | Phase 10 | Pending |
| KDEV-02 | Phase 10 | Pending |
| KDEV-03 | Phase 10 | Pending |
| KDEV-04 | Phase 10 | Pending |
| KDEV-05 | Phase 10 | Pending |
| CLI-01 | Phase 11 | Pending |
| CLI-02 | Phase 11 | Pending |
| CLI-03 | Phase 11 | Pending |
| CLI-04 | Phase 11 | Pending |
| CLI-05 | Phase 11 | Pending |
| CLI-06 | Phase 11 | Pending |
| CLI-07 | Phase 11 | Pending |
| USER-01 | Phase 12 | Pending |
| USER-02 | Phase 12 | Pending |
| USER-03 | Phase 12 | Pending |
| USER-05 | Phase 12 (pulled forward to Phase 6, D-03) | In progress (x86_64 landed on `main` and pushed 2026-12-08 by plan 06-01, `28197eb`..`afdfa67`; unticked until `aarch64` by the owner's word — its Rust factotum and the tick are plan 09-14's, the owner's decision of 2026-12-08) |
| USER-06 | Phase 12 | Pending |
| STOR-01 | Phase 13 | Pending |
| STOR-02 | Phase 13 | Pending |
| STOR-03 | Phase 13 | Pending |
| STOR-04 | Phase 13 | Pending |
| STOR-05 | Phase 13 | Pending |
| STOR-06 | Phase 13 | Pending |
| STOR-07 | Phase 13 | Pending |
| STOR-08 | Phase 13 | Pending |
| STOR-09 | Phase 13 | Pending |
| STOR-10 | Phase 13 | Pending |
| STOR-11 | Phase 13 | Pending |
| STOR-12 | Phase 13 | Pending |
| STOR-13 | Phase 13 | Pending |
| STOR-14 | Phase 13 | Done 2026-12-07 (plan 13-01; landed and ticked the same day at the owner's word; its union-listing and error-words findings fixed 2026-12-08 by the deferred fix list) |
| SCALE-03 | Phase 13 | Pending |
| PERM-01 | Phase 13 | Pending |
| PERM-02 | Phase 13 | Pending |
| PERM-03 | Phase 13 | Pending |
| PERM-04 | Phase 13 | Pending |
| PERM-05 | Phase 13 | Pending |
| GFX-01 | Phase 14 | Pending |
| GFX-02 | Phase 14 | Pending |
| GFX-03 | Phase 14 | Pending |
| GFX-04 | Phase 14 | Pending |
| GFX-05 | Phase 14 | Pending |
| SELF-01 | Phase 15 | Pending |
| SELF-02 | Phase 15 | Pending; amended 2026-12-06 — no conversion tool, the kernel loads ELF64 itself (STD-K06) |
| SELF-03 | Phase 15 | Pending |
| SELF-04 | Phase 15 | Pending |
| SELF-05 | Phase 15 | Pending |
| SELF-06 | Phase 15 | Pending |
| RETIRE-01 | Phase 16 | Pending |
| RETIRE-02 | Phase 16 | Pending |
| RETIRE-03 | Phase 16 | Pending |
| RETIRE-04 | Phase 16 | Pending |
| RETIRE-05 | Phase 16 | Pending |
