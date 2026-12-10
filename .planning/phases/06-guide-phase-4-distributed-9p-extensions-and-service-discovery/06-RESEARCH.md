# Phase 6 Research — Distributed 9P Extensions and Service Discovery

**Gathered:** 2026-11-29, on `main` at `23b863f` plus the records commit (Phase 5's
closure).  Five read-only passes over the tree and the planning records:
the 9P wire and transport; the FidTable, Qid, `rfork` and mount plumbing;
the kernel's network stack and its clocks; the design documents behind
DIST-01 to DIST-12; and the verification infrastructure.  Nothing was built.
Every finding carries `file:line` (paths under `port/src/` unless they start
with another crate or a dot).  Line numbers are this tree's.

This is the research the phase's discussion and planning read.  The
decisions it leaves to the owner are collected in `06-CONTEXT.md` beside it.
The owner took them the same day (`06-CONTEXT.md`, D-01 to D-15): where
this file says "recommend", it is the research's proposal — five were
decided otherwise — and the decision is the context's.

> **2026-12-10 Alignment Note (Historical Snapshot — Read Before Planning):**
> This research snapshot was taken at `23b863f` (2026-11-29) before Phase 9
> (`libstd_r9`), Plan `06-01` (Rust `factotum`), and the December 2026 RFC
> and `docs/` mesh specifications (`d5ebd728`, `06c7bf83`, `72e4ce15`) landed.
> When planning Phase 6 waves, note the following changes against §1–§9 below:
> - **Closed since 2026-11-29:** §1 #9 IPv6 TCP/UDP (`09-06`, `STD-K04`;
>   multicast receive #8 still open), #10 x86_64 wall clock + `#c/bintime`
>   (`09-04`, `STD-K02`) and 1 ms tick (`ac8d41bc`; scale boot token still
>   open), #11 `segattach`/`segdetach`/`segfree` (`09-05`/`09-05b`,
>   `STD-K03`), #14 native static ELF64 staging (`09-18`, `STD-K06`),
>   `std::os::r9` + `r9-9p` (`09-19`), and Rust `factotum` (`06-01` on
>   x86_64, staged on aarch64 in `09-14`). §7's "`a.out` exclusively" is
>   superseded by native static ELF64 (`IG-D02` amended 2026-12-06).
> - **Spec deltas (`d5ebd728`):** The Phase 4 wire baseline described in §2
>   (`28B` header without `FrameFlags` or 16B Header MAC, 24B `StatelessCap`,
>   `REKEY_AFID = 0xFFFFFFFE`, single lane) is upgraded by `.planning/rfc-9p2000-aead.md`
>   and `docs/factotum-mesh-bringup.md` (`DIST-13`..`DIST-16`): 2-stage
>   Header+Payload MAC, `FrameFlags`, 40B `MeshRouteHeader`, 3 `MeshLane`s,
>   36B `StatelessCap`, `AFID_REKEY = 0xFFFF_FFFD` / `FID_CURRENT = 0xFFFF_FFFE`,
>   server callback tags `0x8000..=0xFFFE`, mandatory/advisory `ExtMask`,
>   relative `EXT_DEADLINE`, prefix-atomic `Tcompound`, bidirectional 20B-param
>   `Tstream`/`Rstream`, per-client lease timeout fencing, `MNT_MESH_SOFT`,
>   `Noise_IKpsk2` + 152B `MeshCert` + `revoked.roar` Roaring CRL + `domctl`,
>   signed 208B `MeshBeaconV1` (`R9MSH1`, `docs/r9-mesh-service-discovery.md`),
>   unprivileged two-VM `-netdev socket,udp=…` harness, and lazy `#PF`
>   `BulkPage` sealed-frame decryption (`ds/src/aead_pager.rs` `#![forbid(unsafe_code)]`,
>   scheduled last per `09-CONTEXT.md` D-21). See `06-CONTEXT.md` (2026-12-10
>   Alignment Addendum) and `REQUIREMENTS.md` (`DIST-01`..`DIST-16`).

## 0. The short version

1. **The wire is done; the semantics are nothing.**  All ten new opcodes
   (130 to 139) are encoded, decoded and pinned by tests since Phase 4
   (`chan/msg.rs:145-146`: "These are encode and decode only: their
   semantics are Phase 6 and nothing here may imply they work").
2. **There is no 9P server in a default boot, and no dispatch outside a
   test fixture.**  The one in-kernel server is the boot-gated loopback
   (`aeadloop=1`), synchronous, single-client, without a clock or a way to
   push a message.  The transport (`chan/transport.rs`) is a packet engine
   and a re-key router; it never dispatches a T message.
3. **Fourteen things the requirements assume are absent** (section 1): a
   server-push path, a fid-number lookup, an epoch in `Rversion`, a free
   TLV bit, a timer in the 9P layer, a kernel 9P listener, a TCP-capable
   mount client, multicast receive, UDP and TCP over IPv6, a wall clock on
   x86_64, `segattach`, a per-process `RFNOLEGACY`, an untrusted-wire mark
   on a channel, and any `sys/src/cmd`.
4. **Three premises of the requirements contradict decisions already
   locked**: `NOFID_CURRENT` (`0xFFFFFFFE`) is the re-key exchange's
   reserved afid; the volatility classes are not Qid type bits (D-27, and a
   pinned test); every TLV mask bit is allocated.
5. **No venue exists for a two-node test**: CI is slirp (no multicast, one
   guest), the tap bridge needs root, and nothing has tried `-netdev
   socket`/`hubport`.
6. **The design text is in `.planning/intel/constraints.md` and the
   documents it digests, not in `docs/`.**  All sixteen cited ids exist;
   twenty-six statements in them are superseded or disagree with each
   other (section 5.4).

Found on the way and fixed the same day, outside this phase's scope: the
x86_64 network stack's clock was fed the 100 Hz tick counter and read as
milliseconds, so every smoltcp timer on x86_64 ran ten times slow
(`platform/q35/timer.rs`, `millis()`).

## 1. Fourteen things the requirements assume and the code lacks

| # | DIST | Missing | Anchor |
|---|---|---|---|
| 1 | 01, 02, 03, 05 | A server-push path: the kernel's mount client takes one reply per outstanding tag and drops anything else ("unexpected reply tag"); both servers answer a message they do not serve with `Rerror` | `devmnt.rs:570-614`, `aead_loop.rs:583` |
| 2 | 01 | Lookup of a fid by the client's fid number: "the table has no lookup by the client's fid number"; both servers ignore body fids and resolve the header handle only | `fid.rs:58-59`, `aead_loop.rs:508-512` |
| 3 | 05 | An epoch in `Rversion`: the body is `msize[4] version[]`, consumed exactly, and the version exchange is plain-framed before any session | `chan/msg.rs:53-56`, `devmnt.rs:789-795` |
| 4 | 05 | A TLV bit to carry one: `EXT_KNOWN = 0x003F`, all six allocated and pinned ("bit 6 is outside EXT_KNOWN") | `chan.rs:88`, `port/tests/aead_tlv.rs:325-331` |
| 5 | 02, 03, 05 | A timer in the 9P layer: the only deadline is the re-key ack's (`REKEY_ACK_TIMEOUT_MS = 5_000`), and nothing calls `Session::poll(now)` outside tests; the loopback has `NOW = 0` | `chan/transport.rs:297`, `:1661`, `aead_loop.rs:57` |
| 6 | 03, 06, 07 | A 9P listener: nothing can dial the kernel | — |
| 7 | 03, 06, 07 | A mount client that takes a TCP fd: `fversion` accepts pipe and ssl fds only | `devmnt.rs:1113-1115` |
| 8 | 09, 10, 11 | Multicast receive: the netif drops every group frame that is not broadcast unless a conversation is promiscuous; devip never joins a group; the ether's `addmulti` is refused ("no CTRL_VQ") | `netif.rs:685-691`, `devether.rs:713`, `devip/proto.rs:344-347` |
| 9 | 09, 10, 11 | UDP and TCP over IPv6: a v6 destination is "bad ip address syntax" on both; the drain drops non-v4 senders; `[ff02::9:9]` does not parse (the bracket) | `devip/proto.rs:1365-1369`, `:562-564`, `devip.rs:352-388`, `:884-887` |
| 10 | 11 | A wall clock on x86_64: `#c/time` is a stored string ("r9 has NO RTC"); `nsec()` answers "nsec: no RTC"; the tick is 100 Hz with no scale token | `devcons.rs:219-231`, `x86_64/src/platform/q35/timer.rs:41` |
| 11 | 08 | `segattach`: syscall slot 30 is `None`, pinned loud; no `SG_*` constant; `SegKind` is `{Text, Data, Bss, Stack, Tos}` | `x86_64/src/syscall.rs:137-175`, `:2701-2708`, `x86_64/src/proc.rs:245-251` |
| 12 | 07 | `RFNOLEGACY` live: declared at bit 18 and pinned outside `RFORK_SUPPORTED` on both arches; no `Proc` field records it | `rfork.rs:40`, `x86_64/src/syscall.rs:95-105`, `:3185-3200` |
| 13 | 07 | `CHAN_UNTRUSTED_WIRE`: `Chan` has separate booleans, no flag word; it must be threaded through `dup()` and `op_clone()` | `dat.rs:105-188`, `:226-294` |
| 14 | 09, 10 | `cmd/beacon`, `cmd/discover`: `sys/` holds `include/rfork.h` only; the image manifest cannot stage an r9-built program as-is (`source = "rust"` needs `replaces`) | `xtask/src/image.rs:396-403` |

Also absent and named by the requirements: `port/src/union.rs`,
`port/src/legacy_9p.rs`, a `LeaseRecord`, a `UnionRouteEntry`,
`reclaimed_fids` (the slab has `reclaimed`), a `/dev/mnt/<conn>/ring` node,
a deadline wheel, `P0_CONTROL`/`P1_METADATA`/`P2_BULK` (they occur in
`.planning` only), and a `Tflush` anywhere (codec only: `devmnt.rs:561`
"with Tflush, which does not exist this era").

## 2. The 9P wire and transport today

**Constants** (`chan/wire.rs:129-207`): 100/101 `Tversion`/`Rversion`,
102/103 `Tauth`, 104/105 `Tattach`, 107 `Rerror` (106 deliberately absent),
108/109 `Tflush`, 110/111 `Twalk`, 112/113 `Topen`, 114/115 `Tcreate`,
116/117 `Tread`, 118/119 `Twrite`, 120/121 `Tclunk`, 122/123 `Tremove`,
124/125 `Tstat`, 126/127 `Twstat`, then **130/131 `Tcompound`/`Rcompound`,
132/133 `Tstream`/`Rstream`, 134/135 `Tlease_revoke`/`Rlease_ack`,
136/137 `Treclaim`/`Rreclaim`, 138/139 `Trekey`/`Rrekey`**.  128 and 129 are
a gap; 140 and up are unknown.  The registry table is pinned over all 256
values (`port/tests/aead_wire.rs:174-212`); a new opcode edits both.

**Packet.**  `HEADER_LEN = 28`, `MAC_LEN = 32`, `MIN_PACKET_LEN = 60`,
`PAGE_LEN = 4096` (`chan.rs:44-73`).  Header: `Size[4] Type Tag[2] Pad
FidHandle[8] SeqNonce[8] ExtMask[2] ExtTLVLen[2]` (`chan.rs:53-67`).  Then
the cleartext TLV area, the encrypted body, the MAC.  `msize` defaults to
8192 (`transport.rs:310-318`), at which a data message carries exactly one
page.  `frame_size` (`wire.rs:96`) and `packet_len` (`wire.rs:116`) bound it.

**TLVs** (`chan/tlv.rs:6-102`): `type[1] reserved[1] len[2] value[len] pad`,
8-byte padded, ascending, each type once, consumed exactly.  Fixed
lengths: DEADLINE 8, CAP_TOKEN 32, QID_VOLATILITY 10, STREAM_PRIO 4,
OBINARY 0, STATELESS_CAP 24.  `stream_prio` is `tier << 30 | credit`
(`tlv.rs:317-319`).  No TLV carries a string, a count or a qid.

**Bodies of the new pairs** (`chan/msg.rs`, encode at 1010-1050, decode at
686-757): `Tcompound { num_ops[2], op_stream[] }`; `Rcompound {
num_completed[2], status[2], result_stream[] }`; `Tstream {
fid_handle[8] stream_id[4] flags[2] offset[8] }` (22 bytes, no data);
`Rstream { stream_id[4] chunk_seq[8] count[4] }` + page-padded data (an
empty one is a legal 16-byte body, pinned at `aead_wire.rs:1359-1367`);
`Tlease_revoke { qid_path[8] lease_gen[8] target_mode[1] num_blocks[4],
block_ranges[] }`; `Rlease_ack { qid_path[8] lease_gen[8] client_status[1]
}`; `Treclaim { old_handle[8] target_epoch[2] client_token[32] }`;
`Rreclaim { new_handle[8] recovery_status[2] }`.  `op_stream`,
`result_stream` and `block_ranges` are opaque; `num_ops` and `num_blocks`
are never checked against them.

**The API.**  `msg::encode_body(&Msg, &mut Vec<u8>)` (`msg.rs:579`),
`msg::decode_body(typ, body) -> Msg` (`msg.rs:909`);
`Session::seal(typ, tag, fid_handle, &Exts, body, now)` (`transport.rs:802`);
`Session::frame_len` (`:953`) and `Session::receive` (`:970`) giving a
`Verified` (`header()`, `tlvs()`, `body()`).  There is no bytes-to-`Msg`
function; each caller does the three steps by hand.  `Session::open` parses
the TLVs to validate them and discards the `Exts` (`transport.rs:916-919`):
a receiver of `EXT_STREAM_PRIO` must call `tlv::parse` itself.

**Unknown types.**  An unregistered opcode fails the connection
(`wire.rs:368-370`, `transport.rs:903-906`).  A registered, unimplemented
one depends on the server: the loopback answers `Rerror { ename:
"aeadloop: request refused" }` and stays open (`aead_loop.rs:583-593`); with
tag `NOTAG` (`0xFFFF`) the re-key router closes the connection
(`transport.rs:1208-1226`).  On the client, `check_reply` turns any `Rerror`
into `Err("devmnt: server error")` and prints the ename: it does not reach
the caller (`devmnt.rs:621-639`).  There is no status vocabulary for
`Rcompound.status` or `Rreclaim.recovery_status`.

**Dispatch.**  `transport.rs` has none: `is_rekey_traffic` (`:116-138`) and
`rekey_handle` (`:1143-1228`) route the re-key exchange only, and nothing
outside tests calls them.  The real dispatches are `LoopServer::serve`
(`aead_loop.rs:495-585`, a `match` on `Msg`) and the test fixture
`E2eServer::serve` (`port/tests/common/aead_link.rs:1090-1179`).  The kernel
client has no match at all: each method builds a T message and calls
`rpc(&msg, EXPECTED_R_TYPE, tag)` (`devmnt.rs:648-679`), and `route`
demuxes replies by tag (`:570-582`).  Tags are 1..=0xFFFE; fids are issued
from 1 and never reused; there is one reply slot per tag (`MntSlot`,
`devmnt.rs:306-327`).  `devmnt` carries its own private codec
(`devmnt.rs:94-232`), not `chan::msg`.

**The loopback** (`aead_loop.rs`, 1164 lines).  Only with the exact token
`aeadloop=1` (`:82-84`; wired from `x86_64/src/main.rs:432` and
`aarch64/src/main.rs:514`); `#M` is routed to it at `namec.rs:126`, and
without the token it answers "namec: unknown # device".  It serves a
read-only synthetic tree — a root at qid path `0x1000` and eight 4096-byte
files `data0..data7` with deterministic bytes (`:60-107`).  Tattach allocs
an entry, Twalk resolves by handle and consults `wname[0]` from the root
only, Topen records nothing, Tread has no cursor, Tclunk clunks.  Per-fid
state is a real `FidTable::synthetic(domain_key(), 1)` whose entries carry
only `qid_path` and `qid_type` (`:170-188`); the server never calls
`update`, `set_epoch`, `mark_reclaimed` or `sweep_unreclaimed`.  It runs
as a coroutine on the client's stack (`:622-637`) — which is why kernel
stacks are 32 KiB — under `LockRank::DevTop` (`:885-889`), and replies
with exactly one packet per request (`:595-606`).  It could host compound
and reclaim arms (a real table, a plain `match`), not leases or streams
(no clock, no push, no demux for an `Rlease_ack`).  `LoopServer` and its
adapters are private: an out-of-crate test drives it only through
`namec`/`devmnt`.  One latent contradiction: `pad_client_body` treats
`Tstream` as parameters plus data (`:717-735`) while `msg.rs` defines it as
a fixed 22-byte body; dead today because the plain `Mnt` never emits one.

**Reusable.**  `VolatilityClass` (`fid.rs:396-425`); `FidEntry.lease_gen:
u32`, `.volatility`, `.ring_slot`, `.flags` (`fid.rs:289-304`); the
`EXT_QID_VOLATILITY` record (`tlv.rs:75-82`, `lease_gen` 8 bytes there);
`ds::clientset::ClientSet` (`ds/src/clientset.rs:33`); the reclaim sweep
(`fid.rs:799-849` over `AllocMeta.reclaimed`, `ds/src/slab.rs:304-307`,
`:438-453`), with no production caller; a `u16` epoch in the table, the
handle and the entry, and `set_epoch(&mut self)` (`fid.rs:754`) which needs
`&mut` on a table shared as `Arc`; the reserved tag `NOTAG`.

**Where the four pairs land.**

- *Tcompound.*  Codec done.  Undefined: the sub-op grammar in `op_stream`,
  per-op results, status values, which ops are allowed, what "roll back
  where applicable" covers, how handles created by a sub-op are returned
  (handles are server-assigned since CORR-03).  Blocked on the fid-number
  map (gap 2).  One packet bounds the script: `msize - 60` minus the TLV
  area, 8132 bytes at 8192.
- *Tstream.*  Codec done; an empty `Rstream` sealed with `Exts.stream_prio`
  can carry a window update now.  Undefined: `flags`, `offset`, the initial
  credit and who grants it.  No tier names or scheduler in code; priority
  can only choose the next message sealed, since `SendHalf::send` fixes wire
  order (`transport.rs:385-446`).  Blocked on gaps 1 and 7.
- *Tlease_revoke.*  Codec done; `block_ranges` undefined (the bitmap is at
  `ds/src/roaring.rs`).  It is a server-to-client T message: gap 1.  The
  5-second timeout needs gap 5.
- *Treclaim.*  Codec done; `target_epoch: u16` fits.  The sweep half exists;
  the restore path does not (`mark_reclaimed` refuses a handle whose epoch
  differs, `fid.rs:803-805`, and after a restart the slot does not exist).
  `client_token[32]` has no validator (nearest: `cap_tag`/`cap_verify`,
  `crypto/src/session.rs:153-177`).  Blocked on gap 3, and the grace on gap
  5.

**Test seams.**  All on the host with `std`.  `AeadLink`
(`aead_link.rs:85-161`): two byte queues, a fake clock (`now`, `advance`),
fault knobs.  `E2eServer` (`:927-1274`): a real `FidTable` and `Session`
over a one-file tree, with `reply` taking `Exts`; `E2eOpened` extracts
only the capability from the TLVs (`:1360-1375`), which a credit or
volatility test must widen.  No recorded frames exist anywhere; pins are
hand-written byte vectors.  `cargo xtask test-9p` runs seven legs with a
scalar twin each (`xtask/src/test9p.rs:53-137`) and is also the closing leg
of `cargo xtask test`; a new pin file joins `PORT_TESTS` and four tests that
pin the counts (`test9p.rs:284`, `:314`, `:343-348`, `:520`).  The clap help
still says `test-9p` is "Not part of `cargo xtask test`"
(`xtask/src/main.rs:233-238`) — stale.

## 3. The FidTable, Qid, `rfork`, and where mounts live

**FidTable** (`fid.rs`, 850 lines).  Shards of `SlabSlots<7>` behind a
`Lock<AllocMeta>` at `LockRank::FidShard` (`:485-489`); a `#[repr(C)]`
56-byte `FidEntry` in seven words (`:274-311`); a
`StatefulHandle { slot_idx, gen, shard_id, flags, epoch }` (`:128-142`),
wire order `slot_idx(2) gen(2) shard_id(1) flags(1) epoch(2)`.  API:
`new`, `synthetic`, `default_workstation`, `with_tier`, `alloc`, `resolve`,
`update`, `clunk`, `set_epoch(&mut self)`, `issue_cap`, `verify_cap`,
`mark_reclaimed`, `sweep_unreclaimed` (`:552-850`).  A fid number is not
validated at all: `resolve` checks client id, epoch, shard range, slot
generation, and the entry's client id (`:652-674`).  Capacity is shards ×
slots (synthetic 4 × 256; workstation 8 × 1024; no per-client cap).  A chan
close reaches the table only through `namec::close_chan` →
`devmnt::clunk_if_last` → `Tclunk` → `table.clunk` (`namec.rs:625-660`,
`devmnt.rs:1389-1406`); a mount-table entry's fid is never clunked
(`devmnt.rs:72-73`).  The only authenticated `client_id` source is a
constant (`aead_loop.rs:78`).

**Qid** (`dat.rs:404-410`): `{ path: u64, vers: u32, typ: u8 }`; the only
type bits defined are `QTDIR = 0x80` and `QTFILE`.  The volatility classes
are `fid::VolatilityClass { Immutable = 0x20, Leased = 0x40, Volatile =
0x80 }`, "never in a `dat::Qid` type byte" (`fid.rs:37-38`), and a test
pins the collision with Plan 9's type bits
(`port/tests/aead_fid.rs:215-229`).  DIST-04's "QTIMMUTABLE … classes" is
met by the `EXT_QID_VOLATILITY` record, not by Qid bits.  There is no
`Stat`/`Dir` struct: `StatWriter` writes stat(5) directly (`dat.rs:323-364`).

**`rfork`** (`rfork.rs`, 44 lines; it is compiled into xtask by `#[path]`,
so it may use `core` only): `RFNOLEGACY = 1 << 18` is declared (`:40`) and
pinned unsupported on both arches with the note that the phase making it
live "must change this test on purpose".  `Proc` has no flag field; the
nearest precedent is `privatemem` (`x86_64/src/proc.rs:1547`).  Enforcement
points would be `sys_bind`, `sys_mount`, `sys_unmount` and `sys_open`
(`x86_64/src/syscall.rs:672-711`, `:857-933`, `:748-814`, `:649`).

**Chan and devices.**  `Chan` (`dat.rs:105-188`) records its device as
`dev: usize` (the `DEV_*` index) plus `devno`; every device is a free
function matched on `c.dev` at about ten sites (`namec.rs:157-660`, both
arch `syscall.rs`).  The `Dev` trait is an unused skeleton.  A new device
(an attachable segment, a ring node) adds an index, a registry arm and
those arms.

**Mounts.**  Not in `namec.rs`: `Pgrp { mounts: Vec<MountPoint { from,
chain: Vec<MountEntry { to, mflag, mountid }> }> }` (`pgrp.rs:45-59`), a
point keyed by chan identity, and **already an ordered union chain** —
"MBEFORE binds (latest first), then the underlying directory, then MAFTER
binds; MREPL replaces the whole chain" (`pgrp.rs:4-7`).  `namec_walk`
consults `chain_snapshot` per component and probes the members
sequentially, first success wins (`namec.rs:255-306`), never holding the
pgrp lock across a device walk (`:179-187`).  So DIST-06 is an
acceleration of a mechanism that exists, not a new one; a route cache
must be invalidated by `Pgrp::bind`/`unmount` (`pgrp.rs:108-192`).

**`devmnt`** (`devmnt.rs`, 1446 lines) is the kernel 9P client only and
exposes no files.  `Mnt { io_r, io_w, alloc, queue, msize, version, id }`
(`:343-368`); `ChanIo` accepts `DEV_PIPE` and `DEV_SSL` only (`:268-290`);
`Dialect { Plain, Aead }` (`:453-459`); a plain answer to an aead offer is
an error ("the legacy fallback is Phase 6's gateway", `:749-751`).  There
is no `/dev/mnt/...` anywhere, and `ring_slot` is a never-used field.

**TPHT sizing** (`ds/src/tpht/flattened.rs`).  A value is `[u64; WORDS]`
inline: `WORDS = 4` is 32 bytes (a `UnionRouteEntry`), `WORDS = 8` is 64
(a `LeaseRecord`).  But `FrameStore::empty_overflow` asserts that an
overflow node divides a frame (`port/src/framestore.rs:272-276`), and nodes
at 4 or 8 words (48 and 80 bytes) do not: on frames those sizes are
home-only (a full block answers `HomeFull`).  The growing table wants word
0 to be the key and has no in-place update (`growing.rs:397-406`).
`ClientSet` is at most 24 bytes and its Roaring variant holds a pointer,
which inline words cannot.  The one production consumer is `proclog.rs`
(two words).  Clock-nibble eviction is not built (`flattened.rs:23-25`).

## 4. The network stack, and time

**What a user process can do** (`devip.rs`, `devip/*.rs`): open
`/net/udp/clone`, write ctl verbs (`announce [addr!]port`, `connect
ip!port[!r]`, `bind`, `headers`, `ttl <n>`, `tos <n>`, `addmulti`,
`remmulti` …: `devip/proto.rs:100-213`), read and write `data`.  In
`headers` mode each datagram carries a 52-byte prefix (`raddr[16]
laddr[16] ifcaddr[16] rport[2] lport[2]`), which is exactly what DIST-10
reads (`:1235-1273`).  TCP: `connect` blocks until established, refused, or
a 120 000 ms deadline; `announce` then opening `/net/tcp/N/listen` accepts
(`devip.rs:746-925`).  Bounds: 16 conversations per protocol
(`devip/conv.rs:74`), UDP buffers 8 datagrams / 64 KiB per direction,
smoltcp 4 multicast groups and 4 routes per interface.  No privileged
ports.

**Multicast.**  Transmit works and is not gated: smoltcp maps a multicast
destination straight to `01:00:5e:…` with no route or ARP
(`iface/interface/mod.rs:1084-1116`), and `ttl 2` is a ctl verb
(`proto.rs:129-153`).  Receive is blocked three ways: the driver never
negotiates `CTRL_VQ` (`port/src/virtio.rs:229-238`); the netif drops
non-broadcast group frames (`netif.rs:685-691`); devip never calls
`join_multicast_group` (smoltcp is built with its `multicast` feature:
`port/Cargo.toml:33-41`).  `addmulti` only records (`conv.rs:252-256`).

**IPv6.**  Address verbs (`add`, `try`, `add6`, `ra6`) work; UDP and TCP
over v6 are rejected by code that says the v6 leg "lands with 08-06";
there is no link-local or autoconf path (`slaac = false`,
`devip/stack.rs:459`; `add6` refuses link-local prefixes,
`devip/ipifc.rs:623-625`).  `docs/devip-contract.md:31` ("Each stack
implements IPv4 AND IPv6") overstates it.

**Kernel-internal sockets: none.**  Every entry into devip is a file call;
blocking is pid-based and pid 0 is never registered (`conv.rs:164`); "r9
has no kprocs by design" (`devip/phyadapt.rs:49`).  So `beacon` and
`discover` are user processes, and anything `#M` learns from them comes
through a file.

**Time.**  `port::smp::ticks()`: 100 Hz on x86_64 (`TICK_MS = 10`,
`q35/timer.rs:41-46`), 1000 Hz on aarch64.  `sleep(ms)` and `alarm(ms)`
exist (x86_64 converts at `syscall.rs:1973-1975`).  A periodic kernel
callback has no registration API: each arch's `tick()` calls fixed sweeps
from IRQ context (`q35/timer.rs:283-298`).  **No wall clock on x86_64**
(`devcons.rs:219-231`); aarch64 virt has an epoch clock
(`platform/virt/rtc.rs`).  The devip clock was `ticks()` read as ms on
x86_64 — fixed 2026-11-29 (`timer::millis`).

**`/srv`** (`devsrv.rs`): `create(name, OWRITE, perm)`, post a decimal fd
(a reference clone of the caller's chan; a second post errors), open by
name, list, remove (`:121-280`).  `PATHMAX` is 16 KiB.  `#M`'s
`healthy_replicas` bitmap has no file and no serialization
(`RoaringBitmap` has no byte form).

**Auth.**  The kernel has no peer authentication: the 9P2000.aead session
secret is injected behind a seam (`crypto/src/session.rs:59-60`); `mount`
rejects an auth fd (`x86_64/src/syscall.rs:872`).  Userland can: Harvey's
`hfactotum` over `p9sk1` runs in the `auth` and `services` images and the
auth gate proves it (`gates/x86_64/smoke-r9-auth.expect:364-389`).  It is
absent from the `net` image.

**The venue.**  slirp with two TCP hostfwd rules on 127.0.0.1
(`x86_64/lib/config_q35net.toml:44-52`), no UDP hostfwd, labelled
"NOT L2 truth".  Two slirp boots collide on the hostfwd pair.  The emitter
knows `slirp|tap|vmnet` only (`xtask/src/config.rs:611-650`).  The tap
bridge needs root-applied host setup and is the soak gate's only
(`nix/gates/net-doctor.sh:321-375`).  `-netdev socket` and `hubport` appear
nowhere in the repo; they need no root and are the obvious first thing to
try for two guests on one host.  Whether slirp passes multicast at all was
not probed.

## 5. Where the design text lives, and what it says

**The ids are not in `docs/`.**  Neither v3.0 document contains an
`RFC-P`, `AC-P`, `IG-P`, `IG-D` or `IG-V` id.  Every id is an entry of
`.planning/intel/constraints.md` (CON) pointing at a section of a
superseded document under `.planning/`: `r9-implementation-guide-amended-v3.md`
(IGv3), `r9-architecture-and-code-v4.md` (ACv4), `rfc-9p2000-aead.md`
(RFC), `r9-permissions-and-test-plan.md` (PT).  Precedence (CON:3): IG, then
AC, then RFC, then PT; and the two v3.0 documents in `docs/` win over all of
them where they differ.  **A numbering trap:** "Phase 6" is this phase only
in REQUIREMENTS and ROADMAP; in the v3.0 documents it is the storage engine,
and in Phase 4's records "Phase 4" was the wire phase.

**The sixteen entries**, one line each:

- RFC-P04 (CON:278): the TLV records — `EXT_DEADLINE` (8-byte ns deadline;
  the server cancels expired work without `Tflush`), `EXT_CAP_TOKEN` (32
  bytes), `EXT_QID_VOLATILITY` (class 0x20/0x40/0x80, `lease_generation` 8
  bytes, `granted_mode` 0/1/2), `EXT_STREAM_PRIO` (`priority_tier` 2 bits
  P0/P1/P2, `flow_credit` 30 bits), `EXT_OBINARY`.
- RFC-P07 (CON:293; RFC §6.2 at `rfc-9p2000-aead.md:331-394`): the four
  pairs' formats and semantics — `CURRENT_FID`, `NOFID_CURRENT =
  0xFFFFFFFE`, stop on first error with rollback and `num_completed`;
  sliding-window credit with empty-`Rstream` updates; revoke → purge or
  flush, `Rlease_ack`, the server blocks the write until all acks or the
  timeout; reclaim with an incremented epoch in `Rversion`, a 30 s grace,
  `reclaimed_fids`, and `OrphanedHandles = active_fids \ reclaimed_fids`
  freed and zeroized at window close.
- RFC-P08 (CON:295; RFC §7.1-7.2): the three classes' meanings;
  `ClientSet` inline for ≤ 4 clients in 24 bytes, Roaring beyond; a write
  lease upgrade removes the writer to get the exact revoke list.
- RFC-P09 (CON:300; RFC §10): the gateway negotiates `9P2000`, `.u`, `.e`,
  `.L`; plaintext only through pre-pinned non-pageable bounce frames;
  `RFNOLEGACY` forbids mounting, binding or walking gateway channels.
- RFC-P10 (CON:305; RFC §11, §12): the 5 s revoke timeout, then unilateral
  revoke and the client channel dropped; port 564; discovery endpoints.
- AC-P01 (CON:219): the ring bypass — `/dev/mnt/<conn>/ring`,
  `segattach(SG_SHARED, fd, va, len)`.  (Its first half, zero-copy decrypt
  on receive, is void.)
- AC-P02 (CON:224; ACv4 §5.5, listing at 1206-1216): `LeaseRecord
  #[repr(C, align(64))] { inode, generation, exclusive_owner,
  pending_revokes, volatility, mode, readers: ClientSet, _pad[16] }` in
  `FlattenedTphtShard<u64, LeaseRecord>` keyed by inode.
- AC-P03 (CON:229; ACv4 §5.9, listing 9.15 at 1743-1819): the beacon —
  **stated 192 bytes**, fields `magic[6] ("R9DSC2") version u16 nonce u64
  hostname[32] domain[32] res_class[16] res_instance[16] attributes[64]
  ip_addr[16] port u16 addr_family u8 _reserved[7]` — **which sum to 202**;
  every 5 s; IPv4 TTL 2, IPv6 TTL 4 (listing only).
- AC-P04 (CON:234; ACv4 §5.6, listing 9.8 at 1233-1291): exact Roaring
  `entry_hashes` per layer, speculative parallel `Twalk`, a 32-byte
  `UnionRouteEntry` in a quotiented TPHT with 4-bit clock-nibble aging.
- AC-P05 (CON:239): the gateway's negotiation and `K_legacy_session`.
- IG-P03 (CON:158), IG-P04 (CON:163): the packet; the resource specifier
  `Class:Instance[+Attributes]`; `/srv/{hostname}_{class}_{instance}`;
  the dial strings; the three lifecycle states and what each writes.
- IG-D10 (CON:60), IG-D13 (CON:80), IG-V01 (CON:198): Roaring's uses (the
  P0–P2 tag scheduling, deadline wheels); discovery's landing sites
  `sys/src/cmd/discover/`, `sys/src/cmd/beacon/`, and "`port/src/chan.rs`
  (`#M`)"; the test-9p legs this phase adds (compound sequencing, the
  beacon's dual-stack decode, the 30 s/5 m timing, `healthy_replicas`
  invalidation) and a KVM benchmark "9P IOPS under ring bypass".

**Undefined by every document**: the compound sub-op grammar and statuses;
`flags`, `offset`, initial credit; `block_ranges`' encoding,
`target_mode`, `client_status`; what `client_token[32]` is; how the epoch
travels in `Rversion`; who publishes `entry_hashes` and how they are
invalidated, the hash and salt, and which policy wins when two layers
answer ("earliest positive response from the highest-priority layer" names
two); what `9P2000.e` and `9P2000.L` are; whether the gateway serves
legacy clients, servers or both; the ring's layout and protocol (DIST-08's
whole design is one sentence); what a "peer node ID" is and how a daemon
tells `#M` of a transition; which identity a beacon's `hostname`/`domain`
are checked against (TM:182); and a venue for "9front interop verified".

**Open questions carried in**: W7 (the beacon's size: 192 stated, 202 by
its fields — the fields through `ip_addr` are exactly 192; the listing is
`repr(C, packed)` while the prose says 8-byte aligned; PROJ:114, STATE:124);
N5 (`Tauth` needs an authenticated key exchange in `factotum`; settled
for Phase 4 only by the seam, D-16: PROJ:131); DIST-08's placement (the
roadmapper's judgement: ROAD:161); how a Qid carries both a class and
`QTDIR` (PROJ:192); the authenticated source of `client_id`
(`04-11-SUMMARY.md:228`); provisioning the `StatelessCap` domain secret to
nodes (`04-CONTEXT.md:159`); the geometric chunk spine for slab shards
(Phase 5's D-28 context, owner design); beacon spoofing (TM:181); the
IPv6 site-local group (SITE-01, deferred).

**Disagreements and superseded statements** (26 in the research pass; the
ones that would bite a plan):

1. Beacon size 192 vs 202 (W7).
2. `RFNOLEGACY` bit 21 (old) vs 18 (CORR-04, built).
3. Volatility class in `Qid.qtype` (IGv3:179, ACv4:232, RFC:402) vs its
   own byte (D-27, `rfc-9p2000-aead.md:211`, PROJ:189).
4. `Tstream` as a data carrier (RFC:163) vs `Rstream` (RFC:396, built).
5. "32-bit stream credit" (ACv4:267) vs 2 + 30 bits (RFC:206).
6. Handle layout `fid_key/ptr/shard/epoch` (RFC:226) vs the built
   server-assigned `slot_idx/gen/shard_id/flags/epoch` (RFC:294).
7. `reclaimed_fids`/`active_fids` vs the slab's `reclaimed`/`active`.
8. `lease_generation` 8 bytes on the wire, `u32` in the record and entry.
9. Revoke "to all holding clients" (RFC:371) vs exactly the other sharers
   (RFC:442, DIST-03).
10. Two discovery groups (IG, RFC, DIST-09) vs three (ACv4:320).
11. "Listen on both stacks" vs v6 with v4 fallback (the listing).
12. Plain `9P2000` "keeps using the existing devmnt path" (WIRE-12) vs
    "the only legitimate downgrade path is the gateway" (`04-11-SUMMARY.md:230`).
13. `zeroize` plus `CLFLUSHOPT` scrubbing — eliminated by the rescope
    (COMP30:23); bounce frames zeroized survive.
14. The first halves of AC-P01 and RFC §9, "shadow frames" (RFC-P08) and
    AC-P02's vector sealing — void with cryptographic memory.
15. `0xFFFFFFFE` means both `NOFID_CURRENT` and the re-key exchange's afid
    (RFC:94 vs RFC:341; and `transport.rs:70`, `REKEY_AFID`).
16. The AC listings carry `unsafe impl PodSlot` inside `port/`, which the
    unsafe policy forbids (INGEST-CONFLICTS I5).
17. An "exact … zero false positives" filter over 32-bit hashes is exact
    only if the full key is checked after it.

## 6. The verification infrastructure

**Host.**  `cargo xtask test-9p` is a runner of `cargo test` legs (seven,
each with a scalar twin), not a protocol harness; the harness is
`AeadLink` + `E2eServer` (section 2).  Compound, stream credit, the revoke
state machine and the lifecycle (on the fake clock) are all host-testable
once the server has the arms; `E2eOpened` must learn `EXT_STREAM_PRIO` and
`EXT_QID_VOLATILITY`.  Two full devip stacks in one host test are not
possible (one global seam per process, `devip/stack.rs:549-550`); the host
shape is one node plus scripted peer frames (`devip_tests.rs:2917`,
`:3347`).

**In-guest 9P.**  `#M` is exercised by one gate, `boot-r9-smp-stress-x64`
(`ls '#M'`, eight `cat | wc -c`, two background readers).  Guest programs
mount 9P today over pipe or ssl fds: `hsrv -n -e 'hexportfs -r /boot' xprobe
/mnt/xprobe` (the services sweep), `hmntgen /mnt`, `hkeyfs -m /mnt/keys`
(cpurc), and drawterm through hostfwd.  No Harvey program can issue a new
message.  Harvey's amd64 tree has `srv`, `srvold9p`, `import`, `exportfs`,
`ramfs`, `bind`, `mntgen`, `listen`, `cpu`, and no `mount` binary (init
mounts internally).  **plan9port's `9p`, `9pserve`, `srv`, `import` and
`ramfs` are on PATH in every gate app** (`flake.nix:38-51`): plain 9P2000
clients a gateway leg can dial from the host.

**Per criterion.**

| Criterion | Direct verification today | What must be built |
|---|---|---|
| Compound script atomic | host test through `E2eServer`; in-guest via `#M` + the smp-stress CI job | the executor; the loopback arm; a way to issue it from the guest |
| Stream credit | host test on the fake clock | the credit machine; window updates |
| Lease revoke under two CPUs | host threads (as `aead_loop.rs:1106-1163`); in-guest, a third reader in the smp-stress driver | `LeaseRecord`; server push; the loopback arm |
| Zero packets on repeat reads | counters exist (`/net/ether0/stats` `in:`/`out:`, `/net/udp/stats`; host pcap) | a network-mounted file — a listener and a TCP `fversion` |
| 9front client via the gateway; `RFNOLEGACY` | plan9port's `9p` from the host as the plain client; none for 9front itself | `legacy_9p.rs`; a listener; hostfwd for 564; `RFNOLEGACY` live with enforcement; an in-guest probe |
| Beacon populates `/srv` on another node, v4 and v6 | the send side only | multicast receive; a two-guest venue; `beacon`/`discover`; UDP over v6; a UDP hostfwd |
| 30 s and 330 s lifecycle | a host state-machine test on the fake clock | a wall clock on x86_64; a period-scale boot token; `hsleep` in the image |

**CI**: runners have no KVM, no root, no multicast; the smp-stress gate
runs there under TCG at `-smp 2`.  Host 9P pins run on x86_64 and arm64.

**Time budgets**: expect drivers time out at 600 s a stage (TCG-sized);
the tick is fixed at 100 Hz (x86_64) with no scale; a lifecycle gate needs
a boot token for the periods or it runs 335 s a time.

## 7. Constraints that bind this phase

- **`port/src` diff-first is back**: Phase 5's waiver ended with the phase
  (STATE.md "Standing Owner Rules"; ROAD:161 "Edits under `port/src` need
  owner approval").  Every landing site of DIST-01 to DIST-07 and DIST-12
  is under `port/src`.
- **Unsafe policy**: `port/` per-module forbid with four floor modules
  (`globalalloc`, `mcslock`, `devip/waker`, `framestore`); a fifth needs the
  owner.  `union.rs`, `legacy_9p.rs`, a lease module: all forbidden.
- **R7**: no heap-backed TPHT store in a kernel crate; tables that grow
  come from frames.  With the frame-store node-size assert (section 3), a
  32- or 64-byte record cannot be banked on frames today.
- **Lock ranks** (`smp.rs:242-256`): allocation is forbidden under
  `NetIrq`/`Console`; the heap lock is above every lock that allocates.
- **Kernel SIMD** goes through `with_simd()`; no vector sealing.
- **IG-D03** (closed syscall table; "zero syscalls" for the extensions) is
  locked, and DIST-08's `segattach` is a syscall (slot 30, unarmed): the
  owner's decision, or DIST-08 waits for the std phase (STD-04, STD-06
  need it too).
- **IG-D13** (discovery) is "not locked; deferred to Phase 6 (W7)": to be
  settled or locked here.
- **a.out exclusively**; kernel stacks 32 KiB (the loopback nests the
  client's syscall frames).

## 8. Deferred into this phase by earlier records

A real `9P2000.aead` server end "belongs with Phase 6" (Phase 5 CONTEXT
D-28; `05-20-SUMMARY.md:203`); the real `Tauth` key exchange and the
Noise-vs-DP9IK choice (`04-CONTEXT.md:158`); the `StatelessCap` domain
secret's provisioning (`:159`); the authenticated `client_id`
(`04-11-SUMMARY.md:228`); a driver for `Session::poll(now)`
(`04-08-SUMMARY.md:216`); `ClientSet`'s per-insert cost against a large
cohort (`03-05-PLAN.md:250`, T-03-21); the union dcache's bank sizing
(`banks_for_occupancy`, Phase 5 plan 05-05); the gateway's bounce frames
in the threat model (N10's remainder, PROJ:136); the Qid class + `QTDIR`
question (PROJ:192); the geometric chunk spine for slab shards (owner
design).

## 9. What must be built first, in the order that unblocks the most

1. **Server push in `devmnt` and the new arms in the loopback** — without
   them no compound, stream, lease or reclaim test runs in a kernel, and
   the smp-stress CI job is otherwise ready to carry one.
2. **A way to issue the new messages from the guest** — a kernel self-test
   boot token on the `heapselftest=1` pattern with an `R9_REQUIRE` marker,
   or an image-schema change that stages an r9-built helper.
3. **A kernel 9P listener and a TCP-capable `fversion`** — without them no
   file is network-mounted, and "zero packets on repeat reads" and every
   two-node test are unverifiable.
4. **A two-guest venue** — `-netdev socket`/`hubport` in the emitter and a
   two-spawn driver (no root; untried), else the tap bridge.
5. **Multicast receive, and UDP over IPv6** — the ingress gate, the ether
   verb, devip's join and delivery; v6 seam keys; a UDP classifier in the
   pcap tool.
6. **The 9P client for interop and the gateway** — plan9port from the host
   first, a 9front image later; `legacy_9p.rs`; `RFNOLEGACY` live.
7. **Clocks and scale** — a wall clock on x86_64, period-scale tokens,
   `hsleep` in the test image.
8. **CI wiring** for the new legs, and a CI job for
   `boot-r9-services-x64`, the only gate that mounts a 9P server in-guest.
