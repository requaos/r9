# Login step 10: user namespaces mount over the mesh with the user's key

Branch `feat/login-step10`: `integ/wave3` (MAEAD) merged with
`feat/mesh-session-followups` (login steps 2-5, meshsession CRL/epoch).
Host-tested only. No QEMU or `nix run .#boot-*` gate was run.

## Line syntax

`mount [-abcC] -k keyspec source mtpt [aname]` in a namespace file is a
sealed 9P2000.aead mount (`MAEAD`). It reuses Harvey `mount(1)`'s `-k`, as
r9's `mount` tool already does. Harvey's `newns.c` has no `-k`; its
`famount` always tries p9any first.

- `keyspec` takes only `dom=<d>` (else `$dom`) and `node=<hex>`.
- `source` is either a file (`/srv/x`, `/net/tcp/N/data`, `#s/...`) or a
  dial string `tcp!host[!port]` (`net!` also works; the default port is
  564, `9fs`). newns dials the dial string itself.
- `node=` omitted: with a dial string, the node comes from
  `meshsession::peers::lookup_node` over `/n/dom/<dom>`. A file source
  needs `node=`.
- The spec handed to the kernel is `dom=<d> node=<n> [aname=<a>]`.
- Plain lines (no `-k`, or `-n`) work as before for files. A plain line
  whose source is a dial string is refused ("plain 9P over the network is
  refused").
- `-n` together with `-k` is refused.

## Ordering guarantee (whose key mounts)

The kernel's MAEAD opens `/mnt/factotum/rpc` in the caller's name space.
Harvey's newns opens that file before its `rfork(RFCNAMEG)` ("later is
impossible"). r9 uses `$factotum` instead: the session factotum's `/srv`
post.

1. `newns` reads `$factotum` and opens the post **before** the rfork
   (`hold_factotum`).
2. Before the first `-k` line, the held factotum is mounted `-b` on
   `/mnt`. It is mounted again before the next `-k` line if any line since
   then could cover it. That is any non-`-a` bind or mount at `/`, `/mnt`
   or `/mnt/...`, an unmount there, or `clear`.
3. At the end of a `newns` the held factotum is mounted if it is not
   already, so the session keeps the user's factotum. This was login.c's
   remount, which the RFCNAMEG used to undo.
4. A `newns` without `$factotum` refuses `-k` lines ("no session
   factotum"). So init, cpusrv, rexexec and listen never mount with the
   machine key by accident. `LiveNamespace` (the remote-session builders)
   declines `$factotum` outright; only `SessionNamespace` (`auxtools
   newns`) takes it. An `addns` without `$factotum` uses the caller's own
   `/mnt/factotum`, as Harvey's addns does.

Who sets `$factotum`:
- **auth/login** sets `factotum=/srv/factotum.<user>.<pid>` for `auxtools
  newns /bin/rc -li` (`login::session_env`).
- **termrc** sets `factotum=/srv/factotum` (the boot factotum, which holds
  the user key after fbcons). It does so only after `cpusrv` and `plumber`
  have started, so they do not inherit it.

factotum: a `noise_ik role=client` start now prefers a `mesh_id` tagged
`user=` (login tags the unlocked key that way) over an untagged machine
key in the same factotum.

## Each sealed line, in order

1. Parse the key spec and the source.
2. Session factotum ready (as above).
3. `mesh_admit(dom)`: `LiveCrl::for_domain(dom, /mnt/factotum/ctl)` then
   `admit_new()`. `for_domain` now reads factotum's
   `mesh_crl path=` (the desktop's `/adm/mesh/revoked.roar`) before falling
   back to `/n/dom/<dom>/revoked.roar`.
4. `node=`, or the peers lookup.
5. Dial (`TcpStream`, which gives a `/net/tcp/N/data` ORDWR fd) or open,
   then `mount(fd, -1, mtpt, flags|MAEAD, spec)`.

If any step refuses, the line is skipped and the file goes on. A stale CRL
gives `mesh dial refused: Eperm: ...`. An unlisted node gives `no
certified mesh node`. A revoked or unlisted user is refused by the server
through the kernel. None of these falls back to a plain mount. These
refusals are `Report::warnings` (also in `errors`), and `auxtools newns`
prints them even without `-d`.

The donor's newns reads no per-user file. A namespace file can include
one, `. /usr/$user/lib/namespace.mesh`; a missing include is skipped.

## Desktop fixture (inert unless configured)

- `/lib/namespace.mesh` (`xtask/fixtures/desktop/namespace.mesh`):
  ```
  mount -k dom=$dom tcp!$meshfs!564 /n/fs
  bind -b /n/fs/usr/$user /usr/$user
  . /usr/$user/lib/namespace.mesh
  ```
- termrc runs `exec auxtools newns -a -n /lib/namespace.mesh rio` only
  when `$meshfs` is set (bootargs `meshfs=<host> [dom=<d>]`; `dom`
  defaults to `r9`). Otherwise it runs `exec rio` as before.
- The manifest adds `/n/fs`. `gen.py` has regenerated the evidence termrc
  and manifest (`--check` clean).
- A CPU image would include the file from `/lib/namespace` for auth/login
  sessions. No CPU image stages auth/login yet.

## Tests (host)

- `init` (37), `newns::tests`:
  - parsing of `-k`/`-n`;
  - dial string versus file;
  - the full session order (hold before the rfork, the factotum before
    the mesh line, then admit, node and sealed spec);
  - a remount after a `/mnt` bind;
  - the end-of-newns remount;
  - refusal without `$factotum`, and when it is declined;
  - addns using the caller's factotum;
  - `$dom`;
  - a stale CRL, an unknown node, a revoked server answer and an unlisted
    user each skip the line with no plain mount;
  - plain network lines refused;
  - bad key specs;
  - a post that will not open.
- `auxtools` newns (7): the `-d` tracer forwards the factotum, admit,
  node and sealed calls.
- `meshsession` (26): `for_domain_reads_the_crl_factotum_names`.
- `factotum` (56):
  - `factotum_noise_ik_client_prefers_the_logged_in_users_mesh_id`;
  - `the_console_session_names_its_factotum_for_newns`.
- `mount` (22), `cmdlib`, `cpusrv`, `nettools`, `fbcons`: unchanged and
  green.
- `cargo xtask test-user`: rc=0.
- `cargo test -p xtask`: green.
- `cargo xtask check`: rc=0.
- `audit_licenses.py`: PASS.
- `cargo xtask std` builds `init`, `mount`, `fbcons`, `auxtools` and
  `factotum` for aarch64 and x86-64.

A kernel MAEAD end-to-end run is not reused. Its harness is the kernel's
in-crate `aead_loop` loopback, which userspace tests cannot reach. The
mount syscall is faked at the `NamespaceOps` seam.

## Kernel needs

None. MAEAD's existing contract (`/mnt/factotum/rpc` opened in the
caller's name space at mount time) is what the ordering relies on.

Optional, unchanged from MOUNT-AEAD §5: `#p/N/ns` shows a sealed mount's
aname, not its key spec, so an `ns` replay of a session would print a plain
`mount` line.

## Not done

- Live legs:
  - desktop with `meshfs=` against a mesh-exporting fs node;
  - auth/login on a CPU image.
- The kernel exporter's aname semantics are not used. The stanza mounts
  the root and binds `usr/$user` from it.
