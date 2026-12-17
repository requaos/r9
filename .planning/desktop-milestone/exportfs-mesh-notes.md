# exportfs under mesh-only: what was ported, and import later

Owner decision 2026-12-16: domain authority is the only identity authority,
and cpu means cpusrv over Noise/9P2000.aead. The userland exportfs is a
local, in-channel 9P server. It has no network role and no identity role.

## What the userland exportfs is

The crate is `sys/src/libstd_r9/examples/exportfs`. It ports Harvey
`cmd/exportfs` (exportfs.c, exportsrv.c, pattern.c).

- It serves a subtree of its own name space on the conversation at fd 0.
  The fd comes from srv `-e` or srvfs (a pipe), from `-S srvfile` (a posted
  service mounted at `/mnt/exportfs/N` per attach), or from a channel that
  is already sealed (cpusrv).
- The tree is given by `-r dir` or `-s`. Otherwise it is read from the
  conversation and answered `OK`. That is the shape cpu.c uses:
  `exportfs -m msize` with the tree `/` NUL-terminated, then 9P with no
  `impo` preamble.
- An `impo nofilter clear` preamble is accepted. `aan`, `ssl` and `tls`
  are refused.
- Refused flags:
  - `-a`, `-A`, `-B`: auth, aan announce, dial-back.
  - `-e`, `-k`, `-N`: these only modify auth.
- On r9 the system calls are the raw ones (`raw.rs` included by path, as
  sdtest does), so a wstat record and a directory's bytes pass through
  untouched.

## How it relates to the kernel exportfs

- `port/src/exportfs.rs` is the network responder: 9P2000.aead,
  Noise_IKpsk2 through factotum, MeshCert, Roaring CRL and RBAC.
- Its live tree is `RootVfs`, the boot paqfs root
  (`port/src/mesh.rs:1246-1257`).
- The userland exportfs never listens or dials, and never authenticates.
  It adds no export path that bypasses the domain.

## cpu /mnt/term

The cpu agent execs `/bin/exportfs -m <msize>` with the sealed channel on
fd 0, inside cpusrv's bridge (`docs/cpusrv-r9cpu-daemon-design.md:20`,
`:43-47`). exportfs reads the tree, writes `OK` and serves. The mount side
is the cpusrv child's `#|` pipe, which is DEV_PIPE and not marked legacy.

Staged names:
- `/amd64/bin/exportfs` and `/amd64/bin/hexportfs` in the auth, cpu and
  services images.
- In the cpu image, the agent must make `/bin/exportfs` resolve, or exec
  `/amd64/bin/exportfs`.

## import, later: over the mesh, not tcp!17007

Harvey's import dials `tcp!host!exportfs` (17007), runs p9any through
auth_proxy, writes the tree, reads `OK`, writes `impo`, optionally pushes
devssl, and mounts the conversation. Under mesh-only none of that
transport survives. A mesh import would:

1. Mount the peer's kernel responder over `/net/mesh` or tcp with the
   9P2000.aead dialect: devmnt's `Dialect::Aead` (`port/src/devmnt.rs:762`).
   Identity, CRL and RBAC are then the domain's. This is already
   `mount -A`-shaped kernel work, not a userland client.
2. For a userland subtree of the remote (not the boot root), have the
   remote side run this exportfs inside an already-authenticated session.
   This is the cpusrv pattern: an AEAD bridge pumping a `#|` pipe, with
   `exportfs -r <tree>` on the far end. The import client is then the mesh
   mount plus the tree/OK exchange, with no auth of its own.
3. Drop `-E ssl`, `-p` (aan), `-B` and p9sk2/`-o`. `-s srvname` and the
   `-a/-b/-c/-C` mount flags stay.

Open questions for the owner:
- Does the kernel responder grow an aname that routes to a per-session
  userland exportfs (as `aname == "/mnt/cpu"` routes to cpusrv,
  `docs/cpusrv-r9cpu-daemon-design.md:18`)?
- Or does import always go through cpusrv?
- newns `import` (`init/src/newns.rs:302-310`) should follow whichever is
  chosen.

## srvfs

Harvey's srvfs (`cmd/srvfs.c`) execs exportfs (`-e`, default
`/bin/exportfs`) on a pipe with `-d`, `-R` and `-P`, names the tree on the
pipe, reads `OK`, and posts the other end at `-p perm` (0600). fstools
srvfs does the same (feat/srvfs-himport), staged as `/amd64/bin/hsrvfs`.
