# CPU service and remote execution

> **Status:** Current implementation; legacy `cpusrv` and opt-in certified v2 listeners are separate profiles.
> **Verified against:** `5e2d25a57f0a45b2946e61298e87039cd68fdf5c`.
> **Scope:** `cpusrv`, the `r9cpu` reverse-mount protocol, `cpu`, `import`, `r9term`, `exportfs`, and `rx`/`rexexec`. Credential provisioning is covered in [Discovery and enrollment](discovery-and-enrollment.md).

`cpusrv` listens for authenticated CPU and export sessions. `cpu` is its r9 client; `r9term` desktop and Android use the same `r9cpu` protocol to reach a remote shell or `rio`. **`r9cpu` is the role-inversion protocol, not a separate daemon binary.** The server implementation is in [`sys/src/libstd_r9/examples/cpusrv/`](../../sys/src/libstd_r9/examples/cpusrv/), and the terminal protocol core is in [`tools/r9term/crates/r9term-proto/src/handshake.rs`](../../tools/r9term/crates/r9term-proto/src/handshake.rs).

## Components and identity profiles

| Component | Role |
|---|---|
| `cpusrv serve` / `session` | Legacy listener and per-connection session on TCP port **17010** by default |
| `cpu` | Legacy r9 client: authenticates, requests a command, and exports the terminal namespace |
| `r9term-desktop` / Android | Legacy pinned or enrolled terminal, or an explicitly selected v2 protected profile |
| `cpusrv serve-v2` / `session-v2` | Opt-in certified listener using resident v2 Factotum profiles, witnessed publication, and full-width identities |
| `exportfs` | Local 9P file server over a pipe or an already sealed channel; it does not dial or authenticate the network |
| `rx` / `rexexec` | Raw-framed legacy remote command execution, normally on port **17009** |

Legacy sessions use 152-byte `MeshCert`, `R9CR`, the signed `/n/dom/<dom>/users` directory, and numeric group masks. V2 uses `R9CRED02`, `R9CRL002`, protected profiles, and explicit service configuration. Do not mix `--profile-v2` with legacy `--psk`/`--server-pub`, and do not pass legacy `required_groups=` masks to `serve-v2`. See [Identity and credential formats](identity-and-credential-formats.md).

## Legacy server and client

A legacy server needs:

- a `mesh_ca` trust anchor, or `ca=` on the command line;
- a server `mesh_id` and matching peer/PSK material in Factotum;
- a signed, fresh `/n/dom/<dom>/revoked.roar` (or `crl=`), published with a nonzero current epoch;
- a signed `mesh_users` directory containing each interactive caller;
- an explicit service group policy appropriate to the deployment.

Start a CPU listener requiring the conventional `cpu_access` bit `0x1`:

```sh
cpusrv serve \
  addr=0.0.0.0:17010 dom=lab.r9 \
  factotum_rpc=/mnt/factotum/rpc \
  required_groups=0x1 \
  crl=/n/dom/lab.r9/revoked.roar crl_poll=10
```

`required_groups` defaults to 0, so set it deliberately. For CPU service, every configured bit is required. `import_groups` is independent and defaults to 0, which exports nothing. `max_msize` defaults to 1,048,576 and `crl_poll` to 10 seconds.

Run a remote command from another r9 node:

```sh
cpu -h tcp!cpu01!17010 \
  -u alice -k 'dom=lab.r9 node=<32-hex-server-node>' \
  -c echo CPU-SESSION-ok
```

The host can also be `cpu01`, `cpu01:17010`, `tcp!cpu01`, or `net!cpu01!17010`; service names `cpu`, `ncpu`, and `r9cpu` select 17010. `$cpu` can supply the host and `$dom` the domain. Without `node=`, the client looks up the server in `/n/dom/<dom>/services/...` and requires `peers/<node>.cert`. `cpu` runs only on r9 because it mounts the terminal namespace; the host build validates arguments but refuses the live mount.

With no `-c`, the server starts `/bin/rc -li`. With a short command it uses `/bin/rc -lc <cmd>`; a longer command is staged as a mode-`0700` script under `/tmp/cpusrv/` and run by `/bin/rc -l`. The requested working directory is used when it exists, otherwise the shell starts in `/usr/<user>` and prints a `failed to chdir` banner.

## `r9cpu`: authenticated setup followed by role inversion

The protocol has three phases:

1. **Plain bootstrap:** `Tversion("9P2000.aead")`, `Tauth`, `Twrite` of the 296-byte legacy Noise message 1, and `Tread` of the 112-byte message 2. Factotum verifies the caller's chain and current CRL and returns the session secret and grant.
2. **Generation-0 sealed clone:** the client attaches `/mnt/cpu` with its capability token and issues the clone compound operation. The control line is `reverse-aead msize=<M> [cmd=<C>] [dir=<D>]`. The server returns `OK R9CPU1 sid=<sid> epoch=<epoch> nonce=<nonce>`.
3. **Generation-1 reverse mount:** both sides derive fresh role-flip keys from the transcript, session ID, epoch, and nonce. Physical endpoint directions do not swap, but 9P roles invert: the CPU server now sends T-messages to the terminal, and the terminal answers with R-messages.

The following is the **current legacy protocol flow**, covered by in-process host tests and the x86_64 two-guest CPU-session scenario.

```mermaid
sequenceDiagram
    participant T as cpu or r9term
    participant F as Server Factotum
    participant C as cpusrv session
    participant X as Client terminal file service
    participant R as Remote rc/rio
    T->>C: plain Tversion and Tauth(/mnt/cpu)
    C->>F: Noise responder RPC
    T->>C: plain Twrite(296-byte Msg1)
    F->>F: verify chain, groups, user directory, fresh CRL
    C-->>T: plain Rread(112-byte Msg2)
    T->>C: sealed Tattach and clone Tcompound
    C-->>T: OK R9CPU1 sid, epoch, nonce
    Note over T,C: Derive generation-1 role-flip keys, physical directions stay pinned
    T->>X: start exportfs or in-process terminal VFS
    C->>R: mount /mnt/term and bind available terminal devices
    C->>T: generation-1 9P T-messages
    X-->>C: generation-1 9P R-messages
    R->>R: /bin/rc -lc command, /bin/rc -li, or rio
    Note over C,R: Every relayed frame rechecks live revocation, and the watch also covers idle sessions
```

The `cpu` client runs `exportfs -m <msize>` to serve its own namespace; `r9term` serves the corresponding terminal VFS in process. The server mounts the other end at `/mnt/term`, binds `/mnt/term/dev` before `/dev`, and, when present, binds `/mnt/term/mnt/wsys` and `/mnt/term/android`. Shell standard input, output, and error use `/mnt/term/dev/cons`; terminal notes travel through `/mnt/term/dev/cpunote`.

### Admission and revocation

Before creating the session, legacy `cpusrv` checks:

- the certificate chain, required role, domain, NodeId, validity, and current CRL;
- all bits in `required_groups` for CPU or all bits in `import_groups` for export;
- an interactive user's signed-directory row and Factotum capability needed to switch to that user;
- freshness of the verified CRL view.

A missing CRL, epoch 0, sequence/epoch rollback, excessive age, or a file too far in the future refuses new sessions. During a session, every relayed frame checks the leaf serial, principal UID, delegated-parent serial, and delegated-parent UID. A watch refreshes the CRL even while idle; revocation closes the sealed channel and posts `hangup` to the shell. Revoking a delegated signer therefore terminates descendants' live sessions without rebuilding each chain per frame.

## `r9term` remote sessions

For current interactive `cpusrv`, use an enrolled profile. It avoids repeating connection secrets and does not rotate the client key:

```sh
r9term-desktop connect --name my-mac
```

The pinned CLI mode exists for service policies that intentionally accept certificate-less clients, but it is not a substitute for enrollment on interactive `cpusrv`:

```sh
r9term-desktop \
  -h cpu01 -p 17010 -u alice -d lab.r9 \
  --psk <64-hex-domain-psk> \
  --server-pub <64-hex-server-x25519-public-key>
```

Pinned mode generates a fresh client static key and presents an empty certificate. Current interactive `cpusrv` requires a `NODE|USER` credential and a signed-directory row, so it refuses that mode.

The default remote command is `rio`. The desktop CLI does not expose `cpu -c`; command selection belongs to the session configuration. For enrollment and profile storage, see [Discovery and enrollment](discovery-and-enrollment.md#vaults-and-private-key-custody) and [Desktop applications and terminal](../desktop/applications-and-terminal.md).

## Certified v2 CPU and import listeners

`serve-v2` is an explicit, isolated r9 service. It requires a numeric `addr=IP:port`, a dedicated non-hostowner account, a resident protected Factotum profile, current publication and witness inputs, and a full-width serving UID. It does not import static server keys through the legacy CLI.

```sh
cpusrv serve-v2 \
  addr=127.0.0.1:17010 dom=lab.r9 \
  service=cpu user=ada uid=9007199254740993 \
  profile=cpu rpc=/mnt/factotum/rpc \
  publication=/n/authority/public receipt=/n/witness/current \
  witness=<witness-ed25519-public-hex> \
  node_digest=<service-node-digest-hex> epoch_floor=1
```

Connect a desktop through the same protected profile:

```sh
r9term-desktop \
  --profile-v2 cpu --factotum-rpc /mnt/factotum/rpc \
  -h 127.0.0.1 -p 17010 -u ada -d lab.r9
```

For v2 import, use a separate listener with `service=import`, an import profile, and `root=/usr/ada` (or another explicitly authorized tree). Only that exact tree is accepted. The v2 path has no numeric legacy-mask configuration and no fallback to the legacy listener after an error. The IS-4 guest scenarios use synthetic, isolated credentials and loopback; they are not production custody or public-service evidence.

## Exporting a tree with `import`

Legacy export uses the same 17010 listener but a different `Tauth` name and authorization gate:

```sh
# Server: CPU group 0x1 does not substitute for this separate import gate.
cpusrv serve \
  addr=0.0.0.0:17010 dom=lab.r9 \
  required_groups=0x1 import_groups=0x2 \
  export_patterns=/adm/export.patterns

# Client: attach /usr/alice on the server at /n/alice locally.
import -k 'dom=lab.r9 node=<32-hex-server-node>' \
  tcp!cpu01!17010 /usr/alice /n/alice
```

The server starts `exportfs -r /usr/alice -m <msize>` in the verified user's namespace. The attach name is `/mnt/export/usr/alice`; `.` and `..` path elements are refused. Plain TCP exportfs on 17007, `aan`, passive mode, p9any/p9sk1, and SSL/TLS options are refused.

The userland `exportfs` grammar is:

```text
exportfs [-dnsR] [-f dbgfile] [-m msize] [-r root] [-S srvfile] [-P exclusion-file]
```

It serves fd 0, a posted service, or an already authenticated channel. Network export and Noise termination are the kernel responder's or `cpusrv`'s responsibility, not `exportfs`'s. This separation is why `cpu` can export the terminal without giving `exportfs` any private key.

## `rx` and `rexexec`

`rx` is the simpler remote-command path. It uses the legacy raw Noise framing rather than the `r9cpu` reverse mount, carries command/input/output/error records inside the sealed stream, and returns the remote exit status:

```sh
rx -l alice -k 'dom=lab.r9 node=<32-hex-server-node>' \
  tcp!cpu01!17009 uname -a
```

A bare host defaults to port **17009**. The server side is `rexexec`. It requires an authenticated interactive user and currently uses `cpu_access` (`0x1`) until a dedicated `rexec` group is defined. As with `cpusrv`, stale CRLs refuse new calls and live revocation hangs up an active call. `rx` is not a cleartext or p9sk1 compatibility path.

## Evidence and remaining work

The host commands and tests cited below were run at this revision. QEMU entries are retained named scenarios, not new boots performed for this page.

| Area | Implementation | Host evidence at this revision | QEMU evidence | Planned or unproven |
|---|---|---|---|---|
| Legacy `r9cpu`, `cpu`, CRL, notes | Current server/client and terminal protocol | 53 cpusrv tests passed, 1 ignored; `enrolled_cpusrv` passed against the real responder, and the desktop/Android revocation test passed via `is4-clients.sh` | `boot-r9-cpu-session-x64` runs `cpu -h <A> -c 'echo CPU-SESSION-'^ok` between two guests and checks the marker | [Minimega CPU experiments](../minimega-experiments/EXPERIMENTS.md) are planned oracles, not measurements; physical terminal evidence is separate |
| `r9term` | Pinned/enrolled desktop and Android protocol paths | Desktop enrolled-profile handshake passed; host client fixtures cover console and revocation paths | IS-4 client/guest records cover selected loopback paths, not graphical presentation | Managed Android device, camera enrollment, production graphical session, and performance evidence remain open |
| `exportfs` and `import` | Local file server and sealed `/mnt/export` attach | 18 exportfs tests passed; cpusrv import tests cover allowed trees, denied trees/users, and revocation | IS-4 ARM64 loopback scenarios read an authorized export and reject another tree and post-revocation reads | Production public export and physical storage evidence are unverified |
| Certified v2 service | Explicit `serve-v2`, resident profiles, witnessed revocation | Wide-identity, policy, segmented RPC, TCP profile, and revocation tests passed | Recorded ARM64 HVF/TCG IS-4 boots cover synthetic v2 CPU/import, restart, and cold-boot refusal | Default production activation, external-client cutover, x86_64 v2 live venue, and physical evidence remain open |
| `rx`/`rexexec` | Raw sealed remote execution on 17009 | Eight targeted remote-exec tests passed, including group refusal and mid-call revocation | No dedicated current QEMU `rx` scenario is claimed here | A named live multi-node `rx` venue and dedicated `rexec` group remain future work |

Useful verification commands:

```sh
cargo test --offline --locked \
  --manifest-path sys/src/libstd_r9/examples/cpusrv/Cargo.toml --lib
cargo test --offline --locked \
  --manifest-path sys/src/libstd_r9/examples/exportfs/Cargo.toml
cargo test --offline --locked \
  --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml remote::exec
cargo test --offline --locked \
  --manifest-path tools/r9term/Cargo.toml -p r9term-desktop --test enrolled_cpusrv
```

The older [`cpusrv-r9cpu-daemon-design.md`](../cpusrv-r9cpu-daemon-design.md) and [`r9term-handshake-r9cpu-design.md`](../r9term-handshake-r9cpu-design.md) explain the protocol rationale but contain draft names, ports, and pseudocode. Current source is authoritative for the CLI, nonce-bearing clone reply, revocation behavior, and the separate v2 listener.
