# IdSet64 and the R9IDSET wire format

Draft 1 · 2026-12-17 · [Identity scaling design record](../.planning/desktop-milestone/IDENTITY-SCALING.md)

`IdSet64` represents a mathematical set of unsigned 64-bit integers. Every ID from 0 through `u64::MAX` is valid. There is one encoding per set, including the empty set. A group, UID or certificate serial has meaning only in its enclosing namespace. The set carries no domain, issuer, policy or signing data.

This specification pins the bytes and reference cases for IS-DS. It does not freeze Rust memory layout. `R9IDSET\0` is an r9 format, not a portable Roaring file or a concatenation of legacy CRL bodies. Implementation: [adaptive set](src/roaring/idset64.rs), [bounded codec](src/roaring/idset64/wire.rs).

## 1. Shared implementation contract

Target: `ds::idset64::IdSet64`, safe Rust, `no_std + alloc`. The same implementation serves the kernel, host tools and userspace. No dependency from `ds/` on crypto, RBAC or process state.

| Operation | Required semantics |
|---|---|
| `new`, `is_empty`, `len` | Empty construction allocates nothing. `len()` returns `u128` to represent the full universe without wrapping. |
| `contains(id)` | Allocation-free lookup. Search only the requested bucket and low-32 set. |
| `insert(id)`, `remove(id)` | Report whether membership changed. Duplicate insert and absent remove are no-ops. Remove empty buckets. |
| `iter()` | Strictly increasing unsigned IDs, once each, including `u64::MAX` without incrementing past it. |
| `from_sorted_unique(&[u64])` | Build by bucket and container in linear time. Reject duplicates and inversions. Do not compact after every insertion. |
| `union`, `intersection`, `difference` | Merge bucket keys in order. Reuse low-set operations for matching keys. Difference is left minus right. No mutation of inputs. |
| `encoded_len`, `encode_into`, `decode_exact(bytes, limits)` | Use checked lengths. Sizing and writing must agree. Reject an undersized destination before writing; return the exact number written on success. Decode one complete frame or return an error. |

Split `id` as `high32 : middle16 : low16`. Store a sorted sparse directory keyed by `high32`. Within each bucket reuse or factor [`ClientSet`](src/clientset.rs)'s singleton and inline forms for up to four low-32 values. Promote on the fifth distinct value to [`RoaringBitmap`](src/roaring.rs); a promoted bucket may stay promoted after removals. A bulk builder may construct its final form directly. Never expose lease or client-specific operations through the new API.

Reuse [`setops`](src/setops.rs) and its existing SIMD guard. Preserve the current `ClientSet` size and behaviour. Avoid allocating proportional to the largest ID or the expanded length of a run. A directory insertion may move later entries; bulk load and set algebra must not repeatedly shift the directory. Wire selection below ignores all in-memory representation history.

## 2. Frame layout

All integers are unsigned **little-endian**. Offsets start at zero within the indicated record. No padding, offsets table, implicit alignment, terminator or trailing bytes. Records can be unaligned. A `u64` count or size that cannot be represented must fail, not wrap. In particular the complete universe of 2⁶⁴ distinct members cannot be serialized in one frame.

```text
frame     = header bucket[bucket_count]
bucket    = bucket_header container[container_count]
container = container_header payload[payload_bytes]
id        = (u64(high32) << 32) | (u64(middle16) << 16) | u64(low16)
```

### Frame header — 32 bytes

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact ASCII `R9IDSET\0` (`52 39 49 44 53 45 54 00`), fixed-width NUL-padded magic with no format version. |
| 8 | 8 | `frame_bytes` | Length of the entire frame, including this header. Must equal the supplied slice length. |
| 16 | 8 | `bucket_count` | 0 through 2³². Exactly the number of bucket records. |
| 24 | 8 | `cardinality` | Sum of all container cardinalities. Zero iff `bucket_count` is zero. |

The sole empty representation is the header with `(frame_bytes, bucket_count, cardinality) = (32, 0, 0)`. Missing bytes are not an empty set.

### Bucket header — 8 bytes

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 4 | `high32` | Strictly increasing across the frame. |
| 4 | 4 | `container_count` | 1 through 65,536. No empty buckets. |

### Container header — 8 bytes

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 2 | `middle16` | Strictly increasing within its bucket; ordering restarts at the next bucket. |
| 2 | 1 | `kind` | `0` array, `1` run, `2` bitmap. All other values invalid. |
| 3 | 1 | reserved | Must be zero. |
| 4 | 2 | `cardinality_minus_one` | Widen to `u32` **before** adding one. `ffff` means 65,536 members. |
| 6 | 2 | `payload_bytes` | Exactly the selected payload length, excluding this header. |

## 3. One canonical payload

Let `n` be the number of distinct low-16 values and `r` the number of **maximal** consecutive runs, counting an isolated value as one run. Runs never cross a container boundary. Compute costs in at least `u32`. Pick the smallest eligible pair `(payload_bytes, kind)` in lexicographic order. This matches `Container::smallest_form` in [`roaring.rs`](src/roaring.rs): **array before run before bitmap** on ties.

| Kind | Cost | Payload |
|---|---:|---|
| 0 array | `2 × n`, eligible only for `n ≤ 4096` | Exactly `n` strictly increasing `u16` values. |
| 1 run | `4 × r` | Exactly `r` pairs `(start: u16, additional: u16)` denoting `[start, start + additional]`. No run-count prefix. |
| 2 bitmap | `8192` | Exactly 65,536 bits. Low value `v` sets bit `v % 8` of byte `v / 8`, least significant bit first. |

A run payload is a nonempty multiple of four bytes. Compute ends in `u32`; reject ends above 65,535. Require `next.start > previous.end + 1` in widened arithmetic. Sum `additional + 1` over pairs. For bitmaps count set bits and count 0→1 transitions with an implicit zero before bit 0, carrying the preceding bit across byte and word boundaries. For arrays count gaps greater than one. Each representation must reproduce `n` and win the cost comparison. Readers **reject**, rather than normalize, a semantically equivalent but noncanonical frame.

Examples: `{7,8}` costs four bytes as an array or run; array wins. `{7,8,9}` is the four-byte run `07 00 02 00`. A full container is `00 00 ff ff` as a run. At `n=4096, r=2048`, all three cost 8192 and array wins. At `n=6144, r=2048`, run beats bitmap on the tie. No payload can exceed 8192 bytes.

## 4. Bounded decoding

The caller supplies inclusive `Limits` for **frame bytes, bucket count, total container count, cardinality and charge**. Charge is `bytes + 64 × buckets + 128 × containers`, an admission estimate rather than measured RSS. `decode_exact` takes limits by value. `decode_charged(bytes, &mut remaining)` subtracts all five costs only on success. Use one remaining budget across all issuer frames, including the domain UID set; also bound the outer directory. There is no unbounded network default. The following are proposed initial test profiles, not new wire fields or final deployment limits:

| Profile | Bytes | Buckets | Containers | Members | Charge |
|---|---:|---:|---:|---:|---:|
| One membership set | 65,536 | 2,048 | 4,096 | 1,048,576 | 704 KiB |
| CRL, cumulative set budget | 16,777,216 | 262,144 | 524,288 | 4,294,967,296 | 96 MiB |

The smallest container is 10 bytes and the smallest populated bucket is 18 bytes. Before reserving storage, check the header, limits, `bucket_count ≤ cardinality`, and `bucket_count ≤ (frame_bytes − 32) / 18`. Do not allocate from a declared count alone. For each bucket check the remaining minimum space, the cumulative container budget and the remaining member count. For each container check bounds, validate its payload and canonical choice, and accumulate counts with checked arithmetic. End exactly at `frame_bytes` with the declared counts. Check every conversion to `usize` before indexing or allocating.

Validate in time proportional to encoded bytes; do not enumerate every member to validate runs or build a temporary flat ID list. Build compressed containers directly, or validate first and construct in a second pass. Require distinct errors for unsupported format, truncation, structural/noncanonical input, overflow, limit exceeded and insufficient output space. Return no partial set. A limit failure never authorizes dropping members or treating a revocation set as empty.

## 5. Identity bindings outside `ds/`

The credential's group commitment is the full 32-byte **unkeyed BLAKE3** output over this exact concatenation:

```text
ASCII("r9 mesh groups") || 0x00 || authority_domain_hash[16] || R9IDSET\0_frame
```

Use raw domain bytes and the entire canonical frame including its header. No hex strings, extra length or trailing NUL. The certificate signs the commitment; the credential bundles the corresponding frame even if empty. Verify the commitment and canonical form before using the set. This commits the issuer's granted groups; local policy and delegation can narrow them. Do not substitute the digest of a locally projected set.

For revocation, the signed CRL envelope binds one domain-wide UID frame and a strictly issuer-ID-ordered directory of `(issuer_id[16], serial_frame)` records. The same serial in two frames refers to different certificates. Key rotation does not change the issuer ID. The enclosing CRL format specifies its own signing input and directory limits. `ds/` neither hashes nor signs anything.

## 6. Conformance

[`vectors/idset64.rs`](vectors/idset64.rs) supplies ordered IDs and exact expected bytes independently of the production codec. [`crypto/tests/idset64_vectors.rs`](../crypto/tests/idset64_vectors.rs) pins their group commitments for domain bytes `00 01 … 0f`. Run `cargo test -p crypto --test idset64_vectors` and `cargo test -p ds --test idset64`. The [codec tests](tests/idset64.rs) exercise bulk construction, reverse and duplicate insertion, promotion/removal, canonicality, aggregate accounting, full-range runs and comparison with both reference sets.

| Vector | Input | Bytes | Expected selection |
|---|---|---:|---|
| `empty` | ∅ | 32 | No buckets |
| `zero`, `max` | `{0}`, `{2⁶⁴−1}` | 50 each | Singleton arrays |
| `groups` | `{0, 63, 64, 8192, 2³²+1}` | 74 | Two buckets, two arrays |
| `array-run` | `{7, 8}` | 52 | Array wins tie |
| `whole` | Last 65,536 IDs | 52 | One full run |
| `boundaries` | `65535, 65536, 2³²−1, 2³², 2⁵³+1, 2⁶⁴−1` | 124 | Four buckets, six arrays |
| `array-bitmap` | Even IDs below 8192 | 8240 | Array wins tie |
| `run-bitmap` | IDs below 8192 except `3 mod 4` | 8240 | Run wins tie |
| `triple` | IDs below 8192 congruent to 0 or 1 mod 4 | 8240 | Array wins three-way tie |
| `bitmap` | Even IDs below 65,536 | 8240 | 8192 bytes of `55` |

The complete `groups` frame in hex (line breaks have no wire meaning):

```text
5239494453455400 4a00000000000000 0200000000000000 0500000000000000
00000000 01000000 0000 00 00 0300 0800 0000 3f00 4000 0020
01000000 01000000 0000 00 00 0000 0200 0100
```

Required rejection cases for the IS-DS decoder (offsets below are absolute, zero-based):

- Truncate each vector at every record boundary, append a byte, or change the magic, length, bucket count or total cardinality. Test each limit exactly and one below the actual requirement.
- In `zero`, set byte 42 to 3 or byte 43 to 1. In `groups`, zero byte 56 to duplicate the first bucket, or zero byte 50 to duplicate the first array value. In `boundaries`, zero byte 50 to duplicate the first container key.
- In `array-run`, set byte 42 to 1 and replace bytes 48..52 with `07 00 01 00`. This is a valid run for the same IDs but loses the tie.
- In `whole`, set byte 48 to 1 (run overflows). Also replace the run with `00 00 ff 7f 00 80 ff 7f` and adjust payload and frame lengths to 8 and 56: adjacent runs must be merged.
- In `bitmap`, clear the first bit without changing the count. Also supply a correctly counted bitmap for `triple`: it loses the tie despite having the correct length.
