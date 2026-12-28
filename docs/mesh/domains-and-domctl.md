# Mesh domains and `domctl`

> **Status:** Current implementation; v2 issuance is explicitly opt-in and is not a replacement for the default legacy commands.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** Domain identifiers, authority artifacts, delegated issuance, revocation, signed directories, and the `domctl` operator surface. Enrollment and service discovery are covered in [Discovery and enrollment](discovery-and-enrollment.md).

`domctl` is the offline authority tool for the legacy mesh profile. It creates Ed25519 authority seeds, X25519 node identities, certificates, CRLs, signed user directories, invitations, and RBAC policy images. The implementation is in [`sys/src/libstd_r9/examples/domctl/`](../../sys/src/libstd_r9/examples/domctl/), with the wire primitives in [`crypto/src/cert.rs`](../../crypto/src/cert.rs) and [`crypto/src/noise_ik.rs`](../../crypto/src/noise_ik.rs).

## Keep the identity profiles separate

The commands on this page do not negotiate between identity formats. See [Identity and credential formats](identity-and-credential-formats.md) for the complete profiles and byte layouts.

| Profile | Current entry points | Identity and revocation model |
|---|---|---|
| **Legacy mesh** | `domctl init-ca`, `gen-node`, `issue-cert`, `pack-crl`, `invite`, `auth/enroll`, `cpusrv serve`, `beacon`, `discover` | 152-byte `MeshCert`; `u32` serial and UID; 64-bit group mask; `R9CR` header plus serial and UID sets |
| **Versioned identity v2** | `domctl invite-v2`, the opt-in `domctl::issue_v2` library, `auth/enroll stage-v2`, `cpusrv serve-v2`, `factotum -2` | 256-byte `R9MC` certificates bundled as `R9CRED02`; full-width UIDs, GIDs, and issuer-local serials; canonical group sets; `R9CRL002` issuer-qualified revocation |

A v2 parse or verification error is terminal. Do not retry it through a legacy command, treat a legacy mask as a v2 group set, or convert a bare serial into an issuer-qualified v2 reference. `domctl invite-v2` only renders existing v2 credentials; it does not sign, register a ticket, or provision an identity. The `issue-v2` feature exposes an issuer library, not a new `domctl issue-cert-v2` CLI command.

## Domain hash and NodeId

Both profiles use the legacy domain-hash derivation; v2's `Domain::from_name` calls the same function:

```text
domain_hash = BLAKE3-128("r9 mesh authdom" || exact_domain_name_bytes)
```

For an ordinary node or user, the transport NodeId is:

```text
NodeId = BLAKE3-128("r9 mesh node id" || static_x25519_public_key)
```

A NodeId identifies a static transport key, not an IP address, login UID, certificate serial, or signing key. A certificate binds that key to a domain, role, validity window, serial, and principal.

A legacy `AUTHORITY` certificate is different: its `node_id` field commits to both its X25519 transport key and its Ed25519 signing key:

```text
authority_binding_id =
  BLAKE3-128("r9 mesh auth key" || x25519_public || ed25519_signing_public)
```

The transport NodeId can still be derived from the X25519 key, but it is not the value stored in the authority certificate's `node_id` field. The 184-byte delegated authority record is the 152-byte authority certificate followed by its 32-byte Ed25519 signing public key. V2 retains the dual-key binding rule while using its own certificate and issuer-reference envelopes.

Sources: [`hash_auth_domain`](../../crypto/src/cert.rs), [`node_id_from_pubkey`](../../crypto/src/noise_ik.rs), and [`authority_binding_id`](../../crypto/src/cert.rs).

## Authority and delegation workflow

The following sequence is the **current legacy implementation**. The host CLI workflow and chain-verification tests cover these steps; the diagram is not a claim that the exact script was run in QEMU.

```mermaid
sequenceDiagram
    participant Op as Authority operator
    participant DC as domctl
    participant Node as Node key files
    participant Sub as Delegated signer
    participant Ver as Chain verifier
    Op->>DC: init-ca dom=lab.r9 kid=1
    DC-->>Op: mesh_ca line, ca.key, dom.psk, revoked.roar
    Op->>Node: gen-node and sign-pub
    Node-->>Op: X25519 public and Ed25519 signing public
    Op->>DC: issue-cert role=authority sign_pub=... auth_out=...
    DC-->>Sub: AUTHORITY cert plus 184-byte .auth record
    Op->>DC: issue leaf with ca_key=delegated seed kid=501
    DC-->>Sub: leaf MeshCert
    Sub->>Ver: leaf, parent .auth, root pin, current CRL
    Ver->>Ver: signatures, dual-key binding, roles, epochs, groups, revocation
    Ver-->>Sub: verified leaf and delegated-parent identity
    Op->>DC: pack-crl with replacement serial/UID sets
    DC-->>Ver: newly signed revoked.roar
```

### 1. Initialize the root and create a delegated signer

These commands were exercised against the host `domctl` binary. Paths under `/n/dom` are public authority artifacts; keep CA and node seeds in restricted storage. `init-ca` writes both `out/ca.key` and the separate `ca_key=` file, plus `out/dom.psk` and an empty sequence-1 CRL. Secret-writing commands do not set a secret-file mode themselves, so choose restricted parents and umask.

```sh
mkdir -p /n/dom/lab.r9/authorities /adm/keys

domctl init-ca \
  dom=lab.r9 kid=1 epoch=7 \
  out=/n/dom/lab.r9 ca_key=/adm/keys/lab.r9.ca

domctl gen-node out=/adm/keys/enroll01.x25519
domctl sign-pub priv_file=/adm/keys/enroll01.x25519
```

`gen-node` prints `pub=` and `node=`. `sign-pub` prints `sign=`. Supply those public values, not either seed, to the next command:

```sh
domctl issue-cert \
  dom=lab.r9 ca_key=/adm/keys/lab.r9.ca kid=1 \
  pub=<enroll01-pub> serial=501 uid=1006 groups=0x5 \
  from=1 expires=100 role=node,user,authority \
  sign_pub=<enroll01-sign> \
  out_dir=/n/dom/lab.r9/peers \
  auth_out=/n/dom/lab.r9/authorities/501.auth
```

The parent of `auth_out` must already exist. The resulting certificate has the dual-key `node_id`; the `.auth` record carries the signing public key needed to resolve it. Current `enrollsrv` additionally requires the delegated `issuer_kid` to equal the authority certificate's serial, hence `501` in both places.

### 2. Issue an attenuated leaf

Generate the leaf's transport key independently, then sign with the delegated seed and `kid=501`:

```sh
domctl gen-node out=/adm/keys/worker99.x25519

domctl issue-cert \
  dom=lab.r9 ca_key=/adm/keys/enroll01.x25519 kid=501 \
  pub=<worker99-pub> serial=100701 uid=1001 groups=0x5 \
  from=1 expires=90 role=node,user \
  out_dir=/n/dom/lab.r9/peers
```

Adding `priv_file=/adm/keys/worker99.x25519` prints a ready-to-load `key proto=mesh_id ... !priv=... cert=...` line. That output contains the private seed; do not put it in logs or tickets.

The chain verifier enforces:

- the leaf's domain, role, NodeId, signature, validity, and revocation status;
- `AUTHORITY` on every intermediate and the dual-key signing-key binding;
- `child_groups & !parent_groups == 0` at every delegation link;
- effective expiry no later than any parent's expiry;
- no delegated authority minting another `AUTHORITY` certificate;
- leaf and delegated-parent serial/UID revocation.

`MAX_CERT_CHAIN_DEPTH` is three signatures, but the sub-delegation lock makes the supported security shape root → delegated authority → leaf, not an arbitrary sub-CA tree. Revoking the parent therefore revokes the effective chain without rewalking it on every packet: the verified outcome retains the parent serial and UID for live checks. See [`MeshCert::verify_chain`](../../crypto/src/cert.rs) and the [CPU service's live revocation rules](cpu-service.md#admission-and-revocation).

### 3. Publish and inspect a CRL

```sh
domctl pack-crl \
  dom=lab.r9 ca_key=/adm/keys/lab.r9.ca kid=1 \
  epoch=7 serials=501 out=/n/dom/lab.r9/revoked.roar

domctl inspect \
  file=/n/dom/lab.r9/revoked.roar \
  dom=lab.r9 ca_pub=<root-ca-pub>
```

`pack-crl` writes the serials and UIDs supplied on this invocation; **it does not merge the previous sets**. Re-supply all still-revoked values when updating a CRL. Sequence defaults to the previous sequence plus one, with a larger explicit `seq=` accepted. `epoch=` cannot move backwards. `min_epoch=` is the emergency validity floor and is independent of the published current epoch.

`inspect` verifies the certificate or CRL signature and domain binding. Certificate inspection uses an empty CRL and the certificate's own `valid_from` epoch; it is not a freshness check, a delegated-chain check, or proof that the certificate is currently admitted. Runtime consumers must load the signed CRL and verify the complete chain.

## Signed user directory

The default directory is `/n/dom/<dom>/users`, with detached signature `<users>.sig`. A user certificate alone does not give an interactive login: legacy CPU service also requires the user's row in this signed directory.

```sh
domctl users add dom=lab.r9 name=alice uid=1001
domctl users add dom=lab.r9 name=cpu_access bit=0 leader=alice members=alice
domctl users sign dom=lab.r9 ca_key=/adm/keys/lab.r9.ca kid=1
domctl users list dom=lab.r9 ca_pub=<root-ca-pub>
```

Every `add` or `rm` invalidates the old signature until `users sign` runs again. `users list` verifies only when `ca_pub=` is supplied. Use `file=` to operate on a staging copy instead of the default runtime path.

## `/n/dom` and `/srv` are different projections

| Path | Contents and producer |
|---|---|
| `/n/dom/<dom>/peers/<node>.cert` | Legacy public node/user certificates, written by `domctl issue-cert out_dir=` or `meshsetup` |
| `/n/dom/<dom>/authorities/<kid>.auth` | 184-byte delegated certificate plus Ed25519 signing public key |
| `/n/dom/<dom>/revoked.roar` | Signed legacy CRL; runtime services verify and monitor it |
| `/n/dom/<dom>/users` and `.sig` | Signed UID/group directory |
| `/n/dom/<dom>/rbac.policy` | Signed policy image published by `domctl rbac` |
| `/n/dom/<dom>/services/<class>/<instance>/<node>` | Discovered service metadata, with a sibling `.status` file; see [Discovery](discovery-and-enrollment.md#service-projection) |
| `/srv/<node>_<class>_<instance>` | An authenticated service file descriptor posted by `discover` through `#s`; not a text metadata file |

`/n/dom` is a filesystem projection, not a second identity authority. `/srv` is the service-posting namespace commonly bound from `#s`. Secrets such as `ca.key`, node seeds, and the domain PSK do not belong in its public certificate and policy directories.

## RBAC command links

`domctl rbac` edits `/cfg/r9/rbac.nix`, compiles and signs a policy, and atomically publishes `/n/dom/<dom>/rbac.policy`. This is a separate policy pipeline, not certificate issuance or a legacy-to-v2 identity conversion. See [RBAC and quota policies](rbac-and-quotas.md) for evaluation semantics and [Roads federated identity](roads.md) for provider boundaries.

| Command family | Purpose |
|---|---|
| `compile`, `apply` | Compile and sign the current Nix source |
| `member-add`, `member-drop` | Change role membership |
| `role-grant`, `role-ungrant`, `role-narrow`, `role-unnarrow` | Edit role grant and narrowing sets |
| `role-guard-deny`, `role-unguard-deny` | Edit non-overridable guardrail denies |
| `role-include`, `role-uninclude` | Edit role inheritance |
| `user-allow`, `user-deny` and their `un*` forms | Edit principal-specific ACLs |
| `user-role-add`, `user-role-drop` | Edit principal role overrides |
| `provider-enable`, `provider-disable`, `provider-ceiling` | Control Roads providers and quota ceilings |
| `set-quota-profile`, `scope-quota` | Define and bind quota profiles |
| `explain` | Show role, ACL, ceiling, and effective-quota evaluation |
| `batch` | Apply newline-delimited mutations from standard input |

For example:

```sh
domctl rbac member-add \
  --role operators --principal local:1001 \
  --dom lab.r9 --nix /cfg/r9/rbac.nix --key /adm/keys/da.sign

domctl rbac explain \
  --principal local:1001 --scope / \
  --dom lab.r9 --nix /cfg/r9/rbac.nix
```

The default signing key is `/adm/keys/da.sign`; `--kid` and `--epoch` default to 1. Mutations publish a new sequence only after the edited Nix parses, the policy compiles, and the signed result verifies.

## V2 authority and invitation boundaries

V2 replaces the legacy serial/mask model rather than extending it:

- a stable 128-bit issuer ID is distinct from the signing KID;
- each issuer has a durable, independent `u64` serial allocator;
- complete canonical group sets are bundled and digest-bound to each credential;
- delegated ceilings are set intersections, not mask operations, and a credential has at most one signing parent;
- revocation is `(domain, issuer_id, serial)`, so equal serials under different issuers remain independent.

The opt-in `domctl::issue_v2::Writer` enforces owner approval, parent validity and ceilings, durable reservation, and an independent ledger witness. It is a library for host issuer integration, not evidence of a production authority deployment. `domctl invite-v2` consumes already issued `R9CRED02` credentials and a trusted `R9CRL002` snapshot; see [V2 enrollment](discovery-and-enrollment.md#v2-enrollment-opt-in).

## Evidence and remaining work

The host commands and tests cited below were run at this revision. QEMU entries are retained named scenarios, not new boots performed for this page.

| Area | Implementation | Host evidence at this revision | QEMU evidence | Planned or unproven |
|---|---|---|---|---|
| Legacy CA, node, cert, CRL, users | Current `domctl` commands and crypto chain verifier | 38 `domctl` tests passed with all features; the CA/delegated/CRL/users workflow above was run against the host binary | `boot-r9-auth-x64` records legacy in-guest certificate inspection and authenticated mount | Exact operator script is not a QEMU transcript; physical authority custody is unverified |
| Delegated authorities | Dual-key binding, attenuation, parent revocation | Chain tests through `domctl`, `enrollsrv`, and `factotum`; 98 Factotum tests passed, 1 ignored | Delegated service behavior appears in mesh gates, not as a standalone authority-admin scenario | No production key-rotation or HSM ceremony |
| RBAC commands | Current Nix mutation, compiler, signer, explainer | Seven RBAC gate tests plus membership, quota, and CST tests passed | RBAC telemetry gates exist separately | [Minimega experiment catalog](../minimega-experiments/EXPERIMENTS.md) entries are planned oracles, not results |
| V2 issuance and delegation | Opt-in libraries and `invite-v2` | 31 `enrollsrv` tests with `issue-v2`, including restart, rotation, ceilings, and issuer-qualified revocation | Isolated IS-4 guest service tests use synthetic v2 credentials | Default v2 authority daemon, production witness/custody, physical devices, and general cutover remain open |

Build or test the tools with their individual manifests, for example:

```sh
cargo test --offline --locked \
  --manifest-path sys/src/libstd_r9/examples/domctl/Cargo.toml --all-features
cargo xtask std --arch aarch64 --program domctl
cargo xtask std --arch x86-64 --program domctl
```

The older [`domctl_domain_authority_cli_libstd_r9.md`](../domctl_domain_authority_cli_libstd_r9.md) and [`cert-verify-chain-design.md`](../cert-verify-chain-design.md) are design records. Where their listings differ from the current CLI—especially CRL merging, output paths, and v2 behavior—the current source and this page take precedence.
