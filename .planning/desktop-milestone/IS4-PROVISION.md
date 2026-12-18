# IS-4 — protected offline user publication

Base `87fc6f59`. Explicit macOS/Linux **in-process** API for one local user.
The [public staging CLI](IS4-CLIENTS.md) still produces only public files.
The protected owner calls [enroll::provision_v2::provision](../../sys/src/libstd_r9/examples/enroll/src/provision_v2.rs)
to publish, then [LoginVault::unlock](IS4-FACTOTUM.md) separately to activate.
No default command, ctl, boot or network path selects this API.

## Opt in

1. Use an independently configured `LoginVault` with the local pin, epoch and
   directory floors and last accepted signed CRL with its original publication
   time. Keep trust current and serialize updates with provisioning. Authorize
   the intended user and any replacement in the protected caller.
2. Call `enroll::provision_v2::PendingIdentity::generate()` locally. Pass only
   `public_key()` to the issuer and public staging client. Hold the opaque
   pending handle in the protected process throughout issuance. Drop it to
   abandon the attempt or after success; process loss requires new issuance.
3. Retain `enroll::v2::OfflineFile::read(independent_scan, reader)` for this
   selection. Use `with_verified` and `stage` with an independent snapshot, or
   supply a completed `stage-v2` directory and make a fresh protected selection
   of the original bundle and QR. Compare the six digits out of band. The
   staging directory, marker and digest names alone confer no authority.
4. With imports from `enroll::provision_v2`, call:

   ```rust
   provision(&login, &pending, &selection, digits, staged, Publication {
       directory: private_dir,
       passphrase,
       now_unix,
       cancelled: &cancelled,
   })?;
   ```

   Use a trusted clock, a protected nonempty passphrase buffer cleared by the
   caller and a fresh `AtomicBool` initially false. Never put private material
   in argv, logs, ctl or staging. Invalid/blank digits refuse intake. Set the
   flag to request cancellation; the final check is immediately before rename.
   A request racing past that check cannot undo the commit. Check the result.
5. Unlock `private_dir.join(VAULT_NAME)` (`mesh.vault`) using the signed local
   directory, typed name and current trust. Publication by itself leaves any
   resident identity intact. Recheck `verified(now_unix)` after CRL changes.
   A refusal is terminal for the attempt; never fall back to v1.

## What commits

Every attempt verifies the retained QR commitment, SAS, domain, full pin, both
chains, pending key, freshness and epoch against **one current LoginVault**.
It requires the empty `ready` marker and compares both staged regular files,
including exact EOF, against `VerifiedEnrollment::credential_bytes()`. Only
the retained user slice enters [Factotum's writer](../../sys/src/libstd_r9/examples/factotum/src/vault/v2/provision.rs).
The lower-level `LoginVault::provision` independently rechecks that user and
key; use the enrollment entry point for the complete two-role checks.

The writer locks the permanent destination directory. It syncs a new user
companion (0400) and hard-links it without replacement to the exact lowercase
BLAKE3 basename, or checks the existing slot. Slots are immutable by protocol.
It verifies bytes and digest and syncs the file and directory before sealing
the canonical v2 line derived from the verified leaf. The pending secret and
line are wiped on drop. `/dev/urandom` provides the key, fresh salt and nonce;
the existing `DEFAULT_KDF` and `R9VAULT` envelope protect the reference.
After syncing the 0600 sealed temporary file the writer rechecks the slot,
renames over `mesh.vault` in the same directory and syncs the directory.

Pre-rename failure leaves the old vault and its companion in place. A complete
unreferenced companion can remain and is checked on reuse. Interrupted attempts
can also leave `.provision-*` files; they are never recovery candidates.
After rename, `Error::Publish(PublishError::CommitUncertain(_))` means the
new vault became visible but directory sync failed. Stop publishing, reconcile
the on-disk pair under exclusive ownership, verify by unlock and reestablish
durability before proceeding. Never blindly retry or delete old slots; readers
can still hold the previous vault. There is no automatic garbage collection.

## Evidence and limits

The [synthetic host integration tests](../../sys/src/libstd_r9/examples/enroll/tests/offline_v2.rs)
exercise actual invitation rendering, scan, staging, publication, restart,
unlock and revocation. They cover wide IDs, immutable reuse, fresh resealing,
key and companion mismatches, stale state, post-stage gateway revocation,
writer contention, cancellation and replacement with an active old identity.
Factotum also injects failure, late cancellation and companion substitution
after companion sync. On the macOS host `cargo test --offline --locked --workspace`
under `examples/enroll` passed 8 unit and 7 integration tests; `cargo test
--offline --locked` under `examples/factotum` passed 91 with 1 existing ignore.
Changed files passed `rustfmt --check` with child traversal disabled. All-target
Clippy passed with `--no-deps -D warnings` for enroll; Factotum reported existing
warnings outside the changed files.

Require stable trusted paths, a completed stable staging tree and an existing
durable private destination (use 0700) with cooperating writers. Advisory
directory locks, exclusive creation, hard links, atomic local rename and
ordered file/directory sync must work. These checks do not defend against a
hostile directory owner, volume rollback or a compromised process. Host tests
do not establish power-loss behavior. Before defaults, validate target entropy,
storage transactions, crash recovery and memory limits, integrate durable
[trust history and rollback protection](IS4-PUBLICATION.md), protected UI/IPC,
rotation and reader coordination. Online claims, PSKs, gateway installation,
proof, authenticated sessions and revocation enforcement remain separate work.
