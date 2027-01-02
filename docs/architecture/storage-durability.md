# Storage durability barriers and power-fail evidence

> **Status:** Current implementation contract and evidence boundary.
> **Scope:** The fd-based durability syscall, per-backend capability matrix, exact barrier sequences, refusal and recovery rules, and the supported host/QEMU evidence tiers. The normative record layouts and replicated-service ordering are in the [domain-state service and migration contract](../mesh/domstate.md) and the [9P2000.aead protocol](../protocols/9p2000-aead.md); this page does not define alternate journal or consensus formats.

Related pages: [9P2000.aead protocol](../protocols/9p2000-aead.md), [domain-state service and migration contract](../mesh/domstate.md), [security architecture](security.md), [live process migration](live-process-migration.md), and [Fossil and Venti](../storage/fossil-and-venti.md).

`Ok` from `sync_all`, `sync_data`, `Tsync`, `Rsync`, `BlockDevice::flush`, `DurableBlockDevice::flush`, or `write_fua` is a durability claim. Unsupported, unknown cache state, `IOERR`, `UNSUP`, a short write, a torn record, or an indeterminate completion never maps to `Ok`.

## 1. fd 52 (`SYNC`) ABI and std forwarding

`SYNC` is syscall number 52 on x86_64, aarch64, and riscv64. It takes exactly one argument, an open file descriptor:

```text
SYNC(52): sync(fd: usize) -> isize
```

- The raw wrapper lives in the architecture std raw floor (`std::sys::pal::r9::raw::sync`); all unsafe assembly stays in that established floor.
- Each architecture's syscall dispatch resolves the one open fd to its `Chan`, rejects invalid or unopened fds, and calls `port::namec::sync_chan`. Refusal returns `-1` with the kernel error in `errstr`.
- There is no path-based variant, no best-effort fallback, and a closed fd never becomes a silent success.
- `File::fsync` and `File::datasync` both issue `cvt(raw::sync(self.fd)).map(|_| ())`. `datasync` is permitted to use the stronger whole-FID barrier; neither method keeps a no-op fast path. `File::flush` remains std's unbuffered-stream operation and is not a durability API.

`namec::sync_chan` routes only real barriers:

| Channel | Route | Success condition |
|---|---|---|
| `DEV_MNT` mounted 9P session | `Mnt::sync(fid)`: drain pending writes and whole-FID `Tsync` | Server returns empty `Rsync` after backend barrier |
| `DEV_SD` valid partition | `devsd::sync(c)` with the unit's published durability fact | `WriteThrough` serialized completion, or completed `FLUSH` with real status |
| Any other device (`#c`, pipe, root, ramfs-like, `#S` ctl, stale/unknown) | Refused | Never `Ok` |

The stable refusal for non-barrier devices is `sync: device does not implement sync`; it contains `not implement`, so std's errstr classification yields `ErrorKind::Unsupported`. Refusals from `#S` (`devsd: flush unsupported`) and from a failed backend barrier remain errors and are never converted to success.

## 2. Per-backend durability capability matrix

The capability is explicit; returning from a write does not imply that the bytes are on the medium.

| Backend | Capability | Barrier meaning / refusal |
|---|---|---|
| Raw `#S` partition, virtio-blk with `CONFIG_WCE` negotiated | `WriteThrough` | Driver clears/reads back write-back cache off (`CONFIG_WCE=0`); serialized with the unit's transfer, completed writes are medium-visible |
| Raw `#S` partition, virtio-blk with `FLUSH` and unknown/write-back cache | `Flush` | `VIRTIO_BLK_T_FLUSH` after all prior OUT requests; real completion status required |
| Raw `#S` partition, NVMe with working flush | `Flush` / block `FlushFua` | NVMe controller flush (or native FUA) completed; errors propagate |
| Raw `#S` partition, virtio-blk offering neither `CONFIG_WCE` nor `FLUSH` | Refused at bind | No unit is published with a false durability promise |
| Raw `#S` partition, raspi4b SD | `Unsupported` | No proven SD cache flush; `FLUSH`/`DISCARD` stubs that returned `Ok(())` are removed |
| Raw `#S` partition, riscv64 read-only SD bring-up | `Unsupported` | Read-only path refuses flush and discard |
| Mounted Fossil/Venti file (`DEV_MNT`) | Backend `Tsync` | Fossil flushes pending FID writes and both store devices before `Rsync`; Venti maps `Tsync` to `VentiStore::flush` |
| Host `FileBlockDev` adapter | Host-file flush/FUA capability | `sync_all` maps to `flush`; `ErrorKind::Unsupported` maps to `DevError::Unsupported`, distinct from `DevError::Io`. On r9 the capability is only as strong as the fd 52 result |
| Ramfs | Unsupported | Volatile in-memory filesystem; ordinary `fstest` requires `sync_all`/`sync_data` refusal |
| AEAD loopback volatile overlay | Unsupported | In-memory overlay sync refuses instead of reporting success |
| `venti::blockdev::MemDevice`, `SparseDevice` | `Volatile` | Crash-model fixtures only; production durable-open rejects `Volatile` and `Unsupported` |

`venti::blockdev::DurableBlockDevice` extends `BlockDevice` with `capability()`, `flush()`, and `write_fua()`. `DurabilityCapability` is one of `Volatile`, `WriteThrough`, `FlushFua`, or `Unsupported`. The default `write_fua(offset, buf)` is strictly `write_at` followed by `flush`; it never reports success unless the write and barrier both succeed.

`devsd::SdDurability` is published per unit at bind through `SdDriverOps::durability(unit)`. Ordinary writes keep the existing `flush_after_write` behavior; explicit sync uses the recorded capability:

- `WriteThrough`: serialize with the unit's outstanding transfer and succeed only because the negotiated cache is off by contract.
- `Flush`: acquire the unit, issue `VIRTIO_BLK_T_FLUSH` after all earlier OUT requests, wait for its real completion, release on every path, and propagate `UNSUP`/`IOERR`.
- `Unsupported`: return an unsupported error and never issue a fake successful request.

`devsd::sync` is exposed only for a valid non-stale partition channel. Lock ranks are preserved: no heap allocation at `BlkIrq` or above, no blocking device I/O in IRQ context, and no file/network I/O while holding meter, FID, policy, or other high-rank locks.

## 3. Exact barrier sequences

The frozen 06-16 contract is normative; these sequences restate the ordering obligations without introducing new record formats. They are implemented by `06-17` (fd-based durability/barriers), `06-18`/`06-19` (Raft/domstate storage), and `06-21` (operation WAL/semantic reply); host crash-model tests and the QEMU forced-cut gates below exercise the ordering and refusal rules. Physical-media power loss remains explicitly unclaimed.

### 3.1 Atomic replacement

```text
write temp data
sync_all(temp)              # temp/data barrier
rename(temp, final)         # metadata replacement
sync_all(parent directory)  # parent barrier
```

A durable rename that points at unflushed contents is torn and is not crash durable. A failed temp barrier aborts before the rename; a successful rename without the parent barrier is not a durable namespace decision.

### 3.2 Operation WAL and semantic reply

```text
intent barrier -> one backend effect -> semantic-reply barrier -> response
```

Intent is durable before the backend effect. The semantic reply is durable after the effect and before the client-visible response. Intent failure prevents the effect and releases reservation/quota. A completion failure after an effect fences the session/export for reconciliation; it is never an ordinary failure and never rolls quota back as though the effect never happened. Operation journal record bytes, fence reasons, bounds, and reconciliation semantics remain exactly as defined in the [domain-state service and migration contract](../mesh/domstate.md).

### 3.3 Raft vote, log, commit, and snapshot

```text
persist term/voted_for -> barrier -> grant vote
append log entry -> barrier -> AppendEntries acknowledgement
persist commit index -> barrier -> apply
snapshot data -> barrier -> atomic rename -> parent barrier -> covered-log compaction
```

A new leader persists and commits a current-term no-op before serving. Client success requires quorum durability and local apply. Snapshot compaction runs only after the snapshot data, rename, and parent barriers; restore accepts only a snapshot whose covered hash and digest validate.

### 3.4 Recovery rules

- Torn or uncommitted records never become committed.
- Recovery ignores uncommitted suffix records, while rejecting corrupt or trailing records.
- Truncated payloads, bad hashes, partial trailing blocks, duplicate sequence numbers, trailing bytes after a valid prefix, and corrupt metadata fail closed rather than being silently accepted.
- An intent with no durable completion is a fenced unresolved intent; it is never retired by TTL or capacity and is never treated as committed. Content equality is not reconciliation proof; the backend reconciliation interface in the [domain-state contract](../mesh/domstate.md) is authoritative.
- Recovery is idempotent over valid committed records above the watermark.

## 4. Error mapping

| Condition | Surface | Result |
|---|---|---|
| Device/backend does not implement sync | `namec::sync_chan` | `Err` containing `not implement`; std `ErrorKind::Unsupported` |
| `#S` capability is `Unsupported` | `devsd::sync` | `Err` (`devsd: flush unsupported`); never `Ok` |
| `VIRTIO_BLK_S_UNSUP`, unsupported request, blocked driver path | `devsd::sync` / block flush | `Err`; no false success |
| `VIRTIO_BLK_S_IOERR`, poll/IRQ failure, failed completion | `devsd::sync` / block flush | `Err` (`devsd: i/o error`/`DevError::Io`), unit released |
| Short/partial write | write path | Reports the short count or error; never upgrades to full durable success |
| Host `FileBlockDev` `ErrorKind::Unsupported` | `FileBlockDev::flush` | `DevError::Unsupported`, not `DevError::Io` or `Ok` |
| Missing/invalid fd or non-partition/stale `#S` channel | syscall dispatch / `devsd::sync` | Syscall `-1` with errstr; refuses before device I/O |
| Successful barrier | syscall / `devsd::sync` / block flush | `Ok(())` only after the required barrier completed |

## 5. Gates and evidence tiers

Host crash-model pins:

```sh
cargo test -p port --test durability_barrier
cargo test -p port --lib devsd_tests
cargo test -p venti blockdev
```

These use a self-contained crash store with separate volatile and durable sector maps, operation logging, fail-next-write/flush controls, and recovery from the durable map only. They prove model ordering and refusal behavior; they do not prove physical power loss.

Forced QEMU power-cut gates:

```sh
nix run .#boot-r9-durability-powerfail-x64
nix run .#boot-r9-durability-powerfail-a64
```

The gate drivers `gates/storage/durability-powerfail.expect` and `nix/gates/durability-powerfail-{x64,a64}.sh`:

- create fresh copy-on-write raw probe and Fossil images for each run;
- boot a virtio-blk **write-back/FLUSH** leg and a separate negotiated **write-through** leg, asserting the bind-time cache mode and offered/negotiated cache features in the driver log so the wrong leg cannot pass silently;
- invoke `fstest --durability-probe <raw-block-path> <fossil-mount-path>` and wait for the probe's sequence markers (`fstest: durability-barrier <phase>` after acknowledged barriers, final `fstest: durability PASS <n>`);
- kill the QEMU process with `SIGKILL` at each cut point without a clean shutdown: before temp/data flush, after temp flush/before rename, after rename/before parent sync, after parent sync, before intent, after intent/before effect, after effect/before reply, and after reply/before response;
- reboot the same raw image under a fresh kernel/process and run the independent recovery reader (`fstest --durability-verify <raw-block-path> <fossil-mount-path>`), which must report complete durable sectors and Fossil namespace/WAL recovery;
- record captures, cut-matrix rows, negotiated cache mode, and image hashes under the gate output directory. Missing tools or venues fail or record an explicit skip; a host-only reopen is never substituted for a power-cut pass.

Ordinary `fstest` has no write permission over a host or boot disk: the probe is opt-in and takes the gate's disposable raw `#S` partition and Fossil-backed mount. Ordinary `fstest` also verifies that ramfs refuses durable sync instead of expecting success.

### Evidence boundary

- **Host model tests:** crash-store ordering, refusal propagation, torn/uncommitted record rejection, and default FUA semantics (`durability_barrier`, `devsd_tests`, `venti blockdev`, plus `port/tests/domstate_integration.rs` and `domstate/tests/multinode.rs`). Not physical-power evidence. A host process kill is crash recovery only.
- **QEMU forced-cut gates:** evidence that the guest kernel, device drivers, file servers, and raw image recover from forced virtual power cuts at the covered barriers, with host-side captures and matrix rows/hashes. The aarch64 and x86_64 gates are recorded in `06-17-SUMMARY.md`, `06-24-EVIDENCE.md` and the venue handoff record; QEMU's block cache emulation is not a physical medium.
- **Host `sync_all` in `FileBlockDev`:** useful adapter semantics on the host, not physical-power evidence.
- **Physical NVMe/SD hardware:** explicitly unclaimed. The NVMe host/model tests cover flush/FUA paths, and the raspi4b/riscv64 SD paths remain explicit `Unsupported` until a real controller cache barrier and physical venue evidence exist. No claim of physical-hardware power-loss proof follows from this page or from host/QEMU runs.
- **Skipped/unavailable venues (06-24):** the integrated three-replica/two-serving-node live driver, physical power-cut/NVMe/SD, minimega, and live certified migration are recorded `SKIPPED`/not claimed in `06-24-EVIDENCE.md`; they are never inferred from host or QEMU results.

See [security architecture](security.md) for authorization and capability boundaries around the same filesystem and export surfaces, and [live process migration](live-process-migration.md) for migration/handoff contracts that depend on these durable barriers.
