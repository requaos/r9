# Discovery and enrollment

> **Status:** Current implementation; host tests and venue boundaries are noted below. Live two-guest discovery gates have not been rerun against the canonical fixtures and remain pending.
> **Verified against:** 2026-12-28 canonical mesh/RBAC cutover source.
> **Scope:** Canonical `MeshBeacon` service discovery, health and namespace projection, canonical enrollment (offline file plus verification QR and online ticket/claim/PoP), and private-key custody. Domain administration is in [Mesh domains and domctl](domains-and-domctl.md); remote CPU sessions are in [CPU service](cpu-service.md).

Discovery and enrollment use one canonical identity and transport implementation. The discovery beacon, the `R9MC` certificate/`R9CRED\0\0` credential, the signed `R9US` directory, the canonical `R9CRL\0\0\0` revocation list, the unified `R9RBAC\0\0` policy, the CPU clone reply, Roads activation, migration identity, and telemetry are independent protocol namespaces, not versions of one general mesh protocol. Older encodings, selectors, masks, and URI prefixes are rejected; there is no fallback or conversion path. See [Identity and credential formats](identity-and-credential-formats.md) for the exact identity envelopes.

## Signed service discovery

Every discovery frame is a canonical `MeshBeacon` with magic `R9BEACON`. `beacon` derives its node ID, domain, issuing issuer ID, and full-width serial from a verified canonical `mesh_id` credential, asks Factotum to sign the bounded To-Be-Signed (TBS) body through `proto=mesh_beacon_sign`, and emits the complete signed frame to IPv6 link-local `[ff02::9:9]!9999`, IPv4 `239.9.9.9!9999`, IPv6 site-local `[ff05::9:9]!9999`, and any writable `/net/mesh/*/data` endpoints. `discover` validates each datagram through `proto=mesh_beacon_verify`, checks local domain and identity state, applies the full-width group pre-filter, and then dials the service with canonical Noise and a canonical grant.

### Beacon wire format

`MeshBeacon` is bounded and variable-length. The owner is [`crypto/src/beacon.rs`](../../crypto/src/beacon.rs); the `beacon` example re-exports the same type and constants.

| Offset | Size | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | magic | Exact `R9BEACON`, unversioned. |
| `8..10` | 2 | `beacon_epoch` | `u16` little-endian; endpoint-change generation. |
| `10..18` | 8 | `nonce` | `u64` little-endian; strictly increasing per `(domain,node_id)`. |
| `18..34` | 16 | `node_id` | Leaf certificate node ID. |
| `34..50` | 16 | `domain` | 16-byte domain hash; first part of the full certificate reference. |
| `50..66` | 16 | `res_class` | NUL-padded printable ASCII text, 1..16 bytes; no `/`, `.` or `..`. |
| `66..82` | 16 | `res_instance` | Same text rules. |
| `82..98` | 16 | `issuer_id` | Nonzero leaf issuing issuer ID; second part of the certificate reference. |
| `98..106` | 8 | `serial` | Full-width `u64` little-endian, nonzero leaf serial. |
| `106` | 1 | `hop_limit` | Default `4`; signed and unchanged by relays. |
| `107` | 1 | `addr_family` | `4`, `6`, or `9` accepted by the codec; discovery dials only `4` or `6` with a nonzero port. |
| `108..110` | 2 | `port` | `u16` little-endian. |
| `110..126` | 16 | `net_addr` | IPv6 native or IPv4-mapped IPv6. |
| `126..130` | 4 | `frame_bytes` | Total frame length including header, set, and signature. |
| `130..136` | 6 | `reserved` | Must be zero. |
| `136..frame_bytes-64` | variable | `req_groups` | Exactly one canonical `R9IDSET\0` frame. |
| `frame_bytes-64..frame_bytes` | 64 | `signature` | Strict Ed25519 signature over bytes `0..frame_bytes-64` with label `r9 mesh beacon sig\0`. |

The fixed header is 136 bytes and the signature is 64 bytes. The minimum set is the canonical empty 32-byte frame, so the minimum frame is 232 bytes. The maximum `req_groups` set is **984 bytes** under `BEACON_SET_LIMITS` (`bytes: 984`, `buckets: 52`, `containers: 94`, `members: 1,048,576`, `charge: 16,384`), giving a maximum frame of **1,184 bytes** and a maximum TBS of **1,120 bytes**. The codec rejects frames shorter than 232 or longer than 1,184, sets shorter than 32 or longer than 984, header/frame length mismatches, nonzero reserved bytes, noncanonical or malformed `R9IDSET\0` frames, invalid text, unknown address families, zero node/domain/issuer/serial, and every malformed bit-flip case. It never truncates, hashes, or substitutes a low-bit mask.

The configured or received `req_groups` set is service metadata signed by the emitting node. The empty canonical set means no group requirement. A caller passes the discovery pre-filter when `req_groups` is empty or `req_groups ⊆ caller_granted_groups` using full-width `IdSet64` membership; the same predicate is used by `migctl`. This is only a pre-filter: it never grants service access. An oversized configured requirement fails beacon emission closed. A valid credential may carry a granted set larger than 984 bytes (up to the credential's `GROUP_LIMITS`); that set remains full-width in the verified credential and is never placed in a beacon or shrunk to fit.

### Signing key binding, custody, and verification

The canonical `R9MC` leaf certificate binds the node's Ed25519 beacon signing public key directly in its issuer-signed body at bytes `144..176` for `NODE` and `NODE|USER` roles. Authority certificates keep the authority layout and are never beacon leaves. There is no unsigned signing key in a beacon, no separate unsigned binding record, and no X25519-to-Ed25519 derivation. The beacon carries only the complete leaf certificate reference `(domain, issuer_id, serial:u64)` and node ID; a verifier obtains the signing key only from the verified leaf certificate.

Factotum generates independent X25519 transport and Ed25519 beacon seeds from its CSPRNG for a canonical `key proto=mesh_id`. Public attributes are `pub=` and `sign=`; private attributes are masked as `!priv?` and `!sign?` in `/mnt/factotum/ctl`. Installing a certificate (`cert=`) requires the pending key's `pub=` and `sign=` to match certificate bytes `80..112` and `144..176` and verifies the chain, pinned root, fresh CRL, and epoch; a mismatch refuses install and leaves the existing identity intact. The only persistent secret copy is the canonical protected Factotum vault/profile payload, with its digest-named companion credential verified at unlock. Seeds never enter Nix, command arguments, logs, public companions, enrollment files, or RPC replies, and transient copies are zeroized.

`start proto=mesh_beacon_sign dom=<domain>` accepts one canonical TBS (136-byte header plus a 32..=984-byte set, i.e. `168..=1120` bytes) within the 4096-byte Factotum RPC boundary, validates its complete structure, requires the domain to match, and selects exactly one enabled certified `mesh_id` for that domain whose leaf reference and node ID match the TBS and whose stored `!sign` matches the certificate-bound key. It re-verifies the local credential chain, root pin, fresh CRL, and epoch before signing. There is no `!priv` fallback and no generic signing oracle. The reply is `ok done <64-byte signature>`.

`start proto=mesh_beacon_verify dom=<domain>` validates the frame encoding and bounds, requires the frame's domain to equal the expected independently configured domain, resolves the exact stored canonical credential by full leaf reference and node ID (Factotum peer credentials or `/n/dom/<dom>/peers/<node>.cred`), and verifies the leaf and optional authority parent, group ceiling, both full certificate references in the fresh CRL, named-UID revocation for `NODE|USER`, validity epoch/floor, and signature under the certificate-bound key. The reply is `ok done ok`, `ok done revoked`, or `ok done bad`. Missing or stale CRL, missing trust pin, missing credential, unknown or wrong domain, and signature or syntax failure are `bad`; `revoked` means a validly signed frame whose leaf or parent reference, named UID, or validity floor is revoked or failed. Fresh CRL admission rechecks every cached peer's leaf reference, parent reference, and UID.

Beacon signing-key rotation requires a new certificate with a new issuer-local serial and a verified enrollment proof of possession; old and new references are independent for the same node ID. Nonce/replay state is keyed by `(domain, node_id)` across rotation. A credential or leaf-reference change requires a fresh canonical Noise authentication ceremony; it never mutates an existing authenticated channel. Endpoint roaming alone may rebind a mount.

### Operator example

Start an exporter and a client in separate r9 namespaces after their canonical credentials and Factotum trust state are provisioned:

```rc
# Exporter: GPU service on port 564 requiring full-width GID 4; identity comes
# from the enabled canonical mesh_id credential for lab.r9.
beacon -r gpu:compute -p 564 -g 4 -d lab.r9 -h 4 &

# Client: mount id 1; node, domain, and granted groups come from the verified
# local credential (there is no CLI group mask).
discover -d lab.r9 -m 1 -P discover &

# Inspect the authenticated service and its metadata.
ls /srv
cat /n/dom/lab.r9/services/gpu/compute/<32-lowercase-node-hex>
cat /n/dom/lab.r9/services/gpu/compute/<32-lowercase-node-hex>.status
```

The complete command grammar is:

```text
beacon [-r class:instance] [-p port] [-g gid]... [--req-groups hex]
       [-d domain] [-h hop_limit] [--node hex --issuer hex --serial u64]
discover [-d domain] [-m mount_id] [-p port] [-f factotum_rpc]
         [-P profile] [--unhealthy-after seconds] [--dead-after seconds]
```

`-g` is repeatable and takes canonical decimal GIDs; `--req-groups` takes lowercase hex of one exact canonical `R9IDSET\0` frame and cannot be combined with `-g`. `--node`, `--issuer`, and `--serial` must be given together and must match the certified credential if one is present. Removed mask and narrow-serial options fail explicitly. Beacon defaults are class `gpu`, instance `compute`, port `564`, empty `req_groups`, domain `mesh`, and hop limit `4`. `discover` defaults are domain `mesh`, mount id `1`, discovery port `9999`, RPC `/mnt/factotum/rpc`, and profile `discover`.

`discover` derives its local node ID and granted groups from the verified local credential in `/mnt/factotum/ctl` (full `cred=` bytes or a digest-named credential under `/n/dom/<dom>/peers`). It reads the root pin from `key proto=mesh_ca dom=<dom> issuer=<32hex> kid=<u16> pub=<64hex>` and the CRL path from `key proto=mesh_crl dom=<dom> path=<path>`, defaulting to `/n/dom/<dom>/revoked.roar`. If the root pin or CRL is missing or invalid, the local granted set is empty (only empty `req_groups` pre-filters pass) and CRL refresh is disabled; if only the local credential is missing or invalid, the local set is empty while the CRL watch remains active when pin/CRL loaded. Post-authentication authorization is still required.

### Discovery sequence

This is the canonical discovery flow. Host tests cover validation, health, roaming, and revocation; the two-guest gate scripts are described under [Venue boundaries](#venue-boundaries).

```mermaid
sequenceDiagram
    participant B as beacon
    participant F as factotum
    participant D as discover
    participant S as Service exporter
    participant N as Namespace
    B->>F: mesh_beacon_sign(canonical TBS, dom)
    F->>F: verify single matching certified mesh_id, !sign, fresh chain/CRL
    F-->>B: Ed25519 signature
    B->>D: signed MeshBeacon frame (232..1184 bytes)
    D->>F: mesh_beacon_verify(frame, dom)
    F->>F: verify stored credential, chain, full refs, UID, fresh CRL, signature
    F-->>D: ok, revoked, or bad
    D->>D: domain, family, replay (domain,node), req_groups subset
    D->>S: canonical Noise dial and capability grant
    S-->>D: authenticated channel and grant
    D->>N: post fd as /srv/node_class_instance
    D->>N: write /n/dom/dom/services/... and .status
    Note over D,N: Only now is the peer Healthy
    alt endpoint changes
        B->>D: newer signed beacon at new address
        D->>N: rebind mount id to a new TCP fd
    else no valid beacon for 30 s
        D->>N: Unhealthy, replica down, channel retained
    else no valid beacon for 330 s
        D->>N: prune /srv and /n/dom, close channel, zeroize grant
    end
```

### Health, reaping, and rebind

At `meshscale=1`, beacon emission is every 5 seconds, unhealthy silence is 30 seconds, dead silence is 330 seconds, and the relay duplicate window and nonce TTL are 60 seconds. `meshscale` is clamped to `1..=1000` and divides those intervals, with small minimums; `--unhealthy-after` and `--dead-after` can override the health thresholds as long as dead is greater than unhealthy.

| State | Behavior |
|---|---|
| **Healthy** | A verified beacon has completed canonical Noise authentication and a grant is stored. `/srv` and `/n/dom` entries exist and the mount replica is up. |
| **Unhealthy** | At the threshold, status changes and the replica is marked down. The channel remains open and probes are emitted; a later valid beacon restores health without a new discovery identity ceremony. |
| **Dead** | `/srv` and `/n/dom` entries are removed, the replica is marked down, channels for that node ID are closed, and cached grants are zeroized. |
| **Revoked** | A full revoked reference (leaf or parent), named UID, or failed freshness/floor check prunes immediately. |
| **Roamed** | A newer signed beacon with a changed endpoint issues `rebind <mount_id> <fd>` to `/dev/mnt/ctl` or `#m/ctl`. |

The userspace rebind path opens a TCP connection and hands its descriptor to the mount driver, which replaces the mount transport using the recorded protected profile while keeping the mount, fids, and credential identity. Describe that accurately as a mount transport rebind for the same credential, not as a fresh discovery identity/authentication ceremony or a credential change.

Relay forwarding is bounded. The duplicate cache is keyed by `(domain, node_id, nonce)` with a 60-second/meshscale TTL and at most 16,384 entries; pruning happens before insertion and a full cache refuses new entries. A relay re-emits the exact complete signed frame bytes unchanged, never editing, re-signing, truncating, or regenerating signed bytes, and checks signed `hop_limit` (zero means no relay). Overlay forwarding uses the 40-byte outer shim `MeshRouteHeader`: `payload_len` must equal the exact beacon frame length, and the relay decrements only the outer shim `hop_limit` (checked subtraction, dropped at zero), leaving the signed frame and signed `hop_limit` unchanged. UDP receive buffers are `52 + 1184 + 1 = 1237` bytes and overlay receive buffers are `40 + 1184 = 1224` bytes; oversized or truncated datagrams are rejected before parsing. The shell's UDP carrier forwards exact frames; multi-hop overlay forwarding is covered at the state-machine/action level and is not claimed as live multi-hop evidence.

### Revocation refresh

`discover` watches the CRL path once per second. When the file digest or modification time changes, it re-verifies the complete canonical `R9CRL\0\0\0` image under the pinned root with the source publication time, admits it through `CrlState` (refusing sequence/epoch/floor rollback and same-sequence conflicts), and immediately rechecks every cached peer against its leaf reference, optional parent reference, named UID, and domain. Any failure prunes `/srv` and `/n/dom` entries, marks health down, closes the channel, and zeroizes the grant; an unreadable or invalid replacement is reported and leaves the previously admitted fresh view in force until it becomes stale, at which point fresh checks fail closed.

### Service projection

`discover` uses a 32-lowercase-hex node ID and validated printable class/instance text:

```text
/srv/<node_hex>_<class>_<instance>
/n/dom/<dom>/services/<class>/<instance>/<node_hex>
/n/dom/<dom>/services/<class>/<instance>/<node_hex>.status
```

The `/srv` object is an authenticated file descriptor posted through `#s`. The `/n/dom` object is text metadata with exact fields `node=`, `domain=`, `issuer=`, `serial=`, optional `parent_issuer=`/`parent_serial=`, `cred=` (BLAKE3 digest of the exact stored credential), `req_groups=` (lowercase hex of the exact canonical `R9IDSET\0` frame), `endpoint=`, and `status=`. The sibling `.status` file contains `healthy route=direct`, or `unhealthy silence=<n>s`; health changes also write `health <replica> up|down` to the mount control file. These projections are not interchangeable and neither is the domain's certificate/credential directory.

Implementation: [`crypto/src/beacon.rs`](../../crypto/src/beacon.rs), [`beacon/src/lib.rs`](../../sys/src/libstd_r9/examples/beacon/src/lib.rs), [`beacon/src/main.rs`](../../sys/src/libstd_r9/examples/beacon/src/main.rs), [`discover/src/lib.rs`](../../sys/src/libstd_r9/examples/discover/src/lib.rs), and [`discover/src/main.rs`](../../sys/src/libstd_r9/examples/discover/src/main.rs).

## Canonical enrollment

Enrollment exchanges a public `R9ENROL\0` bundle and an `R9QR\0` invitation over either an offline file-plus-verification-QR path or an online ticket/claim path. In both paths the private keys are generated and retained locally by the client; only public keys and the device's proof of possession are sent to the authority or gateway. The six-digit SAS is a keyed-BLAKE3 check over the exact QR bytes (key = first 9 bytes of `r9 qr sas` followed by 23 zero bytes, reduced modulo 1,000,000) and is compared out of band. The canonical trust snapshot record supplied independently to the producer or verifier has seven whitespace-separated fields in order: domain name, issuer ID (32 hex), root KID (decimal), root Ed25519 public key (64 hex), epoch floor (decimal), published Unix time (decimal), and BLAKE3 digest of the exact CRL bytes (64 hex). The binary CRL is the exact canonical `R9CRL\0\0\0` image pinned by that record; never synthesize the record from transferred inputs.

### Invitation forms

`domctl invite` renders invitations from already issued canonical credentials and a trusted snapshot. It does not sign certificates, register a ticket, or provision an identity.

| Mode | Command | Network behavior | Proof requirement |
|---|---|---|---|
| **Offline** | `domctl invite offline TRUST CRL USER_CRED GATEWAY_CRED DIAL OUT [--uri-only]` | Writes one exact `R9ENROL\0` file to `OUT` and renders one `R9QR\0` kind-2 verification QR (or the `r9enroll://` URI with `--uri-only`) plus `domain=... sas=......` on status output. | No online claim; the verifier checks the file commitment, pinned root, full chains, fresh CRL, current epoch, pending key, and SAS. |
| **Online ticket** | `domctl invite ticket TRUST CRL GATEWAY_CRED DIAL ENDPOINT` | Reads exactly one 32-byte nonzero invitation token from stdin and renders one sensitive kind-1 QR; it does not create a ticket file or register the ticket. | Claim request, canonical bundle verification, and then gateway proof of possession over an authenticated Noise session. |

Both URI forms are sensitive invitations. Offline files contain the signed credentials (and an online bundle may carry a wrapped domain PSK); online URIs are bearer invitations. Display them only on explicit request, warn the user, protect invitation files with restrictive permissions, and never put secrets in logs, screenshots, command arguments, or shared text. The URI prefix is `r9enroll://` followed by unpadded base64url of the exact QR bytes; the maximum URI length is 666 bytes and the maximum raw QR payload is 491 bytes. The parser rejects padding, non-alphabet characters, noncanonical trailing bits, trailing bytes, and the older versioned URI prefixes.

### Offline file plus verification QR

The offline transfer is one exact `R9ENROL\0` file plus a separate trusted `R9QR\0` kind-2 verification QR whose body carries the exact file byte length and `BLAKE3("r9 enrollment file\0" || exact_file_bytes)`. The bundle header is 96 bytes:

| Offset | Size | Field | Rule |
|---:|---:|---|---|
| `0..8` | 8 | magic | `R9ENROL\0`. |
| `8..12` | 4 | `total` | Exact total bytes; no trailing bytes. |
| `12..14` | 2 | flags | `0` or bit 0 `1` (wrapped PSK present). |
| `14..16` | 2 | `root_kid` | Nonzero. |
| `16..18` | 2 | `epoch` | Nonzero. |
| `18..20` | 2 | `proof_ttl_secs` | Proof TTL for online tickets; zero for offline files. |
| `20..24` | 4 | `user_cred_len` | Exact user credential length. |
| `24..28` | 4 | `gateway_cred_len` | Exact gateway credential length. |
| `28..32` | 4 | reserved | Zero. |
| `32..48` | 16 | `domain` | Domain hash; must match the QR domain. |
| `48..64` | 16 | `root_issuer` | Nonzero root issuer ID. |
| `64..96` | 32 | `root_ed25519_pub` | Nonzero root key. |
| `96..` | | body | User `R9CRED\0\0`, gateway `R9CRED\0\0`, then optional 32-byte wrapped PSK iff flag bit 0. |

Credential lengths are `304..=65,808` (direct) or `592..=131,600` (delegated), parsed from each credential's own header/count. Minimum bundle length is 704 bytes and maximum is 263,328 bytes (`96 + 2×131,600 + 32`). The user leaf must be a named user and the gateway leaf must be `NODE`; both chains' signer tuple must equal the header root pin. The wrapped field is ciphertext only (`wrap_psk` XORs with keyed BLAKE3 under `r9 enroll psk` and the static X25519 key); plaintext PSK never appears in a public bundle. Trust the independently provisioned enrollment anchor, never a root supplied only by the file.

The offline client flow is:

1. `auth/enroll` creates a pending canonical `mesh_id` key inside Factotum with `auth/enroll -k <domain>` (or `-f` to force replacement of a pending key) and prints only its public X25519 half. Factotum's keygen also creates the independent Ed25519 beacon seed and advertises the pending `pub=` and `sign=` public values in `/mnt/factotum/ctl`; give the issuer the client's `pub=` and, when the client will sign beacons, `sign=` (for example with `meshsetup invite --sign-pub`).
2. The authority issues the user and node-only gateway credentials and renders the offline file/QR with `domctl invite offline ...` or `meshsetup invite --pubkey ... --bundle-out ... --uri/--show-qr`.
3. The client imports the exact file once with `auth/enroll stage TRUST CRL PENDING_PUB_HEX SCAN_FILE BUNDLE NEW_DIR`: it reads the QR URI from `SCAN_FILE`, reads the bundle once, checks declared length and digest before import (rejecting on retry too), compares the six-digit SAS entered on stdin, verifies the pinned root, both chains, fresh CRL, epoch, pending public keys, and SAS, and writes the two public credential companions named by their BLAKE3 digests plus a final `ready` marker into the new directory `NEW_DIR`. Cancellation or any mismatch leaves existing identity state untouched. `NEW_DIR` must not exist; staged data is public material only and is never the authority for bytes or keys.
4. Protected provisioning rechecks the staged selection against the protected vault's current trust view and then atomically installs the identity; see [Vaults and private-key custody](#vaults-and-private-key-custody). Desktop clients perform the same offline import directly with `r9term-desktop enroll` (below), and guided joined nodes perform it with `meshsetup join --offline-bundle ... --qr ... --sas ...`.

The canonical offline producer never includes a plaintext PSK. Offline desktop and Android profiles therefore carry an all-zero PSK field and no online ticket token; desktop offline enrollment rejects online tickets. Online claims carry a wrapped PSK for the one-time token and pending key.

### Online claim and proof of possession

The online flow uses a kind-1 QR containing the gateway binding, one-time token, gateway dial string, and enrollment endpoint. Stage a ticket record under the invites directory and run the canonical claim/PoP service:

```sh
enrollsrv serve \
  addr=0.0.0.0:5640 dom=lab.r9 \
  ca_priv=/adm/keys/lab.r9.ca ca_kid=1 \
  trust=/adm/enroll/trust crl=/n/dom/lab.r9/revoked.roar \
  gateway_cred=/n/dom/lab.r9/peers/<gateway-node>.cred \
  invites_dir=/adm/invites owner_dir=/adm/enroll/owner \
  ticketbook_dir=/adm/enroll/tickets \
  publication_dir=/n/authority/public ledger_dir=/adm/enroll/ledger \
  witness_dir=/adm/enroll/witness \
  pop_notify_key=/adm/keys/pop.notify pop_ttl=120 \
  psk=/n/dom/lab.r9/dom.psk
```

The service verifies the trusted snapshot, pinned root, gateway credential, CRL/epoch, ledger, independent witness ledger, publication store, and durable owner/ticket-book state at startup; missing, corrupt, or fenced state refuses service instead of resetting. `enrollsrv` accepts `name=value` arguments (its usage is printed on an unknown subcommand; defaults include `addr=0.0.0.0:5640`, `ca_kid=1`, `issuer_kid=ca_kid`, `lifetime=100`, `pop_ttl=120`, and `capacity=1024`). `issuer_kid` must equal `ca_kid` because canonical serving signs with the pinned root issuer key. `enrollsrv provision-route TRUST CRL RECEIPT WITNESS_PUB_HEX GATEWAY_CRED GATEWAY_PUB_HEX NEW_GATEWAY_DIR NEW_AUTHORITY_DIR` provisions the canonical expiry route once and prints its commitment.

The invitee runs `auth/enroll -r user -u alice -c <crl> -v <vault> <ticket-qr>` (or `-m`/`-e` to choose a mounted or TCP enrollment endpoint). Its Factotum creates a pending canonical key and sends the fixed 80-byte claim request:

```text
ticket_id[16] || static_x25519_pub[32] || Keyed_BLAKE3(one_time_token, static_x25519_pub)[32]
```

`ticket_id` is `BLAKE3("r9 invite id" || one_time_token)[0..16]`. `enrollsrv` atomically renames `<ticket_id>.ticket` to `.claiming` so exactly one claimer wins, verifies expiry, ticket ID, MAC, domain, role, and groups, consumes the ticket durably in the ticket book, reserves and persists a serial in the issuer ledger with an independent ledger witness, and scrubs/removes the ticket regardless of outcome. The returned `R9ENROL\0` bundle carries the user leaf, node-only gateway credential, epoch, and optionally the 32-byte wrapped PSK. The client verifies the bundle against the invitation anchor, its independently trusted CRL snapshot, current epoch, pending key, and role, then installs the trust anchor/CRL path, domain PSK, gateway peer, and canonical `R9CRED\0\0` credential into Factotum.

The service's `/mnt/enroll` 9P namespace exposes `/claim` (write the 80-byte request, read the bundle) and `/pop` (write-only 100-byte `R9POP\0\0\0` confirmation). The listener itself is a plain 9P service; the one-time ticket MAC is the claim credential, so restrict the service path and network exposure accordingly. There is no claim request signature beyond the ticket MAC; the subsequent gateway Noise handshake authenticates the issued key.

After installing the credential, the client dials the gateway and performs a canonical Noise exchange with raw service `enroll/pop` and user `enroll`. The gateway runs `auth/enroll -p dom notifykey` (with `-s /mnt/enroll/pop` or `tcp!host!port` or another mounted PoP file) using its own protected Factotum profile; it verifies the client's canonical credential and grant, computes the 100-byte confirmation with `R9POP\0\0\0` under `r9 pop confirm\0` and the shared gateway notification key, submits it to `/pop`, and sends Message 2 only after the service accepts it. The claim's pending state becomes active only after a valid confirmation; expiry moves pending entries to awaiting revocation for an authority-side CRL update, and fresh CRL reconciliation drops revoked members. Membership state is durable in `R9CLAIM\0` state (keyed MAC, previous-digit fencing, atomic rename), ticket consumption markers are durable, and expiry uses canonical `R9EXPR\0\0` authenticated batches; there is no background timer in the namespace handler—operators/authority tooling invoke expiry/reconciliation explicitly.

### Enrollment and PoP sequence

This is the canonical online flow. Host tests exercise the codecs, durable owner, claim namespace, and PoP protocol; guest and physical enrollment-server venues are not claimed.

```mermaid
sequenceDiagram
    participant Op as Authority operator
    participant C as Invitee Factotum / auth/enroll
    participant E as enrollsrv
    participant G as Gateway auth/enroll -p
    participant V as Protected vault
    Op->>E: stage one-time ticket and trust/ledger/witness config
    Op->>C: sensitive r9enroll:// online ticket QR
    C->>C: generate pending X25519 key internally
    C->>E: 80-byte claim to /claim
    E->>E: redeem ticket, verify MAC, sign credential, persist durable state
    E-->>C: R9ENROL\0 leaf + gateway + wrapped PSK
    C->>C: verify pin, chains, role, pending key, CRL, epoch
    C->>G: canonical Noise raw service enroll/pop
    G->>G: verify credential and grant
    G->>E: 100-byte R9POP\0\0\0 confirmation to /pop
    E-->>G: member becomes active
    G-->>C: Message 2 after confirmation accepted
    C->>V: install identity and seal canonical vault/profile
```

### Desktop and Android canonical profiles

`r9term-desktop enroll --name <profile>` generates or reuses a local X25519 static secret and prints only its public key, then accepts a canonical `r9enroll://` offline verification QR (pasted or via `--qr-file`; camera input is not required) and the matching exact offline file (`--bundle`; interactive prompt otherwise). Non-interactive flags are `--user`, `--domain`, `--bundle`, `--qr-file`, `--sas <six digits>`, `--epoch`, `--no-connect`, and window dimensions. Online tickets are rejected by desktop offline enrollment. The profile is saved atomically under `$R9TERM_CONFIG_DIR` or the platform config directory (`profiles/<name>/`, directories `0700`, files `0600`):

- `client.key` — raw 32-byte X25519 static secret, never rotated on reconnect;
- `enrollment` — exactly these unique lines: `domain=`, `user=`, `endpoint=`, `root_kid=`, `root_issuer=` (32 lowercase hex), `root_ed25519_pub=` (64 lowercase hex), `observed_epoch=`, `user_cred=` (64 lowercase hex digest), `gateway_cred=` (64 lowercase hex digest), `psk=` (64 lowercase hex), `server_pub=` (64 lowercase hex);
- `<digest>` — exact canonical `R9CRED\0\0` credential companion bytes named by lowercase hex BLAKE3 digest; load verifies the digest, `client.key` binding, credential pair signature/validity/ceilings under the root anchor, and domain/endpoint/user consistency. Desktop/Android offline profiles carry no local CRL snapshot; live CRL/publication enforcement happens on the canonical server session.

Old profiles with a version line or older certificate fields are rejected without migration. `r9term-desktop connect --name <profile>` (or `--enrolled-profile <profile>`) reconnects with the saved identity without rotating keys; `--profile <name> --factotum-rpc <absolute path>` selects the canonical protected Factotum profile path and requires a dedicated remote session. Legacy pinned flags and old profile selectors are rejected, and there is no empty-certificate fallback. Android uses canonical SharedPreferences keys `domain`, `endpoint`, `user`, `root_kid`, `root_issuer`, `root_ed25519_pub`, `observed_epoch`, `user_cred_digest`, `gateway_cred_digest`, `sealed_key` (Keystore-sealed local private key, base64), and `epoch`; credentials live in app-private files named by digest, never hex-expanded into preferences; the managed-profile restriction key is `r9_profile`; and the QR screen text is `Scan an r9enroll:// invitation`. Older preference layouts and selectors are rejected. Android Kotlin is not host-compiled in the cutover record, and physical-device/camera runs remain pending.

## Vaults and private-key custody

Canonical `auth/enroll` and guided provisioning protect identities in a canonical `R9VAULT\0` vault:

- Vault header is **53 bytes**: magic `R9VAULT\0`, KDF id `1` (Argon2id v0x13), `m_kib`, `t`, `p`, 16-byte salt, 12-byte ChaCha20 nonce, and 4-byte ciphertext length; followed by ciphertext and a 32-byte keyed-BLAKE3 tag. Plaintext is capped at 65,536 bytes; new vaults use `{19456, 2, 1}`; open limits are `m_kib ≤ 262144`, `t ≤ 16`, `p ≤ 8`. HKDF-SHA256 labels are `r9 vault\0` (extract), `r9 vault encryption\0`, and `r9 vault authentication\0`; encrypt-then-MAC, tag verified before decrypt. Older vault magics/versions/labels and bad tags/bounds fail closed.
- The canonical protected profile payload is one LF-terminated line with exactly nine space-separated words: `key proto=mesh_id dom=<domain> uid=<uid> issuer=<32hex> serial=<serial> cred=<digest> !priv=<64hex> !sign=<64hex>`. The `cred` field is the lowercase hex BLAKE3 digest of the exact companion file named by that digest in the same directory; the companion contains exactly one canonical `R9CRED\0\0` envelope. `dom` is 1..255 bytes of `[A-Za-z0-9._-]`; `uid` and `serial` are canonical nonzero decimal; `issuer` is 32 lowercase hex; `!priv` is the X25519 static seed and `!sign` is the independent Ed25519 beacon seed (both 64 lowercase hex, nonzero, distinct).
- Unlock derives the public keys from the stored seeds, reads the companion by exact digest, parses the canonical credential, verifies chain under the pinned root and fresh CRL at the current epoch, and requires the credential principal and leaf reference match the profile line. Any mismatch refuses unlock and leaves the existing resident identity intact. Provisioning writes the companion to a mode-`0400` temp file, syncs, hard-links it to the digest name only if absent or byte-identical, re-verifies the slot, seals the vault to a mode-`0600` temp file, checks cancellation/held directory identity, then renames the vault last and syncs the directory. Failure or cancellation leaves the existing vault and identity intact.
- Node default vault is `/adm/keys/<dom>.vault`; user default vault is `/usr/<user>/lib/mesh.vault`; `-v path` selects another vault and `-n` keeps the identity only in Factotum's memory. Passphrases are read from the console/password file/stdin, never command arguments; `meshsetup` additionally seals first-user/Wi-Fi secrets into the user vault. The first console username/password and the mesh domain PSK are distinct credentials.

The vault/profile envelope is a clean pre-beta break: older vaults, profiles, companions, and protected payloads are rejected and must be re-provisioned from empty state. There is no conversion or reset-on-missing behavior.

## Desktop and Android profile custody

The desktop enrolled profile is a distinct local profile store (described above), not the Factotum `R9VAULT\0` format; it stores its own `client.key`, canonical enrollment text, and digest-named credential companions with the same `0700`/`0600` custody and no implicit rotation. Guided `meshsetup` and Factotum use the canonical `R9VAULT\0` vault. Neither path ever prints a private key or PSK as text; errors, debug output, status files, invitation metadata, Nix expressions, and process arguments redact or omit secrets.

## Venue boundaries

Discovery fixtures live under `gates/mesh/discovery-fixtures/` and are generated by `gates/mesh/discovery-fixtures.sh` using the host fixture provisioner in `sys/src/libstd_r9/examples/migctl/examples/mesh_fixture.rs`: canonical root pin `ca.line`, `dom.psk`, node IDs, `R9CRL\0\0\0` lists, `R9CRED\0\0` leaf credentials, full-width `mig/*` descriptors and `srv/*.status` files, and golden `MeshBeacon` vectors (`golden-signer.hex`, `golden-req-groups.hex`, `golden-tbs.hex`, `golden-beacon.hex`). The scripts `nix/gates/mesh-discovery-a64.sh` and `nix/gates/mesh-discovery-x64.sh` drive two QEMU guests over a stream link with `gates/mesh/two-vm-discovery.expect` and its `discovery-a.tail`/`discovery-b.tail` roles; the updated assertions check `/srv`, `/n/dom`, health transitions, roaming rebind, and canonical CRL prune.

Those live gate scripts are **not** evidence of a canonical pass: their own comments state that the live gate still requires Factotum protected-profile/pending `mesh_id` installation and guest-side CRL staging outside the fixture script before it can pass, and they have not been rerun for this cutover. The host suites are the current evidence:

| Area | Implementation | Host evidence | Other venues and limits |
|---|---|---|---|
| Beacon and discovery | `crypto::beacon`, `beacon`, `discover`, Factotum sign/verify | Crypto beacon integration tests (11); beacon crate 15 unit + 6 integration; discover 20 lib + 5 main; Factotum canonical sign/verify and profile tests passed in the cutover record. Coverage includes min/ordinary/max frames, every-bit tamper, old-encoding rejection, full reference binding, subset admission, replay, health, roaming, relay exact bytes, and CRL prune. | Two-guest QEMU discovery gate scripts exist on aarch64/x86_64 but have not been rerun against canonical artifacts and remain pending. Multi-hop overlay forwarding, minimega topologies, and physical radio evidence are not established. |
| Invitations and enrollment | `domctl invite`, `auth/enroll`, `auth/enroll stage`, `enrollsrv`, `r9-enroll`, Factotum vault/profile | Host suites in the cutover record: `domctl` invite/QR tests, `enroll` 5 lib + 10 offline integration, `enrollsrv` 7 lib + 9 issue tests, Factotum vault/profile tests, and `r9-nixcfg`/meshsetup suites. Coverage includes exact file/QR/SAS verification, expiry/rotation/revocation, durable state, proof-of-possession, and old-format rejection. | No production enrollment-server venue, Android device, or physical venue is claimed. Online client profile selection and host cross-target packaging remain tracked integration work; Android Kotlin was not host-compiled. |
| Guided provisioning | `meshsetup` create/show/invite/verify/activate/join | 3 lib + 1 CLI + 8 provisioning tests passed in the cutover record, including idempotence, secret redaction, restrictive modes, runtime projection, join without local CA, and legacy-state rejection. | Bare-metal Raspberry Pi and macOS/Linux desktop runs are hardware-pending (see [installer acceptance](../installer/acceptance.md)). |
| Desktop/Android enrollment | `r9term-proto::enrollment`, `r9term-desktop`, `r9term-android-ffi` + Kotlin | Workspace suites passed in the cutover record: protocol unit/integration, desktop unit/enrolled/enrolled_cpusrv, Android FFI host tests. | Camera/physical Android device and real desktop-to-Pi runs are not claimed; see [Mesh enrollment and r9term](../installer/mesh-enrollment-and-r9term.md). |

Supporting rationale and frozen bytes are recorded in the [canonical mesh and RBAC contract](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md) and [cutover execution record](../../.planning/CANONICAL-MESH-RBAC-EXECUTION.md). Historical design records such as [`domctl-qr-invite-design.md`](../domctl-qr-invite-design.md) and [`enrollsrv-claim-responder-design.md`](../enrollsrv-claim-responder-design.md) explain earlier rationale but are not current command or wire specifications.
