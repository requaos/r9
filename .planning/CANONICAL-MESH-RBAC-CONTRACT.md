# Canonical mesh, identity, discovery, and RBAC contract

Status: **frozen WP0 contract** (2026-12-28), derived from `.planning/CANONICAL-MESH-RBAC-PLAN.md`,
current source, and WP0 research batch outputs in `.planning/wp0/`.
Production cutover uses only these names and bytes. There are no compatibility aliases,
dual decoders, auto-detection, fallback paths, or conversion tools. Old legacy and interim
`v2`/`v3`-named encodings are rejected. Any deviation requires updating this contract and
all downstream impacts first.

> **2027-01-01 implementation status (06-22/06-24):** the ticketed certified `LIVE_SWAP` path described in the 2026-12-31 addendum is implemented in `sys/src/lib/r9-domstate`, `sys/src/libstd_r9/examples/domstate`, `port/src/reclaim_batch.rs`, `port/src/exportfs.rs`, `port/src/mesh/certified.rs`, `sys/src/libstd_r9/examples/migd/src/{domstate,engine}.rs`, and `factotum/src/proto/migration.rs` (`EXT_MIGRATION_TICKET`, bit 15, exact 385-byte `R9DSMIG\0`, old-source fencing, atomic used-FID move, unchanged lease generations with zero unrelated revokes, no raw capability tokens or secret service records). Host/model evidence is recorded in `06-22-SUMMARY.md` and `06-24-EVIDENCE.md`; the live certified migration venue is skipped/not claimed. All prior execution records and the historical blanket certified-export `LIVE_SWAP` rejection remain factual for their dated scope and are not rewritten.

**Conflict resolution record:** where research outputs disagreed, this contract is the sole
authority: `R9BEACON`/`r9 mesh beacon sig\0` with the 136-byte header and 984-byte maximum set
(not `R9MSH\0`/`r9 mesh beacon\0` or 1,032-byte set); unified RBAC is `.planning/wp0/rbac.md`
(`R9RBAC\0\0`, 208-byte header, 1 MiB image, no `R9QUOTA\0` extension), not the 192-byte header
in `names.md`/`sizes.md`; vault uses the 53-byte header with the version byte removed and
labels `r9 vault\0`/`r9 vault encryption\0`/`r9 vault authentication\0`, not a 54-byte reserved
byte or `r9-vault*` labels; snapshot version bytes are reserved zero in the 64-byte header.

## 1. Naming, magics, version fields, and domain labels

All magics are fixed-width ASCII with NUL padding; no magic contains a format version digit.
All integers are unsigned little-endian. Every current writable version field is either
removed or replaced by reserved-zero bytes required to be zero on decode. Offsets and lengths
not listed below are unchanged from the interim implementation named in the old column.

| Concept | Old Rust/API/CLI | Canonical Rust/API/CLI | Old wire/storage id | Canonical wire/storage id | Old domain label | Canonical domain label |
|---|---|---|---|---|---|---|
| Identity set | `IdSet64` / `R9IDSET1` | `IdSet64` | `R9IDSET1` | `R9IDSET\0` | `r9 mesh groups\0` | unchanged |
| Certificate | `Certificate` (v2) | `Certificate` | `R9MC` + byte 4 = 2 | `R9MC` + byte 4 = reserved 0 | `r9 mesh cert v2\0` | `r9 mesh cert\0` |
| Credential | `ParsedCredential` / `R9CRED02` | `ParsedCredential` | `R9CRED02` | `R9CRED\0\0` | — | — |
| Directory signature | `VerifiedDirectory` (`R9US v2`) | same | `R9US` + byte 4 = 2 | `R9US` + byte 4 = reserved 0 | `r9 mesh users sig v2\0` | `r9 mesh users sig\0` |
| CRL | `VerifiedCrl` / `R9CRL002` | same | `R9CRL002` | `R9CRL\0\0\0` | `r9 mesh crl v2\0` | `r9 mesh crl\0` |
| Capability grant | `v2::Grant` / `R9GRANT2` | canonical `Grant` in `crypto::noise_ik` | `R9GRANT2` | `R9GRANT\0` | `r9 mesh grant v2\0` | `r9 mesh grant\0` |
| Login / migration identity block | `R9LOGIN3` / `login-v3` | `Login` | `R9LOGIN3` | `R9LOGIN\0` | — | — |
| Raw transport | `r9mesh3\0` / `start2` | canonical raw transport | `r9mesh3\0` | `r9mesh\0\0` | — | — |
| Enrollment bundle | `R9ENROL2` / `r9-enroll-v2` | canonical enrollment | `R9ENROL2` | `R9ENROL\0` | — | — |
| Enrollment QR | `R9QR2` / `enrollment_v2` | `r9term_proto::enrollment` | `R9QR2` | `R9QR\0` | `r9 enrollment file v2\0` | `r9 enrollment file\0` |
| Enrollment URI | `r9enroll://v1/`, `r9enroll://v2/` | `r9enroll://` | prefix `r9enroll://v2/` | prefix `r9enroll://` | — | — |
| Proof of possession | `R9POP002` / `issue_v2` | canonical PoP | `R9POP002` | `R9POP\0\0\0` | `r9 pop confirm v2\0` | `r9 pop confirm\0` |
| Issuance approval | `r9 host issuance approval v2\0` | canonical issuance | — | — | old v2 label | `r9 host issuance approval\0` |
| Legacy enrollment | `R9QR1` / `r9enroll://v1/` / `R9EB1` / `R9PP` | deleted; rejection only | `R9QR1`, `R9EB1`, `R9PP` | none | `r9 pop confirm` | deleted |
| Beacon | `MeshBeaconV1` / `R9MSH1` / version 1 | `MeshBeacon` (no alias) | `R9MSH1` + version 1 | `R9BEACON` (8 bytes, no version) | `r9 mesh beacon sig` | `r9 mesh beacon sig\0` |
| Beacon key PoP | — | `MeshBeacon` enrollment PoP | — | — | — | `r9 mesh beacon key pop\0` |
| RBAC policy | `R9RBAC01`, both `R9RBAC02`; `decode_and_verify_v2`, `DecodedPolicyV2` | `R9RBAC\0\0`; only `encode_signed_policy`/`decode_and_verify`/`DecodedPolicy` | `R9RBAC01`/`R9RBAC02` | `R9RBAC\0\0` | `r9 rbac hdr sig`, `r9 rbac hdr sig v2\0`, `r9 rbac body v1` | `r9 rbac hdr sig\0`, `r9 rbac body\0` |
| RBAC directory block | `R9GROUP1` | directory block in signed arena | `R9GROUP1` | `R9GROUP\0` | — | — |
| RBAC quota extension | `R9QE0001` | removed; fixed sections | `R9QE0001` | none | — | — |
| RBAC scope path key | `r9 rbac scope v1` | canonical | — | — | old | `r9 rbac scope\0\0\0` |
| Vault envelope | `R9VAULT\n` + version 1 | canonical vault | `R9VAULT\n` | `R9VAULT\0` | `r9-vault-v1*` | `r9 vault\0`, `r9 vault encryption\0`, `r9 vault authentication\0` |
| Protected profile | `proto=mesh_id_v2` | `proto=mesh_id` | `mesh_id_v2` | `mesh_id` | — | — |
| Publication pair | `R9PAIR01` | canonical publication | `R9PAIR01` | `R9PAIR\0\0` | — | — |
| Publication CRL stream | `R9LIST01` | canonical | `R9LIST01` | `R9LIST\0\0` | — | — |
| Witness stream/receipt | `R9WIT001` / `R9ACK002` | canonical | both old | `R9WIT\0\0\0` / `R9ACK\0\0\0` | `r9 publication witness v2\0`, `r9 publication pins v1\0` | `r9 publication witness\0`, `r9 publication pins\0` |
| Issuer ledger | `R9ISSU01` | canonical | `R9ISSU01` | `R9ISSU\0\0` | — | — |
| Durable claim | `R9CLAIM2` | canonical | `R9CLAIM2` | `R9CLAIM\0` | `r9 enrollment state v2\0` | `r9 enrollment state\0` |
| Expiry route/batch | `R9EXPR02` | canonical | `R9EXPR02` | `R9EXPR\0\0` | `r9 expiry slot v2\0` | `r9 expiry slot\0` |
| Identity snapshot | `R9PSNAP1` v1/v2/v3 | canonical identified snapshot | `R9PSNAP1` + version | `R9PSNAP\0` + version bytes reserved 0 | — | — |
| CPU clone reply | `R9CPU1` | independent namespace, unchanged unless touched | `R9CPU1` | `R9CPU1` | — | — |
| Roads activation | `R9-ROADS-01` | independent namespace, unchanged unless touched | `R9-ROADS-01` | `R9-ROADS-01` | — | — |

Already-unversioned unchanged labels: `r9 mesh groups\0`, `r9 mesh node id`,
`r9 mesh authdom`, `r9 mesh auth key`, `r9 noise aead`, `9P2000.aead/factotum`,
`r9 invite id`, `r9 enroll psk`, `r9 qr sas`, `r9 meshsetup join sign\0`, `r9 scope tpht`.
Labels remain purpose-separated. Independent namespaces (beacon, identity, RBAC, CPU clone,
Roads activation, migration, telemetry) are not versions of one protocol.

Central owners (no crate redeclares these):
- `crypto::identity::wire` (or the identity modules re-exported from it): all identity magics,
  certificate/credential/directory/CRL/login/grant/PoP lengths and labels, group limits.
- `crypto::beacon`: beacon magic/versionless layout, lengths, set limits, sign/PoP labels.
- `ds::roaring::idset64::wire`: `R9IDSET\0`, set frame limits.
- `r9_rbac::wire` (with identity types imported): RBAC magic/header/records/labels/budgets.
- `r9_identity_store::format`: publication stream magics/label/lengths.
- `r9_issuer`: ledger magic/layout/limits.
- `r9term_proto::enrollment`: enrollment bundle/QR/URI/file label/limits.
- `enrollsrv`: claim/expiry/PoP magics/labels; `domctl::issue`: issuance approval label.
- `factotum::vault`: vault magic/labels and `mesh_id` payload grammar.
- `port::migration_wire`: canonical `R9PSNAP\0` snapshot envelope.

### Byte/layout rules (identity, WP1)

- `R9IDSET\0` (8 bytes) replaces `R9IDSET1` width-neutrally; frame layout/limits unchanged
  (`ds/IDSET64.md` updated). Every dependent exact commitment/digest/signature changes.
- `R9MC` certificate: 256 bytes, signed prefix 0..192 under `r9 mesh cert\0` + 192 bytes.
  Byte 4 reserved 0; role flags byte 5: `NODE=1`, `NODE|USER=3`, `AUTHORITY=4`.
  Offsets: 6..8 issuer KID; 8..10 subject KID (authority only); 10..12 valid-from;
  12..14 expires; 14..16 reserved 0; 16..32 domain; 32..48 issuer id; 48..56 serial u64
  (nonzero); 56..64 uid (user only, else 0); 64..80 node id; 80..112 static X25519;
  112..144 group commitment `BLAKE3("r9 mesh groups\0" || domain || exact set frame)`;
  for `NODE`/`NODE|USER`: 144..176 **beacon Ed25519 public key** (required nonzero valid
  Ed25519 key), 176..192 reserved zero; for `AUTHORITY`: 144..160 delegated subject issuer
  id, 160..192 subject Ed25519 public key; authority is parent only, never a beacon leaf.
- `R9CRED\0\0`: 16-byte header 0..8 magic, 8..12 total u32, 12 count 1|2, 13..16 zero;
  count pairs of `R9MC[256] || R9IDSET\0`. Direct max 65,808; delegated max 131,600.
- `R9CRL\0\0\0`: 176-byte header, 112-byte signed prefix under `r9 mesh crl\0`; offsets per
  storage contract §4.3; max `16,842,928`; aggregate set budgets; UID set + issuer-sorted
  serial sets.
- `R9US` directory: 160-byte header; byte 4 reserved 0; 5 reserved 0; signature label
  `r9 mesh users sig\0`; exact body digest.
- `R9LOGIN\0`: 128-byte header + canonical credential + exact effective set; max 197,264.
- `R9GRANT\0`: 144-byte prefix + exact effective set; max 65,680.
- `R9CRED`/`R9CRL`/`R9US`/`R9LOGIN` decoding rejects all old magics, nonzero former version
  bytes, old labels, nonzero reserved fields, and trailing bytes.

## 2. WP0 hard design problem 1 — beacon signing, custody, trust

**Binding.** The canonical leaf certificate adds an issuer-signed Ed25519 beacon signing
public key at bytes 144..176 (see above). There is no unsigned key in the beacon, no separate
unsigned binding record, and no X25519→Ed25519 derivation. The beacon carries only the complete
leaf `CertificateRef` `(domain, issuer_id, serial:u64)` and node ID; verifiers obtain the key
only from the verified leaf certificate. The parent reference (when present) is the authority
certificate in the bundled credential.

**Generation/custody.** Factotum generates independent `!priv` (X25519) and `!sign` (Ed25519)
seeds from its CSPRNG for canonical `key proto=mesh_id`; public `pub=`/`sign=`, private
`!priv?`/`!sign?` (ctl never shows values). Only persistent copy is the canonical protected
Factotum vault/profile `mesh_id` payload, with digest-bound companion credential verified at
unlock. Install `cert=` requires matching `pub`, `sign`, verified chain/root/fresh CRL/epoch,
and refuses mismatches leaving identity intact. Seeds never enter Nix, argv, logs, public
companions, enrollment files, or RPC replies; memory zeroized.

**Signing authorization.** `start proto=mesh_beacon_sign dom=<d>` writes canonical TBS
(≤1,120 bytes) within 4096-byte RPC; Factotum validates TBS and requires exactly one enabled
certified `mesh_id` for the domain whose leaf reference/node ID match TBS and whose `sign`
matches stored `!sign`. It live-verifies chain/root/fresh CRL/epoch before signing with
`r9 mesh beacon sig\0`. No `!priv` fallback, no signing oracle. Max TBS signing input exceeds
the old 256-byte stack buffer: use checked heap/streaming Ed25519 signing/verification.

**Enrollment PoP.** Label `r9 mesh beacon key pop\0`; signed 148-byte message:
`domain[16] || node_id[16] || static_x25519_pub[32] || beacon_ed25519_pub[32] ||
issuer_id[16] || issuer_kid:u16 || zero[2] || challenge_nonce[32]`. Challenge is single-use
per enrollment session; issuer verifies PoP before allocating/signing a certificate. This is
separate from enrollment confirmation `R9POP\0\0\0`.

**Verification/trust.** Factotum `mesh_beacon_verify` and `discover` require independently
trusted expected domain, `RootPin`/authenticated pin history, fresh complete canonical
`VerifiedCrl` (not stale), exact stored canonical credential bytes matching the beacon's full
leaf reference and node ID, and canonical policy/group data separately. Verify full chain,
parent link, group ceiling, both leaf+parent full certificate references in CRL, UID
revocation for `NODE|USER`, epochs/floor, node ID/reference/domain/group commitment, and
signature under certificate-bound key. Missing/stale CRL, missing pin/credential, wrong
domain are `bad` fail-closed. Beacon authentication is not service authorization.

**Rotation/revocation/channels.** Key change requires new certificate + new serial + PoP; old
and new references are independent, nonce/replay state keyed `(domain,node_id)` persists
across rotation. Renewal/issuer rotation follow canonical authority/pin rules; a presented key
never replaces a pin. Revocation uses complete `(domain,issuer_id,serial)`, rechecks parent
and named UID; equal serials under different issuers are independent. Fresh CRL refresh
immediately closes/prunes/zeroizes cached peers failing any recheck. Credential/reference
change requires a fresh canonical Noise authentication ceremony, never mutates an existing
authenticated channel; old channel survives only while old credential/policy/grant recheck
valid. Endpoint roaming may rebind mount only.

## 3. WP0 hard design problem 2 — canonical `MeshBeacon` and discovery admission

Magic `R9BEACON` (8 bytes), no version field. Layout (little-endian):
- 0..8 magic; 8..10 beacon_epoch u16; 10..18 nonce u64; 18..34 node_id[16];
  34..50 domain[16]; 50..66 res_class[16]; 66..82 res_instance[16];
  82..98 issuer_id[16]; 98..106 serial u64; 106 hop_limit u8; 107 addr_family u8
  (4/6/9); 108..110 port u16; 110..126 net_addr[16]; 126..130 frame_bytes u32
  (equals total frame); 130..136 reserved zero[6];
  136..frame_bytes-64 `req_groups` = exactly one canonical `R9IDSET\0` frame;
  frame_bytes-64..frame_bytes Ed25519 signature over bytes 0..frame_bytes-64 with
  `r9 mesh beacon sig\0`.
- Bounds: fixed header 136, signature 64, min set 32 -> min frame 232. Maximum set
  **984 bytes** (`BEACON_SET_LIMITS`: bytes 984, buckets 52, containers 94, members
  1,048,576, charge 16,384); max frame **1,184** bytes; max TBS 1,120; overlay 40-byte shim
  max 1,224 ≤ IPv6 minimum MTU UDP payload 1,232 (no IP fragmentation). Reject frame <232 or
  >1,184, set <32 or >984, mismatch header/frame lengths, nonzero reserved, noncanonical set,
  zero domain/issuer/serial/node, invalid family/text; every bit flip rejected.
- Admission: `req_groups` is service metadata signed by emitter (present empty frame = no
  requirement). Caller pre-filter passes iff `req_groups` empty or `req_groups ⊆ caller
  effective/granted groups` using full-width `IdSet64`, no mask/truncation/hash. Passing is
  not authorization; service authorization occurs only after canonical Noise + RBAC/grant.
  Oversized/noncanonical set rejects; valid credential set >984 still loads full-width from
  credential, never placed in beacon or shrunk.
- UDP receive buffer `52 + 1184 + 1 = 1237`; overlay receive `40 + 1184 = 1224`; relay
  duplicate cache key `(domain,node_id,nonce)`, TTL 60 s/meshscale, max 16,384 keys; relay
  re-emits exact complete signed frame bytes, does not edit/re-sign; overlay outer shim
  decrements hop_limit; signed hop_limit unchanged. Keep class/instance, epoch, nonce,
  hop, family/address/port, health/reaping/roaming timings unchanged.
- `discover` derives node/domain/granted set from verified credential (remove `-g` mask);
  `migctl` descriptors carry `node=`, `domain=`, `issuer=`, `serial=` (full decimal u64),
  optional `parent_issuer=`, `parent_serial=`, `req_groups=` (lowercase hex canonical frame),
  rejecting old `groups_mask`/`req_group`/`Option<u32>` and using same subset + full-ref CRL
  predicate. No legacy `R9CR`/Roaring serial decoder in discovery/migctl.

## 4. WP0 hard design problem 3 — unified RBAC

Authoritative full byte schema is `.planning/wp0/rbac.md` (adopted in full; the conflicting
192-byte/`R9QUOTA\0` sketch in `sizes.md` §9 is superseded). Summary:

- Magic `R9RBAC\0\0`, byte 8..10 reserved zero, **208-byte header**, signed prefix 0..144
  under `r9 rbac hdr sig\0`, body digest `BLAKE3("r9 rbac body\0" || raw[208..])` at 112..144,
  signature 144..208. Full-u64 `policy_seq`, explicit anonymous flag/role,
  `issuer_id[16]`, counts, `arena_byte_len`. Limits: image ≤1,048,576, arena ≤786,432,
  cumulative referenced arena bytes ≤2,097,152, cumulative per-SetRef set budget = 16×
  `GROUP_LIMITS` (bytes 1,048,576, buckets 32,768, containers 65,536, members 16,777,216,
  charge 11,534,336), per-set `GROUP_LIMITS` (65,536 bytes/2,048/4,096/1,048,576/704 KiB).
- Section order at 208: providers 48B, claims 24B, scopes 24B, rules 8B, principals 40B,
  quota profiles 24B, quota bindings 24B, projections 18B, arena. Exact record layouts,
  offsets, sorted tuple uniqueness, and directory block `R9GROUP\0` with user/group labels
  bound to verified `R9US` sequence/digest are in `rbac.md`; no `R9QE0001`, no masks
  (`LegacyGroups64`/`allowed_groups64_ceiling` removed), no numeric anonymous/federated
  sentinels, no u32 UIDs or `(slot<<32)|uid` packing. `SetRef` = offset:u32,length:u32 into
  arena pointing to exactly one canonical `R9IDSET\0` frame; zero length invalid; repeated
  refs charged every occurrence. Explicit `Principal` representation; foreign mapping via
  provider slot + explicit mapped UID and projections; `import` resolves to exact serving
  directory GID (decimal GID tokens or labels).
- One `encode_signed_policy` and one `decode_and_verify` API returning one `DecodedPolicy`
  containing directory/membership/role-scope/quota views. Default-only quotas still emit
  canonical policy. Retain all evaluator semantics in `rbac.md` §7 (role DAG closure,
  narrowing, guardrails, direct override, provider ceiling, scope modes, quota join/meet
  order, full-width sequence, open handles/leases/stateless epochs, debt keyed by verified
  full-width owner, commit/cancel/rebase, anonymous fairness). Old `R9RBAC01`, both
  incompatible `R9RBAC02`, `R9QE0001`, `R9GROUP1`, old labels, narrow records and masks fail
  closed with explicit rejection tests.

## 5. Sizes, fragmentation, and budgets

Width-neutral magic/version changes (`R9IDSET\0`, `R9CRED\0\0`, `R9CRL\0\0\0`,
`R9LOGIN\0`, `R9GRANT\0`, `R9ENROL\0`, `R9QR\0`, `R9US` reserved zero, `R9MC` reserved zero)
leave enclosing maxima unchanged. Revised allocations:

| Object | Min | Max / notes |
|---|---:|---|
| Certificate | 256 | signed 192; label+192=205 fits 256-byte signing buffer |
| Direct credential | 304 | 65,808 |
| Delegated credential | 592 | 131,600 |
| Grant `R9GRANT\0` | 176 | 65,680 |
| Noise Msg1 / Msg2 | 448 / 240 | 131,744 / 65,744 |
| ClientDone | 80 | 80 |
| ServerDone | 560 | 197,360 (80 + grant + credential) |
| Enrollment bundle | 704 (736 wrapped) | 263,328 (wrapped) |
| Enrollment QR raw / URI | — | 491 raw bytes / 666 URI bytes (`r9enroll://` 11 bytes; 655 base64url chars) |
| CRL | 208 | 16,842,928 (`176 + 4096×16 + 16,777,216`) |
| Login / migration block | 464 | 197,264; snapshot headroom at 1,048,552 cap = 851,288 |
| Beacon frame | 232 | 1,184 (set ≤984; overlay ≤1,224) |
| RBAC image | — | 1,048,576; arena 786,432; referenced 2,097,152; aggregate sets per above |
| Vault sealed | 85? | header 53 (version removed) + ≤65,536 plaintext + 32 tag = 65,621; companion 304..131,600 |
| Issuer ledger | — | 2,228,274 |
| Expiry batch | 140 | 98,420 |
| Witness receipt | 407 | 407 |

Factotum RPC boundary 4096, reply buffer 4096, max part payload 4000 -> Msg1 33 fragments,
Msg2 17, ClientDone 1, ServerDone 50 (`ceil(total/4000)` checked). Raw transport uses
`r9mesh\0\0`, `u16` length-prefixed names, and `u32` message lengths (max raw 132,272;
reply 65,749; refusal max 259); 9P auth stream `u32 total || message` on contiguous offsets.
Keep plain handshake framing distinct from sealed data framing; framing enters transcript;
complete message required before auth decision; reject gaps/overlaps/restarts/excess/phase
changes; discard incomplete state on clunk/abort/timeout; no unbounded kernel-stack buffers;
checked arithmetic before allocation; per-set and aggregate limits independent; never shrink
a valid set to fit transport.

## 6. Storage, enrollment, provisioning, client persistence

Authoritative layouts are `.planning/wp0/storage.md` §§2–14:
- `R9VAULT\0` header **53 bytes** (version removed), KDF id 1, labels `r9 vault\0`,
  `r9 vault encryption\0`, `r9 vault authentication\0`; plaintext cap 65,536.
- Protected profile `mesh_id` payload line with `cred=<digest>` and local `!priv`; credential
  companion binary file named by lowercase hex digest of exact canonical credential; unlock
  verifies digest, chain, principal/ref; publish companion before atomic vault rename.
  No `mesh_id_v2`/legacy companion parser.
- Publication streams `R9PAIR\0\0`/`R9LIST\0\0`/`R9WIT\0\0\0`, witness `R9ACK\0\0\0`,
  pin history label `r9 publication pins\0`, issuer ledger `R9ISSU\0\0`, durable claim
  `R9CLAIM\0`, expiry route/batch `R9EXPR\0\0`, PoP `R9POP\0\0\0`.
- Enrollment bundle `R9ENROL\0`, QR `R9QR\0`, URI prefix `r9enroll://`; offline file plus
  verification QR; SAS label; online ticket claim request unchanged 80 bytes. No plaintext
  PSK in public bundle; no multi-frame/truncated QR.
- Identity-bearing migration snapshot `R9PSNAP\0` with version bytes 8..10 reserved zero and
  mandatory `R9LOGIN\0` identity block; reject `R9PSNAP1` v1/v2/v3, missing/zero identity,
  anonymous/none/closed/revoked SID or consumed one-use grant.
- Fresh-state provisioning from empty directories, rejection of all old persisted state
  (no silent reset/conversion), pre-beta deployed state must be re-provisioned.
- Desktop/Android persistence per storage contract §13: remove desktop `version=1` and legacy
  cert fields; binary credential companions by digest; canonical Android SharedPreferences
  keys and `r9_profile` restriction key; canonical FFI/QR/text.

## 7. Guided provisioning reconciliation and workflow parity

The active `RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md` is ported, not deleted or overwritten:
preserve guided UX/commands (`meshsetup`, `show`, `invite`, `verify`, `activate`, `join`),
defaults, local-only key/PSK custody, atomic restricted storage, no implicit rotation,
offline-first canonical enrollment file+verification QR+SAS, no-local-CA join, activation
ordering before `cpusrv`, CRL fail-closed recovery, and second-client addition. Supersede
`R9QR1`/`r9enroll://v1/`/`R9EB1`/`R9PP`/legacy `MeshCert`/`R9VAULT\n`/legacy `R9CR`/
legacy users and the “pinned and profile-v2 unchanged” guarantee. Re-provision old
`/adm/mesh` state. Do not transfer legacy evidence; rerun host/composed; hardware remains
pending until run.

Workflow parity decisions (full matrix in `.planning/wp0/parity.md`):
- All listed workflows require canonical implementation before legacy deletion: authority
  issuance/rotation/witness, online+offline enrollment/serving, desktop/Android canonical
  enrollment+reconnect, guided meshsetup create/invite/join/activate, discovery/health/
  roaming/revocation via canonical MeshBeacon, CPU/import + mount/export, canonical CRL sync,
  unified RBAC compile/publish/reload/quota, identity-bearing migration.
- Canonical mount/export parity target: implement canonical certified export/mount with
  unified RBAC/quota and required workflow operations; remove fixed `SEAM_SECRET`; do not
  carry legacy writable `#m` fallback. If full writable/arbitrary-tree parity cannot be
  delivered, stop for explicit owner acknowledgment before deleting legacy behavior.
- `rx`/`rexexec`: port to canonical transport/identity/policy or obtain explicit owner
  acknowledgment to retire; default decision is port within WP4 where practical, otherwise
  mark unsupported only with owner acknowledgment.
- Legacy pinned empty-certificate desktop login: replace by canonical enrolled/protected
  profile; remaining `--psk`-only empty-certificate compatibility is removed. Owner
  acknowledgment recorded for functionality removal if no canonical static-pinned equivalent
  is provided.
- Roads federation/FROST/pairwise: port canonical credentials/CRL/RBAC where feasible;
  explicitly reject legacy `MeshCert`/`SignedCrlHeader`; pairwise/ordinary-ingress scope
  remains explicit (pairwise already rejected at ordinary ingress). Any retirement of
  federation requires owner acknowledgment; do not silently drop documented live claims.
- Anonymous/unbound process migration: rejected per WP4 task 9 (owner-approved in plan);
  canonical migration is identity-bearing only. Record general `migd` classic transport
  limitation honestly.
- Discovery group admission changes from 64-bit mask overlap to full-width `req_groups`
  subset; owner-approved by plan/contract (no mask preservation). Configuration selectors
  and narrow masks/IDs are removed and configs rewritten; no compatibility shims.

## 8. Explicit rejection list (negative tests)

Every family must have explicit fail-closed tests; negative tests may define old constants
locally, production decoders must not contain them:
1. Old set `R9IDSET1`, old credential `R9CRED02`, old cert version byte 2/old label
   `r9 mesh cert v2\0`, old CRL `R9CRL002`/label `r9 mesh crl v2\0`, old directory byte 4=2/
   label `r9 mesh users sig v2\0`, old login `R9LOGIN3`, old grant `R9GRANT2`/`r9 mesh grant v2\0`.
2. Legacy 152-byte `MeshCert`, `R9CR` CRL/Roaring CRL, legacy `R9QR1`/`r9enroll://v1/`/`R9EB1`/
   `R9PP`, old `R9VAULT\n`/version/`r9-vault-v1*`, `mesh_id_v2`, old publication/witness/issuer/
   claim/expiry magics and labels.
3. Old beacon `R9MSH1`/version 1/208-byte layout/old signature label/masks/narrow serial;
   interim `MeshBeaconV2` if encountered; every bit-flip and malformed set/frame case.
4. `R9RBAC01`, both incompatible `R9RBAC02` layouts, `R9QE0001`, `R9GROUP1`, old RBAC labels,
   old raw body digest, narrow records/masks/sentinels, wrong directory/import/pin/budgets.
5. Old Noise fixed-size messages/CapGrant/`start2`/`serve-v2`/`session-v2`/`mount-v2`/
   `export-v2`/`profile-v2`/`invite-v2`/`issue-v2`/`stage-v2`/`noiseIkV2`/`offlineV2`/
   `allowV3Principal`/`vaultVersion` selectors; old raw transport; anonymous/old migration
   snapshots and transfers; old Android/desktop profiles/prefs.
6. Each negative test asserts rejection without fallback or anonymous downgrade, and old
   state cannot silently open/reset.

---

## 9. Owner direction addendum — full mount/export and remote-exec parity (2026-12-28)

**Provenance of this decision.** This addendum records the owner's approval of
`CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md` and its OD-1–OD-15 recommendations.
It is a dated owner direction made **after** the WP6 legacy deletion and after the
WP8 execution record was written. It does not retroactively authorize or excuse
the earlier deletion, and it does not rewrite the historical execution record.
The restricted read-only home-subtree export and fail-closed `rx`/`rexexec` stubs
are not accepted as completion of WP4.

> **Owner direction — full mount/export and remote-exec parity:** The restricted
> read-only home-subtree export and fail-closed `rx`/`rexexec` stubs are not
> completion of WP4. Canonical `#m/ctl export` must support explicit arbitrary
> roots, writable/create/remove/wstat/directory/sync/stream behavior, persistent
> multi-connection listening, unified RBAC/quota, shared lease/fencing state, live
> successor/revocation handling, and mount/rebind/reclaim continuity. The exact
> `root=`, `mode=`, `telemetry=`, namespace-confinement, listener, successor, and
> detached-session resume-selector rules are recorded in
> `CANONICAL-EXPORT-REXEC-FULL-PARITY-PLAN.md`. `rx`/`rexexec` must use canonical
> protected-profile raw transport and witnessed R9US/unified-policy admission on
> TCP 17009, with the existing sealed application-record grammar. No legacy seam,
> decoder, cap-based user switch, anonymous downgrade, alias, or fallback is
> restored. Canonical identity, credential, CRL, grant, RBAC, Noise, storage, and
> existing transport encodings remain unchanged, except for the separately signed
> detached-session resume-selector encoding required by OD-12 if no existing
> authenticated field is sufficient.

### 9.1 Frozen export control grammar (OD-1, OD-3, OD-13)

```text
export <port> <profile> <rpc-path> <user> <uid> <epoch-floor> \
       <publication-dir> <receipt> <witness-pubkey-file> \
       root=<absolute-path> [mode=ro|rw] [telemetry=none|mesh]
mount  <port> <profile> <rpc-path> <user> <ip> <target>
rebind <id> <ip> <port>
rebind <id> <fd>
```

- `root=` is mandatory, absolute, NUL-free, and split into components with no
  empty, `.` or `..` element. `root=/` is the explicit whole-root case. It must
  resolve to a directory in the reconstructed mapped-user namespace.
- `mode` defaults to `ro`; `mode=rw` is explicit. `telemetry` defaults to `none`;
  `telemetry=mesh` installs the registered read-only projection. Each option may
  appear at most once and only in the listed order. Missing, duplicate, misplaced,
  unknown, or extra operands fail before announce and without listener side effects.
- `uid` is a full-width `Uid` (u64). `epoch-floor` is nonzero. `mount` and the
  `rebind` forms, mount(2) attributes, and empty canonical attach aname are
  unchanged.
- No-root export invocations, `export-v2`, `mount-v2`, fixed seam secrets, boot-root
  aliases, or synthetic implicit home roots are rejected.

### 9.2 Frozen namespace and FID interfaces (OD-2)

- `NamespaceBlueprint` is an immutable snapshot of the caller-visible mount topology
  in order, with per-mount provenance: local bind source/flags, reproducible device
  attach source/flags, and canonical `DEV_MNT` provenance (source/profile/aname) when
  reauthentication is available. It never contains or copies a backend `Mnt`/`FID`
  and is never built with `Pgrp::deep_copy`.
- The mapped-user worker enters mapped-user custody (`#c/user` / proc user) before
  reconstructing `slash`, `dot`, and a fresh `Pgrp` from the blueprint. Every source
  is freshly opened/attached/bound in blueprint order. Unproven hostowner-only,
  copied-FID, or unreattachable `DEV_MNT` entries are rejected rather than reused.
- Root resolution uses namespace-aware one-component walks with union/mount
  consultation (`walk_one_union` order and `create_chan_union` MCREATE rules). Later
  live binds/unmounts never expand or redirect an existing export.
- `ChanVfs` keys all mutable open/walk/create/remove/stat state by export FID, never by
  QID. Backend object identity is the triple `(dev, devno, qid.path)`; `qid.vers` is a
  version/generation and is excluded from lease/object identity. Same-QID FIDs keep
  independent modes, formats, offsets, ORCLOSE and lease state.
- `ExportVfs` gains internal FID-aware default-adapter hooks carrying source/dest FID,
  full `Tcreate.perm`, open mode/format, and pre-effect reservation hooks. Existing
  `ExportVfs` users remain valid through defaults; no public protocol changes.

### 9.3 Frozen resume-selector encoding and detached lifetime (OD-12, OD-14)

Canonical 9P2000.aead extension bit 10 is reserved as advisory
`EXT_RESUME_SELECTOR` with a fixed 32-byte value. It is emitted only by the server on
`Rattach` for a newly certified export session and may be presented by the client in
the `Tattach` extension of a fresh canonical authenticated rebind. The selector is
an opaque server-generated 32-byte value, distinct from `cap_token` and never
derived from or equal to the raw old capability token. It is delivered only inside the
authenticated sealed stream, rotated on every successful adoption, and rejected when
presented on any non-`Tattach` or non-certified request. Active, wrong-export,
wrong-identity, wrong-leaf/parent/peer, ambiguous, expired, or already-adopted
selectors fail before any VFS/stream effect.

Detached sessions are retained for **300,000 ms** (5 minutes) of monotonic time,
bounded to **32 detached entries** per listener. Expiry or replacement clunks the
session FIDs and releases quota, lease, telemetry and VFS resources. Rebind requires
fresh canonical Noise authentication plus fresh grant/token/publication/CRL checks
and full identity matching; the old worker transport is fenced/closed before
adoption writes or streams. `TRECLAIM(LIVE_SWAP)` remains independently rejected
unless a separate migration contract is approved. *(Superseded for the future D-26
ticketed `domstate` migration transaction only by the 2026-12-31 addendum below;
unticketed certified `LIVE_SWAP` remains rejected, plain detached-session rebind is
not `LIVE_SWAP`, and earlier execution history is unchanged.)*

### 9.4 Frozen quota, lease, namespace coordination, and successor linearization (OD-4, OD-13)

- **Quota registry:** one `PrincipalMeterTable` per serving domain/authority key
  `(domain[16], issuer_id[16])`, retained in a bounded process registry and shared by
  every export under that authority. Owner keys retain full origin/mapped/provider
  identity; tables are never reset on reconnect/rebind. Different authorities never
  share a table. *(Superseded as the domain quota authority for the future D-31
  replicated `domstate` service by the 2026-12-31 addendum below; the shared
  process-local table remains the local serving-node allowance view, and earlier
  host-tested behavior remains factual.)*
- **Lease registry:** one `LeaseHub` is retained per lease domain key `(domain[16],
  issuer_id[16])`. Lease object identity is `LeaseObjectId { dev: u32, devno: u32,
  qid_path: u64 }` (the backend triple above, excluding `qid.vers`). `LeaseBroker`
  carries object-scoped methods with qid-path defaults for existing test doubles;
  `LeaseHub`/`LeaseTable` use the full `LeaseObjectId`. The arch hook returns the
  retained hub for the domain instead of constructing a fresh hub per call.
- **NamespaceIndex / RenameGate:** listener-wide bounded `NamespaceIndex` maps
  `(connection_id, fid)` to export-relative path, scope id, backend object id, lease
  metadata and open state; capacity is bounded (32 connections × 1024 FIDs = 32,768
  entries). `RenameGate` provides a shared side for ordinary operations and an
  exclusive side for rename/scope transitions with a bounded wait; no backend rename
  occurs unless all affected FID metadata updates are precomputed. Metadata updates
  install atomically while the exclusive gate is held; failure to install after a
  backend rename is fatal, never an ordinary success.
- **Successor linearization:** listener-wide `PublicationState` validates a successor
  snapshot (witness receipt/signature, `check_successor`, bounded users/sig/policy/CRL,
  unified decode, unchanged receipt recheck) before entering `Reloading`. It then
  stops admitting new operations, drains already-admitted operations (their completion
  is the revocation linearization point), computes all surviving FID effective
  permissions under the staged policy, prepares/acknowledges write-to-read lease
  downgrade (bounded 5s; timeout fences only the affected client), atomically installs
  checkpoint/CRL/policy contents and surviving session generations, closes sessions
  whose credential/origin/mapped/user/membership/leaf/parent/effective-set changed,
  and releases the gate. Invalid/rollback/stale/missing successors close everything.
  CRL/quota-only successors preserve lease generations; grants are never widened.
- **Lease downgrade API:** `LeaseBroker::request_downgrade(LeaseObjectId, client_id,
  now_ms) -> Result<Option<LeaseWait>, LeaseError>` sends a policy-driven write-to-read
  revocation and transitions the object to shared read only after acknowledgement;
  timeout fences the silent writer.

### 9.5 Frozen rexec rules (OD-5–OD-11, OD-15)

- `Service::Rexec`, raw aname `rexec`, required label `cpu_access`; executable name
  `rexexec`, TCP 17009 per-call under `listen`; `import` alone never authorizes shell
  execution. Reuse the existing `cpu` protected-profile kind and unchanged Factotum
  profile format.
- Client syntax: `rx [-l user] [-k profile=<name> [user=<name>]] [--] net!host
  command...`; one canonical profile required; optional `user=` must match `-l` or
  local claim; duplicates/unknown/legacy attrs and `-e/-T/-r` rejected.
- Server syntax: `rexexec dom=<domain> service=rexec user=<account> uid=<u64>
  profile=<profile> rpc=<absolute-rpc> publication=<directory> receipt=<file>
  witness=<64hex> node_digest=<64hex> epoch_floor=<nonzero>`; `service=` may be implied
  but normalizes to `Service::Rexec`; no `addr=`, `crl=`, `required_groups=`,
  `factotum_rpc=`, legacy static keys/masks or positional netdir.
- Application records remain exactly CMD 1, STDIN 2, STDIN_EOF 3, STDOUT 4, STDERR 5,
  EXIT 6 with `kind:u8 || len:u32-le || body`, individual body ceiling 65,536 bytes,
  EXIT body exactly 4-byte signed little-endian `i32`. One CMD per connection; no
  auto-reconnect/replay and no `r9cpu` exec mode.
- Fixed mapped service account; `rx -l` is a claim assertion only; never call `capuse`
  or remount Factotum from a peer claim. Before namespace/spawn: verify aname, service,
  `cpu_access`, mapped `User(dom,uid)`, directory user and current process account all
  equal the configured account, and recheck witnessed publication immediately before
  `newns` and spawn. Per-call `newns(mapped_user)` + `RFNOLEGACY`, `/bin/rc -lc`,
  `service=rx`, per-session child/process-group ownership and revocation hangup.
- Listener supervision: maximum 32 active children, reaping/backpressure before
  accept, per-call handshake watchdog interrupting blocked I/O. Parse configuration
  silently before redirecting fd 2; redirect fd 2 to a restricted append-only log/sink
  before diagnostics/authentication so no cleartext reaches the network stream; child
  stderr only as STDERR records. Server per-packet and idle witnessed-publication/CRL
  guards are mandatory; the client claims no independent CRL guard unless its handoff
  returns one with real trusted freshness inputs.
- No process quota is fabricated from FID/byte/stream meters; listener/session cap and
  65,536-byte record bound are enforced directly.

### 9.6 Additional explicit negative requirements

Add to §8: no-root export, malformed/duplicate/misplaced `root=`/`mode=`/`telemetry=`
options, copied backend FID/mount reuse, hostowner-only/unproven mount export,
telemetry projection mutation/shadowing, stale old-path authorization after rename,
`LIVE_SWAP` rebind, legacy rexec trust selectors (`crl=`, `required_groups=`,
`factotum_rpc=`, static keys, masks, `$dom`, `node=`, positional netdir), old
fixed-Noise/auth forms, `capuse`-based user switching, anonymous/empty/node-only
credentials, import-only shell authorization, and automatic replay/fallback attempts.
Each must fail closed with no announce, newns, spawn, or storage side effect.

---

## 10. 2026-12-31 addendum — durable quota, idempotent mutation, and mobility contract

**Provenance of this decision.** This addendum records the owner decisions D-17 through D-31 (the 2026-12-31 addendum to `06-CONTEXT.md`) as frozen by `06-16` into the normative contracts in `docs/protocols/9p2000-aead.md`, the [domstate contract](../docs/mesh/domstate.md), `docs/mesh/rbac-and-quotas.md`, `docs/r9-mesh-service-discovery.md`, `docs/architecture/live-process-migration.md`, and the golden vectors in `docs/protocols/fixtures/d17-d31-contract-v1.json`. It amends the 2026-12-28 §9 statements above without rewriting the historical execution record: prior host-tested behavior and evidence remain factual for their scope, and unticketed `LIVE_SWAP` remains rejected.

- **Replicated domain-state service and static consensus.** `domstate` is a native replicated service with one Raft-style consensus group per domain: an authority-signed static three-member configuration, quorum two, durable term/vote/log/snapshot state, durable append before acknowledgement, deterministic in-order apply, and a current-term no-op committed before a new leader serves. There is no dynamic membership, joint consensus, learner promotion, endpoint rewrite, Byzantine-fault claim, automatic restart of a wiped or corrupt replica as an empty voter, or FROST operator signing treated as consensus. Discovery supplies endpoints only and never establishes membership or quorum. Service access uses canonical Noise, node credentials, fresh CRLs, and `WRITE` on the exact `svc://domstate/<32-lowercase-domain-hex>/<32-lowercase-cluster-hex>` scope.
- **Aggregate domain allowance and local leases.** A principal's allowance is one aggregate domain allowance across every serving node, held in `domstate` and delegated as time-bounded allowance leases spent locally with no per-charge service call. There is at most one outstanding lease per owner per serving node; acquisition, renewal, and return retries return the stored result. FID grants are headroom: an open moves one slot into the domain open-FID count, which survives lease expiry and detach, and only unused headroom returns or expires. Each serving node has one shared allowance view per authority (`set_rbac_policy` never installs a private table). Crash-liability checkpoints bound unreported spend, and recovery charges the whole bounded window. A spent or expired lease refuses new data operations until quorum-backed renewal; control remains exempt, there is no local fallback, and a node without quorum fails closed. This supersedes the §9.4 process-local quota registry as the domain authority while retaining that shared registry as the local serving-node view; the §9.4 lease registry remains the local lease hub.
- **Operation IDs, durable journal, and reconciliation.** Every AEAD mutation carries `EXT_OPERATION_ID` (extension bit 11) with negotiated `FEAT_OPERATION_ID` (feature bit 6), a stable `(export_id, logical_session_id, operation_id)` scope, session identity/version fencing, and a 32-byte canonical request fingerprint; missing/conflicting IDs and old peers fail before effect. The durable operation journal records intents before backend effect and semantic replies after effect with two ordered barriers, replays the stored semantic reply under current tag/keys (never old sealed bytes, tokens, or nonces), joins live duplicates in one single-flight execution, and bounds storage at 4,096 records / 64 MiB / 16 MiB per reply with no silent eviction or expiry of unresolved intents. Recovery uses authoritative backend reconciliation `NotApplied`, `Applied(semantic_reply)`, or `RetryLater`; `Applied` includes terminal errors, short/partial outcomes, and session effects, `NotApplied` permits fresh authority/quota validation and one apply under the same ID, and `RetryLater` keeps the session/export fenced. A backend that cannot reconcile refuses AEAD mutations; content comparison and blind replay are not proof.
- **Whole-compound admission and congestion.** A `CompoundPlan` validates the complete script before `clunk_current` or any effect and reserves one idempotent worst-case resource vector. Quota refusal returns `Rcompound.status = 122` (`COMPOUND_EQUOTA`/`EDQUOT`) with `num_completed=0`, an empty result stream, and zero FID/clunk/backend/lease/stream/rename/metadata effects; non-quota prefix behavior and status mappings remain unchanged. Congestion scales derive from the serving node's own link telemetry and enforce all four QoS classes, elastic borrow, and heavy-congestion deferral/refusal of anonymous bulk within existing deadline/pace bounds; Control is never shaped into deadlock.
- **Certified ticketed `LIVE_SWAP`.** Certified exports accept a magic-tagged `LIVE_SWAP` batch only inside a current `domstate` migration transaction with full authenticated caller context, fresh canonical CRL/publication checks, matching source/destination/session identity, expected operation-journal high-water mark, and migration ticket (`R9DSMIG\0`). Only destination `migd`, authenticated as the same full user principal with fresh node credentials, current CRL/publication, and `WRITE` on the exact `domstate` service scope, may initiate `MigrationPrepare`; Prepare quorum-commits before source proof minting, `reclaim_batch` remains the local whole-batch validate/commit primitive, and Commit atomically transfers ownership and used-FID accounting, fences the old source first, rotates selector/handle generation without changing lease generations or revoking unrelated leases, and activates after quorum commit/local observation. Commit/abort retries return the stored result; abort is destination-only while uncommitted and drives source rollback/thaw. Unticketed, stale, wrong-node, wrong-principal, revoked, active, or ambiguous batches remain rejected; plain detached rebind is not `LIVE_SWAP`, so the §9.6 `LIVE_SWAP` rebind negative remains in force. The raw capability token never reaches the service or destination userland.
- **Certified BulkPage multipath.** The certified offer is `FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH` (`0x27`), with `FEAT_OPERATION_ID` (`0x40`) only when the operation journal is genuinely available. Multipath applies only to independent `BulkPage` work over authenticated `datagram_mesh` routes, with healthy round-robin, persistent stream affinity, and failover preserving identical sealed inner bytes under a fresh outer shim; Metadata and Control remain single-path, and TCP multipath or multiple outstanding frames per stream is forbidden.
- **No legacy or fallback seam.** Canonical Noise, identity, credential, CRL, grant, and unified RBAC encodings remain unchanged; no legacy authentication, capability, mount, reclaim, decoder, local quota fallback, or plain legacy 9P2000 replay seam returns. The contracts are frozen documentation; implementation and live evidence remain pending.
