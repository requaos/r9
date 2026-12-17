# IS-0 — identity envelopes and operating limits

Draft 1, 2026-12-17. Companion to [ID-SCALE](IDENTITY-SCALING.md) and [R9IDSET1](../../ds/IDSET64.md). This is the target for the clean cutover, not a description of the current binaries. The owner chose **file plus verification QR** for air-gapped enrollment; online invitations remain single QR tickets. No identity-format negotiation, legacy mask or conversion mode.

## 1. Representation and ownership

All integer fields are unsigned little-endian. Ranges are byte offsets, end exclusive. Byte strings and 16-byte IDs are opaque, never native integers. Sizes include the indicated header. Require exact lengths, checked sums and products before allocation, zero reserved bytes, known tags and no trailing bytes. Each new magic below is literal ASCII. `H` is unkeyed BLAKE3-256. Signature labels include the indicated single NUL. Existing domain-hash, node-ID, authority-key binding and epoch semantics remain in `crypto/src/cert.rs`.

| Meaning | Canonical key | Lifetime |
|---|---|---|
| Named principal | `(authority_domain[16], uid:u64)` | Independent of any certificate. Do not recycle. |
| Group | `(domain[16], gid:u64)` | All values including 0, 63, 64 and `u64::MAX` use the same set. |
| Issuer | `(domain[16], issuer_id[16])` | Domain-assigned, nonzero and never reused. |
| Signing key | `(domain, issuer_id, kid:u16)` | Nonzero issuer-local key ID. Rotation does not rename the issuer. |
| Certificate | `(domain, issuer_id, serial:u64)` | Serial 1 through `u64::MAX`. A second issuer can also issue serial 1. |
| Login | `(domain, uid, sid[16])` | Fresh nonzero SID, inherited, independent of display and execution node. |

Represent callers as `Anonymous`, `Node(domain,node_id)` or `User(domain,uid)` in policy. Only `User` carries a UID. A non-user wire slot is zero because its role says absent; a named user with UID zero is invalid. `u32::MAX` and `u64::MAX` are not anonymous sentinels. Do not interpret an unverified or missing credential as an anonymous grant. A local drop to `none` preserves accountability and bars migration. Keep `client_id`, transport handles, PIDs, scope IDs and role IDs separate from identity.

All text identity IDs use canonical unsigned ASCII decimal (1–20 digits, no sign or redundant leading zero, checked through `18446744073709551615`); binary IDs in text use 32 lowercase hex characters in byte order. Use strings at Nix/JSON/JavaScript boundaries, including above `2^53` and the signed 64-bit range. No float conversions, packed `(slot << 32) | uid` comparisons or hash-derived local UIDs. Use tuple comparisons and explicit directory mappings.

## 2. Issuer lifecycle

1. Register a nonzero 128-bit issuer ID once under the domain root. The pinned root record binds domain, root issuer ID, KID and public key. A delegated issuer's binding comes from its root-signed authority certificate, not a serial cast to a KID. Reject collisions, mismatched IDs, unused intermediates and a second delegated level. Keep the existing explicit `kid=` requirement.
2. Store one durable allocator per `(domain,issuer_id)`, shared by all that issuer's signing keys. The state is the last reserved serial, initially 0. Serialize reservations with one writer or a transactional store. Reserve `[last+1, last+n]` with checked arithmetic and persist the new high watermark **before** returning any serial. Sync the file and replacement directory or use the store's equivalent durable commit. A crash may leave gaps. Never reconstruct a missing ledger as zero for an existing issuer. Fence concurrent or stale writers; refuse issuance on corruption or rollback.
3. Rotation installs an authenticated successor key under the same issuer ID and a fresh KID. Retain prior verification bindings while their certificates can still be accepted. Carry forward the serial ledger, CRL sequence and revocation history. A new root key needs an authenticated trust-anchor update; a presented key alone cannot replace a pin. Never reuse a KID for a different key in the same issuer. On exhaustion stop allocation; neither serial nor KID wraps. Retiring an issuer preserves its historical revocations.
4. Distinguish the signer from the subject. If root R signs authority A's certificate 17, and A signs leaf 17, revoke A's certificate under `(R,17)` and the leaf under `(A,17)`. The verifier and live recheck retain both references. Renewing the authority certificate does not reset A's counter.

## 3. Certificate and bundled credential

`R9MC` v2 is **256 bytes**. The first 192 bytes are signed by the issuer using Ed25519 over `"r9 mesh cert v2\0" || bytes[0..192]`. The result is within the existing 256-byte signing-input limit. No variable set or key is appended to the signed input itself.

| Bytes | Field |
|---|---|
| 0..4, 4, 5 | `R9MC`, version 2, role flags. `NODE=1`, `NODE|USER=3`, `AUTHORITY=4`. |
| 6..8, 8..10 | Issuer KID; subject KID (authority only). |
| 10..12, 12..14, 14..16 | Inclusive valid-from and expiry epochs; reserved. |
| 16..32, 32..48 | Authority domain hash; issuing authority ID. |
| 48..56, 56..64 | Issuer-local serial; subject UID if `USER`, zero otherwise. |
| 64..80, 80..112 | Node ID; subject static X25519 public key. For an authority use the existing dual-key node binding. |
| 112..144 | `H("r9 mesh groups\0" || domain_hash || complete_R9IDSET1_frame)`. |
| 144..160, 160..192 | Delegated subject issuer ID and Ed25519 public key; zero on a leaf, required on an authority. |
| 192..256 | Signature, 64 bytes. |

`R9CRED02` is `magic[8] | total:u32 | count:u8 | zero[3]`, followed by `count` pairs of `R9MC || R9IDSET1`. Read each set length from its own header. Count 1 means root-signed leaf; 2 means leaf followed by exactly its signing authority. No placeholder slots. The issuer of the leaf must equal the authority subject, including its KID. Verify both sets and signatures and the full chain; a child cannot exceed the delegated ceiling. An empty set is a **present** 32-byte frame. For a missing, invalid or oversized set reject the credential, never substitute a low mask or empty frame.

Keep the granted set and the policy-filtered effective set distinct. An immutable verified set may be shared by local references. A receiver must obtain the matching canonical bytes, not just a digest or an index into another node's memory.

## 4. Revocation

`R9CRL002` has a **176-byte** header. Only the domain authority signs in this phase. Sign `"r9 mesh crl v2\0" || bytes[0..112]` with Ed25519. The body hash covers the entire UID set, issuer IDs and serial sets in their exact order.

| Bytes | Field |
|---|---|
| 0..8, 8..12, 12..14, 14..16 | Magic, total bytes, signing KID, reserved. |
| 16..32, 32..48 | Domain hash, signing issuer ID. |
| 48..56, 56..58, 58..60 | Domain CRL sequence, minimum valid-from epoch, current epoch. |
| 60..64, 64..68, 68..80 | Issuer entry count, UID frame bytes, reserved. |
| 80..112, 112..176 | `H(body)`, signature. |

Body: one revoked-UID frame, then exactly `count` entries `issuer_id[16] || revoked_serial_frame`. Require strictly increasing issuer IDs in raw byte order. Omit empty serial sets; reject duplicate or zero issuer IDs, serial 0 and inconsistent frame lengths. An absent entry means no serials revoked by this complete, verified domain list for that issuer. It does not establish issuer trust. An absent, stale or incomplete **list** cannot be treated as clean. Preserve the owner's stale-CRL exception for local console use only.

Validate a complete candidate before atomic publication. Only a byte-identical current list may refresh at the same sequence. Reject sequence, epoch or floor regression; compare `valid_from` to the floor, not expiry. Recheck every certificate reference in the active chain and all applicable named UIDs, including detached sessions. Domain-wide UID revocation and issuer-scoped certificate revocation must never use the same bare numeric lookup.

## 5. Capability and transport

[WIRE-COMPACT](WIRE-COMPACT.md) runs in parallel. Count only useful bytes in each 9P data fragment. Its 4096-byte cipher chunk, factotum's 4096-byte RPC boundary and the negotiated `msize` are independent limits. Preserve the distinction between plain handshake framing and sealed data frames.

`R9GRANT2` has a **144-byte** prefix followed by exactly one effective `R9IDSET1` frame. `0..8` magic, `8..12` total, `12` leaf flags, `13` zero, `14..16` server epoch, `16..32` origin domain, `32..48` issuer, `48..56` serial, `56..64` UID slot, `64..80` policy domain, `80..112` effective group commitment using the **policy** domain, `112..144` existing 32-byte capability token. Bind the full principal and certificate references, policy domain and effective commitment in the grant context. This grant is not a login SID or a migration permit.

- Keep the Noise IK primitive and its 16-byte client metadata. Replace the fixed certificate and separate authority records with a single bundled credential in the sealed authentication payload. The chain flag agrees with the credential count. For a certified exchange, `msg1 = 144 + credential_bytes`; `msg2 = 64 + grant_bytes`. Change all fixed stack arrays and caller lengths together. A pin alone never conveys a user identity.
- Raw transport: `r9mesh3\0`, the existing two length-prefixed names, then `msg1_len:u32 || msg1`. Successful status is followed by `msg2_len:u32 || msg2`. Preserve error framing. Include framing in the transcript. The old chained `u16` length is insufficient for **either** maximum message.
- On 9P auth fids transfer `u32 total_message_bytes || message` as contiguous offset reads/writes. Respect negotiated `msize` minus actual framing; reject gaps, restarts, overlapping fragments, excess bytes and phase changes mid-message. Complete one authentication decision only after the whole message. Discard incomplete state on clunk, abort or timeout. Update both `meshsession` and kernel bootstrap consumers; a larger constant alone cannot fix the existing single offset-zero write.
- Factotum keeps its 4096-byte RPC boundary. Use a per-conversation segmented transfer for both directions: `part ` followed by `total:u32 | offset:u32 | bytes` and `ok part ` with the same fields for reads. Limit payload to 4000 bytes or the smaller negotiated I/O limit after framing. Require progress, one bounded in-flight message per direction, and a complete validated result before `done`. Apply this to factotum's internal login roundtrip too. Return `done` data as a typed segmented body: the existing 80 shared bytes; on the responder append the full grant and verified peer credential so live checks retain parent identity. Verify the shared token agrees with the grant. No text expansion of group sets or truncation to the old 107-byte response.

## 6. Enrollment and offline storage

`R9ENROL2`: `0..8` magic, `8..12` total, `12..14` flags (bit 0: wrapped PSK present), `14..16` root KID, `16..18` epoch, `18..20` proof TTL, `20..24` user credential length, `24..28` gateway credential length, `28..32` zero, `32..48` domain, `48..64` root issuer ID, `64..96` root verification key. Append user and gateway `R9CRED02` objects, then the existing 32-byte wrapped field if present. Overlap between chains does not relax validation. Trust the enrollment anchor, not a root supplied solely by the file. `R9POP002` confirmation carries `magic[8] | domain[16] | issuer[16] | serial:u64 | uid:u64 | epoch:u16 | zero[6] | node[16] | confirmation[20]`; use the existing confirmation mechanism with a v2 label over the first 80 bytes. Track claims by the full certificate reference.

**Online:** a single ticket QR. **Offline (owner decision):** transfer the complete bundle as a file and scan a separate trusted QR that commits to that file. No network fetch, multi-frame QR or truncation. The QR verifies the expected bundle and pinned authority; it does not replace chain verification or contain the vault unlock material. Do not place unwrapped secret material in a transferable public bundle. Use the existing protected provisioning path for private material.

`r9enroll://v2/` plus unpadded base64url of `R9QR2[5] | kind:u8 | root_kid:u16 | root_id[16] | root_key[32] | domain:s8`. Here `s8` is one byte of byte length followed by nonempty UTF-8. Kind 1 appends the online ticket fields in their existing order (gateway node ID, gateway public key, invitation token, gateway and enrollment addresses as `s8`). Kind 2 appends `gateway:s8 | file_bytes:u32 | H("r9 enrollment file v2\0" || exact_file)[32]`. Compare all anchor fields and the domain with the file. Check length and digest before import, including on retry. Preserve the existing out-of-band comparison step. Verify and install from the same bytes. A mismatch or cancellation must leave the existing identity intact.

The current QR encoder allows **666 URI bytes**. The 14-byte prefix leaves 652 base64url characters, or 489 raw bytes. Enforce the combined limit even if individual strings fit. Two minimal direct credentials plus the header already need **704 binary bytes** before base64. The current vault accepts 64 KiB of plaintext key lines. Store the public authenticated credential as a bounded binary companion to its vault entry with its digest inside the protected entry; publish the companion before switching the reference. Verify it at unlock. Do not hex-expand a maximum credential into those lines.

## 7. Policy and session boundaries

- `R9RBAC02`: retain the signed policy section order. Use a 192-byte header: the first 48 bytes follow the existing header with new magic/version 2, then six `u32` values (provider, claim, scope, rule, principal counts and arena bytes), `72..88` signer issuer ID, `88..96` zero, `96..128` body hash, `128..192` Ed25519 signature over `"r9 rbac hdr sig v2\0" || bytes[0..128]`. `SetRef` is two `u32` fields (byte offset and length in the signed arena) resolving to exactly one canonical frame. A zero-length reference is invalid. Keep role permissions separate from group membership.
- Provider records keep their 48-byte layout with `SetRef` replacing the mask at `20..28`. A group-to-role claim uses `slot:u16 | role:u16 | zero[4] | gid:u64 | required:SetRef` (24 bytes). Scope and rule sizes remain 24 and 8; replace the mask-only scope mode with set membership. A principal record is `slot:u16 | flags:u16 | uid:u64 | mapped_uid:u64 | projected:SetRef | roles_byte_offset:u32 | role_count:u32 | override_count:u32` (40 bytes). Preserve sorted uniqueness by `(slot,uid)` and explicit mapping; no lossy packed sort key. Enforce bounds on every arena slice and its decoded cost, including repeated references. Store group names as signed directory labels for numeric GIDs. Resolve `import` to a GID, not a shift count or a CLI mask.
- Local example: `vectors.test:9007199254740993` has the bundled `groups` fixture. If `import` resolves to `4294967297`, intersect grants with local policy and check that exact GID. Carry the complete certificate reference through the login, grant, FID and revocation path. `client_id` can stay transport-local only where it is never substituted for the principal.
- Federated example: the same UID in another authority domain resolves via its Roads provider slot, explicit directory mapping and provider ceiling. Map foreign groups to local GIDs by policy; numerical coincidence grants nothing. Use the origin domain for UID and certificate revocation, and the serving domain for effective permissions. Never look up the first matching bare UID across providers.
- Identified `R9PSNAP1` v3 retains v2 counts, sets `44..48` to a `u32` identity-block length and keeps `48..64` zero. Append `R9LOGIN3[8] | total:u32 | credential_bytes:u32 | origin[16] | issuer[16] | serial:u64 | uid:u64 | sid[16] | effective_digest[32] | policy_domain[16]` (128 bytes), then the complete credential and effective set. Recheck the tuple against the credential and the SID against the authenticated live handoff. Recompute destination policy; refuse a mismatch, no principal, `none`, closed SID or an absent/consumed one-use destination grant. Never transfer the display reservation. Preserve all five K-L2 decisions. Keep v1/v2 only for local diagnostics.

## 8. Budgets and evidence

Current constraints requiring coordinated changes:

| Existing path | Limit or assumption | Consequence for IS-4 |
|---|---|---|
| `factotum/src/rpc.rs`, `meshsession/src/factotum.rs`, `factotum/src/login.rs` under `sys/src/libstd_r9/examples/` | Requests below 4096 bytes; one 4096-byte read | Segment both directions, including local login. |
| `meshsession/src/raw.rs`, `meshsession/src/ninep.rs`, `port/src/devmnt.rs` | Chained length `u16`; single auth write at offset 0; default mount `msize=8192` | Widen raw framing; stream across auth operations without assuming a larger `msize`. |
| `factotum/src/vault.rs`, `domctl/src/qr_iso18004.rs`, `tools/r9term/crates/r9term-proto/src/qr_enroll.rs` | 65,536 plaintext bytes, 666 QR bytes, fixed 500/532-byte enrollment plus optional 32 bytes | Separate public companion, verified offline file and bounded binary enrollment. |
| `crypto/src/cert.rs`, `port/src/migration_wire.rs` | 256-byte signing buffer; 1,048,552-byte snapshot | The labelled 192-byte certificate and 112-byte CRL signing inputs fit. Count the v3 block inside the existing snapshot cap. |

Use the [R9IDSET1 limits](../../ds/IDSET64.md#4-bounded-decoding) per membership set and cumulatively for a complete CRL. Proposed additional ceilings: 4096 nonempty issuer entries per CRL, two credentials per enrollment, one intermediate per credential. Enforce the following derived byte limits **before** reading variable bodies. All numbers are bytes, not KiB.

| Object | Calculation | Maximum |
|---|---|---:|
| Direct credential | `16 + 256 + 65536` | 65,808 |
| Delegated credential | `16 + 2 × (256 + 65536)` | 131,600 |
| Msg1 / Msg2 | `144 + 131600` / `64 + 144 + 65536` | 131,744 / 65,744 |
| Factotum server result | `80 + 144 + 65536 + 131600` | 197,360 |
| Enrollment with wrapped field | `96 + 2 × 131600 + 32` | 263,328 |
| Complete CRL | `176 + 4096 × 16 + 16777216` | 16,842,928 |
| Snapshot identity block | `128 + 131600 + 65536` | 197,264 |

At 4000 bytes per RPC payload, maximum messages and server result take 33, 17 and 50 fragments respectively. At the current snapshot cap of 1,048,552, a maximum identity block leaves **851,288** bytes for the header and process data. Refuse oversize before transfer. Do not shrink the membership set to fit. Check message and aggregate limits separately. A valid per-set input need not fit every enclosing transport.

### Memory is a separate limit

On arm64 Darwin, `cargo build -p ds --example idset64_profile`, then `/usr/bin/time -l target/debug/examples/idset64_profile SHAPE` in separate processes gave the following baseline. This uses today's `ClientSet` and `RoaringBitmap` with a 32-byte bucket in a `Vec`, not a measurement of the future decoder. RSS includes runtime and allocator overhead. Wire lengths are computed from the canonical rules.

| Shape | IDs | Frame bytes | Peak RSS (bytes) |
|---|---:|---:|---:|
| empty | 0 | 32 | 2,080,768 |
| sparse: 262,144 singleton buckets | 262,144 | 4,718,624 | 10,485,760 |
| scattered: six IDs over two containers per bucket | 1,572,864 | 9,437,216 | 69,877,760 |
| runs: one entire low-32 universe | 4,294,967,296 | 786,472 | 8,339,456 |
| bitmap: 2036 alternating-bit containers | 66,715,648 | 16,711,520 | 19,185,664 |

Initial admission charge per set: `frame_bytes + 64 × buckets + 128 × containers`, checked before allocating. This gives 704 KiB per membership and 96 MiB across CRL sets at their four independent maxima. Charge issuer directory and wrapper buffers separately. This is a deterministic work estimate, **not** an allocator guarantee. Track actual reserved capacity with fallible allocation as a second bound. Budget for old and candidate CRLs concurrently; serialize refreshes, avoid a third copy and reject an over-budget candidate without weakening freshness rules. Confirm limits on the real decoder and the smallest supported target before enabling writers. No large variable buffers on kernel stacks.

### IS-DS decoder measurement

The same shapes encoded as canonical frames were each loaded in a separate arm64 Darwin process with `/usr/bin/time -l target/debug/examples/idset64_profile decode FILE`. These are single dev-profile observations, not timing thresholds. Times cover `IdSet64::decode_charged` alone; RSS includes both input and output. The scattered case remains the largest resident set despite a smaller frame than the bitmap case.

| Shape | Decode | Peak RSS (bytes) |
|---|---:|---:|
| Empty | 0.00025 ms | 2,097,152 |
| Sparse | 10.37 ms | 17,416,192 |
| Scattered | 15.61 ms | 51,691,520 |
| Runs | 1.33 ms | 6,635,520 |
| Bitmap | 4.80 ms | 35,799,040 |

### Cutover checks

The [signed reference vectors](../../crypto/tests/identity_envelopes.rs) pin one direct credential with UID `2^53+1`, serial `2^32+42` and the mixed group frame, plus a CRL containing equal maximum serials under two issuers. They test the draft bytes with the existing Ed25519 backend, not production interoperation. IS-1 through IS-4 must also exercise one-sided revocation of equal serials, rotation and restart, delegated ceiling violations, missing and altered bundles, aggregate budget boundaries, partial transfers, stale CRLs, mismatched offline file/QR, exact ID round trips and obsolete-format refusal. Regenerate the desktop and CPU fixtures, r9term/Android bindings and enrollment tools together. No deployed-format reader is required.
