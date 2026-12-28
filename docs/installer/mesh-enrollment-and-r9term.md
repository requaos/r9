# Mesh enrollment, r9term login and reconnect

> **Status:** Current implementation; host tests are recorded in the cutover execution record. Bare-metal Raspberry Pi and macOS/Linux desktop runs remain hardware-pending; Android Kotlin was not host-compiled and no physical Android/camera run is claimed.
> **Verified against:** 2026-12-28 canonical mesh/RBAC cutover source.
> **Scope:** Guided domain provisioning with `meshsetup`, canonical offline enrollment file + verification QR + SAS, desktop and Android `r9term` profiles and reconnect, and crash-safe CRL recovery. Domain administration is in [Mesh domains and domctl](../mesh/domains-and-domctl.md); discovery is in [Discovery and enrollment](../mesh/discovery-and-enrollment.md); installer integration is in [README.md](README.md) and [acceptance.md](acceptance.md).

`meshsetup` and `r9term` use one canonical enrollment and identity model: short-lived locally generated keys, a public `R9ENROL\0` bundle with an `R9QR\0` / `r9enroll://` verification QR and six-digit SAS, canonical `R9MC`/`R9CRED\0\0` credentials, signed `R9US` directory, canonical `R9CRL\0\0\0` revocation list, canonical `R9VAULT\0` vault with digest-named companion credentials, and canonical Noise/protected-profile sessions. Older bundle, QR, URI, vault, `mesh_id` payload, directory, CRL, and profile encodings are rejected; deployed pre-beta state must be re-provisioned from empty state. There is no compatibility path, implicit key rotation, or online public enrollment service required for the default Pi flow.

Supporting design rationale is recorded in the [guided mesh provisioning plan](../../.planning/desktop-milestone/RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md), the [canonical mesh and RBAC contract](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md), and the [cutover execution record](../../.planning/CANONICAL-MESH-RBAC-EXECUTION.md).

## 1. Security boundaries

- **Client private keys never leave the client.** Each desktop, Android, or Factotum client generates and retains its own X25519 transport key locally (and an independent Ed25519 beacon signing key where the client signs beacons). Only public keys (`pub=` and, when needed, `sign=`) are given to the Pi/authority. The Pi signs the client's canonical credential for those public keys using the issuer key. Enrollment files and verification QRs carry public credentials and commitments, never the client's private key. Desktop offline enrollment has no domain PSK in the file (its stored PSK field is all zero); online enrollment wraps the domain PSK for the one-time token and pending key. Secrets never appear in Nix, logs, UART/serial output, status files, URLs, or process arguments; private seeds and passphrases are zeroized when temporary copies are dropped.
- **Lab authority boundary.** The default single-node guided flow keeps the domain authority on the Pi: the Pi may hold `ca.key` created randomly on first boot (never compiled into the image). A joined node never creates or retains `ca.key` and receives authority-issued credentials, PSK, directory, and CRL through canonical material. Production deployments should separate the authority; key rotation and authority separation are explicit operations, not implicit side effects of `invite` or reboot.
- **Enrollment is offline-first.** The default guided flow uses one exact `R9ENROL\0` offline file plus a separate `r9enroll://` verification QR and six-digit SAS compared out of band. No online enrollment server, ticket endpoint, or second QR format is required. Online ticket enrollment exists as a separate canonical `enrollsrv`/`auth/enroll` flow for deployments that choose it; desktop `r9term-desktop enroll` and `meshsetup join` accept offline bundles only and reject online tickets.
- **QR/URI sensitivity.** The verification QR/URI and offline enrollment file authorize a client identity; treat them like a password. Display only on explicit request, warn the user, and do not paste into logs, tickets, screenshots, chat, or UART captures. The Pi prints a warning when displaying a QR/URI.
- **Credentials stay distinct.** The first console username/password and the mesh domain credential (PSK/trust) are distinct. Reinstall/factory reset requires a new passphrase and new enrollment material; it never silently reuses old keys or the hardware platform seed.
- **Device custody.** Desktop profile directories are `0700` and profile files `0600`; Android wraps the local X25519 key with Android Keystore AES-256-GCM using the domain as AAD and stores exact credential companions in app-private files named by digest; Factotum stores the canonical protected vault `R9VAULT\0` and checks companion digests at unlock. Passwords, PSKs, and seeds are read from files/stdin or interactive console, never command-line arguments.

## 2. Pi provisioning with `meshsetup`

Run the guided wizard on the Pi as the local console user (default `glenda`):

```rc
meshsetup
```

The wizard and explicit `meshsetup create` share the same behavior:

1. Defaults the domain to **`glenda.r9`**, the first user to `glenda`/UID `1000`, groups `cpu_access,compute` (GIDs `0,1`), and the CPU endpoint to the Pi's current wireless IPv4 address on port **17010**. Override with `--address <ipv4>` (or `--endpoint`), `--nic etherN`, `--wireless`, `--wired`, `--port <port>`, and `--domain <domain>`.
2. Creates canonical state only when absent and idempotently repairs missing public projections when present. On first creation it generates a random issuer ID, Ed25519 root seed (`ca.key`), domain PSK (`dom.psk`), server X25519 key (`server.x25519`), server Ed25519 beacon seed (`server.ed25519`), and first-user X25519 and Ed25519 seeds. Existing CA/PSK/server keys, first-user credential, and vault are reused verbatim and never silently rotated; missing existing secret or credential files cause refusal rather than regeneration.
3. Signs the server's `NODE` credential, the first user's named-user credential (`NODE|USER` leaf with UID), and the initial canonical `R9US` directory and `R9CRL\0\0\0` list (sequence 1, current epoch 1, empty revocations). Peer credentials are written as exact `R9CRED\0\0` files named `<node-hex>.cred` under `peers/`; serials are allocated monotonically from the highest serial in `peers/` (full-width `u64`, nonzero).
4. Seals the first user's canonical `R9VAULT\0` vault at `/usr/<user>/lib/mesh.vault` with the password read from `--password-file`, stdin, or masked console input (`--password-file` for scripted/installed runs), publishes the digest-named credential companion first, and writes a `mesh_id` profile line containing `!priv` and `!sign`. The password never enters Nix, logs, `state`, or argv; `state` records only public metadata.
5. Writes `state` (public field set: `kind`, `domain`, `issuer`, `kid`, `epoch`, `endpoint`, `port`, `nic`, `user`, `uid`, `groups`, `first_node`, `first_vault`, `server_node`; no version line), writes `/adm/mesh/active`, and runs full persisted-state validation (modes, signature/chain/CRL/epoch checks, companion digest, directory membership, no secret exposure).
6. Projects runtime state (unless `--stage-only`) and ensures the listener is ready (if `--no-start-cpusrv` is not given). Activation happens before `cpusrv` is expected to accept sessions; it never generates or rotates identity material.
7. In wizard mode, optionally prompts for the first client's X25519 public key (or accepts `--pubkey`), creates an offline invitation, and prints next-step instructions.

Secrets are never accepted as command arguments. Scripted creation example:

```rc
meshsetup create \
  --address 10.0.0.24 --port 17010 \
  --password-file /adm/keys/first-user.password --stage-only
meshsetup activate
meshsetup verify
```

Omit `--stage-only` to project and activate immediately. `--no-start-cpusrv` allows activation of files/keys without starting the listener.

### Small follow-up commands

```rc
meshsetup show       # public domain/endpoint/server key/CA key/first user/clients + next-step help
meshsetup invite     # enroll another client without rotating existing state
meshsetup verify     # validate persisted state, runtime projection, ctl keys, and listener readiness
meshsetup activate   # idempotently restore runtime state after reboot
meshsetup join       # install authority-issued identity on a joined node (offline bundle + QR)
```

| Command | Behavior |
|---|---|
| `show` | Prints only public/current state (`domain`, `kind`, `endpoint`, `port`, `nic`, `server-node`, `server-public-key`, `ca-public-key`, `first-user`, `uid`, `groups`, `clients`, `next-step`). It never prints `dom.psk`, `ca.key`, `server.x25519`, `server.ed25519`, passwords, or private seeds. |
| `invite` | Adds (or reuses without reissuing) one client credential and its `clients/<name>.invite` metadata; advances the signed `R9US` directory sequence when needed; updates runtime projection; never rotates or overwrites CA, PSK, server identity, or existing client credentials. On a joined node, invite refuses because there is no local authority key. |
| `verify` | Non-destructive; validates persisted state/modes, credentials/CRL/epoch, signed directory, companion digest, runtime files, `login.keys`, Factotum ctl projection, secret redaction, and listener readiness. Reports each failure explicitly (`FAIL ...`) and exits non-zero on any failure. |
| `activate` | Restores files, `login.keys`, and Factotum ctl projection from persisted state without generating/rotating keys, writes the active domain, and starts the listener at most once if it is not ready. Idempotent across restarts. |

### Invitations and offline enrollment output

`meshsetup invite` requires authority state and takes:

```text
meshsetup invite [--domain <domain>] --pubkey <64hex|path> [--sign-pub <64hex|path>]
                 [--name <client>] [--user <user>] [--uid <u64>] [--groups <list>]
                 [--show-qr|--qr|--uri] [--dark-bg] [--bundle-out <path>]
```

- `--pubkey` is the client's X25519 public key (64 hex or a file containing it). `--sign-pub` binds the client's Ed25519 beacon signing public key when that client signs beacons (for example the pending `sign=` value shown for the client's Factotum `mesh_id` in `/mnt/factotum/ctl`); if omitted, the authority binds a fresh valid beacon public key in the certificate (appropriate for clients that only connect and never emit beacons). The private half always remains on the client.
- `--name` selects the client metadata label (default `glenda`); `--user`/`--uid`/`--groups` override the directory user and group set (defaults inherit the domain's first user/UID/groups). User/group names are validated; groups accept `cpu_access`, `compute`, or canonical decimal GIDs. The client is added to the signed `R9US` directory with the chosen groups.
- Re-inviting an existing client name with the same public key returns the existing credential and regenerated invitation with `reused=true`, without rotating or reissuing it. The same name with another key, a key already used as the first user or another client/peer, or a conflicting serial/identity fails closed.
- Each new invitation allocates the next serial, signs the direct `R9CRED\0\0` credential with the root issuer key, writes `peers/<node>.cred`, records `clients/<name>.invite` (`domain`, `client`, `user`, `uid`, `groups`, `serial`, `node`, `cred=peers/<node>.cred`; no version field), advances the directory sequence, and re-projects runtime files. It builds one exact `R9ENROL\0` offline file (`encode_bundle` with root pin, current epoch, proof TTL 0, user credential, node-only gateway credential, no wrapped PSK) and one `R9QR\0` kind-2 verification QR whose gateway dial is `tcp!<endpoint>!<port>` and whose body commits to the exact file length and `BLAKE3("r9 enrollment file\0" || bytes)`. The six-digit SAS is derived over the exact QR bytes.
- Output is the public summary line (`domain=... client=... user=... uid=... groups=... serial=... node=... cred=... reused=...`) and, with `--uri`/`--show-qr`/`--bundle-out`, the sensitive URI/QR/SAS warning display and/or batch file output. `--bundle-out` atomically writes the exact `R9ENROL\0` bytes with public permissions. Displaying a QR/URI prints `domain=... sas=xxx-xxx`; never share these publicly.

A typical client enrollment on the Pi only needs the client's printed public key, then a bundle file/QR delivered to the client:

```rc
# On the client: generates/reuses its local key and prints only the public key.
# (desktop: r9term-desktop enroll --name my-mac)
meshsetup invite --name my-mac --pubkey <64-hex-client-public-key> \
  --bundle-out /tmp/my-mac.r9enrol --show-qr
# The output shows the r9enroll:// verification QR/URI and SAS; transfer both
# the exact R9ENROL file and the verification QR to the client out of band.
```

### Create versus join domain

- **Created domain** (standalone or company/authority node from installer step 2, or first `meshsetup` run on a fresh image): generate a new issuer ID/root key, domain PSK, server identity, signed directory, and initial CRL; create the first user's named-user credential and sealed vault; configure the endpoint/port and default first-user group set. Never reuse the test-only fixture CA or a previous installation's keys.
- **Joined domain** (installer step 2 join flow): install authority-issued node/server and client material from canonical offline enrollment plus authority material; install the domain PSK and canonical CRL; verify the signed directory, chains, SAS, and granted groups; do **not** create or retain a local `ca.key`. `meshsetup join` refuses to overwrite an existing domain state and rejects old/unversioned pre-beta state rather than resetting it. Joining always requires newly issued enrollment material; it is not a credential-independent reinstall. Non-interactive creation/join read secrets from files/stdin (`--password-file`, `--psk-file`, keys) and never from process arguments.

`meshsetup join` takes:

```text
meshsetup join --domain <d> --ca-pub <64hex> --ca-issuer <32hex> --ca-kid <u16>
               --psk-file <path> --crl <path> --users <path> --users-sig <path>
               --server-key <path> --server-cred <path> [--server-sign-key <path>]
               [--client-key <path>] [--client-cred <path>] [--client-sign-key <path>]
               [--offline-bundle <path> --qr <r9enroll://...|path>] [--sas <digits>]
               [--required-groups <list>] [--user <name>]
               [--password-file <path>] [--address IPv4|--nic <name>] [--port <u16>]
               [--stage-only] [--no-start-cpusrv]
```

Join rules enforced by the source:

- `--invite-file` is rejected; use `--offline-bundle` and `--qr` together. `--qr` accepts an `r9enroll://...` string or a file containing it. The QR must be a kind-2 offline verification QR; online tickets are rejected by `meshsetup join`. Domain/root fields may be derived from the offline material when omitted, otherwise they must match it exactly.
- The CRL must verify under the supplied root pin using its file mtime as `published_unix` and be fresh at the current clock; the signed `R9US` directory must verify under the same pin; the server credential must verify as a `NODE`-only credential for `server-key`; any client credential must verify as a named user present in the signed directory and must carry all `--required-groups` (when an offline bundle is supplied, the bundle's user credential is used and the bundle QR commitment/SAS/trust are verified). A supplied client X25519 key without a client credential, missing SAS for an offline invite, wrong domain/authority anchor, wrong SAS, missing directory entry, or unverified group fails closed.
- When `--client-key` and its credential are supplied, `--client-sign-key` and a first-user password are required to seal the first-user vault with `!priv` and `!sign`; no vault is created otherwise (`first_vault=false`). The server Ed25519 signing key uses `--server-sign-key` when supplied, otherwise a deterministic seed derived from `BLAKE3("r9 meshsetup join sign\0" || server_x25519)`. The client signing key must match the beacon signing key bound in the authority-issued client credential; a mismatch is rejected during vault validation.
- On success it writes `ca.pub`, `dom.psk`, `server.x25519`, `server.ed25519`, `server.cred`, optional client/gateway peers, `users`/`users.sig`, `revoked.roar`, `state` (`kind=joined`), and `active`, with no `ca.key`; all secret files are `0600` and directories `0700`, public material `0644`. It refuses to run if canonical or old state already exists.

### Runtime projection

`activate`/`invite`/`create` project canonical runtime state idempotently:

- `/n/dom/<domain>/revoked.roar` — exact canonical `R9CRL\0\0\0` bytes
- `/n/dom/<domain>/users` and `/n/dom/<domain>/users.sig` — exact `R9US` body and detached signature
- `/n/dom/<domain>/peers/<node>.cred` — exact canonical `R9CRED\0\0` peer credentials (stale `.cred` files and any old `.cert` files are removed/rejected)
- `/adm/mesh/login.keys` — public login-key projection with `mesh_ca` (`issuer=` included), `mesh_users`, and `mesh_crl` lines; never private values
- `/mnt/factotum/ctl` — `mesh_ca` (issuer/kid/epoch/pub), `mesh_id role=server` (`cred=`, `issuer=`, `serial=`, `!priv?`/`!sign?`), domain `mesh_peer !psk?`, server `mesh_peer node= rs= !psk?`, `mesh_crl path=...`, and `mesh_users path=...`; existing different/duplicate keys are refused rather than overwritten.

Persistent layout:

```text
/adm/mesh/<domain>/                 # default /adm/mesh/glenda.r9/
  state                             # public fields; no version line
  ca.key                            # 0600, authority only; absent on joined nodes
  ca.pub                            # 0644 public root Ed25519 key
  dom.psk                           # 0600
  server.x25519                     # 0600
  server.ed25519                    # 0600
  revoked.roar                      # signed canonical R9CRL\0\0\0
  users                             # Plan 9 users body
  users.sig                         # detached canonical R9US signature
  peers/
    <server-node>.cred              # exact canonical R9CRED\0\0
    <client-node>.cred              # exact canonical R9CRED\0\0
  clients/
    <client-name>.invite            # canonical public metadata (no version field)
```

Modes are verified by `meshsetup verify`: secrets `0600`, secret directories `0700`, public files `0644`, first-user vault `0600`, and its digest companion `0400` in the user's vault directory.

Useful Pi checks (hardware-pending; see acceptance checklist):

```rc
meshsetup show
meshsetup verify
ls -l /adm/mesh/glenda.r9
# ca.key, dom.psk, server.x25519, server.ed25519 are 0600; ca.pub/public files are 0644
```

## 3. Desktop enrollment and reconnect

On macOS or Linux with the built client:

```sh
tools/r9term/target/release/r9term-desktop enroll --name my-mac
```

Or through the flake app (use `--` before subcommand arguments):

```sh
nix run .#r9term-aarch64-darwin -- enroll --name my-mac
nix run .#r9term-x86_64-linux -- enroll --name my-mac
```

Non-interactive enrollment flags (the QR/URI is sensitive and is never passed as a `--uri` argument; `--uri` and `--uri-file` are refused):

```text
r9term-desktop enroll --name <profile> [--user <name>] [--domain <domain>]
                      [--bundle <path>] [--qr-file <path>] [--sas <6 digits>]
                      [--epoch <u16>] [--no-connect]
```

The client:

1. Creates or reuses a local profile directory with restrictive permissions (`0700` directories, `0600` secret files under `$R9TERM_CONFIG_DIR` or the platform config directory; Android's Keystore storage is separate). It generates a static X25519 secret locally with the platform RNG and prints only its **public** key (and keeps the secret zeroized/redacted in debug/error output).
2. Prompts for the `r9enroll://` verification QR URI or a QR file path, and the path to the exact `R9ENROL\0` offline file (or accepts `--bundle`/`--qr-file`). It rejects online tickets, malformed URIs/QRs, padding/noncanonical base64url, trailing bytes, unexpected domain/epoch, commitment or anchor mismatch, invalid credential chains/roles/ceilings/validity, or mismatched keys.
3. Verifies the QR commitment against the exact file bytes read once, checks the root anchor/domain/endpoint/server public key and both credential chains under the pinned root at the observed epoch. Offline desktop/Android profiles carry no pinned CRL snapshot artifact: chain signatures, validity, principal bindings, and delegated ceilings are checked locally, while live CRL/publication enforcement is performed by the server on every canonical session. Do not interpret offline enrollment as a local revocation check.
4. Displays the root kid/issuer/key, user/UID/serial/groups, server public key, and six-digit SAS (`xxx-xxx`), then requires the SAS to match the value shown by the Pi (or `--sas`). A mismatch or rejection aborts without saving or connecting.
5. Saves the profile atomically: digest-named exact `R9CRED\0\0` companions for user and gateway credentials, `client.key` (raw 32-byte X25519 secret, never rotated on reconnect), and `enrollment` text with exactly these unique lines: `domain=`, `user=`, `endpoint=`, `root_kid=`, `root_issuer=` (32 lowercase hex), `root_ed25519_pub=` (64 lowercase hex), `observed_epoch=`, `user_cred=` (64 hex digest), `gateway_cred=` (64 hex digest), `psk=` (64 hex, all zero for offline bundles), and `server_pub=` (64 hex). Old profiles with a version line or older certificate fields are rejected without migration. No secret is printed outside its protected profile or placed in command arguments.
6. Connects using the enrolled canonical handshake when `--no-connect` is not set; the client serves the terminal VFS over canonical segmented `9P2000.aead` to the CPU server.

### SAS confirmation

`meshsetup invite` displays a six-digit SAS (`xxx-xxx`) alongside the QR/URI. `r9term-desktop` recomputes the SAS from the `R9QR\0` payload (keyed BLAKE3 with key `r9 qr sas` padded to 32 bytes, first 32 bits little-endian modulo 1,000,000) and asks you to confirm it matches the value shown on the Pi before saving/connecting. A mismatch, malformed URI, wrong domain/anchor, invalid certificate chain, endpoint mismatch, or changed/mismatched file must abort enrollment without saving or connecting. Do not accept a mismatch.

The installer's join flow uses the same six-digit offline QR SAS via `meshsetup join`. Only the canonical `R9QR\0` SAS is used by `meshsetup`/`r9term` enrollment; older pairing fingerprint formats from superseded design records are not part of the canonical flow.

## 4. Saved-profile reconnect and protected profiles

After the Pi reboots, `meshsetup activate` runs automatically (in the installed image, before `cpusrv` accepts sessions) and restores the persisted runtime projection without generating or rotating keys. Reconnect the existing desktop profile without re-running enrollment:

```sh
tools/r9term/target/release/r9term-desktop connect --name my-mac
# or equivalently:
tools/r9term/target/release/r9term-desktop --enrolled-profile my-mac
```

Both load the saved enrolled profile, re-verify the exact credentials/digests/key bindings, and reuse the saved static secret, user/gateway credentials, PSK, server public key, domain, user, and endpoint. Reconnecting never generates a new client key or asks the Pi to reissue a certificate.

The other canonical remote mode is the protected Factotum profile path:

```sh
tools/r9term/target/release/r9term-desktop --profile work \
  --factotum-rpc /mnt/agent/rpc
```

`--profile` requires a dedicated remote session and cannot be combined with `--demo`, `--enrolled-profile`, or connection overrides; `--factotum-rpc` requires `--profile` and an absolute path (default `/mnt/factotum/rpc`). The old versioned profile selector and legacy pinned `--psk`/`--server-pub` flags are not supported: they are rejected by the CLI, and there is no empty-certificate login fallback. All remote sessions require canonical enrollment or a canonical protected Factotum profile.

### Android profile

The Android client uses canonical `r9term-proto::enrollment` preview/verify/claim support and stores canonical profiles separately:

- SharedPreferences JSON keys: `domain`, `endpoint`, `user`, `root_kid`, `root_issuer`, `root_ed25519_pub`, `observed_epoch`, `user_cred_digest`, `gateway_cred_digest`, `sealed_key` (Android Keystore-sealed local private key, base64), and `epoch`. Exact `R9CRED\0\0` companions live in app-private files named by lowercase hex digest; they are never hex-expanded into preferences.
- Android Keystore wraps the per-domain X25519 key with AES-256-GCM using the domain string as AAD; replay/old preference layouts (`user_cert`/`edge_cert`/`ca_pub`) are rejected. The managed-profile restriction key is `r9_profile` (no alias), with `r9_endpoint`, `r9_domain`, and `r9_factotum_rpc` for managed sessions; QR screen text is `Scan an r9enroll:// invitation`.
- Offline enrollment verifies the scanned `r9enroll://` verification QR against the selected exact file bytes; online-ticket enrollment builds the 80-byte claim and POSTs it to the QR's `enroll_endpoint`. The canonical `enrollsrv` in this tree serves the 9P `/claim`/`/pop` route, not an HTTP claim route, so the Android online-ticket HTTP path is not demonstrated end-to-end against a production enrollment server; use the offline file+verification QR flow or a deployment-provided HTTP gateway. Host FFI tests cover preview/bundle verification; Kotlin is not host-compiled in the cutover record; physical camera/device enrollment remains pending.

## 5. Adding a second client

Without rotating existing state:

1. On client 2 run `r9term-desktop enroll --name <second-name>` and copy its printed public key (and beacon signing public key if it signs beacons).
2. On the Pi run `meshsetup invite --name <second-name> --pubkey <public-key> [--sign-pub <beacon-public-key>] --bundle-out <file> --show-qr` (or `--uri`). Confirm the domain/endpoint; no CA/PSK/server key changes. `meshsetup` signs a new canonical user credential, adds/updates the signed directory, and displays its verification QR/URI plus SAS.
3. Transfer the exact `R9ENROL\0` file and verification QR to client 2; run `r9term-desktop enroll --name <second-name> --bundle <file> --qr-file <qr-or-uri> --sas <digits>` (interactive import also works), confirm the SAS, save, and connect.
4. Verify client 1 still reconnects with its existing profile and access; the invite must not modify client 1's credential/access. `reused=true` on re-invite of the same client returns the existing credential without reissue.

## 6. Stale or missing CRL recovery

The signed canonical CRL is persisted as `/adm/mesh/<domain>/revoked.roar` and projected to `/n/dom/<domain>/revoked.roar`; consumers (Factotum, `cpusrv`, `discover`, `crlsync`, certified export/mount) verify the pinned root/pin history, sequence/epoch monotonicity, and freshness. A missing, stale, corrupt, or rolled-back CRL fails closed — never delete the CRL, downgrade validation, bypass freshness, or hand-edit a projection.

Recovery steps:

1. Run `meshsetup verify` to distinguish persisted-state, runtime-projection, ctl, and listener problems. It reports exact `FAIL` lines without displaying secrets.
2. If the persisted canonical CRL is present/current but only the runtime projection or `login.keys`/Factotum ctl is missing/stale, run `meshsetup activate` to re-project it idempotently (no key rotation), then re-run `meshsetup verify` and confirm the listener accepts sessions.
3. If `revoked.roar` is missing, corrupt, or its sequence/epoch is stale, restore the current signed canonical `R9CRL\0\0\0` from the domain authority/backup. For a deployed mirrored authority, `auth/crlsync` verifies the authority's CRL and atomically installs it under `/n/dom/<domain>/revoked.roar`; for a local guided Pi authority, copy the current signed CRL into `/adm/mesh/<domain>/revoked.roar` atomically with public permissions (`0644`), then run `meshsetup activate` and `meshsetup verify`. Do not use old legacy CRL tooling or hand-craft serial/UID masks.
4. If the authority itself is unavailable, stop rather than bypassing CRL checks; rotation/revocation beyond the current signed CRL requires an explicit canonical authority operation (issuer ledger/witness/publication or authority-side re-issuance). Joined nodes cannot locally mint a replacement CRL.

## 7. Bare-metal acceptance procedure (hardware-pending)

> **Status: hardware-pending.** No bare-metal pass is claimed in this branch. The commands below are the required Pi + desktop procedure using the current flags; host/composed evidence is recorded separately in [acceptance.md](acceptance.md).

On the Pi (default image, serial console logged):

```rc
meshsetup
# accept/override domain glenda.r9 and endpoint <pi-wireless-ipv4>:17010
# run the desktop enroll command below, paste its public key when prompted
# (optional --sign-pub for a beacon-signing client)
# verify QR/URI and SAS are displayed; transfer the R9ENROL file and QR/URI
meshsetup verify
```

On macOS/Linux:

```sh
tools/r9term/target/release/r9term-desktop enroll --name my-mac
# supply the exact R9ENROL file and r9enroll:// verification QR; confirm six-digit SAS matches the Pi
# confirm connection reaches the remote rio session
```

Reboot the Pi, then reconnect on the desktop:

```sh
tools/r9term/target/release/r9term-desktop connect --name my-mac
```

Expected evidence (record host/composed/bare-metal separately):

- Pi `meshsetup verify` succeeds; domain `glenda.r9`, endpoint `<ipv4>:17010`, server public key, canonical CRL/directory/credential digests, and listener readiness reported.
- `/adm/mesh/glenda.r9/{ca.key,dom.psk,server.x25519,server.ed25519}` exist with `0600` permissions; `ca.pub`/public files with `0644`; `state` has no version line; `peers/*.cred` are exact canonical credentials; `/adm/mesh/login.keys` contains only public lines.
- Client profile directory is `0700` with `0600` files; digest-named `R9CRED\0\0` companions exist; the printed public key matches what the Pi certified; the client private key never appears in the QR/URI, command line, Nix, logs, or UART capture.
- Enrolled handshake succeeds and reaches remote `rio`; the UART log contains no private key or PSK; reconnect after Pi reboot succeeds using the same profile without reissuing keys. Offline desktop profiles carry no local CRL snapshot; the server enforces live CRL/session checks.
- **Negative evidence:** SAS mismatch, malformed/old URI, wrong domain/anchor/PSK/server public key or mismatched client secret is refused; a second `meshsetup invite` leaves the first client's access intact; stale/missing CRL fails closed and is recoverable via signed canonical CRL restore + `activate`; old persisted state/vault/profile is rejected without silent reset.
- Hardware-specific boundaries: Pi 4B serial/console captures and real desktop-to-Pi session are A25–A31 in [acceptance.md](acceptance.md); Android camera/device evidence remains separate and pending.
