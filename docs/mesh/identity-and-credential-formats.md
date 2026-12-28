# Mesh identity and credential formats

> **Status:** Current canonical pre-beta implementation; one accepted encoding per object, with no compatibility mode.
> **Verified against:** 2026-12-28 canonical source, host vectors, and host checks in this tree.
> **Scope:** Full-width identity sets, `R9MC` certificates and `R9CRED\0\0` credentials, `R9US` directories, `R9CRL\0\0\0` revocation and freshness, Noise and `R9GRANT\0`, `R9LOGIN\0`, enrollment and proof formats, the `R9VAULT\0` protected profile, persistent publication state, and the independent protocol namespaces. The sealed 9P envelope is specified in [9P2000.aead](../protocols/9p2000-aead.md).

All integers are unsigned little-endian. Ranges such as `0..8` are byte offsets, end-exclusive, from the start of the object named by the surrounding section. Magics are fixed-width ASCII with NUL padding and contain no format-version digit. Writable version fields are either removed or replaced by reserved-zero bytes that must be zero on decode. Decoders require exact lengths, zero reserved fields, canonical set encodings, and no trailing bytes; every rejection is terminal. A rejected certificate, credential, CRL, directory, grant, beacon, or protected profile never falls back to another decoder, an anonymous principal, a low-bit mask, or a converted form. Pre-beta persisted identity state must be re-provisioned from empty state rather than converted.

The [canonical mesh and RBAC contract](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md) is the supporting frozen design record for these names and bytes. The byte layouts and limits below are the current implementation, owned by the central wire modules named in [Source map](#source-map).

## 1. Identifiers, hashes, and labels

Identity values are full-width and explicitly typed:

| Type | Width | Rule |
|---|---:|---|
| `Uid` | 8 | Nonzero `u64`; zero is invalid for a named user and never means anonymous. |
| `Gid` | 8 | Any `u64`, including `0`, `63`, `64`, `2^32+1`, and `u64::MAX`. |
| `Serial` | 8 | Nonzero `u64`, scoped by `(domain, issuer_id)`. |
| `KeyId` | 2 | Nonzero `u16` signing-key selector. |
| `IssuerId` | 16 | Nonzero 128-bit stable issuer identifier; key rotation does not rename the issuer. |
| `Domain` | 16 | 16-byte domain hash from `BLAKE3_128("r9 mesh authdom" || domain_name)`. |
| `NodeId` | 16 | Binds a static X25519 key, or both keys for an authority. |
| `CertificateRef` | 40 | `(domain[16], issuer_id[16], serial:u64)`; KID is not part of the reference. |

`BLAKE3_128(x)` is the first 16 bytes of the 32-byte unkeyed BLAKE3 hash. Node identifiers are:

```text
NodeId       = BLAKE3_128("r9 mesh node id" || static_x25519_pub)
Authority ID = BLAKE3_128("r9 mesh auth key" || static_x25519_pub || ed25519_sign_pub)
```

The authority form occupies the node-ID field of an `AUTHORITY` certificate; ordinary leaves use the node-ID form. Principals are `Anonymous`, `Node(domain, node_id)`, and `User(domain, uid)`. Only `User` has a UID. A missing, invalid, or unverified credential is never an anonymous grant.

Textual decimal IDs are canonical unsigned decimal: no sign, no leading zero except the single digit `0`, and at most 20 digits. Serials and UIDs reject zero. Binary IDs are exactly 32 lowercase hexadecimal characters. Values above `2^53` cross configuration and language boundaries as strings, never floating-point numbers. Bit packing such as `(slot << 32) | uid` is not an identity value.

Purpose-separated domain labels are exact byte strings, including trailing NULs where shown:

| Purpose | Label |
|---|---|
| Certificate signature | `r9 mesh cert\0` |
| CRL signature | `r9 mesh crl\0` |
| Directory signature | `r9 mesh users sig\0` |
| Group commitment | `r9 mesh groups\0` |
| Beacon signature | `r9 mesh beacon sig\0` |
| Beacon enrollment key PoP | `r9 mesh beacon key pop\0` |
| Grant token | `r9 mesh grant\0` |
| Enrollment confirmation MAC | `r9 pop confirm\0` |
| Issuance approval | `r9 host issuance approval\0` |
| Offline enrollment file digest | `r9 enrollment file\0` |
| Durable claim MAC | `r9 enrollment state\0` |
| Expiry route key | `r9 expiry slot\0` |
| Publication witness signature | `r9 publication witness\0` |
| Publication pin history | `r9 publication pins\0` |
| RBAC header/body/scope | `r9 rbac hdr sig\0`, `r9 rbac body\0`, `r9 rbac scope\0\0\0` |
| Vault key derivation | `r9 vault\0`, `r9 vault encryption\0`, `r9 vault authentication\0` |
| Noise AEAD and prologue | `r9 noise aead`, `9P2000.aead/factotum` |
| Enrollment ticket, PSK pad, QR SAS | `r9 invite id` and `r9 enroll psk` are raw labels; `r9 qr sas` is the first 9 bytes of a 32-byte zero-padded keyed-BLAKE3 key. |
| Guided join signature | `r9 meshsetup join sign\0` |
| Roads service signature and activation PoP | `r9 roads svc sig\0`, `r9 roads activation pop\0` |

Labels are not interchangeable; changing a label changes the signed or keyed input.

## 2. `IdSet64` and `R9IDSET\0`

`IdSet64` is a mathematical set of unsigned 64-bit integers; every ID from `0` through `u64::MAX` is valid, including `0` and `u64::MAX`. A set carries no domain, issuer, policy, or signature; the enclosing object supplies meaning. `R9IDSET\0` is r9's own canonical encoding, not a portable Roaring file and not a concatenation of bitmap bodies. The complete standalone specification and vectors are in [`ds/IDSET64.md`](../../ds/IDSET64.md).

### 2.1 Frame structure

```text
frame     = header bucket[bucket_count]
bucket    = bucket_header container[container_count]
container = container_header payload[payload_bytes]
id        = (u64(high32) << 32) | (u64(middle16) << 16) | u64(low16)
```

There is no padding, alignment, offset table, terminator, or trailing byte.

Frame header, fixed 32 bytes:

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9IDSET\0` (`52 39 49 44 53 45 54 00`). |
| 8 | 8 | `frame_bytes` | Exact whole-frame length, including this header. |
| 16 | 8 | `bucket_count` | Number of bucket records, `0..=2^32`. |
| 24 | 8 | `cardinality` | Sum of container cardinalities; zero iff `bucket_count` is zero. |

The sole empty representation is the 32-byte header with `(frame_bytes, bucket_count, cardinality) = (32, 0, 0)`. Missing bytes are not an empty set.

Bucket header, fixed 8 bytes: `high32:u32` then `container_count:u32`. `high32` values strictly increase across the frame, and each bucket has `1..=65,536` containers.

Container header, fixed 8 bytes:

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 2 | `middle16` | Strictly increasing within its bucket. |
| 2 | 1 | `kind` | `0` array, `1` run, `2` bitmap; other values invalid. |
| 3 | 1 | reserved | Must be zero. |
| 4 | 2 | `cardinality_minus_one` | `0xffff` means 65,536 members. |
| 6 | 2 | `payload_bytes` | Exact payload length excluding this header. |

### 2.2 Canonical payload

For `n` distinct low-16 values and `r` maximal consecutive runs, compute costs in at least 32 bits and choose the smallest eligible pair `(payload_bytes, kind)` lexicographically. Ties prefer array, then run, then bitmap.

| Kind | Cost | Eligibility and payload |
|---|---:|---|
| `0` array | `2 * n` | Only `n <= 4096`; exactly `n` strictly increasing `u16` values. |
| `1` run | `4 * r` | Exactly `r` `(start:u16, additional:u16)` pairs representing `[start, start + additional]`; nonempty multiple of four bytes. |
| `2` bitmap | `8192` | Exactly 65,536 bits; low value `v` sets bit `v % 8` of byte `v / 8`, least-significant bit first. |

Runs cannot cross containers, overflow 65,535, or be adjacent or overlapping. Every representation must reproduce the declared cardinality and win the cost comparison. Readers reject a semantically equivalent but noncanonical frame rather than normalizing it. A full container is the run `00 00 ff ff`. No payload exceeds 8192 bytes.

### 2.3 Limits, charge, and commitments

A decode receives inclusive ceilings for frame bytes, buckets, containers, cardinality (members), and charge. Charge is an admission estimate, not measured memory:

```text
charge = frame_bytes + 64 * buckets + 128 * containers
```

`decode_exact` takes one limit value; `decode_charged` subtracts all five costs only after a complete valid decode, so one aggregate budget spans every set frame in an enclosing object, including a domain UID set. A limit failure never drops members or turns a revocation set into an empty set.

| Profile | Bytes | Buckets | Containers | Members | Charge |
|---|---:|---:|---:|---:|---:|
| One membership/credential set (`GROUP_LIMITS`) | 65,536 | 2,048 | 4,096 | 1,048,576 | 704 KiB (720,896) |
| CRL aggregate across UID and serial sets | 16,777,216 | 262,144 | 524,288 | 4,294,967,296 | 96 MiB (100,663,296) |
| Beacon `req_groups` (`BEACON_SET_LIMITS`) | 984 | 52 | 94 | 1,048,576 | 16,384 |
| RBAC cumulative `SetRef` budget (16 × `GROUP_LIMITS`) | 1,048,576 | 32,768 | 65,536 | 16,777,216 | 11,534,336 |

The smallest populated bucket is 18 bytes and the smallest container is 10 bytes. Decode preflight checks the header, limits, `bucket_count <= cardinality`, `bucket_count <= (frame_bytes - 32) / 18`, the remaining minimum space for each bucket and container, exact EOF, and every conversion to `usize` before indexing or allocating. Validation is time-proportional to encoded bytes; a run is not expanded into a flat ID list.

The certificate group commitment is unkeyed BLAKE3-256 over the raw domain bytes, the exact label, and the complete canonical frame including its header:

```text
BLAKE3("r9 mesh groups\0" || domain[16] || exact_R9IDSET\0_frame)
```

The certificate signs this 32-byte digest; the variable frame is bundled separately in the credential even when empty. Effective-group commitments use the same formula with the policy/serving domain. Never replace a granted-set digest with a projected-set digest, and never treat the same numeric ID in another domain as membership.

The independent vectors in [`ds/vectors/idset64.rs`](../../ds/vectors/idset64.rs) pin the `empty` (32 bytes), `zero`/`max` (50), `groups` (74), `array-run` (52), `whole` (52), `boundaries` (124), `array-bitmap`/`run-bitmap`/`triple`/`bitmap` (8240) frames, and [`crypto/tests/idset64_vectors.rs`](../../crypto/tests/idset64_vectors.rs) pins their group commitments. Readers reject noncanonical cost ties, wrong bucket/container ordering, run overflow/adjacency, wrong cardinality, and every truncated or extended byte sequence.

## 3. `R9MC` certificate and `R9CRED\0\0` credential

### 3.1 `R9MC` fixed 256 bytes

An `R9MC` certificate is fixed-size 256 bytes. Bytes `0..192` are the signed body (TBS); bytes `192..256` are a 64-byte strict Ed25519 signature over label `r9 mesh cert\0` followed by bytes `0..192` (205 bytes total signed input).

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 4 | magic | Exact ASCII `R9MC`. |
| 4 | 1 | reserved | Must be zero. |
| 5 | 1 | role flags | `1` = `NODE`, `3` = `NODE` with `USER`, `4` = `AUTHORITY`; any other value invalid. |
| 6 | 2 | issuer KID | Nonzero signing-key ID of the issuer. |
| 8 | 2 | subject KID | Authority only; must be zero for `NODE` and `NODE` with `USER`. |
| 10 | 2 | `valid_from` | Inclusive epoch. |
| 12 | 2 | `expires` | Inclusive epoch; `valid_from <= expires` required. |
| 14 | 2 | reserved | Must be zero. |
| 16 | 16 | domain | 16-byte domain hash. |
| 32 | 16 | issuer ID | Nonzero stable issuing issuer identifier. |
| 48 | 8 | serial | Nonzero issuer-local `u64`. |
| 56 | 8 | subject UID | Nonzero for a user leaf; zero for `NODE` and `AUTHORITY`. |
| 64 | 16 | node ID | Derived node ID, or authority dual-key binding for `AUTHORITY`. |
| 80 | 32 | static X25519 public key | Nonzero; leaf Noise static key. |
| 112 | 32 | group commitment | BLAKE3-256 of `r9 mesh groups\0`, domain, exact bundled frame. |
| 144 | 32 | beacon key / authority subject | For `NODE` and `NODE` with `USER`: issuer-signed Ed25519 beacon signing public key. For `AUTHORITY`: bytes `144..160` are the delegated subject issuer ID and bytes `160..176` begin the subject Ed25519 public key. |
| 176 | 16 | reserved / authority key tail | Must be zero for `NODE` and `NODE` with `USER`; for `AUTHORITY`, bytes `176..192` complete the subject Ed25519 public key started at `160..176`. |
| 192 | 64 | signature | Strict Ed25519 over label `r9 mesh cert\0` and bytes `0..192`. |

The split view of bytes `144..192` is exact:

- `NODE` or `NODE|USER`: `144..176` is the certificate-bound Ed25519 beacon signing public key and `176..192` must be zero.
- `AUTHORITY`: `144..160` is the delegated subject `issuer_id`; `160..192` is the delegated subject Ed25519 public key. Authority certificates have no beacon key and are chain parents only, never beacon leaves.

Parsing and validation reject zero `issuer_kid`, zero subject KID where required, zero serial, zero issuer ID, zero static X25519 key, wrong subject/UID/KID combinations, nonzero reserved bytes, invalid `valid_from > expires`, an authority whose delegated issuer ID equals its own issuer ID or whose public key is zero, and a `NODE`/`NODE|USER` beacon key that is zero, weak/small-order, noncanonical, or not a valid Ed25519 point. The node-ID field must equal the derivation for that subject before the certificate is accepted.

The Ed25519 backend signs and strictly verifies `domain_sep || msg` with checked heap storage bounded at 4096 bytes, covering the largest canonical signed input; it rejects noncanonical `S` and small-order `R`.

### 3.2 `R9CRED\0\0`: one leaf and optional authority parent

`R9CRED\0\0` is variable-length. Its fixed 16-byte header is:

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9CRED\0\0`. |
| 8 | 4 | total bytes | Exact whole-credential `u32` length. |
| 12 | 1 | certificate count | `1` or `2`. |
| 13 | 3 | reserved | Must be zero. |

After the header are exactly `count` pairs, each `R9MC[256] || R9IDSET\0 frame`. The set length is read from the frame's own `frame_bytes`; there are no extra pair-length prefixes, placeholder certificates, or trailing bytes. Count 1 is a root-signed leaf. Count 2 is the leaf followed by exactly its signing authority.

| Object | Minimum | Maximum |
|---|---:|---:|
| One certificate + set pair | 288 (256 + 32) | 65,792 (256 + 65,536) |
| Direct credential (`count=1`) | 304 | 65,808 |
| Delegated credential (`count=2`) | 592 | 131,600 |

The same `GROUP_LIMITS` (65,536 bytes, 2,048 buckets, 4,096 containers, 1,048,576 members, 704 KiB charge) applies to each bundled set. A missing, noncanonical, oversized, or digest-mismatched set is an error; a limit is never a reason to shrink or omit the set.

### 3.3 Verification, trust, and granted versus effective groups

`ParsedCredential` performs framing, field, and group-commitment checks; its claims are untrusted until `verify` succeeds with all of the following caller-supplied trusted inputs:

- an independently pinned `RootPin { domain, AuthorityKey { issuer_id, kid, ed25519_pub } }`;
- the authenticated peer static X25519 public key;
- the trusted current epoch and a complete, fresh domain revocation snapshot;
- the canonical credential bytes and, for a delegated credential, the parent record.

Verification requires `leaf.reference.domain == root.domain == crl.domain`, matches the leaf static key to the Noise peer, verifies the leaf against the parent subject key or pinned root, verifies the parent against the pinned root, requires the parent's Ed25519 key to differ from the root key, requires `parent` subject `(issuer_id, subject_kid)` to equal leaf `(reference.issuer_id, issuer_kid)`, and requires parent and leaf domains to match. It checks inclusive validity `valid_from..=expires` at the current epoch, `valid_from >= crl.min_valid_epoch`, both full certificate references against the CRL serial sets, the named UID against the domain UID set for `User` leaves, and the leaf granted set as a subset of the parent granted set (otherwise `GroupEscalation`). An authority cannot be a leaf. A zero KID or issuer ID, wrong domain, mismatched key binding, invalid signature, expired or floor-failed certificate, revoked certificate or user, or noncanonical set fails closed.

The certificate's bundled set is the issuer's **granted** set. Local policy, foreign projection, and delegation can narrow it to a different **effective** set; the effective set is committed under the policy domain (`BLAKE3("r9 mesh groups\0" || policy_domain[16] || exact_frame)`). A foreign principal's origin domain controls identity and revocation; the serving domain controls effective permissions. Neither a numerical GID coincidence across domains nor a locally projected digest substitutes for the issuer's granted commitment.

### 3.4 Key generation, custody, and rotation

Factotum generates two independent 32-byte seeds from its CSPRNG for a canonical `key proto=mesh_id`: the X25519 static secret (`!priv`, public `pub=`) and the Ed25519 beacon seed (`!sign`, public `sign=`). They are not derived from each other. The only persistent copy is the protected `mesh_id` vault profile described in [Vault and protected profile](#9-vault-and-protected-profile); public attributes and `pub=`/`sign=` are shown by Factotum, while private values are masked in control listings and never returned. Installing a certificate requires the pending key's `pub=` and `sign=` to match certificate bytes `80..112` and `144..176`, verifies the chain, root pin, fresh CRL, and epoch, and refuses mismatches without changing an existing identity. Seeds never enter Nix expressions, command arguments, logs, public companions, enrollment files, or RPC replies, and transient copies are zeroized.

Changing the beacon signing key requires a new certificate with a newly reserved serial and a verified beacon-key proof of possession. Old and new leaf references are independent for the same node ID; nonce/replay state remains keyed by `(domain, node_id)`. Credential or reference changes require a fresh canonical Noise ceremony and never mutate an already authenticated channel.

## 4. `R9US` directory signature

The canonical Plan 9 users directory is a body of `id:name:leader:members` lines plus a detached `R9US` signature header. The header is fixed 160 bytes; the signed prefix is 96 bytes covered by label `r9 mesh users sig\0` plus 64-byte Ed25519 signature (114 bytes of signed input).

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 4 | magic | Exact ASCII `R9US`. |
| 4 | 1 | reserved | Must be zero. |
| 5 | 1 | reserved | Must be zero. |
| 6 | 2 | root KID | Nonzero signing-key selector. |
| 8 | 8 | sequence | Nonzero monotonic `u64` directory sequence; compared against an inclusive floor. |
| 16 | 16 | domain | Domain hash. |
| 32 | 16 | issuer ID | Nonzero root issuer ID. |
| 48 | 4 | body length | Exact `u32` length of the users body. |
| 52 | 12 | reserved | Must be zero. |
| 64 | 32 | body digest | Unkeyed BLAKE3-256 of the exact users body. |
| 96 | 64 | signature | Strict Ed25519 over label `r9 mesh users sig\0` and bytes `0..96`. |

Body limits are 1,048,576 bytes, 65,536 rows, and 4,096 bytes per line. The body is UTF-8 Plan 9 users text with exactly four colon-separated fields per line: a user decimal UID (nonzero canonical `u64`) or `g<GID>` group row, a name, a leader name field, and a comma-separated member-name field. Names are 1..27 bytes of `[A-Za-z0-9._-]` starting with a letter and not `none`; names are unique across users and groups, user IDs are unique, group IDs are unique, and leader/member references must resolve to a name in the body. Leaders and membership lists supply labels only; they never grant authorization. Rows may arrive in any order; indexes are built in sorted order.

Verification requires the independently trusted serving root pin (domain, issuer ID, KID, Ed25519 key), zero reserved bytes, exact body length and digest, strict signature under the pin, nonzero sequence at or above the inclusive durable floor, and a well-formed body. A repeated sequence with a different body digest is a conflict. RBAC's `R9GROUP\0` arena block binds the verified directory's sequence, digest, and names/groups; the directory names never replace credential or policy membership.

## 5. `R9CRL\0\0\0`, freshness, and revocation

### 5.1 Revocation list format

`R9CRL\0\0\0` is variable-length with a fixed 176-byte header; bytes `0..112` are the signed prefix under label `r9 mesh crl\0` plus 64-byte signature (124 bytes signed input).

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9CRL\0\0\0`. |
| 8 | 4 | total bytes | Exact complete file length. |
| 12 | 2 | signing KID | Nonzero root signing-key selector. |
| 14 | 2 | reserved | Must be zero. |
| 16 | 16 | domain | Domain hash. |
| 32 | 16 | issuer ID | Nonzero root issuer ID. |
| 48 | 8 | sequence | Nonzero domain CRL sequence, stable across root key rotation. |
| 56 | 2 | minimum valid-from epoch | Inclusive certificate epoch floor. |
| 58 | 2 | current epoch | Nonzero signed epoch at or above the floor. |
| 60 | 4 | issuer entry count | `0..=4096`. |
| 64 | 4 | UID frame bytes | Exact byte length of the UID set frame in the body. |
| 68 | 12 | reserved | Must be zero. |
| 80 | 32 | body digest | Unkeyed BLAKE3-256 of the exact body bytes. |
| 112 | 64 | signature | Strict Ed25519 over label `r9 mesh crl\0` and bytes `0..112`. |

The body is one canonical UID `R9IDSET\0` frame followed by `count` entries in strictly increasing raw `issuer_id` order, each `issuer_id[16] || revoked_serials:R9IDSET\0 frame`. The UID frame may be empty (the canonical 32-byte empty set) but may not contain ID zero. Every serial frame is nonempty and may not contain serial zero; empty serial sets are omitted. Zero or duplicate issuer IDs, inconsistent lengths, trailing bytes, and noncanonical sets are invalid. An absent issuer entry means that complete list revokes no serial for that issuer; it never establishes issuer trust.

Only the domain root signs the canonical list. `max_crl_len = 176 + 16 × 4096 + 16,777,216 = 16,842,928` bytes; minimum is 208 bytes (header plus empty UID frame, zero entries). The aggregate `CRL_LIMITS` budget applies across the UID frame and all serial frames; per-set `GROUP_LIMITS` still applies to each frame. Authoring an update adds at most 4,096 revocations per call; the update increments the sequence and refuses exhaustion rather than wrapping.

### 5.2 Publication and freshness

A candidate is verified completely before publication: magic, exact total length, domain/issuer/KID pin match, strict signature, body digest, valid fields, canonical frames, aggregate set budget, and directory ordering. `CrlState::publish` is the single accepted admission point. It rejects a domain change, issuer-ID change, same KID with a different public key, sequence rollback, floor (`min_valid_epoch`) rollback, stale or future-dated publication, and any different 176-byte header at the same sequence; at an unchanged sequence the complete verified header including signature and body digest must be byte-identical to the accepted header. Key rotation requires an authenticated pin update; a key presented in a CRL or credential never replaces a pin. A restored trusted list is re-verified before use and its floors apply even while stale.

Freshness is centralized in `crypto::crl::freshness`:

- One epoch is `EPOCH_SECS = 86,400` seconds (one day). A list is fresh through its own epoch plus `MAX_CRL_AGE_EPOCHS = 2` epochs (48 hours) of trust.
- The trusted current epoch comes from the signed CRL header, never below the configured epoch floor (`max(published, floor)`). The wall clock never advances the epoch; it is only a sanity check on the trusted file publication time.
- Missing list, published epoch zero, an epoch behind the newest accepted epoch (rollback), a file dated more than one epoch in the future, and a file older than 48 hours are stale. A publication time of zero/cache-read time is not substituted for the trusted source publication time.
- Every mesh verification, dial, serving decision, and new session reacquires a fresh view. Missing, incomplete, or stale lists are rejection, not clean or empty defaults. Canonical login also fails closed on a missing or stale CRL. The trusted publication time is source metadata, not covered by the CRL signature.

Revocation lookups are namespace-qualified: certificate revocation is `(domain, issuer_id, serial:u64)` (checked in the issuer's serial frame), and user revocation is `(domain, uid:u64)` (checked in the domain UID frame). Each issuer has its own serial space, so equal serials under different issuers are independent. Both the leaf and optional parent references are rechecked, as is the named UID for a `User` leaf; a fresh CRL failure closes or refreshes cached peers rather than preserving an old authorization.

## 6. Canonical Noise, `R9GRANT\0`, and transport

### 6.1 Noise exchange

The suite is `Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3` with prologue `9P2000.aead/factotum`. The initiator mixes the responder static key before the first message; every all-zero X25519 output is rejected. ChaCha20 block zero supplies the keyed BLAKE3 key for `r9 noise aead || H(h || ciphertext)` and encryption starts at block one; `h` is the running transcript hash. The split session secret is HKDF-Expand of the chaining key with `9P2000.aead S_session`. Complete message assembly is required before any authentication decision; incomplete state is discarded on abort, clunk, or timeout.

Msg1 is variable: `144 + credential_bytes`, so 448..=131,744 bytes. Its layout is 32-byte ephemeral public key, encrypted and hashed initiator static public key (32 bytes + 32-byte tag), then sealed metadata and credential (16 + credential bytes + 32-byte tag). The 16-byte metadata is:

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 1 | flags | `HAS_CERT=0x01`; `HAS_CHAIN=0x02`; must equal the parsed credential shape. |
| 1 | 3 | reserved | Must be zero. |
| 4 | 2 | client epoch | Nonzero; not above the server-verified epoch and must cover the peer chain. |
| 6 | 2 | reserved | Must be zero; no mount flags are defined. |
| 8 | 8 | salt | Fresh per-attempt nonce salt. |
| 16 | variable | credential | Exact canonical `R9CRED\0\0` bytes. |

Msg2 is variable: `64 + grant_bytes`, so 240..=65,744 bytes: 32-byte responder ephemeral public key plus sealed `R9GRANT\0` bytes and a 32-byte tag. The shared factotum result is fixed 80 bytes: `session_secret[32] || capability_token[32] || peer_node_id[16]`. A server result is variable `80 + grant + exact peer credential`, 560..=197,360 bytes; the token in the shared result must match the grant token.

| Object | Formula | Minimum | Maximum |
|---|---:|---:|---:|
| Msg1 | `144 + credential` | 448 | 131,744 |
| Msg2 | `64 + grant` | 240 | 65,744 |
| ClientDone / shared result | fixed | 80 | 80 |
| ServerDone | `80 + grant + credential` | 560 | 197,360 |

### 6.2 `R9GRANT\0`

The grant is a 144-byte prefix followed by exactly one canonical effective `R9IDSET\0` frame. Its minimum is 176 bytes and maximum 65,680 bytes.

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9GRANT\0`. |
| 8 | 4 | total bytes | Exact grant length. |
| 12 | 1 | leaf role | `1` = Node, `3` = Node with User. |
| 13 | 1 | reserved | Must be zero. |
| 14 | 2 | server epoch | Nonzero; covers the certificate chain on the home-domain path. |
| 16 | 16 | origin domain | Leaf issuing domain. |
| 32 | 16 | leaf issuer ID | Leaf reference issuer. |
| 48 | 8 | leaf serial | Leaf reference serial. |
| 56 | 8 | UID | Nonzero for User, zero for Node. |
| 64 | 16 | policy domain | Serving/projected domain. |
| 80 | 32 | effective commitment | BLAKE3-256 of `r9 mesh groups\0`, policy domain, exact effective frame. |
| 112 | 32 | capability token | Nonzero keyed-BLAKE3 token. |
| 144 | variable | effective set | Canonical `R9IDSET\0` frame. |

The server recomputes the 112-byte prefix from the verified peer, serving domain, epoch, and effective frame, then derives the token with keyed BLAKE3 under a fresh server token key over label `r9 mesh grant\0` and the 176-byte context `prefix[112] || BLAKE3(exact peer credential bytes) || Noise transcript hash`. The grant is sealed in Msg2. The server's own verified credential must be a `Node` principal. The client checks exact length, nonzero server epoch, the prefix match against its verified peer, nonzero token, canonical effective set, same-domain coverage of the chain validity, and same-domain subset of the granted set; it also rejects a same-domain grant whose server epoch is below its freshly verified current epoch. Foreign projection requires the selected explicit provider slot and origin trust domain distinct from the serving domain. The server accepts a request only through an explicit authorization decision that binds the verified peer's origin `Principal`, leaf and optional parent `CertificateRef`s, policy domain, policy sequence, provider slot, and effective set. An opaque token is not proof by itself, and a grant is not a login SID or migration permit.

### 6.3 Transport framing and Factotum RPC

The raw terminal transport uses magic `r9mesh\0\0`, then `aname` and `uname` as `u16`-length-prefixed strings of at most 256 bytes each, then a `u32` Msg1 length and Msg1. A successful server reply is status `0x00`, `u32` Msg2 length, and Msg2; a refusal is status `0x01` followed by a `u16`-length-prefixed reason string. Maximum request is `8 + 2×(2+256) + 4 + 131,744 = 132,272` bytes; maximum reply is `1 + 4 + 65,744 = 65,749`; maximum refusal is `1 + 2 + 256 = 259`. All framing bytes, including length words and status, enter the transcript. Message bodies are never truncated.

On a 9P authentication stream, the transferred form is `u32 total || message` streamed over contiguous offsets respecting the negotiated `msize` minus actual 9P framing. Gaps, overlaps, restarts, excess bytes, and phase changes are rejected; incomplete state is discarded. Factotum RPCs use `start proto=noise_ik role=client|server profile=<name>` and segmented `part ` / `ok part ` records carrying `total:u32 offset:u32 bytes`. Payload is at most 4,000 bytes per part within a 4,096-byte RPC boundary; request/reply headers are 13/16 bytes respectively and offsets must progress exactly. At 4,000-byte parts, maximum Msg1, Msg2, ClientDone, and ServerDone need 33, 17, 1, and 50 fragments respectively. A complete message is validated before `done`; incomplete state is discarded on abort/clunk/timeout.

## 7. `R9LOGIN\0` login and migration identity block

`R9LOGIN\0` is a variable-length transport envelope with a fixed 128-byte header. Its minimum is `128 + 304 + 32 = 464` bytes and maximum is `128 + 131,600 + 65,536 = 197,264` bytes.

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9LOGIN\0`. |
| 8 | 4 | total bytes | Exact envelope length. |
| 12 | 4 | credential bytes | Exact canonical `R9CRED\0\0` length that follows the header. |
| 16 | 16 | leaf domain | Origin/leaf domain. |
| 32 | 16 | issuer ID | Leaf reference issuer. |
| 48 | 8 | serial | Leaf reference serial. |
| 56 | 8 | UID | Nonzero user UID. |
| 64 | 16 | SID | Nonzero session identifier. |
| 80 | 32 | effective commitment | BLAKE3-256 of `r9 mesh groups\0`, policy domain, and the trailing effective frame. |
| 112 | 16 | policy domain | Nonzero serving policy domain. |
| 128 | variable | credential | Exact canonical `R9CRED\0\0` bytes, length from bytes `12..16`. |
| rest | variable | effective set | Exact canonical effective `R9IDSET\0` frame; its `frame_bytes` must end exactly at total bytes. |

The credential leaf must be a `User` certificate. Encoding derives the UID, leaf reference, and optional parent reference from the credential and requires nonzero SID, leaf domain, and policy domain; a parent, when present, must have the leaf domain and differ from the leaf. Decoding checks total/credential lengths, magic, exact header/credential agreement, every header field, canonical credential and effective set, and no trailing bytes. The claims are still unverified until the target verifies the credential, trust, and freshness; the envelope is not an authorization token.

The same `R9LOGIN\0` envelope is the mandatory trailing identity block of an identity-bearing `R9PSNAP\0` migration snapshot; see [Independent protocol namespaces](#12-independent-protocol-namespaces).

## 8. Enrollment: `R9ENROL\0`, `R9QR\0`, `r9enroll://`, and `R9POP\0\0\0`

### 8.1 `R9ENROL\0` enrollment bundle

The bundle has a fixed 96-byte header, then the exact user credential, exact gateway credential, and optional 32-byte wrapped PSK ciphertext. There is no plaintext PSK in the public bundle and no multi-frame or truncated QR representation of the file.

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9ENROL\0`. |
| 8 | 4 | total bytes | Exact whole-file `u32` length. |
| 12 | 2 | flags | Only bit 0 (`wrapped` field present); values greater than 1 invalid. |
| 14 | 2 | root KID | Nonzero root signing-key selector. |
| 16 | 2 | enrollment epoch | Nonzero; cannot exceed the trusted current epoch. |
| 18 | 2 | PoP TTL seconds | `u16`. |
| 20 | 4 | user credential bytes | Exact `R9CRED\0\0` length. |
| 24 | 4 | gateway credential bytes | Exact `R9CRED\0\0` length. |
| 28 | 4 | reserved | Must be zero. |
| 32 | 16 | domain | Domain hash. |
| 48 | 16 | root issuer ID | Nonzero root issuer ID. |
| 64 | 32 | root Ed25519 public key | Nonzero verification key. |
| 96 | variable | user credential | Canonical `R9CRED\0\0`, leaf must be `User`. |
| next | variable | gateway credential | Canonical `R9CRED\0\0`, leaf must be `Node`. |
| optional | 32 | wrapped PSK | Ciphertext only when flag bit 0 is set. |

Each credential is 304..131,600 bytes. The minimum bundle is 704 bytes (both direct, no wrapped field) or 736 bytes with wrapped field; the maximum is 263,296 bytes without wrapped field and 263,328 bytes with wrapped field. The signer of each chain (the parent authority if present, otherwise the leaf) must have the root domain, issuer ID, and KID. Verification requires the independently trusted root pin, fresh CRL, an enrollment epoch not in the future, the local user X25519 public key, and the gateway X25519 public key. For an online ticket the gateway key is the one pinned in the ticket; for an offline bundle the trusted verification QR pins the entire file digest, including the gateway key. Both credential chains are verified independently; shared chain nodes do not relax validation. A mismatch, cancellation, or digest failure leaves the existing identity intact, and verification/install uses the same retained bytes rather than a reopened path.

The online claim request is fixed 80 bytes: `ticket_id[16] || static_x25519_pub[32] || claim_mac[32]`. `ticket_id` is `BLAKE3("r9 invite id" || one_time_token)[0..16]`; `claim_mac` is keyed BLAKE3 with the one-time token over the static public key. The domain PSK wrap pad is keyed BLAKE3 with the one-time token over `r9 enroll psk || static_x25519_pub` (the label is 13 bytes, not NUL padded), XORed with the 32-byte PSK; it both wraps and unwraps ciphertext.

### 8.2 `R9QR\0` invitation and `r9enroll://` URI

The QR payload is variable-length, at most 491 raw bytes, with magic `R9QR\0` (5 bytes) at offset 0 and kind at offset 5 (`1` online ticket, `2` offline file). Its fixed common prefix is 56 bytes:

```text
0..5    magic "R9QR\0"
5       kind: u8 (1 online, 2 offline)
6..8    root KID: u16 non-zero
8..24   root issuer ID: [16] non-zero
24..56  root Ed25519 key: [32] non-zero
56..    domain: s8 (length u8 in 1..=255 + UTF-8)
```

Each `s8` field is one length byte followed by that many nonempty UTF-8 bytes; length zero and lengths above 255 are invalid. The anchor domain is `Domain::from_name(domain)` and must equal the pin's domain hash. The two kinds append:

- **Kind 1, online ticket:** `domain` then `gateway_node[16] || gateway_x25519_pub[32] || one_time_token[32] || gateway:s8 || enroll_endpoint:s8`. `gateway_node` must equal `node_id_from_pubkey(gateway_x25519_pub)`; the gateway key and token are nonzero. Raw size is `139 + |domain| + |gateway| + |endpoint|` bytes, where each `|text|` is the UTF-8 byte length and 139 includes the prefix, the three `s8` length bytes, and the 80 fixed online bytes; the total must be at most 491.
- **Kind 2, offline file:** `domain` then `gateway:s8 || file_bytes:u32 || file_digest[32]`. `file_bytes` must be in the bundle range (704..=263,328) and `file_digest` is `BLAKE3("r9 enrollment file\0" || exact_R9ENROL\0_file)`. Raw size is `94 + |domain| + |gateway|` bytes, where 94 includes the prefix, the two `s8` length bytes, and the 36 fixed offline bytes; the total is at most 491.

The URI is the exact 11-byte prefix `r9enroll://` followed by unpadded base64url (alphabet `A-Z a-z 0-9 - _`) of the raw QR bytes. The URI ceiling is 666 bytes; 666 − 11 = 655 base64url characters encode at most 491 raw bytes. Decoding rejects noncanonical trailing bits, wrong padding, non-base64 characters, a missing or wrong prefix, and raw payloads over 491 bytes. The six-digit SAS is computed as keyed BLAKE3 with a 32-byte key whose first 9 bytes are `r9 qr sas` and remaining bytes zero, over the exact raw QR bytes; the first four little-endian bytes modulo 1,000,000 produce the digits. Compare the SAS out of band; a well-formed QR is not proof of trust.

An offline verification QR commits to the full bundle, and verification checks the QR kind/anchor, exact file length and digest, both chains, root pin, fresh CRL, and local/gateway keys; a matching digest is not authentication by itself. The QR never replaces chain verification and carries no vault unlock material.

### 8.3 `R9POP\0\0\0` enrollment confirmation

`R9POP\0\0\0` is fixed 100 bytes:

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9POP\0\0\0`. |
| 8 | 16 | domain | Leaf domain hash. |
| 24 | 16 | issuer ID | Leaf issuer ID, nonzero. |
| 40 | 8 | serial | Leaf serial, nonzero. |
| 48 | 8 | UID | User UID, nonzero. |
| 56 | 2 | epoch | Nonzero confirmation epoch within certificate validity. |
| 58 | 6 | reserved | Must be zero. |
| 64 | 16 | node ID | Leaf node ID. |
| 80 | 20 | confirmation MAC | First 20 bytes of keyed BLAKE3. |

The MAC is keyed BLAKE3 under the gateway notification key over `r9 pop confirm\0 || bytes[0..80]`. Creating a confirmation requires a nonzero notification key, nonzero epoch, and epoch within the leaf validity; verification uses constant-time MAC comparison, requires reserved bytes `58..64` zero, decodes nonzero issuer/serial/UID and node fields, and the enrollment service requires the proof epoch, full reference, UID, and node to match its pending member and current epoch. Claims are tracked by the complete `CertificateRef` `(domain, issuer_id, serial)`, never a bare serial. This confirmation is separate from the 148-byte beacon-key proof of possession below.

### 8.4 Beacon-key proof of possession

Enrollment of a beacon signing key uses a separate stateless proof signed by the candidate Ed25519 key with label `r9 mesh beacon key pop\0`. The signed message is exactly 148 bytes:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 16 | domain |
| 16 | 16 | node ID (must equal `node_id_from_pubkey(static_x25519_pub)`) |
| 32 | 32 | static X25519 public key (nonzero) |
| 64 | 32 | candidate beacon Ed25519 public key (valid canonical nonzero non-small-order point) |
| 96 | 16 | issuing issuer ID (nonzero) |
| 112 | 2 | issuing issuer KID (nonzero) |
| 114 | 2 | reserved zero |
| 116 | 32 | enrollment challenge nonce |

The issuer verifies the signature, fields, challenge freshness, domain, and issuer identity before allocating or signing a certificate; the challenge is single-use per enrollment session. The existing `R9POP\0\0\0` confirmation is not reused for this key proof. Factotum signs this proof from the stored `!sign` seed only after checking the key's `pub=`/`sign=` attributes and pending/canonical state.

### 8.5 Issuance approval and issuer ledger

Administrative issuance is approved by a 64-byte root Ed25519 signature under label `r9 host issuance approval\0` over the 32-byte order digest. The digest is domain-separated BLAKE3 over the root pin domain/key, signer key, validity `valid_from`/`expires`, subject kind (Node, User UID, or Authority key), beacon signing public key, canonical granted group frame, and target: tag 0 plus the device X25519 key, or tag 1 plus ticket expiry, PoP TTL, and exact QR bytes. The issuer verifies the approval before reserving a serial; a ticket claim also requires the exact 80-byte claim and one-use consumption. No serial wraps; exhaustion stops issuance.

The durable issuer ledger is variable-length with magic `R9ISSU\0\0`: a 52-byte header (`magic[8]`, `domain[16]`, `issuer_id[16]`, `last_reserved:u64`, `count:u16` nonzero, `retired:u8` 0/1, reserved zero), `count` 34-byte entries `(kid:u16, ed25519_pub[32])`, and a trailing 32-byte BLAKE3 digest over the header and entries. Maximum ledger size is `52 + 34×65,535 + 32 = 2,228,274` bytes. KIDs are unique and nonzero; a missing or corrupt ledger is refused, never reset to zero.

## 9. Vault and protected profile

### 9.1 `R9VAULT\0` sealed envelope

The sealed vault has a fixed 53-byte header, variable ciphertext of at most 65,536 bytes, and a fixed 32-byte tag. The minimum sealed vault is 85 bytes; the maximum is `53 + 65,536 + 32 = 65,621` bytes.

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9VAULT\0`. |
| 8 | 1 | KDF id | Must be `1` (Argon2id V0x13 is an algorithm name, not a format version). |
| 9 | 4 | `m_kib` | Argon2 memory in KiB, `u32`. |
| 13 | 4 | `t` | Argon2 passes, `u32`. |
| 17 | 4 | `p` | Argon2 lanes, `u32`. |
| 21 | 16 | salt | Per-file salt. |
| 37 | 12 | nonce | ChaCha20 nonce. |
| 49 | 4 | ciphertext length `ct_len` | `u32`, at most 65,536. |
| 53 | variable | ciphertext | ChaCha20 ciphertext of length `ct_len`. |
| end | 32 | authentication tag | Keyed BLAKE3 over every preceding byte (encrypt-then-MAC). |

New vaults use Argon2id parameters `{m_kib: 19,456, t: 2, p: 1}`; open refuses parameters above `{m_kib: 262,144, t: 16, p: 8}`. Argon2id produces a 32-byte root; HKDF-SHA256 extracts with salt label `r9 vault\0` and expands `r9 vault encryption\0` (32-byte ChaCha20 key) and `r9 vault authentication\0` (32-byte keyed-BLAKE3 key). The tag is verified before decryption. Wrong magic, a KDF ID other than 1, out-of-range parameters, a length mismatch (`total != 53 + ct_len + 32`), and a bad tag are rejected.

### 9.2 `mesh_id` protected profile and digest companion

The protected plaintext for the canonical one-user profile is exactly one LF-terminated line with fixed field order and no other lines or extra spaces:

```text
key proto=mesh_id dom=<domain> uid=<uid> issuer=<32 lowercase hex> serial=<serial> cred=<64 lowercase hex> !priv=<64 lowercase hex> !sign=<64 lowercase hex>\n
```

`dom` is 1..255 bytes of `[A-Za-z0-9._-]`, `uid` and `serial` are canonical nonzero unsigned decimal, `issuer` is 32 lowercase hex in wire byte order, `cred` is the 64 lowercase hex BLAKE3-256 digest of the exact companion file bytes, `!priv` is the 32-byte X25519 static seed in hex, and `!sign` is the independent 32-byte Ed25519 beacon seed in hex. The two seeds must be nonzero and distinct. The public companion file is named by the same 64-character lowercase hex digest in the vault's parent directory and contains exactly one canonical `R9CRED\0\0` credential (304..65,808 direct or 592..131,600 delegated); no credential bytes are embedded in the vault line.

Unlock parses the single line, reads the companion by exact digest, checks the digest and canonical credential bytes, derives the X25519 public key from `!priv` and the Ed25519 public key from `!sign`, verifies the credential chain under the pinned root and fresh CRL at the current epoch, and requires principal `User(domain, uid)` and leaf reference `(domain, issuer, serial)` to match the line. Any mismatch refuses unlock and leaves the existing identity intact; the resident identity is replaced only after full success. The directory `R9US` check, when requested, verifies against the same pin and sequence floor and requires the UID to resolve to the requested name; a same-sequence directory digest conflict is rejected.

Provisioning publishes safely on host systems: the companion is written to a temporary regular file mode `0400`, synced, hard-linked into its digest slot without replacing an existing digest slot, and re-verified; the sealed vault is written to a temporary file mode `0600`, synced, checked for held-directory identity and cancellation, and renamed last with directory sync. Failure or cancellation leaves the prior vault and identity intact. The protected seeds and plaintext are zeroized after use and never enter public companions, enrollment files, logs, command arguments, Nix expressions, or RPC replies.

## 10. Persistent identity publication state

Publication files use a shared storage envelope: a fixed 48-byte header, variable body, and fixed 32-byte trailer. Header bytes `0..8` are one of the stream magics below, `8..40` is the previous committed digest (zero on first creation), and `40..48` is the trusted `published_unix` `u64` little-endian (zero for pair and witness streams). The trailer is unkeyed `BLAKE3(header[0..48] || body)`. Separate 32-byte `<name>.floor` files retain the last committed digest; the store directory is mode `0700`, writers lock and fence it, and no old stream magic is accepted.

| Stream | Magic | Body |
|---|---|---|
| Pair | `R9PAIR\0\0` | `R9US` 160-byte header || exact users body || canonical `R9RBAC\0\0` policy image |
| CRL | `R9LIST\0\0` | Exact canonical `R9CRL\0\0\0` bytes |
| Witness receipt | `R9WIT\0\0\0` | Exact fixed 407-byte `R9ACK\0\0\0` receipt |

The witness receipt `R9ACK\0\0\0` is fixed 407 bytes: `0..8` magic; `8..10` nonzero pin count; `10..42` pin-history digest; `42` pair-present flag `0` or `1`; `43..225` either the 182-byte pair floor (`signer` 66 + two `u64` sequences + three 32-byte digests + two `u16` epochs) or 182 zero bytes; `225..291` CRL signer pin (66); `291..299` CRL sequence; `299..301` minimum valid-from epoch; `301..303` current epoch; `303..335` CRL digest; `335..343` CRL `published_unix`; `343..407` strict Ed25519 signature under label `r9 publication witness\0` over `BLAKE3(bytes[0..343])`. A pin is 66 bytes: `domain[16] || issuer_id[16] || kid:u16 || ed25519_pub[32]`. The pin-history digest is `BLAKE3("r9 publication pins\0" || first.domain[16] || first.issuer_id[16] || each pin's kid:u16 || ed25519_pub[32])` with one domain/issuer, unique nonzero KIDs, and nonzero keys. The witness signing key must differ from the CRL signer and any pair signer; a receipt is verified against an independently pinned witness key, never inferred from the cache.

The durable enrollment claim file carries magic `R9CLAIM\0` followed by sorted member records (1-byte state tag, `deadline:u64`, `credential_len:u32`, exact canonical credential) and a trailing 32-byte keyed BLAKE3 MAC under the gateway notification key bound with label `r9 enrollment state\0`, ticket namespace, root pin, and gateway credential digest; maximum file size is 64 MiB. Expiry batches use magic `R9EXPR\0\0`, fixed 84-byte header (magic 8, gateway credential digest 32, CRL digest 32, `published_unix` 8, count 4), 24-byte sorted entries `(issuer_id[16], serial:u64)`, and a 32-byte keyed BLAKE3 tag; a batch is 140..=98,420 bytes (`84 + 4,096×24 + 32`). The route key is derived/verified with label `r9 expiry slot\0` plus gateway credential digest and route role byte; staged private route files are 64 bytes mode `0400`.

## 11. Beacons and discovery admission

`MeshBeacon` is the discovery namespace, not a version of identity. Its magic is `R9BEACON` (8 bytes) with no version field. It is a bounded variable-length signed frame: fixed 136-byte header, one present canonical `R9IDSET\0` frame `req_groups`, and fixed 64-byte strict Ed25519 signature over label `r9 mesh beacon sig\0` and the To-Be-Signed bytes before the signature.

| Offset | Width | Field | Rule |
|---:|---:|---|---|
| 0 | 8 | magic | Exact `R9BEACON`. |
| 8 | 2 | beacon epoch | `u16` little-endian endpoint/change generation. |
| 10 | 8 | nonce | `u64` little-endian; strictly increasing per `(domain, node_id)`. |
| 18 | 16 | node ID | Leaf certificate node ID. |
| 34 | 16 | domain | 16-byte domain hash. |
| 50 | 16 | resource class | NUL-padded printable ASCII text, 1..16 bytes, not `.`/`..`, no `/`. |
| 66 | 16 | resource instance | Same text rules. |
| 82 | 16 | issuer ID | Nonzero leaf issuing issuer ID. |
| 98 | 8 | serial | Nonzero leaf serial `u64`. |
| 106 | 1 | hop limit | Signed; default `4`, unchanged by relays. |
| 107 | 1 | address family | `4`, `6`, or `9`; discovery dials only 4/6 with a nonzero port. |
| 108 | 2 | port | `u16` little-endian. |
| 110 | 16 | network address | IPv6 or IPv4-mapped IPv6 bytes. |
| 126 | 4 | `frame_bytes` | Exact total frame length including header, set, and signature. |
| 130 | 6 | reserved | Must be zero. |
| 136 | variable | `req_groups` | Exactly one canonical `R9IDSET\0` frame. |
| `frame_bytes-64` | 64 | signature | Strict Ed25519 over bytes `0..frame_bytes-64` with label `r9 mesh beacon sig\0`. |

The header is fixed 136 bytes, the signature fixed 64, and the smallest set is the 32-byte empty frame, giving a minimum frame of 232 bytes and minimum TBS of 168 bytes. The `BEACON_SET_LIMITS` maximum set is 984 bytes (`bytes: 984`, `buckets: 52`, `containers: 94`, `members: 1,048,576`, `charge: 16,384`), yielding a maximum frame of 1,184 bytes and maximum TBS of 1,120 bytes. Frames under 232 or over 1,184, sets under 32 or over 984, header/frame length mismatches, nonzero reserved bytes, noncanonical sets, zero node/domain/issuer/serial, invalid class/instance text, unknown address families, and every malformed bit flip are rejected. Nothing is truncated, hashed into a mask, or substituted.

The beacon carries only the complete leaf `CertificateRef` `(domain, issuer_id, serial)` and node ID; it carries no public key. The signing key is obtained only from the verified leaf certificate bytes `144..176`. Factotum's `proto=mesh_beacon_sign dom=<domain>` RPC validates the canonical TBS, requires exactly one enabled certified `mesh_id` for the domain whose leaf reference and node ID match the TBS and whose stored `!sign` matches the certificate-bound key, re-verifies the local chain, root pin, fresh CRL, and epoch, and returns `ok done <64-byte signature>`. There is no `!priv` fallback, signing oracle, or seed disclosure. The RPC boundary is 4,096 bytes; the maximum write is `6 + 1,120` bytes and fits without segmentation.

`proto=mesh_beacon_verify dom=<domain>` accepts one canonical complete frame, validates its structure and bounds, requires the frame domain to equal the independently configured domain, resolves the exact stored canonical credential by full leaf reference and node ID, and verifies the chain, parent link, group ceiling, both full references in a fresh CRL, named UID revocation for `NODE|USER`, epoch/floor, and signature under the certificate-bound key. The reply is `ok done ok` for a valid current peer, `ok done revoked` for a validly signed frame whose reference, UID, or floor fails current revocation, and `ok done bad` for missing/stale CRL, missing pin or credential, wrong domain, bad signature, or malformed structure. Beacon authentication is never service authorization. Fresh CRL admission rechecks every cached peer's leaf reference, parent reference, and UID; failed peers are removed, pruned, closed, and have grants zeroized. A new leaf reference requires a fresh Noise authentication ceremony; it never mutates an existing authenticated channel. Endpoint roaming alone may rebind a mount.

`req_groups` is service metadata signed by the emitter. The present empty canonical frame means no group requirement. Discovery's pre-filter passes iff `req_groups` is empty or `req_groups` is a subset of the caller's full-width effective/granted groups; the same predicate is used by `migctl`. Passing is not authorization; service access is decided only after canonical Noise and live RBAC/grant evaluation. An oversized service requirement fails beacon emission closed. A valid credential may carry a granted set larger than 984 bytes (up to 65,536 bytes); it stays full-width in the credential and is never placed in a beacon or shrunk to fit.

Operational bounds are fixed by the contract and beacon tests: UDP receive buffer `52 + 1,184 + 1 = 1,237` bytes; overlay receive `40 + 1,184 = 1,224` bytes, within the IPv6 minimum MTU UDP payload of 1,232 bytes, so a beacon needs no IP fragmentation. The relay duplicate cache is keyed by `(domain, node_id, nonce)`, with 60 s / meshscale TTL and at most 16,384 keys; a relay re-emits the exact complete signed frame bytes and never edits or re-signs them. The 40-byte overlay shim decrements the outer hop count while the signed `hop_limit` remains unchanged.

## 12. Independent protocol namespaces

Identity, discovery, authorization, CPU clone, Roads, migration, and telemetry are separate protocol namespaces, not versions of one general mesh protocol. Their magics and version fields must not be interpreted as alternate identity generations.

| Namespace | Canonical identifiers and boundary |
|---|---|
| Identity and credentials | `R9IDSET\0`, `R9MC`, `R9CRED\0\0`, `R9US`, `R9CRL\0\0\0`, `R9LOGIN\0`, `R9GRANT\0`, `R9ENROL\0`, `R9QR\0`, `r9enroll://`, `R9POP\0\0\0`, `R9VAULT\0` and `proto=mesh_id`; this page. |
| Discovery beacon | `R9BEACON` with `r9 mesh beacon sig\0` and the 148-byte `r9 mesh beacon key pop\0`; exact format in [Beacons and discovery admission](#11-beacons-and-discovery-admission) and [Discovery and enrollment](discovery-and-enrollment.md). |
| RBAC policy | `R9RBAC\0\0` unversioned image with fixed 208-byte header, signed prefix `0..144` under `r9 rbac hdr sig\0`, body digest `BLAKE3("r9 rbac body\0" || raw[208..])` at `112..144`, and signature at `144..208`. Body from 208: providers (48-byte records), claims (24), scopes (24), rules (8), principals (40), quota profiles (24), quota bindings (24), projections (18), then arena. `R9GROUP\0` is the 56-byte directory prefix in the arena; `SetRef` is 8 bytes `(offset:u32, length:u32)` pointing to one canonical `R9IDSET\0` frame. Images are at most 1,048,576 bytes, arenas 786,432, cumulative referenced bytes 2,097,152, and cumulative `SetRef` decode budgets `16 × GROUP_LIMITS` (1,048,576 bytes, 32,768 buckets, 65,536 containers, 16,777,216 members, 11,534,336 charge). Full schema and evaluator rules are in [RBAC and quotas](rbac-and-quotas.md) and the [unified RBAC schema](../../.planning/wp0/rbac.md). |
| CPU clone | The fixed 10-byte ASCII acknowledgement prefix `OK R9CPU1 ` followed by `sid=... epoch=... nonce=...\n` (`R9CPU1` is an independent reply namespace, not an identity format). See [CPU service](cpu-service.md). |
| Roads activation | `R9-ROADS-01` is the independent Roads activation/federation identifier; service records use `R9RSVC\0\0` (192-byte signed header + canonical `R9IDSET\0` required-group frame + 64-byte signature under `r9 roads svc sig\0`), FROST signing packages use `R9FRST\0\0`, and activation proofs reuse canonical `R9POP\0\0\0` with the Roads-specific `r9 roads activation pop\0` label. Enrollment reuses `R9ENROL\0`/`R9QR\0`. See [Roads](roads.md). |
| Migration | `R9PSNAP\0` is the canonical identity-bearing process snapshot: fixed 64-byte header (`0..8` magic, `8..10` reserved zero, `10..12` arch, `12..16` proc flags, `16..20` pid, `20..22` thread count, `22..28` zero, `28..32` ureg blob bytes, `32..36` ns blob bytes, `36..40` fd count, `40..44` ns mount count, `44..48` identity block length, `48..64` zero), mandatory trailing `R9LOGIN\0` block, maximum total `1,048,552` bytes, and maximum identity block 197,264 bytes (851,288 bytes remain for header and process data at the maximum identity size). Other migration records (`R9DIRTY1`, `R9GPUST1`, `R9VENUS1`, `R9VMSNP1`, `R9TRCLM1`, `R9RRCLM1`) are independent migration formats, not identity versions; see [Live process migration](../architecture/live-process-migration.md). |
| Telemetry | `R9MS` (fixed 104-byte records), `R9CS0001` (fixed 64-byte records), and `R9CF0001` (fixed 152-byte records) are telemetry formats unchanged by identity/RBAC cutover and are not identity versions; see [Telemetry and meshviz](telemetry-and-meshviz.md). |
| Unrelated naming | Plan 9 and `p9any` negotiation, and the Noise pattern spelling `Noise_IKpsk2`, are unrelated names, not mesh format versions. |

## 13. Verification and evidence

| Evidence class | What is established in this tree | Boundary |
|---|---|---|
| Current implementation | Source in `crypto/src/{identity*,beacon.rs,key.rs,mac.rs,noise_ik.rs}`, `ds/src/roaring/idset64*`, `tools/r9term/crates/r9term-proto/src/enrollment*`, `sys/src/libstd_r9/examples/beacon`, and `sys/src/libstd_r9/examples/factotum` vault identity modules | Source inspection is not a venue interoperability claim. |
| Frozen contract | [Canonical mesh and RBAC contract](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md), `ds/IDSET64.md` | The contract is the authority for agreed names, bytes, limits, and rejection rules; it does not replace running tests. |
| Host vectors and tests run | `cargo test -p ds --test idset64` (8 passed); `cargo test -p crypto --test identity --test identity_directory --test identity_envelopes --test idset64_vectors --test noise_ik --test beacon` (54 passed); `cargo test --manifest-path sys/src/libstd_r9/examples/beacon/Cargo.toml` (21 passed plus doctest target) | Host-only evidence. The `r9term-proto` enrollment test target did not compile in this worktree during the documentation check (it imports a module the current crypto crate no longer exports), so enrollment claims here rest on source/vector inspection rather than a fresh run of that target. |
| Composed, QEMU, minimega, physical | None rerun for this rewrite | No live two-guest discovery, cluster, Android-device, or hardware-keystore validation is inferred from host tests. |

No test or vector result from an earlier implementation is carried forward as current evidence. The vector fixtures pin canonical magic bytes and exact lengths; they are not production interoperability evidence by themselves.

## Source map

- Identity types, hashes, and wire constants: [`crypto/src/identity.rs`](../../crypto/src/identity.rs), [`crypto/src/identity/wire.rs`](../../crypto/src/identity/wire.rs), [`crypto/src/mac.rs`](../../crypto/src/mac.rs).
- Certificate and credential: [`crypto/src/identity/credential.rs`](../../crypto/src/identity/credential.rs).
- Directory: [`crypto/src/identity/directory.rs`](../../crypto/src/identity/directory.rs).
- CRL, publication, freshness: [`crypto/src/identity/revocation.rs`](../../crypto/src/identity/revocation.rs), [`crypto/src/crl.rs`](../../crypto/src/crl.rs).
- Login/migration block: [`crypto/src/identity/login.rs`](../../crypto/src/identity/login.rs).
- Noise, grant, and Ed25519 bounded signing: [`crypto/src/noise_ik.rs`](../../crypto/src/noise_ik.rs), [`crypto/src/key.rs`](../../crypto/src/key.rs).
- Beacon format, PoP, and admission: [`crypto/src/beacon.rs`](../../crypto/src/beacon.rs), [`sys/src/libstd_r9/examples/beacon/src/lib.rs`](../../sys/src/libstd_r9/examples/beacon/src/lib.rs).
- Identity set codec and vectors: [`ds/IDSET64.md`](../../ds/IDSET64.md), [`ds/src/roaring/idset64/wire.rs`](../../ds/src/roaring/idset64/wire.rs), [`ds/vectors/idset64.rs`](../../ds/vectors/idset64.rs).
- Enrollment bundle, QR/URI: [`tools/r9term/crates/r9term-proto/src/enrollment.rs`](../../tools/r9term/crates/r9term-proto/src/enrollment.rs), [`tools/r9term/crates/r9term-proto/src/enrollment/qr.rs`](../../tools/r9term/crates/r9term-proto/src/enrollment/qr.rs).
- PoP, claim, expiry, issuance approval: [`sys/src/libstd_r9/examples/enrollsrv/src/issue.rs`](../../sys/src/libstd_r9/examples/enrollsrv/src/issue.rs), [`sys/src/libstd_r9/examples/enrollsrv/src/issue/wire.rs`](../../sys/src/libstd_r9/examples/enrollsrv/src/issue/wire.rs), [`sys/src/libstd_r9/examples/domctl/src/issue.rs`](../../sys/src/libstd_r9/examples/domctl/src/issue.rs).
- Vault, protected profile, publication: [`sys/src/libstd_r9/examples/factotum/src/vault.rs`](../../sys/src/libstd_r9/examples/factotum/src/vault.rs), [`sys/src/libstd_r9/examples/factotum/src/vault/identity.rs`](../../sys/src/libstd_r9/examples/factotum/src/vault/identity.rs), [`sys/src/lib/r9-identity-store/src/storage.rs`](../../sys/src/lib/r9-identity-store/src/storage.rs), [`sys/src/lib/r9-identity-store/src/witness.rs`](../../sys/src/lib/r9-identity-store/src/witness.rs), [`sys/src/lib/r9-issuer/src/storage.rs`](../../sys/src/lib/r9-issuer/src/storage.rs).
- RBAC/Roads/migration owners: [`sys/src/lib/r9-rbac/src/wire.rs`](../../sys/src/lib/r9-rbac/src/wire.rs), [`sys/src/lib/r9-roads/src/wire.rs`](../../sys/src/lib/r9-roads/src/wire.rs), [`port/src/migration_wire.rs`](../../port/src/migration_wire.rs).
- Host vectors/tests: [`crypto/tests/identity.rs`](../../crypto/tests/identity.rs), [`crypto/tests/identity_directory.rs`](../../crypto/tests/identity_directory.rs), [`crypto/tests/identity_envelopes.rs`](../../crypto/tests/identity_envelopes.rs), [`crypto/tests/beacon.rs`](../../crypto/tests/beacon.rs), [`crypto/tests/noise_ik.rs`](../../crypto/tests/noise_ik.rs), [`ds/tests/idset64.rs`](../../ds/tests/idset64.rs), [`sys/src/libstd_r9/examples/beacon/tests/canonical.rs`](../../sys/src/libstd_r9/examples/beacon/tests/canonical.rs).
