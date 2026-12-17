# Mesh-native login and authentication: design options

Status: design scope only, not approved. Written 2026-12-16 against `feat/declarative-desktop`
at c8340eb2, after the owner's MESH-ONLY decision of the same day.
Related: TRACKER H20.6 (security), H20.5 (namespace/proc), `fix/rexexec-mesh-only` (435fc71b),
H20.6 branch `worktree-agent-a784362b5b692a256` (23f08f43..00860726, not merged), and
`.planning/desktop-milestone/MOUNT-AEAD-PROPOSAL.md` (being scoped in parallel; not yet on this
branch).

## 1. Problem

Every Plan 9 way to "become user X" ends at authsrv checking a password-derived key:
console `boot`/`auth/login`, telnetd/rlogind (p9cr), ftpd (p9cr), imap4d (cram/p9cr),
rexexec/cpu (p9any/p9sk1), secstore (PAK), and `auth_userpasswd`. MESH-ONLY removes authsrv,
keyfs, p9sk1, p9cr, cram and PAK. The single identity authority is now the mesh domain
authority:

- `domctl` signs 152-byte Ed25519 `MeshCert`s binding a static X25519 key to
  `(domain_hash, serial, principal_uid, groups_mask, valid_from/expires epoch, flags)`
  (`crypto/src/cert.rs`), and a signed Roaring CRL (`revoked.roar`: serials, uids, epoch floor,
  monotonic `crl_seq`).
- factotum holds `mesh_ca`, `mesh_id` (`!priv`, `cert`), `mesh_peer`, `mesh_crl` keys and runs
  `proto=noise_ik` (Noise_IKpsk2) (`factotum/src/proto/noise_ik.rs`).
- roads federation adds trusted external providers, mapped to local principals by RBAC
  (`docs/r9-roads-federated-identity-spec.md`, `docs/r9-rbac-stacked-acl-spec.md`).

So a principal is "whoever can complete a Noise handshake with the private key matching a valid,
unrevoked USER cert". Login has to become "make that key usable by this person's processes, and
give those processes the matching Plan 9 user name and namespace".

## 2. What exists today (findings)

| Piece | State | Consequence for login |
|---|---|---|
| `#c/user`, `#c/hostowner`, `#¤/caphash`, `#¤/capuse` (`port/src/devcons.rs`, `devcap.rs`) | Plan 9 semantics: user write only to `none`; hostowner writable by eve; caphash eve-only; capuse `from@to@key` | The chuid mechanism login needs is already in the kernel. No kernel change is needed to switch a process's user. |
| factotum `authinfo` (`rpc.rs:445-470`) | Mints `mkcap(sysuser, suid)` and registers the hash in caphash | Works for any proto that fills `fss.ai` |
| factotum `noise_ik` server (`noise_ik.rs:276-362`) | Verifies the peer cert with `CertFlags::NODE` only, loads the CRL, returns `done <session><cap_token><peer_node_id>`. **Never sets `fss.ai`** | `auth_chuid` cannot run after a mesh handshake. There is no principal-to-user-name step. A NODE-only cert (uid 0) passes the same check a user cert does |
| `MeshCert` | Numeric `principal_uid` only. No name field, and no room in the fixed 152 bytes | Plan 9 user names (`#c/user`, file owners, `/usr/$user`, `newns(user)`) need a uid-to-name mapping that does not exist. RBAC uses `local:1001` numerics. `domctl invite --user alice-phone` keeps the name only as a ticket label |
| cpusrv (`cpusrv/src/bootstrap_srv.rs:89-149`) | Mesh handshake works and verifies `NODE|USER`, but `uname` comes from the client's plaintext `Tauth` and is not bound to the cert's principal. `cpu_handler.rs:199` parses uname as a u32 | Without a binding, a valid cert holder can claim any uname. This must be fixed before cpu counts as login |
| cpusrv live CRL (`gen1_bridge.rs:49-65,363`) / exportfs (`port/src/exportfs.rs:1806`) | O(1) leaf + delegating-parent revocation check, done per frame (`admit`) against an in-memory CRL view | This is the precedent for re-checking sessions. Nothing refreshes the CRL view yet |
| factotum `-g`, `needkey`, `confirm` (`main.rs:345-348`, `fs.rs:289`) | `-g` refuses. `needkey`/`confirm` exist as files but read 0 | No interactive key-loading path |
| desktop `fbcons` (`fbcons/src/lib.rs`) | Compares typed user/password with plaintext `/adm/desktop.auth`. Does not set `#c/user`. rio runs as hostowner `glenda` | This is the only "login" today, and it is not a mesh credential |
| desktop termrc | `factotum -s factotum -m /mnt` with no keys, then `cpusrv serve` | The machine has no identity at boot |
| auxtools `secstore` vault | ChaCha20 + keyed-BLAKE3, key = HKDF-SHA256(passphrase) | Usable as a local keystore format, but HKDF is not memory-hard. `crypto/` has no Argon2/scrypt |
| H20.6 branch | telnetd/rlogind/ftpd moved to factotum p9cr, imap4d to cram/p9cr, secstored to PAK, rexexec to p9any. All fail closed because factotum lacks those protos | Under MESH-ONLY those protocol choices are dead ends. Their fail-closed behaviour and the cmdlib libauth server half (`auth_proxy`, `auth_challenge`, `auth_chuid`, `LiveIdentity`) are worth keeping |
| `fix/rexexec-mesh-only` | `AuthMethod` seam with `MeshPending`, which always refuses | The slot for a `noise_ik` method |
| nettools `ssh2` | `server_secret()` is a constant `blake3_hash("r9 ssh2 server ephemeral")` (`ssh2.rs:682`) | Aside: the server ephemeral is fixed, so the server side has no forward secrecy. Fix before any ssh server is exposed |
| kernel `/proc/n/status` | User is always glenda (H20.5) | Login results are invisible to `ps` until this port/src bug is fixed |

## 3. Constraints

1. **Keys never leave factotum.** `!priv` is read only by factotum (or a hardware token). Login
   tools hand factotum an *encrypted* blob plus a passphrase, or point it at a token. They never
   hold the decrypted key. The one documented exception is r9term on Android, which links
   `crypto/` directly: Keystore wraps the key and it is unwrapped into a `ScrubBytes` buffer only
   for the handshake (`docs/r9term-handshake-r9cpu-design.md` §2). That is a client-device
   exception, not a model for r9 nodes.
2. **One authority.** The authority is the domain CA (and roads providers through RBAC mapping).
   Nothing local may mint identity. A local passphrase only unlocks a key the authority already
   certified. A local name map may not rename a principal.
3. **Harvey conventions where they still apply.** factotum rpc/ctl/needkey/confirm, `authinfo`
   to cap to `#¤/capuse`, `newns(user, "/lib/namespace")`, `/adm/users` text format,
   listen-started services with the call on fd 0, `-a` for `none`, and 9P servers mounted from
   `/srv` (never 9P over stdio). Drop only what MESH-ONLY drops: authsrv, tickets, and password
   protocols.
4. **port/src needs owner approval.** Kernel needs are listed in §9 as proposals.
5. **Fail closed.** Every path that cannot complete mesh authentication refuses before reading
   input. This keeps the H20.6 and rexexec-mesh-only behaviour.

## 4. Cross-cutting prerequisite: principal-to-name binding

Every area below needs a trustworthy `principal_uid -> name (+ group names)` mapping. Options:

| Option | Description | Pros | Cons | Effort |
|---|---|---|---|---|
| N1 Signed domain user directory (recommended) | `domctl users` writes `/n/dom/<dom>/users`: Harvey `/adm/users` text (`id:name:leader:members`, with `id` = principal_uid) followed by a signed trailer reusing the CRL header shape (`R9US` magic, `seq`, body digest, Ed25519 under the CA kid). factotum, cpusrv and file servers verify it like `revoked.roar` | One authority. Keeps Harvey's format, and file servers can serve it as `/adm/users`. Roads principals map as `<provider>:<uid>` rows. Revocable by seq bump | A new signed artifact plus a parser shared by factotum, cpusrv and fossil | S-M (host-only crate + domctl verb) |
| N2 Local `/adm/users` with numeric ids | Each node maps uid to name locally | Zero new formats | A local admin can alias uid 1001 to `glenda`, which breaks constraint 2 | XS |
| N3 Name in the cert | Cert format change | Self-contained | 152-byte format is frozen and already shipped in R9EB1/R9QR1 bundles; names change | L, rejected |
| N4 Name = decimal uid | `#c/user` = `1001` | Trivial; cpusrv already half-does this | Hostile to people and to `/usr/$user`. Plan 9 tools assume names | XS, fallback only |

Recommendation: **N1**, with N4 as the fallback name for a principal missing from a verified
directory. Never fall back to the client-asserted uname. Group *names* in the directory are
labels for domain-scoped 64-bit GIDs under [ID-SCALE](IDENTITY-SCALING.md). Authorization comes
from the verified bundled group set, delegated limits and RBAC policy, never from directory
membership alone. Use `(authority_domain, uid)` for name lookup and explicit local mappings
for federated identities.

## 5. Area 1: console and local login

Two machine roles need different answers, as in Plan 9:

- **Terminal (single person, the desktop milestone):** in Plan 9 the hostowner *is* the user.
- **CPU/server console (multi-user):** the hostowner is the machine principal, and users become
  themselves through chuid.

In both roles the machine itself should hold a NODE cert (hostowner's `mesh_id`) so that it can
serve and dial without anyone logged in.

### Options

**(a) Local encrypted keystore unlocked by passphrase ("local secstore").**
`mesh_id` `!priv` + `cert` (+ `mesh_ca`, CRL path) sealed in a vault file
(`/usr/<name>/lib/mesh.vault` or `/adm/keys/<uid>.vault`). The person types name + passphrase.
factotum (not the login tool) derives the key, decrypts, verifies the cert against `mesh_ca`
and the CRL, checks `USER` and that the directory name matches the typed name, and then loads
the key. The authority is not contacted. The cert is the identity, and the passphrase only
unlocks it.
- Pros: works offline; no new hardware; reuses the auxtools secstore vault code and factotum
  ctl. Maps onto Harvey's "factotum asks for the password at boot".
- Cons: a stolen vault allows an offline passphrase search, so this needs a memory-hard KDF
  (Argon2id or balloon hashing; `crypto/` has neither, so a dependency or implementation
  decision is needed). With no network, revocation is only as fresh as the cached CRL.
- Effort: M. Vault format v2 with KDF params, a factotum `ctl` verb
  `unlock vault=<path> dom=<dom>` (the passphrase is read by factotum over the needkey/confirm
  channel, see (d)), and fbcons/login glue.
- Kernel: none.

**(b) Hardware or token-held key (FIDO2/PIV style, or Keystore precedent).**
factotum gets a `mesh_id` whose `!priv` is a handle to a device that performs the X25519 DH (the
Noise `es`/`ss` operations) internally.
- Pros: the key truly never leaves. Stolen disks yield nothing.
- Cons: commodity FIDO2/PIV tokens do ECDH on P-256 and sign with Ed25519, but not X25519
  (OpenPGP cards with Curve25519 decipher are the exception). Using them would need a P-256
  cert profile or a cert that binds a token signing key to a delegated X25519 session key
  (`DELEGATED_AUTH_RECORD` is a precedent). r9 has no USB-HID/CCID stack. The r9term Keystore
  also wraps an X25519 key rather than doing the DH in hardware.
- Effort: L-XL (USB stack, driver, cert profile).
- Kernel: device drivers (port/src + arch).
- Recommendation: future work. Keep factotum's key interface able to support it: DH done behind
  a trait, `!priv` replaceable by `token=`.

**(c) Enrollment by QR invite / enrollsrv, issuing a per-device cert.**
`domctl invite` → device generates X25519 in factotum → claim → `EnrollBundle` → first
handshake PoP flips `PENDING_POP→ACTIVE` (`docs/enrollsrv-claim-responder-design.md` §§1, 6).
This is how a key and cert *come to exist on a device*. It is not by itself a login: the result
still has to be stored, so it ends in (a) or (b).
- Pros: already designed and mostly landed (domctl invite, enrollsrv crate). One cert per
  device means revoking a lost laptop does not revoke the person (revoke the serial, not the
  uid). It also removes the need to move keys between devices, which removes most of the case
  for a network secstore.
- Cons: needs the enroll path reachable once. The device-side claim tool for r9 nodes (not
  Android) is not built.
- Effort: M (r9-node claim client: `auth/enroll` that drives factotum keygen plus claim, then
  writes the vault).
- Kernel: none.

**(d) Boot as hostowner only; per-user certs loaded later (needkey/getkey).**
Boot with only the node cert (unattended: sealed node vault with a machine-bound secret, like
Harvey's `-S` nvram). User keys arrive later. When a user's process starts `proto=noise_ik`
without a key, factotum raises `needkey` (Harvey semantics), and a getkey agent (fbcons/rio
prompt or `auth/login`) prompts and answers with an unlock (a).
- Pros: Harvey-shaped, and it fixes the missing `-g`/needkey path. The machine is useful before
  login (serves cpu and discovery). It is the only model that handles a multi-user CPU console.
- Cons: needs the needkey/confirm protocol implemented in factotum fs (currently inert), and a
  per-user factotum instance (see below).
- Effort: M.
- Kernel: none for the flow. The node vault's machine-bound secret wants a TPM/nvram seam
  (arch, later). Until then it is a file readable only by hostowner, as `/adm/keys` is today.

### Recommended end state for login

**(a) + (c) + (d) together**, one per role:

1. **Boot (both roles):** factotum starts as hostowner with the node `mesh_id` from the node
   vault (`factotum -S`-style, unattended). Hostowner stays `glenda`-equivalent: the machine
   principal, whose name comes from the directory row for the node's uid.
2. **Terminal login (desktop):** fbcons stops reading `/adm/desktop.auth`. It prompts for name
   and passphrase and asks factotum `unlock vault=/usr/<name>/lib/mesh.vault`. factotum
   verifies the cert (`USER`, uid≠0, CRL, epoch), checks the directory name equals `<name>`,
   and loads the key. Then, Plan 9 terminal style, `#c/hostowner` is set to `<name>`
   (`factotum -u` path already exists, `main.rs:364`) **before** rio starts, so rio and
   everything else run as that user. The node key stays in the same factotum. Logout means
   reboot, or (later) rio exit plus `delkey` plus a hostowner reset back to the node principal.
3. **CPU/server console login (multi-user):** a new `auth/login <name>` (Harvey has
   `auth/login`; ours is a stub in H20.4). It forks a **per-user factotum** (`factotum -s
   factotum.<name>.<pid>` with `RFNAMEG|RFNOLEGACY`, `private`, `noswap`), unlocks the user's
   vault into it, and has the *hostowner* factotum mint the `hostowner@<name>` cap. That needs
   a `proto=mesh_login` (or a `noise_ik` loopback self-handshake) that fills `fss.ai`. The login
   process then runs `capuse`, `newns(<name>)`, mounts the per-user factotum at `/mnt/factotum`,
   and execs `rc -il`. The user's processes see only their own factotum, so devmnt/rx use their
   key and never the node key.
4. **Per-device enrollment** (c) is the only way a vault is created: `auth/enroll` on the
   device, or the `domctl invite --mode offline` air-gap path for a da01 operator.

How each piece is set:

| Item | Terminal | CPU console | Remote (§6) |
|---|---|---|---|
| `#c/hostowner` | user name, set once before rio | node principal | node principal |
| `#c/user` of the session | inherited from hostowner | `capuse` hostowner→name | `capuse` via server factotum authinfo |
| `newns` | termrc `/lib/namespace` as user | `newns(name)` in `auth/login` | `newns(name)` in rexexec/cpusrv |
| factotum seen by the session | the boot factotum (holds node + user keys) | per-user factotum | none locally. Keys stay on the client (Plan 9 cpu `/mnt/term/mnt/factotum`) |
| Cap tokens (`EXT_CAP_TOKEN`, `CapGrant`) | minted by *remote* servers from the user cert's uid/serial/groups at each mesh mount | same | same |
| `StatelessCap` | issued by servers for Immutable trees; unchanged by login | same | same |

The kernel enforces only what it already does: chuid by cap, `none` downgrade, hostowner-only
caphash. Per-request authorization stays at servers (exportfs RBAC, cpusrv), keyed by the
cert principal on the mesh channel, not by `#c/user`. See §9 for the optional kernel principal
binding.

## 6. Area 2: remote interactive login

| Option | Description | Verdict |
|---|---|---|
| R1 cpu over mesh (cpusrv) | Already does Noise_IKpsk2 + sealed session + `/mnt/term` reverse mount + CRL admit. Needs uname-to-cert binding (§4), `newns(name)` and chuid in the spawned child | **Primary interactive remote login.** This is the Plan 9 answer (cpu, not telnet) |
| R2 rx/rexexec over mesh | `AuthMethod` impl `MeshNoiseIk`: `fauth_proxy` `proto=noise_ik role=server`, then `authinfo`, then `auth_chuid`, with stdio carried over the shared **mesh-session library** (Noise via factotum + SealedStream) instead of cleartext TCP | **Yes**, for non-interactive exec. Depends on the mesh-session library and on noise_ik filling `fss.ai` |
| R3 telnetd/rlogind kept | Plaintext transports cannot carry mesh auth without wrapping them in the same SealedStream, and then they are just R2 with a pty | **Retire from mesh-only images.** Stage them only as `-a` `none`-only guest shells if the owner wants a debug convenience, bound to loopback. The H20.6 p9cr rework should not be merged as an auth path |
| R4 ssh server mapped to mesh | External clients (OpenSSH) authenticate with an Ed25519 user key the domain vouches for | Gateway-class. See §7 |

**Clients without a MeshCert (roads Tier 0, anonymous):** Tier 0 gets `ANON_UID`, Immutable
`StatelessCap` reads and stream-credit limits, and zero `StatefulHandle` allocations (roads spec
§5). An interactive shell is stateful by nature, so **Tier 0 never gets a shell or exec**.
cpusrv/rexexec refuse `AUTH_FLAG_HAS_CERT = 0` before any spawn, as factotum noise_ik already
refuses "peer presented no certificate". Tier 0 is for anonymous file browsing only, and step-up
(in-channel `Tauth` with a cert) is the path to Tier 1/2. Roads Tier 1 principals may get a
shell only if RBAC maps them to a local principal with `exec` on `svc://cpu`, and then
under the mapped local name from the directory (e.g. `litho-jv.roads:4011`).

Also fix: factotum's noise_ik server checks `CertFlags::NODE` only. For any login-granting
service the check must be `NODE|USER` with uid ∉ {0, ANON_UID}, as cpusrv already does. Make it
a `role=server need=user` attribute so beacon/node-to-node paths keep NODE-only.

## 7. Area 3: password-based legacy protocols (ftpd, imap4d, external ssh clients)

| Option | How | Security | Effort |
|---|---|---|---|
| L1 Fail closed (current H20.6 behaviour) | Real-user LOGIN/PASS refused; ftpd anonymous maps to `none` only with `-a`; imap4d refuses LOGIN | Nothing to attack. External mail/ftp clients cannot be used | XS, already done on the H20.6 branch |
| L2 Mesh app passwords (per-service bearer secret) | The logged-in user runs `auth/apppass new service=imap` through their factotum. A server-side record is written over an authenticated mesh session into `/n/dom/<dom>/apppass/<uid>/<id>`: `{id, service, cert_serial, created_epoch, expires_epoch, verifier=memory-hard-hash(secret)}`, with RBAC letting a uid write only its own dir. The 128-bit random secret is shown once. imap4d/ftpd check `user:secret` through their local factotum (`proto=apppass role=server`), which reads the record, checks the verifier, checks the bound `cert_serial` and uid against the live CRL and the directory, then sets `fss.ai` for `auth_chuid` | A bearer secret, so phishable and replayable if sent in clear. **It must only be accepted inside TLS** (imap4d STARTTLS/IMAPS, ftpd AUTH TLS). Bounded by service scope, expiry and per-id revocation. Revoking the user's cert serial kills all of that device's app passwords, and a uid revocation kills all of the user's. No authority beyond the domain: the record is domain data under RBAC, and the authority of record is still the cert | M (record format, factotum proto, imap4d/ftpd TLS requirement) |
| L2' Stateless derived app password | secret = KeyedBLAKE3(domain app key, uid‖serial‖service‖n), verifiable by any server holding the domain app key | Every server holding the key can mint any user's password. This is the "cluster secret" risk in threat-model §3, made worse | S, **rejected** |
| L3 Mesh-aware gateway / local proxy | The external client talks plaintext IMAP/FTP to `localhost` on the user's own device, where a small proxy (r9term-style, linking `crypto/` or using local factotum) speaks mesh 9P to the real service, e.g. upas fs or ftpfs over `/n/dom`. Alternatively a domain edge gateway terminates TLS and accepts L2 app passwords, so only the gateway speaks the legacy protocol | Strongest. No password crosses the network, and full cert auth plus CRL applies. Needs software on the client device | M-L per protocol |
| L4 SSH with domain-vouched Ed25519 keys | ssh2 server (after fixing the constant server ephemeral) accepts `publickey` for key K iff a domain-signed record binds K to (uid, serial). Either domctl issues OpenSSH user certificates (the CA's Ed25519 key can sign the OpenSSH cert format) or a signed `/n/dom/<dom>/sshkeys` row is used. The CRL applies through the serial | Proof of possession, not a bearer secret. Works with stock OpenSSH clients. It is a second authentication protocol, but under the same authority | M-L |

Recommendation: **L1 now** (keep the H20.6 fail-closed behaviour but drop the p9cr/cram
plumbing as the "future" path). Then **L3** as the strategic answer for r9-to-r9 and r9term, and
**L2 only behind TLS** if the owner wants stock IMAP/FTP clients. **L4** waits for an explicit need
for stock ssh clients. L2' is rejected.

## 8. Area 4: secstore

What secstore did in Plan 9: it held factotum's key file encrypted under a PAK-authenticated
password, so a user could start factotum on any terminal.

- In the mesh model the **keys are per device** (§5c), so the "fetch my keys on a new terminal"
  job disappears. A new device enrolls and gets its own cert.
- A **network** secstore for the mesh key itself is circular: you need the key to authenticate
  over mesh in order to fetch the key. Using a passphrase-only protocol to break the circle
  would reintroduce PAK, which MESH-ONLY forbids.

Recommendation:
1. **Local keystore = the vault from §5a.** This is "secstore, local". Reuse
   `auxtools/src/secstore.rs` vault code with a v2 header (KDF id and params, memory-hard KDF).
   factotum is the only reader.
2. **secstored becomes mesh-only and optional:** for *other* secrets a user wants on every device
   (third-party passwords in factotum's ring, imap/ssh keys for external sites). It is fetched
   after login over a mesh session, and the authenticated cert uid must equal the vault owner.
   The H20.6 `serve_stream` "authenticated user only" check is already shaped for this. Low
   priority. Keep it refusing (as on H20.6) until then, and never via PAK.

## 9. Area 5: revocation and expiry for live sessions

What is there: handshake-time CRL + epoch check (factotum `load_crl` + `MeshCert::verify`), a
per-frame `admit(crl)` in cpusrv's gen1 bridge and `verify_active_cap_entry` in exportfs, and
the roads spec's `failClosed` / `maxCrlStalenessSec`.

What is missing: anything that **refreshes** the CRL view, anything that **acts on a local login
session** (not just a mesh channel), and a definition of the **current epoch**. Today factotum
compares against the static `epoch=` attribute on the `mesh_ca` key, so certs never expire
unless an admin edits that key.

Design:
1. **CRL refresh service** (`meshcrl`, or inside factotum): watches
   `/n/dom/<dom>/revoked.roar` (QTLEASED invalidation when MOUNT-AEAD lands, polling `crl_seq`
   before that), verifies the signed header, refuses rollback (`crl_seq` monotonic), and
   publishes the view to factotum (`mesh_crl path=`) and to servers (`set_reclaim_crl`).
2. **Current epoch source:** pick one (owner question):
   - (i) wall clock: `epoch = (unix - epoch0) / epoch_len`, with `epoch0`/`epoch_len` in the
     signed `mesh_ca`/directory record;
   - (ii) authority-published: the signed CRL header (or the directory trailer) carries
     `current_epoch`, and nodes never move it backwards.

   (ii) is safer against a node whose clock has been changed, and it makes expiry and CRL
   freshness one mechanism. (i) works offline.
3. **Cadence:**
   - Mesh channels: per frame against the in-memory view (existing). The view changes on refresh.
   - Local login sessions: the login supervisor (fbcons for a terminal, `auth/login` for a
     console, cpusrv/rexexec for remote) re-checks its principal on every CRL/epoch change and
     at least every `maxCrlStalenessSec`.
   - On revocation or expiry, the supervisor: (1) `delkey` the user's keys from the per-user
     factotum, so no new mesh mounts can be made; (2) writes `kill` to the session's
     `#p/<pid>/notepg`; (3) hangs up the session's mesh channels (servers do this themselves on
     the next frame).
   - On a terminal (where hostowner = user) a revoked user gets the screen locked back to the
     fbcons prompt.
4. **Offline/stale CRL:** following roads §7.1, if the cached CRL is older than
   `maxCrlStalenessSec`, local terminal login may still be allowed (owner question) but mesh
   dials fail closed, and remote login and app passwords are refused.

## 10. Kernel needs (port/src, owner approval required)

**K-L2 prerequisite (2026-12-17):** complete [ID-SCALE](IDENTITY-SCALING.md) before freezing the principal ABI or snapshot v3. All interfaces use the shared `ds/` set of 64-bit GIDs. Certificates commit to the bundled set by digest. Revoke a certificate by domain, stable issuer ID and issuer-local serial; signing-key rotation preserves the issuer's namespace. The prototype's single mask, domain-only serial lookup and 32-bit identifiers are superseded.

None of these is required for the minimum path (§11 steps 1-5). The existing `#¤`, `#c/user` and
`#c/hostowner` suffice.

- **K-L1 `/proc/n/status` user** (H20.5 bug): report the real `up->user`, not always glenda.
  Needed for login to be observable. Small.
- **K-L2 per-process principal and login session (owner decision 2026-12-17):** isolated
  factotum binds `(domain_hash, principal_uid, issuer_id, cert_serial, effective_groups, sid)` at login.
  A fresh 128-bit SID distinguishes concurrent logins with the same certificate. The binding
  survives rfork, exec and migration and is readable as `#c/principal`. Ordinary `capuse`
  cannot replace it. Neither unbound processes nor processes dropped to `none` may migrate.
  See `proposal/kl2-principal`, `KL2-PRINCIPAL-PROPOSAL.md` §§6–7 for the review design.
  - A supervisor keeps rio and jobs alive independently of a display. `session list` shows
    the user's attached and detached logins. `session detach` leaves the desktop running.
    `session attach -f SID` temporarily fills the original display; `-w` opens nested rio.
    Detach, link loss or window close returns to the original context or a locked prompt.
    Reattachment changes the display, never the process identity or execution node.
  - Logout selects one SID and its local and migrated descendants. Domain-qualified
    administrative revocation by uid or certificate reaches all matching logins, including
    detached ones. Keep the fbcons sweep until distributed supervision is live.
  - Identified snapshot v3 carries the SID, never display ownership. The target rechecks the
    full certificate chain and current CRL and requires a one-use destination factotum grant.
  - devmnt can tag pooled-connection requests with the right `EXT_CAP_TOKEN` per process
    (threat-model §4 "processes sharing one pooled connection").

  It interacts with the devmnt mount-aead entry in MOUNT-AEAD-PROPOSAL.md: if devmnt drives
  the handshake through the *calling process's* `/mnt/factotum/rpc` (bring-up guide §10), the
  per-user factotum already gives per-user key selection without K-L2.
- **K-L3 hardware key support (b):** USB HID/CCID drivers. Far future.

## 11. Ordered implementation plan

Dependencies are marked **[MS]** = shared mesh-session library (Noise via factotum +
SealedStream, being built now) and **[MA]** = devmnt mount-aead entry
(MOUNT-AEAD-PROPOSAL.md).

1. **Disposition of H20.6** (no deps): keep the fail-closed refusals, the cmdlib libauth server
   half and the `LiveIdentity` refactor. Do not wire p9cr/cram/PAK as future paths (rewrite
   those commit messages and `-p/-c` flags to "refused: mesh-only"). Stop staging telnetd and
   rlogind as login services.
2. **Principal directory (N1)** (no deps): host-only crate for the signed `/adm/users`-format
   directory, `domctl users add/rm/sign`, and inspect. Host tests.
3. **factotum noise_ik produces AuthInfo** (needs 2): server role resolves uid→name, requires
   `USER` when `need=user`, sets `fss.ai{cuid=name, suid=owner, secret=session}` so `authinfo`
   mints the cap. Also fixes cpusrv's client-asserted uname (bind to the cert's name). Host tests
   with the ScriptRpc mock.
4. **Vault v2 + factotum unlock + needkey** (no deps; needs a KDF decision): memory-hard KDF,
   ctl `unlock`, needkey/confirm protocol, `-g` getkey agent. Host tests.
5. **Terminal login** (needs 2-4): fbcons unlock flow sets hostowner before rio. Retire
   `/adm/desktop.auth`. Node vault loaded unattended in termrc/cpurc.
6. **`auth/enroll` for r9 nodes** (needs 4; [MS] for the PoP first handshake): keygen in
   factotum, claim, then vault.
7. **rexexec/rx `MeshNoiseIk`** ([MS], needs 3): replace `MeshPending`. Stdio over SealedStream.
8. **CPU console `auth/login`** (needs 3, 4): per-user factotum, chuid, newns.
9. **CRL refresh + epoch source + session supervisors** (needs 3; [MS] for live channel hang-up;
   [MA] for QTLEASED invalidation of `revoked.roar`, polling until then).
10. **User namespaces mount over mesh with the user's key** ([MA]): `/lib/namespace` mesh mounts
    use the per-user factotum.
11. **Legacy access** (owner choice): L3 gateway, and/or L2 app passwords behind TLS, and/or L4
    ssh (after fixing the ssh2 constant server ephemeral).
12. **Kernel K-L1** landed in H20.5. Complete **ID-SCALE** first, then finalize **K-L2** session lifetime and migration (§10) and present the revised kernel diff.
13. **Hardware tokens (b)** later.

Steps 2-4 are pure host-testable userspace and can start immediately in parallel with [MS]/[MA].

## 12. Open questions for the owner

1. **Name mapping:** approve a domain-signed `/adm/users`-format directory (N1) as the
   uid→name authority? Fallback name for an unlisted principal: decimal uid, or refuse login?
2. **KDF:** add a memory-hard KDF (Argon2id via RustCrypto `argon2`, as ssh2 already pulls
   RustCrypto crates) to `crypto/`, or implement balloon hashing over BLAKE3 in-tree?
3. **Terminal model:** for the desktop, hostowner = logged-in user (Plan 9 terminal), or always
   the node principal with the user chuid'ed (uniform with the CPU console, but rio and devices
   then are not owned by the user)?
4. **Epoch source:** wall clock (`epoch0`/`epoch_len`) or authority-published `current_epoch`
   in the signed CRL/directory? And what is one epoch (a day?).
5. **Offline login:** with a stale CRL, allow local terminal login (with mesh dials refused), or
   fail closed entirely?
6. **telnetd/rlogind:** delete from images, or keep as `-a` none-only loopback debug shells?
7. **Legacy clients:** is stock IMAP/FTP/ssh client support wanted at all? If yes, which: app
   passwords behind TLS (L2), local/edge gateway (L3), or ssh with domain-vouched keys (L4)?
8. **Roads principals:** may a roads Tier 1 principal ever get an interactive shell, if RBAC
   grants `exec` on `svc://cpu`? Under which local name?
9. **H20.6 branch:** merge it with the p9cr/cram/PAK paths reworded to mesh-only refusals (plan
   step 1), or rebuild those services fresh on the mesh-session library?
10. **Kernel K-L2 (settled 2026-12-17):** per-process principal and per-login session identity
    are required for logout and migration. See §10 and the review proposal on `proposal/kl2-principal`.
