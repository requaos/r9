# IS-4 — host v2 issuance and confirmation

Base `87fc6f59`. Enable `issue-v2` on the standalone `domctl` or `enrollsrv`
manifest. These are explicit **library** entry points. The existing binaries,
9P namespace and default dependency paths still speak their original formats.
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

## Cutover dependencies

The tests use synthetic in-memory witness and spent-ticket implementations
outside the real file ledger. There is no default registry or ticket store.
Deployment needs authenticated non-rollbackable storage, target lock/sync
evidence, key custody, durable pending/active and revocation-outbox recovery
before reply delivery, and coordination with [publication](IS4-PUBLICATION.md).
Agree on approval policy/lifetime, machine-only enrollment, root rotation with
live old chains, gateway notification-key distribution and epoch rollover.
Coordinate Roads, gateway and client selection, protected private provisioning,
authenticated response transport (including header and TTL), per-claim bounded
reads, and live Noise verification before switching the binaries. No assertion
of network, power-loss or target interoperability.

## Host evidence

`cargo test --offline --locked` passed for `domctl --all-features` (35) and
`enrollsrv --features issue-v2` (23 existing + [4 synthetic integration tests](../../sys/src/libstd_r9/examples/enrollsrv/tests/issue_v2.rs)).
Both passed `cargo clippy --offline --locked --all-features --all-targets
--no-deps -- -D warnings`. `rustfmt --check` passed on the new Rust files.

The tests issue UID `9007199254740993`, GIDs `0,63,64,4294967297,u64::MAX`
and two serials `4294967297` under distinct issuers with the same KID. They
exercise failed checkpoint acknowledgement through restart and exhaustion,
delegate renewal with a new KID, grant and claim substitutions, duplicate
redemption, exact confirmation framing, mismatched authenticated fields,
expiry retries and fresh/stale, wrong-pin, UID, leaf, parent and gateway CRLs.
