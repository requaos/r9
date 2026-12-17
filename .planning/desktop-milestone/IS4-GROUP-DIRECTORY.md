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

## R9US v2: detached `users.sig`

[`crypto::identity::directory`](../../crypto/src/identity/directory.rs) signs the
exact `users` bytes. The detached file is **exactly 160 bytes**. Offsets are
end-exclusive; integers are little-endian. Domain and issuer IDs are opaque.

| Bytes | Field |
|---|---|
| 0..4, 4, 5 | ASCII `R9US`, version byte `2`, zero |
| 6..8, 8..16 | Pinned root KID `u16`, nonzero directory sequence `u64` |
| 16..32, 32..48 | Serving domain hash, stable root issuer ID |
| 48..52, 52..64 | Exact body length `u32`, twelve zero bytes |
| 64..96 | Unkeyed BLAKE3-256 of the complete body, including any final LF |
| 96..160 | Ed25519 signature over `"r9 mesh users sig v2\0"` (one NUL) followed by bytes `0..96` |

`sign` validates the text and requires the seed to derive the pinned public key.
`VerifiedDirectory::verify` requires an independently trusted `RootPin`, exact
magic, version, reserved bytes, lengths, domain, issuer ID and KID, strict
signature verification with that key, sequence at or above the caller's
inclusive floor, and matching digest before allocating indexes. Any failure
rejects the complete snapshot. Neither a v1 signature nor a raw text parser
can produce a verified v2 directory. The legacy `users` commands still use v1.

Body rules for this profile:

- At most **1,048,576 bytes**, **65,536 rows**, **4,096 bytes per row** excluding
  LF. Empty body is allowed. Separate rows with LF; the final LF is optional.
  No blank rows, CR, whitespace trimming or text normalization.
- Exactly `uid:name:leader:members` or `g<gid>:name:leader:members`. `Uid` is
  `1..=2^64−1`; `Gid` is `0..=2^64−1`. Both use canonical unsigned ASCII decimal
  without signs or redundant leading zeros. `g1` names GID 1, never a bit.
  IDs are unique within each kind; user 1 and group 1 may coexist.
- Names are globally unique, case-sensitive, 1–27 bytes, begin with an ASCII
  letter and contain only `[A-Za-z0-9._-]`; `none` is reserved. The leader is
  empty or a defined name. Members are empty or comma-separated defined names.
  Forward references are allowed. No reference grants access.
- The decoder counts and bounds rows, reserves indexes fallibly, borrows names
  from the authenticated bytes, sorts by numeric ID and by name for uniqueness,
  then binary-searches references without expanding member lists. Input row
  order is unrestricted and remains part of the digest.

## Checked host path and provisional `R9GROUP1` binding

1. [`domctl::rbac_compile::compile_membership`](../../sys/src/libstd_r9/examples/domctl/src/rbac_compile.rs)
   takes numeric policy input, the exact detached signature and directory bytes,
   a trusted serving `RootPin`, a directory sequence floor, signing seed and
   admission limits. It returns the accepted directory sequence and candidate
   bytes. The existing Nix compiler's masks, derived local UIDs and ACL tables
   are not input to this profile.
2. [`VerifiedLabels::verify_users`](../../sys/src/lib/r9-rbac/src/membership/writer.rs)
   checks the requested domain name against the pin, then requires the shared
   v2 verifier above. It retains the authenticated snapshot, not a second
   editable label table.
3. `Policy::sign` checks the domain and signing key against that pin. It sorts
   providers by slot, principals by `(slot, UID)` and projections by `(slot,
   origin GID)`. It emits only membership tables; claims, scopes, rules, role
   lists, overrides and permission ceilings are empty. CRL failure is closed.
4. Before returning bytes, `VerifiedLabels::verify_policy` calls
   [`GroupPolicy::verify`](../../sys/src/lib/r9-rbac/src/membership/wire.rs).
   The reader requires a `VerifiedDirectory`, uses its root to authenticate the
   policy, checks the independent policy sequence floor and epoch, enforces
   image/reference/set budgets and requires exact agreement as follows.

| Signed arena bytes | Field |
|---|---|
| 0..8 | ASCII `R9GROUP1` |
| 8..12, 12..16 | Group count `u32`, projection count `u32` |
| 16..24 | Exact verified directory sequence `u64` |
| 24..56 | Exact verified directory body digest from `users.sig[64..96]` |
| 56.. | Mapped user names in principal order, all `(gid:u64, name)` rows in increasing GID order, then `(slot:u16, origin_gid:u64, serving_gid:u64)` triples in `(slot, origin_gid)` order |

Each name is a `u8` byte length then name bytes. One canonical `R9IDSET1`
frame per provider then principal follows, including empty sets. References
are relative to the start of the arena and cannot point into the prefix.
The policy body hash covers the entire arena. Reject a different sequence even
for identical bytes, or different bytes at the same sequence even if all names
match. Also compare every copied group and mapped user name with the signed
directory: a re-signed policy cannot relabel a GID by retaining the binding.
Extra directory users do not acquire mappings. The prior unbound layout has
no fallback reader.

## Evidence and open decisions

[Directory tests](../../crypto/tests/identity_directory.rs) independently construct
the signed header and check malformed and maximum-row inputs. [Writer tests](../../sys/src/lib/r9-rbac/src/membership/writer/tests.rs)
verify synthetic signed directory, policy, credential and CRL bytes through
resolution of UID `9007199254740993` and `import` GID `4294967297`, distinct
from UID/GID 1. [domctl tests](../../sys/src/libstd_r9/examples/domctl/tests/rbac_membership.rs)
cover v1 refusal, mismatched pins, stale directories and disagreement despite
identical visible labels.

Before coordinated cutover:

- Confirm the provisional bounds and copied label layout, whether every
  referenced GID must be named, and how foreign aliases are reserved against
  native UID allocation, renames and deletion.
- Define durable independent sequence floors and equal-sequence byte checks
  against previously admitted state. Pair agreement alone cannot detect rollback
  of both files. Specify atomic publication, restart recovery and live checks.
  The current pair requires the same root key; settle re-signing and admission
  across rotation while preserving issuer identity and sequence history.
- Coordinate full-width Nix/CLI input, role/scope semantics, target memory
  budgets and consumer admission before enabling any publication or exports.
