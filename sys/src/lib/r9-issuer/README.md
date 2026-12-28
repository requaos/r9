# r9-issuer

Userspace registration and serial allocation for [IS-1](../../../../.planning/desktop-milestone/IDENTITY-WIRE.md#2-issuer-lifecycle).
One `IssuerId { domain, issuer_id }` owns one `u64` counter across all its keys.
Both IDs are opaque 16-byte strings. A `Binding` holds an explicit nonzero
`u16` KID and 32 public bytes. **The caller authenticates the binding.** This
crate checks shape, uniqueness and continuity; it holds no signing material,
verifies no chain and manages no CRL.

## Caller contract

- Provision a private, durable parent directory. For a **new** domain-assigned
  nonzero ID only, call `Issuer::register(root, id, first)` once. Keep the
  resulting `checkpoint()` in an independent authority record. An existing
  directory, including an incomplete registration or retired issuer, prevents
  registration. Never retry a failed open as registration.
- On restart use `Issuer::open(root, trusted_checkpoint)`. The domain, issuer,
  current KID and public key must match exactly. The ledger may be ahead of
  `last_reserved` (lost replies, unused batches), never below it. Retirement in
  either source is final. `Issuer::inspect(root, id)` recovers and reads the
  local record, including historical `bindings()`; it cannot establish trust.
- For one certificate call `reserve_certificate(domain, authority_key)` with
  the authenticated `crypto::identity` types. It checks the authority's stable
  ID, domain and active binding under the same lock as allocation and returns
  a `CertificateRef` plus checkpoint. Persist the checkpoint before issuance.
- Share the writer among threads. `reserve(expected_binding, n)` commits and
  returns `[last + 1, last + n]` and the corresponding checkpoint. Consume the
  range once. Zero and overflow fail without advancing; `u64::MAX` is issuable
  once. Never reclaim an unused range, even after a failed downstream operation.
- `rotate(expected_binding, successor)` requires a previously unused KID, in
  any order. All 65,535 nonzero KIDs are available; then rotation fails. The
  watermark is unchanged, even at exhaustion. `retire(expected_binding)` leaves
  a permanent tombstone. Both return checkpoints. Stop and drain requests before
  switching keys or retiring: a writer fences stale requests, but cannot recall
  ranges already handed out. Discard unconsumed serials.

## Local commit and recovery

The permanent `<domain hex>-<issuer hex>/` directory is the registration marker
and lock target. Registration syncs its parent. Under the lock each change
checks both files against the writer's last state, then replaces `ledger`, then
`floor`. Each replacement creates a same-directory `.new` file exclusively,
writes and syncs it, atomically renames over the destination and syncs the
directory. Only then can a range be returned. Staging files are never read as
state. A storage failure fences the handle: drop it and recover; never assume
the attempted change failed to reach disk.

Both files contain the same bounded local format, integers little-endian:

```text
R9ISSU\0\0 | domain[16] | issuer_id[16] | last_reserved:u64 |
count:u16 | retired:u8 | reserved:u8 (zero) | count * (kid:u16 | public_key[32]) |
BLAKE3-256(all preceding bytes)
```

The magic is the exact 8-byte canonical `R9ISSU\0\0`; the old `R9ISSU01`
encoding and any nonzero reserved byte are rejected.

The final binding is current. Each update rewrites both histories, so cost is
linear in installed keys (at most 2,228,274 bytes per file); batch reservations
when appropriate. On recovery both files must be present and valid. If different,
`ledger` must be exactly one legal transition ahead of `floor`: a higher
watermark, one appended binding, or retirement, with other fields unchanged.
Resync and advance the floor, burning any uncertain range. A regressed ledger,
incompatible history, bad checksum, truncated file or missing state stops
issuance. Do not repair by guessing a counter or deleting the directory. Resolve
ambiguous registration or rotation against the independent authority record;
abandon the ID if continuity cannot be proved.

## Storage and rollback limits

This backend requires `std`, stable local paths, exclusive directory creation,
exclusive `File::try_lock` on an open directory across independent opens and
processes, lock release on last close, atomic same-directory replacement and
real `sync_all` durability for files **and directories**, including ordering
across power loss. One live handle per issuer; another open or inspection gets
`Busy`. Do not fork and reuse the handle. Writers must cooperate; the parent
and directory tree must be protected from outside changes for their lifetime.
An advisory lock cannot coordinate independent copies, hosts or a replaced
directory. Verify these guarantees on the target before enabling writers;
do not assume them on r9, 9P, network mounts or emulated sync/lock operations.
Where absent, route requests to a single durable authority with equivalent
transactions and writer fencing. Host tests do not simulate storage power loss.

The checksum detects damage, not forgery. Neither copy detects a coherent
rollback of both files after restart, loss of the entire registration tree,
or split-brain signing. Maintain a non-rollbackable domain registry of assigned
IDs, authenticated binding history, retirement and maximum reserved serial.
Advance its checkpoint durably **before using any serial**; serialize updates
or compare-and-set monotonically so out-of-order replies cannot lower it or
restore an older binding. Fail closed if that step is uncertain. On recovery
reconcile pending administrative changes and supply the latest trusted floor,
never one derived from `inspect` alone. For failover fence the previous writer
externally. Snapshots of the same volume are not an independent witness.

## Cutover steps

1. `domctl`: add the path dependency and source closure. Adapt the shared
   `crypto::identity` types at this boundary without narrowing. Assign each
   root and delegate its own never-reused ID under the domain root. Pin the
   authenticated root tuple and require explicit `kid=`. For a delegate use
   its verified root-signed subject ID, KID and public key. Enforce one level
   of delegation and validate keys and chain before registration or rotation.
   A delegate certificate uses a reservation from the **parent**. Renewal
   neither registers a new delegate nor derives its KID from that serial.
2. `enrollsrv`: replace partition bounds, the atomic counter and decimal
   watermark with one shared opened writer for the authenticated issuer.
   Use its exact binding on every reservation. Persist the external checkpoint
   and carry `(domain, issuer_id, serial)` and the selected KID separately
   through the full-width producer. Do not feed these values to legacy `u32`
   producers. Route `domctl` requests for a live issuer through its owner or
   perform an exclusive handoff.
3. For rotation, stage an authenticated successor (including a trusted pin
   update for a root), drain work, rotate and reconcile the registry before
   enabling the successor. Keep old verification bindings, CRL sequence and
   issuer-indexed revocations through rotation and retirement. Never reset an
   exhausted issuer. Switch formats and regenerate fixtures with consumers.

Host checks from this directory: `cargo test --offline --locked` and
`cargo clippy --offline --locked --all-targets -- -D warnings`.
