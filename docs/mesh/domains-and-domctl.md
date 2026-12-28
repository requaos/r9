# Mesh domains and `domctl`

> **Status:** Current implementation; host tests and venue boundaries are noted below. Canonical coordination, witness, and CRL publication are host-tested; no production HSM, live multi-domain authority venue, or physical custody evidence is claimed.
> **Verified against:** 2026-12-28 canonical mesh/RBAC cutover source.
> **Scope:** Domain and node identifiers, authority certificates and issuance, canonical credentials, signed user directories, CRLs and CRL synchronization, publication/witness state, and the `domctl` operator surface. Enrollment and service discovery are in [Discovery and enrollment](discovery-and-enrollment.md); unified policy is in [RBAC and quotas](rbac-and-quotas.md).

The canonical mesh identity stack is one implementation across `crypto::identity`, the `r9-issuer` and `r9-identity-store` libraries, `domctl`, `meshsetup`, `enrollsrv`, and `crlsync`. The discovery beacon, identity certificate/credential/directory/CRL, authorization policy, membership views, CPU clone reply, Roads activation, migration identity, and telemetry are independent protocol namespaces, not versions of one protocol. Older certificates, CRLs, directories, ledgers, publications, selectors, and masks are rejected; there is no dual decoder, conversion, reset-on-missing, or legacy fallback.

Current `domctl` exposes two operator subcommands, `domctl invite` and `domctl rbac`. Certificate issuance is implemented by the `domctl::issue` host library and exercised by `enrollsrv` and issuer integrations; durable directory, CRL, vault, and guided provisioning artifacts are created and verified by `meshsetup`, `enrollsrv`, and `crlsync`. The former legacy authority CLI commands are not present and unknown subcommands fail.

## Domain hash and NodeId

```text
domain_hash = BLAKE3-128("r9 mesh authdom" || exact_domain_name_bytes)
NodeId      = BLAKE3-128("r9 mesh node id" || static_x25519_public_key)
```

(`BLAKE3-128` above is the same unkeyed BLAKE3-128 used by `hash_auth_domain` and `node_id_from_pubkey` in [`crypto/src/mac.rs`](../../crypto/src/mac.rs).)

A `NodeId` identifies a static transport key, not an IP address, login UID, certificate serial, or beacon signing key. A certificate binds that key to a domain, role, validity window, serial, subject principal, group commitment, and for leaf roles an Ed25519 beacon signing key.

An `AUTHORITY` certificate uses a dual-key binding:

```text
authority_binding_id = BLAKE3-128("r9 mesh auth key" || x25519_public || ed25519_signing_public)
```

The transport NodeId is still derivable from the X25519 key, but it is not the value stored in the authority certificate's `node_id` field. The authority certificate's signed body carries the delegated subject issuer ID and subject Ed25519 signing key at bytes `144..192`.

Sources: [`crypto/src/identity.rs`](../../crypto/src/identity.rs), [`crypto/src/identity/credential.rs`](../../crypto/src/identity/credential.rs), [`crypto/src/identity/wire.rs`](../../crypto/src/identity/wire.rs), and [`crypto/src/mac.rs`](../../crypto/src/mac.rs).

## Canonical identity envelopes

### Certificate (`R9MC`, 256 bytes)

The canonical certificate is fixed-size 256 bytes. Bytes `0..192` are signed by the issuer with label `r9 mesh cert\0`; bytes `192..256` are the Ed25519 signature. Byte `4` is reserved zero (a nonzero former version value is rejected). Role flags are `NODE=1`, `NODE|USER=3`, and `AUTHORITY=4`; any other value is invalid.

| Bytes | Field |
|---|---|
| `0..4`, `4`, `5` | magic `R9MC`, reserved zero, role flags |
| `6..8`, `8..10` | issuer KID; subject KID (authority only, else zero) |
| `10..12`, `12..14`, `14..16` | valid-from epoch, expires epoch, reserved zero |
| `16..32`, `32..48` | domain hash; issuing issuer ID (nonzero) |
| `48..56`, `56..64` | issuer-local serial `u64` (nonzero); subject UID for users, else zero |
| `64..80`, `80..112` | node ID; static X25519 public key |
| `112..144` | group commitment `BLAKE3("r9 mesh groups\0" || domain || exact R9IDSET\0 frame)` |
| `144..176` | beacon Ed25519 signing public key for `NODE` and `NODE|USER` (nonzero, canonical, non-small-order); for `AUTHORITY` this region holds delegated subject issuer ID `144..160` and subject Ed25519 public key `160..192` |
| `176..192` | reserved zero for leaf roles |

An `AUTHORITY` certificate is a chain parent, never a beacon leaf. A non-authority certificate with a zero, invalid, or small-order beacon key or nonzero reserved bytes is rejected.

### Credential (`R9CRED\0\0`)

A bundled credential is a 16-byte header followed by one or two certificate/set pairs:

```text
magic[8]="R9CRED\0\0" | total:u32 | count:u8 (1 or 2) | reserved zero[3]
count × (R9MC[256] || R9IDSET\0 frame)
```

Count 1 is a root-signed leaf; count 2 is a leaf followed by exactly its signing authority. Each group set is a canonical `R9IDSET\0` frame with its own length; the empty set is a present 32-byte frame. Maximum lengths are **65,808** bytes direct and **131,600** bytes delegated (minimum 304 and 592). Decoders reject old magics, nonzero reserved/trailing bytes, noncanonical sets, nonzero former version values, and old labels.

`ParsedCredential::verify(root, public_key, epoch, revocations)` checks the issuer signature, domain, issuer ID/KID, subject role, node ID/X25519 key binding, group commitment against the attached canonical set, group ceiling against the delegated parent, validity window (`valid_from <= epoch <= expires`), parent link/issuer match, emergency epoch floor, leaf and parent full certificate references in the revocation list, and named-UID revocation for `NODE|USER`. Equal serials under different issuers are independent.

### Signed user directory (`R9US`, 160-byte detached signature)

The directory body is Plan 9 `users` text rows (`id:name:leader:members`), where a user ID is canonical decimal and a group ID is `g` followed by canonical decimal. Rows must be parseable, IDs and names unique, leaders/members resolvable, and body size at most 1,048,576 bytes (max 65,536 rows, max line 4,096 bytes). Leaders and members never grant membership; verified user and group rows provide names/labels only, and the RBAC compiler binds directory labels to the verified sequence and digest.

| Offset | Size | Field |
|---:|---:|---|
| `0..4` | 4 | magic `R9US` |
| `4..6` | 2 | reserved zero (former version bytes rejected) |
| `6..8` | 2 | root KID `u16` |
| `8..16` | 8 | directory sequence `u64`, nonzero |
| `16..32` | 16 | domain hash |
| `32..48` | 16 | root issuer ID |
| `48..52` | 4 | users body byte length |
| `52..64` | 12 | reserved zero |
| `64..96` | 32 | BLAKE3 digest of the exact users body |
| `96..160` | 64 | Ed25519 signature over `r9 mesh users sig\0` || bytes `0..96` |

The detached signature is stored beside the users file (by convention `<users>.sig`). `VerifiedDirectory::verify` checks the pinned root, domain, issuer/KID, signature, body digest, row grammar, and inclusive sequence floor. Old directory version bytes/labels and unsigned or stale directories fail closed.

### Revocation list (`R9CRL\0\0\0`, 176-byte header)

| Offset | Size | Field |
|---:|---:|---|
| `0..8` | 8 | magic `R9CRL\0\0\0` |
| `8..12` | 4 | total bytes `u32` |
| `12..14` | 2 | signing KID `u16` |
| `14..16` | 2 | reserved zero |
| `16..32` | 16 | domain hash |
| `32..48` | 16 | signing issuer ID |
| `48..56` | 8 | domain CRL sequence `u64`, nonzero |
| `56..58` | 2 | minimum valid-from epoch |
| `58..60` | 2 | current epoch, nonzero |
| `60..64` | 4 | issuer entry count `u32` (≤4096) |
| `64..68` | 4 | UID set frame bytes `u32` |
| `68..80` | 12 | reserved zero |
| `80..112` | 32 | BLAKE3 body digest |
| `112..176` | 64 | Ed25519 signature over `r9 mesh crl\0` || bytes `0..112` |

The body is one canonical UID `R9IDSET\0` frame (empty frame allowed) followed by `count` entries `issuer_id[16] || revoked_serial_frame` with strictly increasing issuer IDs, nonempty serial sets, and no zero issuer or serial. Limits: max `16 × 4096` issuer bytes plus 16 MiB of set frames, total **16,842,928** bytes; at most 4,096 issuers; at most 4,096 revocations per update. Decoders verify exact length, reserved zero bytes, signature under the pinned root, body digest, canonical charged sets within aggregate budgets, sorted uniqueness, and rollback rules.

`VerifiedCrl::verify` authenticates the bytes and carries the source publication timestamp but is not itself a freshness decision. `CrlState::publish` enforces monotonic sequence/epoch/floor and same-sequence conflict rules; `CrlState::fresh(now)` applies the freshness policy. A missing, stale, corrupt, wrongly signed, rolled-back, or old-format list fails closed and never implies an empty revocation list.

### Publication and issuer state

Canonical publication uses files under a mode-`0700` store directory, with 48-byte stream headers and 32-byte BLAKE3 trailers:

- `pair` (`R9PAIR\0\0`) carries `R9US` header 160 bytes || users body || canonical `R9RBAC\0\0` policy image; `published_unix = 0`.
- `crl` (`R9LIST\0\0`) carries exact canonical `R9CRL\0\0\0` bytes and the trusted source publication time.
- `receipt` (`R9WIT\0\0\0`) carries one 407-byte canonical witness receipt `R9ACK\0\0\0`, signed under `r9 publication witness\0` by a key independent of the CRL and pair signer. The receipt commits to the pin history (`r9 publication pins\0` digest), optional pair floor, CRL signer/sequence/epochs/digest/publication time.
- Companion floor files `pair.floor`, `crl.floor`, `receipt.floor` hold the last committed 32-byte digest; rollback and stale-writer fencing are enforced on open/commit.

The issuer ledger (`R9ISSU\0\0`) has a 52-byte header, 34-byte binding entries (`kid:u16 || ed25519_pub[32]`), and a 32-byte BLAKE3 tag; max size **2,228,274** bytes. Directory names are lowercase hex(domain) `-` lowercase hex(issuer ID). Two durable copies (`ledger` and `floor`) are maintained: both equal, or `ledger` is the single allowed successor of `floor` (same bindings with increased watermark/retirement, or one appended binding at the same watermark). Missing/corrupt/rollback/wrong-issuer/nonzero-reserved state refuses issuance and is never reset to zero. Rotation appends a binding at the same watermark; retirement keeps history.

## Authority issuance, delegation, and rotation

[`domctl::issue`](../../sys/src/libstd_r9/examples/domctl/src/issue.rs) is the canonical host issuer library. It turns an approved order into a reserved, signed, witness-fenced credential:

- `Order` names the signer `AuthorityKey`, subject (`Node`, `User(uid)`, or delegated `Authority(AuthorityKey)`), issuer-signed Ed25519 beacon public key (zero only for an authority parent), full-width group `IdSet64`, validity epochs, and target (`Device` public X25519 key or an online `Ticket` with QR, expiry, and PoP TTL).
- `Order::digest` binds domain, pin key, signer key, validity, subject, beacon key, exact canonical group set frame, and target (device key or ticket body/expiry/PoP TTL) under the purpose-separated issuance approval label `r9 host issuance approval\0`. `Order::approve` requires the root seed matching the pinned root key and returns the 64-byte root signature. The approval is an administrative operation on trusted policy input, never a signature over an untrusted claim body.
- `Writer::open` requires an independently held `Witness` current checkpoint matching the issuer, active KID, and key, and the seed matching the key; the writer opens the `r9_issuer` ledger and fences each reservation with compare-and-set against the witness. `LedgerWitness` is a second independently provisioned ledger with an exclusive directory lock; its compare-and-set burns every intervening serial and rejects stale writers, retired issuers, or binding changes.
- `Writer::issue` checks `Subject::Authority` is not issued as a leaf; `Writer::delegate` delegates only under a root signer and rejects self/duplicate issuer/key. Signing verifies the exact root approval, rejects non-contributory X25519 public keys, checks the trusted snapshot's fresh CRL/epoch floor/validity, rejects a revoked named UID, verifies any delegated parent (root-signed, parent validity covers leaf, parent unrevoked, leaf groups are a subset of the parent ceiling), consumes a one-use online ticket durably only for a `Target::Ticket`, reserves the next issuer-local full-width serial, rechecks time and revocation after blocking transactions, and signs the leaf/authority certificate under `r9 mesh cert\0`. The completed credential is re-verified under the snapshot's pin and fresh CRL before return.
- Issuer state is durable and monotonic; a crash/restart or competing writer cannot reuse a serial, and missing/mismatched ledger or witness checkpoints refuse issuance. `enrollsrv serve` constructs the root issuer, ledger, independent witness ledger, publication store, durable owner/ticket book, and claims service for the online enrollment route; `domctl invite` renders invitations for already-issued credentials; `meshsetup` creates a local lab authority and its first identities, signed directory, CRL, and vault for guided single-node provisioning.

Root rotation installs an authenticated successor pin through trusted pin history; old pins remain valid only while their certificates remain acceptable. Delegated authority rotation installs a new parent certificate and leaves reference the new leaf issuer/KID. A key presented by a beacon or credential never replaces a pin. Revocation uses full references `(domain, issuer_id, serial)` for leaves and parents plus domain-scoped UID revocation for `NODE|USER`; renewing/replacing a credential or beacon signing key reserves a new serial and never resets issuer counters or replay state.

### Issuance sequence

This is the canonical host/service issuance path. Host tests exercise the ledger, witness, approval, delegation, expiry, rotation, and revocation behavior; no production witness/HSM deployment is claimed.

```mermaid
sequenceDiagram
    participant Op as Authority operator
    participant I as domctl::issue / enrollsrv
    participant L as Issuer ledger + witness
    participant P as Publication store
    participant V as Verifier / gateway
    Op->>I: trusted snapshot (pin, fresh CRL, epoch floor)
    I->>I: validate Order, exact approval, parent, groups, validity
    I->>L: reserve serial + compare-and-set witness checkpoint
    L-->>I: durable checkpoint + full CertificateRef
    I->>I: recheck time/CRL, sign R9MC/R9CRED\0\0
    I->>P: publish directory/policy pair and CRL streams + witness receipt
    I-->>V: credential / R9ENROL bundle / invitation
    V->>V: verify chain, pin, fresh CRL, full references, groups
```

## Canonical `domctl` and authority surfaces

`domctl` is built from [`sys/src/libstd_r9/examples/domctl/`](../../sys/src/libstd_r9/examples/domctl/):

```text
domctl invite offline TRUST CRL USER_CRED GATEWAY_CRED DIAL OUT [--uri-only]
domctl invite ticket TRUST CRL GATEWAY_CRED DIAL ENDPOINT   # 32-byte token on stdin
domctl rbac <compile|apply|explain|batch|member-add|role-grant|user-deny|...> [flags]
```

The `invite` subcommand renders canonical `R9QR\0` / `r9enroll://` invitations from existing canonical credentials and a trusted snapshot record (seven whitespace-separated fields: domain, issuer ID, root KID, root Ed25519 public key, epoch floor, published Unix time, and BLAKE3 digest of the exact CRL bytes) plus the exact pinned `R9CRL\0\0\0` file. It never signs credentials, registers tickets, or provisions identities; see [Discovery and enrollment](discovery-and-enrollment.md#canonical-enrollment) for both invitation forms and the offline/online flows.

The `rbac` subcommand is the canonical unified-policy tool:

| Command family | Purpose |
|---|---|
| `compile`, `apply` | Compile `/cfg/r9/rbac.nix`, sign the next full-`u64` sequence, self-verify, and atomically publish `/n/dom/<dom>/rbac.policy` (defaults) |
| `member-add`, `member-drop` | Edit role membership |
| `role-grant`, `role-ungrant`, `role-narrow`, `role-unnarrow` | Edit role grant/narrowing sets |
| `role-guard-deny`, `role-unguard-deny` | Edit non-overridable guardrail denies |
| `role-include`, `role-uninclude` | Edit role inheritance |
| `user-allow`, `user-unallow`, `user-deny`, `user-undeny` | Edit principal-specific ACLs |
| `user-role-add`, `user-role-drop` | Edit principal role overrides |
| `provider-enable`, `provider-disable`, `provider-ceiling` | Control Roads providers and quota ceilings |
| `set-quota-profile`, `scope-quota` | Define and bind quota profiles |
| `explain` | Show role, ACL, ceiling, quota, scope, and policy-sequence evaluation |
| `batch` | Apply newline-delimited mutations from stdin |

Flags accept `--name value`, `--name=value`, or `name=value`. `domctl rbac compile` defaults: `--dom` from the Nix configuration if omitted, `--nix /cfg/r9/rbac.nix`, `--out /n/dom/<dom>/rbac.policy`, `--users /n/dom/<dom>/users`, `--users-sig <users>.sig`, `--key /adm/keys/da.sign`, `--issuer` defaults to `[0x01; 16]` (always supply the real 32-hex issuer ID in deployment), `--kid 1`, `--epoch 1`. The signing key file contains a 32-byte seed as 64 hex characters; protect it and never place it in command arguments or logs.

The command verifies the signed users directory (`R9US`) against the selected root pin, loads and verifies any previous policy at the sequence floor, compiles mutations losslessly through the Rowan CST, encodes the canonical unified `R9RBAC\0\0` image (directory block plus membership, roles/scopes, explicit principals/projections, quotas), self-checks `decode_and_verify`, then atomically writes the edited Nix (if mutated) and the signed policy with `.tmp` + rename. The two file replacements are separate atomic writes, not one distributed transaction; local publication does not by itself prove every server reloaded it.

Examples:

```sh
# Compile, sign, self-check, and publish the current Nix source.
domctl rbac compile \
  --dom lab.r9 --nix /cfg/r9/rbac.nix \
  --out /n/dom/lab.r9/rbac.policy \
  --key /adm/keys/da.sign --issuer <32-hex-issuer-id>

# Inspect the winning evaluation without publishing.
domctl rbac explain \
  --principal local:1001 --scope / \
  --dom lab.r9 --nix /cfg/r9/rbac.nix \
  --out /n/dom/lab.r9/rbac.policy --key /adm/keys/da.sign

# Mutate and republish; the edit is comment-preserving.
domctl rbac member-add --role operators --principal local:1001 \
  --dom lab.r9 --nix /cfg/r9/rbac.nix \
  --out /n/dom/lab.r9/rbac.policy --key /adm/keys/da.sign --issuer <32-hex-issuer-id>
```

See [RBAC and quotas](rbac-and-quotas.md) for policy semantics, quota evaluation, live reload, and demotion. Live servers load a signed policy through `#m/ctl rbac <policy-path> <32-byte-trust-public-key-hex>` or `rbac-hex <hex-policy-path> <trust-key> [<hex-users-path> <hex-users-sig-path>]`; the trust key is the public verification key, not the signing seed. The loader reads `users` and `users.sig` beside the policy path, or the explicit hex-encoded directory body and signature paths when supplied for hex transport.

### Directory, CRL, and guided authority workflows

There are no legacy `domctl` certificate/CRL/user-directory subcommands. The canonical artifacts are produced and consumed as follows:

- **Guided authority/domain state:** `meshsetup create` (or the installer wizard) creates a fresh canonical domain under `/adm/mesh/<domain>/`: local root seed `ca.key` (`0600`, authority only), `ca.pub`, `dom.psk`, `server.x25519`, `server.ed25519`, canonical `R9US` body `users` + `users.sig`, canonical `R9CRL\0\0\0` `revoked.roar`, exact `R9CRED\0\0` peer credentials `peers/<node>.cred`, and first-user canonical vault `/usr/<user>/lib/mesh.vault` with digest-named companion. `meshsetup invite --pubkey <64hex> [--sign-pub <64hex>] [--name ...] [--user ...] [--uid ...] [--groups ...] [--bundle-out path] [--uri|--show-qr]` issues one canonical `R9CRED\0\0` client credential, advances the signed directory sequence, updates runtime projection, and renders the offline `R9ENROL\0`/`R9QR\0` invitation and SAS without rotating existing keys. `meshsetup join` installs authority-issued material without creating or retaining `ca.key`. See [Mesh enrollment and r9term](../installer/mesh-enrollment-and-r9term.md).
- **Online issuance:** `enrollsrv serve` (see [Discovery and enrollment](discovery-and-enrollment.md#online-claim-and-proof-of-possession)) signs online tickets through `domctl::issue`, maintains the issuer ledger/witness, publication store, durable `R9CLAIM\0` owner state, ticket book, and expiry routes (`R9EXPR\0\0`), and serves `/mnt/enroll/{claim,pop}`.
- **CRL synchronization:** `auth/crlsync` is the canonical CRL mirror. Its grammar is `auth/crlsync [-1] [-i secs] [-k keys] [-d root] dom[=srcdir] ...`. Defaults: `-i 600` seconds, `-k /mnt/factotum/ctl`, `-d /n/dom`, and source `/n/authdom/<dom>/revoked.roar` when no `=srcdir` is given. For each domain it finds exactly one `key proto=mesh_ca dom=<dom> issuer=<32hex> kid=<u16> pub=<64hex>` pin (issuer ID required), verifies the source canonical `R9CRL\0\0\0` with the source file modification time as `published_unix`, admits it through `CrlState` (refusing sequence/epoch/floor rollback and same-sequence conflicts), and atomically installs the exact source bytes to `<root>/<dom>/revoked.roar` dated by the source publication time. Reconfirming the same list republishes it to follow a fresh authority republication. On start, an installed file is restored only after canonical re-verification against the same pin; old, corrupt, or wrongly signed installed state is refused, never silently reset. `-1` runs one pass and exits 0 only when every domain synced.
- **Publication/witness:** `r9-identity-store` creates/opens the publication store (`pair`, `crl`, `receipt`, floors) and verifies witness receipts; `enrollsrv` and certified service profiles consume the store and independent receipt. Host tests cover rollback, fencing, and witness-key separation; live external witness custody is not claimed.
- **Revocation publication:** Adding revocations means signing a newer complete canonical CRL with a higher sequence/current epoch and publishing it through the store/`crlsync` path; CRL updates are independent of RBAC policy sequence updates and RBAC edits do not mint certificates or add CRL entries. No legacy pack-merge semantics are supported: each signed CRL carries the complete UID set and complete per-issuer serial sets.

## `/n/dom` and `/srv` projections

| Path | Contents and producer |
|---|---|
| `/n/dom/<dom>/peers/<node>.cred` | Exact canonical `R9CRED\0\0` peer credentials written by `meshsetup` or enrollment tooling; old `.cert`/`.auth` files are rejected and stale legacy files removed on projection |
| `/n/dom/<dom>/revoked.roar` | Exact canonical signed `R9CRL\0\0\0` list; runtime services verify and monitor it |
| `/n/dom/<dom>/users` and `<users>.sig` | Plan 9 users body and detached canonical `R9US` signature |
| `/n/dom/<dom>/rbac.policy` | Signed unified `R9RBAC\0\0` policy image published by `domctl rbac` or the service store |
| `/n/dom/<dom>/services/<class>/<instance>/<node>` | Discovered service metadata with sibling `.status`; see [Discovery](discovery-and-enrollment.md#service-projection) |
| `/srv/<node>_<class>_<instance>` | Authenticated service file descriptor posted by `discover` through `#s`; not a text metadata file |
| `/adm/mesh/login.keys` | Public login-key projection generated by `meshsetup`: `mesh_ca` with `issuer=`, `mesh_users`, and `mesh_crl` lines only; never private material |
| `/mnt/factotum/ctl` | Runtime Factotum state: `key proto=mesh_ca ... issuer=`, `mesh_id` with `cred=` and masked `!priv?`/`!sign?`, `mesh_peer` with masked `!psk?`, `mesh_crl`, `mesh_users` |

`/n/dom` is a filesystem projection, not a second identity authority. `/srv` is the service-posting namespace commonly bound from `#s`. Secrets such as CA seeds, node private keys, and the domain PSK never belong in `/n/dom`, `login.keys`, status files, logs, or Nix configuration.

Implementation and test entry points include [`domctl/src/invite.rs`](../../sys/src/libstd_r9/examples/domctl/src/invite.rs), [`domctl/src/issue.rs`](../../sys/src/libstd_r9/examples/domctl/src/issue.rs), [`domctl/src/rbac_cmd.rs`](../../sys/src/libstd_r9/examples/domctl/src/rbac_cmd.rs), [`meshsetup/src/provision.rs`](../../sys/src/libstd_r9/examples/meshsetup/src/provision.rs), [`meshsetup/src/runtime.rs`](../../sys/src/libstd_r9/examples/meshsetup/src/runtime.rs), [`enrollsrv/src/service.rs`](../../sys/src/libstd_r9/examples/enrollsrv/src/service.rs), [`crlsync/src/lib.rs`](../../sys/src/libstd_r9/examples/crlsync/src/lib.rs), [`r9-issuer`](../../sys/src/lib/r9-issuer/), and [`r9-identity-store`](../../sys/src/lib/r9-identity-store/).

## Evidence and remaining work

Host suites from the canonical cutover record cover the identity codecs/vectors, `domctl` library/RBAC/invite tests (22 lib + 9 RBAC gate + 3 membership + CLI/QR tests), `meshsetup` 3 lib + 1 CLI + 8 provisioning tests, `crlsync` 8 tests, `r9-issuer` 2 unit + 11 lifecycle tests, `r9-identity-store` 15 unit + 1 custodian test, `enrollsrv` 7 lib + 9 issue tests, plus `r9-rbac`, `r9-nixcfg`, and consumer suites. These include explicit old-format rejection and rollback/fencing cases. They are host evidence; they are not a claim about production custody or live topology.

| Area | Implementation | Host evidence | Venue limits |
|---|---|---|---|
| Domain identities, certificates, credentials, directory, CRL | `crypto::identity`, `crypto::beacon` | Codec/golden/tamper/rejection tests and exact sizes; identity/vector suites pass | No physical key custody or HSM evidence |
| Issuance, delegation, rotation, witness | `domctl::issue`, `r9-issuer`, `r9-identity-store`, `enrollsrv` | Approval/role/group/claim binding, serial burn/fencing, delegation ceiling, renewal/rotation, restart, expiry, and issuer-qualified revocation tests pass | No default production authority daemon/witness deployment or live multi-domain ceremony is claimed |
| Guided authority/directory/CRL/join | `meshsetup` | Idempotent create/show/invite/verify/activate/join, secret redaction, modes, no-local-CA join, old-state rejection tests pass | Bare-metal Pi/desktop runs are hardware-pending; see [installer acceptance](../installer/acceptance.md) |
| CRL sync | `auth/crlsync` | Canonical verify/install, rollback/forgery/wrong-domain/old-format rejection, installed-state restore, freshness, atomic install tests pass | No live multi-node CRL propagation venue is claimed; `QTLEASED` distribution remains a contract rather than complete fleet wiring |
| RBAC publication | `domctl rbac`, `r9-rbac` | Lossless CST mutation, compile/sign/self-check, full-width sequence, and Nix/parity tests pass | Local publication and live `#m/ctl` reload are separate evidence points; comprehensive fleet propagation is not claimed |
| QEMU/composed/physical | Installer/mesh gate scripts and images | Image builds and composed host seams exist where documented in [installer acceptance](../installer/acceptance.md) | Old guest evidence from retired formats is historical and not transferred; hardware remains pending |

Supporting rationale and frozen bytes are in the [canonical mesh and RBAC plan](../../.planning/CANONICAL-MESH-RBAC-PLAN.md), [canonical mesh and RBAC contract](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md), and [cutover execution record](../../.planning/CANONICAL-MESH-RBAC-EXECUTION.md). Older design records such as [`domctl_domain_authority_cli_libstd_r9.md`](../domctl_domain_authority_cli_libstd_r9.md), [`domctl-qr-invite-design.md`](../domctl-qr-invite-design.md), and [`cert-verify-chain-design.md`](../cert-verify-chain-design.md) are historical rationale; their old commands, fixed certificate layouts, and merge/pack semantics are superseded by current source and this page.
