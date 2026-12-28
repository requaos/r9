# WP4 canonical Noise/transport/mount/migration — planned disjoint groups

Blocked until WP2 and WP3 exit gates pass. All agents read contract and
`.planning/wp0/wp1-crypto-consumers.md`, final WP2/WP3 APIs, and own only listed files.

- A: crypto Noise root/grant — `crypto/src/noise_ik.rs`, `crypto/src/noise_ik/**`,
  `crypto/tests/noise_ik.rs`. Promote improved `v2` API to `crypto::noise_ik` root, keep
  shared Dh/X/SymmetricState/AEAD helpers, delete legacy fixed Msg1/Msg2/ClientAuthPayload/
  CapGrant/r9mesh1/r9mesh2 and `pub mod v2`; canonical `R9GRANT\0` + `r9 mesh grant\0`;
  regenerate Msg1/Msg2/Done vectors/bounds/tests; checked max sizes.
- B: identity transport framing — `sys/src/lib/r9-identity-transport/**`; canonical grant/
  credential magics/bounds, ServerDone parsing, framing tests, bounded fragments; keep 4096
  RPC boundary/4000 payload.
- C: Factotum canonical RPC/resident profiles — `sys/src/libstd_r9/examples/factotum/src/`
  `proto/{mod,noise_ik*,mesh_beacon excluded},rpc.rs,fs.rs,main.rs,login.rs,supervise.rs,`
  `crlview.rs,meshkey.rs,lib.rs,tests` (exclude vault* owned WP2, migration.rs owned F,
  mesh_beacon.rs owned WP5); rename `start2`→canonical, `noise_ik_v2`→canonical module,
  resident protected profiles default (`--profile`), remove `factotum -2`, canonical
  grant/credential/peer rechecks, segmented RPC both directions, shared token agreement.
- D: meshsession + cpusrv — `sys/src/libstd_r9/examples/meshsession/**`,
  `sys/src/libstd_r9/examples/cpusrv/**`; canonical raw transport `r9mesh\0\0` with u32
  lengths, 9P auth stream, segmented transport, canonical grants/credentials/CRL/RBAC,
  `serve`/`session` canonical (remove `-v2`), parity paths, tests/e2e fixtures.
- E: kernel mount/export/aead/RBAC integration — `port/src/{mesh.rs,mesh/**,exportfs.rs,`
  `exportfs/**,aead_loop/**,devmnt.rs,forward.rs,reclaim_batch.rs}` and matching port tests;
  run after WP3 consumer migration; remove legacy fixed Noise/CapGrant/MeshCert/CRL and
  `export-v2`/`mount-v2`; canonical certified mount/export with unified RBAC/quota and
  required operation parity; remove fixed `SEAM_SECRET`; tests.
- F: identity-bearing migration — `port/src/{migration_wire.rs,proc_mig.rs,proc_mig/**,`
  `devproc.rs,principal.rs,principal/**}`, `aarch64/src/proc_mig.rs`,
  `x86_64/src/proc_mig.rs`, `sys/src/libstd_r9/examples/factotum/src/migration.rs`,
  `sys/src/libstd_r9/examples/migd/**`, `is4live/**` (canonical `R9PSNAP\0` + mandatory
  `R9LOGIN\0` block, reject anonymous/old/v1/v2/v3/consumed/closed; target current policy/
  live checks; tests).
- G: terminal/Android consumers + remote exec — `tools/r9term/crates/r9term-proto/src/`
  `{handshake.rs}`, `r9term-desktop/src/session.rs`, `r9term-android-ffi/src/session.rs`,
  `sys/src/libstd_r9/examples/nettools/src/remote/exec.rs` (+ tests); canonical root Noise/
  grant/segmented transport in enrolled sessions; `--profile` options only; port or report
  `rx`/`rexexec` decision; tests. (Coordinates with A/B/C/D/E APIs; no wire invention.)
