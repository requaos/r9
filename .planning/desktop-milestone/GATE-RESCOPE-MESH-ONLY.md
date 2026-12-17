# Gate rescope: mesh-only (2026-12-16)

Owner decision "MESH-ONLY": the mesh domain authority (domctl CA, MeshCerts and the
Roaring CRL; factotum Noise_IKpsk2 / 9P2000.aead) is the only identity authority. There
are no Harvey authsrv, keyfs, p9cr, cram or PAK ports. `cpu` is cpusrv over Noise.
exportfs is used only locally or inside a channel.

This file classifies each gate leg that assumed Harvey auth:

- KEEP: mesh-native or auth-independent.
- RETIRE: the leg tests Harvey ticket auth.
- REPLACE: the user-visible capability still needs a check.

None of this has run live. QEMU was not available (another process owns the slot).

## Table

| Gate | Leg | Old assertion | Disposition | New assertion | Status |
|---|---|---|---|---|---|
| boot-r9-auth-x64 (`nix/gates/smoke-r9-auth-x64.sh`, `gates/x86_64/smoke-r9-auth.expect`, `auth-sweep.rc`, `auth-termrc`, `amd64/auth.toml`) | D-02 pairing | `authdom: PAIRED` (sha1 of /adm/nvram, keys, ndb-auth) | RETIRE | — | removed |
| | keyfs | `AUTH-OK keyfs` (keysread, /mnt/keys) | REPLACE | B's MeshCert verified in-guest: `domctl inspect file=/tmp/b.crt dom=mesh ca_pub=…` → `cert dom=mesh serial=2 uid=…` (stage `B-cert-inspect`) | written, not run |
| | loopback | `AUTH-LOOPBACK-UP` | REPLACE | stream L2 link, `ipconfig ether … 169.254.9.x` (stage `A-net`/`B-net`) | written, not run |
| | authsrv listen | `AUTH-OK authsrv-listen` (listen1 tcp!*!567) | REPLACE | A: `echo export 564 factotum factotum/rpc mesh>'#m/ctl'` → `mesh: announce ok` (stage `A-announce`) | written, not run |
| | secstored | `AUTH-OK secstored` (5356 announce) | RETIRE | — (H20.6: secstored fails closed without PAK) | removed |
| | cs authdom | `AUTH-OK cs` (`!authdom=… auth=*`) | RETIRE | — (no ticket server to locate) | removed |
| | factotum key | `AUTH-OK factotum` (p9sk1 key readback) | REPLACE | `mesh_ca` + `mesh_id` + `mesh_peer` (+ `mesh_crl`) feed; keyring readback count equals feed lines (`load_feed`) | written, not run |
| | p9sk1 | `AUTH-OK p9sk1-norbert` (auth/debug) | REPLACE | B mounts A over noise_ik and execs `/mnt/amd64/bin/rhello` → `hello from std on r9` (stages `B-mounted`, `B-hello`, bulkpage exec/fault) | written, not run |
| | speaksfor / speaksfor-deny | `authprobe: SPEAKSFOR-OK` / `-DENIED sys` | REPLACE | negative control is CRL revocation: `R9_MESH_EXPECT=refused` revokes B's serial in A's CRL, so A logs `mesh: bootstrap refused` and B never execs | written, not run (not in CI) |
| | secuser + secstore round trip | `AUTH-OK secuser`, `AUTH-OK secstore-roundtrip` | RETIRE | — (PAK; H20.6) | removed |
| | hostfwd 5670 | 127.0.0.1:5670 listening | RETIRE | — | removed |
| smoke-r9-x64 cpu leg (`smoke-r9.expect`, cpurc) | PAIR-OK | domain manifest sha1s | RETIRE | — (cpu image no longer bakes /adm/keys, /adm/nvram, domain.manifest, /lib/ndb/auth, /boot/authid-creds.txt; the ndb authdom row is stripped) | done |
| | ETHER-OK | slirp ipconfig | KEEP | unchanged (no longer gated on pairing) | done |
| | KEYFS-OK | hmntgen + hkeyfs (the `cpu-keyfs-ok` wedge, H11/H12) | RETIRE | — | removed |
| | AUTHSRV-LISTEN | `listen1 -t tcp!*!567 authsrv -d` | RETIRE | — | removed |
| | FACTOTUM-OK | p9sk1 server key from authid-creds | REPLACE | `hfactotum -s factotum`; /mnt/factotum/ctl appears (no key at boot) | done, not run |
| | LISTEN-17010 | `aux/listen -t /bin/service tcp` → `cpu -R` | REPLACE | `cpurc: CPUSRV-LISTEN` (tcp 17010 announce by `cpu serve addr=0.0.0.0:17010 dom=$meshdom`) plus post-pass `cpusrv: bootstrap listener on 0.0.0.0:17010` | done, not run |
| | hostfwd 17010 / 5670 | both listening | KEEP 17010, RETIRE 5670 | `hostfwd_stage 17010` only | done |
| drawterm-gate-x64 (`drawterm-gate-x64.sh`, `drawterm-gate.expect`), r9-drawterm app (`drawterm-x64.sh`), `cargo xtask gate` quick tier, CI `quick-gate-tcg` | p9any → p9sk1 → rc4 session, rio / control-noG / force-no-rio legs | drawterm prompt, shell marker, `tr-ok`, rio serving | REPLACE | `boot-r9-cpu-session-x64` (`nix/gates/cpu-session-x64.sh`, `gates/mesh/cpu-session-{a,b}.expect`). A is the cpu image with init -c, running cpusrv; B is a terminal. B runs `cpu -h 10.0.2.15 -c 'echo CPU-SESSION-'^ok` → `CPU-SESSION-ok`, and A logs `cpusrv: authenticated uid=1001 serial=2` | **GUARDED: exits 77 `GATE-SKIP`** until cpusrv's usage names `-h <host>` (Phases 2-3); `R9_CPU_SESSION_FORCE=1` overrides. The quick tier now returns `GATE-RETIRED quick` |
| cpu-bringup.expect (manual driver) | cpurc ladder + tcp17010 bake checks | old ladder | RETIRE | the smoke cpu leg is the one driver | deleted |
| services-r9-x64 (`services-sweep.rc`, `services-r9.expect`, wrapper) | mntgen, cs, dns, srv, listen, factotum (proto=pass) | SVC-OK … | KEEP | unchanged | done |
| | exportfs | `hsrv -n -e 'hexportfs -r /boot'` + cmp | KEEP (local use) | unchanged. **Conflict:** H20.4 (integ/h20-wave1) unstages `hexportfs`, so this leg reds after that merge unless feat/h20-exportfs-import lands first | open |
| | keyfs | write-back-on-create under /mnt/keys | RETIRE | — | removed |
| | authsrv | tcp9902 connect-accept | RETIRE | — (the `SVC-SKIP authsrv` arm is gone too) | removed |
| | himport staging | nettools' one-file `import` stub staged as `/amd64/bin/himport` | RETIRE (staging) | no gate leg uses it; dropped on feat/srvfs-himport; nettools `import` is in multicall's STUBS until mesh import's remote side is decided | done |
| tier1-r9-x64 | factotum T1 | proto=pass ctl round trip | KEEP | unchanged | — |
| std-r9 (factotumtest) | checks 5–9, 12 | p9any/p9sk1 over TCP authsrv, v2 client, … | REPLACE | noise_ik / caphash checks (per the legacy-auth fence branch, factotumtest now runs its own factotum with `-L`) | **not done here.** It belongs with the fence branch (worktree-agent-a831165962fa27d9e) to avoid a conflict |
| boot-r9-cpu (arm64 cpurc) | shebang/stat/cap/remove/ssl | — | KEEP | auth-independent | — |
| mesh-two-vm-x64 (slirp, unauthenticated export) | mount + exec | — | KEEP | dev venue; the certified x64 path is now boot-r9-auth-x64 | — |
| arm64 desktop images | `/adm/desktop.auth` (fbcons glenda:glenda) | local console credential | KEEP for now (flag) | not a domain identity, so it is outside this rescope. It should become a factotum/mesh user key (H20.6 class) | open |
| all amd64 images | `/bin/service/tcp17010` + `/rc/bin/service/tcp17010` (`#!/amd64/bin/cpu -R`) | staged service file | RETIRE | removed from all 12 manifests and the std_upstream fixture map | done |

## Files

- Retired: `gates/x86_64/{smoke-r9-auth,drawterm-gate,cpu-bringup}.expect`, `nix/gates/{drawterm-gate-x64,drawterm-x64}.sh`, `xtask/fixtures/root/build/x86_64/{auth-sweep.rc,auth-termrc,secstore-obj.txt,root-tree/bin/service/tcp17010}`, `xtask/manifests/amd64/auth.toml`, the flake apps `drawterm-gate-x64` and `drawterm`, devshell drawterm, and the CI job `quick-gate-tcg`.
- Rewritten: `nix/gates/smoke-r9-auth-x64.sh` (same app and output dir; now x64 certified mesh over stream L2, reusing `gates/mesh/two-vm-l2-{a,b}.expect`). The driver stage lines are relayed as `smoke-r9-auth-x64: stage ok — A-…/B-…` so the H16 comparator parses them. `rc/bin/cpurc` (x86_64).
- New: `nix/gates/cpu-session-x64.sh`, `gates/mesh/cpu-session-{a,b}.expect`, `load_file` in `two-vm-l2-common.tcl`, and the optional `cert-inspect` stage in `two-vm-l2-b.expect` (only when `R9_CERT_HEX` is set, so the arm64 gates are unchanged).
- xtask: `gate.rs` drops the quick tier (drawterm driver, creds/pwfile, tree digest, serial checks) and `drawterm-gate-x64` from the full tier. `main.rs` drops `BuildStep::for_gate`, `--force-no-rio` and `--serial-check`. Test lists no longer name the `auth` image. The run-witness.sh full-tier map is synced.
- H16: `.planning/desktop-milestone/gate-rescope-h16.patch` applies on worktree-agent-a63ffaef5f4b7a439. It adds a `MESH-ONLY` fixes flag (no `auth-sweep.rc` in the tree), the `MESH-ONLY-auth` and `MESH-ONLY-smoke` expected shifts, and a `mesh:` guest-failure marker.

## Conflicts and coordination

- **Legacy-auth fence branch** (worktree-agent-a831165962fa27d9e, `AUTH-LEGACY-FENCE.md`): it opts `amd64/auth` and `amd64/cpu` into `legacy_auth = true` to carry /adm/keys and /adm/nvram. This branch deletes `auth.toml` and drops /adm/keys and /adm/nvram from `cpu.toml`, so neither image needs the opt-in. On merge, drop the fence's `legacy_auth` lines for those two manifests; no amd64 image then carries legacy key files. Its finding that any surviving p9sk1 handshake needs `hfactotum -L` does not apply: no gate here speaks p9sk1.
- **H20.4** (integ/h20-wave1) edits `auth.toml` (now deleted: take the deletion), `cpu.toml` and `services.toml` in other hunks. It also unstages `hexportfs`, which the services exportfs leg needs (see the table).
- **H20.6**: secstored fails closed, which is consistent with retiring the secstore legs.
- **cpusrv Phases 2-3** (another agent): `boot-r9-cpu-session-x64` needs three things from that work:
  1. `cpu -h <host> [-c cmd]` on the cpu image at `/amd64/bin/cpu`, reachable at the default port 17010. `R9_CPU_CMD` overrides the typed line.
  2. The usage text naming `-h <host>`, which lifts the guard.
  3. cpusrv still printing `cpusrv: authenticated uid=… serial=…`.

  cpurc serves `dom=$meshdom` (default `mesh`).
- Follow-ups not done: the `authdomain` generator in xtask and `nix/authdomain-gen` no longer have a manifest consumer and can be retired. So can `R9_AUTHDOMAIN_GEN` in the tier1, churn and services apps, and the 5670→567 hostfwd in the pinned netdev TOML (net-smoke and net-doctor still assert it).

## Live re-runs needed (expected outcomes)

| Gate | Expected |
|---|---|
| `env R9_ACCEL=tcg nix run .#boot-r9-auth-x64` | PASS: A announce, B keyring 4/4, cert-inspect, mount, bulkpage exec, rhello. First x64 run of the certified halves, so the first risks are x64 chain differences (ramfs, echo -n pacing) |
| `env R9_ACCEL=tcg R9_MESH_EXPECT=refused nix run .#boot-r9-auth-x64` | PASS: A logs `mesh: bootstrap refused`, and B has no rhello and no local factotum refusal |
| `env R9_SMP=1 R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | the chain leg as before. The cpu leg should reach ETHER-OK, FACTOTUM-OK, CPUSRV-LISTEN and DONE, plus the cpusrv listener line. The keyfs/hmntgen wedge (H11/H12) cannot recur because the leg no longer runs mntgen. Risk: std `TcpListener::bind("0.0.0.0:17010")` on r9 x64 |
| `env R9_ACCEL=tcg nix run .#boot-r9-services-x64` | 7 SVC-OK subjects. After H20.4 merges, exportfs/srv FAIL until exportfs is restaged |
| `nix run .#boot-r9-cpu-session-x64` | exit 77 GATE-SKIP now; PASS once Phases 2-3 land |
| `cargo xtask gate --full` (x64) | 9 apps (drawterm-gate-x64 removed) |
