# Fossil and Venti

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** 2026-12-28 canonical mesh and RBAC cutover source.
> **Scope:** The storage crates, `fossilsrv` and `ventisrv`, disk-index recovery, image packing, and package realization. Early-boot PAQFS mechanics are covered in [PAQFS and early boot](paqfs-and-boot.md). Large-store and physical acceptance remain explicitly incomplete.

Fossil is r9's mutable, snapshotting filesystem. Venti is its content-addressed block store. The implementation is not a byte-compatible import of historical Venti: scores are 32-byte BLAKE3 digests of plaintext, blocks can be 64 KiB, and the on-disk formats are r9's `R9VENTI1`, `R9VIDX01`, `R9DIR1`, and `R9SNAP1` formats.

The primary sources are [`venti/src/`](../../venti/src/lib.rs), [`fossil/src/`](../../fossil/src/lib.rs), and the two daemons under [`sys/src/libstd_r9/examples/`](../../sys/src/libstd_r9/examples/). The diagrams below describe current code paths, not proposed flows.

## 1. Fossil can stand alone

`fossilsrv` owns a `fossil::Fs`, which in turn owns a `VentiStore`. It does **not** need a running `ventisrv`. The block device can be a host regular file or an r9 `#S` data file; the score index can be in memory or on a second device.

```mermaid
flowchart LR
    C["9P2000 client"] -->|"walk, open, read, write"| S["fossilsrv"]
    S --> F["fossil::Fs"]
    F --> T["Merkle file trees and R9DIR1 directories"]
    F --> N["Snapshots and retention"]
    F --> R["Optional signed RBAC enforcer"]
    F --> B["Byte-bounded FIFO block cache"]
    T --> V["VentiStore"]
    N --> V
    B --> V
    V --> D["R9VENTI1 data device"]
    V -. "optional" .-> I["R9VIDX01 index device"]
```

Read the solid path as the required standalone path. The dashed index device is optional; without it, reopening rebuilds the in-memory TPHT index by replaying tag slabs. There is no network hop hidden between Fossil and Venti in this diagram. See [`fossil/src/fs.rs`](../../fossil/src/fs.rs) and [`fossilsrv/src/main.rs`](../../sys/src/libstd_r9/examples/fossilsrv/src/main.rs).

## 2. Venti's on-disk model

### 2.1 Geometry and tags

A `R9VENTI1` device starts with a 4 KiB header and 60 KiB of padding. The tag region begins at 64 KiB. Each 64 KiB data super-block has one 1 KiB tag slab containing sixteen 64-byte records. The default arena shift is 24, so an arena spans `2^24` super-blocks (1 TiB of payload capacity); supported shifts are 8 through 32.

| Item | Current contract |
|---|---|
| Header | `R9VENTI1`, version 1, 4 KiB, BLAKE3 checksum; geometry, `next_block`, `user_root`, and `aux_root` |
| Data super-block | 65,536 bytes; append-packed payloads |
| Tag | 64 bytes: score[32], `offset: u64`, `compressed_size: u64`, `original_size: u64`, type, codec, six reserved bytes |
| Tag slab | 1 KiB, sixteen tags, associated one-to-one with a data super-block |
| Block types | `Data = 0`, `Pointer = 1`, `Dir = 2`, `Meta = 3` |
| Compression bytes | none `= 0`, Zstd `= 1`, LZ4 `= 2` reserved |
| Address width | Device sizes, block numbers, offsets, and tag sizes use `u64` |
| Data-at-rest protection | Tags carry no nonce and this layer does not encrypt payloads |

Formatting writes only the header region, not every tag slab. A newly opened super-block has its slab zeroed before its first tag. This avoids a format-time write proportional to a sparse store's total size. See [`venti/src/format.rs`](../../venti/src/format.rs) and [`venti/src/tag.rs`](../../venti/src/tag.rs).

### 2.2 Scores remain stable across compression

`score_of` hashes the **uncompressed** plaintext. Zstd therefore changes only the stored representation, never the block's address. A put uses level 3 by default. The library also supports levels 1 and 9; consolidation defaults to level 9 for arenas below 40% occupancy.

```mermaid
flowchart TD
    P["Plaintext, at most 64 KiB"] --> H["BLAKE3"]
    H --> S["32-byte score"]
    P --> Z{"Installed codec makes a smaller frame?"}
    Z -->|"yes"| C["Zstd payload"]
    Z -->|"no codec, not smaller, or codec error"| R["Raw payload"]
    C --> T["Tag: same score, codec = Zstd"]
    R --> U["Tag: same score, codec = none"]
    T --> D["Deduplication by score"]
    U --> D
```

The important boundary is operational: `ventisrv` installs `ZstdCodec`, but `fossilsrv` and `mkfossil` currently do not install a compressor. Their puts therefore use `COMPRESS_NONE` and report `StoredRaw::NoCodec`. A Fossil snapshot row records the **requested** level; it does not prove that the table or file blocks were compressed. The daemon's `gc` command also passes no consolidation policy. See [`venti/src/compress.rs`](../../venti/src/compress.rs), [`venti/src/store.rs`](../../venti/src/store.rs), and the explicit host pin [`fossil/tests/snapshot.rs`](../../fossil/tests/snapshot.rs).

### 2.3 Write path and durability order

A put first deduplicates by score. A new payload is flushed before its tag, the tag is flushed before a newly opened super-block advances `next_block`, and only then is the score inserted into the index. This orders recovery without making the whole operation atomic.

```mermaid
sequenceDiagram
    participant W as Caller
    participant V as VentiStore
    participant X as Score index
    participant D as Data device
    W->>V: put(type, plaintext)
    V->>V: score = BLAKE3(plaintext)
    V->>X: lookup(score)
    alt already indexed
        X-->>V: existing tag offset
        V-->>W: already_present = true
    else new block
        V->>V: compress or select raw fallback
        V->>D: write payload, flush
        V->>D: write tag, flush
        opt newly opened super-block
            V->>D: write header next_block, flush
        end
        V->>X: insert(score, tag offset)
        V-->>W: score and PutOutcome
    end
```

An error after the tag becomes durable can leave indexing for recovery to retry. `flush`/`commit` flushes the device and records the index watermark. `remove` clears and flushes the tag before removing the index entry; it does not erase the payload. See [`venti/src/store.rs`](../../venti/src/store.rs).

### 2.4 Read path verifies identity again

A lookup hint is never sufficient identity. The index compares the full score, the tag must name the requested score, and the reconstructed plaintext is hashed again before it is returned.

```mermaid
sequenceDiagram
    participant R as Reader
    participant X as Score index
    participant T as Tag and payload
    participant V as VentiStore
    R->>V: get(score)
    V->>X: lookup full 32-byte score
    X-->>V: tag offset or not found
    V->>T: read and decode tag
    T-->>V: bounds, type, codec, sizes, score
    V->>T: read stored payload
    alt Zstd tag
        V->>V: decompress to validated original_size
    else raw tag
        V->>V: require stored size = original size
    end
    V->>V: require BLAKE3(plaintext) = requested score
    V-->>R: plaintext or Corrupt / NotFound
```

`ventisrv` additionally requires the requested block type to match the tag and the returned block to fit the read count. See [`venti/src/store.rs`](../../venti/src/store.rs) and [`ventisrv/src/server.rs`](../../sys/src/libstd_r9/examples/ventisrv/src/server.rs).

## 3. Indexing and bounded RAM

### 3.1 In-memory TPHT index

The RAM index uses score bytes 0..8 as a little-endian head fold and bytes 8..16 as a chain fold. A Feistel split selects the head. Values carry all four score words plus the tag offset, so every candidate is checked against the complete score. Different scores sharing both 64-bit hints produce `HintCollision`; exhaustion produces `IndexFull` rather than silent loss.

The sizing floor is 16 MiB of two-byte heads (8,388,608 heads), with at least 64 overflow banks and a 32 MiB total index-budget minimum. The head target is a power of two based on half the store's block count, capped by the budget. This is a real capacity ceiling, not a claim that a full hundreds-of-terabytes store fits in RAM. See [`venti/src/index.rs`](../../venti/src/index.rs) and [`venti/src/plan.rs`](../../venti/src/plan.rs).

### 3.2 `R9VIDX01` disk index

The disk index moves authoritative entries to 4 KiB buckets and retains only a bounded hot cache in RAM. Each bucket has a 16-byte header and 85 entries of 48 bytes: full score[32], tag offset, flags, and reserved bytes. Primary buckets are the largest power of two not exceeding three quarters of the device's buckets; remaining buckets form overflow chains.

```mermaid
flowchart TD
    Q["Full 32-byte score"] --> P["Primary bucket = 1 + (head_fold & mask)"]
    P --> H{"Hot RAM cache hit?"}
    H -->|"yes"| O["Return tag offset"]
    H -->|"no"| B["Read primary and overflow buckets"]
    B --> F{"Active entry with identical full score?"}
    F -->|"yes"| C["Insert or update round-robin cache slot"] --> O
    F -->|"no"| N["Not found"]
    C -. "bounded" .-> M["max(budget / 64, 64) entries; 64 B charged per entry"]
    B -. "persistent" .-> D["R9VIDX01 header, buckets, tombstones, overflow watermark"]
```

The cache's charged bytes exclude allocator and container overhead; they are not a whole-process RSS bound. Disk capacity is still finite: when no entry or overflow bucket is available, insertion returns `IndexFull`. See [`venti/src/disk_index.rs`](../../venti/src/disk_index.rs).

For `fossilsrv --index`, one `--budget` is split: the Fossil block cache is `min(budget/8, 4 MiB, budget - 4 KiB)`, and the rest becomes the disk-index budget. The CLI requires at least 1 MiB with an index and at least 32 MiB without one. The Nix service assertions use a stricter 36 MiB floor. At the gate's 36 MiB setting, the split is 4 MiB block cache and 32 MiB index budget, or 524,288 charged cache entries.

### 3.3 Recovery replays only the uncommitted tail

The index header's `indexed_next_block` is a committed watermark. On open, replay starts there (or at zero for a RAM index), capped by the data header's `next_block`. After replay, the new watermark is persisted.

```mermaid
sequenceDiagram
    participant D as R9VENTI1 header and tags
    participant I as R9VIDX01 index
    participant O as Open
    D-->>O: next_block = 25
    I-->>O: indexed_next_block = 20
    O->>D: read tag slabs 20..24 only
    loop each nonempty valid tag
        D-->>O: score and tag offset
        O->>I: insert full score
    end
    O->>I: set indexed_next_block = 25, flush
    O-->>O: report replay_blocks = 5
```

A clean flush leaves no tail to replay. A crash after new tags but before the watermark leaves exactly that tail for replay. Invalid tags, index exhaustion, and hint collisions fail open rather than exposing a partial index. Host tests pin a 20-block committed prefix plus a five-block crash tail; the live root gates check `replay=0` on the first boot and a small nonzero tail after a hard kill. See [`venti/tests/disk_index.rs`](../../venti/tests/disk_index.rs).

## 4. Fossil's mutable trees

### 4.1 Copy-on-write files and directories

A file is a Merkle tree of 64 KiB blocks. A pointer block holds 2,048 scores. A zero score is a hole and reads as zero; all-zero data and pointer blocks are not allocated. The maximum pointer depth is five. Partial writes read the affected leaves, write new leaves, and rewrite only their pointer path.

Directories are files beginning with a 16-byte `R9DIR1` header followed by an append-only record log. Records carry kind, opaque name bytes, child root, logical size, and mtime/metadata. The newest record wins; superseded and removed records become tombstones, and dead bytes above half the file trigger compaction.

```mermaid
flowchart TD
    U["Venti header user_root"] --> R["Root directory tree"]
    R --> D["R9DIR1 directory file"]
    D --> E1["record: /bin -> directory score"]
    D --> E2["record: /etc -> directory score"]
    D --> E3["record: file -> file root + logical size"]
    E3 --> P["Pointer block: 2048 scores"]
    P --> L0["Data leaf 0"]
    P --> L1["Data leaf 1"]
    P --> Z["Zero score = sparse hole"]
    E1 --> C["Child R9DIR1 tree"]
```

A path mutation saves changed directories from the target parent back to the root, then updates `user_root`. Rename saves the destination before tombstoning the source; interruption between those saves can leave both names reachable. It is not an atomic single-record rename. See [`fossil/src/tree.rs`](../../fossil/src/tree.rs), [`fossil/src/dir.rs`](../../fossil/src/dir.rs), and [`fossil/src/fs.rs`](../../fossil/src/fs.rs).

### 4.2 Snapshots and cache

`commit` names the current live root in a `R9SNAP1` table stored as one `Meta` block named by `aux_root`. Default retention keeps the newest row in each of seven daily and four weekly buckets and always keeps the latest commit. Snapshot views are read-only.

```mermaid
flowchart LR
    L["Live user_root"] --> S["commit(name, epoch, level)"]
    S --> A["aux_root -> R9SNAP1 Meta block"]
    A --> G["Retention: 7 daily + 4 weekly buckets + latest"]
    A --> V["Read-only SnapshotView"]
    L --> C["FIFO block cache keyed by score"]
    C --> B["Capacity counts payload bytes only; zero disables; oversized blocks bypass"]
    V --> X["Separate zero-capacity cache"]
```

The cache bound excludes map and queue overhead. Snapshot-table compression follows the codec boundary in §2.2. See [`fossil/src/snapshot.rs`](../../fossil/src/snapshot.rs) and [`fossil/src/cache.rs`](../../fossil/src/cache.rs).

### 4.3 Retention policy

Fossil retention has two distinct stages: **choose which snapshot rows survive**, then **collect blocks no longer reachable from the surviving roots**. Deleting a snapshot row does not itself delete payload bytes, and running GC does not choose a snapshot policy.

#### Snapshot-row retention

Every `Fs::commit` appends the live root to the snapshot table and immediately applies `Retention::default()`, currently `Retention { sons: 7, fathers: 4 }`. This is the Grandfather–Father–Son policy:

- **Son:** retain the newest row in each of the last seven daily buckets.
- **Father:** retain the newest row in each of the last four weekly buckets.
- **Latest:** always retain the row just committed, even if its timestamp moved backwards.

Daily buckets are `epoch / 86,400`; weekly buckets are `epoch / 604,800`. The windows end at the **maximum epoch recorded in the table**, not at the host's wall clock. Within a bucket, the winner is the greatest `(epoch, name)` pair. One row can satisfy a daily bucket, a weekly bucket, and the latest-row rule, so the default keeps at most twelve rows but can keep fewer. `Retention::new` allows library callers to choose other bucket counts; the current `Fs::commit` path always uses the default rather than a `fossilsrv` CLI option.

The table itself is capped at 1,456 rows. `lookup(name)` searches newest first, and `/snap/<name>` exposes the newest retained row with that exact name. Snapshot views are read-only.

```mermaid
flowchart TD
    A["Append live root to R9SNAP1"] --> B["Select newest row in last 7 daily buckets"]
    A --> C["Select newest row in last 4 weekly buckets"]
    A --> D["Always keep newly committed row"]
    B --> E["Deduplicate surviving rows"]
    C --> E
    D --> E
    E --> F["Encode replacement Meta table and advance aux_root"]
    F --> G["GC roots: live root + new table + retained snapshot roots"]
    G --> H{"Complete valid mark?"}
    H -->|"no"| I["Stop: no tag clear or TRIM"]
    H -->|"yes"| J["Purge only unreferenced tags/index entries; TRIM if supported"]
```

The commit writes one replacement `Meta` table, updates `aux_root`, and flushes. The old table block then becomes unreferenced unless another root names it. A dropped snapshot's file tree becomes a collection candidate only when the live tree, retained snapshots, or other shared references no longer reach it.

#### GC roots and deletion semantics

`Fs::surviving_roots()` returns the live root, the current snapshot-table block, and every retained snapshot root, deduplicated with the live root first. A corrupt or unreadable table is an error: GC must never infer that a missing snapshot root is safe to delete. The mark walks all directory records and pointer trees. `MarkIncomplete` stops before consolidation, tag removal, or TRIM.

When the mark succeeds, Venti computes `presence \ referenced` per arena. Purging clears tags and index entries; payload bytes are not overwritten. Contiguous runs are issued as TRIM only when the device supports them, and unsupported calls are reported. Shared subtrees remain whenever any surviving root reaches them.

Snapshot retention is not a scheduled backup service. Rows are added only by an explicit `snap`/`commit`, and collection happens only through the explicit `gc` control command or library call. Keep independent backups for disaster recovery, verify the snapshot table before GC, and do not treat a local snapshot as authority-side revocation or as a remote replica.

#### What retention does not include

- **`r9-rebuild` generations are separate.** Its default retention is ten generations, keeping the newest requested set plus protected generations and `gen-0000`. Pruning deletes old generation directories; it does not run Fossil GC or alter `R9SNAP1` rows.
- **`gc-roots.scores` is not a Fossil GC-root input.** Generation realization records package scores there, but `fossilsrv` currently roots GC only in the live and retained Fossil roots described above. A score-named package directory does not create an additional retention guarantee.
- **A remote `ventisrv` has no implicit Fossil snapshot policy.** It serves independent CAS clients. Any retention, generation, or backup policy above that service must be implemented by its callers.
- **PAQFS has no retention policy.** It is an immutable boot archive; replacing or retaining boot images is a build/release decision, not filesystem snapshotting.

See [`fossil/src/snapshot.rs`](../../fossil/src/snapshot.rs) for the exact bucket algorithm, [`Fs::commit` and `surviving_roots`](../../fossil/src/fs.rs) for table replacement and root selection, and [Packages and installation](../configuration/packages-and-installation.md) for generation retention and package realization.

### 4.4 RBAC and live policy reload

RBAC is optional. Without an attached policy, ordinary path operations remain unrestricted. With one, every distinct scope along a path must grant `WALK`, and the target's longest matching scope must grant the requested mask after canonical role inheritance, guardrail denies, user overrides, and provider ceilings. Fossil consumes the same signed `R9RBAC\0\0` image and evaluator as other r9 consumers; `CompiledPolicy` is `DecodedPolicy`, with explicit providers, principals, projections, scopes, rules, and quota sections. Fossil enforces permissions; exportfs and `quota_enforcer` own quantitative admission and pacing.

```mermaid
sequenceDiagram
    participant C as 9P attach and fid
    participant E as RbacEnforcer
    participant H as OpenHandle
    participant P as Signed R9RBAC\0\0 policy with verified R9US directory
    C->>E: resolve RbacCaller (anonymous or explicit provider_slot, Uid, IdSet64)
    E->>E: require WALK on every scope, requested mask at target
    E->>H: issue OpenHandle with HandlePermit (scope_id, requested mask, policy_seq)
    P->>E: verified reload with nondecreasing full-u64 policy_seq
    E->>E: atomic Arc swap, increment local generation (even on same sequence)
    C->>H: next read or write
    H->>E: revalidate if local generation changed
    alt permission withdrawn
        E-->>C: PermissionDenied before data access
    else still granted
        E-->>C: continue without reconnect
    end
```

`fossilsrv` accepts a policy only after Ed25519 verification using `--rbac-key` or the sidecar `<policy>.pub` (32 raw bytes or 64 hex digits). It reads sibling `users` and `users.sig` files, verifies the canonical `R9US` serving directory against the trust pin derived from the directory signature, and calls canonical `decode_and_verify` to enforce exact `R9RBAC\0\0` bytes, domain/issuer/KID agreement, signature, body digest, directory label block, limits, and policy freshness against the verified ordering. Older RBAC formats, nonzero former version bytes, old labels or directory blocks, stale sequences, and mismatched directories fail closed.

Bare canonical decimal UIDs, hexadecimal `0x` UIDs, and `native:<uid>` attach names select a serving-domain principal with no credential grants. `anon`, `none`, empty, and every other unverified name (including any `federated:` spelling, which cannot carry explicit verified provider/group evidence) resolve to Tier-0 anonymous rather than spoofing a UID. Foreign `RbacCaller::federated(provider_slot, uid, granted_groups)` values are supplied only by a verified caller path or test fixture; the 9P attach-name parser itself remains native-only. `rbac-reload <path>` verifies and atomically installs a new image, refusing a lower `policy_seq`; `stats` reports the active policy sequence, and reopening after GC restores the enforcer. See [`fossil/src/rbac.rs`](../../fossil/src/rbac.rs), [`fossil/tests/rbac.rs`](../../fossil/tests/rbac.rs), and [`fossilsrv/src/policy.rs`](../../sys/src/libstd_r9/examples/fossilsrv/src/policy.rs).

### 4.5 Mark-and-sweep GC

GC roots are the live root, the snapshot-table block, and every retained snapshot root. Fossil walks directory records and all pointer/data trees. Venti compares per-arena presence with referenced sets, clears unreferenced tags and index entries, then issues TRIM for contiguous runs when the device supports it.

```mermaid
flowchart TD
    R["Live + table + retained snapshot roots"] --> M["Fossil mark"]
    M --> OK{"Complete and valid?"}
    OK -->|"no"| Stop["MarkIncomplete: no consolidation, tag clear, or TRIM"]
    OK -->|"yes"| P["Per-arena presence minus referenced"]
    P --> C["Clear purged tags and index entries"]
    C --> T["TRIM contiguous runs; unsupported calls are reported"]
    T --> O["fossilsrv reopens Fs and restores RBAC enforcer"]
```

The sizing report's per-arena presence figure is not a whole-sweep peak-memory bound: the implementation retains maps for all touched arenas. The daemon invokes GC without arena consolidation. See [`fossil/src/gc.rs`](../../fossil/src/gc.rs), [`venti/src/gc.rs`](../../venti/src/gc.rs), and [`fossilsrv/src/handler.rs`](../../sys/src/libstd_r9/examples/fossilsrv/src/handler.rs).

## 5. Daemons and exact command surfaces

### 5.1 `ventisrv`

```text
ventisrv --dev <path> (--listen <host:port> | --stdio) [--index <path>] [--format] [--stats]
```

Exactly one transport is required. `--format` writes a fresh data header and, with `--index`, a fresh index header; it is destructive to the previous logical store. Defaults are a 64 MiB store budget and, for a disk index, a 32 MiB hot-cache budget. The daemon installs Zstd.

The framed RPC dialect uses `size[4] type[1] tag[2]`, version 1, and 32-byte BLAKE3 scores. `Tread`, `Rread`, `Twrite`, and `Rwrite` use 32-bit counts so 65,536 is representable. A conversation must begin with `Thello`; `Tping`, `Tsync`, and `Tgoodbye` are supported. This is not the donor's 20-byte SHA-1 wire profile. See [`ventisrv/src/main.rs`](../../sys/src/libstd_r9/examples/ventisrv/src/main.rs) and [`ventisrv/src/proto.rs`](../../sys/src/libstd_r9/examples/ventisrv/src/proto.rs).

### 5.2 `fossilsrv`

```text
fossilsrv --dev <path> (--listen <host:port> | --stdio | --post-srv <name>)
          [--index <path>] [--rbac <policy>] [--rbac-key <hex|path>] [--ctl <path>]
          [--format] [--stats] [--budget <MiB>]
```

Exactly one transport is required. `--post-srv` posts `/srv/<name>` without mounting it. `--format` creates a fresh empty Fossil root. The default control file is `/adm/ctl`; a read returns the previous command's output. Its current write commands are:

| Command | Effect |
|---|---|
| `snap [name]` | Commit the live root; default name `snap-<epoch>` |
| `gc` | Apply mark-and-sweep, print purge/TRIM counters, reopen |
| `rbac-reload <path>` | Verify and atomically install a policy |
| `clone <source> <destination>` | Queue a same-content file alias |
| `clone-commit` | Realize all queued aliases, grouped by parent directory |
| `stats` | Print root, snapshot, RBAC, index/replay, and request counters |

`/snap/<name>/...` is a synthetic read-only view of the newest snapshot with that name. The control namespace is synthetic, not a set of files stored in the mutable tree. See [`fossilsrv/src/main.rs`](../../sys/src/libstd_r9/examples/fossilsrv/src/main.rs) and [`fossilsrv/src/handler.rs`](../../sys/src/libstd_r9/examples/fossilsrv/src/handler.rs).

### 5.3 Fossil and Venti together, without inventing a client bridge

The current daemons can run beside one another, but `fossilsrv` has no `--venti` or dial option and does not call `ventisrv`. Its Venti store is embedded. `ventisrv` serves independent CAS clients over its own protocol.

```mermaid
flowchart LR
    A["9P namespace"] --> F["fossilsrv"]
    F --> E["Embedded fossil::Fs + VentiStore"]
    E --> D["Fossil data device"]
    E -. "optional" .-> I["Fossil index device"]
    B["Independent Venti RPC client"] --> V["ventisrv"]
    V --> W["Separate VentiStore"]
    W --> X["CAS data device"]
    W -. "optional" .-> Y["CAS index device"]
```

This separation also applies to `services.fossil.ventiTarget` in configuration: that option exists in the schema, but it is not a current `fossilsrv` CLI transport. Do not infer a remote-Venti deployment from the option name alone.

### 5.4 `ventitest`

The guest/host exercise program has this exact surface:

```text
ventitest mount|scale|names|dirs <budget MiB>
```

`VENTITEST_DEVICE` overrides the default `#S/sdF0/data`. Each selected leg formats its store, so this is a test command for disposable devices, not a read-only inspector. `mount` prints the sizing report and round-trips three blocks; `scale` performs the full sparse-file read-back; `names` exercises 2,100-byte and maximum-size names; `dirs` exercises 10,000 entries. See [`ventitest/src/main.rs`](../../sys/src/libstd_r9/examples/ventitest/src/main.rs).

## 6. Building a root with `mkfossil`

The exact host CLI is:

```text
mkfossil --from <stage_dir> --out <fossil.img> --size-mib <N> [--index-out <isect.img> --index-mib <M>] [--budget-mib <B>] [--verify]
```

`--size-mib` must be at least 16; the default budget is 64 MiB. `--index-out` and `--index-mib` must appear together, and the index size must be at least 1 MiB. Build it with:

```sh
cargo build --manifest-path tools/mkfossil/Cargo.toml
tools/mkfossil/target/debug/mkfossil \
  --from /path/to/stage --out root.img --size-mib 1024 \
  --index-out index.img --index-mib 8 --budget-mib 128 --verify
```

The packer recursively accepts only directories and regular files; symlinks and other file types are refused. It preserves low-nine-bit modes and mtimes by packing them into the directory record's metadata word, writes the `initial` snapshot, and flushes. `--verify` reopens the image (and index when present), compares the complete path set, kinds, modes, mtimes, sizes, and per-file BLAKE3 digests. It does not install a compressor. See [`tools/mkfossil/src/main.rs`](../../tools/mkfossil/src/main.rs) and [`tools/mkfossil/src/lib.rs`](../../tools/mkfossil/src/lib.rs).

## 7. Package realization on Fossil

`cargo xtask pkg-publish` writes score-named raw blobs and an Ed25519-signed `R9PKG01` index. `r9-rebuild` verifies that index, resolves the initrd/system/source package sets, and realizes a fresh generation under `/cfg/r9/generations/`.

```mermaid
flowchart TD
    P["cargo xtask pkg-publish"] --> B["pkgs-store/<64-hex BLAKE3> raw blobs"]
    P --> I["Signed R9PKG01 pkgs.idx"]
    I --> V["r9-rebuild verifies signature and architecture"]
    B --> R["Resolve score-named blobs from cfg/r9/pkgs-store, cfg/r9/store, or n/venti"]
    V --> R
    R --> C{"On r9 and /adm/ctl clone works?"}
    C -->|"yes"| A["clone ... then clone-commit: aliases share existing file trees"]
    C -->|"no"| W["Write package bytes into staging"]
    A --> G["gen-NNNN.staging-PID/sw + metadata + gc-roots.scores"]
    W --> G
    G --> F["rename_fresh to gen-NNNN; never replace an existing generation"]
    F --> U["Activation updates current and boot menu separately"]
```

The exact publisher surface is:

```text
cargo xtask pkg-publish --arch <aarch64|x86-64|riscv64> --out <pkgs.idx> --venti-dir <dir>
  [--signing-seed <64hex>] [--override <name=version:blob-path>] [--only <names>]
  [--elf-dir <dir>] [--verbose]
```

The relevant realizer form is:

```text
r9-rebuild install [--config <path>] [--root <dir>] [--generations <n>] [--yes] [--arch <arch>]
```

On r9, `try_clone_package_bins` uses the control commands above; on a host, realization writes the bytes. Duplicate destinations with different scores fail closed. Source-tree archives are parsed and their blob hash is checked before realization. `gc-roots.scores` records the resolved package scores, but `fossilsrv` does not read that file as an extra GC-root input; its GC roots remain the live and retained Fossil roots described in §4.5. The score-named package directory is not evidence of a separate `ventisrv` connection. See [`xtask/src/pkgstore.rs`](../../xtask/src/pkgstore.rs), [`r9-pkgstore/src/lib.rs`](../../sys/src/lib/r9-pkgstore/src/lib.rs), and [`r9-rebuild/src/generation.rs`](../../sys/src/libstd_r9/examples/r9-rebuild/src/generation.rs).

## 8. Evidence and remaining gates

The table separates implementation from recorded evidence. QEMU results are historical named runs, not a claim that this documentation edit reran them.

| Area | Implementation | Host evidence | QEMU aarch64 | QEMU x86_64 | minimega | Physical | Remaining work |
|---|---|---|---|---|---|---|---|
| Store, tags, dedup, compression, corruption refusal | Current | `cargo test -p venti`; codec, write-order, dedup, and corruption tests | Covered indirectly by root boot | Covered indirectly by root boot | None claimed | None claimed | No current performance claim |
| Fossil trees, directories, snapshots, cache, GC, RBAC | Current | `cargo test -p fossil` and `cargo test -p fossil --test rbac`; includes directory/snapshot/retention/incomplete-mark/reload and canonical RBAC policy tests | Persistent root gate | Persistent root gate | Permission suites are separate in-process host scenarios | None claimed | Cluster permission scenarios are not proven by host tests |
| `R9VIDX01` and tail replay | Current | Disk-index overflow, 64-bit offset, crash-tail, and Fossil persistence tests | Two-boot disk-index root gate, two recorded passes | BIOS and OVMF two-boot gates, two recorded passes each | None claimed | None claimed | Full-population large-store soak is not shown |
| Persistent root and package switching | Current | `mkfossil`, `r9-rebuild`, and package-store tests | Fossil root and package-switch gates, two recorded passes each | Fossil root BIOS/OVMF and package-switch gates, two recorded passes each | None claimed | None claimed | Physical installation/boot acceptance |
| 300 TiB geometry and long/large names | 64-bit implementation | Sparse 300 TiB format/reopen test; recorded host full 1 TiB + 4 GiB + 1 MiB read-back; 10,000-entry test | No aarch64 scale-gate pass claimed | Manual harness and a probe with `mount 64` + `names 64`; full `scale 64` and `dirs 64` still pending | None claimed | No capable physical venue claimed | **Live very-large-store, long-name, and large-directory gates remain pending.** |

Recorded QEMU commands are `nix run .#r9-vm -- gates/nix/fossil-root-a64.nix`, `.../fossil-root-x64.nix`, and `.../fossil-root-uefi-x64.nix`; their two-run results and capture parity are logged in [`docs/r9-x64-gate-venues.md`](../r9-x64-gate-venues.md). The large-store harness is `boot-r9-venti-scale-x64`, intentionally manual-only. Its sparse host test can skip when the host filesystem cannot represent a 300 TiB file, and it uses the heap index; it is not proof of a fully populated 300 TiB disk index. Very-large-store and long-name behavior still lacks live architecture-specific validation; the open storage requirements are recorded in the [storage requirements ledger](../../.planning/REQUIREMENTS.md).

Useful focused checks are:

```sh
cargo test -p venti
cargo test -p fossil
cargo test --manifest-path tools/mkfossil/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/ventisrv/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/fossilsrv/Cargo.toml
```

No minimega result, physical board result, full 300 TiB guest read-back, or storage benchmark should be inferred from these host and standalone-QEMU evidence classes.
