# IS-4 — certified listener activation

The certified path is explicitly selected at both ends. This repository contains no production account, address, issuer material, device-management tenant or deployed storage. A successful local test or build is not a production rollout.

## Independent administration

Use different service identities and independently controlled storage for the domain issuer, witness and each service. Only distribute public signed publications and receipts to the listener. Keep authority signing, witness signing, profile static keys, domain PSKs and expiry routes separate. Neither operator command prints a secret.

### Witness administrator (Unix host)

Build `cargo build --locked --release --manifest-path sys/src/lib/r9-identity-store/Cargo.toml --bin r9-witness`. The binary is in that crate's `target/release/`. Supply the following independently verified inputs:

- `PIN_RECORD`: five whitespace-separated public fields: domain name, root issuer ID (32 hex), root KID (decimal), root Ed25519 public key (64 hex), witness Ed25519 public key (64 hex). Pin the witness public key independently on every consumer. The signer must differ from the issuer.
- `PUBLICATION`: the complete public `users`, `users.sig`, `policy`, `current.crl` set; `SOURCE_UNIX` is the authenticated source publication time, never the time of copying or rebooting. A single active root pin is supported in this launcher. Drain for root rotation.
- `CACHE`: the validator's own local store. `WITNESS`: a separately protected durable directory, outside the validator tree, ideally on a distinct rollback-protected mount. Use fresh, nonexistent leaf paths for `init` and existing permanent paths thereafter. Neither belongs in a served namespace.
- For `init` and `advance`, have the custodian supply exactly 32 raw seed bytes and EOF over a protected inherited pipe. Do not put the seed in arguments, environment, source trees or the public bundle. This adapter uses a software signer; it is not an HSM driver. `export` requires only the pinned public key and an independent minimum receipt.

```text
r9-witness init PIN_RECORD CACHE WITNESS PUBLICATION SOURCE_UNIX
r9-witness advance PIN_RECORD CACHE WITNESS PUBLICATION SOURCE_UNIX PREVIOUS_RECEIPT
r9-witness export WITNESS_PUBLIC_HEX WITNESS PREVIOUS_RECEIPT
```

Only a successful operation emits the 407-byte binary receipt on stdout. Capture to a new private staging file, independently retain the accepted minimum, and publish the receipt atomically over the trusted, live witness endpoint. Never truncate the current endpoint in place. On lost acknowledgement recover with `export`, reconcile it with the issuer, and do not reinitialize. [Publication storage and route provisioning](IS4-PUBLICATION.md) describes the receipt, recovery and `enrollsrv provision-route-v2` contracts.

### Profile custodian

On the agent host, mount the public bundle read-only. In addition to the four published files it contains `node.cred` (exact R9CRED02), and `user.cred` for a client. Provision two separate raw 32-byte public pins: witness public key and BLAKE3 of the exact node credential. A trusted, absolute config file contains these nine words:

```text
PROFILE client|server cpu|import DOMAIN EPOCH_FLOOR PUBLICATION_DIR RECEIPT_PATH WITNESS_PUB_PATH NODE_DIGEST_PATH
```

Paths must be absolute. Profile names are 1–64 ASCII letters, digits, `_` or `-`. Use one profile per protected agent. Start `factotum -2 /absolute/profile -m /mnt` from the dedicated service namespace. The custodian supplies exactly 32 raw static secret bytes, 32 raw PSK bytes and EOF on a private inherited pipe. The isolated daemon requires private/noswap and RFNOLEGACY before reading that pipe. The public identity, key binding, role, policy, gateway, CRL and independent receipt must all agree. Do not post the agent in a shared `/srv`; keep the agent mount out of remote shell and export namespaces. A changed receipt stops new exchanges on the old profile. Restage and restart the agent against the new receipt before accepting fresh connections. A missing entropy source refuses the exchange.

## Service owner (r9)

Use a dedicated account matching both the signed **mapped** user and full `uid`. `serve-v2` refuses the hostowner, `root`, `none`, wrong mappings, a stale publication, a missing agent or an unusable server profile. This is a single-account listener, not a privileged user-switching daemon. Select an explicit numeric IP and nonzero port. Provision the receipt and public inputs in a namespace the account can read but cannot replace, including **after** `newns`. Preserve a separate administrator console. Keep clients off the endpoint until verified.

```text
cpusrv serve-v2 addr=IP:PORT dom=DOMAIN service=cpu user=NAME uid=UID profile=PROFILE rpc=/mnt/factotum/rpc publication=/n/authority/public receipt=/n/witness/current witness=PUBLIC_HEX node_digest=DIGEST_HEX epoch_floor=EPOCH
```

For import use a separate listener, `service=import`, an import profile, and `root=/usr/NAME` (or an explicitly authorized non-root tree). Only the exact tree is accepted. Use a distinct port. No service accepts numeric legacy masks. The desktop test image still has its fixture launcher; set `cpusrv_v2=1` in its boot environment to suppress that launcher when the independently supervised listener owns the address. This flag supplies no trust or service credentials.

The daemon probes the selected agent before binding and runs one isolated `session-v2` per connection with a 32-child ceiling and 60-second setup deadline. An explicit `r9mesh3` exchange binds the service and user into the transcript; the protected local `start2` RPC handles the full credential and grant. The terminal uses 65,536-byte frames, sealed attach and reverse cutover. The listener checks authorization before effects, on both pump directions, and every second while idle. A failed or regressing view terminates the session. An import must present the expected token, user and authorized tree. `serve-v2` never retries a v1 handshake.

## Clients

- r9: `cpu -h tcp!HOST!PORT -u NAME -k profile=PROFILE` or `import -k profile=PROFILE tcp!HOST!PORT /usr/NAME /n/remote`. Use the local profile's mounted `/mnt/factotum/rpc`. Import uses the local account name.
- Desktop: `r9term-desktop --host HOST --port PORT --user NAME --profile-v2 PROFILE --factotum-rpc /absolute/agent/rpc`. A certified login rejects mixed pinned-key flags. The agent owns the verified identity; the UI does not invent a 32-bit UID or group mask.
- Android: manage `r9_profile_v2`, `r9_domain`, `r9_endpoint` (host:port) and `r9_factotum_rpc` (absolute path to an app-accessible protected RPC mount). The managed path is independent of QR/v1 enrollment. Installing the APK does not provide this broker; a stock device without a mounted agent cannot connect this way.

## Verification and rollback

Local evidence (`a16eaa76`, `3354417d`, `1553bc4e`, `3e14886b`): 13 identity-store tests including operator restart/rollback, 94 Factotum tests (one ignored), 37 meshsession and 57 cpusrv tests. The [TCP tests](../../sys/src/libstd_r9/examples/cpusrv/src/e2e/admission/public.rs) use two resident profiles and a real loopback TCP link, plus a host session OS and file-tree fixture. They cover sealed CPU clone, terminal I/O, idle revocation and hangup, permitted import, a denied different tree and a low-32-bit UID alias. [Guest evidence](IS4-GUEST.md) covers mounted agent TCP admission and independent update delivery. ARM64 and x86-64 cpusrv and Factotum built. The ARM64 desktop image built with `cpu`, `cpusrv`, `import`, `exportfs` and `factotum`. Its evidence manifest passed the generator check.

The r9term Rust suites passed 104 tests. `nix develop --no-write-lock-file ./tools/r9term -c gradle --no-daemon --max-workers=2 -p tools/r9term/android-app :app:assembleDebug -Pr9term.buildNative=true` built the debug APK. Both `arm64-v8a` and `x86_64` libraries contain `NativeBridge_nativeConnectProfile`. No managed-device runtime or production custody provider was available for this check.

Verify the signed floor and test a named CPU session, a permitted import, rejection of another tree and another mapped UID, and idle revocation. Stop the listeners and their supervised workers before rotating the profile or replacing trust. To withdraw service, stop its supervisor, terminate sessions, unmount the agent and close the advertised endpoint. Keep the latest independently retained receipt, ticket markers and issuer counters. Do not roll identity state back with a software rollback.

The userspace reverse terminal and exportfs use local 9P pipes. The [kernel enforcement hook and opt-in adapter](IS4-EXPORT.md) landed at `5fe2ee40` and `a52a3ab1`. Activation is limited to isolated synthetic guests. The separate [v3 login and migration profiles](IS5-HANDOFF.md) use the same protected input contract. A `migration` profile requires signed `migrate` and `cpu_access` memberships before transfer installation.
