# CPU service and remote execution

> **Status:** Current implementation; host suites pass for canonical CPU/import, kernel `#m` export/mount, `rx`/`rexec`, and the follow-up durable quota/operation-ID/ticketed-migration/multipath host layers. The canonical host loopback gate [`gates/mesh/canonical-export-rexec-clients.sh`](../../gates/mesh/canonical-export-rexec-clients.sh) passed (`ALL STAGES PASS`); the two-guest QEMU gate `nix run .#boot-r9-canonical-export-rexec-x64` is created and unrun for this update; minimega and physical venues are unrun. Recorded aarch64/x86_64 venue gates and skipped venues for the follow-up work are in `06-24-EVIDENCE.md`; no live certified migration, minimega, or physical execution is claimed here.
> **Verified against:** 2026-12-28 canonical mesh/RBAC full-parity source plus the 2026-12-31 / 2027-01-01 follow-up implementation and evidence records.
> **Scope:** `cpusrv`, the `r9cpu` reverse-mount protocol, `cpu`, `import`, `r9term` desktop/Android profiles, `exportfs`, the kernel `#m`/`#M` certified export and mount paths, and `rx`/`rexexec`. Credential provisioning is covered in [Discovery and enrollment](discovery-and-enrollment.md).

`cpusrv` is the canonical mesh CPU and import service. `cpu` and `import` are its clients; `r9term` desktop and Android use the same canonical `r9cpu` protocol through an enrolled profile or a protected Factotum profile. **`r9cpu` is the role-inversion protocol, not a separate daemon binary.** `rx` and `rexexec` are the canonical protected-profile remote-execution client and per-call server. The server implementation is in [`sys/src/libstd_r9/examples/cpusrv/`](../../sys/src/libstd_r9/examples/cpusrv/), the terminal protocol core is in [`tools/r9term/crates/r9term-proto/src/handshake.rs`](../../tools/r9term/crates/r9term-proto/src/handshake.rs), the remote-execution commands are in [`nettools/src/remote/exec.rs`](../../sys/src/libstd_r9/examples/nettools/src/remote/exec.rs), and the transport/identity core is in [`meshsession`](../../sys/src/libstd_r9/examples/meshsession/).

## Components

| Component | Role |
|---|---|
| `cpusrv serve` / `session` | Canonical certified listener and per-connection isolated session; numeric TCP address, dedicated non-hostowner account, resident protected Factotum profile, witness receipt, publication snapshot, unified RBAC/CRL state, and at most 32 active sessions |
| `cpu` | r9 client: dials `/mnt/cpu`, authenticates with canonical Noise/grant, runs the sealed clone, and serves the local namespace with `exportfs` |
| `import` | r9 client: dials `/mnt/export`, authenticates the same way, and mounts an authorized remote tree through an in-process relay |
| `r9term-desktop` / Android | Enrolled saved profiles or protected Factotum profiles over canonical `r9cpu` |
| `exportfs` | Local 9P file server over a pipe or already sealed channel; it does not dial or authenticate the network |
| `#m/ctl export` / `mount` / `rebind` | Kernel certified persistent export listener and protected-profile mount/rebind path with mandatory `root=`, `mode=`, and `telemetry=`, FID-aware writable VFS, namespace reconstruction under mapped-user custody, unified RBAC/quota, shared domain lease state, successor handling, and detached-session rebind; `#M` remains a separate loopback test seam |
| `rx` / `rexexec` | Canonical protected-profile remote execution: `rx` client and per-call `rexexec` server on fds 0/1 under `listen`/`listen1` on TCP 17009, raw aname/service `rexec`, `Service::Rexec`, `cpu_access`, fixed mapped account, sealed application records, and no `capuse` |

The CPU clone reply magic `R9CPU1` and the Roads activation notification `R9-ROADS-01` are independent protocol namespaces, not identity versions. All mesh sessions use canonical `R9MC`/`R9CRED\0\0`, `R9CRL\0\0\0`, `R9GRANT\0`, `R9RBAC\0\0`, and canonical Noise; old fixed-size handshake records, signed-directory masks, and old revocation-list forms are rejected. There is no fallback to an older listener or empty-certificate client.

## Certified server configuration

`cpusrv serve` accepts only these `name=value` fields (repeated or unknown fields are refused):

```text
cpusrv serve addr=<numeric ip:port> dom=<name> service=cpu|import
             user=<service account> uid=<u64> profile=<profile> rpc=<absolute path>
             publication=<directory> receipt=<file> witness=<64hex node pubkey>
             node_digest=<64hex credential digest> epoch_floor=<u16>
             [root=<absolute non-root tree>]
```

- `addr` must be a numeric IP:port with a nonzero port; the listener binds it and forwards the same configuration to one `cpusrv session` child per accepted connection (at most 32 active).
- `dom` is the serving domain; `user` and full-width `uid` are the mapped local account. `serve` must run as that dedicated non-hostowner account (`#c/hostowner` must be nonempty and different), and the mapped principal from the authenticated credential must equal `User(domain, uid)` with matching directory/login name.
- `profile` names a resident protected Factotum profile; `rpc` is an absolute protected agent RPC path. Preflight sends `start proto=noise_ik role=server profile=<profile>` and requires `ok` before listening. Static server keys are never imported through the CLI.
- `publication` is the publication directory containing `users` (`R9US` body), `users.sig` (`R9US` detached header), `policy` (unified `R9RBAC\0\0` image), `current.crl` (canonical `R9CRL\0\0\0`), and `node.cred` (`R9CRED\0\0` service node credential). Its `node.cred` BLAKE3 digest must equal `node_digest`; `witness` is the 64-hex public key of the independent witness signer for `receipt` (407-byte `R9ACK\0\0\0`); `epoch_floor` must be nonzero and the receipt CRL epoch must be at least `epoch_floor`.
- `service=cpu` takes no `root`. `service=import` requires `root=<absolute clean path>` that is not `/` and contains no NUL, `..`, empty, or absolute traversal elements; the exact root is enforced on every import attach. `rexec` is not a `cpusrv serve` service mode: it is the per-call `rexexec` executable under `listen`/`listen1` using `Service::Rexec` and the same protected-profile/publication rules.
- `session` runs the same preflight and accepted-session logic on file descriptors 0 and 1 (the form a listener or test spawns with the call on those descriptors). Host builds validate configuration and refuse the live namespace.

Example CPU listener:

```sh
cpusrv serve \
  addr=10.0.0.24:17010 dom=lab.r9 \
  service=cpu user=ada uid=9007199254740993 \
  profile=cpu rpc=/mnt/factotum/rpc \
  publication=/n/authority/public receipt=/n/witness/current \
  witness=<witness-ed25519-public-hex> \
  node_digest=<service-node-credential-digest-hex> epoch_floor=1
```

Example import listener (separate service and profile; only `/usr/ada` is authorized):

```sh
cpusrv serve \
  addr=10.0.0.24:17011 dom=lab.r9 \
  service=import root=/usr/ada user=ada uid=9007199254740993 \
  profile=import rpc=/mnt/factotum/rpc \
  publication=/n/authority/public receipt=/n/witness/current \
  witness=<witness-ed25519-public-hex> \
  node_digest=<service-node-credential-digest-hex> epoch_floor=1
```

## `r9cpu`: authenticated setup and role inversion

The canonical `r9cpu` session has three phases:

1. **Canonical raw exchange:** the live `cpusrv` listener uses the canonical `r9mesh\0\0` raw exchange, not plain `Tversion`/`Tauth`. The client sends the magic, `u16`-length-prefixed `aname` (`/mnt/cpu` or `cpu` for CPU; `/mnt/export...` for import; raw `rexec` for rexec), `u16`-length-prefixed claimed `uname`, and canonical Noise `Msg1`; the server answers with status plus canonical `Msg2` or a short refusal. Canonical segmented Noise Message 1/Message 2 run through the protected Factotum profile using the bounded RPC framing, and the server verifies the witnessed publication/receipt, domain/epoch/floor, credential chain, effective-group membership through unified policy, directory/login mapping, and fresh canonical CRL before accepting. The client returns the canonical `ClientDone` result. No fixed-size legacy handshake exists.
2. **Generation-0 sealed clone:** the client attaches `/mnt/cpu` with its capability token and issues the clone compound operation. The control line is `reverse-aead msize=<M> [cmd=<C>] [dir=<D>]`, where `M` is `16,384..=1,048,576`, command and directory strings are at most 128 bytes with no NUL/CR/LF, and `dir` is absolute; words use libc-style quoting. The server returns `OK R9CPU1 sid=<sid> epoch=<epoch> nonce=<nonce>`. `R9CPU1` is the clone reply namespace.
3. **Generation-1 reverse mount:** both sides derive fresh lane keys from the transcript, session ID, epoch, and nonce. Physical TCP directions do not swap, but 9P roles invert: the CPU server now sends T-messages and the terminal answers with R-messages. `RFNOLEGACY` is applied to the session process/namespace.

### Canonical message bounds and framing

- Noise Msg1: minimum 448, maximum 131,744 bytes (maximum 33 Factotum RPC fragments).
- Noise Msg2: minimum 240, maximum 65,744 bytes (maximum 17 fragments).
- ClientDone: exactly 80 bytes (1 fragment); carries session secret, capability token, and peer node ID.
- ServerDone: minimum 560, maximum 197,360 bytes (80 + canonical grant + credential; maximum 50 fragments).
- Factotum segmented RPC boundary is 4096 bytes with maximum part payload 4000 bytes; fragment count is `ceil(total / 4000)` with checked arithmetic.
- Raw transport uses magic `r9mesh\0\0`, `u16` length-prefixed names (at most 256 bytes), and `u32` message lengths (maximum raw message 132,272; reply 65,749; refusal at most 259). Raw sessions use this framing; the kernel `#m` certified mount/export path uses the 9P2000.aead bootstrap and its authentication stream with contiguous `u32 total || message` offsets.
- Raw handshake framing and sealed data framing are distinct; framing is included in the transcript. A complete message must be assembled before any authentication decision; gaps, overlaps, restarts, excess bytes, phase changes mid-message, and incomplete final results are rejected. Incomplete state is discarded on clunk, abort, or timeout. Maximum sizes use checked arithmetic and are never shrunk to fit transport.

### Session namespace and shell

After the generation-1 cutover, the server performs Harvey `remoteside` behavior:

- `newns(user)` with `service=cpu`, `$user`, `$home=/usr/<user>`; the requested working directory is used when it exists, otherwise the session starts in `$home` and emits `cpu: failed to chdir to '<dir>'`.
- `/mnt/term` is mounted from a local pipe connected to the sealed terminal channel. When present, the session binds `/mnt/term/dev` before `/dev`, `/mnt/term/mnt/wsys` over `/mnt/wsys`, and `/mnt/term/android` on `/n/android`.
- Shell stdin/stdout/stderr use `/mnt/term/dev/cons`. With no `-c`, the server runs `/bin/rc -li`; a short command runs `/bin/rc -lc <cmd>`; a command longer than the safe exec argument bound is written to a mode-`0700` script under `/tmp/cpusrv/` and run with `/bin/rc -l`. Notes from `/mnt/term/dev/cpunote` are posted to the shell's note group/pid, and revocation sends `hangup`.

### `r9cpu` sequence

```mermaid
sequenceDiagram
    participant T as cpu / r9term
    participant F as Server Factotum/profile
    participant C as cpusrv session
    participant X as Client terminal namespace
    participant R as Remote rc/rio
    T->>C: r9mesh raw exchange (aname, uname, canonical Msg1)
    C->>F: protected profile Noise responder RPC
    F->>F: verify credential chain, unified policy/effective groups, live login, fresh CRL
    C-->>T: canonical Msg2 and grant, then sealed 9P
    T->>C: sealed Tattach(/mnt/cpu) with cap token and clone Tcompound
    C-->>T: OK R9CPU1 sid, epoch, nonce
    Note over T,C: Derive generation-1 role-flip keys, physical directions stay pinned
    T->>X: start exportfs or in-process terminal VFS
    C->>R: mount /mnt/term and bind available terminal devices
    C->>T: generation-1 9P T-messages
    X-->>C: generation-1 9P R-messages
    R->>R: /bin/rc -lc command, /bin/rc -li, or rio
    Note over C,R: Every relayed frame rechecks receipt/CRL/admission, and revocation hangs up the session
```

## Admission and revocation

Admission is performed by the certified listener/profile from the trusted publication and witness receipt, never from static CLI keys or masks:

- **Publication verification:** `Profile::preflight` and `accept` read the receipt through `FileWatch`, verify its strict witness signature under `witness`, require the receipt CRL signer domain to equal `dom` and current epoch to be at least `epoch_floor`, and load `users`, `users.sig`, `policy`, `current.crl`, and `node.cred` from `publication`. `Authorized::verify` verifies the witnessed `R9US` directory, unified `R9RBAC\0\0` policy, and canonical `R9CRL\0\0\0` snapshot; `node.cred` must be a `NODE` credential with exact BLAKE3 digest `node_digest` and must verify under the pin/fresh CRL.
- **Service and identity binding:** the accepted Factotum result must carry the serving domain, epoch, full credential, and effective group set matching the issuance policy. `Current::resolve_local` resolves the verified credential and policy; the required group label is `cpu_access` for `Service::Cpu` and `Service::Rexec`, and `import` for `Service::Import`, and must be present in the effective groups; the mapped principal must equal `User(domain, uid)` and the user name must match the configured service account. Missing/mismatched service, user, domain, policy sequence, or grant fails closed. A claimed user is optional on the wire but must match the mapped login name when present. `import` membership alone never authorizes a shell or `rexec`; the rexec byte-session handoff requires `Service::Rexec` on raw aname `rexec`.
- **Live rechecks:** the session stores an immutable `Identity` containing origin/mapped principals, user, leaf and optional parent full `CertificateRef`s, service, required GID, and exact canonical effective `R9IDSET\0` frame. Before every effect (`Admit`) and on an idle one-second watch, it re-reads the trusted receipt and rejects clock rollback, receipt rollback, or publication changes; when the checkpoint changes it calls `session.recheck(view)`, requiring the successor checkpoint and an identical resolved binding. If freshness fails, the credential is revoked (leaf or parent full reference, named UID), lease/policy changes invalidate the binding, or the session is closed, the session is closed and the shell/channel is hung up. A missing CRL, stale list, epoch 0, sequence/epoch/floor rollback, or publication mismatch refuses new sessions and terminates active ones. There is no anonymous downgrade or legacy retry.
- **Import attach checks:** the first sealed request must be `Tattach` (opcode 104). Its uname must equal the verified user (or empty) and its aname must be a clean `/mnt/export` tree (`/mnt/export` = `/`; `.`, `..`, empty elements, NUL, and absolute traversal are refused). The parsed tree must equal the configured `root=` exactly and exist; revocation is rechecked before spawning `exportfs -r <tree> -m <msize>` in the verified user's namespace. A mismatching tree returns an error and is never served. `import` cannot access an arbitrary tree through this listener and does not authorize shell execution.

## `cpu` and `import` clients

### `cpu`

```text
cpu [-h system] [-u user] [-k keypattern] [-P patternfile] [-d] [-c cmd arg ...]
```

- `system` accepts `host`, `host:port`, `tcp!host`, `tcp!host!port`, or `net!host!port`; service names `cpu`, `ncpu`, and `r9cpu` (and an empty port) select TCP 17010. A bare host defaults to 17010. `$cpu` supplies the default host when `-h` is omitted.
- `-k keypattern` must include exactly one `profile=<name>` and may include `user=<name>` only when it matches `-u`/the local user. Legacy key attributes (`dom=`, `node=`, etc.) and a missing profile are refused. There is no old profile-selector option; the canonical option is `profile=<name>` / `--profile`.
- `-a` (alternate authentication), `-e` (cipher selection), and `-R` (Harvey server mode) are refused because the mesh transport is always canonical Noise and the server is `cpusrv`. `-d` enables debug output in `exportfs`; `-P` passes an exportfs pattern file.
- The client runs the canonical protected-profile dial/handshake (`dial_mesh`), sends the `reverse-aead` clone control line carrying `msize`, optional command, and the current absolute working directory, starts `/bin/exportfs -m <msize> [-d] [-P file]` on a local pipe, mounts a note filesystem before `/dev` when possible, and pumps sealed lanes between the local exportfs and the remote session.
- `cpu` runs only on r9 because it mounts the terminal namespace; the host build validates arguments but refuses the live mount.

### `import`

```text
import [-abcC] [-E clear] [-e clear] [-k keypattern] [-s srvname] system [remotefs] mountpoint
```

- The dial and handshake are the `cpu` client's with aname `/mnt/export`. `-k` requires `profile=<name>` (plus optional matching `user=`), rejecting `proto=p9any`/`proto=p9sk1` and other attributes. `-E clear` and `-e clear` are accepted as explicit no-op restrictions; any non-clear value is refused. `-A` (always authenticate), `-p` (aan), `-B` (passive), `-o`/`-O` (old exportfs), and `-m` (tree in attach) are refused. Dialing `exportfs`/port 17007 over plain TCP is refused; mesh import dials `cpusrv` on 17010 by default.
- The remote tree must be a rooted path (`/...`). With two positional arguments the remote tree and local mount point are the same; with three they are separate. The attach name is `/mnt/export<tree>` and the client starts a `--relay` process on a local pipe; the relay writes `OK` or the error, then pumps 9P between the pipe and sealed lanes. The mount uses the attach name; `-s srvname` posts the pipe end as `/srv/<srvname>` (mode 0600, replacing one there).
- The server-side certified Import profile enforces exact `root=` equality, runs `/bin/exportfs -r <tree>` under the verified user's namespace, and closes on live revocation. `exportfs` itself remains a local 9P server: grammar `exportfs [-dnsR] [-f dbgfile] [-m msize] [-r root] [-S srvfile] [-P exclusion-file]`, serving fd 0, a posted service, or an already authenticated channel without dialing or terminating Noise.

## `r9term` desktop and Android sessions

Desktop enrolled profiles and protected Factotum profiles are the only remote modes:

```sh
# Enrolled saved profile (canonical offline enrollment; see Discovery and enrollment)
r9term-desktop enroll --name my-mac
r9term-desktop connect --name my-mac
r9term-desktop --enrolled-profile my-mac

# Protected Factotum profile (dedicated remote session)
r9term-desktop \
  -h cpu.lab.r9 -p 17010 -u glenda -d lab.r9 \
  --profile work --factotum-rpc /mnt/agent/rpc
```

The remote command defaults to `rio`; the desktop CLI does not expose `cpu -c`. `--enrolled-profile` requires a dedicated remote session and cannot be combined with `--profile`, `--factotum-rpc`, `--demo`, or connection overrides; `--profile` requires a dedicated remote session; `--factotum-rpc` requires `--profile` and an absolute path. Legacy pinned `--psk`/`--server-pub` flags and empty-certificate login are removed and refused; there is no legacy profile selector or anonymous fallback. The desktop client loads the saved canonical profile (client X25519 secret, exact `R9CRED\0\0` user and gateway companions, PSK, server public key, domain/user/endpoint, root kid/issuer/public key, observed epoch), re-verifies the credential pair and profile binding without rotating keys, and performs canonical Noise/grant bootstrap and reverse terminal tunnel. Errors and debug output redact secrets.

Android uses the same canonical profiles: Android Keystore wraps the per-domain X25519 key with AES-256-GCM using the domain as additional authenticated data; enrollment JSON lives in SharedPreferences with canonical keys `domain`, `endpoint`, `user`, `root_kid`, `root_issuer`, `root_ed25519_pub`, `observed_epoch`, `user_cred_digest`, `gateway_cred_digest`, `sealed_key`, and `epoch`, with exact credential companions in app-private files named by digest; the managed-profile restriction keys are `r9_endpoint`, `r9_domain`, `r9_profile` (no old alias), and `r9_factotum_rpc`; the QR screen reads `Scan an r9enroll:// invitation`. Old preference fields and profile layouts are rejected; Kotlin is not host-compiled in the cutover record, and physical-device/camera runs remain pending.

## Kernel certified export and mount (`#m`)

`#m/ctl` dispatches the canonical `export`, `mount`, and `rebind` verbs. The same control dispatcher also recognizes `rbac`/`rbac-hex` (load a signed live policy) and `health` (update route health); the certified export/mount/rebind surface is implemented end to end, not merely recognized. Unknown, versioned, or old fixed-seam forms are rejected. There is no fixed shared secret, default seam, implicit home root, or legacy export path. The grammar is:

```text
export <port> <profile> <rpc-path> <user> <uid> <epoch-floor> \
       <publication-dir> <receipt> <witness-pubkey-file> \
       root=<absolute-path> [mode=ro|rw] [telemetry=none|mesh] [quota=<absolute-path>]
mount  <port> <profile> <rpc-path> <user> <ip> <target>
rebind <id> <ip> <port>
rebind <id> <fd>
```

- **`export` configuration and root:** `iseve` authorizes syntax/configuration only; it does not grant data access. The verb requires a nonzero port, a 1..64-character profile name `[A-Za-z0-9_-]`, an absolute RPC path, a user name other than `none`/`root`, a full-width `u64` UID, a nonzero `epoch-floor`, absolute publication/receipt/witness paths, a 32-byte witness public key file, and the mandatory `root=` operand. `root=` is absolute, NUL-free, and split into components with no empty, `.` or `..` element; `root=/` is the explicit whole-root case. Options must appear in the listed order (`root=`, then optional `mode=`, then optional `telemetry=`, then optional `quota=`), each at most once; missing, duplicate, misplaced, unknown, or extra operands fail before announce with no listener side effect. `mode` defaults to `ro`; `telemetry` defaults to `none`. The production certified listener requires `quota=<absolute-path>` (serving fixture/config loaded through the publication namespace) so it attaches the actual serving-node identity and background quota runtime instead of a fixture identity; see [`rbac-and-quotas.md`](../mesh/rbac-and-quotas.md). The configured root must resolve to a directory in the mapped-user namespace reconstructed from the captured blueprint; a file, missing root, escape, or unproven mount fails before announce. There is no no-root or implicit `/usr/<user>` form.
- **Namespace reconstruction and confinement:** before worker dispatch, the ctl context captures an immutable `NamespaceBlueprint` containing the caller-visible mount topology and per-mount provenance metadata only; it never copies a backend `Mnt`, `FID`, or `Chan` and is never built with a `Pgrp` deep copy. A mapped-user worker enters mapped-user custody before reconstructing a fresh `slash`, `dot`, and `Pgrp`, replaying local binds and reproducible device mounts in blueprint order. Canonical `DEV_MNT` provenance is not copied or reused; unproven `DEV_MNT` mounts fail closed (`mesh: unproven devmnt mount`) rather than reusing backend FIDs. Control devices `#m`/`#M` are not re-exportable. Root resolution uses namespace-aware `namec(..., Open)` with mount/union consultation; later live binds/unmounts do not expand or redirect the export, and operations run under mapped-user backend authority rather than hostowner/`iseve` bypass. Every operation walks only one clean component at a time relative to the current FID, rejects `.`, `..`, `/`, NUL, invalid or oversized components, rejects attach-aname/wstat-rename escapes, and refuses root removal/rename or writes to a directory.
- **Optional synthetic telemetry:** `telemetry=none` is the default, inserts nothing, and never shadows a real `/net/mesh`; `telemetry=mesh` installs a deliberately registered read-only `/net/mesh` projection gated by the exporter's unified policy and connection identity/owner. Reserved synthetic QIDs are handled before backend lookup; only authorized walk/open/read/stat/clunk paths are available, and create/write/remove/wstat/truncate/unsupported sync are refused without touching the backend. No synthetic `#m/ctl` is exported, and real device/control nodes under the root remain subject to mapped-user, export RBAC, and device authorization.
- **Writable VFS and operations:** `port/src/mesh/chan_vfs.rs` implements a FID-aware kernel `ChanVfs` with per-FID backend `Chan`, open mode, format, offset, ORCLOSE, and lease state; backend identity is `(dev, devno, qid.path)` with `qid.vers` excluded from stable lease identity. Same-QID FIDs keep independent modes/formats/offsets/ORCLOSE/leases. The export surface implements `Tattach` (matching user, empty aname), `Twalk` (namespace-aware union/mount traversal, clean components), `Topen` (per-FID mode/format/`OTRUNC`/`OAPPEND`/`ORCLOSE`), `Tread` (bounded offset/count and directory stat records), `Tcreate` (file or directory, full `perm`, child-scope permissions), `Twrite` (checked `offset + len`, regular/open-mode checks, no directory writes, `pwrite`, short-write/error propagation), `Tstat`, `Twstat` (exact record parse, safe rename/truncate/mode/owner/mtime, root/escape/cycle refusal), `Tclunk`, `Tremove` (open-FID semantics, directory/root rules, no double remove through ORCLOSE), `Tflush`, `Tsync` (real durable backend hook; fenced sync requires current `LEASE_WRITE` generation), and `Tstream` (directional read/write permission plus `STREAM`, credits, offsets, open-mode checks, committed-page resume). `mode=ro` refuses mutations; `mode=rw` explicitly enables them, while a genuinely read-only backend still refuses honestly. FID metadata and path/scope updates are coordinated through the bounded listener-wide `NamespaceIndex` (32 connections × 1024 FIDs); cross-connection rename/scope transitions take the exclusive `RenameGate` (bounded 50 ms wait), precompute every affected FID/descendant metadata update, and install them atomically—a backend rename followed by a failed metadata install is fatal. Failed create/open/lease/remove paths leak no FID, Chan, quota token, or lease; conflicting parent/name creates serialize across the listener, object leases are admitted before open/truncation effects, and lease-conflicted `OTRUNC` leaves bytes unchanged.
- **RBAC, ownership, quota, and leases:** every frame validates the sealed replay/transaction state, rechecks the current receipt/publication and fresh CRL plus the connection's certified binding, validates the certified verb and export-relative base path, evaluates unified `R9RBAC\0\0` for the canonical full-width origin/mapped identity and scope, precharges/cancels quota, and acquires lease/reservation state before backend effects. Permissions map explicitly: walk requires `WALK` on traversed scopes; read requires `READ`; execute-open requires `EXEC` without an added `READ`; `Tstat` requires `STAT`; open/write/truncate/append requires `WRITE`; create requires parent `CREATE` and subsequent open uses child scope; remove requires `REMOVE`; `wstat` requires `WSTAT` plus destination-parent/scope permission and `WRITE` for truncate; read/write streams require `STREAM` plus directional permission; sync requires `WRITE`, and fenced sync requires a current write-lease generation. Host-absolute paths are never RBAC scopes. Quota uses one bounded process-wide `PrincipalMeterTable` registry keyed by serving authority `(domain[16], issuer_id[16])`, shared by every export under that authority with full origin/mapped/provider identity in owner keys; aggregate BPS/IOPS/FID limits, debt rebase/cancel/commit, and reconnect/rebind persistence prevent per-connection resets and cross-authority collisions. Leases use one retained bounded `LeaseHub` per `(domain[16], issuer_id[16])` domain with object identity `LeaseObjectId { dev, devno, qid_path }`, shared conflict detection, revocation/fencing, stateless epochs, and policy-driven write-to-read `request_downgrade_object` acknowledgement (bounded 5 s; timeout fences only the offender).
- **Persistent multi-client listener:** `export` announces a persistent mesh listener and runs a bounded accept loop with at most 32 active connections; at the cap it applies backpressure and does not accept more until a worker is reaped. Each accepted connection gets fresh per-connection state: mapped-user worker custody, a new protected Factotum RPC and canonical server exchange, its own `CertifiedExport` credential binding and `ExportSession`/VFS/FID/client-id state, lease registration, optional telemetry row, and sealed transport. Listener-wide state is limited to trust/publication, shared quota/lease registries, bounded connection/queue/index/detached registries, telemetry rows, and status counters. A bad/rejected caller is nonfatal and does not stop the listener; fatal root loss, clock rollback, trust/publication failure, or invalid successor increments the shutdown generation, wakes the listener, and closes every active and detached session. Status accept/mount/connection rows are cleaned up when connections/detached sessions end.
- **Successor publication and revocation:** the listener-wide `PublicationState` verifies the initial witness receipt/signature, directory (`users`/`users.sig`), unified policy, and canonical CRL before serving. A changed receipt is accepted only after witness verification, `check_successor` rollback checks, complete bounded re-verification of the new directory/policy/CRL, and an unchanged-receipt recheck. Publication installation enters a `Reloading` admission gate: new operations stop, already-admitted operations drain (bounded 5 s) and form the revocation linearization point, and the exclusive rename gate is taken. Every surviving active and detached session/FID is revalidated under the staged policy; write removal flushes dirty data, performs/acknowledges a write-to-read lease downgrade (bounded 5 s), and fences only a silent writer on timeout/failure. Sessions whose credential, origin/mapped principal, user, import membership, leaf/parent reference, effective-group frame, or policy admission changed—or whose grant would widen—are closed rather than widened. CRL/quota-only successors preserve lease generations; a valid successor atomically installs checkpoint/CRL/policy contents and generation. Rollback, stale, missing, mixed, or invalid publication state closes everything; leaf/parent/UID revocation closes the affected session, and every packet/timeout rechecks receipt bytes, monotonic clock, fresh CRL, and the connection binding.
- **`mount`:** the verb requires the calling process's user to equal the configured `user`, a valid profile name and absolute RPC path, a port, an address accepted by the kernel dialer, and an absolute target. It opens the protected Factotum RPC, dials the server, runs `finish_certified` with the canonical protected profile (9P2000.aead plain `Tversion`/`Tauth` bootstrap plus canonical segmented Noise and granted client result), attaches as the mapped user with empty aname, binds the server-selected root at `target`, and records the mount. Writable 9P replies and `Rerror`s propagate through the mount without fallback; there is no client root selector. Each mount is an independent canonical session and counts toward the listener's 32-connection cap. A `mount(2)` with the AEAD mount mode uses spec `profile=<name> [dom=<domain>] [node=<node>] [aname=<path>]`; `profile` is mandatory, repeated/unknown/empty attributes are refused, and the fd must be an open read/write 9P connection or is refused. The terminal session's `/mnt/term` binds are separate from user-visible `#m/ctl mount`.
- **`rebind` and detached sessions:** each new certified export session receives an opaque server-generated 32-byte resume selector delivered only inside the authenticated sealed `Rattach` extension (`EXT_RESUME_SELECTOR`, advisory extension bit 10). The selector is distinct from `cap_token`, single-use, and rotated on every successful adoption. A fresh canonical authenticated `Tattach` may present it only in a rebind; active, unknown, ambiguous, wrong-export, wrong-identity, wrong-leaf, wrong-parent, wrong-peer, epoch-rollback, expired, full, or invalid selectors fail before any VFS/stream effect. Detached sessions are retained for 300,000 ms of monotonic time, capped at 32 entries per listener; expiry or replacement clunks FIDs and releases quota, lease, telemetry, VFS, and index resources. Adoption authenticates fresh Noise/grant/token/publication/CRL, matches the full identity and export, fences/closes the old transport before adoption writes/streams, and preserves the same `ExportSession`/VFS, open writable FIDs, formats, streams, leases, and quota debt. `rebind <id> <ip> <port>` and `rebind <id> <fd>` enforce exact arity, require the caller to own the mount record as its mapped user, require an idle mount, run fresh protected-profile authentication, replay active handles via `Treclaim`, resume open `Tstream`s from committed pages, and swap the transport without changing mount/fids; missing/wrong selectors leave the mount untouched. Credential or certificate-reference changes require a new discovery/authentication ceremony and never mutate an existing authenticated channel. Certified sessions accept a magic-tagged `Treclaim(LIVE_SWAP)` batch only with a current `EXT_MIGRATION_TICKET` bound to a current `domstate` migration transaction (`06-22`, host/model evidence); unticketed, stale, wrong-node, wrong-principal, revoked, active, ambiguous, or session-mismatched batches remain rejected. Plain single-FID reclaim and selector adoption remain the ordinary detached-session path; plain rebind is not `LIVE_SWAP`. The ticket binds source/destination node incarnations, session version, caller-context digest, request fingerprint, journal high-water mark, and resources; old-source fencing and no unrelated lease revokes are required, and the raw capability token never enters the service or migration ticket. The replicated `domstate` service uses static signed three-voter membership (no runtime membership change), carries only public IDs/digests/statuses and no secret service records, and its live certified migration venue remains unclaimed.
- **`#M` separation:** the `#M` loopback test seam is separate from production `#m` paths and is never used to bypass production root selection, authentication, RBAC, quota, or lease enforcement. Production `#m/ctl export` rejects `#m`/`#M` device mounts in the namespace blueprint.

## `rx` and `rexexec`

`rx` and `rexexec` are the canonical remote-execution client and per-call server. `rexexec` runs per call on file descriptors 0 and 1 under `listen`/`listen1` on TCP 17009 rather than listening itself. Both use canonical protected-profile raw `r9mesh\0\0` transport: the raw aname and service name are `rexec`, admission uses `Service::Rexec` and requires the `cpu_access` group label, and the existing `cpu` protected-profile kind and profile format are reused. A fixed mapped service account is configured per listener; `rx -l` is only a claimed-name assertion, never an account switch, and `capuse` is never called. `import` membership alone never authorizes shell execution.

### `rx` client

```text
rx [-l user] [-k profile=<name> [user=<name>]] [--] net!host command...
```

- The claimed user defaults to the local user; `-l` overrides only that claim. Exactly one `-k profile=<name>` is required, with optional `user=` that must agree with an explicit `-l` claim (without `-l`, `user=` supplies the claimed name). Duplicate `-l`/`-k`, duplicate or unknown key attributes, missing values, invalid profiles/names, and `-e`, `-T`, or `-r` are rejected before opening Factotum RPC or TCP. `--` ends flag parsing so dashed command operands are accepted.
- `net!host` dial parsing accepts bare host, `host:port`, `net!host`, `net!host!port`, and bracketed host:port forms, defaulting to port 17009. Command operands are joined with a single space into one command; the command must be nonempty, contain no NUL, and fit within the 65,536-byte record bound.
- The client opens the protected Factotum RPC at `/mnt/factotum/rpc`, dials the target, runs the raw `rexec` exchange with canonical Msg1/Msg2 and complete `ClientDone` (rejecting zero secret/token/peer, wrong service/user, or wrong peer), and seals the byte stream. It sends one `CMD` record, forwards stdin until EOF and half-closes write, concurrently forwards stdout/stderr without reordering within each stream, and joins all forwarding work. It requires exactly one well-formed `EXIT` before success; EOF, unexpected/malformed/multiple records, or status after `EXIT` fail without fabricating status 0. There is no automatic reconnect or command replay.
- The `rx` CLI has no independent trusted publication/CRL inputs and therefore claims no independent client CRL guard. It relies on the server's mandatory per-packet and idle witnessed-publication/CRL guard to close the sealed channel and report failure before `EXIT`; any guard actually returned by a protected-profile handoff with real trusted freshness inputs may be tested separately.

### `rexexec` per-call server and listener supervision

```text
rexexec dom=<domain> service=rexec user=<account> uid=<u64> \
        profile=<profile> rpc=<absolute-rpc> \
        publication=<directory> receipt=<file> \
        witness=<64hex> node_digest=<64hex> epoch_floor=<nonzero>
```

- The server accepts only the canonical `name=value` fields above (repeated, empty, unknown, malformed, or positional fields are refused). The configured service always normalizes to `Service::Rexec`; if `service=` is present it must be `rexec`. `user` is a valid mapped account other than `root`, `uid` is full-width `u64`, `profile` is a valid protected profile, `rpc`/`publication`/`receipt` are absolute clean paths, `witness` and `node_digest` are nonzero 64-hex public values, and `epoch_floor` is nonzero. Legacy or unsupported fields such as `addr=`, `crl=`, `required_groups=`, `factotum_rpc=`, `root=`, `node=`, static key/mask selectors, and positional netdir are rejected before any namespace, spawn, or listener effect.
- On each call, the server parses its configuration silently before opening a fresh fd-2 destination, then redirects fd 2 to the restricted append-only log selected by `R9_LISTEN_CALL_STDERR_LOG` (mode 0600) or the deliberate `/dev/null` sink. Fd 2 is never a clone of the network data file, so preflight errors, `newns` diagnostics, and server logs cannot inject cleartext into the sealed stream; child stderr appears only as `STDERR` records.
- The server preflights the protected profile, publication, receipt, witness, node digest, and mapped account; requires the current process account to equal the configured `user`; runs the raw `rexec` server exchange under the handshake deadline/watchdog; requires `Service::Rexec`, raw aname `rexec`, `cpu_access` in the effective groups, mapped `User(domain, uid)`, resolved directory user, and configured account all to agree, and requires the Factotum effective-group frame to match exactly. It rechecks the witnessed publication immediately before `newns` and again before spawning, calls `newns(mapped_user)` and applies `RFNOLEGACY`, never calls `capuse` or remounts Factotum from a peer claim, and runs `/bin/rc -lc <command>` with `service=rx`, `user=<account>`, `home=/usr/<account>`, and working directory `/usr/<account>`.
- Application records are the sealed stream grammar `kind:u8 || body_len:u32-le || body` with kinds `CMD 1`, `STDIN 2`, `STDIN_EOF 3`, `STDOUT 4`, `STDERR 5`, and `EXIT 6`, and an individual body ceiling of 65,536 bytes. `EXIT` carries exactly a 4-byte signed little-endian `i32`; stream data is split into at most 64 KiB records. Exactly one nonempty valid UTF-8 `CMD` with no NUL is accepted per connection; oversize, multiple CMD, invalid UTF-8, invalid/empty `STDIN_EOF`, `STDIN` after EOF, out-of-order/unexpected records, malformed/multiple `EXIT`, and EOF before `EXIT` fail. Abnormal child termination reports nonzero; the exact child status is otherwise sent once as `EXIT` and write-half closed. Output/stdin pumping is ordered per stream, joined on teardown, and bounded by backpressure; one session's child/process-group state is never shared with another.
- The server installs a mandatory per-packet guard and idle watch (100 ms) over the witnessed publication, policy binding, effective groups, and fresh CRL. Revocation, policy/mapping change, clock/receipt rollback, or missing/stale CRL closes the transport, kills/hangs up the exact child, suppresses further output, and emits no `EXIT`. No process-level quota is fabricated from FID/stream/byte meters; the 32-call listener cap and 65,536-byte record bound are enforced directly.
- `listen`/`listen1` supervise at most 32 active per-call children: the accept loop reaps and backpressures before taking another call, and a parent watchdog reaps finished children and kills/reaps any rexec child whose per-call handshake does not create its ready marker within the timeout (default 60 s, `R9_LISTEN_HANDSHAKE_TIMEOUT_MS` override). `listen1 -t tcp!*!17009 /bin/rexexec ...` is the canonical deployment form; the `services.rexec` Nix block is disabled by default and emits that form only when enabled with complete canonical configuration. No secret is placed in Nix, argv, logs, or documentation.

## Evidence and venue boundaries

Host suites passing in the canonical parity work: `port --lib` 723 passed; `certified_export_parity` 28; `exportfs_multi_client` 28; `mesh_stats` host tests 6; focused RBAC/quota/lease/rebind suites; `meshsession` 36; `cpusrv` 51+5; `nettools` 227; and focused `r9-nixcfg`, `nixcfg-parity`, `meshsetup`, `r9-rebuild`, and `inst` checks. These are host and in-process/loopback results; they do not demonstrate production custody, a public service deployment, a booted canonical guest, or a minimega/physical run.

| Area | Implementation | Host evidence | Venue limits |
|---|---|---|---|
| Certified CPU/import listener | `cpusrv` `serve`/`session`, `admission/*`, `sealed_session`, `gen1_bridge`, `import` | Profile/publication/receipt checks, raw Noise/grant admission, clone role inversion, shell/VFS, import root checks, live recheck/revocation, and e2e tests pass; `cpusrv` 51+5 host tests | No canonical QEMU/booted guest, minimega, or physical venue has been rerun for this cutover; old guest evidence is historical |
| `r9term` desktop/Android | `r9term-proto` canonical enrollment/handshake, `r9term-desktop` enrolled/protected profiles, Android FFI + Kotlin | Desktop unit/enrolled/enrolled_cpusrv tests and Android FFI host tests pass in the cutover record; Kotlin was not host-compiled | No physical macOS/Linux-to-Pi or Android camera/device run is recorded; see [installer acceptance](../installer/acceptance.md) |
| `exportfs` / `#m` export / mount / rebind | `port/src/mesh/chan_vfs.rs`, `mesh/certified.rs`, `mesh.rs`, `exportfs.rs`, `exportfs/certified.rs`, `aead_loop.rs`, `aead_loop/certified.rs`, `lease.rs`, `quota_enforcer.rs` | `port --lib` 723, `certified_export_parity` 28, `exportfs_multi_client` 28, `mesh_stats` 6, and focused RBAC/quota/lease/rebind suites pass: mandatory root/mode/telemetry grammar, namespace blueprint/FID VFS, writable mutations, lease/fencing, shared domain quota/lease, 32-client listener, successor demotion/revocation, detached selector rebind/TTL/rotation, unticketed `LIVE_SWAP` rejection and ticketed host-model lifecycle (`certified_live_swap`, `domstate_integration`); live certified migration venue unclaimed | Host loopback gate [`gates/mesh/canonical-export-rexec-clients.sh`](../../gates/mesh/canonical-export-rexec-clients.sh) passed on 2026-12-28 (`ALL STAGES PASS`); QEMU two-guest gate `nix run .#boot-r9-canonical-export-rexec-x64` is created but unrun; minimega and physical venues unrun |
| `rx` / `rexexec` | `nettools/src/remote/exec.rs`, `nettools/src/remote/listen.rs`, `meshsession/src/segmented/stream.rs`, `cpusrv/src/admission*.rs`, `nix` `services.rexec` | `meshsession` 36, `cpusrv` 51+5, `nettools` 227, and focused `r9-nixcfg`/`nixcfg-parity`/`meshsetup`/`r9-rebuild`/`inst` checks pass: strict CLI/config, raw `rexec` handoff, `Service::Rexec`/`cpu_access`/mapped identity without capuse, records/64 KiB, listen 32-child supervision/watchdog/fd2 isolation, server per-packet/idle guards, and revocation | Host loopback gate passed on 2026-12-28 (`ALL STAGES PASS`); QEMU two-guest gate is created but unrun; minimega and physical venues unrun; no independent client CRL guard is claimed |

Useful host checks:

```sh
cargo test -p port --lib
cargo test -p port --test certified_export_parity
cargo test -p port --test mesh_stats
cargo test -p port --test exportfs_rbac_reclaim --test exportfs_multi_client \
  --test quota_enforcer --test aead_lease --test aead_exportfs --test reclaim_batch_test
cargo test --manifest-path sys/src/libstd_r9/examples/meshsession/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml
cargo test --manifest-path sys/src/lib/r9-nixcfg/Cargo.toml
cargo test --manifest-path tools/nixcfg-parity/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/meshsetup/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/r9-rebuild/Cargo.toml
cargo test --manifest-path sys/src/libstd_r9/examples/inst/Cargo.toml
```

Pending execution (created, not claimed as passed): `bash gates/mesh/canonical-export-rexec-clients.sh`; QEMU two-guest `nix run .#boot-r9-canonical-export-rexec-x64`. Minimega and physical venues remain unrun.

Supporting rationale and frozen bytes are in the [canonical mesh and RBAC plan](../../.planning/CANONICAL-MESH-RBAC-PLAN.md), [canonical mesh and RBAC contract](../../.planning/CANONICAL-MESH-RBAC-CONTRACT.md), and [cutover execution record](../../.planning/CANONICAL-MESH-RBAC-EXECUTION.md). Older design documents such as [`cpusrv-r9cpu-daemon-design.md`](../cpusrv-r9cpu-daemon-design.md) and [`r9term-handshake-r9cpu-design.md`](../r9term-handshake-r9cpu-design.md) explain earlier rationale but contain superseded draft names and fixed handshake details; the current source and this page take precedence.
