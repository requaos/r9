# Login step 6: `auth/enroll` for r9 nodes

Branch `feat/login-step6-enroll`.  It is built on `feat/cpu-mnt-term` and has
`feat/login-steps-2-4` (steps 2-5) merged in.  Host-tested only.  No QEMU or
`nix run .#boot-*` gate was run.  No kernel change is needed.

## Flow

1. **Keygen in factotum.** The ctl line is
   `key proto=mesh_id dom=<d> !priv? [force]`.
   - factotum draws the X25519 secret itself.
   - It holds the secret as a pending key:
     `proto=mesh_id dom=<d> role=enroll pub=<hex> !priv`.
   - `role=enroll` matches neither `role=client` nor `role=server`, so
     `noise_ik` never uses an uncertified key.
   - A ctl read shows `pub=` and `!priv?`, never the secret.
   - If the domain already has a `mesh_id` with a `cert=`, keygen is refused
     unless the line says `force`.
2. **Claim.** `auth/enroll` parses the invite with `r9term_proto::qr_enroll`
   (the shared parser), builds the 80-byte `ClaimRequest` from `pub=` and
   the invite token, and exchanges it for an `R9EB1` bundle.
   - Two transports: `/mnt/enroll/claim` (mounted) or `tcp!h!p` (9P, through
     `r9_9p::client`, which moved there from auxtools).
   - The claim body is a MAC under the invite token, not a signature, so no
     private-key operation is needed. Proof of possession is step 5.
3. **Verify.** `verify_enroll_bundle_as` checks:
   - the trust anchor from the invite (`mesh_ca`) and, when the bundle has
     one, the delegated issuer;
   - the CRL, when one is given (`-c`, or `/n/dom/<d>/revoked.roar` if it
     exists). It is verified with `SignedCrlHeader::decode_and_verify_chained`;
   - the role: node means `NODE` without `USER`, user means `NODE|USER`.
     `AUTHORITY` is never accepted;
   - that the certificate binds the pending key;
   - that the bundle's gateway is the invite's.
4. **Domain PSK** (owner decision 2026-12-16: enrollment always stores it).
   - `R9EB1` flag `0x02` appends the PSK XORed with
     `Keyed_BLAKE3(token, "r9 enroll psk" || pub)`. Only the invite's
     holder can read it, and only for the key it claimed.
   - enrollsrv's `psk=` sets it.
   - An offline `R9QR1` may end with the 32-byte PSK (`domctl invite --mode
     offline --psk`).
   - If neither form carries a PSK, enrollment fails with a clear error and
     no vault is written.
5. **Install.** factotum receives, in order:
   - `mesh_ca` (if it is absent; a different `pub` for the domain is
     refused);
   - `mesh_crl path=` (when a CRL path was given);
   - the domain `mesh_peer !psk`;
   - the gateway `mesh_peer node= rs= !psk`;
   - `key proto=mesh_id dom=<d> cert=<hex> [subca= subca_pub=]` with no
     `!priv`. This completes the pending key. factotum re-verifies the
     certificate against `mesh_ca` (and the delegate) and `mesh_crl`, checks
     that the secret derives `pub`, and replaces the domain's other `mesh_id`
     keys. Installing the same certificate again is a no-op.
6. **Proof of possession.**
   - `auth/enroll` dials the invite's `edge_dial` and runs `noise_ik` as the
     client in meshsession's raw framing, with aname `enroll/pop`.
   - The gateway end is `enroll::pop::serve`: `auth/enroll -p dom notifykey`,
     with the call on fd 0 (listen).
   - Its factotum verifies the certificate. From the grant (read through
     `attr`) it builds the 56-byte `PopProofRecord` under enrollsrv's
     `pop_notify_key` and writes it to `/mnt/enroll/pop` (file or `tcp!`).
   - Message 2 leaves only after enrollsrv has accepted the record. A
     finished handshake therefore means the certificate is `ACTIVE`.
   - It admits node and user certificates (`meshsession::raw::server_with`,
     a pluggable gate).
7. **Vault.** The ctl line is `seal dom=<d> vault=<path> !passphrase=<p>`.
   - factotum writes the certified `mesh_id`, `mesh_ca`, every `mesh_peer`
     (the PSK among them) and `mesh_crl` as step 4's `R9VAULT` (Argon2id
     `DEFAULT_KDF`). It goes through the new `Env::write_file`, and the r9
     shell uses `std::fs::write`.
   - `ctl unlock`, `factotum -v` and login reopen it. The tests check this
     round trip.
   - The passphrase is prompted twice on `/dev/cons` under `rawon`
     (`factotum::getkey::readcons`). `-n` skips sealing.
   - Default paths: `/adm/keys/<dom>.vault` for a node and
     `/usr/<name>/lib/mesh.vault` for a user.
8. **User directory** (owner Q1). A user enrollment prints what the authority
   must run before the person can log in:
   `domctl users add dom=<d> name=<n> uid=<uid>` and then
   `domctl users sign dom=<d> ca_key=…`.  This step does not implement the
   directory.

Offline invites (`R9QR1` kind 2) follow these steps:

1. `auth/enroll -k dom` makes the key and prints `pub`.
2. The authority issues a certificate for that key with
   `domctl invite --mode offline --peer-pub … --psk …`.
3. `auth/enroll <offline invite>` verifies it, installs it and seals it.

There is no claim and no proof-of-possession step, because the authority
saw the key directly.  Offline bundles are user certificates only, because
the parser requires `NODE|USER`.

## Node vs user certificates

- `domctl invite --role node|user` (default `user`) writes `role=` into the
  ticket.
- enrollsrv mints `NODE` alone for a node ticket, where uid 0 is allowed,
  and `NODE|USER` for a user ticket or a ticket without `role=`.
- It never mints `ANON_UID`.

## Merge with `feat/login-steps-2-4`: conflict resolution

- The login branch's factotum (noise_ik, rpc, lib and vault) wins.  The
  server `done` is 80 bytes (owner decision 2026-12-16 drops the cpu
  branch's extended grant).
- So that services can still read the grant, the `attr` rpc now names it for
  every verified peer after `done`:
  `peeruid= peerserial= peermask=0x… peerflags= peerepoch=`.
  `peeruser=` and `peergroups=` still appear for user certificates only.
- meshsession's `ServerFactotum::read_done` reads the 80 bytes and then
  `attr`.  The delegated-parent fields are 0 because factotum's server
  verifies against the root only.
- cpusrv and the meshsession tests pass on it.
- `ninep::FACTOTUM_SERVER_DONE_LEN` (111) is left in meshsession unused.  It
  is stale and belongs to whoever reconciles cpusrv.
- Step 6's interim `VaultSink` seam was replaced by the R9VAULT write
  described above.
- cpusrv `namespace_spawn.rs`: this branch's comment is kept.  All
  `CoreCtx` users gain `legacy: false`.

## Known gaps

- **Delegated issuers at the gateway.** Closed on `fix/noise-ik-subca-chain`.
  - The installed `mesh_id` keeps `subca= subca_pub=`.  The client presents
    the delegate in Message 1: flag `AUTH_FLAG_HAS_CHAIN` (0x02), then one
    more sealed block of 184-byte records (`msg1_len(n)`, 296 + 216 for one
    delegate).  Raw framing sends it under the hello `r9mesh2\0` with a u16
    length.
  - The server, install, unlock and the login supervisor all verify through
    `MeshCert::verify_presented` and re-check the delegate against the CRL.
    `done` carries the parent's serial and uid, and `attr` carries
    `peerissuer=`.
  - A root-signed client still sends the 296-byte Message 1.  An old server
    refuses the longer one, but it already refused delegated leaves.
- **Forced re-enroll.**
  - The old identity is replaced at install, which is before the proof of
    possession.
  - If the proof then fails, the device holds a certificate that enrollsrv
    reaps into the CRL after `pop_ttl`.
- **Epoch.** The epoch is the bundle's `current_epoch` unless `-E` is given.
  The signed-CRL epoch (Q4) arrives with step 9.
- **Vault file mode.** `Env::write_file` does not set mode 0600.  The vault
  directory's permissions govern it.
- **Gateway staging.** No image starts the gateway responder (`-p`) as a
  listen service yet.  It needs a service file plus enrollsrv's notify key
  on the gateway.
- **HTTPS endpoints.** The r9term-style `https://` endpoints are not dialed.
  Pass `-e /mnt/enroll` or `-e tcp!h!p`.

## Tests (host)

- factotum `meshkey::tests` (7):
  - keygen: the pending key is unusable by `noise_ik`, and no secret appears
    in ctl or rpc output;
  - keygen refuses what factotum sets itself;
  - install is idempotent;
  - install refuses a wrong key, a wrong domain, a forged signature, an
    `AUTHORITY` certificate and a revoked serial;
  - forced re-enroll;
  - install through a delegated issuer;
  - `seal` → `unlock` round trip, with no vault written without the PSK.
- enroll `tests` (8), end to end over socket pairs.  They use the device
  factotum core, the gateway factotum core, the real enrollsrv core served by
  `r9_9p::serve`, and invites from the real `domctl invite`.  They cover:
  - a node enrolls, enrollsrv flips it to `ACTIVE`, and the vault reopens
    with the key and the PSK;
  - a user enrollment produces a directory request;
  - the private key is absent from every ctl/rpc reply, the claim, every
    environment file except the sealed vault, and the scratch dir;
  - a wrong invite, an expired invite and a garbage invite are refused;
  - the wrong role is refused, and a missing PSK is refused;
  - a certificate for another key is refused;
  - a CRL-revoked delegated issuer is refused;
  - re-enrolling needs `force`, and `force` replaces the identity.
- enrollsrv: a node ticket mints a NODE-only leaf; a bundle carries the PSK
  wrapped.
- domctl: node-role invites.
- r9term-proto: PSK wrap round trip, role-aware verify, short payload bound.
