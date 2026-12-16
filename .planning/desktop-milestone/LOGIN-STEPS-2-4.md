# Login steps 2-4 (LOGIN-MESH-DESIGN §11): what landed

Branch `feat/login-steps-2-4`, built on the legacy-auth fence branch
(`worktree-agent-a831165962fa27d9e`) plus the design doc (da82adaa).
Host-tested only.  No QEMU gate was run.

## Owner decisions

The owner answered LOGIN-MESH-DESIGN §12 on 2026-12-16.  This table records
each answer and where it touches steps 2-4.

| Q | Decision | Where it lands here |
|---|---|---|
| Q1 | The signed user directory is the uid→name authority.  An unlisted principal gets its decimal uid for non-interactive mesh access.  Interactive login (console, cpu, rexexec) requires a directory entry.  A client-asserted name is never used. | `crypto::userdir::principal_name` (decimal fallback) and `crypto::userdir::interactive_name` (`None` when unlisted).  factotum `noise_ik role=server need=user` is the interactive check: it refuses an unlisted principal.  Without `need=` a user cert gets the decimal fallback.  A configured directory that fails to verify refuses the handshake (fail closed, like the CRL). |
| Q2 | KDF = RustCrypto `argon2` (Argon2id), if `audit_licenses.py` and the r9 std build pass. | Step 4. |
| Q3 | On a terminal, hostowner = the logged-in user.  On a CPU server, hostowner = the machine. | Step 5 (not here).  The step 4 vault and prompt APIs work for either. |
| Q4 | The epoch is a monotonic value published in the signed CRL header; the wall clock is only a sanity check.  1 epoch = 1 day. | The directory carries no epoch: its reserved bytes 16..24 stay zero, and the epoch source is the CRL header.  No change in steps 2-4. |
| Q5 | With a stale CRL, local console login is allowed; mesh dials and serving are refused until the CRL is refreshed. | Vault unlock (step 4) is local and makes no CRL-freshness check.  Enforcing refresh is step 9. |
| Q6-Q10 | Out of scope for steps 2-4.  (Q8: a roads user gets a shell only through an explicit local RBAC grant plus an explicit directory entry, which `interactive_name` already requires.) | — |

## Step 2: signed user directory

### Format

`/n/dom/<dom>/users` is Harvey `/adm/users` text, one `id:name:leader:members`
row per line, so a file server can serve it as `/adm/users` unchanged.

- A user row's `id` is the decimal `MeshCert` principal uid.  uid 0 (NODE-only
  certificates) and `0xFFFFFFFF` (roads `ANON_UID`) are refused, and so is a
  leading zero.
- A group row's `id` is `g<bit>`, `bit` in 0..=63: the name labels that
  `groups_mask` bit.  Its members list is informational.  Group names for a
  principal come from its certificate mask only, never from membership lists.
- Names are 1..=27 bytes of `[A-Za-z0-9._-]`, start with a letter (so a name
  can never collide with the decimal-uid fallback) and are not `none`.  Users
  and groups share one namespace.  Ids and names are unique.  Leaders and
  members must name rows in the file.
- `domctl` writes rows sorted by id, users first.

`/n/dom/<dom>/users.sig` is a detached 144-byte `SignedUsersHeader`, laid out
like the CRL's `SignedCrlHeader`:

| Bytes | Field |
|---|---|
| 0..4 | magic `R9US` |
| 4 | version 1 |
| 5 | flags, 0 |
| 6..8 | issuer key id (LE) |
| 8..16 | `seq` (LE), strictly increasing per signing |
| 16..24 | zero (reserved; under Q4 the epoch comes from the CRL header, not from here) |
| 24..40 | `BLAKE3_128("r9 mesh authdom" ‖ dom)` |
| 40..44 | body length (LE) |
| 44..48 | zero |
| 48..80 | BLAKE3 over the body |
| 80..144 | Ed25519 by the domain CA over bytes 0..80, domain separator `"r9 mesh users sig"` |

A detached signature keeps the body byte-identical to `/adm/users`.

### API (`crypto::userdir`, no_std + alloc, shareable by factotum, cpusrv and fossil)

- `UserDirectory::{parse, render, add, remove, name_of, group_names, rows}`
- `SignedUsersHeader::{sign, decode, to_bytes, tbs_bytes}`
- `verify_signed(ed25519, sig, body, dom, min_accepted_seq, resolve_kid) ->
  VerifiedUserDirectory { seq, directory }`.  It refuses, in this order: a
  wrong domain, an unknown kid, a bad signature, a body that is not the signed
  one, `seq < min_accepted_seq` (rollback), and a malformed body.
- `principal_name(Option<&UserDirectory>, uid) -> String` (non-interactive: falls back to the decimal uid)
- `interactive_name(Option<&UserDirectory>, uid) -> Option<String>` (login: a directory row or nothing)

### domctl

```
domctl users add  dom=<d> [file=<users>] name=<n> (uid=<u32> | bit=<0..63>) [leader=<n>] [members=a,b]
domctl users rm   dom=<d> [file=<users>] name=<n>
domctl users list dom=<d> [file=<users>] [ca_pub=<64hex>]   # verifies when ca_pub= is given
domctl users sign dom=<d> [file=<users>] ca_key=<path> [kid=<u16>] [seq=<u64>]
```

`file=` defaults to `/n/dom/<dom>/users`.  `sign` writes `<file>.sig` at the
previous signature's `seq + 1` (or `seq=` if that is higher).  `add` and `rm`
leave the old signature in place, and it stops verifying until `sign` runs
again.

### Tests

- crypto `userdir::tests` (6): sign/verify and mapping, unlisted uid →
  decimal, tamper (body, signature, other CA, other domain, unknown kid,
  truncation), rollback, malformed rows, add/remove.
- domctl `domctl_users_add_rm_sign_and_verify`.

Not done: roads principals (`<provider>:<uid>` rows) need an id form that does
not clash with `:`.  Under Q8 they also need an explicit row and an RBAC
grant.

## Step 3: factotum AuthInfo after noise_ik; node vs user certs

### Keys and attributes

- New key type `mesh_users dom=<d> path=<users> [sig=<users.sig>] [seq=<floor>]`.
  It is a mesh key (it marks `dom` as a mesh domain, like `mesh_crl`).  `sig`
  defaults to `<path>.sig`.  On every verified read factotum raises the key's
  `seq=` to the accepted sequence, so a re-served older directory is refused
  as a rollback.  An admin can also pin a floor by writing `seq=`.  With no
  `mesh_users` key, every principal is named by its decimal uid.  A
  configured directory that is missing, tampered with or rolled back refuses
  the handshake.
- The signature's kid must equal the `mesh_ca` key's `kid=` when it has one.
- `start proto=noise_ik role=server need=user` is the interactive-login
  check.  It refuses (a) a certificate that is not a user certificate and
  (b) a user with no directory row (owner Q1).  `need=` on a client, or any
  other value, is refused at `start`.

### Node vs user certificates

`CertFlags` can tell them apart: a **user certificate** has the `USER` bit
and a uid other than 0 and `ANON_UID` (`noise_ik::is_user_cert`).  The
handshake still verifies `CertFlags::NODE` for every peer, as before.  Every
user cert carries NODE too (`domctl invite` issues `NODE|USER`).

### AuthInfo

After a server handshake with a user certificate, `fss.ai` holds
`cuid = suid = name` and `secret` = the 32-byte session secret.  The name is
`interactive_name` under `need=user`, otherwise `principal_name`.  `done
haveai` follows on later reads, and the `authinfo` rpc returns Plan 9's
`convAI2M` encoding with `cap = mkcap(sysuser, suid)` registered in
`#¤/caphash`: the same path p9sk1 used, so a libauth `auth_chuid` can
`capuse` it.  The `attr` rpc also gains `peeruid=`, `peeruser=` and
`peergroups=` (group names for the cert's mask bits).

A NODE-only peer gets no AuthInfo (`error no authinfo available`) and no
caphash.

The `done` grant is unchanged: `done <session 32><cap_token 32><peer_node_id 16>`
(80 bytes).

**Found while doing this (not changed):** cpusrv's
`FACTOTUM_SERVER_DONE_LEN` is `5+32+32+16+4+4+4+4+8+2` = 111 bytes, with
uid, serials, groups and epoch after the node id.  cpusrv also reads Msg2
straight after its `write` without a `read` rpc.  Neither matches this
factotum (80-byte grant, Plan 9 rpc `ok`/`read`) on this base or on any
branch in the repo.  It is a pre-existing cpusrv↔factotum mismatch that
belongs to the cpusrv/mesh-session owner.  cpusrv's client-asserted `uname`
(design §2) is also still unfixed.  cpusrv should start the server with
`need=user` and take the name from `authinfo`.

### Tests (factotum, host)

`noise_ik_user_login_fills_authinfo_from_the_directory`,
`an_unlisted_user_is_its_decimal_uid_but_cannot_log_in`,
`need_user_refuses_a_node_certificate_and_node_peers_get_no_authinfo`,
`a_tampered_or_rolled_back_directory_fails_closed`.  The cmdlib libauth half
(`auth_chuid`) is on the H20.6 branch, not this base, so the chuid step
itself is not exercised here.  The cap string and caphash registration are.

## Step 4: passphrase vault and getkey prompt

### KDF (owner Q2): done, Argon2id

- `argon2 = "=0.6.0"` (RustCrypto, MIT OR Apache-2.0), `default-features =
  false, features = ["alloc", "zeroize"]`.  It is a factotum-only dependency:
  the kernel `crypto/` crate is untouched.  It adds `argon2 0.6.0` and
  `blake2 0.11.0`, sharing digest 0.11 with crypto's sha2, plus
  `cpufeatures` on x86.
- `audit_licenses.py`: PASS after `--write` (501/501 crates; the
  `THIRD_PARTY_LICENSES.md` rows regenerated).
- `cargo xtask std --program factotum` builds for x86-64 and aarch64.
- Parameters: `vault::DEFAULT_KDF` = Argon2id v0x13, m = 19 MiB, t = 2,
  p = 1 (the RustCrypto/OWASP baseline; one constant).  They are stored in
  the vault header and authenticated by the tag.  `vault::MAX_KDF` (256 MiB,
  t = 16, p = 8) caps what `open` will compute before the tag is checked.

### Vault format (`factotum::vault`)

```
"R9VAULT\n" | version 1 | kdf 1 (Argon2id) | m_kib u32 | t u32 | p u32
| salt[16] | nonce[12] | ct_len u32 | ct | tag[32]          (LE integers)
```

The Argon2id root goes through HKDF-SHA256 to give a ChaCha20 key and a
keyed-BLAKE3 key.  The tag covers every byte before it (encrypt-then-MAC,
crypto's primitives, the same construction as the auxtools secstore vault).
The plaintext is factotum `key` lines.

API: `seal(pass, plaintext, KdfParams, salt, nonce)`, `open(pass, raw) ->
Plaintext` (zeroed on drop), `vault_params(raw)`, and
`unlock(ctx, path, pass)`.  `unlock` refuses the whole vault, before
loading any of it, when:

- a line is not a `key` line;
- a key is not a mesh key (MESH-ONLY);
- a `mesh_id` has no cert (only CA-certified identity);
- the cert does not bind the line's `!priv`;
- the cert fails to verify against the vault's or the ring's `mesh_ca` and
  the CRL.

A vault may hold a NODE cert (the unattended node vault), so `unlock` does
not require `USER`.  The login checks (`USER`, a directory entry) belong to
the handshake `need=user` and to step 5.

### factotum entry points

- ctl `unlock vault=<path> !passphrase=<p>`.
- `factotum -v <vault>`: at start-up, Harvey's secstore loop on `/dev/cons`
  with `rawon` (`passphrase for <vault>: `; a wrong passphrase reprompts and
  an empty one quits).  Harvey's factotum has no vault flag, so `-v` is r9's.
- `factotum -g 'params'`: Harvey `askuser`, i.e. `promptforkey`
  (`!Adding key: …`, then the public queries, then the `!` queries under
  `rawon`, then `!`) followed by `sendkey` to `<mtpt>/factotum/ctl`.  `-g`
  no longer refuses.
- `getkey::rpc_with_getkey(rpc, request, getkey, tries)`: libauth
  `auth_rpc`'s `needkey` → `auth_getkey` → retry loop, bounded.  cmdlib has
  no `auth` module on this base (it is on the H20.6 branch), so the helper
  lives in factotum.  When H20.6 lands, `auth_getkey` should be a thin
  `factotum -g` spawn around it.
- `getkey::Cons` is the console seam (`write`, `read_byte`, `set_raw`).
  `readcons` follows Harvey's editing: `\b`, `^U`, DEL/EOF to cancel, and an
  empty line takes the default.

Not done: the blocking `/mnt/factotum/needkey` reader protocol (an rpc
parked until a getkey agent answers by tag).  `r9_9p::serve` is
synchronous, so a `needkey` reply is still returned at once (as
`rpc.rs:324` notes) and the client-side retry loop does the work.  The
`needkey` and `confirm` files stay inert.

### Tests (factotum, host; 46 total)

- `vault::tests`: round trip, wrong passphrase, tamper (header, KDF
  parameters, ciphertext, tag, magic, truncation, oversized parameters),
  and the default parameters.
- `getkey::tests`: promptforkey with a fake console (raw only for `!`, never
  echoed), line kill and cancel, the unlock retry loop, and the needkey retry.
- `noise_ik_tests`:
  - `a_vault_unlocks_into_factotum_and_its_key_logs_in`: a wrong passphrase
    loads nothing; the unlocked key completes a `need=user` login as
    `alice`.
  - `a_tampered_or_foreign_vault_is_refused`: tampered, wrong `!priv`,
    certless, non-mesh key, and foreign CA.
  - `the_passphrase_prompt_unlocks_through_a_fake_console`.

## Verification (steps 2-4)

- crypto `cargo test`: green (userdir 6).
- domctl `cargo test --lib`: 25.
- factotum `cargo test --lib`: 46.
- clippy: no new warnings in the touched code.
- `cargo xtask check`: rc=0.
- `cargo test -p xtask`: green.
- `cargo xtask test-user`: rc=0.
- `audit_licenses.py`: PASS.
- `cargo xtask std` for factotum and domctl on x86-64 and aarch64: built.
- No QEMU gate was run.
