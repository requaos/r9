# WP0 beacon design: `MeshBeacon` signing, trust, and discovery admission

Status: **frozen for WP5**. This is the authoritative answer to Hard Design
Problems 1 and 2 and the WP5 portion of WP0. It supersedes `MeshBeaconV1`,
`R9MSH1`, version 1, `r9 mesh beacon sig`, `req_group`, `cert_serial`, and the
fixed 208-byte frame. One canonical wire contract and one implementation owner:
`crypto::beacon` (new shared module in the `crypto` crate). `beacon`, `discover`,
`factotum`, and `migctl` import its constants, codec, and helpers; no crate
re-declares a beacon magic, length, offset, or label.

Identity primitives referenced here (canonical certificate magic/name, set magic,
CRL, credential verification) are owned by the WP0 identity contract and WP1.
Where this file fixes an identity-facing offset or label, that value is a hard
requirement on those contracts. The `R9MC` 256-byte layout below keeps the
existing offsets; only the signed interpretation of non-authority bytes
`144..192` changes.

---

## 1. Canonical beacon signing-key binding (Hard Design Problem 1)

### 1.1 The key is issuer-signed in the leaf certificate

The canonical 256-byte mesh certificate carries the node's Ed25519 beacon
signing public key directly in the signed body. There is no separate binding
record, no unsigned key in the beacon, and no X25519-to-Ed25519 derivation.

Canonical certificate offsets (little-endian, bytes `0..192` signed by the
issuer under the canonical certificate signature label, bytes `192..256`
signature):

| Bytes | Field | Canonical rule |
|---|---|---|
| `0..4`, `4`, `5` | magic, reserved-zero former version byte, role flags | `NODE=1`, `NODE\|USER=3`, `AUTHORITY=4`; any other role/value invalid. Magic is the canonical unversioned name frozen by the identity contract. |
| `6..8`, `8..10` | issuer KID; subject KID (authority only) | Subject KID is zero for non-authority. |
| `10..12`, `12..14`, `14..16` | valid-from, expiry, reserved zero | Inclusive epochs; `valid_from <= expires`. |
| `16..32`, `32..48` | domain hash (`Domain`); issuing authority ID | Nonzero issuer ID. |
| `48..56`, `56..64` | issuer-local serial `u64`; subject UID if `USER`, else zero | Serial is `1..=u64::MAX`, full width. Never narrowed. |
| `64..80`, `80..112` | node ID; static X25519 public key | Node ID = existing derivation from static X25519 key. |
| `112..144` | group commitment | Existing `H("r9 mesh groups\0" \|\| domain \|\| canonical IdSet64 frame)`. |
| `144..176` | **beacon Ed25519 public key** | Required for roles `NODE` (1) and `NODE\|USER` (3): 32-byte canonical, non-zero, non-small-order Ed25519 public key. |
| `176..192` | reserved zero | Must be zero for roles 1 and 3. |
| `144..160`, `160..192` | delegated subject issuer ID; authority Ed25519 public key | Role `AUTHORITY` only (unchanged authority semantics). An authority is a chain parent, not a beacon leaf. |

Rules:

- A non-authority certificate with bytes `144..176` zero, an invalid/non-canonical
  Ed25519 point, or non-zero `176..192` is rejected. An authority certificate
  has no beacon key interpretation.
- The certificate remains 256 bytes, signed prefix remains 192 bytes, credential
  maxima remain `65,808` direct / `131,600` delegated, and all enclosing Noise
  and Factotum bounds are unchanged. No key is appended outside the signature.
- The beacon carries only the complete leaf `CertificateRef`
  `(domain, issuer_id, serial:u64)`, never the public key. The verifier obtains
  the public key only from the verified leaf certificate at bytes `144..176`.
- `issuer_id` in the beacon is the leaf's issuing issuer ID (the root issuer ID
  for a direct certificate, or the delegated authority's issuer ID); `serial` is
  the leaf serial. The parent, when present, is the authority certificate in the
  bundled credential and its own full reference is derived from that record.

### 1.2 Private-key generation, storage, and Factotum authorization

- **Generation.** Factotum generates two independent 32-byte secrets from its
  CSPRNG when handling canonical `key proto=mesh_id dom=<d> !priv?`:
  the existing X25519 static secret and a separate Ed25519 beacon seed. Neither
  is derived from the other; the beacon seed is never the X25519 secret or a
  hash of it. Public attributes are `pub=<x25519 hex>` and
  `sign=<ed25519 pub hex>`; private attributes are `!priv` and `!sign`.
  `/mnt/factotum/ctl` shows only `!priv?` and `!sign?`, never values.
- **Install.** `key proto=mesh_id dom=<d> cert=<hex> ...` may complete only a
  pending key whose `pub=` matches certificate bytes `80..112` **and** whose
  `sign=` matches bytes `144..176`. A caller cannot supply `!sign` or a seed in
  the install line. The install verifies the certificate chain against the
  pinned root, current fresh CRL and epoch, domain, NODE role, and the pending
  key binding. A mismatch refuses install and leaves existing identity intact.
- **Storage.** The only persistent copy of `!priv` and `!sign` is inside the
  canonical protected Factotum vault/profile entry (`mesh_id` protected payload
  as frozen by WP2). Unlock restores both secrets after verifying both public
  commitments against the stored certificate; failure leaves the vault locked
  and existing state unchanged. Seeds are never written to Nix expressions,
  command lines, logs, public companions, enrollment files, or RPC replies;
  memory is zeroized on drop.
- **Signing authorization.** `start proto=mesh_beacon_sign dom=<d>` writes one
  canonical beacon To-Be-Signed body (`168..=1168` bytes). Factotum decodes and
  validates the complete TBS (magic, reserved zero, frame length rule, family,
  text, canonical set, bounds), requires `domain` to equal the configured local
  domain, and selects exactly one enabled certified `mesh_id` key for that domain
  whose leaf `CertificateRef` equals the TBS `issuer_id`/`serial`, whose node ID
  equals the TBS `node_id`, and whose `sign=` key derives from stored `!sign`.
  Ambiguous or absent keys are refused. Before signing it live-verifies the
  local credential chain, root pin, fresh CRL, and validity epoch; revoked,
  expired, floor-failed, or stale-CRL identities do not sign. It signs only the
  TBS with label `r9 mesh beacon sig\0` and returns `ok done <64-byte signature>`.
  There is no `!priv` fallback for `!sign`, no generic signing oracle, and no
  seed disclosure. Maximum write is `6 + 1168 = 1174 < 4096` bytes, so this RPC
  stays within the Factotum 4096-byte boundary.
- **Verification authorization.** `start proto=mesh_beacon_verify dom=<d>` writes
  one complete canonical frame (`232..=1232` bytes; `6 + 1232 < 4096`). Factotum
  validates the frame encoding and bounds, resolves the exact canonical
  credential by the beacon's complete leaf reference and node ID from its
  trusted peer-credential store, checks the expected domain, independently
  pinned root/pin history, fresh current CRL and epoch, verifies the full
  credential chain and parent (if any), rechecks both full certificate
  references and any named UID, checks the leaf group commitment/set, and
  verifies the signature with certificate bytes `144..176`. Reply is
  `ok done ok`, `ok done revoked`, or `ok done bad`. `revoked` means a validly
  signed frame whose credential reference (leaf or parent) or named UID is
  revoked by the current CRL, or whose validity floor fails; all other failure
  is `bad`. A missing/stale CRL, missing trust pin, missing credential, or
  unknown domain is `bad`, never an implicit empty/clean state.

### 1.3 Proof of possession

Possession is proven by the beacon signature itself for every emitted frame, and
by a separate enrollment proof before an issuer may bind the key:

- Label: `BEACON_KEY_POP_LABEL = b"r9 mesh beacon key pop\0"`.
- Signed message, **148 bytes**, signed by the candidate beacon Ed25519 key:

| Offset | Size | Field |
|---:|---:|---|
| `0..16` | 16 | domain (`Domain`, 16-byte domain hash) |
| `16..32` | 16 | node ID (must equal derivation from `static_x25519_pub`) |
| `32..64` | 32 | static X25519 public key |
| `64..96` | 32 | beacon Ed25519 public key |
| `96..112` | 16 | issuing issuer ID (root or delegated authority issuer ID) |
| `112..114` | 2 | issuing issuer KID (`u16` LE) |
| `114..116` | 2 | reserved zero |
| `116..148` | 32 | enrollment challenge nonce |

The challenge is supplied by the enrollment invitation/session (canonical
enrollment envelope is owned by WP2) and is single-use per enrollment session.
The issuer verifies this signature with the submitted beacon public key and
checks all fields, challenge freshness, domain, and issuer identity **before**
allocating/signing a certificate. Nodes generate both keys locally; offline
file-plus-QR enrollment must deliver the node's public key and this PoP to the
issuer before certificate generation. No certificate is issued without a
verified PoP, and the existing `R9POP002` Noise/enrollment confirmation is not
reused as this key PoP.

### 1.4 Verifier trust inputs

Before trusting a beacon, the verifier must hold all of the following from
independent local trusted state (never solely from the beacon or credential):

1. **Expected domain:** configured domain name and its 16-byte `Domain` hash.
2. **Root pin / pin history:** `RootPin { domain, AuthorityKey { issuer_id, kid,
   ed25519_pub } }` from trusted provisioning/publication state, including only
   explicitly authenticated retained pins for overlap during root rotation.
3. **Current CRL:** a canonical complete `VerifiedCrl` for the domain, verified
   against the active pin, admitted through `CrlState::publish`, and obtained
   through `CrlState::fresh(now)` at the trusted clock. Absent/stale/incomplete
   lists are rejection, not clean. The console-only stale exception never applies
   to discovery/beacon verification.
4. **Exact credential:** canonical `ParsedCredential` bytes for the beacon's
   complete leaf reference and node ID, from the local trusted peer-credential
   store/cache. The store verifies the companion digest and exact bytes. The
   credential is not carried in the beacon and is never synthesized from its
   reference. A peer without a trusted stored credential fails closed (`bad`).
5. **Beacon frame:** exact bounded frame with complete leaf reference, canonical
   `req_groups` set, and signature. Verification checks full chain (`leaf`, plus
   one authority parent if count 2), parent/link issuer match, group ceiling,
   both certificate references in the fresh CRL, named UID revocation for
   `NODE|USER`, epoch validity/floor, leaf node ID/reference/domain match, and
   signature against the leaf-bound Ed25519 key.

Passing beacon authentication is **not** service authorization. Discovery may
pre-filter by group requirement; the service decision is made after the
canonical Noise handshake and live RBAC/grant check (WP4/WP5), using the full
verified credential and effective policy.

### 1.5 Rotation, renewal, issuer rotation, revocation, cached channels

- **Beacon signing-key rotation.** Because the key is bound in the signed
  certificate, changing it requires a new certificate with a newly reserved
  serial (and a verified PoP). The node installs the new pending key/certificate
  and starts emitting the new leaf reference; old and new credentials are
  independent certificate references for the same node ID. A beacon signature
  must verify with the key bound to the exact certificate reference it carries.
  Nonce/replay high-water state remains keyed by `(domain, node_id)` across key
  and credential changes so rotation cannot roll replay state back.
- **Credential renewal.** Issues a new serial under the same issuer (and
  optionally new binding keys); old/new credentials may overlap while both pass
  validity and CRL checks. Each beacon names its exact leaf reference. A cached
  peer's credential/reference changes only after successful verification and a
  fresh authenticated exchange; renewal never resets issuer counters or nonce
  state.
- **Issuer rotation.** Root rotation installs an authenticated successor pin
  under the same domain/issuer identity with a fresh KID via the trusted pin
  history; old pins remain accepted only while their certificates are still
  acceptable. A delegated authority rotation installs a new parent certificate
  (new authority KID/serial under root) and leaves name the new leaf issuer KID;
  the credential carries the parent and the verifier checks its full reference.
  A key presented by a beacon or credential never replaces a pin.
- **Revocation.** Beacon revocation uses the complete leaf reference
  `(domain, issuer_id, serial:u64)`, never a bare serial; the CRL lookup is the
  canonical `(domain, issuer_id, serial)` tuple. For a delegated credential the
  parent reference `(domain, root_issuer_id, parent_serial)` is independently
  rechecked. For `NODE|USER`, the domain-scoped UID set is also checked. Equal
  serials under different issuers are independent. Legacy `R9CR` and bare Roaring
  serial decoding are forbidden in discovery/migctl.
- **Live CRL refresh.** Every cached peer stores its leaf and optional parent
  `CertificateRef` (and UID if applicable). On any fresh CRL admission/recheck,
  all cached peers are re-evaluated against both references and UID. A failure
  immediately removes the peer, prunes `/srv` and `/n/dom` entries, sets health
  down, closes the channel, and zeroizes grants.
- **Already authenticated service channel.** A beacon is never re-authentication
  and never mutates an open channel's bound credential. If a beacon arrives with
  a new leaf reference (new signing key, renewed/re-issued credential), discovery
  records it as pending and forces a fresh canonical Noise/grant ceremony; it
  must not treat this as an endpoint rebind or copy the new identity onto the old
  channel. The old channel may remain usable only while its old credential still
  passes fresh live rechecks (validity, pin retained, fresh CRL, both refs/UID
  unrevoked) and its grant/policy still apply; otherwise it is closed and
  zeroized immediately. A purported key change with the same leaf reference is
  rejected because the certificate bytes bind the key. Endpoint roaming alone
  may rebind a mount, but credential/reference change is always a new
  authentication ceremony.

---

## 2. Canonical `MeshBeacon` wire format and discovery admission (Hard Design Problem 2)

### 2.1 Admission model

Beacon admission uses a **bounded variable-length canonical `IdSet64` field**
carrying the service's required-group set `req_groups`. Full-width membership is
never packed, truncated, hashed, or represented as a mask.

- `req_groups` is a complete canonical `IdSet64` frame (WP1 encoding) inside the
  signed beacon body. The empty set is the present canonical 32-byte empty frame
  and means **no group requirement**.
- Semantics: a caller passes the discovery pre-filter iff `req_groups` is empty
  or `req_groups ⊆ caller_groups` (all required GIDs present). Both sets are
  `IdSet64`; comparison uses full 64-bit IDs including `0`, `63`, `64`, `2^53+1`
  and `u64::MAX`. There is no intersection-mask shortcut and no `&` test.
- The beacon's set is service metadata signed by the emitting node; it is not a
  credential grant. The peer credential's granted group set is resolved from the
  verified credential (not from the beacon), remains full-width up to the
  credential set maximum (`65,536` bytes / `GROUP_LIMITS`), and is used by local
  policy/RBAC. Post-authentication service authorization is separate and always
  required.
- Oversized/noncanonical behavior:
  - A configured or received beacon `req_groups` frame larger than `1,032`
    bytes, or total frame larger than `1,232`, is rejected with `Limit`/`Length`;
    emission fails with `Limit`. Never truncate, hash, substitute empty, or fall
    back to a low mask.
  - Any non-canonical `IdSet64` frame (bad magic/version, wrong length, duplicate
    or unordered buckets/containers, non-smallest payload form, wrong counts,
    malformed payload) rejects the beacon with `WireError::Set`; readers never
    normalize it.
  - A valid credential may have a granted group set larger than `1,032` bytes
    (up to `GROUP_LIMITS`). That set is not in the beacon and is still used
    full-width from the verified credential; it is never a reason to shrink or
    drop the credential set. A noncanonical/oversized **credential** set fails
    credential decode/verification and therefore beacon authentication fails.
  - A service whose own required set cannot fit fails closed (no beacon
    emitted); this is an operator configuration error, not a wire downgrade.

### 2.2 Exact frame layout

All integers are unsigned little-endian. No padding outside the fields below.
Magic is fixed 8-byte unversioned ASCII `b"R9BEACON"`; there is **no version
field**. This introduces a clean break from `R9MSH1` and version 1.

Signed body (`TBS`) = bytes `0..(frame_bytes - 64)`, i.e. fixed header plus the
`req_groups` frame. Signature = final 64 bytes. Signature is Ed25519 over
`BEACON_SIGN_LABEL || TBS`, where
`BEACON_SIGN_LABEL = b"r9 mesh beacon sig\0"` (trailing NUL required).

| Offset | Size | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | `magic` | Exact `R9BEACON`. |
| `8..10` | 2 | `beacon_epoch` | `u16` LE; endpoint-change generation, unchanged semantics (`wrapping_add`, minimum 1 on change). |
| `10..18` | 8 | `nonce` | `u64` LE; strictly increasing per `(domain,node_id)` anti-replay; unchanged semantics. |
| `18..34` | 16 | `node_id` | Leaf certificate node ID; must equal derived X25519 node ID. |
| `34..50` | 16 | `domain` | 16-byte `Domain` hash; full certificate reference domain part. |
| `50..66` | 16 | `res_class` | Unchanged NUL-padded 1..16 printable ASCII text rules. |
| `66..82` | 16 | `res_instance` | Unchanged NUL-padded 1..16 printable ASCII text rules. |
| `82..98` | 16 | `issuer_id` | Nonzero leaf issuing issuer ID; full certificate reference part. |
| `98..106` | 8 | `serial` | `u64` LE, `1..=u64::MAX`; leaf certificate serial; **full width**. |
| `106` | 1 | `hop_limit` | `u8`; unchanged default 4; signed and never decremented by relays. |
| `107` | 1 | `addr_family` | `4`, `6`, or `9` accepted by codec; discovery dials only `4`/`6` with nonzero port; unchanged values. |
| `108..110` | 2 | `port` | `u16` LE; unchanged. |
| `110..126` | 16 | `net_addr` | IPv6 native or IPv4-mapped IPv6; unchanged semantics. |
| `126..130` | 4 | `frame_bytes` | `u32` LE total beacon frame bytes including header, set, signature; must equal supplied slice length. |
| `130..136` | 6 | `reserved` | Must be all zero. |
| `136..frame_bytes-64` | variable | `req_groups` | Exactly one canonical `IdSet64` frame; its own header length must equal `frame_bytes - 200`. |
| `frame_bytes-64..frame_bytes` | 64 | `signature` | Ed25519 signature over bytes `0..frame_bytes-64` with `r9 mesh beacon sig\0`. |

Derived bounds:

- `BEACON_FIXED_LEN = 136`; `BEACON_SIG_LEN = 64`.
- Minimum set = empty canonical frame = 32 bytes; minimum frame = `136 + 32 + 64 = 232` bytes.
- Maximum frame = `1,232` bytes (IPv6 minimum-MTU UDP payload: 1280 - 40 - 8; also
  fits IPv4 1500 without fragmentation). Maximum set = `1232 - 200 = 1,032` bytes.
  Maximum TBS = `136 + 1032 = 1,168` bytes.
- No trailing bytes; `frame_bytes` must be in `232..=1232`; set length must be
  in `32..=1032` and equal its own canonical header `frame_bytes`.
- Required decode invariants: exact magic; reserved zero; valid family; valid
  text; nonzero domain/issuer/serial/node (and identity contract field rules);
  canonical set decoded with
  `BEACON_SET_LIMITS = Limits { bytes: 1032, buckets: 55, containers: 99, members: 6_488_064, charge: 17_224 }`
  under the WP1 `IdSet64` decoder; signature verified with strict Ed25519 under
  the leaf-bound key. Reject any bit flip (including reserved bytes, set
  payload, and signature).

Fields with unchanged semantics: class/instance grammar and NUL padding,
`beacon_epoch`, `nonce` monotonic anti-replay, `hop_limit` default/meaning,
address-family values, network address/port encoding, and all health/reaping/
roaming timings (`30 s` unhealthy, `330 s` dead, `60 s` nonce/relay TTL, scaled
by `meshscale`; periodic emission `5 s / meshscale`; endpoint-change immediate
emission). Their offset changes for network fields are solely due to the
complete reference and variable set.

### 2.3 UDP, overlay, relay, and receive-buffer limits

- UDP multicast endpoints/ports remain `[ff02::9:9]!9999`, `239.9.9.9!9999`
  (TTL 2), `[ff05::9:9]!9999`, and `discover` port `9999`; mesh overlay endpoint
  remains `/net/mesh/<peer>/data` as raw datagram.
- Send only complete frames `232..=1232` bytes. Do not fragment at the protocol
  layer; do not retry with truncation. A transport/path that cannot carry the
  datagram drops it (no fallback encoding).
- UDP receive buffer: Plan 9 `/net/udp` header is 52 bytes; allocate
  `52 + 1232 + 1 = 1285` bytes (one extra byte to detect oversized datagrams).
  Accept only if exactly `52 + frame_bytes` bytes were read and payload length is
  in `232..=1232`; any larger/truncated/short read is rejected without partial
  decode.
- Overlay receive buffer: 40-byte `MeshRouteHeader` + 1232-byte frame = 1272
  bytes. The shim `payload_len` must equal the beacon `frame_bytes`; reject
  mismatch or payload outside `232..=1232`. The 40-byte shim layout is unchanged.
- Relay duplicate cache: keyed by `(domain, node_id, nonce)` (domain from the
  signed body), TTL `nonce_ttl_ms` (60 s / meshscale), maximum 16,384 entries;
  prune before insert and refuse when full. Cache stores keys/timestamps only,
  not unbounded payloads.
- Relay re-emission: a relay may forward only after full authentication; it
  re-emits the **exact complete signed frame bytes** (`frame_bytes` bytes)
  unchanged. It never edits, re-signs, truncates, or regenerates any signed byte;
  the signed `hop_limit` remains the sender's value. For overlay forwarding the
  relay decrements only the outer shim `hop_limit` (checked subtraction; drop at
  zero) and rebuilds/re-emits the shim with the unchanged payload. Direct
  multicast relay re-emits the exact same frame once per cache key/TTL after
  checking signed `hop_limit` (zero means no relay). Duplicate suppression uses
  the same cache key `(domain, node_id, nonce)`.
- Maximum relayed frame is 1232 bytes; any Action/queue carries a bounded
  `Vec<u8>`/`[u8;1232]` plus length, never the old fixed `[u8;208]`.

### 2.4 `discover` and `migctl` filtering

- **discover.** Local `Policy` derives local node ID and local granted
  `IdSet64` from the local verified credential (not a CLI mask; the `-g` mask is
  removed). `Validator` checks frame decode/bounds, expected domain, family, set
  canonicality, full beacon verification via Factotum (trust inputs Section
  1.4), and nonce replay keyed `(domain,node_id)`. Admission/eligibility uses
  `req_groups.is_empty() || req_groups.is_subset_of(local_granted_groups)`
  full-width; passing it only admits discovery projection/dial and never grants
  service access. If the local credential is missing/invalid, treat local
  groups as empty (only empty `req_groups` pre-filters pass; post-auth still
  required). Cached `Peer` stores full leaf `CertificateRef`, optional parent
  `CertificateRef`, credential digest, and node ID; serial is `u64`, never
  `Option<u32>`. Projection text includes canonical full identity/ref fields and
  required set (see below).
- **migctl.** Peer descriptors under `/n/dom/<dom>/services/cpu/mig/` are
  canonical full-width records. Required canonical keys:
  `node=<32 lowercase hex>`, `domain=<32 hex>`, `issuer=<32 hex>`,
  `serial=<canonical u64 decimal 1..=u64::MAX>`, optional
  `parent_issuer=<32 hex>`, `parent_serial=<u64 decimal>`, and
  `req_groups=<lowercase hex of the exact canonical IdSet64 frame>`.
  `arch`, `ram_free_mb`, `venus`, `vm`, and status files keep their meanings.
  Old `groups_mask`/`req_group`/`groups` and `serial` values above `u32` or
  mask forms are rejected, never converted. `migctl` loads the canonical
  complete verified CRL (root pin + freshness; no `revoked.roar` bare/R9CR
  reader); eligibility checks the candidate's leaf and parent full references
  against the CRL and checks
  `peer.req_groups.is_subset_of(local_groups)` with full-width `IdSet64`
  (`--group <decimal GID>` repeatable; empty local set only admits empty
  requirement; old numeric mask flag removed). A revoked or stale-CRL candidate
  is never selectable. Discovery and migctl use the same subset predicate and
  same full certificate-reference revocation check; neither uses numeric
  packed comparisons.

---

## 3. Constants and ownership (`crypto::beacon`)

`crypto/src/beacon.rs` is the only owner and exports at least:

```text
BEACON_MAGIC                    b"R9BEACON"  (8 bytes)
BEACON_SIGN_LABEL               b"r9 mesh beacon sig\0"
BEACON_KEY_POP_LABEL            b"r9 mesh beacon key pop\0"
BEACON_FIXED_LEN                136
BEACON_SIG_LEN                  64
BEACON_MIN_SET_LEN              32
BEACON_MAX_SET_LEN              1032
BEACON_MIN_FRAME_LEN            232
BEACON_MAX_FRAME_LEN            1232
BEACON_MAX_TBS_LEN              1168
BEACON_POP_TBS_LEN              148
BEACON_SET_LIMITS               Limits{bytes:1032,buckets:55,containers:99,members:6488064,charge:17224}
DEFAULT_HOP_LIMIT               4
DEFAULT_BEACON_MS               5000
MESHSCALE_MAX                   1000
```

`MeshBeacon` (unversioned; no `MeshBeaconV1` alias) and its codec live with these
constants in `crypto::beacon`; the `beacon` example library re-exports that same
type. `crypto::identity` owns certificate offsets and accessors
(`beacon_signing_pub()` reading `144..176`); WP1 owns canonical set frame bytes
under the identity/set contract; WP0 identity owns the canonical certificate
signature label (proposed unversioned `b"r9 mesh cert\0"`, old `r9 mesh cert
v2\0` rejected). `r9 mesh groups\0`, `r9 mesh authdom`, and other already
unversioned labels remain unchanged.

---

## 4. Required rejection tests

### Wire and bounds

1. Old `R9MSH1` magic, old 208-byte frame, old version `1` bytes, old signature
   label `r9 mesh beacon sig` (no NUL), and any old `req_group`/`cert_serial`
   offset layout fail with Magic/Length/Signature; no old decoder or fallback
   exists.
2. `frame_bytes` wrong, truncated, extra trailing byte, min `232` accepted with
   empty set, `231` rejected, max `1232` accepted with max canonical set,
   `1233` rejected; set length `31`, absent set, set frame length disagreeing
   with `frame_bytes - 200`, and non-zero `130..136` all rejected.
3. Oversized configured set (>1032) fails emission; received oversized set
   (>1032) rejected; valid credential with granted set >1032 loads/verifies and
   is used full-width without being placed in a beacon; noncanonical set
   (array/run/bitmap tie, wrong bucket/container order, duplicate/zero/overflow
   fields, malformed payload, wrong magic) rejected without normalization or
   empty fallback.
4. Every one-bit flip across minimum, ordinary, and maximum variable frames is
   rejected (including set bytes, reserved, frame length, and signature).
   Invalid class/instance text, NUL padding violations, family outside `4/6/9`,
   zero domain/issuer/serial/node, and serial `2^32+42` boundary cases tested.

### Signing binding, PoP, custody, trust

5. Leaf certificate with zero/all-zero/small-order beacon key, non-zero
   `176..192`, authority role mixing, or missing `144..176` binding rejected.
   Beacon signed by any key other than the cert-bound key rejected; beacon
   `node_id`/`domain`/`issuer_id`/`serial` mismatch rejected; same serial under
   a different issuer is independent; serial 0 rejected.
6. PoP missing, wrong label, wrong domain/node/X25519/beacon-pub/issuer/KID/
   challenge, replayed challenge, signed by X25519 seed or unrelated key: issuer
   refuses to sign certificate. Factotum keygen generates distinct `!priv` and
   `!sign`; sign RPC refuses missing/mismatched `!sign`, never falls back to
   `!priv`, never emits root/arbitrary signatures, and refuses a TBS whose
   fields do not match its certified `mesh_id`. Install with mismatched
   `pub`/`sign` leaves existing identity unchanged; vault unlock mismatch
   refuses; seeds never appear in ctl/log/reply/public bytes.
7. Missing root pin, pin supplied only by beacon/credential, wrong expected
   domain, missing credential, stale/missing/incomplete CRL, signature failure,
   expired/floor-failed certificate all fail closed (`bad`). Valid chain with
   retained old root pin passes until pin removed; removing pin causes cached
   peer rejection.
8. Leaf revocation, parent revocation (with leaf unrevoked), and domain UID
   revocation for `NODE|USER` each reject (`revoked`); equal serial under another
   issuer does not. Legacy `R9CR`/bare Roaring CRL bytes are rejected. Fresh CRL
   refresh immediately closes/zeroizes cached peers failing leaf/parent/UID
   checks.
9. Key rotation/new credential produces a new leaf reference and requires fresh
   Noise authentication, not rebind; old open channel survives only while old
   credential rechecks valid, and closes on revocation/expiry/pin removal; key
   change with same leaf reference is rejected. Nonce replay state does not
   reset across rotation.

### Admission, relay, and discovery consumers

10. `req_groups` subset semantics with GIDs `0`, `63`, `64`, `8192`, `2^53+1`,
    `2^32+1`, `u64::MAX`; empty set permits; partial intersection rejects;
    superset/subset direction tested identically in `discover` and `migctl`;
    old masks/`req_group`/`groups_mask` and `Option<u32>` serials rejected;
    descriptor `req_groups` hex round-trips exact canonical frame and rejects
    noncanonical bytes.
11. Relay re-emits exact frame bytes; duplicate `(domain,node_id,nonce)` rejected
    within TTL, distinct domain/node/nonce admitted until bounded cache full;
    signed `hop_limit` unchanged; overlay shim decrements/drops at zero;
    shim `payload_len` mismatch rejected; oversized UDP/overlay datagrams
    rejected before parse; max 1232-byte frame relays intact.
12. `beacon` CLI has no serial mask; `discover` has no local group mask; both
    derive full reference/domain/node/group data from verified credentials;
    `migctl` descriptors carry full leaf/parent refs and canonical set and
    reject legacy fields; all old `MeshBeaconV1`/`R9MSH1`/208-byte/golden-frame
    fixtures are replaced by regenerated canonical vectors.
