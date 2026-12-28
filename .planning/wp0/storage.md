# WP0 Agent D — canonical storage, enrollment, publication, and migration-identity contract

Status: frozen contract for WP0. No production code is changed by this document.
Scope: vault (`R9VAULT`), protected profile payload (`mesh_id`), credential companions,
publication streams, witness receipts, issuer ledger, durable claims, expiry routes/batches,
enrollment bundle/QR/URI, offline file + verification QR, PoP, directory/CRL/login envelopes,
and identity-bearing migration snapshot selection. Also records the client persistence
contract and the guided-provisioning reconciliation disposition.

## 0. Global byte rules

- All integers are unsigned little-endian. Ranges are byte offsets, end exclusive.
- Every magic is literal ASCII fixed width. Extra width is filled with `0x00` bytes, never
  spaces or newlines. A canonical identifier contains no version digits or `v2`/`v3`.
- Readers require exact total lengths, zero reserved bytes, known tags, and no trailing
  bytes. All sums/products are checked before allocation.
- Old legacy and interim identifiers are rejected. There is no dual decoder, auto-detect,
  conversion, reset-on-missing, legacy retry, or anonymous fallback. Deployed pre-beta state
  must be re-provisioned from empty state.
- All hash/signature/MAC labels are exact byte strings including the trailing NUL where
  shown. Labels stay purpose-separated; do not collapse them into one label.
- Unversioned labels whose semantics are unchanged stay unchanged:
  `r9 mesh groups\0`, `r9 mesh node id`, `r9 mesh authdom`, `r9 mesh auth key`,
  `r9 noise aead`, `9P2000.aead/factotum`, `r9 invite id`, `r9 enroll psk`, `r9 qr sas`,
  `r9 meshsetup join sign\0`.
- Central ownership (one definition each; consumers import, never redeclare):
  - `crypto::identity::wire`: `R9MC`, `R9CRED\0\0`, `R9IDSET\0`, `R9CRL\0\0\0`, `R9US`,
    `R9LOGIN\0`, `R9GRANT\0` and identity labels/limits.
  - `r9_identity_store::format`: `R9PAIR\0\0`, `R9LIST\0\0`, `R9WIT\0\0\0`, `R9ACK\0\0\0`,
    stream header/trailer lengths, publication labels.
  - `r9_issuer`: `R9ISSU\0\0` and ledger limits.
  - `r9term_proto::enrollment`: `R9ENROL\0`, `R9QR\0`, URI prefix, file label, QR limits.
  - `enrollsrv`: `R9POP\0\0\0`, `R9CLAIM\0`, `R9EXPR\0\0` and their labels.
  - `domctl::issue`: issuance-approval label; `factotum::vault`: vault magic/labels and
    `mesh_id` payload grammar; `port::migration_wire`: `R9PSNAP\0`.

## 1. Naming and version-field disposition

| Concept | Old identifier/label | Canonical identifier/label | Version field rule |
|---|---|---|---|
| Vault envelope | `R9VAULT\n`, version byte 1 | `R9VAULT\0` | remove version byte; header shrinks 54→53 |
| Vault HKDF labels | `r9-vault-v1`, `r9-vault-v1:encryption`, `r9-vault-v1:authentication` | `r9 vault\0`, `r9 vault encryption\0`, `r9 vault authentication\0` | none |
| Protected payload | `proto=mesh_id_v2` | `proto=mesh_id` | none; no `_v2` payload parser |
| Credential | `R9CRED02` | `R9CRED\0\0` | none (count/reserved stay) |
| Group set | `R9IDSET1` | `R9IDSET\0` | none (WP1 owns body) |
| Certificate | `R9MC` byte 4 = 2, label `r9 mesh cert v2\0` | `R9MC` byte 4 = `0x00`, label `r9 mesh cert\0` | byte 4 reserved zero, reject nonzero |
| CRL | `R9CRL002`, label `r9 mesh crl v2\0` | `R9CRL\0\0\0`, `r9 mesh crl\0` | no version byte; reserved bytes must be zero |
| User directory | `R9US` byte 4 = 2, label `r9 mesh users sig v2\0` | `R9US` byte 4 = `0x00`, label `r9 mesh users sig\0` | byte 4 reserved zero, reject nonzero |
| Login | `R9LOGIN3` | `R9LOGIN\0` | none |
| Capability grant | `R9GRANT2` | `R9GRANT\0` | none (WP3/WP4 own body) |
| Pair stream | `R9PAIR01` | `R9PAIR\0\0` | none |
| CRL list stream | `R9LIST01` | `R9LIST\0\0` | none |
| Witness stream | `R9WIT001` | `R9WIT\0\0\0` | none |
| Witness receipt | `R9ACK002`, `r9 publication witness v2\0` | `R9ACK\0\0\0`, `r9 publication witness\0` | none |
| Pin history label | `r9 publication pins v1\0` | `r9 publication pins\0` | none |
| Issuer ledger | `R9ISSU01` | `R9ISSU\0\0` | byte 51 reserved zero (existing) |
| Claim state | `R9CLAIM2`, `r9 enrollment state v2\0` | `R9CLAIM\0`, `r9 enrollment state\0` | none |
| Expiry route/batch | `R9EXPR02`, `r9 expiry slot v2\0` | `R9EXPR\0\0`, `r9 expiry slot\0` | none |
| Enrollment bundle | `R9ENROL2` | `R9ENROL\0` | none (flags is not a version) |
| Enrollment QR | `R9QR2`, `r9 enrollment file v2\0` | `R9QR\0`, `r9 enrollment file\0` | none |
| Enrollment URI | `r9enroll://v1/`, `r9enroll://v2/` | `r9enroll://` | version path segment removed |
| PoP | `R9POP002`, `r9 pop confirm v2\0` | `R9POP\0\0\0`, `r9 pop confirm\0` | none |
| Issuance approval | `r9 host issuance approval v2\0` | `r9 host issuance approval\0` | none |
| Snapshot envelope | `R9PSNAP1`, version u16 1/2/3 | `R9PSNAP\0`, version bytes `0x0000` | replace u16 version with reserved zero[2]; reject nonzero |
| Desktop profile | `version=1`, legacy `client_cert`/`edge_cert` | no version line; canonical fields + binary companions | remove version field |

## 2. Vault envelope

`R9VAULT\0` sealed vault layout (53-byte header, ciphertext, 32-byte tag):

| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | magic `R9VAULT\0` |
| 8 | 1 | KDF id; must be `1` (Argon2id v0x13 is an algorithm name, not a format version) |
| 9..13 | 4 | `m_kib` u32 LE |
| 13..17 | 4 | `t` u32 LE |
| 17..21 | 4 | `p` u32 LE |
| 21..37 | 16 | salt |
| 37..49 | 12 | ChaCha20 nonce |
| 49..53 | 4 | ciphertext length `ct_len` u32 LE |
| 53..53+ct_len | | ChaCha20 ciphertext |
| end..end+32 | 32 | keyed-BLAKE3 tag over bytes `0..end` |

`HEADER_LEN = 53`, `TAG_LEN = 32`, `MAX_PLAINTEXT = 65,536`; total length must equal
`53 + ct_len + 32`, `ct_len <= 65,536`. KDF: Argon2id v0x13 with `Params::new(m_kib, t, p, 32)`;
open limits `m_kib <= 262144`, `t <= 16`, `p <= 8`; new vaults use `{19456, 2, 1}`.
HKDF-SHA256: extract with info label `r9 vault\0`; expand `r9 vault encryption\0` (32-byte
ChaCha20 key) and `r9 vault authentication\0` (32-byte keyed-BLAKE3 key). Tag covers all
preceding bytes (encrypt-then-MAC); verify tag before decrypt. Reject short vault, wrong
magic, KDF id != 1, bounds, length mismatch, tag mismatch.

## 3. Protected profile payload and credential companion

Protected vault plaintext for the canonical one-user profile is exactly one LF-terminated
line (no other lines, no extra spaces, fixed field order):

```text
key proto=mesh_id dom=<domain> uid=<uid decimal> issuer=<32 lowercase hex> serial=<serial decimal> cred=<64 lowercase hex> !priv=<64 lowercase hex>\n
```

- `dom` is the local domain name; `uid`/`serial` are canonical unsigned decimal (1–20 digits,
  no sign/leading zero); `issuer` is 32 lowercase hex in byte order; `cred` is the 64
  lowercase hex BLAKE3-256 digest of the exact companion file bytes; `!priv` is the 64
  lowercase hex 32-byte X25519 static secret.
- `creds` digest must equal BLAKE3 of the companion file named by that digest in the vault's
  parent directory. Companion basename = 64 lowercase hex of `BLAKE3(exact R9CRED\0\0 bytes)`.
  Companion bytes are exactly one canonical credential envelope:
  `magic[8]="R9CRED\0\0" | total:u32 | count:u8 (1 or 2) | zero[3] | count × (R9MC[256] || R9IDSET\0 frame)`.
  Read each set length from its own set header. Direct max 65,808; delegated max 131,600;
  reserved bytes trailing `count`/`total` must be zero; no trailing bytes.
- Unlock derives the X25519 public key from `!priv`, reads the companion by exact digest,
  parses the canonical credential, verifies its chain under the pinned root and fresh CRL
  at the current epoch, and requires `principal == User(domain, uid)` and leaf reference
  `(domain, issuer, serial) == (domain, issuer, serial)` from the line. Any mismatch refuses
  unlock; the resident identity is replaced only after full success.
- Publish order (provision): write companion to a temporary regular file mode `0400`, sync,
  hard-link to the digest name (never replace an existing digest slot; if present verify
  exact bytes/digest), re-verify the slot, seal the vault to a temp file mode `0600`, check
  cancellation/held-directory identity, then rename the vault last and sync the directory.
  Failure/cancellation leaves the existing vault and identity intact.

## 4. Identity envelopes referenced by storage

### 4.1 Credential (`R9CRED\0\0`)
Header 16 bytes: `0..8` magic `R9CRED\0\0`, `8..12` total u32 LE, `12` count u8 (1 or 2),
`13..16` reserved zero. Then count pairs of canonical `R9MC` certificate (256 bytes) and
canonical `R9IDSET\0` frame. Count 1 = root-signed leaf; count 2 = leaf followed by exactly
its signing authority. Certificate fields/layout otherwise follow WP1; magic stays `R9MC`,
byte 4 is reserved zero (reject `2`), signed prefix 192 bytes, label `r9 mesh cert\0`,
256 bytes total. Empty set is a present 32-byte `R9IDSET\0` frame.

### 4.2 User directory signature (`R9US`, 160-byte header)
| Offset | Size | Field |
|---|---:|---|
| 0..4 | 4 | magic `R9US` |
| 4..6 | 2 | reserved zero (byte 4 was version 2; reject nonzero) |
| 6..8 | 2 | root KID u16 LE |
| 8..16 | 8 | directory sequence u64 LE, nonzero |
| 16..32 | 16 | domain hash |
| 32..48 | 16 | root issuer ID |
| 48..52 | 4 | users body byte length u32 LE |
| 52..64 | 12 | reserved zero |
| 64..96 | 32 | BLAKE3(users body) |
| 96..160 | 64 | Ed25519 signature over `r9 mesh users sig\0` || bytes `0..96` |

Body max 1,048,576; max rows 65,536; max line 4,096.

### 4.3 CRL (`R9CRL\0\0\0`, 176-byte header, 112-byte signed prefix)
| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | magic `R9CRL\0\0\0` |
| 8..12 | 4 | total bytes u32 LE |
| 12..14 | 2 | signing KID u16 LE |
| 14..16 | 2 | reserved zero |
| 16..32 | 16 | domain hash |
| 32..48 | 16 | signing issuer ID |
| 48..56 | 8 | domain CRL sequence u64 LE, nonzero |
| 56..58 | 2 | minimum valid-from epoch u16 LE |
| 58..60 | 2 | current epoch u16 LE, nonzero |
| 60..64 | 4 | issuer entry count u32 LE (≤4096) |
| 64..68 | 4 | UID frame bytes u32 LE |
| 68..80 | 12 | reserved zero |
| 80..112 | 32 | BLAKE3(body) |
| 112..176 | 64 | Ed25519 signature over `r9 mesh crl\0` || bytes `0..112` |

Body: one canonical UID `R9IDSET\0` frame, then `count` entries
`issuer_id[16] || revoked_serial_frame` with strictly increasing issuer IDs, no empty serial
sets, no issuer/serial zero. `MAX_CRL_LEN = 176 + 16×4096 + 16,777,216 = 16,842,928`.
`MAX_CRL_ISSUERS = 4096`, `MAX_REVOCATIONS_PER_UPDATE = 4096`.

### 4.4 Login (`R9LOGIN\0`, 128-byte header)
| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | magic `R9LOGIN\0` |
| 8..12 | 4 | total bytes u32 LE (equals input length) |
| 12..16 | 4 | credential bytes u32 LE |
| 16..32 | 16 | leaf origin domain |
| 32..48 | 16 | issuer ID |
| 48..56 | 8 | serial u64 LE |
| 56..64 | 8 | UID u64 LE |
| 64..80 | 16 | SID (nonzero) |
| 80..112 | 32 | effective digest = BLAKE3(`r9 mesh groups\0` || policy_domain[16] || effective set frame) |
| 112..128 | 16 | policy domain |
| 128..128+cred_n | | exact canonical `R9CRED\0\0` credential |
| rest | | exact canonical effective `R9IDSET\0` frame |

Max `128 + 131,600 + 65,536 = 197,264`. Refuse mismatched tuple, zero SID/domain,
`effective_digest` mismatch, or trailing bytes. Same envelope is used as the migration
identity block.

## 5. Publication streams, floors, and witness

Stream files share a 48-byte header and 32-byte trailer:

| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | stream magic: pair `R9PAIR\0\0`, CRL `R9LIST\0\0`, witness `R9WIT\0\0\0` |
| 8..40 | 32 | previous committed digest (zero on first create) |
| 40..48 | 8 | trusted `published_unix` u64 LE (0 for pair and witness) |
| 48..48+n | n | body |
| end..end+32 | 32 | `BLAKE3(header[0..48] || body)` unlabelled |

- Names in a separate store directory: `pair`, `crl`, `receipt`; floors `pair.floor`,
  `crl.floor`, `receipt.floor` (exactly 32 bytes = last committed digest). Directory mode
  must be `0700`; lock, `.new` staging, rename, directory sync, fencing, rollback checks
  unchanged. Old magic fails preflight.
- Pair body = `R9US` header 160 || users body || canonical RBAC image. `published_unix = 0`.
  Max body = `160 + 1,048,576 + limits.image_bytes`.
- CRL body = exact canonical `R9CRL\0\0\0` bytes; `published_unix` is the trusted source
  publication time. Max `16,842,928`.
- Witness body = receipt below, exactly 407 bytes; `published_unix = 0`.

### 5.1 Witness receipt (`R9ACK\0\0\0`, 407 bytes)

`PIN = domain[16] || issuer_id[16] || kid:u16 || ed25519_pub[32]` (66 bytes).
`PairFloor = signer:66 || directory_sequence:u64 || policy_sequence:u64 ||
signature_digest[32] || users_digest[32] || policy_digest[32] || issued_epoch:u16 ||
min_valid_epoch:u16` (182 bytes).

| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | magic `R9ACK\0\0\0` |
| 8..10 | 2 | pin count u16 LE (nonzero) |
| 10..42 | 32 | pin-history digest |
| 42 | 1 | pair present flag `0` or `1` |
| 43..225 | 182 | `PairFloor` when flag 1, else 182 zero bytes |
| 225..291 | 66 | CRL signer `PIN` |
| 291..299 | 8 | CRL sequence u64 LE |
| 299..301 | 2 | CRL minimum valid-from epoch u16 LE |
| 301..303 | 2 | CRL current epoch u16 LE |
| 303..335 | 32 | CRL digest |
| 335..343 | 8 | CRL published_unix u64 LE |
| 343..407 | 64 | Ed25519 signature over `r9 publication witness\0` || BLAKE3(bytes[0..343]) |

Pin-history digest = `BLAKE3("r9 publication pins\0" || first.domain[16] ||
first.issuer_id[16] || for each pin: kid:u16 || ed25519_pub[32])`; same domain, issuer ID,
and unique nonzero KIDs across pins. Verify strict Ed25519; reject wrong length/magic/label,
nonzero reserved layout, flag 0 with nonzero pair block, count 0, witness key equal to CRL or
pair signer key, or pin domain mismatch.

## 6. Issuer ledger (`R9ISSU\0\0`)

| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | magic `R9ISSU\0\0` |
| 8..24 | 16 | domain |
| 24..40 | 16 | issuer ID (nonzero) |
| 40..48 | 8 | `last_reserved` serial u64 LE |
| 48..50 | 2 | binding count u16 LE (1..=65,535) |
| 50 | 1 | retired flag `0`/`1` |
| 51 | 1 | reserved zero |
| 52..52+34n | 34n | bindings: `kid:u16 LE || ed25519_pub[32]`, unique nonzero KIDs/keys |
| end..end+32 | 32 | raw BLAKE3(bytes[0..end]) |

Directory name = lowercase hex(domain) + `-` + lowercase hex(issuer_id). Two durable copies
`ledger` and `floor`; both equal or `ledger` is the single allowed successor transition of
`floor` (same bindings with increased `last_reserved` or retirement, or one appended binding
at same watermark). Missing ledger is never reconstructed/reset to zero; corrupt, rollback,
wrong issuer, nonzero reserved byte, or exhausted serial/KID refuses issuance. Max 2,228,274
bytes (`52 + 34×65,535 + 32`). Reserve/persist watermark before returning serials; sync file
and directory.

## 7. Durable claim state (`R9CLAIM\0`)

Layout: 8-byte magic `R9CLAIM\0`, zero or more member records, then 32-byte keyed-BLAKE3
MAC over all preceding bytes. Each record:

| Relative offset | Size | Field |
|---|---:|---|
| 0 | 1 | state tag: `1` pending (`deadline != 0`), `2` active (`deadline = 0`), `3` awaiting revocation (`deadline = 0`) |
| 1..9 | 8 | deadline u64 LE |
| 9..13 | 4 | credential length u32 LE |
| 13..13+len | len | exact canonical `R9CRED\0\0` credential |

Records are ordered by strictly increasing full certificate reference (domain, issuer_id,
serial) of each leaf; duplicates/out-of-order refuse restore. Max file = 64 MiB. MAC key:
`keyed_BLAKE3(notify, "r9 enrollment state\0" || ticket_namespace[16] || domain[16] ||
issuer_id[16] || root_kid:u16 LE || root_ed25519_pub[32] || BLAKE3(exact gateway credential bytes))`.
`notify` is 32 nonzero bytes. TicketBook `domain` marker is 32 bytes: domain[16] ||
random namespace[16]; consumed ticket markers are `create_new` by hex ticket id, durable
before returning. Durable commit writes `state.new`, fsyncs, renames `state`, fsyncs dir;
previous file digest fences rollback. Missing/wrong-magic/old-`R9CLAIM2`/bad-MAC state is
`InvalidStore`; never reset to empty.

## 8. Expiry route and batch (`R9EXPR\0\0`)

Route file `route` is exactly 64 bytes mode `0400`: `key[32] || keyed_BLAKE3(key, slot_label)[32]`.
`slot_label(digest, role) = "r9 expiry slot\0" || gateway_credential_digest[32] || role:u8`,
where `role = 1` gateway / `2` authority and `gateway_credential_digest = BLAKE3(exact gateway
credential bytes)`. Commitment = `keyed_BLAKE3(key, gateway_label || authority_label)` (32
bytes), distributed independently of the slots.

Batch frame:

| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | magic `R9EXPR\0\0` |
| 8..40 | 32 | gateway credential digest |
| 40..72 | 32 | expected CRL digest |
| 72..80 | 8 | expected `published_unix` u64 LE |
| 80..84 | 4 | entry count u32 LE (1..=4096) |
| 84..84+24n | 24n | entries `issuer_id[16] || serial:u64 LE`, strictly increasing in expected signer domain |
| end..end+32 | 32 | keyed-BLAKE3 tag over all preceding bytes with route key |

Header 84; min frame 140; `MAX_BATCH_BYTES = 84 + 4096×24 + 32 = 98,420`. Reject old
`R9EXPR02`, old slot label, tag failure, wrong digest/timestamp/count, non-increasing refs,
unauthorized reference, or wrong role.

## 9. Enrollment bundle (`R9ENROL\0`), QR (`R9QR\0`), URI, offline file

### 9.1 Bundle header (96 bytes)

| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | magic `R9ENROL\0` |
| 8..12 | 4 | total bytes u32 LE |
| 12..14 | 2 | flags u16 LE (only `0` or bit 0 `1` = wrapped PSK present) |
| 14..16 | 2 | root KID u16 LE (nonzero) |
| 16..18 | 2 | epoch u16 LE (nonzero) |
| 18..20 | 2 | proof TTL seconds u16 LE |
| 20..24 | 4 | user credential length u32 LE |
| 24..28 | 4 | gateway credential length u32 LE |
| 28..32 | 4 | reserved zero |
| 32..48 | 16 | domain |
| 48..64 | 16 | root issuer ID (nonzero) |
| 64..96 | 32 | root Ed25519 verification key (nonzero) |
| 96.. | | user `R9CRED\0\0`, gateway `R9CRED\0\0`, then optional 32-byte wrapped PSK iff flag bit 0 |

`total = 96 + user_len + gateway_len + (32 if flag 1 else 0)`, exact match; no trailing bytes.
Credential lengths in `304..=65,808` (direct) or `592..=131,600` (delegated), parsed from each
credential's own header and count. Min bundle 704; max 263,328
(`96 + 2×131,600 + 32`). User leaf subject must be `User`; gateway leaf subject `Node`; both
chains' signer tuple (domain, issuer_id, KID) must equal the header root pin. Wrapped field is
ciphertext only (`wrap_psk`: XOR with keyed_BLAKE3(one_time_token, `r9 enroll psk` ||
static_x25519_pub)); never place plaintext secret in the public bundle; trust the enrollment
anchor, not a root supplied only by the file.

### 9.2 QR binary (`R9QR\0`)

| Offset | Size | Field |
|---|---:|---|
| 0..5 | 5 | magic `R9QR\0` |
| 5 | 1 | kind `1` online ticket, `2` offline file |
| 6..8 | 2 | root KID u16 LE |
| 8..24 | 16 | root issuer ID |
| 24..56 | 32 | root Ed25519 public key (nonzero) |
| 56.. | 1+len | domain `s8` (nonzero length ≤255, UTF-8; must hash to root domain) |

Kind 1 body: `gateway_node_id[16] || gateway_x25519_pub[32] || one_time_token[32] ||
gateway:s8 || enroll_endpoint:s8`. `gateway_node_id` must equal `node_id_from_pubkey` of the
gateway public key; all keys/tokens nonzero; strings nonempty ≤255.
Kind 2 body: `gateway:s8 || file_bytes:u32 LE || digest[32]`, where digest =
`BLAKE3("r9 enrollment file\0" || exact_file_bytes)`. `file_bytes` in `704..=263,328`.

URI: prefix `r9enroll://` (11 bytes) + unpadded base64url of the exact QR bytes (alphabet
`A-Za-z0-9-_`, no `=`). `MAX_URI_LEN = 666` bytes including prefix; `MAX_QR_LEN = 491` raw
bytes (655 base64url characters). Parser rejects wrong prefix, old `r9enroll://v1/` and
`r9enroll://v2/` (the `/` is also invalid base64url), padding/non-alphabet chars, noncanonical
trailing bits, and trailing QR bytes. SAS: keyed BLAKE3 with 32-byte key = first 9 bytes
`r9 qr sas` + 23 zero bytes over exact QR bytes; `u32::from_le_bytes(digest[0..4]) % 1_000_000`
formatted `{:06}`; compare out-of-band.

### 9.3 Offline file + verification QR

Offline transfer = one complete exact `R9ENROL\0` file plus a separate trusted `R9QR\0`
kind-2 QR. Read the file once; before import check declared `file_bytes` equals actual length
and `BLAKE3("r9 enrollment file\0" || bytes)` equals QR digest; reject on retry too. Check
QR anchor/domain equals trusted deployment pin and file header root; verify both credential
chains under pinned root + fresh CRL at current epoch; verify SAS; then stage/install from
the same bytes (`VerifiedEnrollment::as_bytes`/`credential_bytes`), never from a reopened
path. Cancellation or any mismatch leaves existing identity intact. No network fetch,
multi-frame QR, or truncation; the QR does not replace chain verification or contain vault
unlock material. Online flow remains a single kind-1 QR; the 80-byte claim request is
unchanged: `ticket_id[16] = BLAKE3("r9 invite id" || one_time_token)[0..16] ||
static_x25519_pub[32] || keyed_BLAKE3(one_time_token, static_x25519_pub)[32]`; server expects
exact 80 bytes.

## 10. Proof of possession (`R9POP\0\0\0`)

100 bytes:

| Offset | Size | Field |
|---|---:|---|
| 0..8 | 8 | magic `R9POP\0\0\0` |
| 8..24 | 16 | domain |
| 24..40 | 16 | issuer ID |
| 40..48 | 8 | serial u64 LE (nonzero) |
| 48..56 | 8 | UID u64 LE (named user) |
| 56..58 | 2 | epoch u16 LE (nonzero, inside leaf validity) |
| 58..64 | 6 | reserved zero |
| 64..80 | 16 | leaf node ID |
| 80..100 | 20 | first 20 bytes of keyed_BLAKE3(notify, `r9 pop confirm\0` || bytes[0..80]) |

`notify` is gateway 32-byte nonzero secret. Gateway emits confirmation only after
authenticating the peer static key and verifying its chain; verify exact length/magic/
reserved/label/tag and require proof reference/UID/node/epoch match the verified leaf and
current epoch. Reject old `R9POP002`, old `R9PP` record, and old no-NUL label.

## 11. Migration identity block and snapshot selection

### 11.1 Canonical identified snapshot envelope (`R9PSNAP\0`, 64-byte header)

General migration formats not listed here (`R9DIRTY1`, `R9GPUST1`, `R9VENUS1`, `R9VMSNP1`,
`R9TRCLM1`, `R9RRCLM1`, `R9PEXT01`, reclaim batches) are untouched. The snapshot header is
in scope solely to make identity selection unambiguous and unversioned.

| Offset | Size | Field |
|---|---:|---:|---|
| 0..8 | 8 | magic `R9PSNAP\0` |
| 8..10 | 2 | reserved zero (was wire version; reject nonzero) |
| 10..12 | 2 | arch u16 (`1` x86_64, `2` aarch64) |
| 12..16 | 4 | `proc_sec_flags` u32 LE |
| 16..20 | 4 | pid u32 LE (nonzero) |
| 20..22 | 2 | thread count u16 LE (1..=256) |
| 22..28 | 6 | reserved zero |
| 28..32 | 4 | ureg blob bytes u32 LE (multiple of 8) |
| 32..36 | 4 | ns blob bytes u32 LE (multiple of 8) |
| 36..40 | 4 | fd count u32 LE (≤4096) |
| 40..44 | 4 | namespace mount count u32 LE (≤8192) |
| 44..48 | 4 | identity-block byte length u32 LE (nonzero, 128..=197,264) |
| 48..64 | 16 | reserved zero |
| 64.. | | ureg blob || fd records || ns blob || identity block |

Stream length = `64 + ureg_blob_bytes + fd_count×SnapFdRecord::LEN + ns_blob_bytes +
identity_block_bytes`; must equal exact input length and ≤ `MAX_SNAP_BYTES = 1,048,552`.
Identity block is exactly one canonical `R9LOGIN\0` envelope (Section 4.4), so max block =
197,264 and max remaining header+process data = 851,288. Selection rule: canonical migration
capture (`devproc` `/proc/<pid>/snap`, `migd`, Factotum) MUST capture an identified snapshot
(nonzero identity block) and MUST reject anonymous capture; target MUST reject missing/zero
identity block, `none`, closed/revoked SID, absent/consumed one-use destination grant, and
any `R9PSNAP1` header (versions 1, 2, and interim 3 alike), including any nonzero byte 8..10.
Target rechecks login tuple against the verified credential, SID against the authenticated
live handoff, recomputes destination policy/effective groups, and never transfers the
display reservation. No legacy retry or anonymous restore.

## 12. Fresh-state provisioning contract

1. Authority: generate root key locally; register a fresh nonzero issuer ID exactly once
   (`Issuer::register`) creating ledger directory with canonical `R9ISSU\0\0` files; never
   call register as fallback from open. First checkpoint `last_reserved = 0`, one binding,
   not retired. Initial CRL has nonzero sequence/epoch and canonical magic; directory
   signature/sequence nonzero. Reserve serial before signing and persist watermark before
   release. Rotation appends KID binding at same watermark; retirement keeps history.
2. Publication store: create fresh directory mode `0700` only when absent; install initial
   canonical CRL with `previous = none` and trusted `published_unix`; create empty pair
   (`published_unix = 0`); publish witness in separate directory with independently pinned
   witness key; no implicit zero or conversion on missing/corrupt files.
3. Enrollment host: fresh TicketBook directory with `domain` marker (domain + random
   namespace); fresh Owner directory with durable `R9CLAIM\0` state; durable one-use ticket
   markers; expiry route provisioned once with fresh 32-byte key and commitment distributed
   out of band. Missing/corrupt/fenced state refuses service.
4. Client: generate fresh X25519 static secret from OS RNG locally; send only its public key;
   import canonical bundle via canonical QR/offline file; verify anchor, chains, CRL, epoch,
   SAS; write companion(s) first with digest verification, then seal vault/profile atomically;
   never rotate an existing key on reconnect/restart; failed/cancelled import changes nothing.
5. No secret in Nix, process arguments, logs, status files, invitation metadata, or public
   companions. Private key and vault passphrase handling stays local.
6. Any old vault, ledger, claim/expiry/owner state, bundle, QR/URI, profile, protected
   `mesh_id_v2` payload, or snapshot is rejection-tested; reopening never silently resets.

## 13. Client, desktop, and Android persistence

- Desktop profile directory stays `0700`; `client.key` is raw 32-byte X25519 secret mode
  `0600`, never rotated on reconnect. Remove `version=1` and legacy `client_cert`/`edge_cert`
  fields. `enrollment` text file (≤16 KiB) has exactly these unique lines, no unknown/duplicate
  fields:
  `domain=`, `user=`, `endpoint=`, `root_kid=`, `root_issuer=` (32 lowercase hex),
  `root_ed25519_pub=` (64 lowercase hex), `observed_epoch=`, `user_cred=` (64 lowercase hex
  digest), `gateway_cred=` (64 lowercase hex digest), `psk=` (64 lowercase hex),
  `server_pub=` (64 lowercase hex). Credential companions are binary files named by digest
  in the profile directory containing exact canonical `R9CRED\0\0` bytes; load verifies
  digest, `client.key` binding, and canonical chain/CRL before use. Writes are temp+fsync+
  rename; mismatch/cancel leaves existing profile intact. Loading an old profile with
  `version=` or legacy 152-byte certs fails with no migration.
- Android: SharedPreferences JSON canonical keys `domain`, `endpoint`, `user`, `root_kid`,
  `root_issuer`, `root_ed25519_pub`, `observed_epoch`, `user_cred_digest`,
  `gateway_cred_digest`, `sealed_key` (Keystore-sealed local private key, base64), `epoch`.
  Exact canonical credentials live in app-private files named by digest under the app's
  files directory, never hex-expanded into prefs. `EnrollmentCoordinator` uses canonical FFI
  preview/claim/verify; reject old prefs with `user_cert`/`edge_cert`/`ca_pub` layout and
  legacy `R9EB1`/`R9QR1` errors. Managed-profile restriction key `r9_profile_v2` becomes
  `r9_profile` (no alias); QrEnrollmentScreen text becomes `Scan an r9enroll:// invitation`.
  Clear only by explicit user action; reconnect uses persisted canonical profile without
  key rotation.
- All desktop/Android/FFI tests must cover fresh enrollment, persisted reconnect, restart,
  and altered/wrong invitation rejection, with no legacy codes imported.

## 14. Guided provisioning (`meshsetup`) reconciliation disposition

Disposition: port the active guided-provisioning work to this contract; do not delete or
overwrite it. The earlier requirement to keep legacy protocols unchanged is superseded.

Preserve:
- guided UX/commands (`meshsetup`, `show`, `invite`, `verify`, `activate`, `join`) and
  next-step instructions; wizard defaults (domain, endpoint, first user UID/group, existing
  state reuse);
- custody rules: keys/PSK generated locally and random, never in Nix/argv/logs/status/
  invitation metadata; only public credentials/SAS shown; server/client private keys never
  rotated implicitly; invite adds clients only;
- persistent layout and atomic writes (`0600` secrets, public material appropriately
  restricted), runtime projection to `/n/dom/<domain>/{revoked.roar,users,users.sig}` and
  Factotum ctl, idempotent reboot `activate` with no key regeneration.

Port:
- replace `R9QR1`/`R9EB1`/`MeshCert`/legacy `mesh_id` artifacts with canonical `R9ENROL\0`
  bundle + `R9QR\0` offline verification QR + canonical `R9CRED\0\0`/`R9IDSET\0`/`R9MC`
  identity + `R9VAULT\0` + `mesh_id` protected payload; `join` consumes canonical offline
  file+verification QR, not an inline pre-signed `R9QR1` bundle; `invite` emits canonical
  offline QR/file and canonical SAS;
- remove legacy pinned/profile-v2 selector branches from the guided path; use canonical
  Noise/protected profile and canonical login/enrollment serving; update tests/fixtures
  (`meshsetup/tests/cli.rs`, `provisioning.rs`, Nix image fixtures) to assert no
  `r9enroll://v1/`/`R9QR1` text remains and canonical activation works from empty state.

## 15. Required rejection and evidence tests

Rejection tests (negative constants may appear only locally in tests; production has none):
- Vault: old `R9VAULT\n` magic, old version byte, old `r9-vault-v1*` HKDF labels, truncated/
  oversized/bad-tag/bad-KDF vaults.
- Profile/companion: `proto=mesh_id_v2`, missing/wrong digest, old `R9CRED02` companion,
  legacy `client_cert`/`edge_cert`/`version=1` desktop profiles, legacy Android prefs JSON,
  `r9_profile_v2` managed key.
- Publication/witness: old `R9PAIR01`/`R9LIST01`/`R9WIT001`/`R9ACK002` magics, old
  `r9 publication witness v2\0`/`r9 publication pins v1\0` labels, wrong lengths/rollback.
- Issuer: old `R9ISSU01`, reserved nonzero, wrong issuer/rollback, missing ledger reset.
- Claim/expiry: old `R9CLAIM2`/`R9EXPR02`, old `r9 enrollment state v2\0`/
  `r9 expiry slot v2\0` labels, bad MAC/tag, unsorted refs, wrong digest/timestamp/role.
- Enrollment: old `R9ENROL2`, `R9QR2`, `r9enroll://v1/`, `r9enroll://v2/`, `R9EB1`, `R9PP`,
  `R9POP002`, old `r9 enrollment file v2\0`, old `r9 pop confirm v2\0`, old
  `r9 host issuance approval v2\0`, length/digest mismatches on offline retry, modified QR/
  bundle, oversized URI/QR.
- Directory/CRL/login: old `R9US` byte 4=2, old `r9 mesh users sig v2\0`, old
  `R9CRL002`/`R9CRED02`/`R9LOGIN3`, old CRL/cert labels, nonzero reserved fields.
- Migration: old `R9PSNAP1` v1/v2/v3, nonzero version bytes, zero identity block, anonymous
  capture/restore, missing/mismatched login tuple, revoked/closed SID, old `R9LOGIN3`.
- Fresh-state tests from empty directories for authority+ledger, publication+witness,
  enrollment bundle (online+offline), vault/profile (desktop+Android), guided `meshsetup`
  invite/join/activate, and identity-bearing snapshot capture/restore.

Recompute and test budgets: vault header 53 / max sealed 65,621; credential ranges
304–65,808 and 592–131,600; enrollment 704–263,328; QR raw ≤491 / URI ≤666; login/snapshot
block ≤197,264 / remaining snapshot ≤851,288; CRL ≤16,842,928; expiry batch ≤98,420; issuer
ledger ≤2,228,274; witness receipt 407. Use checked arithmetic before allocation and keep
no large variable buffers on kernel stacks.
