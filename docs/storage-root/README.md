# Persistent Fossil Root Boot (`STOR-13`) & Disk-Backed Venti Index (`STOR-10`) Plan

> **Media-mobility alignment (2026-12-29):** The NixOS guest `/nix/store` in `.planning/media-mobility/` is a new read-only export profile over committed Fossil snapshots, not a restart of this landed persistent-root work or a second writable Fossil owner. Store packaging starts with a sidecar manifest rather than changing the Fossil format in parallel. Current canonical RBAC/export work lands before store-export edits; handoff/rollback snapshots require explicit retention roots.

* **Scope:**
  1. **`STOR-10` / D-11 (Disk-Backed Venti Score Index):** Remove the RAM-only `IndexFull` ceiling on multi-terabyte stores via a bounded-RAM hot cache over an on-disk `R9VIDX01` 4 KiB-bucketed hash index (`isect` partition/file) with fast tail-only crash replay (`indexed_next_block`).
  2. **`STOR-13` (Disk-Backed `fossilsrv` Root Boot & UEFI/BIOS Gates):** Keep `paqfs` frozen as a tiny read-only early-boot initrd (`/boot/boot`, `/boot/fossilsrv`, `/boot/paqfs`) and boot real systems onto a writable, persistent `#S` Fossil root (`/`) across BIOS, OVMF UEFI (`x86_64`), and `virt` (`aarch64`).
* **Venus GL Parallelism Guarantee:** **Zero kernel files (`port/src/`, `aarch64/src/`, `x86_64/src/`) and zero GPU/Venus files (`r9-venus`, `r9-gpui`, `rio`, `gates/gpu/`) are touched anywhere in this plan.** Every wave can execute 100% in parallel with Venus GL bringup on `x86_64`.

---

## 1. Parallelized Wave & Subagent Execution Map

```text
Wave 1 (3× Parallel — ZERO Overlapping Files, 0 Kernel Files, 0 Venus Files)
  ├─ [S1A] wave-1a-venti-disk-index.md      (venti/ ONLY: ScoreIndex trait + DiskIndex R9VIDX01)
  ├─ [S1B] wave-1b-mkfossil-packer.md       (tools/mkfossil/ ONLY: host dir -> raw fossil.img packer)
  └─ [S1C] wave-1c-boot-fossil-method.md    (examples/boot/ + xtask/manifests/*/boot-fossil.toml)
        │                      │                      │
        ▼                      └──────────┬───────────┘
Wave 2 (2× Parallel)                      ▼
  ├─ [S2A] wave-2a-daemons-disk-index.md  ├─ [S2B] wave-2b-fossil-root-gates.md
  │   (fossil/, ventisrv/, fossilsrv/     │   (gates/{aarch64,x86_64}/fossil-root-r9.expect,
  │    --index wiring after S1A)          │    nix/gates/fossil-root-r9{,-x64}.sh after S1B+S1C)
        │                                 │
        └────────────────┬────────────────┘
                         ▼
Wave 3 (Serial Integration, Dual-Disk Arenas+Isect Gate & Closure)
  └─ [S3] wave-3-integration-closure.md
          (merge S2A + S2B, wire fossil!#S/sdF0/data!#S/sdF1/data, flake.nix apps, 2x GREEN, REQUIREMENTS.md)
```

### Exclusive File Ownership Per Track

| ID | Plan File | Worktree / Branch | Exclusive File Scope | Depends On |
|---|---|---|---|---|
| **S1A** | `wave-1a-venti-disk-index.md` | `../wt-stor-10` / `feat/stor-10-disk-index` | `venti/src/*`, `venti/tests/disk_index.rs` | `main` |
| **S1B** | `wave-1b-mkfossil-packer.md` | `../wt-stor-pack` / `feat/stor-13-mkfossil` | `tools/mkfossil/**` (brand-new standalone host crate) | `main` |
| **S1C** | `wave-1c-boot-fossil-method.md` | `../wt-stor-boot` / `feat/stor-13-boot-fossil` | `sys/src/libstd_r9/examples/boot/src/lib.rs`, `xtask/manifests/{amd64,arm64}/boot-fossil.toml` | `main` |
| **S2A** | `wave-2a-daemons-disk-index.md` | `../wt-stor-10` / `feat/stor-10-disk-index` | `fossil/src/fs.rs`, `sys/src/libstd_r9/examples/{ventisrv,fossilsrv}/**` | S1A |
| **S2B** | `wave-2b-fossil-root-gates.md` | `../wt-stor-13` / `feat/stor-13-fossil-root` | Merge S1B+S1C + `gates/{aarch64,x86_64}/fossil-root-r9.expect`, `nix/gates/fossil-root-r9{,-x64}.sh` | S1B, S1C |
| **S3** | `wave-3-integration-closure.md` | `../wt-stor-int` / `integ/stor-10-13` | Merge S2A+S2B, `flake.nix` apps, dual-disk `arenas+isect` gate, `.planning/REQUIREMENTS.md` | S2A, S2B |

---

## 2. Locked Cross-Track Contracts

### On-Disk Venti Index (`R9VIDX01`, Locked by S1A)
* 4 KiB header at byte 0 (`magic = *b"R9VIDX01"`, `version = 1`, `store_block_count: u64`, `bucket_count: u64` power-of-two, `overflow_start_bucket: u64`, `next_overflow_bucket: u64`, `indexed_next_block: u64`, trailing 32B BLAKE3 checksum).
* 4 KiB buckets: 16B header (`count: u16`, `flags: u16`, `reserved: u32`, `overflow_bucket: u64`) + up to `85 × 48B` entries (`score[32]`, `entry_offset: u64`, `flags: u32`, `reserved: u32`).
* Hot RAM cache bounded strictly by `SizingPlan.budget_bytes`; RAM misses read disk and evict victims instead of returning `IndexError::IndexFull`.

### Boot & Daemon CLI Contracts (Locked Across S1B, S1C, S2A, S2B)
* `boot(8)` `#e/bootargs` / operand:
  * Default / `paqfs` / `embed` -> **existing `paqfs` path completely unchanged!**
  * `fossil!<dev>` -> spawns `/boot/fossilsrv --dev <dev> --stdio` over `std::io::pipe()`, posts `/srv/boot`, mounts `/root` (`MREPL | MCREATE`), binds `/root` on `/` (`MREPL | MCREATE`), prints `fossil...version...`, execs `/<objtype>/init`.
  * `fossil!<dev>!<index_dev>` -> same, passing `--index <index_dev>` to `/boot/fossilsrv`.
  * Optional `#e/fossilbudget` (MiB integer, default `64`) -> passes `--budget <MiB>`.
* `ventisrv` & `fossilsrv`:
  * Accept optional `--index <path>` alongside `--dev <path>` (`--format` formats both devices when `--index` is supplied).
* `mkfossil` (`tools/mkfossil/`):
  * `mkfossil --from <stage_dir> --out <fossil.img> --size-mib <N> [--index-out <isect.img> --index-mib <M>] [--budget-mib <B>]`
  * Formats, copies every directory/file/mode/mtime from `<stage_dir>`, commits initial snapshot, flushes cleanly, and exits `0`.

---

## 3. Standing Guardrails (All Waves)

1. **Zero kernel or Venus GL edits:** Do NOT touch `port/`, `aarch64/`, `x86_64/`, `r9-venus`, `r9-gpui`, `rio`, or `gates/gpu/`.
2. **`#![forbid(unsafe_code)]`** in `venti/`, `fossil/`, `tools/mkfossil/`, `examples/{boot,ventisrv,fossilsrv}/`.
3. **64-bit clean (`STOR-08`):** Every block number, bucket index, file size, and device offset is `u64`.
4. **RED -> Implement -> 2x GREEN:** Write failing tests first, implement, pass twice consecutively.
5. **Commit messages:** NEVER add AI/Claude attribution or `Co-Authored-By:` trailers. Never run `git push` without explicit owner approval.
