# Mesh identity and credential formats

> **Status:** Current implementation and frozen format contracts; legacy and v2 are separate profiles.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** MeshCert v1, R9MC/R9CRED02 v2, revocation sets, Noise handshakes, enrollment, and consumer support. This page does not describe the 9P envelope, which is covered by [9P2000.aead](../protocols/9p2000-aead.md).

The word **legacy** below names the existing identity profile in [`crypto/src/cert.rs`](../../crypto/src/cert.rs) and [`crypto/src/noise_ik.rs`](../../crypto/src/noise_ik.rs). It does **not** mean cleartext 9P. Both identity profiles can authenticate a sealed 9P2000.aead session.

**Profile rule:** do not merge, auto-detect, narrow, or translate these formats on the wire. V2 uses explicit enrollment, transport, and factotum profile selection. A v2 parse, verification, freshness, or authorization error is terminal: there is no legacy decode, anonymous fallback, low-mask substitution, or conversion mode. A file named `revoked.roar` can contain either profile's bytes, so the filename alone never selects a decoder.

Primary v2 implementations: [`crypto/src/identity.rs`](../../crypto/src/identity.rs), [`crypto/src/identity/credential.rs`](../../crypto/src/identity/credential.rs), [`crypto/src/identity/revocation.rs`](../../crypto/src/identity/revocation.rs), [`crypto/src/noise_ik/v2.rs`](../../crypto/src/noise_ik/v2.rs), and [`ds/src/roaring/idset64/wire.rs`](../../ds/src/roaring/idset64/wire.rs).

## 1. Legacy versus v2 at a glance

All integer fields below are unsigned little-endian. Byte offsets are end-exclusive. Domain hashes and NodeIds retain their existing derivation unless stated otherwise.

| Property | Legacy identity profile | Certified v2 profile |
|---|---|---|
| Leaf certificate | `MeshCert` version 1, **152 bytes** | `R9MC` version 2, **256 bytes** |
| Signed certificate prefix | 88 bytes | 192 bytes |
| Signature | Ed25519 over `"r9 mesh cert sig" || bytes[0..88]` | Ed25519 over `"r9 mesh cert v2\0" || bytes[0..192]` |
| Principal UID | `u32` | Nonzero `u64`; UID zero is invalid for a named user |
| Certificate serial | `u32`, scoped by legacy issuer key model | Nonzero `u64`, scoped by `(domain, issuer_id)` |
| Issuer identity | `issuer_key_id:u16` plus authority directory | Stable nonzero `issuer_id[16]` plus nonzero `kid:u16`; key rotation does not rename the issuer |
| Groups | One `groups_mask:u64` | Canonical `R9IDSET1` set of arbitrary `u64` GIDs, including 0, 63, 64, and `u64::MAX` |
| Group storage in credential | Inline mask in MeshCert | Digest in R9MC plus exact set frame bundled in R9CRED02 |
| Certificate chain | Up to 3 certificates total; at most 2 presented delegated authorities | Exactly one leaf, optionally exactly one signing parent; no second delegated level |
| Delegated authority record | 184 bytes: MeshCert + Ed25519 public key | A second R9MC + R9IDSET1 pair inside R9CRED02 |
| Noise Msg1 | **296 bytes** direct; 512 or 696 with one/two authority records | Variable: `144 + R9CRED02_bytes`, 448..=131,744 |
| Noise Msg2 | **112 bytes** | Variable: `64 + grant_bytes`, 240..=65,744 |
| Grant | 48-byte `CapGrant` | `R9GRANT2` 144-byte prefix + effective R9IDSET1 |
| Grant identity | `cap_token[32] principal_uid:u32 cert_serial:u32 groups_mask:u64` | Origin principal, full certificate reference, policy domain, epoch, effective-set commitment, token |
| Revocation envelope | `R9CR` version 1, 144-byte header | `R9CRL002`, 176-byte header |
| Revocation body | Two legacy Roaring `u32` bitmaps: serials then UIDs | One UID `R9IDSET1`, then issuer-ID-ordered `(issuer_id, serial R9IDSET1)` entries |
| Revocation lookup | Bare legacy serial or principal UID in its domain context | `(domain, issuer_id, serial:u64)` or `(domain, uid:u64)`; never one bare numeric namespace |
| Enrollment bundle | `R9EB1`: 500/532 bytes, plus optional 32-byte wrapped PSK | `R9ENROL2`: variable 704..=263,328 bytes |
| Enrollment invitation | `r9enroll://v1/` + `R9QR1` | `r9enroll://v2/` + `R9QR2` |
| Proof of possession | `R9PP`, 56 bytes | `R9POP002`, 100 bytes |
| Factotum selection | `start proto=noise_ik ...` | `start2 proto=noise_ik ... profile=...` with segmented transfer |
| Raw terminal framing | `r9mesh1\0` or chained `r9mesh2\0` | `r9mesh3\0` with `u32` message lengths |
| Failure compatibility | Legacy peer/profile only | No legacy fallback or anonymous interpretation after a v2 error |

**R9MC itself is not variable-length.** It is always 256 bytes. The variable objects are an `R9MC || R9IDSET1` pair, the enclosing `R9CRED02`, and messages that contain that credential.

## 2. Shared identifiers and hashes

The legacy domain hash is:

```text
BLAKE3("r9 mesh authdom" || domain_name)[0..16]
```

The ordinary NodeId is:

```text
BLAKE3("r9 mesh node id" || static_x25519_pub)[0..16]
```

For an authority certificate, the NodeId position instead commits to both transport and signing keys:

```text
BLAKE3("r9 mesh auth key" || static_x25519_pub || ed25519_sign_pub)[0..16]
```

V2 uses these same 16-byte domain, node, and authority-binding values, but gives them explicit types. Its principal forms are `Anonymous`, `Node(domain,node_id)`, and `User(domain,uid)`. Only `User` has a UID. An unverified or missing credential is not an anonymous grant.

V2 certificate identity is the full tuple:

```text
CertificateRef = (domain[16], issuer_id[16], serial:u64 nonzero)
```

A KID selects a signing key, not a serial namespace. Two issuers can each issue serial 1 without collision. Serial and KID exhaustion stops allocation; neither wraps. Textual UIDs, serials, and GIDs use canonical unsigned decimal, and 16-byte binary IDs use 32 lowercase hexadecimal characters. Above `2^53`, configuration and language boundaries use strings rather than floating-point numbers.

## 3. Legacy profile

### 3.1 `MeshCert`: exactly 152 bytes

| Offset | Width | Field |
|---:|---:|---|
| 0 | 1 | `version = 1`; zero denotes an empty slot only, not a certificate |
| 1 | 1 | role flags: `NODE=0x01`, `USER=0x02`, `AUTHORITY=0x04` |
| 2 | 2 | inclusive `valid_from_epoch` |
| 4 | 2 | inclusive `expires_epoch` |
| 6 | 2 | `issuer_key_id` |
| 8 | 4 | `serial_id` |
| 12 | 4 | `principal_uid` |
| 16 | 8 | `groups_mask` |
| 24 | 16 | `domain_hash` |
| 40 | 16 | `node_id`, or dual-key authority binding |
| 56 | 32 | `static_x25519_pub` |
| 88 | 64 | Ed25519 signature over bytes 0..88 under label `r9 mesh cert sig` |

Validation checks version, required role, expected domain, validity interval, CRL epoch floor, peer X25519 key binding, NodeId, and revocation. Delegated verification also checks group-mask attenuation, authority signing-key binding, chain depth, cycles, unused intermediates, and the prohibition on forbidden sub-delegation.

The legacy group mask is exactly 64 bits. It cannot represent a v2 GID above 63, and no shift, truncation, hash-derived local UID, or packed `(slot << 32) | uid` comparison is a valid conversion.

### 3.2 Legacy Noise messages and grant

The Noise suite is `Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3`, with prologue `9P2000.aead/factotum`. The initiator mixes the responder static key before Msg1. All-zero X25519 results are rejected.

Direct Msg1 is **296 bytes**:

```text
e_c[32]
s_c[32] + noise_mac[32]                         // encrypted and hashed
ClientAuthPayload[168] + noise_mac[32]          // encrypted and hashed
```

The 168-byte plaintext `ClientAuthPayload` is:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 1 | `auth_flags`: `HAS_CERT=0x01`, `HAS_CHAIN=0x02` |
| 1 | 3 | reserved zero |
| 4 | 2 | initiator's observed domain epoch |
| 6 | 2 | requested mount policy flags |
| 8 | 8 | fresh per-mount nonce salt |
| 16 | 152 | MeshCert, or the empty slot in pinned-static mode |

With `N > 0` presented delegated authorities, Msg1 appends one sealed block:

```text
repeated N times: MeshCert[152] || ed25519_sign_pub[32]
noise_mac[32]
msg1_len(N) = 296 + 184*N + 32, N = 1..=2
```

Thus the complete legacy sizes are 296, 512, and 696 bytes. The authority records are nearest issuer first. The maximum chain depth is three certificates including the leaf.

Legacy Msg2 is **112 bytes**:

```text
e_s[32]
CapGrant[48] + noise_mac[32]
```

`CapGrant` is:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 32 | capability token used by `EXT_CAP_TOKEN` |
| 32 | 4 | authenticated `principal_uid` / transport client ID |
| 36 | 4 | initiator certificate serial for live CRL checks |
| 40 | 8 | authorized `groups_mask` |

The RFC's older 144-byte Msg1 and client-id/server-epoch/reserved grant description are not the current legacy implementation. V2's fixed 144-byte Msg1 overhead is a different profile and must not be used to reinterpret legacy bytes.

### 3.3 Legacy `revoked.roar`: `R9CR` version 1

The file is:

```text
SignedCrlHeader[144] || serials_roar[] || uids_roar[]
```

The header is:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 4 | magic `R9CR` |
| 4 | 1 | version 1 |
| 5 | 1 | flags, zero |
| 6 | 2 | issuer KID |
| 8 | 8 | monotonic `crl_seq` |
| 16 | 2 | emergency `min_valid_epoch` floor |
| 18 | 2 | current domain epoch; zero in older undated lists |
| 20 | 4 | reserved zero |
| 24 | 16 | domain hash |
| 40 | 4 | serial bitmap byte length |
| 44 | 4 | UID bitmap byte length |
| 48 | 32 | `BLAKE3(serials_roar || uids_roar)` |
| 80 | 64 | Ed25519 signature over bytes 0..80 under label `r9 mesh crl sig` |

The two bodies use the existing legacy Roaring `u32` set encoding, **not** `R9IDSET1`. Verification checks exact total length, domain, signature, body digest, and accepted sequence floor. Chained verification can authenticate a delegated CRL signer against the previous CRL and authority directory. Freshness uses the signed epoch plus trusted file publication time; an undated or stale signed list does not authorize new mesh sessions.

Legacy consumers include `crypto::cert::{MeshCert, SignedCrlHeader, RoaringCrl}`, legacy factotum `noise_ik`, `meshsession::crl`, `crlsync`, `meshsetup`, `discover`, and the existing kernel export/reclaim paths. Those consumers do not become v2 readers merely because they open a path named `revoked.roar`.

## 4. V2 certificate and bundled credential

### 4.1 `R9MC`: exactly 256 bytes

| Offset | Width | Field |
|---:|---:|---|
| 0 | 4 | ASCII `R9MC` |
| 4 | 1 | version 2 |
| 5 | 1 | subject role: 1 Node, 3 User, 4 Authority |
| 6 | 2 | issuer KID, nonzero |
| 8 | 2 | subject KID: authority only, zero otherwise |
| 10 | 2 | inclusive valid-from epoch |
| 12 | 2 | inclusive expiry epoch |
| 14 | 2 | reserved zero |
| 16 | 16 | authority domain hash |
| 32 | 16 | issuing authority ID, nonzero |
| 48 | 8 | issuer-local serial, nonzero |
| 56 | 8 | subject UID for User, zero otherwise |
| 64 | 16 | NodeId or dual-key authority binding |
| 80 | 32 | subject static X25519 public key, nonzero |
| 112 | 32 | granted-group commitment |
| 144 | 16 | delegated subject issuer ID: authority only, zero on a leaf |
| 160 | 32 | delegated subject Ed25519 public key: authority only, zero on a leaf |
| 192 | 64 | Ed25519 signature over bytes 0..192 under label `r9 mesh cert v2\0` |

The group commitment is unkeyed BLAKE3-256 over:

```text
"r9 mesh groups\0" || authority_domain_hash[16] || complete_R9IDSET1_frame
```

The frame includes its own 32-byte header, even when empty. The certificate signs the digest; the variable set is not appended to the signed input.

`valid_from <= expires` is required. Verification uses a trusted current epoch, checks both certificates' validity and the CRL floor against `valid_from`, matches the leaf static key to the Noise peer, verifies signatures against independently pinned trust, and checks every certificate reference and applicable UID against a complete fresh CRL. A parsed R9MC or R9CRED02 is untrusted until those checks complete.

### 4.2 `R9CRED02`: one leaf and optional parent

The envelope is:

```text
magic[8] = "R9CRED02"
total_bytes:u32                  // exact whole object length
certificate_count:u8             // 1 or 2
reserved_zero[3]
leaf:   R9MC[256] || leaf_groups:R9IDSET1
parent: R9MC[256] || parent_groups:R9IDSET1   // only when count = 2
```

There are no per-pair length prefixes beyond each set's own `frame_bytes`, no placeholder certificates, and no trailing bytes. Count 1 means a root-signed leaf. Count 2 means leaf followed by exactly its signing authority. The leaf cannot itself be an Authority subject. Parent and leaf domains must match, and the parent's `(subject issuer_id, subject KID)` must equal the leaf's issuing `(issuer_id, issuer KID)`.

The parent is verified against the pinned root; the leaf is then verified against the parent subject key. The parent's Ed25519 key must differ from the root key. The leaf granted set MUST be a subset of the parent granted set. A missing, noncanonical, oversized, or digest-mismatched set is an error, never an empty-set or low-mask substitute.

Exact size bounds:

| Object | Minimum | Maximum |
|---|---:|---:|
| One R9MC + empty R9IDSET1 pair | 288 | 65,792 with the per-set ceiling |
| Direct R9CRED02, count 1 | 304 | 65,808 |
| Delegated R9CRED02, count 2 | 592 | 131,600 |

Per-membership-set limits are 65,536 frame bytes, 2048 buckets, 4096 containers, 1,048,576 members, and a 704 KiB admission charge. These are decoder limits, not permission to shrink a set to fit a transport.

### 4.3 Granted versus effective groups

The certificate's bundled set is the issuer's **granted** set. Local policy, federation mapping, and delegation can narrow it into a different **effective** set. The effective set has its own commitment under the policy domain:

```text
BLAKE3("r9 mesh groups\0" || policy_domain[16] || effective_R9IDSET1)
```

Never replace the granted-set digest with a projected-set digest, and never treat numerical coincidence across domains as membership. A foreign principal's origin domain controls identity and revocation; the serving domain controls effective permissions.

## 5. `IdSet64` and `R9IDSET1`

`IdSet64` is a mathematical set of unsigned 64-bit IDs. It carries no domain, issuer, policy, or signature; the enclosing object supplies that meaning. It is not a portable Roaring file and not a concatenation of legacy CRL bitmap bodies. The full contract and vectors are in [`ds/IDSET64.md`](../../ds/IDSET64.md).

### 5.1 Frame structure

```text
frame     = header bucket[bucket_count]
bucket    = bucket_header container[container_count]
container = container_header payload[payload_bytes]
id        = (high32 << 32) | (middle16 << 16) | low16
```

There is no alignment padding, offset table, terminator, or trailing data.

Frame header, 32 bytes:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 8 | magic `R9IDSET1` |
| 8 | 8 | `frame_bytes`, exactly the supplied frame length |
| 16 | 8 | `bucket_count` |
| 24 | 8 | total cardinality |

The only empty representation is 32 bytes with `(frame_bytes,bucket_count,cardinality) = (32,0,0)`. Missing bytes are not an empty set.

Bucket header, 8 bytes: `high32:u32` and `container_count:u32`. High32 values strictly increase; each bucket has 1..=65,536 containers.

Container header, 8 bytes:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 2 | `middle16`, strictly increasing within the bucket |
| 2 | 1 | kind: 0 array, 1 run, 2 bitmap |
| 3 | 1 | reserved zero |
| 4 | 2 | `cardinality_minus_one`; `0xffff` means 65,536 |
| 6 | 2 | payload bytes, excluding this header |

### 5.2 Canonical representation

For `n` values and `r` maximal consecutive runs, choose the smallest eligible `(payload_bytes,kind)` lexicographically, with array before run before bitmap on ties:

| Kind | Cost | Payload |
|---|---:|---|
| Array 0 | `2n`, only for `n <= 4096` | Strictly increasing `u16` values |
| Run 1 | `4r` | `(start:u16, additional:u16)` pairs for `[start,start+additional]` |
| Bitmap 2 | 8192 | 65,536 bits, least-significant bit first within each byte |

Runs cannot cross containers, overflow 65,535, or be adjacent/overlapping. Every representation must reproduce the declared cardinality and win the canonical cost comparison. Readers reject rather than normalize a semantically equivalent noncanonical encoding.

Admission charge is `frame_bytes + 64*buckets + 128*containers`, in addition to independent byte, bucket, container, and member limits. `decode_charged` spends one aggregate budget across all frames in an envelope. A limit failure never authorizes dropping members or treating a revocation set as empty.

## 6. V2 revocation: `R9CRL002`

### 6.1 Header and body

The header is exactly 176 bytes:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 8 | magic `R9CRL002` |
| 8 | 4 | exact total file bytes |
| 12 | 2 | signing root KID |
| 14 | 2 | reserved zero |
| 16 | 16 | domain hash |
| 32 | 16 | signing root issuer ID |
| 48 | 8 | nonzero domain CRL sequence, stable across root key rotation |
| 56 | 2 | minimum valid-from epoch |
| 58 | 2 | nonzero current epoch, at least the floor |
| 60 | 4 | issuer entry count, 0..=4096 |
| 64 | 4 | UID frame byte length |
| 68 | 12 | reserved zero |
| 80 | 32 | unkeyed `BLAKE3(body)` |
| 112 | 64 | Ed25519 signature over bytes 0..112 under label `r9 mesh crl v2\0` |

The body is:

```text
revoked_uids:R9IDSET1
repeated count times, in strictly increasing raw issuer_id order:
    issuer_id[16]
    revoked_serials:R9IDSET1
```

The UID frame can be empty. Every serial frame must be nonempty and must not contain serial zero. Empty serial sets are omitted. Duplicate or zero issuer IDs, inconsistent lengths, trailing bytes, and noncanonical sets are invalid. An absent issuer entry means no serials revoked by this complete list for that issuer; it does not establish issuer trust.

Only the domain root signs in this phase. The signed sequence and `min_valid_epoch <= current_epoch` are required. `published_unix` is trusted source metadata used for freshness but is not covered by the R9CRL002 signature.

Limits:

| Item | Limit |
|---|---:|
| Issuer entries | 4096 |
| Revocations added by one update call | 4096 |
| Aggregate set frame bytes | 16 MiB |
| Aggregate buckets | 262,144 |
| Aggregate containers | 524,288 |
| Aggregate members | 2^32 |
| Aggregate admission charge | 96 MiB |
| Maximum complete file | 16,842,928 bytes |

### 6.2 Publication and use

A candidate is completely verified before atomic publication. `CrlState::publish` rejects domain/issuer inconsistency, sequence rollback, a different header at the same sequence, floor rollback, and stale publication. At an unchanged sequence, the complete verified 176-byte header—including signature and exact body digest—must be identical to the accepted header. Root key rotation requires an authenticated pin update; a presented key cannot replace the pin.

Every mesh decision reacquires a fresh view. Missing, incomplete, or stale lists are not clean defaults. Certificate checks use the issuer-specific serial set; user checks use the domain UID set. Live rechecks retain both leaf and parent references. The local-console stale exception belongs only to login policy and does not relax mesh verification.

## 7. V2 Noise grant and message bounds

### 7.1 `R9GRANT2`

The grant is a 144-byte prefix followed by exactly one effective R9IDSET1 frame:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 8 | magic `R9GRANT2` |
| 8 | 4 | total grant bytes |
| 12 | 1 | leaf role: 1 Node or 3 User |
| 13 | 1 | reserved zero |
| 14 | 2 | nonzero server epoch |
| 16 | 16 | origin domain |
| 32 | 16 | leaf issuer ID |
| 48 | 8 | leaf serial |
| 56 | 8 | UID for User, zero for Node |
| 64 | 16 | policy/serving domain |
| 80 | 32 | effective-group commitment under the policy domain |
| 112 | 32 | nonzero capability token |
| 144 | variable | effective R9IDSET1 |

The token is keyed BLAKE3 under a fresh server token key over `"r9 mesh grant v2\0"` and a context containing the 112-byte prefix, hash of the exact peer R9CRED02, and Noise transcript hash. The grant is not a login SID or migration permit.

When the effective domain equals the peer's home domain, the effective set MUST be a subset of the leaf granted set and the server epoch must cover the certificate chain. On that same-domain path, the client also rejects a grant whose server epoch is below its freshly verified current epoch. Foreign projection uses the selected origin trust and serving policy domain. The authorization callback must bind origin, leaf and optional parent references, provider slot, policy sequence, and effective set to the verified peer.

### 7.2 Message sizes and transport

V2 Msg1 is `144 + credential_bytes`, so 448..=131,744 bytes. V2 Msg2 is `64 + grant_bytes`, so 240..=65,744 bytes. The factotum responder result is 80 shared bytes (`session_secret[32] cap_token[32] peer_node_id[16]`), followed by the full grant and exact peer credential: 560..=197,360 bytes.

| Object | Calculation | Maximum |
|---|---|---:|
| Msg1 | `144 + 131600` | 131,744 |
| Msg2 | `64 + 144 + 65536` | 65,744 |
| Factotum server result | `80 + 144 + 65536 + 131600` | 197,360 |

The raw v2 transport uses `r9mesh3\0` and `u32` lengths. The 9P auth-FID transport prefixes a `u32` total message length and uses contiguous fragmented reads/writes. Factotum `start2` uses `part ` and `ok part ` records carrying `total:u32 offset:u32 bytes`, with at most 4000 payload bytes per part and a 4096-byte RPC ceiling. At that payload size, maximum Msg1, Msg2, and server result require 33, 17, and 50 fragments respectively. Incomplete state is discarded on clunk, abort, or timeout.

## 8. Enrollment profiles

### 8.1 Profile matrix

| Item | Legacy enrollment | V2 enrollment |
|---|---|---|
| Public response | `R9EB1` fixed slots | `R9ENROL2` header + two exact R9CRED02 objects |
| Size | 500 flat, 532 delegated; optional wrapped PSK adds 32, yielding 532 or 564 | 704 minimum without wrapped field; 263,328 maximum with two maximum credentials and 32-byte wrapped field |
| User/gateway identity | 152-byte MeshCert each | Variable R9CRED02 each; User and Node roles checked |
| Delegation | Optional 152-byte subca slot plus 32-byte signing key | Each credential independently has count 1 or 2; no placeholder slots |
| QR | `r9enroll://v1/` + `R9QR1`, online ticket or offline certificate bundle | `r9enroll://v2/` + `R9QR2`, online ticket or offline file commitment |
| Offline transfer | QR can directly carry both legacy certificates | Complete file plus separate verification QR; no multi-frame QR or truncation |
| Proof of possession | `R9PP`, 56 bytes | `R9POP002`, 100 bytes |
| Trust | QR-pinned legacy CA and chain verification | Independently pinned root, fresh CRL, exact file/QR anchor match, local user key and gateway key verification |

### 8.2 Legacy `R9EB1`

| Offset | Width | Field |
|---:|---:|---|
| 0 | 5 | magic `R9EB1` |
| 5 | 1 | flags: bit 0 subca present, bit 1 wrapped PSK present |
| 6 | 2 | root CA KID |
| 8 | 2 | current epoch |
| 10 | 2 | proof TTL seconds |
| 12 | 32 | root CA Ed25519 public key |
| 44 | 152 | user MeshCert |
| 196 | 152 | subca MeshCert, or empty slot when absent |
| 348 | 152 | gateway/edge MeshCert |
| 500 | 32 | subca Ed25519 public key, only when flag bit 0 is set |
| after above | 32 | wrapped PSK, only when flag bit 1 is set |

The legacy online claim request is exactly 80 bytes: `ticket_id[16] static_x25519_pub[32] claim_mac[32]`. The claim MAC is keyed BLAKE3 under the one-time token over the submitted public key.

Legacy `R9PP` is 56 bytes: magic[4], `serial_id:u32`, `principal_uid:u32`, `verified_at_epoch:u16`, reserved `u16`, `node_id[16]`, 20-byte MAC, and four trailing zero bytes. The MAC truncates keyed BLAKE3 under `"r9 pop confirm" || first_32_bytes` to 20 bytes.

### 8.3 V2 `R9ENROL2`

The 96-byte header is:

| Offset | Width | Field |
|---:|---:|---|
| 0 | 8 | magic `R9ENROL2` |
| 8 | 4 | exact total file bytes |
| 12 | 2 | flags; only bit 0, wrapped field present |
| 14 | 2 | root KID |
| 16 | 2 | nonzero enrollment epoch |
| 18 | 2 | proof TTL seconds |
| 20 | 4 | user credential byte length |
| 24 | 4 | gateway credential byte length |
| 28 | 4 | reserved zero |
| 32 | 16 | domain hash |
| 48 | 16 | root issuer ID |
| 64 | 32 | root Ed25519 verification key |

Append the exact user R9CRED02, exact gateway R9CRED02, and optional 32-byte wrapped field. The user leaf must be User and the gateway leaf must be Node. Both chains must terminate at the independently trusted root pin. Overlap between chains does not relax validation. The enrollment epoch cannot exceed the trusted current epoch.

V2 `R9POP002` is 100 bytes:

```text
magic[8]
domain[16]
issuer_id[16]
serial:u64
uid:u64
epoch:u16
reserved_zero[6]
node_id[16]
confirmation_mac[20]
```

The MAC is the first 20 bytes of keyed BLAKE3 over `"r9 pop confirm v2\0" || bytes[0..80]`. Claims are tracked by the full certificate reference, not a bare serial.

### 8.4 V2 QR and offline commitment

`r9enroll://v2/` carries unpadded base64url of:

```text
R9QR2[5] kind:u8 root_kid:u16 root_issuer_id[16] root_key[32] domain:s8 ...
```

`s8` is one length byte followed by nonempty UTF-8. Kind 1 adds gateway NodeId, gateway X25519 public key, one-time token, gateway address, and enrollment endpoint. Kind 2 adds gateway address, `file_bytes:u32`, and:

```text
BLAKE3("r9 enrollment file v2\0" || exact_R9ENROL2_file)
```

The current URI ceiling is 666 bytes: a 14-byte prefix leaves 652 base64url characters, or at most 489 raw bytes. The offline QR verifies the expected file and pinned authority; it does not replace chain verification or carry vault unlock material. Verify and install from the same retained bytes. A mismatch or cancellation leaves the existing identity intact.

## 9. Consumer support and integration boundaries

Support is per consumer, not implied by a shared crate name or magic prefix.

| Consumer | Legacy support | V2 support and limits |
|---|---|---|
| `crypto` | `cert` and fixed-size `noise_ik`, including delegated chains | `identity` and `noise_ik::v2`; strict credential, CRL, grant, and freshness verification |
| `ds` | Legacy Roaring `u32` sets used by old CRLs | Separate `IdSet64` canonical codec and independent vectors; no implicit conversion |
| `domctl` | `init-ca`, `issue-cert`, `pack-crl`, legacy invite/inspect | `invite-v2` requires Cargo feature `invite-v2`; issuance support uses `issue-v2`. These features are not default-enabled. |
| `enrollsrv` | Legacy claim, R9EB1, R9PP service | `issue-v2` enables the v2 issuance path; durable route provisioning is host-gated to macOS/Linux. Default legacy service remains distinct. |
| `factotum` | `start proto=noise_ik` fixed-size RPC and legacy `revoked.roar` view | Built-in `start2` adapter requires an authorized local `profile=` selection and uses segmented RPC. No auto-detection or legacy fallback. |
| `meshsession` | `r9mesh1`/`r9mesh2`, fixed legacy 9P auth writes, legacy live CRL | `segmented` module provides explicit `r9mesh3`, fragmented 9P auth, and typed v2 results. Callers choose the module. |
| `r9term-proto` | `qr_enroll` parses R9QR1/R9EB1 and verifies MeshCert chains | `enrollment_v2` parses R9QR2/R9ENROL2 and verifies v2 chains. Its module documentation explicitly says no v1 decoding or installation. |
| r9term desktop/Android | Legacy session paths remain available | Current desktop CLI/session and Android FFI contain explicit `meshsession::segmented::terminal` v2 paths; they do not make legacy and v2 messages interchangeable. |
| `cpusrv` | Legacy admission and role/group-mask checks | Current v2 admission uses certified credentials, effective sets, and full certificate references. |
| Kernel `devmnt`/`exportfs`/`aead_loop` | Legacy Noise, capabilities, FID reclaim, and legacy CRL integrations | `mount-v2` and dedicated certified export paths consume segmented v2 results. Certified export is separately authorized and does not inherit legacy numerical UID projection or legacy reclaim semantics. |
| `crlsync` | Verifies legacy `R9CR` files and monotonic floors | Not an R9CRL002 decoder. V2 publication uses `CrlState`/identity-store flows instead. |
| `r9-9p` / `r9term-proto` 9P codecs | AEAD codec support does not itself verify MeshCert identity | ACK/TLV/9P codec support does not itself parse or authorize R9CRED02. Identity verification remains in the identity/factotum consumer. |

The v2 certified export in [`port/src/exportfs/certified.rs`](../../port/src/exportfs/certified.rs) binds origin and mapped principals, leaf and parent references, effective digest, peer, user, epoch, and policy sequence to an external authority. It rejects mismatched grants, peer/token/effective-set inconsistencies, stale authority, foreign FID owners, and unsupported operations. Its current dedicated boot-subtree export is read-only and is not evidence that every legacy operation is available under v2.

## 10. Verification and evidence

| Evidence class | Current coverage | Boundary |
|---|---|---|
| Frozen contracts | Legacy structs/constants in `crypto/src/cert.rs` and `noise_ik.rs`; v2 structs/constants in `crypto/src/identity*` and `noise_ik/v2.rs`; R9IDSET1 in `ds/IDSET64.md` and its codec | Source and explicit format contracts define bytes; old design documents do not override them |
| Host vectors | `crypto/tests/identity_envelopes.rs` pins signed v2 credential/CRL bytes, wide IDs, equal serials under different issuers, and offline file/QR behavior; `ds/vectors/idset64.rs` pins canonical sets | Independent vectors are not production interoperability evidence by themselves |
| Host implementation tests | `crypto/tests/{cert,noise_ik,identity_envelopes,idset64_vectors}.rs`, `ds/tests/idset64.rs`, `crypto/src/noise_ik/v2/tests.rs`, factotum `noise_ik_v2` tests, enrollment and consumer tests | Tests were inspected, not rerun for this documentation change |
| QEMU / minimega / physical | No new end-to-end identity interoperability run is claimed by this page | Do not infer guest, fleet, Android-device, or hardware-keystore validation from host vectors |

Useful conformance commands, when the corresponding workspace is available, are `cargo test -p crypto --test identity_envelopes`, `cargo test -p crypto --test idset64_vectors`, `cargo test -p crypto --test noise_ik`, and `cargo test -p ds --test idset64`. Consumer-specific v2 tests live beside the factotum, meshsession, enrollment, cpusrv, and r9term crates and must be run in their own workspaces.

## 11. Source map

- Legacy certificate/CRL: [`crypto/src/cert.rs`](../../crypto/src/cert.rs)
- Legacy Noise and grants: [`crypto/src/noise_ik.rs`](../../crypto/src/noise_ik.rs)
- V2 identifiers and profile boundary: [`crypto/src/identity.rs`](../../crypto/src/identity.rs)
- V2 credential: [`crypto/src/identity/credential.rs`](../../crypto/src/identity/credential.rs)
- V2 CRL: [`crypto/src/identity/revocation.rs`](../../crypto/src/identity/revocation.rs)
- V2 Noise/grant: [`crypto/src/noise_ik/v2.rs`](../../crypto/src/noise_ik/v2.rs)
- Set contract and codec: [`ds/IDSET64.md`](../../ds/IDSET64.md), [`ds/src/roaring/idset64/wire.rs`](../../ds/src/roaring/idset64/wire.rs)
- V2 enrollment: [`tools/r9term/crates/r9term-proto/src/enrollment_v2.rs`](../../tools/r9term/crates/r9term-proto/src/enrollment_v2.rs), [`tools/r9term/crates/r9term-proto/src/enrollment_v2/qr.rs`](../../tools/r9term/crates/r9term-proto/src/enrollment_v2/qr.rs)
- Legacy enrollment: [`tools/r9term/crates/r9term-proto/src/qr_enroll.rs`](../../tools/r9term/crates/r9term-proto/src/qr_enroll.rs), [`sys/src/libstd_r9/examples/enrollsrv/src/wire_bundle.rs`](../../sys/src/libstd_r9/examples/enrollsrv/src/wire_bundle.rs)
- Segmented identity transport: [`sys/src/lib/r9-identity-transport/src/segments.rs`](../../sys/src/lib/r9-identity-transport/src/segments.rs), [`sys/src/libstd_r9/examples/meshsession/src/segmented.rs`](../../sys/src/libstd_r9/examples/meshsession/src/segmented.rs)
- Factotum v2 adapter: [`sys/src/libstd_r9/examples/factotum/src/proto/noise_ik_v2.rs`](../../sys/src/libstd_r9/examples/factotum/src/proto/noise_ik_v2.rs)
- Kernel certified integration: [`port/src/mesh/certified.rs`](../../port/src/mesh/certified.rs), [`port/src/exportfs/certified.rs`](../../port/src/exportfs/certified.rs), [`port/src/aead_loop/certified.rs`](../../port/src/aead_loop/certified.rs)
