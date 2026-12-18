# IS-4 — local publication of verified membership and revocation

[r9-identity-store](../../sys/src/lib/r9-identity-store/src/lib.rs) is a standalone
`std` host library. One owner serves one domain from a private directory. Its
two independently committed objects are the [signed membership pair](IS4-GROUP-DIRECTORY.md)
and the [complete domain CRL](IDENTITY-WIRE.md#4-revocation). A new revocation
does not need a policy rebuild. The store has no signing keys or sequence
allocator. The opt-in [durable enrollment owner](IS4-ISSUANCE.md) compares each independently pinned CRL with the current publication. Default daemon selection remains pending.

## Independent witness and protected directories

`0a1d7189` adds [`Witness`](../../sys/src/lib/r9-identity-store/src/witness.rs). Provision a private publication directory and a separate private witness directory with different failure and access-control domains. Both directories are created with mode 0700; the handles reject group/world access and check directory identity. Existing directories must already be private. The witness rejects a path nested inside the cache, locks its own directory and persists its signed receipt and floor with the same record/rename/sync protocol as publication. Separate paths on the same disk, as used by the host tests, do not protect against joint rollback.

1. Supply the witness signing seed from independent protected custody. Never store it in the publication or the receipt. Pin its public key separately from the domain root at consumers. `Witness::create(path, &store, seed)` is first provisioning only. Record the initial checkpoint independently. There is no automatic initialization on missing state.
2. After local publication use `acknowledge(previous, &store, seed)` on the exclusive witness. It checks the previous receipt, signer and monotone successor before syncing a replacement. A retry with the current checkpoint returns the same receipt. Reopen with `Witness::open(path, public, minimum)` and `Store::open(..., verified_checkpoint)`. Reconcile any local advance before use. Drain for a pin-history change; this writer does not authorize rotation.
3. `receipt()` checks the disk record and floor before returning the signed 407-byte `R9ACK002`. Its 343-byte body binds pin history, optional membership floor (zero-filled when absent), CRL floor, signer identities, exact byte digests, epoch bounds and the original publication time. Signature: Ed25519 over `"r9 publication witness v2\0" || BLAKE3(body)`. `verify_receipt` works with the portable consumer build. Authenticity alone does not establish currency; the caller must fetch the live receipt independently or supply an independently retained minimum on restart. Do not trust a receipt selected by the peer or recovered from a rolled-back cache.

## Enrollment expiry publication

The domain authority can submit up to `MAX_REVOCATIONS_PER_UPDATE` (4,096) authorized references from the durable expiry outbox to `Store::revoke_certificates(expected_crl_floor, references, seed, now_unix)`. Keep signing on the authority. Authenticate the source and authorize each requested revocation before submission. Use a fresh, independently witnessed predecessor, not a floor copied from an incoming request.

The operation serializes with full-list refresh, checks the in-memory and on-disk predecessor, preserves all UID and issuer sets, and adds each serial under its own issuer. New entries advance the sequence once without raising the epoch floor. An already-applied batch returns the existing signed bytes and original timestamp. A stale predecessor, different domain, exhausted sequence, signing failure or exceeded budget cannot publish a replacement. Rotation requires the normal complete-list publication under the active signer first.

Persist the returned floor independently before distributing the bytes and source timestamp. If publication or acknowledgement is interrupted, recover and reconcile the authoritative checkpoint, then resubmit outstanding requests. The gateway retains each entry until `Owner::reconcile` sees its exact reference on the current signed list.

### Authenticated outbox handoff

[ExpiryRoute](../../sys/src/libstd_r9/examples/enrollsrv/src/issue_v2/durable/delivery.rs) is a host-only `issue-v2` adapter. `7c3474e3` adds `provision(&verified_gateway, sender_path, receiver_path)`. Use two fresh protected destinations. It draws a dedicated route key from the OS, writes and syncs two exclusively created 0400 slots under 0700 directories and returns a commitment after both succeed. Distribute the commitment independently. A failed partial provision publishes no commitment; quarantine the incomplete pair and provision fresh paths. `open(path, role, credential, &commitment)` rejects role/credential substitution, malformed slots, extra links, unsafe modes and mismatching commitments. The authority alone receives the CRL signing seed. `Owner::expiry_batch` returns one bounded frame or `None`. It never acknowledges delivery.

Host command (`enrollsrv`, `issue-v2` feature, Linux/macOS):

```sh
enrollsrv provision-route-v2 TRUST CRL RECEIPT WITNESS_PUB_HEX GATEWAY_CRED GATEWAY_PUB_HEX NEW_GATEWAY_DIR NEW_AUTHORITY_DIR
```

Supply the trusted enrollment snapshot record and complete CRL, the current signed witness receipt, the separately pinned witness Ed25519 public key, the complete node credential and the authenticated gateway X25519 public key. Both hex inputs are public, 64 lowercase digits. The command checks the receipt against the snapshot and verifies the node at the current epoch before creating either destination. Stdout contains only `commitment=<64hex>`. The integration test invokes the binary and opens both slots; wrong gateway, wrong role, wrong commitment and repeated provisioning fail.

`R9EXPR02 | gateway_credential_digest[32] | crl_digest[32] | source_unix:u64 | count:u32 | (issuer_id[16], serial:u64)[count] | mac[32]` uses little-endian integers and keyed BLAKE3 over all preceding bytes. The digests cover the complete credential and signed CRL respectively. Entries are strictly ordered and unique; count is 1–4,096, maximum frame 98,420 bytes. Use a confidential channel and enforce the bound before allocation. The MAC authenticates but does not encrypt the references.

`ExpiryRoute::publish` checks the configured gateway, exact witnessed predecessor and fresh gateway chain, then requires an authority-side authorization decision for **every** `(gateway reference, requested reference)` before publication. The callback must check local issuance and expiry policy. A concurrent publication invalidates the predecessor. After an uncertain response, obtain the current witnessed list before retrying: an old frame cannot advance a newer list. `Owner::acknowledge(snapshot, bytes, receipt, witness_pin)` requires the independently signed receipt and exact accepted snapshot, publishes the matching CRL locally and reconciles the outbox. If entries remain, build the next batch against that publication.

The host integration test sends the request over a Unix socket between separate gateway and authority stores. It covers modified and truncated frames, refused references, predecessor changes, missed acknowledgement, retry and rollback. Deployment still needs independent operator custody, route distribution to the intended hosts and authenticated transport for the live receipt feed.

## Owner and consumer protocol

1. Authenticate the domain's `RootPin` and provisioning data independently.
   For a **new** store only, call `Store::create(path, pin, limits, initial, now)`
   with a nonexisting child of a durable private parent and a fresh
   `Publication { crl, published_unix }`. Provisioning must establish that the
   initial versions are authoritative. A store without a pair can already serve
   and refresh revocations; membership returns `NoPair`. Never use creation
   as recovery for missing, incomplete or damaged state.
2. Record `checkpoint()` in an independent, authenticated, non-rollbackable
   authority record. On restart use `Store::open(path, &pins, limits, expected)`
   with that checkpoint. Local state may be ahead after an interrupted reply.
   Reconcile the recovered checkpoint before use. A stale list can be restored
   to retain its floors; it cannot satisfy a read or admit a pair.
3. Compile outside the store. `publish_pair(Pair { signature, users, policy }, now)`
   accepts the **exact** signed input slices and returns a `PairFloor`.
   `publish_crl(Publication { crl, published_unix }, now)` returns a `CrlFloor`.
   Share the owner between threads. The CRL writer serializes candidate decodes,
   takes only the revocation write lock for installation, and never reads,
   locks or rewrites policy. A failed candidate leaves the current view intact;
   an uncertain storage commit fences the handle. Drop and reopen it.
4. Advance the independent witness **before relying on an update**. Serialize
   witness changes or use monotone compare-and-set per stream, preserving the
   other stream and pin history. Do not overwrite a newer checkpoint with a
   delayed reply. The store commits locally; it cannot transact with that witness.
   A concurrent consumer must gate decisions on witnessed versions, e.g. compare
   the floors in the callback against a locally held, durably acknowledged
   checkpoint and deny on mismatch. Fence the previous owner externally for
   failover. Reconcile uncertain witness changes before serving again.
5. Reacquire `with_snapshot(now, |view| ...)` for each membership decision.
   `view.directory`, `view.policy` and `view.crl` are `VerifiedDirectory`,
   `GroupPolicy` and `FreshCrl`. Their backing bytes/state stay pinned for the
   callback. `with_crl(now, |list, floor| ...)` needs no pair. Callbacks hold
   read locks; keep them short and never reenter the store. The lock order is
   pair then CRL. The pair's borrowed indexes are rebuilt from immutable bytes
   without holding the CRL lock, then freshness is checked again under that
   lock. No reader can observe half a pair or an uncommitted replacement.

For local membership, verify the parsed credential with the trusted credential
pin, authenticated peer key, current epoch and `&view.crl`, then call
`view.policy.resolve(0, &verified)` and check the required named group in the
serving domain. See the [signed decision test](../../sys/src/lib/r9-identity-store/src/tests.rs).
For foreign principals use their origin pin, current **origin** revocations
and explicit provider slot; there is no cross-store transaction. Retain both
certificate references and all applicable UIDs for live and detached-session
rechecks. The caller owns configured epoch floors, policy restrictions beyond
membership, role/scope checks, rechecks and termination. A copied result is
not a capability. There is no stale-console exception in this API.

## Admission and rotation

- `VerifiedDirectory::verify` authenticates R9US v2 and exact `users` text.
  `GroupPolicy::verify` checks R9RBAC02 with the same pin, signed CRL epoch,
  independent policy floor and caller's `PolicyLimits`, including cumulative
  set/reference budgets. The provisional `R9GROUP1` sequence **and** digest
  and every copied label must agree. Directory and policy sequences start at
  one and cannot decrease. Equal directory sequence requires identical detached
  signature and body; equal policy sequence requires the identical image.
  Identity uses BLAKE3-256 over the complete respective bytes. Policy issue
  epoch and minimum valid epoch cannot regress. A later policy can reuse the
  same directory. Changing the directory requires a new policy sequence.
- `VerifiedCrl::verify` and `CrlState::publish` check R9CRL002 and the shared
  freshness policy. Sequence, signed current epoch, emergency floor and source
  publication time cannot decrease. Only identical signed bytes at the same
  sequence may refresh. A higher sequence is a complete authoritative list;
  the signing authority must carry forward revocations across key changes.
  The store neither merges lists nor infers whether an omission was intentional.
- `published_unix` is **trusted source metadata**, not signed by R9CRL002.
  Authenticate it with the publication channel. Supply trusted current Unix
  seconds separately on every use. Never stamp a replay with the time of a
  download, restart, policy change or local file replacement. Recovery uses
  `CrlState::restore` with the persisted source timestamp. Only an explicit
  authoritative refresh can advance it. The shared clock check allows one
  epoch of future skew and two epochs of age; the clock never advances the
  signed domain epoch.
- For rotation drain requests and reopen with the independently authenticated
  **ordered** history, oldest first, successor last. `Checkpoint.pins` binds
  the previous prefix by count and BLAKE3 of `"r9 publication pins v1\0"`,
  domain, stable issuer ID, then each LE `u16` KID and public key. Require
  unique KIDs and unchanged domain/issuer. Checkpoint the extension, even if
  neither file has changed yet. Historical keys can verify persisted snapshots;
  only the final key admits new inputs. Re-sign the pair together with both
  sequences advanced; the CRL can move first or last with its own higher
  sequence. A key presented by an input never establishes trust. Key approval,
  compromise response and the permanent issuer registry remain external.

## Local commit and recovery

The [backend](../../sys/src/lib/r9-identity-store/src/storage.rs) exclusively
locks the permanent directory with `File::try_lock`, checks its device/inode,
and checks the previous stream file and floor against the writer's remembered
digest before replacement. A second owner receives `Busy`. Direct file reads
are not a consumer API.

Each of `pair` and `crl` contains:

```text
magic[8] | previous_record_digest[32] | published_unix:u64 LE | payload |
BLAKE3-256(all preceding bytes)
```

`R9PAIR01` uses time zero and `users.sig[160] || users || policy` (the signed
directory length separates the two bodies). Only first provision has an empty
payload. `R9LIST01` holds the complete CRL. The first predecessor is zero.
`pair.floor` and `crl.floor` are the corresponding 32-byte record digests.
Thus the local floors bind all accepted sequences, epoch floors, timestamp and
exact bytes. Recompute them by re-verification, never by scanning staging files.

For each stream replace the record, then its floor. Each replacement exclusively
creates a same-directory `.new` file, writes and syncs it, renames over the final
file and syncs the directory. Only then can the write lock release a successful
decision. Before the first rename the old state wins. Between replacements the
new record must name the durable floor as its immediate predecessor. On open,
verify both records, bounds, signatures and checkpoint before finishing any
pending floor; sync the directory again before advancing it. Missing files,
corruption, reversed transitions and inconsistent versions stop recovery.
Ignore abandoned staging files; only the locked writer may discard them.

The local checksum detects damage, **not forgery**. A coherent rollback of a
stream and its floor, including losing a same-sequence refresh, can be detected
only up to the independent checkpoint. A stale witness, mutable local metadata,
clock rollback, copied volume, replaced tree or split-brain owner can invalidate
the assumptions. The store requires protected files and cooperating processes.

## Host evidence and limits

Darwin arm64, Rust 1.95 nightly, in `sys/src/lib/r9-identity-store`:

```sh
CARGO_BUILD_JOBS=2 nice -n 15 cargo test --offline --locked
CARGO_BUILD_JOBS=2 nice -n 15 cargo clippy --offline --locked --all-targets -- -D warnings
```

Twelve tests exercise synthetic signed decisions, stale restart, rotation,
conflicts, concurrent readers and writers, writer fencing, failure on either
side of record replacement, recovery and rollback. Bounds include 65,536 rows
in 1,048,576 bytes, exact policy image/reference limits and a 16,842,928-byte
signed CRL with 4,096 issuers. Recovery preflights fixed headers before allocating
the payload. Budget for the old and candidate decoded CRLs, caller wire buffers,
the resident and incoming pair and per-reader indexes. Bound concurrent readers
and input buffers at the service boundary. Tests do not measure target RSS.

This Unix `std` backend needs stable paths, positional reads, exclusive
directory creation, advisory locks across independent opens/processes released
on last close, atomic same-directory replacement, and ordered durable file and
directory sync including the parent. Do not fork and reuse a handle. Host fault
tests do not establish power-loss behavior. Validate those primitives on each
target; no r9, 9P, network mount or other OS durability is assumed. A target
without those guarantees needs a durable authority providing equivalent
transactions and fencing before cutover.
