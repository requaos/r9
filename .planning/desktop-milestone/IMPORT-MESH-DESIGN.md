# import over the mesh: cpusrv's `/mnt/export` attach

Owner decisions, 2026-12-17. These supersede the "kernel responder route"
answer, which rested on a wrong description of how `/mnt/cpu` reaches
cpusrv. The kernel does no such routing: cpusrv is its own userland
`9P2000.aead` responder on 17010.

## Decisions

**ID-SCALE target (2026-12-17):** the mask interface described below is the pre-cutover
implementation. Replace it across `domctl`, `cpurc`, `termrc`, `cpusrv` and the CPU-session
fixtures. Resolve the signed directory's `import` name to a 64-bit GID, then check membership
in the caller's verified effective `ds/` set in the serving domain. A missing group, invalid
bundle or failed lookup disables exports. No fallback mask protocol. See [ID-SCALE](IDENTITY-SCALING.md).

1. **Route (A-cpusrv).** cpusrv accepts a second service, `Tauth` aname
   `/mnt/export`, next to `/mnt/cpu`. After its usual checks it runs
   `exportfs -r <tree>` per session, as the verified user, behind its
   sealed lanes. port/src is not changed.
2. **Trees.** Any tree in the verified user's namespace on the server.
   Normal permission checks apply, because exportfs runs as that user. The
   server can narrow every export with `export_patterns=<file>` (exportfs
   `-P`). The attach name is `/mnt/export<tree>`: `/mnt/export` is `/`,
   and `/mnt/export/usr/glenda` is `/usr/glenda`. `.`, `..` and empty
   elements are refused.
3. **Who.** The import group is its own gate: `cpusrv serve ...
   import_groups=<mask>`. cpu's `required_groups` does not count. Without
   `import_groups=`, nothing is exported. A principal with no user
   directory entry is refused. This is the interactive rule (factotum
   `need=user`, `derive_user`), the same as cpu.

## The server side (cpusrv session)

- Phase 1 is `meshsession::ninep::run_responder` over `SERVICE_ANAMES`
  (`/mnt/cpu`, `cpu`, `/mnt/export`). It is unchanged and gives:
  - noise_ik through factotum;
  - a stale CRL refusing the `Tauth`;
  - a revoked grant refused;
  - the user taken from the certificate and the directory.

  `Phase1Outcome` now carries the `Tauth` aname. The group gate comes
  next, per service: `session::service_gate`.
- The sealed session stays in generation 0. There is no role flip:
  requests flow from the importer to the server, as the gen-0 mux is
  keyed. The opening sealed `Tattach` must present the session capability
  (`EXT_CAP_TOKEN`). `ReverseTermSession` checks it, built on the gen-0
  mux.
- The namespace is set up as for cpu: `capuse` to the user when the
  daemon is the hostowner, then `newns(user)`. Here a failed newns refuses
  the import; cpu only warns. The tree is checked in that namespace. Then
  `RFNOLEGACY`, and `exportfs -r <tree> -m <msize-80> [-P file]` on a
  pipe. cpusrv sends exportfs its `Tversion` and forwards the opening
  attach.
- A refused attach gets a sealed `Rerror`, so the importer's mount fails
  with the reason:
  - `<tree>: does not exist`;
  - a tree that is not under `/mnt/export`, or not clean;
  - a malformed attach;
  - a revoked caller;
  - exportfs refusing the version.
- The pump is `pump::start_export_pump`, the cpu client's request relay
  with an admission check. Every frame each way is checked against the
  live CRL. `crl::watch` re-reads the CRL every `crl_poll`; a revocation
  zeroizes the keys and hangs the call up.
- **Resources:** one session process and one exportfs per connection,
  frames capped by `max_msize`. This is the same as cpu.
- **Teardown:** when either relay direction ends (the call closes, or the
  importer unmounts), exportfs is killed. The session then exits.

## The client side (`import` / `himport`, in the cpusrv crate)

- The dial and handshake are the cpu client's: `client::dial_mesh` over
  the `MeshDial` trait, which `cpu` and `import` now share. It covers the
  `-k` keyspec, `$dom`, the node lookup in `/n/dom/<dom>`, the stale-CRL
  check, and 17010 by default.
- **Mount (decided):** a userland relay, as cpu mounts `/mnt/term` today.
  cpu's server mounts a local pipe, and its `start_server_pump` seals the
  mount's 9P onto the call. devmnt's `MAEAD` dialect cannot be used
  instead. It speaks the kernel responder's framing, not cpusrv's
  r9term-proto mux and capability TLV, so it cannot talk to cpusrv.
  import reuses `start_server_pump` unchanged.
- **Detaching:**
  - import starts itself again as the relay (`--relay`), with the
    relay's end of a pipe on its fd 1.
  - The relay dials and does the handshake. It writes `OK` (or the error)
    on the pipe, then runs the pump.
  - import reads `OK`, posts `-s srvname` if asked, and mounts its end
    with the aname `/mnt/export<tree>`.
  - This is srvfs.c's shape: `OK` on the pipe, then post or mount.
  - The relay outlives import and ends when the mount or the call goes.
- **Flags:**
  - `-a -b -c -C` set the mount flags, `-s` posts, `-k` adds keyspec
    words, and `-d`/`-f` are ignored.
  - `-E clear` and `-e clear` are accepted. Other `-E` values (`ssl`,
    `tls`) and other `-e` values are refused.
  - `-A`, `-p` (aan), `-B`, `-o`, `-m` and `-k proto=p9any/p9sk1` are
    refused.
  - A dial string naming `exportfs` or 17007 is refused: plain-TCP
    exportfs is not served.
- **newns `import`:** runs `/bin/himport -s <name> system tree target`
  (or `/bin/import` where that is the r9 one), then mounts
  `/srv/<name>` with the line's flags and the export aname, and removes
  the post.

## Staging

- `/amd64/bin/himport` from `cpusrv.elf` in the services and cpu images (beside
  `hcpu` and `cpu`). Harvey's C `/amd64/bin/import` stays. The h-prefix shadow
  convention applies.
- `/arm64/bin/import` from `cpusrv.elf` in the desktop image, client
  only: no arm64 image stages exportfs, so an arm64 cpusrv cannot export.
- nettools' one-file `import` stub is deleted, so it is no longer in
  multicall's STUBS.
