# IS-4 — certified variable-length Noise IK

Host implementation against [IDENTITY-WIRE §5](IDENTITY-WIRE.md) and
[IS4-SEGMENTS](IS4-SEGMENTS.md), based on `87fc6f59`. Explicit opt-in only.
The existing boot, login, ctl and fixed-size exchange still use their original entry points.

## Typed exchange

[`crypto::noise_ik::v2`](../../crypto/src/noise_ik/v2.rs) shares the existing
IKpsk2 DH steps, symmetric state, cipher, tags, session split and
`9P2000.aead/factotum` prologue. Inputs are complete, unframed byte slices.
The outer `r9mesh3` or auth-fid exchange owns the framed transport transcript.
There is no version detection, anonymous path or retry on failure.

- `Local` borrows the static secret, explicit PSK, exact `R9CRED02` bytes and
  `Trust { pin, crl, epoch_floor }`. Supply one independently trusted `RootPin`
  and its matching, rollback-protected `CrlState` per domain. Admit lists with
  `VerifiedCrl::verify` under that pin and `CrlState::publish`; persist the
  publication time and floors. The owner must maintain the pin/list pairing
  across rotation: `FreshCrl` exposes the domain, not the signing pin. Each
  verification reacquires `fresh(now_unix)` and uses the higher of the signed
  current epoch and local floor. This includes the responder's own node chain.
- `Client { local, server_pin, policy_domain }.start(now, ephemeral, salt)`
  verifies the local credential against the derived static public key, then
  returns `(Pending, msg1)`. Select the responder static pin and serving domain
  from trusted provisioning. The server sends no credential in IK. Pinning
  authenticates a static key, never a user. `pending.finish(&current_client,
  now, &msg2)` consumes the state, checks the same selection and credential,
  authenticates the reply and rechecks the current chain before returning
  `Outcome`. No resident static secret or PSK copy is held in `Pending`.
- `Server { local, foreign, policy }.respond(now, ephemeral, token_key,
  &msg1, authorize)` returns `(msg2, ServerOutcome)` only on success. Local
  slot 0 uses `foreign: None`; other slots require an independently selected
  foreign `Trust` of a different domain. `Policy { domain, sequence,
  provider_slot }` comes from the admitted serving policy and selected route.
  No selection comes from an unverified UID, name, group or issuer.
- Generate independent fresh `Secret` values for ephemerals and the responder
  token key, and fresh `Salt` for every client attempt. Keep caller-owned keys
  in protected storage. Those temporary values, DH/key state, plaintext
  buffers and outcome secrets are wiped on drop. Use the bounded heap-backed
  outputs; discard the whole attempt on error, cancellation or timeout.

The `FnOnce` authorization receives a `Request` only after complete Msg1,
static binding, chain, ceiling, validity and issuer-qualified revocation
checks. It must resolve **one current** policy and enforce the service gate.
`Request::allow` consumes the request, checks the principal, leaf and optional
parent, provider slot, policy sequence and serving domain, bounds and decodes
the canonical effective frame, and rejects a same-domain escalation. The
decision borrows this attempt's verified peer. Cross-domain GIDs require a
trusted policy projection. An example `Profile::authorize` body for import:

```rust
let route = request.policy();
let policy = self.labels.verify_policy(&self.image, request.server_epoch(),
    route.sequence, self.limits).map_err(|_| Error::Denied)?;
let e = policy.resolve(route.provider_slot, request.peer()).map_err(|_| Error::Denied)?;
if !e.allows_import(route.domain) { return Err(Error::Denied); }
request.allow(e.origin(), e.certificates(), e.provider_slot(),
    e.policy_sequence(), e.effective())
```

Use the admitted directory, policy image, exact current sequence and budget
under one publication lock. `GroupPolicy::resolve` is user-only. A node needs
an explicit node policy; an empty effective set is not an authorization gate.

## Bytes and results

Msg1 is **448–131,744** bytes: `e[32] | sealed static[64] | sealed(metadata[16]
|| credential)`. Metadata requires HAS_CERT, HAS_CHAIN iff count 2, zero
reserved and mount flags, nonzero observed origin epoch and eight salt bytes.
An observation ahead of the verifier or outside chain validity is refused.
Msg2 is **240–65,744** bytes: `e[32] | sealed(R9GRANT2)`. The 144-byte grant
prefix follows IDENTITY-WIRE exactly, followed by one complete 32–65,536 byte
effective frame. The group digest uses the **serving** domain. The opaque token
is keyed BLAKE3 with the fresh responder key over `"r9 mesh grant v2\0" ||
grant[0..112] || BLAKE3(exact_credential) || h_after_msg1`. This binds both
certificate references, node, origin principal and effective commitment.

`Outcome` provides `session_secret`, `peer_static_pub`, `peer_node_id()`,
`token()` and `grant()`. `ServerOutcome` also retains `peer_credential()`.
`Grant::check(bytes, &verified_origin, serving_domain)` checks an already
authenticated grant's canonical header, identity, commitment and set. It does
not authenticate a standalone bearer token or reevaluate service policy.

## Factotum and downstream callers

Implement [`proto::noise_ik_v2::Provider`](../../sys/src/libstd_r9/examples/factotum/src/proto/noise_ik_v2.rs)
on a trusted `Env`. Provide fallible secure `random` and authorize the owner,
role and exact profile name in `select`. Return a weak reference to a resident
`Arc<Mutex<ProfileImpl>>`. Implement `Profile::{now_unix,client,server,authorize}`;
return `None` for inactive or unauthorized roles. Serialize updates and logout
under this mutex and invalidate old selections on replacement. Finish upgrades
the weak reference and borrows the current profile under lock; no lock spans
part I/O. The RPC owner string alone is not an authenticated remote identity:
use a private local mount with trusted fid ownership.

- Install `FactotumFs::new(config, env).with_noise_v2()` or call
  `rpc::local_noise_v2(&mut ctx, owner)` on a private local conversation.
  Both use the same `SegmentStart` (`proto::noise_ik_v2::start`). The only
  parameter is `profile=NAME`, 1–64 ASCII letters, digits, `_` or `-`.
- On separate fresh fids use `meshsession::segmented::{fid_rpc,file_rpc}`:
  `client("profile=import")` → `(pending, msg1)`, `server("profile=import",
  &msg1)` → `(msg2, done)`, `pending.finish(&msg2)` → client done. Run server
  inside `Exchange::{raw_server,auth_server}` after checking the requested
  service. Do not release a result on incomplete transport or failed flush.
- Client done is `session[32] | token[32] | peer_node[16]`. Server done is
  **560–197,360** bytes: the corresponding 80 bytes, grant, then exact verified
  peer credential. `segmented::server_done` checks framing and token equality.
  Retain both references and the origin UID, verify the peer node binding and
  recheck current CRLs and policy on live use. Use the transport transcript
  in session setup and require authenticated traffic before acting on the
  connection: IK Msg1 alone provides neither replay prevention nor proof of
  PSK possession. No login SID, `AuthInfo` or migration permit is issued here.

## Host evidence and cutover

Run `cargo test --offline --locked -p crypto` and `cargo test --offline --locked
--manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml`. Synthetic
[crypto tests](../../crypto/src/noise_ik/v2/tests.rs) cover minimum node,
delegated user, foreign projection, policy mismatch, missing/stale lists,
equal maximum serials, UID revocation, bad metadata, tampering and wire limits.
[Factotum tests](../../sys/src/libstd_r9/examples/factotum/src/proto/noise_ik_v2/tests.rs)
exercise logout, mid-exchange freshness, policy signature denial and a real
maximum delegated roundtrip through two Factotum 9P servers and meshsession
raw transport over three local socket pairs. Signed R9US and R9RBAC02 admit
one import decision; both transcripts and the shared session/token agree.
`meshsession` and `r9-rbac` are Factotum test dependencies only.

Before cutover: connect protected [vault](IS4-FACTOTUM.md) and node material,
secure entropy, policy/CRL publication, caller ACLs, active-session rechecks,
login and logout. Coordinate other clients and bootstrap, measure memory and
concurrency on target, and establish replay and session-confirmation handling
at the service boundary. Existing segmented deadlines and per-fid bounds apply.
