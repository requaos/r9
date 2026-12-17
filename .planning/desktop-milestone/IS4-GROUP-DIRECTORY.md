# IS-4 — signed directory and membership policy agreement

**Host candidate only, 2026-12-17.** [IDENTITY-WIRE §7](IDENTITY-WIRE.md#7-policy-and-session-boundaries)
defines `R9RBAC02`. The `R9GROUP1` arena prefix is still provisional. No CLI,
publication, login, export or import path selects this writer.

## Which file answers which question?

- The serving domain's signed `/n/dom/<dom>/users` is the sole source of user
  and group **names**. Look up a user by the explicitly mapped serving UID,
  never by searching for a bare origin UID across providers. A name is not a
  mapping. Leader/member text is informational. A *user* called `import` is
  not a group.
- The serving policy assigns one origin domain per slot (local = 0), explicitly
  maps `(slot, origin UID)` to a unique serving UID, and maps foreign
  `(slot, origin GID)` to serving GIDs. A missing principal is denied. A missing
  projection contributes nothing. Equal numeric values across domains have no
  implicit relationship. Two distinct source GIDs can project to the same target;
  one source cannot select two targets.
- The verified origin credential supplies grants. For a foreign origin project
  only granted GIDs; for a local origin retain their values. Intersect with both
  serving-domain allowlists (provider and principal). Named `import` requires
  the exact serving group label **and** membership in that effective `IdSet64`.
  Unlabelled GIDs remain numeric; no decimal-name fallback or bit shifts.

## Checked host path

1. [`domctl::rbac_compile::compile_membership`](../../sys/src/libstd_r9/examples/domctl/src/rbac_compile.rs)
   takes numeric policy input, the exact detached signature and directory bytes,
   a trusted serving `RootPin`, a directory sequence floor, signing seed and
   admission limits. It returns the accepted directory sequence and candidate
   bytes. The existing Nix compiler's masks, derived local UIDs and ACL tables
   are not input to this profile.
2. [`VerifiedLabels::verify_users`](../../sys/src/lib/r9-rbac/src/membership/writer.rs)
   checks the domain against the pin and uses `crypto::userdir::verify_signed`
   with the exact pinned KID and public key. The snapshot has private fields.
   There is no public constructor from text labels, parsed rows or a caller's
   assertion that verification happened.
3. `Policy::sign` checks the domain and signing key against that pin. It sorts
   providers by slot, principals by `(slot, UID)` and projections by `(slot,
   origin GID)`. It emits only membership tables; claims, scopes, rules, role
   lists, overrides and permission ceilings are empty. CRL failure is closed.
   The signed arena starts with `R9GROUP1 | group_count:u32 | projection_count:u32`,
   one length-prefixed mapped user name per principal, all serving `(GID, name)`
   rows in GID order, then the projection triples. Each name length is one byte.
   One canonical `R9IDSET1` frame per provider then principal follows, including
   empty sets. References are relative to the start of the arena.
4. Before returning bytes, `VerifiedLabels::verify_policy` runs the existing
   signed reader with image, reference and cumulative set limits. It requires
   exact group table agreement and compares **every** principal's mapped name.
   Extra directory users do not acquire mappings. Use the same check against
   the current verified directory, trusted epoch and independent durable policy
   sequence floor when admitting a pair. `GroupPolicy::verify` alone authenticates
   only the policy, not agreement with a current `users` snapshot.

## Compatibility and open decisions

The current [`R9US` v1 verifier](../../crypto/src/userdir.rs) names `u32` users
and labels group **bits** 0–63. Only verified user-only directories can supply
compatible names here. The adapter refuses the whole directory on a bit row;
the verifier rejects out-of-range IDs. Thus this adapter cannot produce a
named `import` grant. Wide group and user labels in the [writer tests](../../sys/src/lib/r9-rbac/src/membership/writer/tests.rs)
are private synthetic post-verification fixtures. The [domctl tests](../../sys/src/libstd_r9/examples/domctl/tests/rbac_membership.rs)
exercise actual detached signatures, tampering, sequence, KID and domain checks.

Before coordinated cutover:

- Replace the host input adapter with the shared full-width signed `users`
  verifier once its row syntax, issuer binding, limits and rotation rules are
  settled. Do not reinterpret bit rows or retain a dual reader. Decide whether
  every referenced GID must have a label and how foreign aliases are reserved
  against native UID allocation, renames and deletion.
- Decide whether to retain the copied prefix or bind a directory sequence and
  digest directly. The current prefix authenticates label values only; it cannot
  distinguish two snapshots with the same relevant labels. Policy and directory
  sequences are independent. Define durable floors, equal-sequence byte checks,
  atomic pair publication, restart recovery and live re-evaluation on change.
  Refuse missing, stale, ambiguous or disagreeing inputs before named access.
- Coordinate full-width Nix/CLI input, role/scope semantics, target memory
  budgets and consumer admission before enabling any publication or exports.
