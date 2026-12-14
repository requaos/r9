# Plan 06-14 — `BulkPage` Sealed-Frame Demand Pager (`DIST-16`)

**Status (2026-12-13).  Implementation complete; `DIST-16` ticked.  §15.C
pins 6–8 are RED → GREEN.  The pin 8 follow-up — the mounted binary's own
bytes arriving as staged `BulkPage` DMA frames and its text faulting lazily
through the pager — is landed on `phase-06/bulkpage-remote-exec` and 100%
closed (see §15.C pin 8 below and the 06-15 follow-up section).**

Implementation commit: `0601a74a` (`feat(pager): land the BulkPage
sealed-frame demand pager (DIST-16)`), followed by the records commit.
Pin 8 follow-up: `phase-06/bulkpage-remote-exec` (06-15 commits, below).

RED evidence: `06-14-RED.log` — `port/tests/aead_pager_test.rs` does not
build before `ds::aead_pager` exists and the retiring-generation drain seam
is absent (`E0432 unresolved import ds::aead_pager`, `E0425 drive_exchange`
in the first cut of the pin).

## Landed

### `ds/src/aead_pager.rs` (`#![forbid(unsafe_code)]`)

- `SealedPageTicket` with the RFC §9 counter (`1 + 64 * pkt_page_idx`),
  `SealedFrameMaterializer`, `PagerFaultError`, `FaultResolution`.
- `AeadBackingTable<const PAGES>` over `AtomicPageSlot`s: the ticket travels
  as three `AtomicU64` words (`spin_cell::TicketCell`), never a transmute.
  `stage_verified_ciphertext` claims any non-`DECRYPTING` slot and publishes
  `SEALED`; `resolve_page_fault` CASes `SEALED -> DECRYPTING` so exactly one
  CPU runs ChaCha20, then publishes `RESIDENT`/`resident_pfn`.
- `materialize_retiring_generation` quiesces in-flight faults (`draining` +
  `in_flight`), materializes every still-sealed `(mount_id, generation)` slot
  in place, and only then lets the transport scrub the generation's keys.
- `abort_and_drain_all` releases every staged or resident frame for scrub and
  free, plus `sealed_count`, `resident_pfn`, `sealed_ticket`, and the drain
  introspection helpers.
- Zero new unsafe in `ds/`: the two owner-approved modules (`tpht`,
  `setops_simd`) are still the only ones.

### `port/src/pager_bridge.rs` (`#![forbid(unsafe_code)]`)

- `ArchFaultCommit` (`read_cipher_frame`, `write_cipher_frame`,
  `commit_dual_path_and_scrub`) is the arch seam; `IngressFrameSink` is the
  DMA-placement seam (a driver that already DMA'd the page implements it as
  a no-op).
- `stage_verified_bulk` runs after both MACs verified, validates
  `PAGE_ALIGNED`/`Rread`/`Rstream`, decrypts only the parameter block at
  counter 0, and stages each 4 KiB ciphertext page with its ticket.  Nothing
  on RX decrypts the page.
- `SessionPageMaterializer` decrypts one page under a key snapshot at
  `1 + 64i`, calls the arch commit routine, and zeroes its stack page.
- `BulkPageSegment`/`BulkPagePager`, a process/VA registry
  (`register_segment`, `unregister_process`, `pager_for`),
  `SealedSegmentPager` (base vpage + VA range, key snapshot, `resolve`,
  `drain_generation`, `install_keys`), and
  `drain_mount_generation`/`install_mount_generation`.
- `pager_bridge::selftest` — the in-guest proof: derive generation-0 keys,
  seal two pages, stage both, fault one, then retire-drain the other on real
  kernel frames through the arch routine.

### Transport + `devmnt`

- `Session::rekey_step_with_drain` / `RetiringDrain`: `handle_marker` hands
  the retiring generation and its live RX lane keys to the drain **before**
  zeroizing them, then stores the zeroized slot as `recv_superseded`.
- `devmnt::on_peer_rekey_marker` binds that seam to
  `pager_bridge::drain_mount_generation`; `aead_loop`'s client pump and
  `exportfs`'s server re-key arm both call it.
- `Session::decrypt_lane_prefix` decrypts a page-aligned body's parameter
  block at counter 0 without touching the 4 KiB data pages.

### `{x86_64,aarch64}/src/aead_fault.rs` + `fault.rs`

- aarch64: `commit_page` inside `fpu::with_simd`: `stp` for the faulting
  64-byte line, `stnp` for the other 63, `dmb ish`, `eor v0..v5`; the text
  page sequence `DC CVAU -> DSB ISH -> IC IVAU -> DSB ISH -> ISB` in
  `sync_icache_user`.
- x86_64: CPUID-gated AVX2 (`vmovdqu`/`vmovntdq` + `sfence` + `vpxor
  ymm0..5`) with the SSE2 fallback (`movdqu`/`movntdq` + `sfence` + `pxor
  xmm0..5`) for `qemu64` TCG and a scalar reference path.  The inline-asm
  form replaced the intrinsics after rustc-LLVM's "Do not know how to split
  this operator's operand" on the `#[target_feature]` shape.
- Both `fault.rs` handlers consult `pager_bridge::pager_for(pid, va)` before
  the image/zero/attached paths; a hit allocates the frame, resolves the
  page, installs the leaf (`Text` RO+exec, otherwise RW+NX) and records the
  mapping (aarch64 also runs the icache maintenance for text).
- Every `dev_exec` boot runs `pager_bridge::selftest` on three real frames
  (two ciphertext, one plaintext) and prints
  `mesh: bulkpage pager selftest ok faults=1 drained=1`; the two-VM gates
  assert that line on both guests.

### `migd` on the live `ds::aead_pager`

- `DsAeadPager` implements `SealedPageStager` over
  `ds::aead_pager::AeadBackingTable<4096>`, with a shared `RefCell` frame
  pool (the `SealedFrameMaterializer` contract is `&self`), sealing on
  `stage_page`, in-place decrypt on fault/drain, and the abort sweep.
- `MockAeadPager` stays for the fast tests.  New parity tests run the same
  script against both stagers and compare fault plaintexts, drain count,
  abort length and every counter (`staged`, `overwritten`, `decrypts`,
  `scrubs`, `sealed_bytes`), plus a retired-generation refusal leg.

### Gates / registry / records

- `xtask/src/test9p.rs::PORT_TESTS` gains `"aead_pager_test"` (17 default
  legs / 34 with the scalar twin; the test9p spec assertions were updated
  from 16/32 to 17/34).
- `gates/mesh/two-vm-virtionet.expect` and
  `gates/mesh/two-vm-l2-{a,b}.expect` assert the in-guest pager self-test
  before the mount/exec stages.
- `UNSAFE-AUDIT.md` has the plan delta (aarch64 +13 blocks/+2 unsafe fns,
  x86_64 +11/+2; zero new unsafe in `ds/`/`port/`).  `HowItWorks.md` has the
  pager section.  `REQUIREMENTS.md`/`ROADMAP.md` tick `DIST-16` and plan
  06-14; `STATE.md` stops at Owner Stop 4.
- `06-WAVE-4-PORT-DIFF.patch` is the cumulative `port/src` diff against
  `main` (833 lines; 6 files).

## Verification (twice consecutively, `nix develop`)

Both passes are byte-identical in outcome.  Pass 2 counts:

| Leg | Result |
|---|---|
| `cargo xtask check` | PASS |
| `cargo xtask clippy` | PASS |
| `cargo xtask test` | 3,032 passed / 0 failed / 6 ignored (148 result lines, incl. the 9P legs) |
| `cargo xtask test-9p` | 426 passed / 0 failed (34 legs: 17 files × default + scalar backend) |
| `cargo xtask test-user` | 643 passed / 0 failed (21 legs) |
| `cargo test --manifest-path sys/src/libstd_r9/examples/migd/Cargo.toml` | 19 passed / 0 failed (lib 9 incl. the 2 parity tests, migration 5, vfs 5) |
| `cargo xtask build --arch aarch64 --config virtshell` | PASS |
| `cargo xtask build --arch x86-64 --config q35cpu` | PASS |
| `nix run .#boot-r9-mesh-two-vm-stream-a64` | PASS (both guests print the pager self-test) |
| `nix run .#boot-r9-mesh-two-vm-stream-rekey-a64` | PASS (server re-key generation, 16-page drain path) |
| `nix run .#boot-r9-mesh-discovery-a64` | PASS |
| `nix run .#boot-r9-smoke` | PASS (all stages) |

Note for reproduction in a worktree: QEMU's Unix-socket `sun_path` limit is
104 bytes; the rekey/discovery gate-out paths under
`.worktrees/phase-06-aead-pager/target/gates/...` exceed it.  The gate runs
above used `R9_GATE_OUT=/tmp/r9rk*`/`/tmp/r9disc*` for those two legs.  The
in-tree default path is short enough on `main` and unchanged.

## §15.C pins 6–8

- **Pin 6** — `aead_pager_smp_rfstack_contended_fault_decrypts_once`: 8 host
  threads share one `SealedPageTicket`; exactly one materialization runs,
  every contender resolves to the one frame, and a resident fault never
  re-decrypts.  The in-guest analogue is `pager_bridge::selftest`.
- **Pin 7** — `aead_pager_rekey_marker_drains_retiring_generation_frames`:
  16 server→client `BulkPage` pages staged under generation 0, the threshold
  is crossed at 8 packets, the in-band marker retires generation 0, and all
  16 pages are materialized under the retiring keys and compared
  byte-for-byte before `recv_superseded` reports `Zeroized` and the session
  reads generation 1.  (The peer's marker on the client's receive direction
  is the RFC's mirrored `Rrekey`; the literal `Trekey(MARKER)` arm uses the
  same `handle_marker`/drain seam on the server side.)
- **Pin 8** — `aead_exportfs_two_vm_virtionet_mount_and_exec`: the slirp
  gate (`two-vm-virtionet.expect`) and the certified stream/rekey/discovery
  gates mount `/n/remote` (or `/mnt`) and execute the remote ELF64 on
  aarch64; the x86_64 kernel builds.  **100% CLOSED (2026-12-13):** the
  mounted binary's own `Exec`/`Rodata` pages now arrive as staged
  `MeshLane::BulkPage` `Rread` frames, are decrypted lazily on the first
  fault through `pager_bridge` + `aead_fault`, and drain under an in-band
  marker before the retiring keys are scrubbed.  The gate asserts
  `mesh: bulkpage exec staged mount=0 pages=45` and
  `mesh: bulkpage fault pid=… va=…` on Node B before `hello from std`.  See
  the 06-15 follow-up below.

## 06-15 follow-up — remote `exec` text over staged `BulkPage` frames

Landed on branch `phase-06/bulkpage-remote-exec` (worktree
`.worktrees/phase-06-bulkpage-remote-exec`).

Commits: `2a10d108` (server `Rread` lane), `fd8a1c55` (client staging,
pager plumbing and the host pin), `fb59e655` (arch exec registration and
faults), `28794da3` (gate markers), followed by this records commit.

### Server `Rread` on the bulk lane (`port/src/exportfs.rs`)

A `Tread` whose offset is 4 KiB-aligned and whose count is at least 4096
(only an exec page request, since `devmnt`'s ordinary per-RPC cap is 4072)
is answered with an `Rread` on `MeshLane::BulkPage`: the 4-byte count is
encrypted at ChaCha20 counter 0 and each 4 KiB page at `1 + 64 * pkt_page_idx`.
Small/unaligned and volatile reads stay on Metadata/Control unchanged.

### Client staging (`port/src/{devmnt.rs,aead_loop.rs,pager_bridge.rs}`)

- `devmnt::read_sealed_pages(chan, file_off, page_count, pager)` sends one
  page-aligned `Tread` per page and registers a pending read with the sealed
  adapter by tag; the adapter opens the reply with `decrypt_inline = false`
  and calls `BulkPagePager::stage_bulk`, which allocates one frame per page
  and stages the verified ciphertext.  Nothing decrypts a page on RX.
- `read_all_except` / `pread` (quiet variants for exec) build the plaintext
  file around the sealed page holes, so the retained byte source has no
  plaintext copy of the staged pages.
- Ordinary `devmnt::read` is untouched: its 4072-byte cap never produces a
  bulk-lane request, so `cat`, `ls`, `dd` and non-aligned reads stay on the
  Metadata path byte-for-byte.
- `SealedSegmentPager` gained the in-place materializer, frame reservation
  and a drop sweep for un-faulted frames; `install_mount_generation` now runs
  after the client cutover, and `drain_mount_generation` materializes every
  still-sealed exec page under the retiring keys.

### Remote exec registration (`{aarch64,x86_64}/src/{exec.rs,syscall.rs,proc.rs,fault.rs,aead_fault.rs}`)

- `exec_backing_for` reads the ELF/a.out header and program headers normally,
  enumerates the page-aligned `Exec`/`Rodata` pages, stages them through
  `devmnt::read_sealed_pages` into one `SealedSegmentPager` per page, closes
  the exec fid without pumping a due re-key, and returns
  `ByteBacking::MntSealed`.
- `exec_replace` registers every page in `pager_bridge` after the new tables
  stand, prints `mesh: bulkpage exec staged mount=<id> pages=<n>`, then pumps
  the deferred cutover; its drain sees every staged page before the keys are
  scrubbed.
- The first materialization per proc prints
  `mesh: bulkpage fault pid=<pid> va=<va>`.  `ensure_user_resident` now takes
  the pager path too (a syscall-context read of a staged rodata page must not
  read the zeroed backing), and `Proc::free_user_mappings` calls
  `pager_bridge::unregister_process(pid)` so exit/re-exec releases every
  staged frame (mapped frames are freed by the mapping walk; sealed and
  drain-resident frames by the pager drop sweep).
- `KernelFrames` reserves/releases frames through the safe `pagealloc`
  interface; the in-place decryption reuses the audited `commit_page` /
  SIMD-scrub routines.  Zero new unsafe.

### Host pin

`aead_exportfs_bulkpage_rread_stages_sealed_and_fault_decrypts` in
`port/tests/aead_pager_test.rs`: exportfs answers a 4096-byte aligned
`Tread` with a `PAGE_ALIGNED` `Rread` sealed on `MeshLane::BulkPage`; opening
it without inline decryption leaves the page as ciphertext; staging decrypts
nothing; the first fault materializes the exact plaintext bytes; a second
page stages unfaulted and the in-band marker drain materializes it
byte-for-byte before `superseded_keys` reports `Zeroized`.

### Verification (twice consecutively, `nix develop`)

Both passes are byte-identical in outcome.  Pass B counts:

| Leg | Result |
|---|---|
| `cargo xtask check` | PASS |
| `cargo xtask clippy` | PASS |
| `cargo xtask test` | 3,035 passed / 0 failed / 6 ignored (148 legs) |
| `cargo xtask test-9p` | 428 passed / 0 failed (34 legs: 17 files × default + scalar) |
| `cargo xtask test-user` | 643 passed / 0 failed (21 legs) |
| `cargo xtask build --arch aarch64 --config virtshell` | PASS |
| `cargo xtask build --arch x86-64 --config q35cpu` | PASS |
| `nix run .#boot-r9-mesh-two-vm-stream-a64` | PASS — Node B stages 45 pages over BulkPage and faults lazily before `hello from std` |
| `nix run .#boot-r9-mesh-two-vm-stream-rekey-a64` | PASS — `mesh: bulkpage exec staged` → client/server generation 1 → first fault |
| `nix run .#boot-r9-mesh-discovery-a64` | PASS |
| `nix run .#boot-r9-smoke` | PASS (all stages) |

Gate note: QEMU's Unix-socket `sun_path` limit still needs
`R9_GATE_OUT=/tmp/...` for the worktree paths (unchanged from 06-14).

## Scope boundary (unchanged)

This decrypts wire-ciphertext `BulkPage` DMA frames on first fault only.
Software RAM encryption for private/anonymous heap pages, `PKEY`/`WRPKRU`,
`RFCKEY` and shadow frames remain permanently retired; no code in this plan
reintroduces any of them.
