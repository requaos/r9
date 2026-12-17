# PGRP-MOUNTS-DS — the namespace mount table on ds/ (proposal)

Status: PROPOSED, NOT APPROVED. This changes `port/src`, so the owner must
approve it. Branch `proposal/pgrp-mounts-ds`, based on
`feat/declarative-desktop` at a8807d0e. The design note is committed first,
then the code. `PGRP-MOUNTS-DS-kernel.diff` holds the whole change for
review.

## Owner decisions (2026-12-17)

The owner approved the base diff and kept today's full route-cache
rebuild. There is no out-of-lock allocation for now. The 512-entry limit
first requested was dropped before it was committed, because mesh-scale
namespaces need thousands of mounts. The scale work below replaces it.
Each item is its own commit for owner review, collected in
`PGRP-MOUNTS-SCALE-kernel.diff`, which is `git diff 0245cf1b`.

## Scale

### (a) Route caches and growable head buckets (two commits)

**a1. The rebuild walks only unions.** Owner decision 2 keeps the
rebuild of every union's route cache after each bind. Before this
commit, the rebuild walked every point, which cost O(points) per bind
and O(n²) to build a large table. A 100k-point test could not run.

- A point with one member never has a cache: `union_for` returns None
  below two members.
- The table now keeps `unions`, a Roaring set of the points with two or
  more members, and walks only that.
- The factory calls are identical, in the same slab order. Every
  single-member point already held `union: None`.
- `port/tests/pgrp_union_cache_test.rs` (factory installed, 1500 random
  ops) checks the cache rules: every union has a cache after a bind, a
  copy has none, and a by-source unmount rebuilds only that point. It
  passes on the old and the new code.
- Unions still cost O(unions) factory calls per bind, which is inherent
  to decision 2.

**a2. Buckets resize by load.**

- The table starts at Harvey's 32 buckets.
- It doubles (full rehash) when points exceed 4 × buckets.
- It halves when points fall below the bucket count, and never goes below
  32.
- Why shrink with hysteresis rather than never shrink: a table that once
  held 100k points would otherwise keep a 32k-bucket head (768 KiB)
  forever. The 4:1 gap between the grow line (load 4) and the shrink line
  (load 1) means a resize leaves load at about 2. The next resize then
  needs Θ(buckets) binds or unmounts, so rehash cost is amortised O(1)
  and there is no thrash at a boundary.
- An RFNAMEG copy keeps its parent's bucket count.
- Creation order is untouched, because ordered walks never look at
  buckets.
- **Allocation:** the new head Vec (buckets × 24 B, plus Roaring boxes for
  any bucket past 4) is allocated under the namespace lock. The rank rules
  allow it: the pgrp lock is unranked and `HeapAlloc` is rank 80, the same
  as slab growth. A rehash is O(points) under the MCS spin lock. The worst
  bind measured at 100k points was 1.9 ms. At 1M points expect about
  20 ms. Moving rehash out of the lock would need the H23 reserve pattern
  and arch call-site changes (decision 3 says not now).
- **Tests:** `head_buckets_grow_and_shrink_with_hysteresis` checks the
  exact boundaries: 32, then 64 at 129 points, then 256 at 1000, back to
  128 below 256 points, and a floor of 32. `ten_thousand_points_resolve`
  and `a_hundred_thousand_points_resolve` check every hit, a miss per
  point, snapshot creation order, copy and teardown. The VecOracle random
  test passes, and its tables now cross several resizes.

Measured, release, loaded host. The scale rows bind MREPL points (one
member each):

| points | buckets | bind/op | worst bind (incl. rehash) | hit | miss |
|---:|---:|---:|---:|---:|---:|
| 1,000 | 256 | 614 ns | 88 µs | 17.1 ns | 23.5 ns |
| 10,000 | 4,096 | 599 ns | 201 µs | 21.7 ns | 20.3 ns |
| 100,000 | 32,768 | 727 ns | 1.9 ms | 58.5 ns | 59.4 ns |

Hits at 100k are dominated by cache misses: the slab is ~30 MB.

### (b) Hard limit: MAX_NS_MOUNTS = 1,048,576 chain entries

- **What it counts.** The limit counts what the migration snapshot counts:
  `mount_snapshot`, and so `ns_mounts`, emits one record per chain entry,
  including each union's underlying directory.
- **How it is kept.** `Pgrp` keeps an exact entry counter (O(1) per op,
  updated on bind, unmount, teardown and copy). A bind computes the
  table's size afterwards: MREPL leaves the point 1 entry, a new union
  point is 2, and a member added to an existing point is +1. If that
  exceeds the limit, the bind returns `Err(("bind: mount table full",
  source))` (`pgrp::EMOUNTFULL`). The check runs after the existing
  validation and before a mountid is spent. The table is unchanged and
  the source chan goes back to the caller, which closes it after the lock
  (both arches already do so for every refused bind or mount). mount(2)
  does not label anything on that path.
- **The error string.** Harvey has no mount-table limit, so there is no
  donor string. The text follows r9's `bind:` prefix for every cmount
  refusal ("bind: bad order bits", "bind: mount dir/file mismatch"), and
  mount(2) reports through the same path. The wording follows Harvey
  error.h's style for an exhausted table (Enofd "no free file
  descriptors", Enoswap "swap space full").
- **Test hook.** `Pgrp::with_mount_limit(n)` is `#[doc(hidden)]`, and
  copies and RFCNAMEG groups inherit it. 1M entries is about 300 MB of
  slab on a host, so the tests use small limits.
- **Tests:** `a_bind_past_the_entry_limit_fails_cleanly` (each refusal
  kind hands the source back, spends no mountid, and leaves ns and
  snapshot unchanged; an MREPL at the limit still succeeds),
  `unmount_frees_room_under_the_limit` (whole point, by source, and
  teardown resetting the count), and
  `a_fork_copy_at_the_limit_is_full_and_independent` (RFNAMEG copy and
  RFCNAMEG). The oracle applies the same rule, and the random test
  gained runs at limits of 300 and 97.

### (c)+(d) Snapshot wire v2 (one commit)

`R9PSNAP1` versions per header, and the decoder refused any version other
than `MIG_WIRE_VERSION` (1). This commit adds `PSNAP_WIRE_VERSION = 2`
for the process snapshot only. The other headers stay at 1.

- **Header.** v2 carries `fd_count` and `ns_mount_count` as u32 at 36 and
  40, with 22..28 zero. `decode`/`decode_versioned` accept v1 (u16 at 22
  and 24, with the v1 reserved bytes checked as before) and v2.
  `encode_as(.., 1)` still writes v1 for an older peer and refuses counts
  past u16.
- **Records.** `NsMountEntry.mount_slot` and `SnapFdRecord.mount_slot`
  become u32 with the **high half in bytes v1 reserved as zero**: 12..14
  of the mount record header, and 62..64 of the fd record. The common
  free tail of all three fd kinds is 52..64, so `LEN` stays 64, pinned by
  a const assert. So every v1 record is a v2 record, and a slot below
  65,536 encodes as the v1 bytes. Version dispatch is needed only in the
  header, and migd's stored raw `ns_blob` needs no rewrite.
  `encode_proc_snap_as(.., 1)` refuses a slot past u16.
- **Why (c) and (d) are one commit.** They share one header version.
  Splitting them would mean two version bumps or an unshipped
  intermediate format.
- **Callers.** The arch capture now numbers slots as u32 (it was
  `u16::try_from(slot) else break`, which silently dropped entries past
  65,535). migd's sim builds u32 counts.
- **Tests.**
  - `port/tests/proc_snap_wire_v2_test.rs`: a full snapshot at the caps
    round trips as v2 and as v1, with identical record bytes; slots
    70,000 to 70,299 travel in v2 and are refused for v1; a hand-built v1
    mount record decodes and re-encodes byte-identically; over-cap counts
    are refused.
  - `migration_wire_test`: pinned v1 and v2 header layouts, version 3
    refused, forged over-cap counts refused in both versions, fd slots
    70,000 and u32::MAX round tripping in 64 bytes. The reserved-byte
    sweep is updated for the v2 layout: 22..28 and 44..64, with 62..64
    now the slot's high half.

**STOP on raising MAX_SNAP_NS_MOUNTS to 1,048,576.** It was held at 512
here. Section (e) below raises it to 8192, as the owner decided. The
format above carries 1M, but two existing limits make a 1M-entry snapshot
unreachable in practice:

1. **The target installs a snapshot in one write.** migd's
   `sessions/<sid>/snap` accepts exactly one Twrite at offset 0 holding
   the whole stream (`vfs.rs` `install_snapshot_bytes`). A Twrite is at
   most msize − IOHDRSZ, and devmnt caps msize at 1 MiB (`MSIZE_MAX`). The
   default is 8 KiB. So the whole snapshot must fit in about 1 MiB: about
   12k mount entries at 64 to 80 B, less whatever the fd records take.
   At the 8 KiB default msize, even today's 512 entries (about 40 KiB)
   do not fit.
2. **The source re-captures on every read.** devproc's `SLOT_SNAP`
   re-runs `capture_proc_snap` and `encode_proc_snap` on every read call,
   and serves the requested offset out of a fresh blob. A blob of B bytes
   read in R-byte pieces costs B/R full captures. Each capture walks the
   pgrp under its lock and holds about 3× B of heap: the
   `ProcSnapData` records, `ns_blob`, and the final copy. Local reads go
   through the syscall layer in 256 KiB `MAX_IO_PIN` windows, so an 80 MiB
   blob is about 320 captures; over 9P at 8 KiB it is about 10k.
   `/proc/n/ns` has the same per-read rebuild (`ns_text`).

**Worst-case size.** A mount entry is 16 B + pad8(spec) + pad8(point).

| case | per entry | 1M entries |
|---|---:|---:|
| typical, 16 to 32-byte paths | ~64 to 80 B | 64 to 80 MiB |
| 255-byte paths | 528 B | ~528 MiB |
| field cap (`ns_blob_bytes: u32`) | | 4 GiB |

The only other byte cap, `MAX_ROARING_STREAM_BYTES = 8 MiB`, applies to
the dirty map, not the snapshot. Full fd records stay at 4096 × 64 =
256 KiB.

**Options for the owner:**

- **A. Raise the cap to what one write carries** (about 8k entries at a
  1 MiB msize). No protocol change, and larger namespaces stay
  non-migratable.
- **B. Chunked snap.** devproc captures once per open and serves offsets
  from the cached blob, freeing it at clunk. migd accepts sequential
  writes and installs on clunk or a `commit` ctl. 1M becomes reachable,
  but the kernel then holds up to the blob size per open snapshot, and a
  new per-snapshot byte cap is needed (for example 256 MiB). That memory
  cap is the owner's to set.
- **C. Stream the namespace separately**, as a `/proc/n/nssnap` of
  records encoded lazily from a frozen `deep_copy` of the table. No
  full-size blob in the kernel and the most scalable, but the most design
  work.
- **D. Migrate the namespace by recipe.** Replay `/proc/n/ns` on the
  target, and the snapshot carries only fd → mount_slot references. This
  is streamable once `ns_text` is served incrementally.

### (e) The 8192 cap and the one-write refusal (owner decision, 2026-12-17)

The owner chose option A. Commit `564a5769` (6 files, +119/−6) does the
following:

- **The cap.** `MAX_SNAP_NS_MOUNTS` = 8192. With typical paths a
  snapshot then fits one 1 MiB write: 8192 entries at 32 to 40 B is
  256 to 320 KiB, plus 256 KiB of fds at the 4096 cap.
- **A new byte limit.** `MAX_SNAP_BYTES` = 1 MiB − IOHDRSZ = 1,048,552.
  That is the largest single Twrite any r9 link negotiates, since devmnt's
  `MSIZE_MAX` is 1 MiB. No memory cap is raised.
- **Source side.** `encode_proc_snap_as` is where the encoded size is
  first known. It refuses a stream over `MAX_SNAP_BYTES` as a whole with
  `ESNAPTOOBIG` = "proc_mig: snapshot over 1048552 bytes, one 1 MiB 9P
  write". `/proc/n/snap` reads return that error at every offset, so no
  partial stream is ever served.
  - The kernel's error strings are `&'static str`, so this one names the
    limit, but not the actual size.
  - A const assert keeps the number in the string equal to the constant.
- **Target side (migd install).** `ProcSnapHeader::stream_len()` gives
  the length the header declares. Before parsing any record, migd checks
  it against what the write carried, with formatted errors naming both
  sizes:
  - "snap: snapshot is N bytes, over the 1048552-byte one-write limit"
  - "snap: snapshot is N bytes but the write carried M; it must arrive in
    one write of at most 1048552 bytes"
  - Before this commit, a split write failed later as a generic
    "truncated" error.
- **Tests.**
  - `the_mount_cap_is_8192_and_an_over_long_snapshot_is_refused`: 8192
    short entries round trip; 8192 entries with 255-byte paths (about
    4.1 MiB) are refused with `ESNAPTOOBIG`; 1900 long entries fit and
    2000 do not.
  - `counts_over_the_caps_are_refused`: 8193 entries are refused.
  - migd `a_snapshot_too_long_for_one_write_is_refused_naming_its_size`:
    an over-long snapshot and a split write are each refused with sizes
    and limit named; 8192 short entries install.
  - `migration_wire_test` now expects the 8192 cap.

**The remaining gap is chunked transfer later (option B).** A namespace
whose snapshot exceeds 1,048,552 bytes cannot be migrated. That is a
table over 8192 entries, or fewer entries with long paths: about 1980 at
255-byte paths. It now fails cleanly on both sides. Lifting this needs:

- a per-open capture in devproc, served from a cached blob and freed at
  clunk, so a read no longer re-captures the whole snapshot;
- sequential-offset writes and an install-on-commit in migd;
- a per-snapshot byte cap, which is the owner's to set.

The table itself still accepts up to `MAX_NS_MOUNTS` (1M) entries for
use on the node itself.

### fd scale

MAX_SNAP_FDS and FD_LIMIT stay 4096, keeping the H23 tie, and arch
`MAX_FDS` is unchanged. r9 servers run one process per connection, so no
current server needs thousands of fds per process. The v2 format already
carries u32 `fd_count` and u32 fd mount slots, so raising the fd limit
later is a one-constant change to `MAX_SNAP_FDS`, which `FD_LIMIT`
follows, once a server design or per-user accounting needs it. The
transfer limit above applies here too: a full 4096-fd table is 256 KiB of
records, so it can only be installed over a link negotiated at
msize ≥ 256 KiB plus the rest of the snapshot.

### Scale commits and results (host only, no QEMU)

| commit | change | diffstat |
|---|---|---|
| 04354211 | a1: union-only route-cache rebuild | 2 files, +154/−53 |
| da765074 | a2: growable head buckets | 3 files, +152/−12 |
| ce0218d8 | b: MAX_NS_MOUNTS limit | 2 files, +142/−9 |
| de83164f | c+d: snapshot wire v2 | 8 files, +297/−42 |
| 564a5769 | e: 8192 cap, one-write refusal | 6 files, +119/−6 |

`PGRP-MOUNTS-SCALE-kernel.diff` is `git diff 0245cf1b -- ds port aarch64
x86_64 sys tools`: 13 files, +862/−120. It was regenerated after (e).

- After (e): `cargo xtask test` exited 0, with 184 suites, 3662 passed and
  0 failed. All four clippy legs exited 0, with no new warnings. migd
  `cargo test` passed in full, and its vfs suite went from 6 to 7 tests.
  mig-verify showed the same 3 pre-existing failures.
- Before (e): `cargo xtask test`: exit 0, 184 suites, 3661 passed, 0 failed.
  - The first run hit one failure in `qlock::tests::contenders_park_and_every_increment_lands`,
    a timing assertion ("some contender parked") on this loaded host.
    That file is untouched here. The test passed 5 of 5 times alone, and
    the full re-run was green.
- `cargo xtask clippy`: exit 0 on default, aarch64 virtshell, aarch64
  virtdesktop and x86-64 q35cpu. The only warning in a touched file is
  the existing `result_large_err` on `bind_reclaim`.
- migd (`sys/src/libstd_r9/examples/migd`, `cargo test`): all pass. This
  covers the v2 header in the sim and vfs tests.
- mig-verify (`tools/mig-verify`, `cargo test --no-fail-fast`): 3 failures.
  `m8_proc_live_swap` fails 2 tests with "commit without a committed
  Treclaim(LIVE_SWAP)", and `m8_security_and_rollback` fails
  `trekey_drains_the_retiring_generation_before_key_retirement`. These are
  **pre-existing**: the same 3 fail with pgrp, ds, migration_wire,
  proc_mig, arch proc_mig and migd sim all checked out at a8807d0e.
  `cargo xtask test` does not run either standalone workspace.

### Remaining scale risks (not changed)

- `label_mount` scans every entry once per mount(2): O(entries).
- `ns_text` and `mount_snapshot` sort all points and lines, and are
  rebuilt per read.
- An RFNAMEG `deep_copy` of a huge table dups every chan under the
  parent's lock. At 100k points that is about 30 MB copied under a spin
  lock.
- `take_mount_chans` sorts every point by creation order at teardown.

## Today

`Pgrp` (port/src/pgrp.rs) holds `mounts: Vec<MountPoint>`, plus
`next_mountid: u64` and `noattach: bool`. A `MountPoint` is the donor's
Mhead: the mount-point chan `from`, its ordered union chain
`Vec<MountEntry>` (the donor's `Mount` list), and an optional union route
cache.

| use | today | Harvey (sys/src/9/port) |
|---|---|---|
| find a point (`chain_at`, `chain_snapshot`, `union_snapshot`, bind, unmount) | linear `iter().find(same_point)` over every point | `MOUNTH(pg, qid)`: 32 buckets (`MNTLOG = 5`) by `qid.path & 31`, then `eqchan(m->from, c, 1)` down the bucket's chain (chan.c findmount, cmount, cunmount) |
| point identity | `(dev, devno, qid.path)` | `eqchan(.., skipvers=1)`: `(type, dev, qid.path)` |
| new point | `Vec::push` | `newmhead`, linked at the end of its bucket |
| MREPL on an existing point | replace the point in place (same Vec position), evicted chans handed back | `mountfree(m->mount)` on the same Mhead |
| MBEFORE / MAFTER | `chain.insert(0)` / `chain.push`; a first non-MREPL bind adds the underlying directory (mountid 0) | same, as list surgery; the underlying node is `newmount(m, old, 0, 0)` |
| unmount whole point / one source | `Vec::remove(i)` / `chain.remove(j)` by `names_entry` (chan identity, or the 9P session for a posted service) | cunmount: same matching (`eqchan(f->to, mounted) \|\| eqchan(f->to->mchan, mounted)`) |
| mountid | per-group monotonic `u64`, never reused; carried by `deep_copy`, the child continues from the parent's counter | global monotonic counter; pgrpcpy gives the copies fresh ids in the parent's order |
| `/proc/n/ns` (`ns_text`) | every entry of every point, sorted by `(mountid, 1)`; the underlying entry sorts at `(first member's mountid, 0)`; stable sort over Vec order | mntscan: repeated scans for the next larger mountid |
| `#p/n/snap` / migration (`mount_snapshot`) | one `(spec, point)` per chain entry, points in Vec order = creation order | none (r9 only) |
| RFNAMEG copy (`deep_copy`) | Vec of points, each chain copied, every chan `dup`'d, route caches dropped (`union: None`) | pgrpcpy, bucket by bucket |
| RFCNAMEG (`new_inheriting`) | fresh empty table keeping `noattach` | newpgrp; sysrfork copies `noattach` |
| RFNOMNT | `noattach` flag | `pg->noattach` |
| teardown (`take_mount_chans`) | drain in Vec order, chans closed by the caller outside the lock | closepgrp, bucket order |
| `label_mount` (H20.5) | newest entry by mountid over every chain | `cm->spec` on the Mount |
| union cache | after every bind, `union_for` is rebuilt for EVERY point | none |

Locking: the group is `Arc<Lock<Pgrp>>`, an unranked MCS spin lock
(`Lock::new`). namec takes it for each consult, copies (snapshots) the
chain, drops it and only then walks (namec.rs:520). bind, unmount,
deep_copy, label_mount, ns_text and mount_snapshot all run under it. They
already allocate under it: `Vec::push` and its doubling realloc, chain
Vecs, `Chan::dup`'s path Vec, and the union factory (frame-backed route
tables in the kernel). The rank table (smp.rs) lets an unranked lock
allocate: `HeapAlloc` is rank 80, above it. Every chan close happens after
the lock drops: bind_reclaim and unmount hand the chans back, and
take_mount_chans drains.

Migration: `mount_snapshot` feeds `ProcSnapData::ns_mounts`, with
`mount_slot` = the entry's position. `encode_proc_snap` refuses more than
`MAX_SNAP_NS_MOUNTS = 512` entries. The table itself has no limit, today or
in Harvey.

## Realistic sizes

`/lib/namespace` makes 9 entries on 8 points. A desktop shell adds rio's
`/mnt/wsys`, the `/dev` union and a few service mounts, and an acme or
plumber namespace adds a few more. A process typically has 10 to 40
points. Hundreds would be unusual. Nothing in the tree builds more than
about 50.

## Measured baseline (Vec)

`port/tests/pgrp_bench.rs` (`#[ignore]`, release build, this host with load
about 12 on 18 cores, so treat the numbers as rough). Each point is made by
one MBEFORE bind. A hit is `chain_at` on a mount point. A miss is
`chain_at` on a chan that is not one. Most namec consults are misses,
because most walked directories are not mount points.

| points | bind/op | hit | miss | deep_copy | ns_text |
|---:|---:|---:|---:|---:|---:|
| 8 | (warm-up) | 2.3 ns | 4.5 ns | 0.9 µs | 1.2 µs |
| 16 | 568 ns | 5.4 ns | 9.1 ns | 1.6 µs | 2.4 µs |
| 32 | 625 ns | 10.8 ns | 17.5 ns | 3.1 µs | 4.3 µs |
| 64 | 867 ns | 19.1 ns | 25.8 ns | 6.0 µs | 8.2 µs |
| 128 | 1341 ns | 33.2 ns | 67.3 ns | 12.4 µs | 18.7 µs |
| 256 | 1936 ns | 68.3 ns | 123.3 ns | 26.0 µs | 46.5 µs |
| 512 | 2877 ns | 119.8 ns | 261.8 ns | 59.7 µs | 91.1 µs |

Lookups grow linearly: about 0.5 ns per point, since each point is a
~290-byte stride and the scan compares 3 fields. Bind also grows linearly
because of the rebuild-every-union loop. That is with no union factory
registered. In the kernel each rebuild also allocates a route table.

**Honest reading:** at 10 to 40 points the Vec costs 5 to 20 ns per
consult. That is nothing next to a device walk, and far less than a 9P
RPC. On lookup speed alone, a Vec is adequate at realistic sizes. The case
for ds/ is the owner's standing rule, a bounded lookup that does not
degrade as namespaces grow (rio with many windows, cpu and exportfs
sessions with imported trees), Harvey's own shape (a hashed head table,
not a list), and points that never move when the table grows. A
`Vec<MountPoint>` doubling realloc memcpys every ~290-byte point under the
spin lock. I do not argue for an exception.

## Design

```rust
const MNTHASH: usize = 32;          // Harvey MNTLOG = 5
const POINT_CHUNK: usize = 8;

struct MountPoint {
    from: Chan,
    chain: Vec<MountEntry>,
    union: Option<UnionCache>,
    created: u64,                   // mountid of the bind that made the point
}

pub struct Pgrp {
    points: ds::slab::chunked::ChunkedSlab<MountPoint, POINT_CHUNK>,
    heads: Vec<ds::clientset::ClientSet>,   // MNTHASH buckets of slab indices; empty until the first bind
    next_mountid: u64,
    noattach: bool,
}
```

- **Points (Mheads) live in a `ChunkedSlab`**, the H23 structure. A slot
  is the point's index. The lowest free index is reused after an unmount
  (Roaring `next_absent`). Growth adds an 8-point heap chunk and never
  moves a live point.
- **The head table is Harvey's MNTHASH**: 32 buckets, each a
  `ds::clientset::ClientSet` of slab indices. A ClientSet holds up to 4
  ids inline (≤ 24 bytes, no heap) and becomes a Roaring bitmap past 4. So
  up to 128 evenly spread points need no bucket allocation. A lookup
  hashes the chan, walks one bucket, and compares `same_point` on each
  candidate's `from`. The point identity rule (`same_point`, dev + devno +
  qid.path) is unchanged.
- **Bucket hash**: `mix32` (ds::tpht::feistel, the murmur3 finaliser) over
  qid.path folded to 32 bits, devno and dev, then `& 31`. Harvey hashes
  `qid.path & 31` only. r9 points often share qid.path across devices: a
  devroot directory, a devmnt server's root, and a `#` device root, each
  with path 0. Mixing in dev and devno spreads them. The bucket is
  internal: it changes no lookup result.
- **The chain stays a `Vec<MountEntry>` inside its point.** It is
  Harvey's per-Mhead `Mount` list: an ordered sequence of 1 to 5 entries
  where position is the union order (MBEFORE head-insert, MAFTER append).
  It is not a table or a set. Splitting entries into a group-wide slab
  would add an indirection to every consult, because chain snapshots copy
  the entries anyway, and it would gain nothing. Every per-entry operation
  (unmount by name, MREPL eviction) is local to one point. `label_mount`
  runs once per mount(2) and scans every entry, as it does today.
- **mountid stays a monotonic per-group `u64` and is never reused.** This
  is Harvey's semantics: a global counter that is never recycled. A
  generational slab handle (slot + gen) was considered and rejected
  because it is not monotonic. `/proc/n/ns` sorts by mountid, and
  `label_mount` picks the newest by mountid, so both would break. Reuse
  happens one level down: a point's slab slot is reused, its mountids are
  not. There is no free-id Roaring set because nothing is freed.
- **Creation order is explicit.** The Vec order today is point creation
  order (push, order-preserving remove, MREPL in place). With slot reuse,
  slab order no longer matches it. So each point records `created`, the
  mountid of the bind that made it. MREPL on an existing point keeps the
  old `created`, as the in-place Vec replace kept the position.
  `mount_snapshot`, `ns_text` and `take_mount_chans` walk points sorted by
  `created`, which reproduces the Vec order exactly. This matters for
  `ns_text` beyond the snapshot: a point left with only its underlying
  directory (every member unmounted) sorts at key `(0, 0)`. Two such
  points tie, and today's stable sort then falls back to Vec order. A test
  pins this.
- **Fork (RFNAMEG)**: `ChunkedSlab::with_capacity(copy_capacity())` plus
  `copy_into(|mp| ..dup..)` keeps every index. The 32 ClientSets clone
  (no heap unless a bucket went Roaring). `created`, mountids and labels
  carry over as today. Route caches still start as None.
- **RFCNAMEG / Pgrp::new**: an empty slab and an empty heads Vec, so
  nothing is allocated (today's `Vec::new()`). `Pgrp` is about 100 bytes
  inline, so no stack risk (cf. H23's kstack note).
- **union cache**: the rebuild-every-point loop after each bind is KEPT
  as-is (now over `ChunkedSlab::iter_mut`). It is how a forked child's
  points get route caches back, and it resets soft-layer health on any
  bind. Changing it changes observable failover behaviour, so it is out of
  scope (see open question 2).

### Order guarantees (unchanged)

- Union order in a chain: MBEFORE newest first, then the underlying
  directory (present when the first bind at the point was not MREPL),
  then MAFTER in bind order. MREPL replaces the whole chain.
- `chain_at` returns the one point matching the chan identity. Points are
  unique per identity, so bucket order is not observable.
- `/proc/n/ns`: mountid order, with each union's underlying directory just
  before its first member, and ties in point creation order.
- `mount_snapshot`: points in creation order, entries in chain order. The
  `mount_slot` numbering in the migration snapshot is therefore unchanged.
- `take_mount_chans`: points in creation order, each `from` then its
  chain.

### ds/ extension

`ChunkedSlab::iter_mut()`: occupied slots in index order, mutably. The
union rebuild loop needs it. It comes with its own ds test and is checked
under Miri by the existing `slab` filter. Nothing else is needed: chunked
slab, Roaring and ClientSet already have `get`, `take`, `replace`,
`lowest_free`, `copy_into`, `insert` and `remove`.

TPHT was considered for the head table and rejected. It is a concurrent,
frame-store-backed table with u64 keys for tables of 10^5 or more entries
(page cache, leases). A per-group table of 10 to 100 points would pay a
store allocation per group, a rebuild per fork, and a 128-bit key that
does not fit its u64 key. The ClientSet buckets are the small-set
structure ds/ has for exactly this case.

### Locking

Unchanged: one `Lock<Pgrp>` and the same snapshot discipline. Allocation
under the lock changes like this:

- Removed: the Vec doubling realloc, which memcpy'd every point.
- Added: one 8-point chunk (~2.3 KiB) on every 8th new point (when there
  are no free slots), the 32-entry heads Vec (768 B) on the first bind,
  and a ClientSet Roaring upgrade only for a bucket past 4 points (about
  100 B).
- Pre-existing and unchanged: chain Vecs, `Chan::dup`, the union factory.

An H23-style reserve-outside-the-lock path is possible: `plan_to_cover`,
then `ChunkReserve`, then `grow_from`. But every bind caller (both arch
syscall paths) calls `pg.lock(&node).bind_reclaim(..)` directly. Moving
growth out of the lock would mean new free functions and arch call-site
changes. That is not needed under the rank rules, and the union factory
allocates under the same lock anyway. So it is not done here (open
question 3).

### Migration snapshot compatibility

The wire format is unchanged. `mount_snapshot` returns the same list in
the same order, so `mount_slot` values are identical. No table limit is
added, matching Harvey and today's code. A group with more than 512 chain
entries still fails `encode_proc_snap` with "invalid snapshot mount count",
as it does today (open question 1).

## Cost (reasoned; measured numbers follow the implementation)

- Lookup: one mix32 and one bucket, then on average n/32 candidate
  compares. Each compare is one slab index (chunk directory and slot) and
  3 field compares. Expect it to be roughly flat at about 5 to 10 ns from
  8 to 512 points. Below about 16 points the linear Vec scan may be as
  fast or faster: one fewer indirection, no hash.
- bind: plus one hash and one ClientSet insert. The cost is still
  dominated by the unchanged rebuild loop.
- deep_copy: per chunk allocation instead of one Vec. Per point the work
  is the same (chain Vec and dups). Plus the 768-byte heads clone.
- ns_text and mount_snapshot: plus one sort of n `(created, index)` pairs.
  ns_text already sorts all entries.
- Memory at 20 points: Vec of capacity 32 is about 9.3 KiB. The slab is 3
  chunks (about 7 KiB), plus 768 B of heads and about 0.1 KiB of Roaring.
  Equal or smaller. At 0 points both use 0 B.

## Measured after the change

Same bench, same host, run back to back with the base. The base was
re-run at the same time as the ds version, so this table is the
like-for-like comparison. The host was loaded, so allow ±20 %.

| points | Vec hit | ds hit | Vec miss | ds miss | Vec copy | ds copy | Vec ns_text | ds ns_text |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 8 | 2.5 ns | 4.9 ns | 4.1 ns | 4.2 ns | 1.0 µs | 1.1 µs | 1.4 µs | 1.2 µs |
| 16 | 4.2 ns | 5.0 ns | 8.4 ns | 4.5 ns | 1.7 µs | 1.9 µs | 2.4 µs | 2.2 µs |
| 32 | 8.2 ns | 8.1 ns | 13.9 ns | 5.4 ns | 3.9 µs | 3.6 µs | 4.8 µs | 4.0 µs |
| 64 | 15.5 ns | 6.2 ns | 29.1 ns | 7.2 ns | 7.2 µs | 8.6 µs | 13.2 µs | 8.4 µs |
| 128 | 32.4 ns | 12.1 ns | 60.2 ns | 17.9 ns | 15.0 µs | 15.7 µs | 20.6 µs | 17.4 µs |
| 256 | 65.2 ns | 29.9 ns | 137.1 ns | 37.0 ns | 37.5 µs | 32.7 µs | 48.6 µs | 39.1 µs |
| 512 | 181.2 ns | 47.4 ns | 500.1 ns | 65.0 ns | 65.5 µs | 70.6 µs | 99.0 µs | 87.3 µs |

bind/op is within noise of the base at every size, because the unchanged
rebuild loop dominates it.

What the numbers show:

- **Hits.** Below about 16 points a hit is 1 to 2 ns slower: one hash and
  one more indirection. That is the small-n constant factor predicted
  above.
- **Misses.** Misses are the common namec consult. They are already 2x
  faster at 16 to 32 points and 4x to 8x faster at 256 to 512.
- **Large tables.** Lookups are not perfectly flat at 256 or more points.
  With a fixed 32 buckets (Harvey's MNTHASH), each bucket averages n/32
  candidates. Each candidate is a ~296-byte stride, so cache misses
  dominate. A growing bucket count would flatten this. It is not proposed,
  because realistic tables stay under 64 points, where a bucket holds 1 or
  2.
- **Copy and ns_text** are the same within noise.

Sizes, measured: `Pgrp` is 88 B (it was 40 B), `Chan` is 248 B, a
`MountPoint` is about 296 B, and an 8-point chunk is about 2.4 KiB.

## Tests (port/tests/pgrp_table_test.rs, 9 tests)

The file carries `VecOracle`, the pre-change Vec table copied verbatim
from a8807d0e without the union cache. The whole file also passes against
the **old** pgrp.rs, so every assertion pins existing behaviour, not new
behaviour. A mutation check (dropping the creation-order sort) fails 4 of
the 9 tests.

- `the_ds_table_matches_the_vec_table_under_random_edits` runs 3 seeds ×
  6000 random ops over 320 point identities against the oracle: binds
  (MREPL/MBEFORE/MAFTER, ±MCREATE), whole-point and by-source unmounts,
  `label_mount`, and RFNAMEG copies, where the old table is torn down and
  its teardown order compared. It checks mountids, evicted chans, every
  chain, ns_text and mount_snapshot. Each seed must reach at least 256
  live points.
- `union_order_is_before_newest_first_underlying_then_after`
- `unmount_of_a_specific_source_removes_only_that_member`
- `mountids_are_never_reused_and_order_survives_slot_reuse`
- `ns_ties_keep_creation_order_across_slot_reuse`
- `an_rfnameg_copy_is_independent_of_its_parent`
- `rfnomnt_is_inherited_by_copies_and_clean_groups`
- `many_mounts_resolve_and_tear_down` (512 points × 4 entries)
- `the_mount_snapshot_round_trips_through_the_migration_wire`

ds: `iter_mut_visits_the_occupied_slots_in_index_order`.
`port/tests/pgrp_bench.rs` is the `#[ignore]` bench above.

## Command results (host only)

- `cargo xtask test`: exit 0. 182 suites passed, 3648 tests, 0 failed.
- `cargo xtask clippy` on all four legs exits 0: default, `--arch aarch64
  --config virtshell`, `--arch aarch64 --config virtdesktop`, and `--arch
  x86-64 --config q35cpu`. The one warning in pgrp.rs is the existing
  `result_large_err` on `bind_reclaim`'s unchanged signature.
- `PGRP-MOUNTS-DS-kernel.diff` is `git diff a8807d0e -- ds port`, 4 files,
  +779/−48. It covers ds/src/slab/chunked.rs, port/src/pgrp.rs and the two
  new port/tests files. No arch or caller changes: the public `Pgrp` API is
  unchanged.

## Risks

1. **Order regressions.** Any path that iterated the Vec and now iterates
   the slab directly would reorder after slot reuse. This is mitigated by
   routing every ordered walk through one `in_order()` helper, and by
   tests that reuse a freed slot and check ns, snapshot and teardown order.
2. **Hash/identity mismatch.** If a point were ever bucketed by a chan
   whose identity later changed, lookups would miss. The `from` chan of a
   point is never mutated after insertion (MREPL installs `target.dup()`
   with the same identity), and removal hashes the stored `from`. A debug
   assert checks that the bucket holds the index on removal.
3. **Small-n constant factors**: possibly a few ns slower below about 16
   points. Measured below.
4. **No boot gate has run.** The QEMU slots are in use on this host. Only
   host tests and clippy ran. The owner should run the namespace-heavy
   gates: tier1, std-r9 srvtest `ns-*`, desktop rio/acme, and cpu.

## Open questions

1. Should the table get a hard limit equal to `MAX_SNAP_NS_MOUNTS` (512
   entries), as H23 tied FD_LIMIT to MAX_SNAP_FDS? Harvey has none, and
   none is proposed.
2. Rebuild only the touched point's union cache (plus lazily for copied
   points with `union: None`) instead of every point on every bind? That
   is O(1) instead of O(n) factory calls per bind, but soft-layer health
   would no longer reset on unrelated binds.
3. Move slab growth and the RFNAMEG copy's allocation out of the lock
   H23-style? This needs arch call-site changes.
