# IS-5 and K-L2: per-login identity and live ARM64 handoff

## Reviewed contract

- `7bec58c3`: [R9LOGIN3](../../crypto/src/identity/login.rs) uses the 128-byte header in [the wire contract](IDENTITY-WIRE.md#7-policy-and-session-boundaries), followed by the full `R9CRED02` and canonical effective `R9IDSET1`. The effective set is committed under the policy domain. The largest block is 197,264 bytes, counted inside the 1,048,552-byte snapshot ceiling. The decoder only establishes framing and consistency.
- `79af7a49` and `b2153ac5`: [approved 20-file kernel diff](IS5-KL2-kernel.diff), SHA-256 `1f06aa2986a40471039165a553365bb6d044c45f3ac17699e75dbeb3a78d936e`. A protected Factotum issues a fresh 128-bit SID after checking the local key, witnessed policy, signed user mapping and CPU membership. The kernel compares the executable backing to the boot image's Factotum, requires the private and no-legacy flags and an unbound hostowner, and binds the posted identity block to a one-use capability. It stores the immutable bundle once per login, not once per child. A name or SID by itself grants nothing.
- `8e817aa9` and `e5ee92cb`: [approved 6-file kernel restore diff](IS5-RESTORE-kernel.diff), SHA-256 `550ea08b903cdbc9ca08c902585b5e1415248d8f61da8a87a512307e3564e94d`. Explicit `migd --send-v3` and `--receive-v3` use the protected profile and a sealed peer channel. The previous `migd --serve` simulation is separate and is not used as migration evidence.

## Login and lifecycle

The isolated launcher supplies exactly the 32-byte profile secret and 32-byte PSK on a private pipe with EOF to `factotum login-v3 /profile /command [args...]`. The launcher is responsible for independently protected profile paths. The grant includes the verified issuer and serial, full UID, optional parent reference, policy domain, membership digest and SID. `#c/principal` is read-only. Ordinary capuse cannot replace a binding. Dropping to `none` retains revocation accountability and disallows migration. The kernel propagates membership across fork and exec and removes members on exit.

`session` is a Factotum executable alias. `session list` reads `#¤/sessions`. `session detach` drops the current presentation. `session attach -w SID` and `session attach -f SID` use the current listing generation. An outdated generation cannot undo a subsequent attachment. `session logout` derives the caller's own login; there is no caller-provided logout SID. Administrative `#¤/revoke` accepts `dom=... uid=...` or `dom=... issuer=... serial=...`, including revocation through a delegated parent. The supervisor's own UID sweep is not used as a substitute for single-login logout.

## Live cutover

The new backend targets **one single-threaded ARM64 register-only job**, [migsum](../../sys/src/libstd_r9/examples/migsum/src/main.rs). The running job continuously computes a triangular checksum. It needs no pointers, open files, mutable address space or incoming privileged register state in its loop. Other CPU architectures and general processes with stacks, heaps and open files need distinct restore support.

1. The source and destination run separate kernels on a private QEMU stream link. Both use an explicit `migration` profile. The destination requires signed `migrate` and `cpu_access` membership. A fresh Noise exchange binds the exact peer credential and sealed transcript to this connection.
2. A freezes the live child via `#p/PID/ctl`, reads the kernel v3 `snap`, checks the login against its own principal, and transfers the image digest, identity readback and snapshot. B checks the image, peer, nested signatures, validity floor, revocation, mapped name, SID and recomputed membership. The destination Factotum holds a short-lived single-use permit bound to the exact snapshot. It burns the permit even on a failed install attempt.
3. After B reports prepared, A kills, thaws and reaps the source **before** commit. B rechecks the witnessed state, then uses a protected one-use post to start a detached job. The kernel restricts the continuation to the immutable `/bin/migsum` image and four validated instruction positions. It restores the count and sum, records the source count in a separate register and starts a local progress counter. No remote stack pointer, exception level or arbitrary return address is installed.
4. B freezes the resumed process, reads its new kernel snapshot and checks SID, inherited base, local delta and checksum, then thaws it. A verifies the sealed progress acknowledgement. The source supervisor lives in the source login. B stops and reaps its job on loss of authenticated heartbeats, changed witness, logout or revocation. The five-second heartbeat lease fails closed; the protocol favors no double execution over automatic recovery from failure after A has retired its job.

## Persistent rio

`edbb0b89` integrates the [approved view channel](IS5-VIEW-kernel.diff), SHA-256 `1b5c013ee4725028314f19de9494459395823785480a6a228ce455950161b834`. `db9de721` supplies `rio --persistent` (a login that detaches its virtual desktop), `rio --seat` (the physical viewer) and the `session` alias. Start these in separate authenticated logins for the same domain and user. The viewer owns the published draw image: remote rio draws into its private named attachment. Importing a guest-owned image into the viewer would send flushes to the wrong framebuffer. `#¤/view` allows one compositor per login and scopes the offer, readiness and bounded input queue to a generation. Detach or owner exit clears the link. Ctrl-] detaches the focused guest. A windowed attachment has a red close control. Detaching the physical seat blanks it.

The graphics guest used the desktop kernel with a disposable serial login image (`target/gates/native-view6/run.AJyaSd/`). In a 768×576 window it set a shell variable and ran `session detach`. After full-screen reattachment at 1024×768 it read the same variable, detached again, and ran a command in the original shell. The gate rejects identical scanouts or window chrome outside the nested view and requires both compositors reaped on revocation. The kernel suite passed 1,248 tests, four ignored. The x64 `dev_exec`/`dev_cap` check passed. The normal desktop launcher does not select these modes by default.

## Evidence

The combined ARM64 HVF acceptance run on `db9de721` (`target/gates/is4-live/run.j6QhHD/`, `target/kl2-combined-all.log`) passed all enabled legs in a single invocation using the previously assembled bootfs stage with rebuilt test and service binaries. It checked native read and revocation, process and cold restart, independent SID lifetimes, two guest-to-guest transfers (logout 2,100,342,938 → 6,778,560,945; domain revoke 2,005,726,949 → 6,337,784,544), and three distinct graphical scanouts. The original shell regained control and both compositors were reaped.

The ARM64 kernel quick pass on `db9de721` built a fresh bootfs in a separate checkout, reused the same assembly across five runs, and passed tier-1 on both HVF and TCG plus smoke, network smoke and CPU on HVF (`target/gates/kl2-quick/`). The architecture Clippy checks passed for `virtshell` and `q35cpu`.

The ARM64 HVF run at `e5ee92cb` (`target/gates/is4-live/run.Rz9A48/`, `target/kl2-restore-all.log`) passed six single-guest boots and two fresh pairs. The first pair advanced 2,074,021,072 → 6,712,673,225, stopped the remote job on logout and kept a detached sibling alive. The second advanced 2,063,774,903 → 6,290,794,815 and reaped both source logins and the remote process on domain revocation. These are kernel process snapshots, not a simulated counter. The isolated review also passed 1,247 port tests (four ignored) and the x64 `dev_exec`/`dev_cap` cross-check.

```sh
R9_ACCEL=hvf R9_IS4_TCP=1 R9_IS4_DEPLOY=1 R9_IS4_NATIVE=1 \
  R9_IS5_SESSIONS=1 R9_IS5_MIGRATE=1 R9_IS5_VIEW=1 bash gates/mesh/is4-live-a64.sh
bash gates/mesh/is4-clients.sh
```

The host interop gate drives the desktop session and Android Rust FFI against the CPU profile with a real Factotum RPC engine and synthetic terminal host. It does not claim graphical Android device testing. The [v3 vectors](../../crypto/tests/identity_envelopes/v2.rs) independently construct the login header across the group set corpus. [Destination tests](../../sys/src/libstd_r9/examples/cpusrv/src/e2e/admission/public.rs) reject altered bytes, replay, a closed or wrong SID, the wrong key, an ordinary CPU profile and revocation of the credential's parent between grant and install.

## CRL measurement

`cargo build --locked -p crypto --example is5_crl`, then `/usr/bin/time -l target/debug/examples/is5_crl sparse` and `dense` on arm64 Darwin, optimized dev profile. Each case signs 8,192 user IDs and 8,192 issuer-local serials across the 32-bit boundary, then checks 24,577 positive and negative lookups. These are single samples; maximum RSS includes setup, signing, the input and the decoder.

| Shape | Signed bytes | Verify | Lookups | Process peak RSS |
|---|---:|---:|---:|---:|
| Sparse | 295,168 | 896.792 µs | 219.709 µs | 3,899,392 B |
| Dense | 336 | 36.917 µs | 84.834 µs | 2,392,064 B |
