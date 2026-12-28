# Discovery and enrollment

> **Status:** Current implementation; legacy discovery and enrollment are distinct from the opt-in v2 flows.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** Signed service beacons, discovery health and namespace projection, invitations, claim/PoP enrollment, and vault handling. Domain administration is in [Mesh domains and domctl](domains-and-domctl.md); remote CPU sessions are in [CPU service](cpu-service.md).

The legacy path uses `MeshBeaconV1`, `R9QR1` invitations, `R9EB1` bundles, `R9PP` proof records, and `R9VAULT` key stores. V2 uses versioned credentials, `R9ENROL2`, `R9POP002`, and protected vault companions. These are separate profiles, not different spellings of one wire format; see [Identity and credential formats](identity-and-credential-formats.md).

## Signed service discovery

`beacon` obtains its legacy `mesh_id` from `/mnt/factotum/ctl`, signs the 144-byte body of a fixed 208-byte `MeshBeaconV1` through `proto=mesh_beacon_sign`, and emits it to IPv6 link-local, IPv4, and IPv6 site multicast groups plus any writable `/net/mesh/*/data` endpoints. `discover` validates the frame through `proto=mesh_beacon_verify`, applies domain, replay, CRL, address-family, and group checks, then dials the service with the legacy Noise handshake.

The signing key is `!sign` on `mesh_id`, falling back to `!priv`. Verification needs a matching `mesh_peer` with `sign=` or `pub=`; when that peer carries `cert=`, factotum also checks the certificate's NodeId, serial, domain, role, validity, and CRL state. A signature alone is therefore not a service authorization decision.

### Operator example

Start an exporter and a client in separate r9 namespaces after loading their legacy factotum keys:

```rc
# Exporter: GPU service on port 564, certificate serial 101, group bit 0x4.
beacon -r gpu:compute -p 564 -g 0x4 -s 101 -d lab.r9 -h 4 &

# Client: mount id 1, local caller groups 0x4.
discover -d lab.r9 -m 1 -g 0x4 &

# Inspect the authenticated service and its metadata.
ls /srv
cat /n/dom/lab.r9/services/gpu/compute/<32-lowercase-node-hex>
cat /n/dom/lab.r9/services/gpu/compute/<32-lowercase-node-hex>.status
```

The complete beacon grammar is:

```text
beacon [-r class:instance] [-p port] [-g group_mask] [-s cert_serial]
       [-d domain] [-h hop_limit]
```

`discover` accepts `-d domain`, `-m mount_id`, `-g caller_groups`, `-p discovery_port`, and `-f factotum_rpc`. Defaults are domain `mesh`, discovery port `9999`, mount id 1, groups 0, and `/mnt/factotum/rpc`. Beacon defaults are `gpu:compute`, port 564, groups 0, serial 0, domain `mesh`, and hop limit 4. Set the real certificate serial rather than relying on serial 0 in a deployed domain.

A nonzero beacon `req_group` admits a caller when **any** bit overlaps: `(caller_groups & req_group) != 0`. Zero is open. This discovery predicate differs from `cpusrv`, which requires every bit in its configured service mask.

### Discovery sequence

This is the **current legacy implementation**. The direct two-guest gates exercise authentication, projection, health, reaping, roaming, and revocation; they do not prove arbitrary multi-hop relay topologies.

```mermaid
sequenceDiagram
    participant B as beacon
    participant F as factotum
    participant D as discover
    participant S as Service exporter
    participant N as Namespace
    B->>F: mesh_beacon_sign(144-byte TBS)
    F-->>B: Ed25519 signature
    B->>D: 208-byte signed MeshBeaconV1
    D->>F: mesh_beacon_verify(frame, node)
    F-->>D: ok, revoked, or bad
    D->>D: domain, family, nonce, group checks
    D->>S: TCP dial plus Noise_IKpsk2 bootstrap
    S-->>D: authenticated channel and capability grant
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

At `meshscale=1`, beacon interval is 5 seconds, unhealthy silence is 30 seconds, dead silence is 330 seconds, and the relay duplicate window is 60 seconds. `meshscale` is clamped to 1–1000 and divides those intervals, with small minimums. Tests commonly use `meshscale=10` to accelerate the same state machine.

| State | Behavior |
|---|---|
| **Healthy** | A verified beacon has completed authentication. `/srv` and `/n/dom` exist and the mount replica is up. |
| **Unhealthy** | At the threshold, status changes and the replica is marked down. The channel remains open and probes are logged; a later valid beacon can restore health without a new key exchange. |
| **Dead** | `/srv` and `/n/dom` entries are removed, the replica is marked down, channels for that NodeId are closed, and cached grants are zeroized. |
| **Revoked** | A matching serial is pruned immediately rather than waiting for dead silence. |
| **Roamed** | A newer signed beacon with a changed endpoint emits `rebind <mount_id> <fd>` to `/dev/mnt/ctl` or `#m/ctl`. |

The userspace rebind path opens a TCP connection and gives its descriptor to the mount driver; it does not run `noise_client` again. Describe that accurately as a mount rebind, not as a fresh discovery authentication ceremony.

The relay core has a bounded `(NodeId, nonce)` cache and a `RouteShim` codec. The current shell's `Action::Relay` re-emits the original signed frame and only logs `hop_left`; it does not construct a decremented outer shim. Consequently, full multi-hop shim forwarding remains unproven. The two-VM discovery scenario is direct evidence, not a multi-hop or minimega result.

### Service projection

`discover` uses a 32-hex NodeId and validated printable class/instance text:

```text
/srv/<node_hex>_<class>_<instance>
/n/dom/<dom>/services/<class>/<instance>/<node_hex>
/n/dom/<dom>/services/<class>/<instance>/<node_hex>.status
```

The `/srv` object is an authenticated file descriptor posted through `#s`. The `/n/dom` object is text metadata (`node`, `endpoint`, `status`, `serial`), and `.status` contains health text such as `healthy route=direct` or `unhealthy silence=30s`. They are not interchangeable and neither is the domain's certificate directory.

Implementation: [`beacon/src/lib.rs`](../../sys/src/libstd_r9/examples/beacon/src/lib.rs), [`beacon/src/main.rs`](../../sys/src/libstd_r9/examples/beacon/src/main.rs), [`discover/src/lib.rs`](../../sys/src/libstd_r9/examples/discover/src/lib.rs), and [`discover/src/main.rs`](../../sys/src/libstd_r9/examples/discover/src/main.rs).

## Legacy invitations and enrollment

`domctl invite` has two legacy modes:

| Mode | Contents and network behavior | PoP requirement |
|---|---|---|
| **Online ticket** | `R9QR1` kind 1 carries a one-time token, root pin, gateway binding, gateway dial, and enrollment endpoint. A ticket file is staged under `/adm/invites` by default. | Required: claim → first raw Noise handshake → `R9PP` activation |
| **Offline bundle** | `R9QR1` kind 2 carries a pre-signed user certificate, gateway certificate, dial, root pin, and optionally the domain PSK. | No online claim or PoP; the authority already approved the submitted public key |

Both URI forms are sensitive. An online URI is a bearer invitation; an offline URI normally includes the domain PSK. Use `--uri-only` only on a trusted channel, protect invitation files, and compare the six-digit SAS out of band where the client exposes that check. Ticket and URI files inherit the process umask, so set restrictive permissions rather than assuming `0600`.

### Offline example

Generate the invitee key inside factotum, give only its public half to the authority, then import the resulting bundle:

```sh
# Invitee: prints the pending public key, not the private seed.
auth/enroll -k lab.r9

# Authority: use that public key and an existing NODE gateway certificate.
domctl invite \
  --mode offline --domain lab.r9 --uid 1001 --serial 100701 \
  --groups 0x5 --from 1 --expires 100 \
  --ca-kid 1 --ca-priv /adm/keys/lab.r9.ca \
  --peer-pub <invitee-public-key> \
  --edge-cert /n/dom/lab.r9/peers/<gateway-node>.cert \
  --edge-dial tcp!10.0.0.24!17010 \
  --psk /n/dom/lab.r9/dom.psk \
  --uri-only > /tmp/alice.invite

# Invitee: verify, install, and seal the identity.
auth/enroll -r user -u alice \
  -c /n/dom/lab.r9/revoked.roar \
  -v /usr/alice/lib/mesh.vault \
  /tmp/alice.invite
```

The legacy offline builder always issues `NODE|USER`; use an online `--role node` ticket for a node-only enrollment. Legacy `auth/enroll` requires a PSK in either mode: the offline builder's `--psk` is optional only until import, and online enrollment needs `enrollsrv psk=` to produce the wrapped field. `-n` keeps an identity only in the running factotum instead of sealing it.

### Online claim and proof of possession

Stage a ticket and run the enrollment service with its signing key, gateway certificate, serial ledger, and shared PoP notification key:

```sh
domctl invite \
  --mode ticket --domain lab.r9 --user alice --uid 1001 \
  --groups 0x5 --ttl 300 \
  --ca-kid 1 --ca-key /adm/keys/lab.r9.ca \
  --edge-cert /n/dom/lab.r9/peers/<gateway-node>.cert \
  --edge-dial tcp!10.0.0.24!17010 \
  --enroll-url tcp!10.0.0.24!5640 \
  --invites-dir /adm/invites \
  --uri-only > /tmp/alice-ticket.invite

enrollsrv serve \
  addr=0.0.0.0:5640 dom=lab.r9 \
  ca_priv=/adm/keys/lab.r9.ca ca_kid=1 \
  edge_cert=/n/dom/lab.r9/peers/<gateway-node>.cert \
  invites_dir=/adm/invites serial_ledger=/adm/enroll/serial \
  crl_path=/n/dom/lab.r9/revoked.roar \
  psk=/n/dom/lab.r9/dom.psk \
  pop_notify_key=/adm/keys/pop.notify pop_ttl=120
```

The invitee runs `auth/enroll -r user -u alice /tmp/alice-ticket.invite`. Its factotum creates a pending X25519 key and sends an 80-byte claim:

```text
ticket_id[16] || static_x25519_pub[32] || Keyed_BLAKE3(token, static_x25519_pub)[32]
```

`enrollsrv` atomically renames the ticket to `.claiming`, checks expiry, ticket ID, and MAC, then scrubs and removes it whether the claim succeeds or fails. A successful response is a 500-byte flat `R9EB1` bundle or 532 bytes with a delegated sub-CA signing key; a wrapped PSK appends another 32 bytes, yielding 532 or 564 bytes respectively. The bundle carries the new leaf, gateway certificate, epoch, and PoP TTL.

The enrollment listener in `enrollsrv serve` is a small 9P service with `claim` and `pop` files. Do not infer that its TCP listener itself authenticates the caller with Noise; the one-time ticket MAC is the claim credential, and deployment must restrict the service path appropriately.

### Enrollment and PoP sequence

This is the **current legacy online flow**. Host tests execute real factotum cores, the claim service, and the gateway proof over socket pairs.

```mermaid
sequenceDiagram
    participant Op as Authority
    participant C as Invitee factotum
    participant E as enrollsrv
    participant G as Gateway auth/enroll -p
    participant V as Vault
    Op->>E: stage one-time .ticket and notification configuration
    Op->>C: sensitive R9QR1 ticket URI
    C->>C: generate pending X25519 key internally
    C->>E: 80-byte claim to /claim
    E->>E: consume ticket, verify MAC, sign leaf, mark PENDING_POP
    E-->>C: R9EB1 leaf + gateway + wrapped PSK
    C->>C: verify pin, chain, role, key, CRL, then install identity
    C->>G: raw Noise_IKpsk2 to aname enroll/pop
    G->>G: verify certificate and static-key possession
    G->>E: 56-byte R9PP to /pop
    E-->>G: serial becomes ACTIVE
    G-->>C: complete handshake only after PoP acceptance
    C->>V: seal mesh_id, trust anchor, peer, and PSK
    Note over E: Expired pending serials are revoked when claim/pop activity invokes the reaper
```

The gateway side is `auth/enroll -p [-m mtpt] [-s pop] dom notifykey`, serving one raw authenticated call on fds 0 and 1 under a listener. `-s` selects a mounted PoP file or `tcp!host!port`. The notification key must match `enrollsrv`'s `pop_notify_key`; both accept a restricted key file instead of placing the secret hex in the command line.

Legacy pending/active membership is in memory. The serial watermark is durable, but the PoP tracker is not a restart-complete membership database. Reaping runs after `claim` or `pop` writes, not in a background timer. Configure `crl_path=` so the activity-triggered reaper can merge expired serials into the signed CRL; the namespace ignores reaper errors, so operators must monitor that publication. Publication of peer certificates under `/n/dom/<dom>/peers` is a separate authority/provisioning step; the PoP tracker does not perform it.

## Vaults and private-key custody

For legacy `auth/enroll`, the private key is generated by factotum and never appears in the invitation or claim. The enrollment response contains public certificates and a PSK wrapped for the one-time token and pending public key.

- Node default vault: `/adm/keys/<dom>.vault`.
- User default vault: `/usr/<user>/lib/mesh.vault`.
- `-v path` selects another vault; `-n` disables sealing.
- `factotum -v <vault>` unlocks a passphrase vault at startup.
- The legacy vault uses the Argon2id baseline and authenticated encryption; wrong passphrases and tampering are refused.

`r9term-desktop` has a separate enrolled-profile store, not the `auth/enroll` vault format. Its `client.key` and `enrollment` files are mode `0600` under the platform configuration directory. A typical guided flow is:

```sh
# On the desktop: create/reuse a local key and note only its public half.
r9term-desktop enroll --name my-mac --no-connect

# On the authority: issue an offline bundle for that public key.
meshsetup invite --name my-mac --pubkey <desktop-public-key> --uri

# Back on the desktop: import the exact URI and independently displayed SAS.
r9term-desktop enroll --name my-mac \
  --uri-file /tmp/my-mac.invite --sas <six-digits> --no-connect

# Later: reconnect without rotating the key.
r9term-desktop connect --name my-mac
```

For a single-node legacy authority, `meshsetup` automates the CA, server identity, signed users, CRL, first-user vault, runtime projection, and CPU listener:

```sh
meshsetup create \
  --address 10.0.0.24 --port 17010 \
  --password-file /adm/keys/first-user.password --stage-only
meshsetup show
meshsetup activate
meshsetup verify
```

Omit `--stage-only` to activate immediately. Secrets are read from files or stdin, not command-line values.

## V2 enrollment (opt-in)

V2 does not reuse the legacy QR, claim, bundle, or vault layouts. The currently exposed commands are host-side building blocks, not a default end-to-end enrollment daemon.

### Offline file plus verification QR

Build `domctl` with `--features invite-v2`, then use previously issued `R9CRED02` user and node-only gateway credentials:

```sh
domctl invite-v2 offline \
  TRUST CRL USER_CRED GATEWAY_CRED tcp!gateway.example!17010 \
  /tmp/enrollment.r9enrol2 --uri-only > /tmp/enrollment.scan

auth/enroll stage-v2 \
  TRUST CRL PENDING_PUB_HEX \
  /tmp/enrollment.scan /tmp/enrollment.r9enrol2 /tmp/new-staging-dir
```

`TRUST` is an independently provisioned seven-field text record:

```text
domain issuer_id kid ed25519_pub epoch_floor published_unix crl_blake3
```

`CRL` is the exact `R9CRL002` binary pinned by that record. Do not synthesize the record from transferred inputs. The offline producer writes a new `R9ENROL2` file and a separate verification QR; it does not sign the credentials or include a PSK. The consumer checks the file commitment, full trust pin, both credential chains, pending public key, current snapshot, and six-digit SAS. `NEW_DIR` must not exist. It receives two public credential companions named by their BLAKE3 digests and a final `ready` marker; protected provisioning must verify them again before switching any vault reference.

`domctl invite-v2 ticket TRUST CRL GATEWAY_CRED DIAL ENDPOINT` reads exactly 32 raw nonzero token bytes on stdin and renders one sensitive online-ticket QR. It does not register that ticket. The opt-in `enrollsrv::issue_v2::Claims` and durable owner implement claim issuance, 100-byte `R9POP002` confirmation, expiry, and issuer-qualified reconciliation, but there is no default `enrollsrv serve-v2` route on the current CLI.

V2 vaults keep the public `R9CRED02` companion beside the protected entry, named by the digest of its exact bytes. Private provisioning, trust publication, and current-state verification are separate from staging. There is no legacy fallback after a v2 failure.

## Evidence and remaining work

The host commands and tests cited below were run at this revision. QEMU entries are retained named scenarios, not new boots performed for this page.

| Area | Implementation | Host evidence at this revision | QEMU evidence | Planned or unproven |
|---|---|---|---|---|
| Signed beacons and discovery | Current legacy broadcaster, verifier, projection, health, rebind, and prune | 10 beacon tests and 20 discover tests passed, including every-bit frame tamper checks, replay, health, roaming, and revocation | Recorded `boot-r9-mesh-discovery-a64` and `boot-r9-mesh-discovery-x64` two-guest scenarios cover service presence, health transitions, reaping, roaming rebind, and CRL prune; not rerun for this page | Full outer-shim multi-hop, minimega topologies, and physical radio evidence are not established |
| Legacy invitations, claim, PoP, vault | Current `domctl invite`, `auth/enroll`, `enrollsrv`, and Factotum vault | 16 enroll tests, 31 enrollsrv tests with `issue-v2`, 98 Factotum tests with 1 ignored, and 10 meshsetup tests passed | Mesh guest gates use legacy credentials; no separate production enrollment-server venue is claimed | Background PoP reaping, restart-complete legacy membership, and public enrollment deployment need operator design |
| Desktop enrollment | Existing offline `R9QR1` profiles and `meshsetup` | `enrolled_cpusrv` completes a stored profile against the real cpusrv responder; meshsetup CLI tests check secret redaction and URI parsing | CPU guest scenarios exercise the resulting identity, not a camera or managed-device enrollment | Physical camera scan, Android device provisioning, and production UX remain open |
| V2 enrollment | Opt-in file/QR codec, issuer/claim libraries, durable adapters, protected companions | Offline v2 integration, issuance, expiry, rotation, and revocation tests passed | IS-4 isolated guests use synthetic v2 identities for CPU/import and revocation, not the enrollment UI | Default v2 claim route, protected production provisioning, external client cutover, and physical evidence remain open |

The older [`r9-mesh-service-discovery.md`](../r9-mesh-service-discovery.md), [`domctl-qr-invite-design.md`](../domctl-qr-invite-design.md), and [`enrollsrv-claim-responder-design.md`](../enrollsrv-claim-responder-design.md) contain the original design and illustrative pseudocode. Current source supersedes placeholder relay behavior, assumed background reapers, and claims of automatic peer publication.
