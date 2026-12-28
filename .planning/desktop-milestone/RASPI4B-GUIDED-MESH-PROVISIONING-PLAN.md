# Guided mesh provisioning for the default Raspberry Pi image and desktop clients

Date: 2026-12-22  
Status: implemented and host-verified (2026-12-23); composed guest and Pi bare-metal evidence pending

## 1. Goal

Provide a small, guided flow that lets a user boot the default Raspberry Pi image, log in as `glenda`, provision remote CPU access, and connect an `r9term` client without manually assembling a CA, server identity, CRL, signed user directory, and client certificate.

The flow must work with the existing desktop `r9term` client on macOS and Linux and reuse the existing Android enrollment protocol. It must not require a public enrollment service or embed secrets in Nix.

## 2. Current blockers

- The image contains only a test-only client identity for `glenda`, not a server identity or domain PSK.
- The bundled fixture CA is for `r9`, while generated `cpusrv` uses `glenda.r9`.
- `cpusrv` requires a CA-signed client certificate. Desktop pinned mode currently generates a random client key and sends an empty certificate, so `--psk` plus `--server-pub` is not sufficient.
- `domctl invite` can create an offline enrollment bundle, but there is no guided server-provisioning command and desktop `r9term` cannot consume that bundle into its handshake.
- `/n/dom` is a ramfs in the default desktop flow, so provisioning also needs an idempotent activation path after reboot.

## 3. Design decisions

### Use offline enrollment; do not add a new wire protocol

Reuse the existing `R9QR1` offline bundle and `r9enroll://v1/` URI. The bundle already carries:

- domain and CA public key;
- the client's CA-signed `NODE | USER` certificate;
- the Pi's CA-signed `NODE` certificate and X25519 public key;
- the Pi's dial string;
- optionally, the domain PSK.

No online `enrollsrv`, ticket endpoint, or second enrollment format is needed for the first implementation.

### Client private keys never leave the client

Each client generates and retains its own X25519 static secret. Only its public key is given to the Pi. The Pi signs a certificate for that public key. The offline QR contains the signed certificate and domain PSK, not the client's private key.

### Add an enrolled login mode to desktop `r9term`

Do not force the existing certified `profile-v2` agent model onto this small flow and do not alter its behavior.

Add `Login::Enrolled` to `r9term-desktop`, containing:

- the locally generated client static secret;
- the client's signed certificate;
- the domain PSK;
- the Pi's X25519 public key;
- domain, user, and endpoint.

Generalize the current pinned handshake so enrolled mode presents the stored static secret and certificate instead of a random secret and `MeshCert::empty()`. The existing pinned and `profile-v2` modes remain unchanged.

### Image-side package is `meshsetup`; desktop remains a host application

Add a native r9 userland package named `meshsetup` to `r9pkgs` and to the default Pi image's `environment.systemPackages`.

`r9term-desktop` remains a host-side macOS/Linux application exposed through the existing flake apps. It is not an r9pkgs guest binary. The enrollment profile it produces is portable across supported host platforms.

### Single-node lab flow, with production boundaries explicit

The first flow is for a single Pi and directly enrolled clients. The Pi may hold the lab CA private key so it can issue client certificates. Production deployments should keep the authority on a separate machine; that is out of scope for this small flow.

The existing `glenda:glenda` console login remains a local test credential. New domain keys are generated randomly and are never compiled into the image.

## 4. User experience

### First client: desktop

Proposed command:

```sh
r9term-desktop enroll --name my-mac
```

The client:

1. Creates or reuses a local profile directory with restrictive permissions.
2. Generates the client's static secret locally and zeroizes temporary copies.
3. Prints the client's X25519 public key and asks the user to run `meshsetup` on the Pi.
4. Accepts the `r9enroll://v1/...` URI by paste or file path; camera input is not required.
5. Verifies the bundle structure, domain, certificates, SAS, and endpoint.
6. Saves the enrollment material securely and connects using `Login::Enrolled`.

Subsequent connections use the saved enrollment:

```sh
r9term-desktop connect --name my-mac
```

The existing flag-based remote modes remain available. `connect` is a proposed explicit subcommand; if preserving the current CLI is simpler, `r9term-desktop --enrolled-profile my-mac` is acceptable.

### On the Pi

Run:

```rc
meshsetup
```

The wizard:

1. Defaults the domain to `glenda.r9`, matching generated `cpusrv`.
2. Defaults the CPU endpoint to the Pi's current wireless IPv4 address and port 17010, with an override for another NIC/address.
3. Creates the domain CA and `dom.psk` only if they do not already exist.
4. Creates and certifies the Pi's server `NODE` identity only if absent.
5. Creates the signed user directory and initial CRL, defaulting the first client to `glenda`, UID 1000, and the existing CPU-access group bit.
6. Loads/projects the CA, server identity, PSK, CRL, users, and peer certificate into factotum and the runtime namespace.
7. Ensures `cpusrv` is running with the same domain and reports readiness.
8. Prompts for the client's public key, signs the client's `NODE | USER` certificate, and displays both the QR and copyable `r9enroll://` URI plus the six-digit SAS.
9. Prints a short next-step instruction for the client. It never prints private keys or the PSK as text.

Additional commands should remain small:

```rc
meshsetup show       # current domain, endpoint, server public key, and next-step help
meshsetup invite     # enroll another client without rotating existing state
meshsetup verify     # validate persisted state, runtime projection, and listener
meshsetup activate   # idempotently restore runtime state after reboot
```

### Reboot behavior

`meshsetup activate` runs after factotum is mounted and before `cpusrv` accepts sessions. It reloads the persisted CA/server identity/PSK and reproduces the CRL, users, and peer certificates into the runtime namespace. It does not generate or rotate anything.

After the Pi reboots, the user should only need to reconnect the existing client profile.

## 5. Persistent state and runtime projection

Use a persistent layout such as:

```text
/adm/mesh/glenda.r9/
  ca.key                 # 0600, lab-only authority secret
  ca.pub                 # public
  dom.psk                # 0600
  server.x25519          # 0600
  revoked.roar           # signed CRL
  users                  # signed directory source
  users.sig              # directory signature
  peers/
    <server-node>.cert   # public server certificate
    <client-node>.cert   # public client certificate
  clients/
    my-mac.invite        # optional non-secret metadata only
```

Runtime projection:

- `/n/dom/glenda.r9/revoked.roar`
- `/n/dom/glenda.r9/users` and `users.sig` where consumers expect them
- `/n/dom/glenda.r9/peers/<node>.cert`
- `/mnt/factotum/ctl`: `mesh_ca`, server `mesh_id role=server`, and domain `mesh_peer !psk`

Rules:

- Writes are atomic and use `0600` for secrets and `0644` for public material.
- Existing CA, PSK, and server identity are never overwritten implicitly.
- `invite` adds clients only; it never rotates the CA, PSK, or server key.
- Rotation requires a separate explicit command and is out of the initial scope.
- Secrets never enter Nix, serial logs, status files, invitation metadata, or process arguments.
- The offline QR is sensitive because it contains the domain PSK; display it only on explicit request and warn the user.

## 6. Implementation workstreams

### WS-A — `meshsetup` core and wizard

Create `sys/src/libstd_r9/examples/meshsetup/` using the existing `domctl` certificate/CRL builders and factotum file interfaces.

- Implement persistent-state validation and idempotent creation.
- Implement CA/server/client certificate issuance and signed users/CRL generation.
- Implement factotum ctl updates without duplicate keys or secret logging.
- Implement runtime projection and `activate`, `show`, `invite`, and `verify`.
- Detect the default wireless IPv4 endpoint while allowing explicit selection of wired, wireless, or another address.
- Reuse `domctl invite --mode offline` logic for the QR and SAS rather than duplicating its encoding.

### WS-B — Desktop enrolled login and profile storage

Update `tools/r9term/crates/r9term-desktop` and shared enrollment code as needed.

- Add `Login::Enrolled` and use the stored client secret/certificate in Message 1.
- Parse and validate the existing offline bundle through `r9term-proto`.
- Implement `enroll --name` and saved-profile reconnection.
- Store profiles under the platform-appropriate config directory with `0700` directories and `0600` secret files.
- Keep Android's existing Keystore path separate; share protocol and validation code, not storage assumptions.
- Preserve pinned and `profile-v2` behavior and add tests proving the enrolled path no longer sends an empty certificate.

### WS-C — r9pkgs and activation integration

- Add `meshsetup` to `systemNames` in `nix/pkgs/r9pkgs.nix` with the appropriate binary mapping.
- Add it to `nix/profiles/raspi4b.nix` `environment.systemPackages`.
- Add the standard build path: `cargo xtask std --arch aarch64 --program meshsetup` and host tests through `cargo xtask test-user`.
- Insert `meshsetup activate` after factotum readiness and before `cpusrv` session acceptance.
- Keep `cpusrv` and the activation domain on `glenda.r9`.
- Add Nix parity fixtures proving package presence, activation order, and no inline secrets.

### WS-D — Documentation and verification

- Add a short default-image guide with the exact Pi and desktop commands.
- Document security boundaries, QR sensitivity, persistence, adding another client, and recovery from a missing/stale CRL.
- Record host, composed, and bare-metal evidence separately.

## 7. Parallel execution

1. **WS-A and WS-B can proceed concurrently** because the existing offline bundle is already the interface contract.
2. **WS-C can proceed concurrently** with package scaffolding and activation fixtures, integrating with WS-A for the final `activate` behavior.
3. **WS-D starts with test fixtures and documentation**, then performs composed and hardware integration after WS-A/WS-B land.

Avoid having WS-A and WS-B independently alter the bundle format. It is frozen for this implementation.

## 8. Tests and acceptance

### Unit and host tests

- Wizard creation is idempotent and never rotates existing state.
- Secret permissions and atomic writes are correct; logs and ctl listings never expose secrets.
- Server and client certificates verify against the generated CA and bind the expected public keys.
- The generated `cpusrv` domain, CRL, users, and server identity agree.
- Desktop enrolled handshake presents the saved certificate and its matching static secret.
- Wrong PSK, wrong CA, wrong server public key, malformed URI, and mismatched client secret are refused.
- Existing pinned and `profile-v2` tests remain green.
- r9pkgs/Nix parity proves `meshsetup` is staged and activation runs in the required order.

### Composed acceptance

Using a real `cpusrv` fixture and desktop client:

1. Run the wizard from a pristine default-image state.
2. Generate a client public key and offline invitation.
3. Complete an enrolled desktop handshake and reverse `/mnt/term` session.
4. Verify the session is not using the old empty-certificate path.
5. Restart from persisted state and reconnect without reissuing or rotating keys.
6. Add a second client without changing the first client's access.

### Bare-metal acceptance

On the default Pi image and a macOS or Linux desktop:

1. Boot, log in as `glenda`, and run `meshsetup`.
2. Run `r9term-desktop enroll --name my-mac` and supply its public key to the Pi.
3. Import the URI, confirm the SAS, and reach the remote rio session.
4. Reboot the Pi and reconnect using the saved client profile.
5. Confirm no private key or PSK appears in the UART log.

## 9. Explicitly out of scope for the first version

- Public/online ticket enrollment and running `enrollsrv`.
- Production separation of the domain authority from the Pi.
- CA/PSK/server-key rotation and revocation workflows beyond validating the initial CRL.
- OS keychain integration; the initial desktop backend uses restrictive file permissions and zeroization.
- Camera capture on desktop; paste/file import is sufficient.
- Changing the existing pinned or `profile-v2` protocols.


## 10. Implementation evidence (2026-12-23)

- [x] `meshsetup` crate under `sys/src/libstd_r9/examples/meshsetup`: idempotent create, invite, show, verify, activate, join, CA/server/client certs, signed users/CRL, factotum ctl + `/n/dom` projection, default `glenda.r9`/17010 + endpoint overrides (`--address`/`--nic`/`--wireless`/`--wired`), 0600/0644 atomic writes, no secret output; 10 host tests pass; aarch64/x86_64 `std` builds pass.
- [x] Joined domains create no local CA; staged joined identity is accepted by live genesis (`staged_join_identity`); staged authority identity drives `r9-rebuild` genesis so `/adm/mesh`, NVRAM vault/PSK and generation agree (host tests in `inst/tests/factory_flow.rs`).
- [x] First-user vault is sealed via existing factotum R9VAULT v1; Wi-Fi credentials are appended sealed into the staged vault (`append_user_vault_secrets` + `LiveNetworkIntegration::seal_secrets`), never Nix/log/argv/QR.
- [x] Offline `R9QR1`/`r9enroll://v1/` bundle reused unchanged; invite returns URI/QR on explicit request only plus six-digit SAS; client private key never generated/seen by Pi.
- [x] Desktop `r9term-desktop`: `Login::Enrolled` with locally generated zeroizing X25519 secret + signed cert/PSK/server key; `enroll --name`, `connect --name`, `--enrolled-profile`, `--uri-file`/`--sas` for scripted hosts; profile dirs `0700`/files `0600`; pinned and profile-v2 unchanged; 34 lib + 8 enrolled integration tests pass; r9term-proto tests pass.
- [x] Real `cpusrv` e2e handshake suite passes (28 passed, 1 ignored). Added `tools/r9term/crates/r9term-desktop/tests/enrolled_cpusrv.rs`: a stored desktop enrolled profile completes Phase 1/Phase 2 against the real cpusrv session responder and factotum core and reaches the shell launch (commit `8874cdcf`).
- [x] Nix/profile integration: `meshsetup` in `r9pkgs.nix`/`sys/src/lib/r9-nixcfg/src/pkgs.rs`/`nix/profiles/raspi4b.nix`; `system.activationScripts.meshsetup-activate` runs after factotum/ramfs mount and before units start with `--no-start-cpusrv` (supervisor owns cpusrv on desktop); `cargo xtask test-user` includes meshsetup.
- [x] Guides: `docs/installer/mesh-enrollment-and-r9term.md` and `acceptance.md` reconciled with implemented flags (`enroll --name`, `connect --name`, `meshsetup --address/--nic`, etc.).
- [ ] Bare-metal A25–A29 (Pi 4B serial + desktop enrolled rio + reboot reconnect + UART secret scan) remain **hardware-pending**.
