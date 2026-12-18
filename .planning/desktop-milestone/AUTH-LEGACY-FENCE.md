# AUTH-LEGACY-FENCE — retiring r9's second trust root

Owner decision, 2026-12-16, "MESH-ONLY": the mesh domain authority is r9's only
identity authority.  That means domctl's Ed25519 `MeshCert`s and Roaring CRL,
factotum's `noise_ik` (Noise_IKpsk2) as the `9P2000.aead` Tauth, and roads
federation.  The Harvey ticket line is a second, independent trust root: p9sk1
tickets from `authsrv` on tcp 567, keyed by `/adm/keys` and `/adm/nvram` from
the host generator `R9_AUTHDOMAIN_GEN`.  This document lists every consumer of
that line, gives each one a disposition and sets out the plan.  It also records
what the branch already changed.

Dispositions:

- **RETIRE**: remove it.
- **FENCE**: keep it only behind an explicit legacy opt-in (factotum `-L`, a
  manifest's `legacy_auth = true`, or a legacy gate), never on by default, and
  out of reach of any `RFNOLEGACY` process.
- **KEEP**: it is mesh-native or independent of the ticket line.

Branch: `worktree-agent-a831165962fa27d9e`, from `feat/declarative-desktop`
(`c8340eb2`, plus `bf33fb52`).

## 1. What the ticket line is, and why it is a second root

| Piece | Where | What it grants |
|---|---|---|
| p9sk1 client | `factotum/src/proto/p9sk1.rs:276-392` (`CNeedTreq`) | Fetches a ticket pair from authsrv (`get_tickets`, `p9sk1.rs:394-426`), then establishes `AuthInfo{cuid,suid,secret}`. |
| p9sk1 self-mint | `p9sk1.rs:408-424` (`mkserverticket`) | When `authid == hostid` the **client** mints both tickets itself, with its own DES key and no authsrv.  It is client-side, not server-side as earlier notes said: any holder of the server's p9sk1 key can mint a ticket for any `uid`. |
| p9sk1 server | `p9sk1.rs:90-131`, `S*` phases | Decrypts the ticket with the server key and accepts `cuid` as the caller. |
| p9any | `factotum/src/proto/p9any.rs`, `NEGOTIABLE_PROTOS = [P9Sk1]` (`proto/mod.rs:28`) | Negotiates only p9sk1. |
| caphash | `rpc.rs:457-458` (shared) | Every established protocol, p9sk1 included, mints a `#¤/caphash` capability for `suid`.  `#¤/capuse` then changes `/dev/user`.  So a p9sk1 ticket becomes an r9 uid in the same namespace mesh identities use. |
| authsrv dial | `factotum/src/main.rs:82-196` | `/net/cs` `!authdom=<d> auth=*`, then `!dom=<d> auth=*` (Harvey `authdial`'s IP-domain fallback), then `p9auth.<d>`, then `-a`, then `/lib/ndb/local`; tcp `ticket`/567 (`ndb.rs:11`). |
| `-S` nvram | `main.rs:236-255` | Loads the p9sk1 machine key from `/adm/nvram` (or `$nvram`) and writes `#c/hostowner` from the nvram `authid`. |
| Key material | `xtask/src/image.rs` `generate_authdomain`; `nix/authdomain-gen{.nix,/}` (vendored Harvey `authsrv.h`/`passtokey.c`); `flake.nix:544-547,685-688,766-768` exports `R9_AUTHDOMAIN_GEN` | Per-bake `/adm/keys`, `/adm/nvram`, `/lib/ndb/auth`, `/boot/authid-creds.txt`, `/boot/authfeed.txt`, `/adm/domain.manifest`. |

The ticket line mints r9 uids (through caphash) from DES keys that domctl never
issued, cannot revoke and cannot see.  That makes it a second root.

### The `dom=` collision

Both lines name their domain with `dom=`: `key proto=p9sk1 dom=…` and
`key proto=mesh_ca|mesh_id|mesh_peer|mesh_crl dom=…`, with
`start proto=noise_ik … dom=mesh`.  Before this branch nothing kept them apart:

1. The ring could hold a p9sk1 key and mesh keys for the same `dom`.  A
   p9sk1-authenticated `cuid` and a mesh-authenticated uid would then be the
   same principal in the same domain, with no CRL on the p9sk1 side.
2. In p9sk1 the **server** names the domain: `Ticketreq.authdom` is read off
   the wire in `CNeedTreq`.  A hostile server could name the mesh domain.
   factotum would then look for a p9sk1 key `dom=<mesh>`, ask for one through
   `needkey`, and resolve `<mesh>` to a ticket server over `/net/cs`.  The
   `!dom=` fallback matches ndb's DNS `dom=` attribute.
3. The mesh tools treat `/adm/keys/` as a **directory**
   (`domctl rbac_cmd.rs:137` `/adm/keys/da.sign`, and the domctl, roads and
   enroll docs `/adm/keys/*.priv|.pub`).  The legacy line stages `/adm/keys`
   as keyfs's **file**.  The two cannot coexist in one image.

## 2. Inventory and dispositions

### 2.1 factotum (`sys/src/libstd_r9/examples/factotum`)

| Item | Depends on it | Disposition | State on this branch |
|---|---|---|---|
| `proto=p9sk1` client/server, `proto=p9any` | rexexec/rx (H20.6), auth-sweep leg 7, drawterm, cpu `-R`, factotumtest checks 5-9 and 12 | **FENCE** (`-L`), then **RETIRE** | Fenced: `start` refuses both without `-L`. |
| authsrv dial (`get_as_tickets`, cs/ndb resolution, `-a`) | p9sk1 client only | **FENCE**, then **RETIRE** | Reachable only through p9sk1 under `-L`; never for a mesh dom. |
| self-minted ticket (`mkserverticket`) | factotumtest check 9, cpu host-to-self | **FENCE**, then **RETIRE** | Same. |
| `-S` nvram key and `#c/hostowner` from it | Harvey cpu/auth servers (no r9 fixture passes `-S`) | **FENCE**, then **RETIRE** | Ignored with a warning unless `-L`. |
| `/mnt/factotum/proto` listing | factotumtest check 1 | **KEEP** (lists only what may run) | `pass` by default; `p9any p9sk1 pass` under `-L`. |
| p9sk1 key **storage** (`key proto=p9sk1 …`) | cpurc `FACTOTUM-OK` (ctl read-back), auth-sweep leg 6 | **FENCE** (stored, inert) | Still accepted, so cpurc's leg holds; unusable without `-L`; refused for a mesh dom. |
| `pass` | services-sweep, desktop | **KEEP** | Unchanged. |
| `noise_ik`, `mesh_*`, `mesh_beacon_*`, caphash/capuse | cpusrv, mesh gates | **KEEP** (the authority) | Unchanged.  Mesh keys are refused for a ticket dom. |
| `des.rs`, `wire.rs` ticket codecs | p9sk1, donor vectors | **RETIRE** with p9sk1 | Unchanged. |
| `ndb.rs` (`TICKET_PORT`, auth lookups) | authsrv dial | **RETIRE** with p9sk1 | Unchanged. |

### 2.2 Other userland

| Item | Depends on it | Disposition | Notes |
|---|---|---|---|
| `factotumtest` (std-r9 x64/a64 gates) | `boot-r9-std-x64`, `boot-r9-std-a64` | **FENCE** (legacy checks run under `-L`) | Its `factotest` instance now runs `-L`.  Check 1 expects the fenced listing.  The gate stays 12/12 with stage names unchanged.  Needs re-scope (section 5). |
| `gateprobes authprobe` (own p9sk1 speaks-for client, own DES/ticket codecs) | auth-sweep leg, `smoke-r9-auth.expect` | **RETIRE** | Talks to authsrv directly, not through factotum.  Legacy-gate only. |
| `gateprobes sslprobe`, kernel `devssl`/`rc4`/`hmacsha1` | arm64 cpurc `SSL-OK`, `boot-r9-cpu` | **KEEP** for now | Not a trust root.  It is the Plan 9 cpu/drawterm transport.  Retire once the last drawterm-era consumer goes (section 4). |
| auxtools `authsrv`/`keyfs`/`as`/`debug`/`changeuser` staged names | auth.toml/cpu.toml (`/amd64/bin/authsrv`, `hauthsrv`, `hkeyfs`, `has`, `hdebug`, `hchangeuser`) | **RETIRE** | auxtools has **no** such handlers on this branch, so they exit "unknown tool".  H20.4's `c9918332` (on `feat/h20-*`, not in this base) already stops staging them.  Do not re-port (memory: mesh-only). |
| auxtools `secstore`/`secstored` (PAK) | `/boot/secstore-obj.txt`, H20.6 | **FENCE** | A separate password-based identity.  It mints no r9 uid, but it is a third credential store.  Re-base on mesh identity or retire. |
| cmdlib `auth` module (H20.6, branch `worktree-agent-a784362b5b692a256`): `fauth_proxy`, `auth_getinfo`, `auth_chuid`, `AuthRpc`, `Identity` | rexexec/rx, telnetd/rlogind, ftpd, imap4d | **KEEP** (generic; works with any factotum protocol) | Its mock `p9any_server` is test-only. |
| H20.6 rexexec/rx: `proto=p9any role=server|client` | listen 17007 | **RETIRE** the p9any use; re-base on `noise_ik` (as cpusrv does) | With this branch's default factotum they fail closed: `error proto p9any is the legacy ticket line; start factotum with -L`. |
| H20.6 telnetd/rlogind `proto=p9cr`, imap4d `proto=cram`, ftpd | — | **RETIRE** those protocols (memory: no p9cr/cram) | factotum implements neither, so they already fail closed.  Do not add them. |
| `mount -k proto=p9any`, clitest's `mount -n -k proto=p9any` | — | **KEEP** (inert) | r9 has no `fauth(2)`.  `-k` is parsed and dropped. |
| cpusrv (`noise_ik`, `dom=r9`, RFNOLEGACY session) | desktop termrc, mesh gates | **KEEP** | Fixed a stale diagnostic constant (`RFNOLEGACY` 1<<15 -> 1<<18). |
| domctl `/adm/keys/da.sign` default | rbac | **KEEP** | Mesh-native.  It is the reason `/adm/keys/` must stay a directory. |
| fbcons `/adm/desktop.auth` (`glenda:glenda`) | desktop gate | **KEEP** for now (local console gate, mints no uid) | Not a trust root.  It is a plaintext shared credential, so bind it to the mesh identity later. |
| auxtools `IMAGE_ALIASES` `tcp9902 -> authsrv` | none (no handler) | **RETIRE** | Dangling. |

### 2.3 Image builder, manifests, nix

| Item | Depends on it | Disposition | State on this branch |
|---|---|---|---|
| `generator = "authdomain"` (`image.rs` `generate_authdomain`, `verify_authdomain_pairing`) | auth.toml, cpu.toml | **FENCE**, then **RETIRE** | Requires `legacy_auth = true` (`IMAGE-LEGACY-AUTH`). |
| `/adm/keys` file, `/adm/nvram` members | same | **FENCE** | Same rule, whatever the source.  `/adm/keys/<x>` stays allowed. |
| `xtask/manifests/amd64/auth.toml`, `cpu.toml` | `boot-r9-auth-x64`, `boot-r9-smoke-x64` cpu leg, `cpu-bringup`, `drawterm-gate-x64` | **FENCE** (`legacy_auth = true`) | Opted in; a test pins that only these two do. |
| `/lib/ndb/local` `append = "tcp=ticket port=567"`, `/lib/ndb/auth`, `authdom=` ipnet row | auth/cpu images | **FENCE** with the images | Unchanged (they live inside the legacy manifests). |
| `nix/authdomain-gen.nix`, `nix/authdomain-gen/` (Harvey C donors) | `R9_AUTHDOMAIN_GEN` | **FENCE**, then **RETIRE** | Unchanged.  Remove when auth.toml/cpu.toml go. |
| `flake.nix` devshell export of `R9_AUTHDOMAIN_GEN`, package `r9-authdomain-gen` | image builds | **FENCE**, then **RETIRE** | Unchanged (harmless: only consulted by a `legacy_auth` image). |

### 2.4 Gate fixtures, drivers and CI (listed, not edited; another agent owns gates)

| Gate / fixture | Ticket-line use | Disposition | Effect of this branch |
|---|---|---|---|
| `xtask/fixtures/root/build/x86_64/root-tree/rc/bin/cpurc` (x64 cpu image) | pairing check over nvram/keys, keyfs, `listen1 tcp!*!567 authsrv`, `hfactotum -s factotum` + p9sk1 server key, `aux/listen` tcp17010 for `cpu -R` | **FENCE** as a legacy fixture, then **RETIRE** | `FACTOTUM-OK` still passes (keys load).  A real p9sk1 handshake now needs `hfactotum -L`.  Already **pre-existing failing** at `KEYFS-OK` (TRACKER H11/H12: hmntgen wedge, and auxtools has no keyfs). |
| `auth-sweep.rc` / `gates/x86_64/smoke-r9-auth.expect` / `nix/gates/smoke-r9-auth-x64.sh` / CI `boot-r9-auth-x64` | the whole sweep: pairing, keyfs, authsrv, factotum p9sk1 key, `auth/debug` as norbert, `authprobe` | **RETIRE** (legacy gate) | Leg 7 (`AUTH-OK p9sk1-norbert`) needs `-L`.  Already **pre-existing failing** (H11: `keysread`; no `hdebug`/`hkeyfs` handlers). |
| `gates/x86_64/drawterm-gate.expect`, `nix/gates/drawterm-gate-x64.sh`, `drawterm-x64.sh` | drawterm p9any -> p9sk1 -> rc4 to the cpu image | **RETIRE** (memory: drawterm given up) | Needs `-L` in cpurc **and** a working keyfs/authsrv.  Already broken on this base. |
| `gates/x86_64/cpu-bringup.expect`, `smoke-r9.expect` cpu leg (`cpu-authsrv-listen`, `cpu-keyfs-ok`) | cpurc ladder | **Re-scope**: drop the ticket legs, keep ether/listen | No new breakage (key write still passes).  Pre-existing failing at keyfs. |
| `services-sweep.rc` / `services-r9.expect` | `SVC-* authsrv` (tcp9902 = authsrv), `SVC-* keyfs`, factotum `pass` key | **Re-scope**: drop the authsrv/keyfs verdicts | The factotum leg is unaffected (`pass`).  The authsrv/keyfs legs already fail (no handlers). |
| `gates/x86_64/std-r9.expect`, `gates/aarch64/std-r9.expect` (factotumtest 12) | checks 5-9 and 12 exercise p9sk1 | **Re-scope**: replace the p9sk1 checks with noise_ik and caphash checks; keep a separate legacy leg only if wanted | Stays green: factotumtest runs its own `-L` instance.  No expect edit needed. |
| `gates/x86_64/legacy-9p.expect` | RFNOLEGACY probe only (cleartext 9P dialects, not tickets) | **KEEP** | Unaffected. |
| desktop `xtask/fixtures/desktop/termrc` (`factotum -s factotum -m /mnt`, cpusrv `dom=r9`) | none | **KEEP** | The default factotum is fenced.  cpusrv's noise_ik is unaffected. |
| `.github/workflows/gates.yml` `boot-r9-auth-x64` | the auth gate | **RETIRE** with the gate | Unchanged. |

### 2.5 Kernel (`port/src`, `x86_64`, `aarch64`)

| Item | Ticket-line use | Disposition |
|---|---|---|
| `legacy_9p.rs` gateway, `exportfs.rs` `DialectDecision::DelegateLegacyGateway`, `Chan::untrusted_wire`, `namec.rs` RFNOLEGACY refusals | **None.**  This is the cleartext *dialect* bridge (`9P2000`/`.u`/`.e`/`.L`).  `dispatch_base` answers `Tauth` as `unsupported`, so no p9sk1 identity can ride it, and it mints no uid. | **KEEP** (already fenced per process by `RFNOLEGACY` bit 18; factotum and cpusrv sessions take it).  Whether delegation should be default-off is a separate dialect-policy question, not part of this fence. |
| `devcap` (`#¤/caphash`, `capuse`) | Shared by every factotum protocol | **KEEP**.  It is the mesh's uid-change path too.  The fence sits in factotum, which decides what reaches caphash. |
| `devssl`, `rc4`, `hmacsha1` | cpu/drawterm transport after p9sk1 | **KEEP** for now; **RETIRE** after drawterm and `cpu -R` go (needs owner approval then). |

No kernel change is needed to fence the ticket root, so there is **no
`AUTH-LEGACY-FENCE-kernel.diff`**.  The kernel has no ticket code, and its
legacy gateway carries no Tauth.

## 3. The `dom=` separation (implemented)

Options considered:

- **(a) A distinct attribute for mesh keys** (e.g. `meshdom=`).  Rejected for
  now.  It touches domctl's emitted lines, cpusrv, the beacon RPCs, five design
  docs, and every `start proto=noise_ik … dom=` writer, and it buys nothing
  that (b) does not.
- **(b) One authority per domain, enforced in factotum.**  Chosen.
  - `KeyRing::is_mesh_dom(dom)` is true if any `mesh_ca|mesh_id|mesh_peer|mesh_crl`
    key carries that `dom`.  `KeyRing::is_ticket_dom(dom)` is true if any
    `p9sk1` key does (`keyring.rs`).
  - `ProtoKind::add_key` refuses a p9sk1 key whose `dom` is a mesh dom
    (`dom "<d>" is a mesh domain; the p9sk1 ticket line cannot serve it`).  It
    refuses a mesh key whose `dom` already has p9sk1 keys, until those keys are
    `delkey`'d.  The mesh authority wins: the legacy key must go.
  - p9sk1 also refuses at run time.  The `CNeedTreq` check runs on the
    **server-supplied** `authdom`, before any key lookup, `needkey` prompt,
    authsrv dial or self-minted ticket.  The server `init` check runs on the
    chosen key's `dom`.  Both are defence in depth behind the ring rule, and a
    test plants a colliding key past ctl to prove the runtime refusal.
  - Because p9sk1 is the only path to the authsrv dial, a mesh dom can no longer
    resolve to a ticket server through `/net/cs` or ndb.

Tests (`cargo test` in `factotum`, 31 pass):
`noise_ik_tests::a_mesh_domain_is_never_a_ticket_domain`,
`noise_ik_tests::a_ticket_domain_refuses_mesh_keys_until_its_p9sk1_keys_go`,
`fs::tests::default_factotum_fences_the_ticket_line_and_never_dials_authsrv`
(no `-L`: all four `start`s refused, zero dials, no caphash),
`fs::tests::legacy_flag_lists_and_runs_the_ticket_line`.

Follow-up for the owner: move keyfs's `/adm/keys` file name out of the mesh
key directory's way, or simply retire it with the auth/cpu images.  The
builder already refuses the file outside a `legacy_auth` image.

## 4. Target state

- factotum speaks `noise_ik`, `mesh_*`, `mesh_beacon_*` and `pass`.  It has no
  p9sk1, p9any, authsrv dial, nvram, `-S` key, `-a` or ndb ticket lookup.  `-L`
  is removed with the code it guards.
- No image carries `/adm/keys` (the file), `/adm/nvram`, `/lib/ndb/auth`, a
  `tcp=ticket` row or authid credentials.  The `authdomain` generator,
  `nix/authdomain-gen*` and `R9_AUTHDOMAIN_GEN` are gone.
- Remote execution and login go through cpusrv/`noise_ik` and caphash, with
  identity from domctl certificates.  rexexec/rx, telnetd/rlogind and imap4d
  either move onto that or are dropped.
- Gates prove mesh identity: the noise_ik handshake, CRL revocation and the
  caphash/capuse uid change.  No gate depends on a ticket server.
- `devssl`/`rc4` retire when the last drawterm-era consumer does (kernel; owner
  approval).

## 5. Ordered plan

1. **Done here: fence by default.**  factotum `-L`, the `dom=` separation,
   `legacy_auth` in the image builder, and factotumtest using `-L` for its
   legacy checks.
2. **Gate re-scope (the parallel agent; listed, not edited here).**
   - std-r9 x64/a64: replace factotumtest checks 5-9 and 12 with noise_ik and
     caphash checks.  Rename the stages; the current names say p9sk1.
   - smoke-r9 cpu leg, cpu-bringup, services-r9: drop the pairing, keyfs,
     authsrv and p9sk1-key legs.
   - Mark smoke-r9-auth and drawterm-gate retired, and remove CI
     `boot-r9-auth-x64`.  If any is kept as an explicit legacy gate, its
     fixture must pass `hfactotum -L` and it stays out of the default and CI sets.
3. **Land H20.4 (`c9918332`)**, so auxtools stops staging the absent
   authsrv/keyfs/etc. names.  Drop the `tcp9902` alias.
4. **Re-base H20.6 before it merges.**  rexexec/rx use `noise_ik`, not
   `p9any`.  Remove the p9cr/cram call sites rather than adding the protocols.
5. **Retire the legacy images.**  Delete `auth.toml`, `cpu.toml`'s ticket
   members (or the image), `auth-sweep.rc`, the cpurc ticket legs,
   `gateprobes authprobe`, `nix/authdomain-gen*`, the flake export/package, the
   `authdomain` generator and its tests, and `legacy_auth`.
6. **Retire the code.**  factotum p9sk1/p9any/`des.rs` ticket parts/`ndb.rs`/the
   authsrv dial/`-S`/`-a`/`-L`, and the donor p9sk1 vectors.
7. **Kernel (owner approval).**  Retire `devssl`/`rc4`/`hmacsha1` once nothing
   uses them.  Separately decide whether the legacy 9P dialect gateway should
   be default-off.
8. **Docs.**  `docs/threat-model.md` section 7 ("Trust placed in factotum ...
   the authentication server ... DP9IK ticket exchange") should say the
   ticket line is retired.  `docs/factotum-mesh-bringup.md` still shows
   `RFNOLEGACY = 1 << 15` (it is bit 18).  `factotum`'s usage is now
   `[-DLSdknpu]`.

## 6. The `-L` flag

Harvey's and 9front's factotum have no legacy switch, so `-L` is r9's own flag.
It sits in the free capital-letter space next to Harvey's `-D`/`-S`.  Without
`-L`:

- `start proto=p9sk1|p9any …` answers
  `error proto <p> is the legacy ticket line; start factotum with -L`;
- no ticket server is dialled and no ticket is self-minted;
- `/mnt/factotum/proto` lists `pass` only;
- `-S` prints `factotum warning: -S nvram key is the legacy ticket line; ignored without -L`
  and neither reads `/adm/nvram` nor sets `#c/hostowner`;
- `key proto=p9sk1 …` is still stored, inert, so cpurc's ctl read-back holds.

factotum's daemon child already takes `RFNOLEGACY`, so `-L` never lets factotum
touch a cleartext 9P link.

## 7. Commits on this branch

| Commit | What |
|---|---|
| `7699441c` | feat(factotum): fence the p9sk1/p9any ticket line behind -L (MESH-ONLY) |
| `b9a9b3e2` | feat(factotum): a domain belongs to one authority (mesh dom= vs p9sk1 dom=) |
| `eb15d01d` | feat(xtask): images stage the p9sk1 ticket line only under legacy_auth |
| `e47ff51f` | fix(cpusrv): name RFNOLEGACY as bit 18 in the session flag constants |

Verification: factotum `cargo test` 31/0 and clippy (no new warnings);
cpusrv `cargo test` green; `cargo test -p xtask` green, with
`legacy_auth_fences_the_ticket_line_members` and
`only_the_legacy_images_opt_into_the_ticket_line`; `cargo xtask check` rc=0;
`cargo xtask test-user` rc=0 (31 crates; factotum 31, cpusrv 19); `cargo xtask std` for factotum and
factotumtest on x86-64 and aarch64.  No QEMU gate was run (the slot is owned
elsewhere).
