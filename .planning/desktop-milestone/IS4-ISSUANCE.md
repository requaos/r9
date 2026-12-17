# IS-4 — host v2 issuance and confirmation

Base `87fc6f59`. Enable `issue-v2` on the standalone `domctl` or `enrollsrv`
manifest. Issuance and the durable owner are explicit library entry points.
The host [`provision-route-v2` command](IS4-PUBLICATION.md#authenticated-outbox-handoff)
provisions the two expiry endpoints. The default 9P namespace still uses its original format.
No v2 error selects another version. See [wire §§2–6](IDENTITY-WIRE.md),
[snapshot inputs](IS4-CLIENTS.md) and the [shared codec](IS4-ENROLLMENT.md).

## Issuer owner

1. Use [`domctl::issue_v2`](../../sys/src/libstd_r9/examples/domctl/src/issue_v2.rs).
   Provision the independently authenticated root pin, exact accepted CRL and
   source publication time via `r9_enroll_v2::Snapshot::read`. Supply the current
   snapshot per operation. The owner must serialize publication and decisions,
   enforce sequence, epoch and timestamp continuity across snapshots and supply
   a trusted host clock. A fresh signature alone cannot detect rollback.
2. Register a new, domain-assigned issuer once via [`r9_issuer::Issuer`](../../sys/src/lib/r9-issuer/README.md).
   Record its initial checkpoint independently. `Writer::open` only opens an
   existing ledger, requiring `Witness::current` and the exact issuer, domain,
   explicit KID, public key and matching signing seed. For a delegate supply the
   root-signed `R9MC || R9IDSET1` pair. The writer borrows the seed and witness;
   serialize calls through one owner. Do not open a second writer for domctl.
3. `Order::approve` is an administrative operation on authorized inputs. Supply
   an explicit `Subject`, `IdSet64`, signing `AuthorityKey`, inclusive epoch
   range and `Target::Device(public)` or `Target::Ticket(ticket)`. A detached
   root signature binds those inputs. **Host-local approval**, not a new mesh
   format: Ed25519 over `"r9 host issuance approval v2\0" || BLAKE3(transcript)`.
   Transcript: domain, root and signer bindings (issuer ID, LE u16 KID, key),
   LE u16 from and expiry, R9MC flags then UID (LE u64, user only) or subject
   binding (authority only), canonical set frame, then `0 || public` or
   `1 || expires_unix:u64 || pop_ttl_secs:u16 || exact raw R9QR2` (LE).
   Device approvals authorize repeated administrative issuance to that exact
   key during their validity. Keep them inside the trusted owner. Ticket orders
   authorize a single MAC-bound device selection. Protect the QR and token.
4. `Writer::delegate` reserves a **root** reference for one distinct authority;
   `Writer::issue(..., None)` returns a verified device `ParsedCredential`.
   Serialize with `to_bytes()` for `invite-v2 offline`. The producer requires a
   fresh list and current validity, checks a delegate's root signature, ceiling,
   revocation and enclosing validity before signing, then verifies the complete
   leaf chain with IS-1. Group grants are exact; they are not effective policy.
5. Every signing path calls `reserve_certificate`, then `Witness::compare_and_set`
   and reads back the exact checkpoint **before signing**. The registry must
   durably commit the full monotone transition, including gaps after a crash,
   and fence stale writers. Any uncertainty fences this writer. Drop, reconcile
   and reopen; never recover by registration, inspection alone or reusing gaps.
   For rotation drain and drop the writer, authenticate the successor, rotate
   the same ledger, reconcile the independent binding history and checkpoint,
   renew the parent or trusted root pin, then reopen. Keep historical pins,
   revocations and CRL sequence. KIDs are issuer-local and never serials.

## Claim and confirmation contract

- [`enrollsrv::issue_v2::Claims`](../../sys/src/libstd_r9/examples/enrollsrv/src/issue_v2.rs)
  is bounded per configured node-only gateway and notification key. `new`
  verifies the gateway and fixes the snapshot's full root pin for this tracker.
  `claim`
  takes a signed **user** ticket order and exactly the existing 80-byte
  `build_claim_request` body. Require a unique nonzero token per v2 invitation,
  separate from all v1 tickets. The ID and keyed proof bind the pending public
  key. The QR pins the gateway. `SpentTickets::consume(domain,id)` must commit
  atomically once across all owners and restarts, before reservation. Later
  failure burns the invitation. The returned private reply buffer is a complete
  `R9ENROL2`, verified using `ParsedBundle::verify_online` against both chains,
  the ticket and pending key. No PSK is included. No shared last-result slot.
- `confirmation(peer, epoch, notify)` requires the gateway's verified named
  peer **after** authenticating the device key. The proposed interoperable
  confirmation is exactly 100 bytes per §6. Bytes 80..100 are the first 20 of
  `Keyed_BLAKE3(notify, "r9 pop confirm v2\0" || record[0..80])`, including one
  NUL. `confirm` authenticates exact framing and zero padding, looks up
  `(domain,issuer_id,serial)`, checks UID, node and the current verification
  epoch `max(signed epoch, configured floor)`, and rechecks both chains even
  for duplicates. `active` returns a freshly verified grant, not a cached bit.
- Ticket and proof deadlines are exclusive. `expired(now_unix)` marks pending
  rows terminal and repeats their full references for the domain CRL publisher.
  `reconcile` removes revoked leaves only on fresh signed evidence of those
  exact references. UID, gateway and parent revocation also block use; they
  cannot acknowledge a missing leaf revocation. The publisher must merge the
  complete historical list, durably advance sequence and publish independently.

## Durable host enrollment owner (2026-12-17)

The `issue-v2` host path now has concrete storage adapters. The [integration tests](../../sys/src/libstd_r9/examples/enrollsrv/tests/issue_v2.rs) exercise issuance, publication, confirmation and recovery together. The following steps require private, permanent directories on storage with reliable exclusive creation, file locking, atomic rename and file/directory sync. Provision rollback protection independently: an authenticated file alone cannot detect restoration of an older valid volume.

1. Register the same independently assigned issuer and binding in **two separate** `r9_issuer::Issuer` roots at provisioning. Keep the witness root in a separate trusted failure domain. Drop the registration handles. Open [`LedgerWitness`](../../sys/src/libstd_r9/examples/domctl/src/issue_v2.rs) with an independently authenticated checkpoint, then pass it to `Writer::open` on the local root. The witness exclusively owns its ledger, compares the entire prior checkpoint and reserves every skipped number before accepting a new watermark. A local ledger behind the witness cannot issue. Rotate under administrative control on both sides, never via reservation CAS.
2. Provision one [`TicketBook`](../../sys/src/libstd_r9/examples/enrollsrv/src/issue_v2/durable.rs) per domain, shared across gateways. Each accepted ticket consumes one permanent, exclusively created marker before serial allocation. Failed delivery, expiry and CRL reconciliation never recycle a ticket. Do not create a fresh book on restart. Budget one directory entry per redemption; there is no automatic pruning.
3. Use `durable::Owner::create` once per gateway with the book, an empty validated `Claims` and the current `r9_identity_store::Store`. On restart call `TicketBook::open` and `Owner::open` with the same domain, gateway, notification key and namespace. Keep the owner alive exclusively. There is no create-on-open. A replacement notification key, gateway credential or root requires an explicit state transition outside this API.
4. Supply the independently accepted `Snapshot` to each operation. `claim`, `confirm` and `active` check the pinned signer, exact signed-list digest and original publication time against the live fresh publication before and after the decision. A refresh with different source time also requires a new snapshot. `reconcile` checks the publication before retiring entries. The authority must serialize administrative updates and maintain the external witness and epoch floors. No store read lock is held across filesystem sync.
5. `claim` persists pending membership before releasing a reply, then checks both deadlines again. `confirm` persists activation before acknowledgement. `expired` durably moves pending entries to the revocation outbox; repeat publication until `reconcile` sees the exact leaf on a fresh, complete signed CRL. An uncertain commit fences the owner; reopen and reconcile. An invitation burned before the pending commit cannot produce a delivered reply.

The host-only `R9CLAIM2` snapshot holds ordered `(state:u8, deadline:u64, credential_len:u32, R9CRED02)` records and a 32-byte keyed BLAKE3 tag. The local subkey binds the notification key, ticket namespace, pin and exact gateway credential. A single synced rename replaces the file. Recovery bounds the image to 64 MiB, enforces configured member capacity, authenticates before decoding and rejects conflicting order, invalid state or malformed credentials. Reads reverify current authority; recovered active records alone do not grant access. This first implementation rewrites the bounded snapshot on changes.

## Cutover dependencies

The host adapters are explicit library entry points. Deployment still needs
independently protected witness and ticket storage, target lock/sync evidence,
key custody, daemon wiring for the [authenticated outbox](IS4-PUBLICATION.md#authenticated-outbox-handoff) and external witness coordination.
Agree on approval policy/lifetime, machine-only enrollment, root rotation with
live old chains, gateway notification-key distribution and epoch rollover.
Coordinate Roads, gateway and client selection, protected private provisioning,
authenticated response transport (including header and TTL), per-claim bounded
reads, and live Noise verification before switching the binaries. No assertion
of network, power-loss or target interoperability.

## Host evidence

`cargo test --offline --locked` passed for `domctl --all-features` (35) and
`enrollsrv --features issue-v2` (23 existing + [7 integration tests](../../sys/src/libstd_r9/examples/enrollsrv/tests/issue_v2.rs)), plus 16 `enroll` tests.
Both passed `cargo clippy --offline --locked --all-features --all-targets
--no-deps -- -D warnings`. `rustfmt --check` passed on the new Rust files.

The tests issue UID `9007199254740993`, GIDs `0,63,64,4294967297,u64::MAX`
and two serials `4294967297` under distinct issuers with the same KID. They
exercise failed checkpoint acknowledgement through restart and exhaustion,
delegate renewal with a new KID, grant and claim substitutions, duplicate
redemption, exact confirmation framing, mismatched authenticated fields,
expiry retries and fresh/stale, wrong-pin, UID, leaf, parent and gateway CRLs.
The durable tests also exercise concurrent redemption, a witness behind the local ledger above `2^32`, pending and active restart, a substituted ticket book, mismatched publication time, publication changes, expiry and outbox recovery, failed storage commit, replay after failure, modified tags and truncation.
