# Mesh enrollment, r9term login and reconnect

This guide covers guided mesh provisioning with `meshsetup` on the Pi and
enrolled desktop login with `r9term-desktop`. It uses the existing offline
`R9QR1` bundle / `r9enroll://v1/` URI protocol and the existing desktop
`r9term` client (macOS/Linux); it does not introduce a new wire protocol or an
online public enrollment service.

Authoritative design:
[`RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md`](../../.planning/desktop-milestone/RASPI4B-GUIDED-MESH-PROVISIONING-PLAN.md);
installer integration:
[`README.md`](README.md); approval/CRL details:
[certified sessions](../certified-sessions.md) and
[`domctl-qr-invite-design.md`](../domctl-qr-invite-design.md).

> **Status.** `meshsetup` (`sys/src/libstd_r9/examples/meshsetup`),
> `r9term-desktop enroll`/`connect` and `Login::Enrolled` are implemented on
> top of the frozen offline bundle contract. The existing pinned and
> `profile-v2` modes remain unchanged. Exact flags are below.

## 1. Security boundaries

- **Client private keys never leave the client.** Each `r9term` client
  generates and retains its own X25519 static secret locally (zeroized after
  use). Only its X25519 **public** key is given to the Pi. The Pi signs the
  client's `NODE | USER` certificate for that public key. The offline QR/URI
  contains the signed certificate and domain PSK, **not** the client's private
  key. The client private key never appears in the QR/URI, Nix, logs,
  UART/serial output, URLs or process arguments; the domain PSK is never
  printed as text and never placed in Nix, logs, UART, URLs or process
  arguments (the QR/URI itself is sensitive because it contains the domain
  PSK).
- **Lab authority boundary.** This first flow is a single-node lab flow: the Pi
  may hold the lab CA private key so it can issue client certificates, and it
  generates fresh domain keys randomly (never compiled into the image). The
  existing `glenda:glenda` console login remains a local test credential only.
  Production deployments should keep the domain authority on a separate
  machine; that separation and CA/PSK/server-key rotation are out of scope for
  this first version.
- **Offline enrollment only.** Enrollment reuses the existing `R9QR1` offline
  bundle and `r9enroll://v1/` URI. No online `enrollsrv`, ticket endpoint or
  second enrollment format is required. Desktop camera capture is not required;
  paste or file-path import is sufficient. Android's existing Keystore-backed
  path remains separate and unchanged.
- **QR/URI sensitivity.** The offline QR/URI is sensitive because it contains
  the domain PSK (and signed client material). Treat it like a password:
  display it only on explicit request, warn the user, and do not paste it into
  logs, tickets, screenshots, chat or UART captures.
- **Credentials stay distinct.** The first console username/password and the
  mesh domain PSK are different credentials. Reinstall uses a new passphrase
  rather than silently reusing the hardware platform seed.

## 2. Pi provisioning with `meshsetup`

On the Pi, log in as `glenda` and run:

```rc
meshsetup
```

The wizard:

1. Defaults the domain to **`glenda.r9`**, matching generated `cpusrv`.
2. Defaults the CPU endpoint to the Pi's current wireless IPv4 address and
   port **17010**, with an override: `--address <ipv4>`, `--nic etherN`,
   `--wireless`, `--wired`, `--port <port>`, and `--domain <domain>`.
3. Creates the domain CA and `dom.psk` only if they do not already exist.
4. Creates and certifies the Pi's server `NODE` identity only if absent.
5. Creates the signed user directory and initial CRL, defaulting the first
   client to `glenda`, UID 1000 and the existing CPU-access group bit.
6. Loads/projects the CA, server identity, PSK, CRL, users and peer
   certificates into factotum and the runtime namespace.
7. Ensures `cpusrv` is running with the same domain and reports readiness.
8. Prompts for the client's public key, signs the client's `NODE | USER`
   certificate and displays both the QR and copyable `r9enroll://` URI plus the
   six-digit SAS.
9. Prints a short next-step instruction for the client. It never prints
   private keys or the PSK as text.

Small follow-up commands:

```rc
meshsetup show       # current domain, endpoint, server public key, next-step help
meshsetup invite     # enroll another client without rotating existing state
meshsetup verify     # validate persisted state, runtime projection, and listener
meshsetup activate   # idempotently restore runtime state after reboot
```

### Create vs join domain

- **Created domain** (standalone or company/authority node from installer step
  2, or first `meshsetup` run on a fresh image): generate a new CA, `dom.psk`,
  server `NODE` identity, signed user directory and initial CRL; create the
  first user's `NODE | USER` certificate and sealed vault; configure `cpusrv`
  with the same domain (`glenda.r9` default). Never reuse the test-only fixture
  CA or a previous installation's keys.
- **Joined domain** (installer step 2 join flow): use the authority-issued
  node/server identity and client certificate supplied by the offline
  enrollment bundle/URI (or completed ticket flow); install the supplied domain
  PSK and CRL; do **not** create or retain a local authority private key.
  Joining always requires newly issued enrollment material — it is not a
  credential-independent reinstall. `meshsetup show`/`verify`/`activate` operate
  on the persisted joined state. Non-interactive provisioning supports
  `meshsetup create` and `meshsetup join` with secrets read from files/stdin
  (`--password-file`, `--psk-file`, `--crl`, `--users`, `--users-sig`,
  `--server-key`, `--server-cert`, `--invite-file`, `--sas`); secrets are
  never accepted as process arguments.

Behavior and persistence:

- **`show`** prints only public/current state (domain, endpoint, server public
  key) and next-step help; it never prints `dom.psk`, `ca.key` or
  `server.x25519`.
- **`invite`** adds a client certificate/peer projection only. It never
  rotates or overwrites the CA, domain PSK or server identity, and never reissues
  existing clients' credentials.
- **`verify`** validates persisted state, runtime projection and the `cpusrv`
  listener readiness; it is non-destructive.
- **`activate`** runs after factotum is mounted and before `cpusrv` accepts
  sessions. It idempotently reloads the persisted CA/server identity/PSK and
  reproduces the CRL, users and peer certificates into the runtime namespace.
  It never generates or rotates anything. After a Pi reboot the user only needs
  to reconnect the existing client profile.
- Writes are atomic: secrets are `0600`, public material `0644`. Existing CA,
  PSK and server identity are never overwritten implicitly. Rotation requires a
  separate explicit command and is out of initial scope.

Persistent layout:

```text
/adm/mesh/<domain>/            # default /adm/mesh/glenda.r9/
  ca.key                       # 0600, lab-only authority secret
  ca.pub                       # public
  dom.psk                      # 0600
  server.x25519                # 0600
  revoked.roar                 # signed CRL
  users                        # signed directory source
  users.sig                    # directory signature
  peers/
    <server-node>.cert         # public server certificate
    <client-node>.cert         # public client certificate
  clients/
    <client-name>.invite       # optional non-secret metadata only
```

Runtime projection:

- `/n/dom/<domain>/revoked.roar`
- `/n/dom/<domain>/users` and `users.sig`
- `/n/dom/<domain>/peers/<node>.cert`
- `/mnt/factotum/ctl`: `mesh_ca`, server `mesh_id role=server`, and domain
  `mesh_peer !psk`

Useful Pi checks (hardware-pending; see acceptance checklist):

```rc
meshsetup show
meshsetup verify
ls -l /adm/mesh/glenda.r9
# ca.key, dom.psk, server.x25519 are 0600; ca.pub/public certs are 0644
```

## 3. Desktop enrollment: `r9term-desktop enroll --name`

On a macOS or Linux desktop with the built client:

```sh
tools/r9term/target/release/r9term-desktop enroll --name my-mac
```

Or through the flake app (use `--` before subcommand arguments):

```sh
nix run .#r9term-aarch64-darwin -- enroll --name my-mac
nix run .#r9term-x86_64-linux -- enroll --name my-mac
```

Non-interactive enrollment helpers (tests/scripted hosts; the URI file is
secret and never passed as a `--uri` argument): `enroll --name <name>
--uri-file <path> --sas <6digits> --no-connect`, with optional `--user`,
`--domain`, `--epoch`, `--width`, `--height`. Profiles live under
`$R9TERM_CONFIG_DIR` (or the platform config dir): `profiles/<name>/client.key`
and `enrollment`, directories `0700`, files `0600`.

The client:

1. Creates or reuses a local profile directory with restrictive permissions
   (`0700` directories, `0600` secret files under the platform-appropriate
   config directory; Android's Keystore storage remains separate).
2. Generates the client's static X25519 secret locally and zeroizes temporary
   copies.
3. Prints the client's X25519 **public** key and asks the user to run
   `meshsetup` on the Pi.
4. Accepts the `r9enroll://v1/...` URI by paste or file path (no camera input
   required).
5. Verifies the bundle structure, domain, certificates, SAS and endpoint.
6. Saves the enrollment material securely and connects using `Login::Enrolled`,
   which presents the stored static secret and signed certificate (instead of
   a random secret and an empty certificate).
7. Never prints or stores the client's private key outside its protected
   profile, and never places secrets in command arguments.

### SAS confirmation

`meshsetup` displays a six-digit SAS alongside the QR/URI. `r9term-desktop`
recomputes the SAS from the `R9QR1` payload and asks you to confirm it matches
the value shown on the Pi before saving/connecting. A mismatch, malformed URI,
wrong domain, invalid certificate chain, or endpoint mismatch must abort the
enrollment without saving or connecting. Do not accept a mismatch.

(The installer's node-join SAS is a separate 8-hex `xxxx-xxxx` plus four-word
code between `inst` and `domctl pending`; do not confuse it with the six-digit
`r9term`/`meshsetup` client enrollment SAS.)

## 4. Saved-profile reconnect after reboot

After the Pi reboots, `meshsetup activate` runs automatically before `cpusrv`
accepts sessions and restores the persisted runtime projection. Reconnect the
existing client without re-running enrollment or rotating keys:

```sh
tools/r9term/target/release/r9term-desktop connect --name my-mac
```

The equivalent flag form is `r9term-desktop --enrolled-profile my-mac`. Both
use the saved enrolled profile (static secret, signed certificate, domain PSK,
Pi server public key, domain, user and endpoint). Reconnecting never generates
a new client key or asks the Pi to reissue a certificate.

## 5. Existing pinned and `profile-v2` modes are unchanged

Enrolled login is additive (`Login::Enrolled`). Do not alter the existing
modes:

- **Pinned mode** (current explicit flags; `Login::Pinned`):

  ```sh
  tools/r9term/target/release/r9term-desktop \
    -h cpu.lab.r9 -p 17010 -u glenda -d lab.r9 \
    --psk "$(printf '11%.0s' {1..32})" \
    --server-pub "$(printf '22%.0s' {1..32})"
  ```

  Pinned mode keeps its existing pinned handshake and empty-certificate
  behavior. Supplying only one half is refused; use both or use enrolled mode.
- **Certified `profile-v2` mode** (`Login::Certified`):

  ```sh
  tools/r9term/target/release/r9term-desktop --profile-v2 work \
    --factotum-rpc /mnt/agent/rpc
  ```

  Its dedicated profile/remote-factotum behavior and dump/mixed-credential
  refusals remain unchanged.
- Pinned and `profile-v2` tests must stay green; the enrolled path adds tests
  proving it presents the saved certificate and matching static secret rather
  than the old empty-certificate path.

## 6. Adding a second client

Without rotating existing state:

1. On client 2 run `r9term-desktop enroll --name <second-name>` and copy its
   printed public key.
2. On the Pi run `meshsetup invite`, supply the second public key, and confirm
   the domain/endpoint (no CA/PSK/server key changes). `meshsetup` signs a new
   `NODE | USER` certificate and displays its QR/URI plus SAS.
3. Import the URI on client 2, confirm the SAS, save and connect.
4. Verify client 1 still reconnects with its existing profile and access; the
   invite must not modify client 1's certificate/access.

## 7. Stale or missing CRL recovery

The signed CRL is persisted as `revoked.roar` and projected to
`/n/dom/<domain>/revoked.roar`; consumers validate it and enforce monotonic
`crl_seq` anti-rollback. A missing or stale CRL fails closed — never delete the
CRL, downgrade validation or hand-edit the projection to bypass it.

Recovery steps:

1. Run `meshsetup verify` to distinguish persisted-state, runtime-projection
   and listener problems.
2. If the persisted signed CRL is present/current but only the runtime
   projection is missing/stale, run `meshsetup activate` to re-project it
   idempotently (no key rotation), then re-run `meshsetup verify` and confirm
   `cpusrv` accepts sessions.
3. If `revoked.roar` is missing, corrupt or its sequence is stale, restore the
   current signed CRL from the domain authority/backup or regenerate it with
   the authority tooling (for example `domctl pack-crl` on the authority),
   place it atomically with public permissions, then run `meshsetup activate`
   and `meshsetup verify`.
4. If the authority itself is unavailable, stop rather than bypassing CRL
   checks; out-of-scope rotation/revocation workflows require a separate
   explicit authority operation.

## 8. Bare-metal acceptance procedure (hardware-pending)

> **Status: hardware-pending.** No bare-metal pass is claimed in this branch.
> The commands below are the required Pi + desktop procedure using the
> implemented flags above.

On the Pi (default image, serial console logged):

```rc
meshsetup
# accept/override domain glenda.r9 and endpoint <pi-wireless-ipv4>:17010
# run the desktop enroll command below, paste its public key when prompted
# verify QR/URI and SAS are displayed, then copy URI to the desktop
meshsetup verify
```

On macOS/Linux:

```sh
tools/r9term/target/release/r9term-desktop enroll --name my-mac
# paste r9enroll://v1/... URI; confirm six-digit SAS matches the Pi
# confirm connection reaches the remote rio session
```

Reboot the Pi, then reconnect on the desktop:

```sh
tools/r9term/target/release/r9term-desktop connect --name my-mac
```

Expected evidence (record host/composed/bare-metal separately):

- Pi `meshsetup verify` succeeds; domain `glenda.r9`, endpoint
  `<ipv4>:17010`, server public key and `cpusrv` listener readiness reported.
- `/adm/mesh/glenda.r9/ca.key`, `dom.psk`, `server.x25519` exist with `0600`
  permissions; public files with `0644`.
- Client profile directory is `0700` with `0600` secret files; the printed
  public key matches what the Pi certifies; the client private key never
  appears in the URI/QR, command line, Nix, logs or UART capture.
- Enrolled handshake succeeds and reaches remote `rio`; the UART log contains
  no private key or PSK. Reconnect after Pi reboot succeeds using the same
  profile without reissuing keys.
- **Negative evidence:** SAS mismatch, malformed URI, wrong domain/CA/PSK/
  server public key or mismatched client secret is refused; a second
  `meshsetup invite` leaves the first client's access intact; stale/missing
  CRL fails closed and is recoverable via signed CRL restore + `activate`.
