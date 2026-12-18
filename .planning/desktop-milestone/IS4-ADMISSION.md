# IS-4 — publication to CPU and import admission

The opt-in [cpusrv admission API](../../sys/src/libstd_r9/examples/cpusrv/src/admission.rs)
consumes a complete authenticated v2 user credential for the serving domain's
local slot (0). `/mnt/cpu` and `cpu` require the signed group `cpu_access`;
`/mnt/export` requires `import`. Call `Service::from_aname` on the exact Tauth
aname. An export subtree belongs to Tattach, not Tauth. Neither a mask nor a
user, member list or decimal spelling with the same name supplies a group.
The explicit [`serve-v2` listener](IS4-ACTIVATION.md) selects this path. The fixture listener still uses the original protocol.

## Owner and publication

Use [IS4-PUBLICATION](IS4-PUBLICATION.md)'s authenticated pin history, current
independent checkpoint and trusted Unix clock. The checkpoint is the exact
acknowledged publication, not an inclusive minimum for decisions. Fetch it and
the clock before each decision, outside the store. Fence readers during an
uncertain witness transition. Never accept floors, pins or publication times
from the peer. A cached checkpoint alone cannot detect a missed update.

Both [sources](../../sys/src/lib/r9-identity-store/src/current.rs) implement
`Source::with_current(witnessed, now_unix, |current| ...)`:

* `Store` (default `host` feature) compares pin history and both complete floors
  while the pair and fresh CRL are pinned. `Store::checkpoint()` reports local
  state; an independent authority must acknowledge it before use.
* `Authorized::verify(pins, limits, witnessed, pair, list, now_unix)` verifies the
  exact detached directory, bound policy and complete signed CRL against the
  supplied pin history and checkpoint. It borrows the pins and pair bytes and
  owns decoded revocation state. Use `refresh_crl(witnessed, list, now_unix)`
  for an independent witnessed list update. For a changed pair build a replacement
  and switch the published view together. Readers with an old view and a newer
  witness deny. Only the active pin verifies incoming credentials; historical
  pins may authenticate witnessed publications. Drain on pin-history changes.

`cpusrv` depends on `r9-identity-store` with `default-features = false` outside
tests. This is a `std` memory cache with **no** local filesystem or persistence
requirement. The r9 owner must obtain current state from an authenticated,
durably fenced authority, including after restart, and serialize updates to
its local view. A disconnected or uncertain owner must stop serving. Cache
verification does not create an authority, extend CRL freshness, or prove r9
durability. Size and bound readers and candidate buffers as in IS4-PUBLICATION.

## Factotum and responder contract

1. Use the [segmented](IS4-SEGMENTS.md) protocol and [v2 envelopes](IDENTITY-WIRE.md).
   Factotum must authenticate Noise, prove possession of the peer static key,
   verify the full chain and delegated ceiling, bind the service/transcript,
   and issue the grant/token for this exchange. The token context must bind
   the full principal, both certificate references where applicable, serving
   domain and effective commitment. Return the same grant encrypted in Msg2
   and in the protected local `ServerDone`: 32 secret bytes, 32 token bytes,
   16 peer node bytes, `R9GRANT2`, then the exact `R9CRED02`. Never take a
   responder result from the network. The consumer cannot verify a secret
   token derivation or decrypt Msg2 to compare it with the RPC result.
2. A sibling in-process verifier can use `current.credential_root()`,
   `current.crl()` and the signed epoch in `current.checkpoint().crl.fields`.
   `current.resolve_local(&parsed, &authenticated_static, min_valid_epoch)`
   verifies and resolves [effective membership](IS4-GROUP-DIRECTORY.md).
   Encode `groups.effective().1` canonically under `groups.effective().0`;
   never return the unfiltered grants. Complete RPC, file and network I/O
   outside the callback. `View::admit(&request, parsed, authenticated_static)`
   is the corresponding direct service decision for an authenticated exchange.
3. On cpusrv's explicit v2 path, construct `Request` from server domain and
   configured minimum valid-from epoch, Rversion epoch, selected service and
   UTF-8 Tauth uname (empty means no claim). After Rauth:

   ```rust
   let mut accepted = exchange.auth_server(fid, msize, &mut transcript, |msg1| {
       cpusrv::admission::respond(msg1, rpc, params, &request, &current_view)
   })?;
   accepted.session.recheck(current_view()?)?;
   ```

   `rpc` is a fresh trusted `segmented::Rpc`; `params` are trusted server
   attributes. `current_view()` returns `Result<View { source, witnessed,
   now_unix }, String>` (pseudocode). The RPC completes **before** acquiring
   the publication. [meshsession](../../sys/src/libstd_r9/examples/meshsession/src/segmented.rs)
   checks responder framing, token agreement, peer node against the credential,
   user flags, domain, issuer, serial, UID and effective commitment. `respond`
   requires matching epoch, serving domain, Msg2 length and exact recomputed
   canonical effective bytes. Store locks are released before any reply. The
   exchange returns `Accepted` only after successful output. Recheck after
   blocking I/O and before effects; on error discard the result and close.

## Lifetime and activation

Keep one `Session` per login. `identity()` is accounting data, never a capability.
Use `authorize(view, service, user)` before dispatch and `import_tree(view,
user, aname)` for an export attach. These require the active session's exact
mapped name and service. A clean tree still needs namespace and export rules.
`detach()` blocks dispatch; keep calling `recheck(view)` for active **and**
detached sessions on every publication change and freshness tick. Serialize
these calls with dispatch. Missing witness or clock: drop the session.

Each check reacquires a fresh witnessed view. Unchanged checkpoints reuse the
decision. On changes verify the original peer-bound credential again, including
both issuer-qualified references, origin and mapped UIDs, expiry and each
certificate's valid-from against CRL, policy and configured floors. Re-resolve
the user, mapping, service label and full effective frame. A changed binding,
rollback, stale list or failed recheck closes the session permanently. An
unrelated directory change can pass. Require a new login on configuration or
pin changes. The owner must terminate work and tear down streams on closure.

### Bounded service owner

The opt-in [admission registry](../../sys/src/libstd_r9/examples/cpusrv/src/admission/registry.rs)
owns active and detached logins for one serving domain. `register(session, hangup,
current_view())` rechecks a newly accepted exchange before issuing a process-local
handle. Supply a non-panicking `pump::Hangup` that terminates the transport and its
work. A failed registration also invokes it. Handles are never recycled or sent
over the wire. They are not K-L2 login IDs.

Serialize `dispatch`, `detach`, `close` and `recheck` on the owner. Pass a fresh
`Result<View, String>` even when the witness or clock request failed. On publication
events and freshness ticks call `recheck` even while idle. One pinned view covers
all entries; only changed publications require resolving all identities. A failed
view, time regression or rollback drains the registry. An individual revocation
or binding change drops only affected entries. Teardown and bounded dispatch run
after publication locks are released. A detached login cannot dispatch. Recheck
again after any blocking operation before committing its effects.

Host tests cover a real local Noise response followed by revocation and socket
shutdown, two logins on one certificate (one detached), an unaffected CPU user,
equal serials at different issuers, stale/missing authority, admission capacity
and owner shutdown. `cpusrv` passed 54 tests and built for ARM64 and x86-64.

The dedicated listener uses one already-mapped service account, with protected Factotum RPCs, sealed pumps and per-frame and idle checks. Provision operators and endpoints before public deployment. Native full-width FID enforcement is [under review](IS4-EXPORT.md). No cross-user capuse, SID issuance, resume, migration or foreign-provider cutover is implied here.

## Live receipt integration

`95900b43` adds the [opt-in live owner](../../sys/src/libstd_r9/examples/cpusrv/src/admission/live.rs) to the service library. `Live::start` takes an independent `Watch` and pinned witness key, a separately trusted root history, bounded policy, exact directory pair and complete CRL. `FileWatch` reopens a configured local authority endpoint, requests the exact 407 bytes, checks EOF and obtains current Unix seconds. A caller must supply a protected live endpoint: an old signed receipt and an equally old cache are not evidence of currency after a cold start.

The in-process `respond` path verifies the server profile and Noise peer and checks the effective group frame. Register after successful delivery, supplying a teardown callback that owns the connection and worker lifetime. Dispatch requires the exact user and service. The daemon must serialize these calls and invoke `tick(None)` while idle and `tick(Some(crl))` on a new receipt. A missing, invalid, stale or regressing view drains active and detached entries. A newly observed receipt advances a remembered minimum even if the CRL has not arrived. A new signed list for the same pair can be applied live; changed policy or pin history requires replacement. The local node credential and all changed login bindings are checked again.

See [IS-4 guest exercise](IS4-GUEST.md) for the QEMU procedure. This explicitly selected service path does not change the default public listener or implement the K-L2 principal ABI.

## Offline evidence

[Synthetic tests](../../sys/src/libstd_r9/examples/cpusrv/src/e2e/admission.rs)
use signed fixtures, a host store, the portable cache, Factotum's local RPC
with a synthetic Noise finish callback and a socket-pair auth fid at msize 128.
They cover wide UID/GID/serial values, independent mapped UID revocation,
service/user isolation, detached chain revocation and emergency floor, expiry,
stale and conflicting snapshots, policy filtering, rename/relabel and grant
disagreement. The test owner simulates witness acknowledgement. No live keys,
real Noise exchange or target boot are required.

Run `cargo test --offline --locked` and `cargo clippy --offline --locked
--all-targets -- -D warnings` in `sys/src/lib/r9-identity-store` and
`sys/src/libstd_r9/examples/{meshsession,cpusrv}`. Also check the store with
`cargo clippy --offline --locked --no-default-features -- -D warnings`.
