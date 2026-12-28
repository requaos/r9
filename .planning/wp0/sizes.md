# WP0 — canonical sizes, offsets, and fragmentation budgets

Date: 2026-12-28. Authoritative inputs: `.planning/CANONICAL-MESH-RBAC-PLAN.md`
(WP0 hard design problem 4, Appendix A), `.planning/desktop-milestone/IDENTITY-WIRE.md`,
`ds/IDSET64.md`, and the source files inspected in this worktree. Production code was not
edited.

All integers are unsigned little-endian. Ranges are `start..end` byte offsets, end exclusive.
Every canonical magic below is a proposal for the WP0 contract; no production decoder accepts
it yet.

## 1. Magic/name changes and width impact

| Object | Old identifier | Canonical proposal | Width | Size/offset impact |
|---|---|---|---:|---|
| Id set | `R9IDSET1` | `R9IDSET\0` | 8 | **None**: 8→8 bytes. Frame lengths, all enclosing offsets, and every maximum are unchanged. Frame bytes, commitments, digests and signatures change. |
| Certificate | `R9MC` + version byte `2` at 4 | `R9MC` + reserved-zero byte 4 | 4 | None: 256-byte cert, 192-byte TBS unchanged. |
| Credential | `R9CRED02` | `R9CRED\0\0` | 8 | None. |
| CRL | `R9CRL002` | `R9CRL\0\0\0` | 8 | None: 176-byte header, 112-byte TBS unchanged. |
| Grant | `R9GRANT2` | `R9GRANT\0` | 8 | None: 144-byte prefix unchanged. |
| Login | `R9LOGIN3` | `R9LOGIN\0` | 8 | None: 128-byte header unchanged. |
| Enrollment | `R9ENROL2` | `R9ENROL\0` | 8 | None: 96-byte header unchanged. |
| QR | `R9QR2` | `R9QR\0` | 5 | None: 5→5 bytes. |
| Proof of possession | `R9POP002` | `R9POP\0\0\0` | 8 | None: 100 bytes unchanged. |
| RBAC policy | `R9RBAC02` | `R9RBAC\0\0` | 8 | Header/record changes are the unified-schema redesign (§9), not the magic width. Version field at 8..10 becomes reserved zero. |
| RBAC directory prefix | `R9GROUP1` | `R9GROUP\0` | 8 | None: 56-byte arena prefix unchanged. |
| Quota extension | `R9QE0001` | `R9QUOTA\0` | 8 | None for the 32-byte quota header; widened binding is §9. |
| Directory signature | `R9US` + version `2` at 4 | `R9US` + reserved-zero byte 4 | 4 | None: 160-byte header, 96-byte TBS unchanged. |
| Beacon | `R9MSH1` (6) + version u16 (2) | `R9MSH\0\0\0` | 8 | Replaces 6+2 bytes at 0..8; fixed signed prefix stays 144. Frame changes from fixed 208 to bounded variable 240..1192 (§8). |
| Vault | `R9VAULT\n` | `R9VAULT\0` | 8 | None: header 54 bytes; byte 8 becomes reserved zero. |
| Snapshot | `R9PSNAP1` | `R9PSNAP\0` | 8 | None: 64-byte header; version at 8..10 becomes reserved zero; only identity-bearing layout accepted (§7). |
| Raw transport hello | `r9mesh1\0`, `r9mesh2\0` | `r9mesh\0\0` (or canonical unversioned 8-byte magic) | 8 | Magic width unchanged; framing replaces chained u16 with u32 (§5). |
| Enrollment URI | `r9enroll://v2/` (14) | `r9enroll://` (11) | -3 | Text prefix shortens; raw QR allowance grows 489→491 bytes (§6). |

Domain labels are unversioned but stay purpose-separated. Proposed canonical labels:
`r9 mesh cert\0`, `r9 mesh crl\0`, `r9 mesh users sig\0`, `r9 mesh beacon sig\0`,
`r9 mesh grant\0`, `r9 mesh pop\0`, `r9 rbac hdr sig\0`, `r9 rbac body\0`,
`r9 rbac scope\0`, `r9 enrollment file\0`. Existing already-unversioned labels
(`r9 mesh groups\0`, `r9 mesh node id`, `r9 mesh authdom`, `r9 mesh auth key`,
`r9 noise aead`, `9P2000.aead/factotum`) remain. Storage names `mesh_id_v2`,
`r9-vault-v1*` become unversioned `mesh_id`, `r9-vault*`-family names; this changes
protected line syntax, not companion binary length.

**Confirmed:** `R9IDSET1` → `R9IDSET\0` is 8 bytes → 8 bytes. It changes every exact set
frame byte and therefore every group commitment/body digest/signature that covers one, but
adds **zero** bytes to any enclosing object. The only actual layout/size changes are the
bounded-variable beacon (§8), unified RBAC (§9), and the shortened URI prefix (§6).

## 2. `R9IDSET` frame and independent set budgets

Frame header 32 bytes: `0..8` magic, `8..16` `frame_bytes:u64`, `16..24` `bucket_count:u64`,
`24..32` `cardinality:u64`. Bucket header 8: `0..4 high32:u32`, `4..8 container_count:u32`.
Container header 8: `0..2 middle16:u16`, `2 kind:u8`, `3 reserved=0`, `4..6
cardinality_minus_one:u16`, `6..8 payload_bytes:u16`; payload is canonical array (`2n`,
n≤4096), run (`4r`), or bitmap (8192). Unique empty frame is 32 bytes (`frame_bytes=32`,
bucket/container/cardinality all zero). Smallest nonempty frame is 50 bytes (singleton array);
payload never exceeds 8192 bytes. No frame length changes from the magic rename.

Charge formula: `charge = frame_bytes + 64 × buckets + 128 × containers`, computed in at
least `u32`/checked `usize`. Limits are **independent per set** and **cumulative** across all
sets in one enclosing object; `decode_charged` subtracts only after a complete valid decode.

| Profile | Bytes | Buckets | Containers | Members | Charge |
|---|---:|---:|---:|---:|---:|
| One membership/credential/CRL/RBAC set | 65,536 | 2,048 | 4,096 | 1,048,576 | 720,896 (704 KiB) |
| CRL or RBAC aggregate per object | 16,777,216 | 262,144 | 524,288 | 4,294,967,296 | 100,663,296 (96 MiB) |
| Beacon group set (§8) | 984 | 52 | 94 | 1,048,576 | 16,384 (16 KiB) |
| Empty set (any profile) | 32 | 0 | 0 | 0 | 32 |

704 KiB check: `65,536 + 64×2,048 + 128×4,096 = 65,536 + 131,072 + 524,288 = 720,896`.
96 MiB check: `16,777,216 + 64×262,144 + 128×524,288 = 16,777,216 + 16,777,216 + 67,108,864
= 100,663,296`. Decode preflight: header, `frame_bytes == slice.len()`, limits,
`bucket_count ≤ cardinality`, `bucket_count ≤ (frame_bytes-32)/18`; per bucket/container
remaining minimum space and cumulative counters; exact end at `frame_bytes`; every
conversion to `usize` checked before indexing/allocation.

## 3. Certificate and bundled credential

`R9MC` is fixed 256 bytes; TBS = bytes `0..192`, signature `192..256` (64 bytes).
Signed input is `r9 mesh cert\0` (13) + 192 = **205 bytes** (within Ed25519 backend's 256-byte
stack buffer). Fields: `0..4` magic `R9MC`; `4` reserved `0`; `5` role flags (`NODE=1`,
`NODE|USER=3`, `AUTHORITY=4`); `6..8` issuer KID; `8..10` subject KID (authority only);
`10..12` valid_from; `12..14` expires; `14..16` reserved zero; `16..32` domain hash;
`32..48` issuer ID; `48..56` serial; `56..64` UID (0 for non-user); `64..80` node ID;
`80..112` static X25519 public key; `112..144` group commitment =
`BLAKE3("r9 mesh groups\0" || domain[16] || exact set frame)` (changes value only);
`144..160` delegated subject issuer ID; `160..192` Ed25519 public key; `192..256` signature.

Bundled pair is `R9MC[256] || R9IDSET[min 32 .. max 65,536]`: min **288**, max **65,792**.

Credential `R9CRED\0\0`: 16-byte header: `0..8` magic, `8..12` total `u32`, `12` count `u8`
(1 or 2), `13..16` zero `[3]`. Then `count` pairs, no placeholder slots or trailing bytes.
Each set length is read from its own frame header at pair offset `8..16`.

| Object | Formula | Min | Max |
|---|---|---:|---:|
| Direct credential (`count=1`) | `16 + 256 + set` | **304** (`16+256+32`) | **65,808** (`16+256+65,536`) |
| Delegated credential (`count=2`) | `16 + 2×(256 + set)` | **592** (`16+2×288`) | **131,600** (`16+2×65,792`) |
| All credentials | — | **304** | **131,600** |

## 4. Revocation (`R9CRL`)

Header 176 bytes (same widths, magic/version replaced; reserved bytes enforced zero):
`0..8` magic; `8..12` total bytes `u32`; `12..14` signing KID `u16`; `14..16` reserved;
`16..32` domain hash; `32..48` signing issuer ID; `48..56` domain CRL sequence `u64`;
`56..58` min valid-from epoch; `58..60` current epoch; `60..64` issuer entry count `u32`;
`64..68` UID frame bytes `u32`; `68..80` reserved `[12]`; `80..112` body BLAKE3-256;
`112..176` Ed25519 signature. Signed input = `r9 mesh crl\0` (12) + 112 = **124 bytes**.
Body: one UID set frame (`32..65,536` under per-set cap), then `count` entries
`issuer_id[16] || nonempty serial frame[50..65,536]`; strictly increasing issuer IDs, count
≤ 4,096; UID frame may be empty (32), serial frame cannot be empty or contain serial 0.
Minimal total with no entries: `176 + 32 = 208`; min with one entry: `176+32+16+50 = 274`.

Maximum total (per-set cap applies to each frame; aggregate shared across UID + all issuer
frames):

```
176 + 16×4,096 + 16,777,216 = 176 + 65,536 + 16,777,216 = 16,842,928
```

`crl_total_len` preflights magic, total, count≤4096, uid_len≤per-set, total≤16,842,928,
frames=total-(176+16×count)≤16,777,216, uid_len≥32 and nonempty frames check
`frames ≥ uid_len + count×50` with checked arithmetic. Aggregate set budgets from §2 apply
to the cumulative decode (bytes 16,777,216; buckets 262,144; containers 524,288; members
4,294,967,296; charge 100,663,296).

## 5. Grant, Noise, raw/9P/Factotum framing

### Grant (`R9GRANT\0`)

144-byte prefix + exactly one effective `R9IDSET` frame. Prefix: `0..8` magic; `8..12` total
`u32`; `12` leaf flags; `13` reserved zero; `14..16` server epoch; `16..32` origin domain;
`32..48` issuer ID; `48..56` serial `u64`; `56..64` UID slot `u64`; `64..80` policy domain;
`80..112` effective group commitment (policy domain, exact set bytes); `112..144` capability
token. Effective set frame `144..144+set_len`.

```
grant_min = 144 + 32 = 176;  grant_max = 144 + 65,536 = 65,680
```

### Noise messages

| Message | Formula | Min | Max |
|---|---|---:|---:|
| Msg1 | `96 IK first + 16 metadata + credential + 32 AEAD tag = 144 + cred` | **448** (`144+304`) | **131,744** (`144+131,600`) |
| Msg2 | `32 ephemeral + 32 AEAD tag + grant = 64 + grant` | **240** (`64+176`) | **65,744** (`64+65,680`) |
| ClientDone | fixed shared 80 (`32 secret + 32 token + 16 node`) | **80** | **80** |
| ServerDone | `80 + grant + credential` | **560** (`80+176+304`) | **197,360** (`80+65,680+131,600`) |

Msg1 and Msg2 both exceed `u16::MAX` at maximum; no `u16` length may carry them. Client
result `done` remains 80 bytes; server result preserves the complete grant and peer
credential (no old 107-byte truncation/text expansion).

### Raw transport

Proposed framing: 8-byte magic, `aname[s] uname[s] msg1_len:u32 || msg1`, where `s = u16 LE
len + bytes`, each string len ≤ 256 (`8..0x108` bytes each). Min with empty names:
`8+2×2+4+448 = 464`; with nonempty names: 468. Max: `8 + 2×(2+256) + 4 + 131,744 =
132,272`. Successful server reply: status `0x00` + `msg2_len:u32 || msg2`; min
`1+4+240 = 245`, max `1+4+65,744 = 65,749`. Refusal remains `0x01 + reason[s]` (max
`1+2+256 = 259`). All framing bytes enter the transcript. Both max messages need `u32`
lengths. On 9P auth fids, the transferred stream is `u32 total_message_bytes || message`
(max: Msg1 131,748, Msg2 65,748, ClientDone 84, ServerDone 197,364); it must stream over
contiguous offset operations respecting negotiated `msize` minus actual 9P framing, with
gaps/overlaps/restarts/excess/phase changes rejected and state discarded on
clunk/abort/timeout.

### Factotum RPC segmentation

`MAX_RPC = 4096`; `rpc_write` rejects `data.len() >= 4096` (request max **4095** bytes);
RPC read/reply buffer max **4096** bytes; `MAX_PART = 4000` payload bytes per part.
Request part `part ` (5) + total `u32` + offset `u32` + payload = 13-byte header + payload
(max wire part 4,013 ≤ 4,095). Reply `ok part ` (8) + 8 + payload = 16-byte header +
payload (max 4,016 ≤ 4,096). For negotiated `limit L ≤ 4096`, payload capacity =
`min(4000, L - header)` (L must be ≥64 and > header); request/reply are checked with
strict progress offset `== bytes_received`, one bounded in-flight message per direction,
complete validated body before `done`.

Fragment counts at 4,000 payload bytes: `ceil(N / 4000)` (checked). Result:
Msg1 33 (`32×4000+3744`), Msg2 17 (`16×4000+1744`), ClientDone 1, ServerDone 50
(`49×4000+1360`). All totals/offsets fit `u32`; complete message is assembled only after
declared total validation. Factotum internal login uses the same segmented path, including
the typed server result.

## 6. Enrollment bundle, QR, and raw URI

`R9ENROL\0` header 96 bytes: `0..8` magic; `8..12` total `u32`; `12..14` flags `u16`
(bit 0 wrapped PSK, rest zero); `14..16` root KID; `16..18` epoch; `18..20` PoP TTL;
`20..24` user credential length `u32`; `24..28` gateway credential length `u32`;
`28..32` reserved zero `[4]`; `32..48` domain; `48..64` root issuer ID; `64..96` root
Ed25519 verification key. Then user credential, gateway credential, optional 32-byte
wrapped field.

```
min (both direct, no wrapped) = 96 + 2×304 = 704
min (wrapped)                 = 736
max (both delegated, wrapped) = 96 + 2×131,600 + 32 = 263,328
max without wrapped           = 263,296
```

`R9POP\0\0\0` confirmation is fixed **100 bytes**: `8 magic + 16 domain + 16 issuer + 8
serial + 8 uid + 2 epoch + 6 zero + 16 node + 20 confirmation`; confirmation covers the
first 80 bytes under the canonical PoP label.

QR remains ISO version 20 ECC-M, `MAX_URI_LEN = 666` (unchanged non-goal). Proposed prefix
`r9enroll://` is 11 bytes, leaving 655 base64url characters = unpadded base64 of at most
**491 raw bytes** (`ceil(4×491/3)=655`; 492 needs 656). Current prefix `r9enroll://v2/`
(14) gave 652 chars / 489 raw bytes. Use `MAX_QR_LEN=491` and enforce both raw ≤491 and
URI length ≤666 (URI length = `11 + ceil(4×raw/3)`). Raw QR starts
`R9QR\0[5] | kind:u8 | root_kid:u16 | root_id[16] | root_key[32]` = 56 bytes:
- kind 1 (online): `domain:s8 | gateway_node[16] | gateway_x25519[32] | token[32] |
  gateway:s8 | enroll_endpoint:s8`; raw = `139 + D + G + E`, each length 1..255; min 142,
  max 491 under combined check.
- kind 2 (offline): `domain:s8 | gateway:s8 | file_bytes:u32 |
  BLAKE3("r9 enrollment file\0" || exact_file)[32]`; raw = `94 + D + G`; min 96; the file
  itself is `R9ENROL` bundle 704..263,328 bytes and is never embedded/truncated/multi-frame.
Legacy `R9EB1` 500/532 + optional 32 is rejected.

## 7. Directory, login, and migration snapshot

`R9US` directory signature header 160 bytes: `0..4` magic; `4` reserved zero; `5` reserved
zero; `6..8` KID; `8..16` sequence; `16..32` domain; `32..48` issuer ID; `48..52` body
length; `52..64` reserved; `64..96` BLAKE3 body digest; `96..160` signature. Signed input =
`r9 mesh users sig\0` (18) + 96 = **114 bytes**. Body max 1,048,576, rows ≤65,536, line
≤4,096; whole object max `160 + 1,048,576 = 1,048,736`.

`R9LOGIN\0` header 128 bytes: `0..8` magic; `8..12` total `u32`; `12..16` credential bytes
`u32`; `16..32` origin/leaf domain; `32..48` issuer ID; `48..56` serial; `56..64` uid;
`64..80` SID; `80..112` effective commitment; `112..128` policy domain; then complete
credential and effective set.

```
login_min = 128 + 304 + 32 = 464
login_max = 128 + 131,600 + 65,536 = 197,264
```

`R9PSNAP\0` header remains 64 bytes: `0..8` magic; `8..10` reserved zero (was version);
`10..12` arch; `12..16` proc_sec_flags; `16..20` pid; `20..22` thread_count; `22..28`
reserved zero; `28..32` ureg_blob_bytes; `32..36` ns_blob_bytes; `36..40` fd_count;
`40..44` ns_mount_count; `44..48` identity_block_len `u32`; `48..64` reserved zero.
Only the identity-bearing layout is accepted: identity_block_len must be
`464..=197,264` and equal the trailing block length; zero-length/anonymous/old v1/v2/v3
layouts reject. `stream_len = 64 + ureg_blob_bytes + fd_count×64 + ns_blob_bytes` (checked
`u64`), total = `stream_len + identity_block_len` checked ≤ **1,048,552**. At maximum
identity block, remaining for header + process data = `1,048,552 - 197,264 = 851,288`
bytes. No 1 MiB stack buffer.

## 8. Canonical `MeshBeacon` (bounded variable group set)

Model chosen for WP0 sizing: fixed 144-byte signed prefix + one canonical `R9IDSET` group
frame (present even when empty) + 64-byte Ed25519 signature. Full certificate reference is
embedded; no mask/truncation/hash substitution. Magic `R9MSH\0\0\0` replaces old 6-byte
magic + version in the same bytes 0..8.

Fixed TBS prefix 144 bytes:

| Offsets | Field |
|---|---|
| `0..8` | magic `R9MSH\0\0\0` |
| `8..10` | beacon_epoch `u16` |
| `10..18` | nonce `u64` |
| `18..34` | node_id `[16]` |
| `34..50` | domain_hash `[16]` |
| `50..66` | res_class `[16]` |
| `66..82` | res_instance `[16]` |
| `82..98` | certificate_ref.domain `[16]` |
| `98..114` | certificate_ref.issuer_id `[16]` |
| `114..122` | certificate_ref.serial `u64` |
| `122` | addr_family `u8` |
| `123` | hop_limit `u8` |
| `124..126` | port `u16` |
| `126..142` | net_addr `[16]` |
| `142..144` | reserved zero `[2]` |

Set frame begins at TBS offset **144**; its own `frame_bytes` word at frame offset
`152..160` must equal `frame_len - 208`. TBS = `frame[0..frame_len-64]`; signature at
`144+set_len..208+set_len`, over `r9 mesh beacon sig\0` (19) + TBS. Min set 32 → TBS 176,
frame **240**. Proposed beacon set limit **984 bytes** (`bytes=984, buckets=52,
containers=94, members=1,048,576, charge=16,384`):
- buckets cap `(984-32)/18 = 52`; containers cap `(984-32-8)/10 = 94`;
- independent-charge upper bound `984 + 64×52 + 128×94 = 16,344 < 16,384`;
- max TBS `144+984 = 1,128`; max frame `208+984 = 1,192`;
- with 40-byte outer `MeshRouteHeader`: `40+1,192 = 1,232`, exactly IPv6 minimum MTU
  `1280 - 40 - 8`, so no IP fragmentation on IPv6 minimum path or 1500-byte IPv4/IPv6.
UDP/overlay receive buffers must hold at least **1,232** bytes (recommend 2,048); relay
limits and duplicate suppression `(node_id, nonce)` apply to exact signed/re-emitted frame
bytes, outer shim/hop counter unchanged. A valid credential whose set exceeds beacon limits
or is noncanonical makes beacon encode fail (`Limit`) and discovery reject the frame; never
shrink/truncate it; post-discovery Noise/service authorization remains separate.

Operational check: max beacon signing input is `19 + 1,128 = 1,147` bytes. The current
`DalekEd25519` backend has `SIGNED_MESSAGE_MAX = 256` stack buffer and would reject it;
the canonical beacon signer/verifier must use a checked heap/bounded buffer or streaming
Ed25519 over the variable TBS, never a fixed 256-byte stack input. Factotum beacon RPC raw
writes are 1,128 (sign) and 1,192 (verify), both fit a single 4,096-byte RPC without
segmentation.

## 9. Unified RBAC image and arena budgets

Canonical `R9RBAC\0\0` header **192 bytes** (same length as membership profile, replacing
160-byte quota/v1 headers), signed prefix `0..128`, signature `128..192`:

| Offsets | Field |
|---|---|
| `0..8` | magic `R9RBAC\0\0` |
| `8..10` | reserved zero (old version) |
| `10..12` | issuer_kid `u16` |
| `12..16` | flags `u32` |
| `16..24` | policy_seq `u64` (full width) |
| `24..26` | issued_epoch `u16` |
| `26..28` | min_valid_epoch `u16` |
| `28..30` | anon_perm_ceiling `u16` |
| `30..32` | reserved zero `[2]` |
| `32..48` | domain_hash `[16]` |
| `48..52` | provider_count `u32` |
| `52..56` | claim_count `u32` |
| `56..60` | scope_count `u32` |
| `60..64` | rule_count `u32` |
| `64..68` | principal_count `u32` |
| `68..72` | arena_bytes `u32` |
| `72..88` | signer issuer ID `[16]` |
| `88..96` | reserved zero `[8]` |
| `96..128` | body digest `BLAKE3("r9 rbac body\0" || body)` |
| `128..192` | Ed25519 signature over `r9 rbac hdr sig\0` (16) || `bytes[0..128]` = 144 bytes |

Body section order and fixed widths:
`s0` providers `provider_count×48`; `s1` claims `claim_count×24`; `s2` scopes
`scope_count×24`; `s3` rules `rule_count×8`; `s4` principals `principal_count×40`;
`s5` quota section `32 + profile_count×24 + binding_count×20`; `s6` arena `arena_bytes`.
All section starts/lengths checked with `checked_mul`/`checked_add`, exact body end.

Record offsets:
- Provider 48: `0..2` slot; `2` enabled; `3` crl_fail_closed=1; `4..20` origin domain;
  `20..28` ceiling `SetRef`; `28..30` perm ceiling; `30..32` default role count; `32..36`
  default role byte offset; `36..40` max CRL staleness; `40..48` zero.
- Claim 24: `0..2` slot; `2..4` role; `4..8` zero; `8..16` gid `u64`; `16..24` required
  `SetRef`.
- Scope 24: `0..8` path_hash64; `8..10` parent; `10..12` scope_id; `12` canonical
  set-membership mode; `13` flags; `14..16` stateless epoch; `16..20` path offset;
  `20..22` path len; `22..24` zero.
- Rule 8: scope `u16`, role `u16`, allow `u16`, guard_deny `u16`.
- Principal 40: `0..2` slot; `2..4` flags; `4..12` uid `u64`; `12..20` mapped_uid `u64`;
  `20..28` projected `SetRef`; `28..32` roles byte offset; `32..36` role_count `u32`;
  `36..40` override_count `u32`. Role bytes = `2×role_count`, override bytes =
  `8×override_count`, both checked.
- Override 8 (arena): scope `u16`, allow `u16`, deny `u16`, zero `[2]`.
- `SetRef` 8: offset `u32` at `0..4`, length `u32` at `4..8`; length ≥32 and nonzero,
  offset ≥ arena directory prefix, bounds within arena, target exactly one canonical
  `R9IDSET` frame; repeated references are charged every occurrence.
- Quota header 32: magic `R9QUOTA\0`; `8..12` profile_count; `12..16` binding_count;
  `16..20` profile_bytes (`24×count`); `20..24` binding_bytes (`20×count`); `24..32` zero.
- Quota profile 24 (unchanged layout): `0..8` sustained_bps; `8..12` burst_bytes;
  `12..16` max_iops; `16..18` max_stateful_fids; `18` qos; `19` flags; `20..24` zero.
- Quota binding **20** (widened from old 16; `principal_uid` now `u64`): `0` kind; `1`
  zero; `2..4` scope_id; `4..6` provider_slot; `6..8` subject_id; `8..16` principal_uid
  `u64`; `16..18` quota_id; `18..20` zero. Sort tuple includes full-width `u64`; no
  `(slot<<32)|uid` packing.
- Arena prefix 56 `R9GROUP\0`: `8..12` label_count; `12..16` projection_count;
  `16..24` directory_sequence `u64`; `24..56` directory digest `[32]`; then user names
  (`s8` each), group labels (`gid:u64` + `s8`), projections (`18` bytes each:
  slot `u16` + origin_gid `u64` + serving_gid `u64`), then role/override/path/set data.

Compared with old formats: header 160→192 (+32 for v1/quota), claim 16→24 (+8), principal
24→40 (+16), quota binding 16→20 (+4); provider 48, scope 24, rule 8, override 8, quota
profile 24 unchanged. Old membership format had header 192 and principal 40 but no
role/scope/quota sections; unified adds sections, so arena offsets change.

Image and arena bytes:

```
image_bytes = 192 + 48P + 24C + 24S + 8U + 40R + (32 + 24Qp + 20Qb) + arena_bytes
```

All products/sums checked before allocation; `arena_bytes` must equal actual arena tail;
`Qp` ≤65,535 (2 ≤ Qp, canonical unlimited/default-anon entries first; max profiles bytes
`65,535×24 = 1,572,840`), `Qb` bounded by image budget (`20×Qb` checked). Privileged
production default profile (resident/witness/cpusrv admission listener): `image_bytes =
16,777,216` (16 MiB); constrained contexts may pass smaller values (e.g. 140,000, 1 MiB),
never silently larger. Empty-count minimum quota section is `32+2×24=80`; so max possible
arena at 16 MiB with zero other sections is `16,777,216 - 192 - 80 = 16,776,944` (subject
to actual counts).

Independent budgets:
- `referenced_bytes ≤ 67,108,864` (64 MiB): cumulative length of every arena slice
  (names, role lists, overrides, paths, provider default roles, and every `SetRef` frame
  occurrence), deducted before returning slices.
- Per-set decode budget: §2 membership row (65,536 bytes, 2,048 buckets, 4,096 containers,
  1,048,576 members, 720,896 charge), enforced for each `SetRef` target.
- Aggregate set decode budget across all `SetRef` occurrences in one image: §2 aggregate row
  (16,777,216 bytes, 262,144 buckets, 524,288 containers, 4,294,967,296 members,
  100,663,296 charge). At most 139 maximum-size sets fit charge; 256 fit aggregate bytes;
  outer `referenced_bytes` separately limits repetition. Subtract aggregate only on complete
  success; reject without partial policy. Set and referenced budgets are independent.

## 10. Vault and companion

Vault magic `R9VAULT\0`; header stays 54 bytes: `0..8` magic; `8` reserved zero (was
version); `9` KDF id (Argon2id); `10..14` m_kib; `14..18` t; `18..22` p; `22..38` salt[16];
`38..50` nonce[12]; `50..54` ct_len `u32`; ciphertext `54..54+ct_len`; tag 32 bytes.
`ct_len` ≤ `MAX_PLAINTEXT = 65,536`; max vault file = `54+65,536+32 = 65,622` bytes;
min empty-plaintext file = 86 bytes. Canonical protected entry line
`key proto=mesh_id dom=<domain> uid=<u64> issuer=<32hex> serial=<u64> cred=<64hex>
!priv=<64hex>\n`: fixed overhead 257 bytes + domain length; cap domain text ≤255 bytes and
entry line ≤**512 bytes** (no hex-expanded credential). Public credential is a separate
bounded binary companion, exact canonical `R9CRED` bytes, filename = 64 lowercase hex
chars of `BLAKE3(exact_bytes)`, digest bound inside protected entry (`cred=`), verified at
unlock; publish companion before switching reference; mismatch/cancel leaves existing
identity intact. Companion length `304..131,600` (direct min/max 304/65,808; delegated
min/max 592/131,600). Unlock allocates vault ≤65,622 + plaintext ≤65,536 + companion
≤131,600 with fallible heap allocation; no large stack buffers and no secret in public
companion.

## 11. Checked arithmetic and stack rules

1. **Preflight before allocation/read**: fixed header/magic/reserved-zero/length checks
   before reading variable bodies (credential count 1/2, `crl_total_len`, enrollment header,
   login header, snapshot header, RBAC header, beacon prefix+sethdr, vault header).
   Reject old magics/versions/labels and trailing/truncated bytes as distinct errors.
2. **Checked arithmetic only**: every length/count/section/offset uses `checked_add`,
   `checked_mul`, `checked_sub` and `try_from`; no `as` narrowing on untrusted values; no
   allocation from declared counts alone; use fallible `try_reserve_exact`.
3. **Independent and aggregate limits**: per-set limits are separate from cumulative CRL/RBAC
   set limits and from RBAC outer arena `referenced_bytes` and `image_bytes`; a valid
   per-set frame may be rejected by enclosing transport/aggregate limits. Never shrink a
   valid set, turn a limit failure into an empty set, or fall back to a mask.
4. **Fragmentation**: total/offset `u32` checked, strict contiguous zero-based progress,
   no gaps/overlaps/restarts/excess/phase change, complete message validated before any
   authentication/done decision, incomplete state discarded on abort/clunk/timeout.
   Fragment count = `ceil(total / capacity)` with `capacity = min(4000, limit - header)`;
   factotum request max 4,095 / reply max 4,096 bytes at `MAX_RPC=4096`.
5. **No unbounded kernel-stack buffers**: only fixed headers/records (`≤192` bytes, cert
   `256`, signature 64, small set headers) belong on stack. Keep heap/stream/borrowed:
   credential 131,600; Msg1 131,744; Msg2 65,744; ServerDone 197,360; raw frame 132,272;
   CRL 16,842,928; login 197,264; snapshot 1,048,552; enrollment 263,328; RBAC image
   16,777,216; set/reference budgets up to 96 MiB charge; companion 131,600. Beacon max
   1,192 is small but its signing input 1,147 exceeds the backend's 256-byte stack buffer,
   so beacon signing/verification must use checked heap/streaming input.

### Baseline → recalculated summary

| Object | Baseline max | Recalculated max |
|---|---:|---:|
| Direct credential | 65,808 | 65,808 (unchanged) |
| Delegated credential | 131,600 | 131,600 (unchanged) |
| Msg1 | 131,744 | 131,744 (unchanged; min 448) |
| Msg2 | 65,744 | 65,744 (unchanged; min 240) |
| ClientDone | 80 | 80 |
| ServerDone | 197,360 | 197,360 (unchanged; min 560) |
| Enrollment with wrapped field | 263,328 | 263,328 (unchanged; min 704/736) |
| Complete CRL | 16,842,928 | 16,842,928 (unchanged; min 208) |
| Snapshot identity block | 197,264 | 197,264 (unchanged; min 464; snapshot headroom 851,288) |
| Enrollment QR raw / URI | 489 / 666 | **491 / 666** (prefix shrinks 14→11) |
| Beacon frame | fixed 208 | **variable 240..1,192** (max overlay 1,232) |
| RBAC header/records | 160 or 192; binding 16; claim 16; principal 24 | **header 192; binding 20; claim 24; principal 40** |
| Factotum fragments | 33 / 17 / 50 | 33 / 17 / 50 (unchanged; ClientDone 1) |
