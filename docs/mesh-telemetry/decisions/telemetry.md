# M0.3 Frozen Telemetry and R9MS Contract

Status: frozen M0 contract. Golden vectors live in
`docs/mesh-telemetry/fixtures/`.

## 1. R9CS0001 per-connection record (64 bytes)

Little-endian, explicit field codecs, no raw struct casts. Strict decode
rejects wrong magic, short input, trailing bytes, and reserved flag bits.

| Offset | Field | Type | Validation/semantics |
|---|---|---|---|
| `0..8` | `magic` | `[u8; 8]` | `*b"R9CS0001"` |
| `8..12` | `window_ms` | `u32 LE` | effective ring window, `0..=960`; `0` means no completed window |
| `12..16` | `flags` | `u32 LE` | typed `ConnFlags`, bits below |
| `16..24` | `rx_bps` | `u64 LE` | rolling ingress bytes/s |
| `24..32` | `tx_bps` | `u64 LE` | rolling egress bytes/s |
| `32..40` | `total_rx_bytes` | `u64 LE` | monotonic/saturating cumulative |
| `40..48` | `total_tx_bytes` | `u64 LE` | monotonic/saturating cumulative |
| `48..52` | `srtt_us` | `u32 LE` | smoothed RTT microseconds |
| `52..56` | `rttvar_us` | `u32 LE` | RTT variance microseconds |
| `56..60` | `min_rtt_us` | `u32 LE` | 16 s epoch minimum RTT |
| `60..64` | `inflight_bytes` | `u32 LE` | unacknowledged tracked bytes |

`ConnFlags` bits: `0x01 CONTROL_ACTIVE`, `0x02 METADATA_ACTIVE`,
`0x04 BULK_ACTIVE`, `0x08 SOFT_MOUNT`, `0x10 DEGRADED`, `0x20 REKEYING`,
`0x40 RELAY_HOP`, `0x80 RBAC_SHAPING`. Bits `0x100..` are reserved and must be
zero. R9CS carries no `drops` field; decode/re-encode never invents drop counts.

Text parity: `version 1`, `window_ms`, `flags` as `0x%08x`, `rx_bps`, `tx_bps`,
`total_rx`, `total_tx`, `srtt_us`, `rttvar_us`, `min_rtt_us`,
`inflight_bytes`, and `drops` (which for a single-conversation ASCII view is
the authenticated deadline-drop total exposed by the source, `0` only when the
source truly has no authenticated drops).

## 2. R9MS v1 aggregate record (96 bytes)

The normative field order is frozen in `fixtures/r9ms-v1-golden.json`:

| Bytes | Field | Type | Rule |
|---|---|---|---|
| `0..4` | `magic` | `[u8; 4]` | `*b"R9MS"` |
| `4..8` | `conv_id` | `u32 LE` | local conversation index |
| `8..24` | `peer_node_id` | `[u8; 16]` | BLAKE3-128 mesh node id |
| `24..28` | `owner_uid` | `u32 LE` | owner kind mapping below |
| `28` | `auth_tier` | `u8` | owner kind mapping below |
| `29` | `active_lanes` | `u8` | bits `0x01/0x02/0x04`; other bits rejected |
| `30..32` | `state_flags` | `u16 LE` | typed `EdgeFlags`, table below |
| `32..36` | `window_ms` | `u32 LE` | `0..=960` |
| `36..38` | `hop_count_est` | `u16 LE` | observed route hops, `>=1` for active edges |
| `38` | `feedback_scale_q8` | `u8` | authoritative server Anon anchor; structural decode accepts every byte, current v1 semantic validation requires `13..=255` |
| `39` | `pad0` | `u8` | must be `0x00` |
| `40..48` | `rx_bps` | `u64 LE` | rolling throughput |
| `48..56` | `tx_bps` | `u64 LE` | rolling throughput |
| `56..64` | `total_rx_bytes` | `u64 LE` | cumulative |
| `64..72` | `total_tx_bytes` | `u64 LE` | cumulative |
| `72..76` | `srtt_us` | `u32 LE` | smoothed RTT |
| `76..80` | `rttvar_us` | `u32 LE` | jitter variance |
| `80..84` | `min_rtt_us` | `u32 LE` | epoch baseline |
| `84..88` | `inflight_bytes` | `u32 LE` | unacknowledged bytes |
| `88..92` | `drop_count` | `u32 LE` | cumulative authenticated deadline drops, saturated at `u32::MAX` from the internal `u64` |
| `92..96` | `policy_seq` | `u32 LE` | checked narrow encoding of the authoritative `u64`; encode returns `PolicySeqOverflow` above `u32::MAX` |

`EdgeFlags` (`state_flags`): `0x0001 SOFT_MOUNT`, `0x0002 DEGRADED`,
`0x0004 REKEYING`, `0x0008 RELAY_HOP`, `0x0010 RBAC_SHAPING`; bits `0x0020..`
are reserved and rejected. Connection activity bits (`ConnFlags` 0x01/0x02/0x04)
are not edge flags; typed conversion explicitly maps only overlapping flags and
never converts a degraded bit into a shaping bit (or vice versa).

### Typed flag translation

- `ConnFlags::to_edge_overlap(self) -> EdgeFlags` maps only `SOFT_MOUNT`,
  `DEGRADED`, `REKEYING`, `RELAY_HOP`, and `RBAC_SHAPING` from their exact
  connection bit positions to their exact edge bit positions. Connection
  activity bits are dropped by name, not by bit position.
- `EdgeFlags::to_conn_overlap(self) -> ConnFlags` performs the exact inverse on
  the shared named bits. R9CS has no `RBAC_SHAPING` wire bit mismatch: its
  bit 7 (`0x80`) is the same named shaping bit, while edge shaping is `0x0010`.
- Strict decoders for each format reject reserved bits independently, so a
  bit that is reserved in one format cannot be interpreted as a flag in the
  other.

### Owner identity and sentinels

Internal representation is structured:

```rust
pub enum OwnerKind {
    Anonymous,                 // actual anonymous principal
    DomainMember { uid: u32 }, // verified native domain UID < 0x8000_0000
    Federated { uid: u32 },    // verified federated UID >= 0x8000_0000, != ANON_UID
    SystemPool,                // shared kernel/system-owned pool
}
```

Wire mapping for R9MS v1:

| OwnerKind | `auth_tier` | `owner_uid` | Rule |
|---|---|---|---|
| `Anonymous` | `0` | `0xFFFF_FFFF` (`ANON_UID`) | actual anonymous/shared Tier-0 |
| `Federated{uid}` | `1` | `uid` | `uid >= 0x8000_0000`, `!= ANON_UID` |
| `DomainMember{uid}` | `2` | `uid` | `uid < 0x8000_0000`, not a sentinel |
| `SystemPool` | `0xFF` | `0` | shared system pool; grants no implicit permission |
| reserved | `3..=0xFE` | — | rejected on decode |

Decode rules: tier 0 requires `owner_uid == ANON_UID`; tier 1 requires
federated UID range and not `ANON_UID`; tier 2 requires `< 0x8000_0000`; tier
`0xFF` requires `owner_uid == 0`. No real/federated UID becomes a sentinel.

### Drop accounting and security separation

- A "drop" is only an authenticated event (authenticated `EXT_DEADLINE`
  expiry or authenticated loss/reconciliation) that the rate ring has
  classified as an authenticated deadline drop. Cumulative internal counters
  are `u64` (saturating).
- MAC failures, replay rejections, malformed packets, and forged route headers
  increment a separate `security_rejects_total` counter and **never** alter the
  authenticated drop window, class multipliers, shaping flag/Q8 anchor, or
  route congestion admission.
- Recent authenticated-drop windows are computed from the ring's rolling
  64 ms buckets over the 960 ms feedback window (including the active bucket so
  a drop at `now` takes effect immediately); cumulative wire `drop_count` maps
  `auth_drops_total.min(u32::MAX)`.

### Strict pagination and snapshots

- The aggregate table is a sequence of complete 96-byte records in stable
  ascending `(peer_node_id, conv_id)` order, filtered by one captured policy
  generation (`RBAC` evaluate per row). Authorization for directory
  walk/stat/listing and aggregate rows is evaluated under the same snapshot
  generation; unauthorized rows never leak through counts, gaps, or text.
- Offset is a byte offset and must be a multiple of 96; unaligned offsets
  return `InvalidOffset`.
- `count < 96` returns `ShortBuffer` (never fake EOF) unless the operation is a
  zero-length probe accepted by the host API; a valid `count >= 96` at offset
  0 on an empty authorized table returns 0 bytes (true EOF).
- For `count >= 96`, the response contains at most `floor(count/96) * 96`
  bytes and never splits a record.
- Snapshot generation: a per-open snapshot token captures the captured policy
  generation, row-set generation, and ordered authorized rows (hard cap: 4096
  rows / 393,216 bytes). Offset 0 starts/replaces the snapshot. Reads at
  offset > 0 resume that same token only if the policy/row generation is
  unchanged; if RBAC policy or membership/row set changed, the token is
  invalidated and the server returns `StaleSnapshot` (the client restarts at
  offset 0). This prevents duplicates/omissions while allowing volatile fresh
  reads: volatility means no page cache and fresh offset-0 snapshots, not
  mixing generations within one pagination pass.
- Text and binary views expose identical fields/values from the same snapshot
  generation. Each text line includes at least: `conv`, `peer`, `owner_uid`,
  `auth_tier`, `lanes`, `flags`, `window_ms`, `hop_count`, `rx_bps`, `tx_bps`,
  `total_rx`, `total_tx`, `srtt_us`, `rttvar_us`, `min_rtt_us`, `inflight`,
  `drops`, `policy_seq`, `scale_q8`, `shaping`.

### R9CS/R9MS flag asymmetry

R9CS connection flags include activity bits and has no drops field; R9MS edge
flags have no activity bits and includes drops. Decode never infers the missing
fields. In particular a degraded R9CS bit stays degraded and never becomes
`RBAC_SHAPING`.

## 3. Q8 anchor and four-class reconstruction

- Authoritative server Anon anchor encoding (nearest, ties upward):

```text
q8 = min(255, (base_fp10[3] * 255 + 512) / 1024)
```

Canonical vectors: `51 -> 13`, `154 -> 38`, `256 -> 64`, `768 -> 191`,
`1024 -> 255`.
- Structural R9MS decode accepts any `u8` at byte 38; semantic v1 validation
  requires the current range `13..=255`. `0..=12` are reserved future values
  and are rejected by semantic validation, never clamped silently.
- Q8 is lossy and is never inverted to manufacture exact FP10 values for
  Member, Roads, or Anon. Raw ring metrics plus the 960 ms authenticated-drop
  delta drive the shared deterministic four-class curve; the server Q8 anchor
  validates shaping and can select a conservative anchor/floor when server and
  client windows differ.
- Cold links (`srtt_us == 0`) apply the server anchor rather than returning
  unity early when the anchor indicates shaping; without an anchor they report
  nominal cold.
- `prev_drop_count = None` means unknown, not zero. Provenance is explicit:

```rust
pub enum ReconstructionProvenance {
    Synchronized,        // coherent feedback record + matching local baseline/tick/algorithm
    ColdAnchored,        // no RTT yet; conservative use of server Q8 anchor
    UnknownDrops,        // no per-reporter baseline for drop_count
    Stale,               // sample/reporter generation older than current poll/policy state
    ConservativeAnchor,  // R9MS v1 curve reconciled with authoritative server Q8 anchor
}
```

- Baselines and policy sequence tracking are per `(reporter_node_id,
  conv_id)` and per reporter respectively; there is no global previous-drop or
  global maximum policy sequence.
- For R9MS v1 the UI reports explicit provenance (`ConservativeAnchor` or
  `UnknownDrops`/`ColdAnchored`/`Stale` as applicable) and never claims
  bit-exact live reconstruction. Bit-exact acceptance requires the coherent
  feedback record below with matching tick, algorithm version, baseline, and
  window.

## 4. Coherent feedback record v1 (optional versioned negotiation)

No 9P envelope change. The optional record is advertised by the presence of
the volatile binary-only files (QIDs allocated nonconflictingly after the
baseline entries in the real `mesh.rs` device):

- `/net/mesh/feedback` — aggregate sequence of 144-byte `R9CF0001` records
- `/net/mesh/<conv>/feedback` — single 144-byte record for one conversation

Opening with `EXT_OBINARY` succeeds only if the server implements the record;
ASCII reads are rejected or return an explicit unsupported text error. A
client walks/opens optimistically and falls back to R9MS v1 when absent,
without retrying on every frame. All records are volatile (`0x80`), granted
mode zero, unpadded, and use the same whole-record pagination discipline as
R9MS (144-byte alignment, `count < 144` = `ShortBuffer`).

`R9CF0001` layout (144 bytes, little-endian):

| Bytes | Field | Type | Rule |
|---|---|---|---|
| `0..8` | `magic` | `[u8; 8]` | `*b"R9CF0001"` |
| `8..10` | `version` | `u16 LE` | `1` |
| `10..12` | `algorithm_version` | `u16 LE` | `1` (frozen feedback curve version) |
| `12..14` | `flags` | `u16 LE` | bit 0 `HEAVY_CONGESTION`, bit 1 `SHAPING_ACTIVE`; other bits rejected |
| `14..16` | `reserved0` | `u16 LE` | zero |
| `16..20` | `conv_id` | `u32 LE` | conversation index |
| `20..24` | `window_ms` | `u32 LE` | 0..=960 |
| `24..40` | `peer_node_id` | `[u8; 16]` | same identity bytes as R9MS |
| `40..44` | `owner_uid` | `u32 LE` | same owner validation as R9MS |
| `44` | `auth_tier` | `u8` | same owner validation as R9MS |
| `45` | `active_lanes` | `u8` | same lane mask as R9MS |
| `46..48` | `reserved1` | `u16 LE` | zero |
| `48..56` | `policy_seq` | `u64 LE` | full authoritative policy generation |
| `56..64` | `feedback_tick` | `u64 LE` | 64 ms ring tick (`now_ms >> 6`) of publication |
| `64..72` | `published_generation` | `u64 LE` | monotonic cache publication generation |
| `72..80` | `window_start_ms` | `u64 LE` | inclusive start of measured drop/rate window |
| `80..88` | `window_end_ms` | `u64 LE` | exclusive end of measured window (`>= start`) |
| `88..92` | `srtt_us` | `u32 LE` | raw ring metric used by the publisher |
| `92..96` | `rttvar_us` | `u32 LE` | raw ring metric |
| `96..100` | `min_rtt_us` | `u32 LE` | raw ring metric |
| `100..104` | `inflight_bytes` | `u32 LE` | raw ring metric |
| `104..108` | `prev_drop_count` | `u32 LE` | exact previous authenticated drop baseline used |
| `108..112` | `window_drop_count` | `u32 LE` | exact authenticated drops in measured window used |
| `112..120` | `total_auth_drops` | `u64 LE` | cumulative authenticated deadline drops |
| `120..128` | `total_security_rejects` | `u64 LE` | cumulative separate security rejections |
| `128..136` | `base_fp10` | `4 x u16 LE` | published `[Critical, Member, Roads, Anon]` |
| `136..144` | `elastic_fp10` | `4 x u16 LE` | published elastic multipliers |

Rules: `published_generation` strictly increases per conversation; duplicate or
older generations are discarded. A client that has the same algorithm version
and feeds the exact raw metric/drop inputs with the recorded tick and baseline
must compute byte-identical base/elastic scales through the shared pure
function; this is the only accepted bit-exact live reconstruction path. Record
publication is coherent with the cache publication protocol in
`decisions/concurrency.md`.

## 5. Golden fixture inventory

- `fixtures/r9cs-v1-golden.json` — valid binary hex, text parity, malformed
  vectors.
- `fixtures/r9ms-v1-golden.json` — valid binary hex, identity rows, text
  parity, malformed vectors, pagination cases.
- `fixtures/q8-v1-golden.json` — canonical nearest/ties-up vectors and
  semantic range cases.
- `fixtures/r9cf-v1-golden.json` — coherent feedback record hex and malformed
  vectors.
- `fixtures/four-class-v1-golden.json` — synchronized curve sweeps, cold
  anchor, unknown drop, security-flood isolation cases.
