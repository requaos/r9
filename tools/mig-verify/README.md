# `tools/mig-verify` — Phase M.8 host integration & verification suite

The Tier-0, in-process proof for ADR-008 Rev 2 live migration.  It unites the
landed migration crates — `port::migration_wire`, `port::proc_mig`,
`port::reclaim_batch`, `port::devgpu`, `port::devvm`, `ds::clientset`,
`r9-venus`, `migd`, `migctl`, `r9sl`, `r9-infer`, `venti` and `fossil` — in a
deterministic two-node cluster and exercises the same seams the QEMU and
`minimega` tiers drive.

This is a **standalone workspace** (`[workspace]` in `Cargo.toml`).  It is not
a member of the kernel workspace, every module is `#![forbid(unsafe_code)]`,
and no file outside `tools/mig-verify/` is touched.

---

## 1. Run it

Inside the repository's development shell:

```sh
nix develop -c cargo test  --manifest-path tools/mig-verify/Cargo.toml
nix develop -c cargo test  --manifest-path tools/mig-verify/Cargo.toml   # 2x GREEN contract
nix develop -c cargo clippy --manifest-path tools/mig-verify/Cargo.toml --all-targets
```

The suites are independent and deterministic; they use no wall clock, no
sleep, no shared temporary state and no network.  Two consecutive runs produce
the same counters byte for byte.

| Suite | Tests | Covers |
|---|---|---|
| `tests/m8_proc_live_swap.rs` | 3 | multi-threaded `RFMEM` process, 3 pre-copy rounds, pooled `Treclaim(LIVE_SWAP)` |
| `tests/m8_gpu_infer_mig.rs` | 1 | `#G` Venus freeze/`state.bin`/`R9VENUS1` replay, `r9-infer` Venti weight skip, bit-identical logits |
| `tests/m8_vm_r9sl_mig.rs` | 2 | `#V` `r9SL` microVM dirty pre-copy, `R9VMSNP1`, VirtIO queue continuity, resumed I/O |
| `tests/m8_security_and_rollback.rs` | 6 | `factotum` refusal, CRL rollback, `Trekey` drain, `migctl drain` |
| library unit tests | 7 | wire round-trips, canonical `R9PSNAP\0`/`R9LOGIN\0` identity and legacy rejection, CAS dedup, zero-counter gate, cluster binding |

---

## 2. The unified cluster harness (`src/cluster.rs`)

```text
                    ┌─────────────────────────────┐
   NodeId_A  ──────►│ cpu01 (larry/curly/moe)     │
   0xA1…            │  migd source · #G · #V      │
                    └──────────┬──────────────────┘
                               │ 9P2000.aead / Control lane
                    ┌──────────▼──────────────────┐
                    │ fossil01                    │
                    │  MemoryReclaimStore         │
                    │  LeaseTable + fossil Fs     │
                    └──────────┬──────────────────┘
                               │ Treclaim(LIVE_SWAP)
                    ┌──────────▼──────────────────┐
                    │ cpu02 (curly/moe/bob)       │
   NodeId_B  ◄──────│  migd target · #G · #V      │
   0xB2…            └─────────────────────────────┘
                               │ immutable blocks by 32-byte BLAKE3 score
                    ┌──────────▼──────────────────┐
                    │ venti01 (Venti CAS)         │
                    └─────────────────────────────┘
```

* `Cluster::new()` binds `cpu01`/`cpu02`, `NODE_ID_A`/`NODE_ID_B`, the shared
  reader/destination client ids (`SRC_CLIENT_ID`, `DST_CLIENT_ID`), the
  principal (`larry`, uid 1001) and the two certificate serials.
* `Fossil01` is the authoritative live-swap server: `MemoryReclaimStore` is
  the FID/lease slab the M.4 engine validates and commits against, `LeaseTable`
  is the ordinary 9P lease table, and the embedded fossil `Fs` holds the files
  the migrating reader pinned.
* `Venti01` is a real `VentiStore` over a `MemDevice`, so weight scores are
  `venti::score::score_of` BLAKE3 and reads verify the tag.
* `WireCounters` records exactly what would cross the wire:
  `ram_bytes_sent`, `ram_pages_sent`, `metadata_bytes_sent`,
  `venti_skipped_bytes`/`_pages`, `tlease_revoke_frames`,
  `lease_generation_before/after/delta`, `rollback_scrubs`,
  `reclaim_attempts/commits/aborts`, `reclaim_entries_committed`,
  `handoff_proofs_verified`, `venti_reopen_rpcs` and
  `fid_mutations_on_abort`.  `Cluster::metrics()` and `counter_table()` render
  the runbook view.

`Cluster::migrate()` splices the real `port::reclaim_batch` engine into
`migd`'s Phase 4.  The batch is encoded with the canonical 96-byte
`TreclaimBatchHdr` and 24-byte `ReclaimSwapEntry`, verified against the
`handoff_proof` key and the shared CRL, and committed with the exact
`lease_generation` preserved.

---

## 3. Tier-0 → Tier-1 → Tier-2 mapping

Tier 1 is `cargo xtask test-mig` driving 2–4 QEMU guests over socket-bus
`virtio-net` and `/dev/virtio-ports/cc` (`r9-cc` NDJSON), per
`docs/r9-m8-cluster-verification-plan.md` §3.  Tier 2 is the 12-node
`minimega` mesh (`gates/minimega/cluster_topology.mm`) with `capture vm`
PCAPs verified by `cargo xtask pcap-verify`.

| Tier-0 test / assertion | Tier-1 QEMU suite | Tier-2 scenario | Observable gate |
|---|---|---|---|
| `m8_proc_live_swap::multi_threaded_process_migrates_with_pooled_revoke_free_live_swap` — 3 pre-copy rounds, frozen final delta, 2-entry pooled `Treclaim` | `cargo xtask test-mig --arch x86_64 --suite proc --repeat 2` and `--suite swap` | **M8-C1** (`cpu01` larry → `cpu02` curly; observer `cpu03` moe) | `Tlease_revoke (134) == 0` on `cpu03_vlan20.pcap`; RAM pages copied; `mig-probe` BLAKE3 matches |
| same test — overwrite coalescing (`overwritten_pages = 32`, `decrypts = 0`) | `--suite swap` | **M8-C4** (`cpu01` → `cpu02`, `REKEY_AFTER_PACKETS = 32`) | superseded `SealedPageTicket`s scrubbed, not decrypted; no page loss |
| same test — immutable text sends 0 RAM bytes; `venti01` holds the score | `--suite swap` | **M8-C1** + `venti01_vlan20.pcap` | 0 Venti `StatelessCap` reopen RPCs; 0 `Topen`/handle-reopen frames |
| same test — 0 revokes, `lease_generation_delta = 0`, sibling cohort deduped | `--suite swap` | **M8-C1** | `xtask pcap-verify` on `cpu03` and `venti01`; cohort `ClientSet` remains one interest |
| `m8_gpu_infer_mig::venus_state_replay_and_venti_weight_skip_produce_identical_logits` — `devgpu` freeze, `state.bin`, `R9VENUS1`, 18 weight blobs skipped, 20 remaps, bit-identical logits/tokens | `--suite gpu` | **M8-C5** (`r9-infer` stage 1, `cpu01` → `cpu02`) | VentIO-GPU `state.bin` replay; `fence_counter` monotonic; `GRES_FLAG_VENTI_SCORE` blobs absent from the wire; token ids match the unmigrated reference |
| same test — `rio` `ExternalVenusSurface` binding survives (4242) | `--suite gpu` | **M8-C6** (`term01` rio round-trip, adjacent) | surface re-binds on the destination; damage streams resume |
| `m8_vm_r9sl_mig::r9sl_microvm_precopy_preserves_ram_registers_and_queue_indices` — `#V` `R9DIRTY1` `VmGuestPhys` rounds, `R9VMSNP1`, queue indices, resumed console/blk I/O | `cargo xtask test-mig --arch x86_64 --suite vm --repeat 2` (and `--arch aarch64`) | **M8-C7** (`user/r9sl` Linux guest, `cpu01` → `cpu02`, `term01`) | pause ≤ 25 ms; one copy per 4 KiB GPA; `CLOCK_MONOTONIC` never jumps back; `/mnt/r9` v9fs zero errors; `RFNOLEGACY` still `Eperm` |
| `m8_security_and_rollback::factotum_is_refused_at_preflight_and_by_proc_mig` | `--suite proc` preflight | **M8-C2** (eve `groups=0x0000`) and **M8-C8** (local factotum) | `migctl move` returns `Eperm`; source keeps running; `migctl drain` skips the PID |
| `...::revoked_destination_cert_aborts_scrubs_and_thaws_the_source` | `--suite swap` | **M8-C3** (`da01` dan revokes `cert_serial` mid-cutover) | `RECLAIM_STATUS_ABORTED_CRL`; 0 FID mutations; 100 % `AeadStageTable` scrub; source thawed |
| `...::trekey_drains_the_retiring_generation_before_key_retirement` | `--suite proc` / `--suite swap` | **M8-C4** | generation-`g` tickets drained before key retirement; BLAKE3 memory digest matches |
| `...::migctl_drain_evacuates_eligible_workloads_and_skips_factotum` | `--suite proc` | **M8-C8** (`cpu02` → `cpu03`) | only matching-arch healthy peers selected; factotum and foreign-arch PIDs skipped; drained BLAKE3 verified |

Exact Tier-1 commands for the symmetric gates:

```sh
for arch in x86_64 aarch64; do
  for suite in proc swap gpu vm; do
    cargo xtask test-mig --arch "$arch" --suite "$suite" --repeat 2
  done
done
```

Exact Tier-2 commands once the topology is live:

```sh
REPEAT=2 scripts/run_cluster_tests.sh
cargo xtask pcap-verify --pcap /tmp/minimega/r9_mig_pcaps/cpu03_vlan20.pcap
cargo xtask pcap-verify --pcap /tmp/minimega/r9_mig_pcaps/venti01_vlan20.pcap
```

### Current gating dependencies

The Tier-1/Tier-2 rows above are the commands that will replace this Tier-0
suite, not results claimed by it.  They become runnable when:

1. **Phase 06-14 (`ds/src/aead_pager.rs`) closes** — the zero-copy
   `AeadStageTable` and lazy `#PF` staging path the QEMU target mounts.  This
   harness pins the same contract in `migd::pager_stage::MockAeadPager`:
   overwrite coalescing without decryption, retiring-generation drains, and
   abort scrubs.
2. **Phase M.1 PCI wiring closes** — `port/src/devvirtioport.rs` and
   `/dev/virtio-ports/cc` on both `q35` and `virt`, which is how the QEMU
   guests receive `migctl` commands and return `/srv/mig_metrics.kv`.

Until both close, this suite is the authoritative gate for the M.8 matrix and
the Tier-1/2 entries above are the acceptance criteria for the hand-off.

---

## 4. What each suite proves

### 4.1 `m8_proc_live_swap.rs`

* `ProcMigrationSource` builds every `R9DIRTY1` and `R9PSNAP\0` streams (plus the mandatory `R9LOGIN\0` identity
  block) through `port::proc_mig::encode_proc_dirty` / `encode_proc_snap`, then
  hands the decoded records to `migd`.  The wire bytes are real, not an in-memory
  shortcut.
* Three pre-copy rounds (`max_rounds = 3`, `page_threshold = 0`) re-dirty 16
  hot heap pages.  The target reports `overwritten_pages = 32`, `decrypts = 0`
  and `scrubs = 32`: superseded ciphertext is dropped, never decrypted.
* The immutable text segment is elided before the device reports a dirty page
  (`venti_skipped_bytes = 16 KiB`), and `venti01` returns the exact bytes for
  the segment's score.
* The 2-entry `Treclaim(LIVE_SWAP)` commits with `Tlease_revoke (134) == 0`,
  `lease_generation_delta == 0`, and the sibling tenant already pooled on
  `cpu02` collapsed into one `ClientSet` interest.
* Every mutable page, every FD record and every thread register/stack image is
  compared byte for byte against the source.

### 4.2 `m8_gpu_infer_mig.rs`

* A two-layer Llama GGUF is ingested into `venti01`; 18 layer tensors become
  page-aligned `#G` blobs tagged with their BLAKE3 scores.  The GGUF file
  itself is stored as one CAS block and re-read on the destination.
* The source context freezes cleanly (no submissions, allocations or frees
  while frozen), `state.bin` lists 20 resources, and the `R9VENUS1` shadow log
  holds 3 creation records plus 20 bindings.
* The destination allocates behind two pre-existing blobs so every
  `GpuResRemapTable` entry is a real translation.  All 20 IDs remap, the
  fence watermark is seeded monotonically, and replay rehydrates 18 weights
  from `venti01` with `weight_bytes_skipped == weight_bytes` and zero weight
  payload in the ring.
* The recovered model produces bit-identical logits and greedy tokens to the
  source pipeline, both running through `VenusBackend` command buffers.

### 4.3 `m8_vm_r9sl_mig.rs`

* `MicroVmNode` keeps three views of one guest in lockstep: the `#V`
  `VmDevice<MockHypervisor>` (canonical `R9DIRTY1`/`R9VMSNP1`), the r9SL
  `MockVmBackend` and the `MmioBus` with `virtio-console` + `virtio-blk`.
* Two `#V` dirty rounds run with live console and block traffic between them;
  the frozen final harvest is empty, the `R9VMSNP1` snapshot carries both vCPU
  records, and `R9slMigrator` restores RAM, registers, guest clock and all
  three queue indices.
* The destination resumes: console TX reaches the host backend and a block
  write/read round-trips.  A source frozen after cutover and a destination
  with a different RAM window are both asserted.

### 4.4 `m8_security_and_rollback.rs`

* `factotum` (`PROC_SEC_PRIVATE | PROC_SEC_NOSWAP`) fails at `migd` preflight,
  at both `port::proc_mig` encoders, at the `R9DIRTY1`/`R9PSNAP\0` header and `R9LOGIN\0` identity
  validators (rejecting legacy `R9PSNAP1` and old login blocks) and in
  `migctl::discovery` before any plan is built.
* A revoked destination serial returns `RECLAIM_STATUS_ABORTED_CRL` before any
  store mutation: FID owners and cohorts are unchanged, every staged frame is
  scrubbed, `FreezeRollbackGuard` thaws the source and its RAM is untouched.
* A rekey after every packet drains the retiring generation before its key is
  retired (`decrypts == rekey_drained_pages`) and all 40 mutable pages arrive
  intact.
* `migctl::discovery::plan_drain` selects only a healthy, matching-arch,
  non-revoked peer, skips factotum and foreign-arch processes, and the planned
  PIDs migrate through `migd` while the skipped ones are never requested.

---

## 5. Counter glossary

| Counter | Meaning | Required |
|---|---|---|
| `ram_pages_sent` / `ram_bytes_sent` | 4 KiB pages staged to the target | scenario dependent |
| `venti_skipped_bytes` | immutable bytes never put on the wire | > 0 for text/weights |
| `tlease_revoke_frames` | `Opcode::Tlease_revoke (134)` frames | **0** |
| `lease_generation_delta` | movement of the authoritative lease generation | **0** |
| `venti_reopen_rpcs` | Venti `StatelessCap` handle reopens | **0** |
| `rollback_scrubs` | staged frames zeroized on abort | = staged pages |
| `fid_mutations_on_abort` | FID records touched by an aborted batch | **0** |
| `reclaim_commits` / `reclaim_aborts` | `Treclaim(LIVE_SWAP)` outcomes | one per cutover |

`WireCounters::zero_forbidden()` is the single gate for the four zero
requirements; every successful suite asserts it.
