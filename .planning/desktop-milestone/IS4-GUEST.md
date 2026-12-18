# IS-4 — protected publication and guest revocation

## How to run

From the repository dev shell, with one QEMU gate at a time:

```sh
R9_ACCEL=tcg bash gates/mesh/is4-live-a64.sh
R9_IS4_TCP=1 R9_ACCEL=hvf bash gates/mesh/is4-live-a64.sh
R9_IS4_DEPLOY=1 R9_IS4_TCP=1 R9_ACCEL=hvf bash gates/mesh/is4-live-a64.sh
R9_IS4_NATIVE=1 R9_IS4_DEPLOY=1 R9_IS4_TCP=1 R9_ACCEL=hvf bash gates/mesh/is4-live-a64.sh
bash gates/mesh/is4-clients.sh
```

On Apple Silicon, `R9_ACCEL=hvf` is also supported. The script builds the normal ARM64 bootfs, copies it into a fresh run directory and bakes a separate test-only image. `R9_KERNEL_PKG` and `R9_BOOTFS_STAGE` may select the kernel package and already assembled staging tree from an earlier gate. The default run root is `target/gates/is4-live/`. Retain all boot logs and the matching revision and kernel package. The isolated [is4live program](../../sys/src/libstd_r9/examples/is4live/src/main.rs) uses synthetic local Noise peers and is not a general-purpose server.

## What runs where

1. On the host, [provisioning](../../sys/src/libstd_r9/examples/is4live/src/provision.rs) signs the user, service node, user directory, policy and CRLs. It creates a publication cache and a separately locked [witness](IS4-PUBLICATION.md#independent-witness-and-protected-directories), signs the original checkpoint, revokes the exact wide leaf, advances the witness and reopens both stores. The domain and independent signing seeds stay on the host. The guest image includes public data and the initial receipt; the current receipt stays outside the image.
2. On the first guest boot, the [driver](../../gates/mesh/is4-live.expect) starts ramfs and the service exercise. The actual `cpusrv::admission::Live` library verifies signed publication state and performs two v2 Noise exchanges with fresh randomness for UID `9007199254740993`. CPU uses GID 64 and import uses GID `4294967297`. Each dispatches to a separate child over pipes and receives its reply. CPU stays active and import detaches.
3. Only after admission does the driver deliver the 407-byte signed update from the host in 13 prompt-paced chunks. The guest checks the signature and sequence, updates its test witness endpoint and invokes the live CRL event. Both registrations must disappear, each reader must reach EOF and further effects must be denied. Both workers must exit successfully and the supervisor must reap the original PIDs. A new handshake using the old client profile must fail admission.
4. A different guest PID reopens the witness endpoint and refuses the old cache. A new QEMU boot starts with empty ramfs; the host supplies the latest receipt again. Both restart legs must load the new publication, refuse both revoked logins and exit cleanly. Process restart exercises the guest endpoint; cold restart exercises recovery from the external witness rather than persistence of ramfs.

## Installed service exercise (`R9_IS4_DEPLOY=1`)

The [guest supervisor](../../sys/src/libstd_r9/examples/is4live/src/deploy.rs) adds two boots. Both use `-nic none` and loopback only. The synthetic custodian mounts each private `factotum -2` before switching to `ada`: local 9P mounts currently attach as `glenda`. The seat verifies the user changed and the hostowner did not. The agent is never posted. A test-only `/lib/namespace` line remounts the guest's public ramfs across `newns`; the initial boot precedes this posting and can log `is4-state` missing. This shared test transport is not an independently protected production mount. Authority and witness signing remain outside the guest.

Boot 3 launches `/bin/cpusrv serve-v2` and the `/bin/cpu` client on port 17010, requires the remote command marker and a successful client exit, then stops and reaps the listener. A second real listener on 17011 serves `/usr/ada` via `/bin/exportfs`. A guest protocol client requires sealed errors for another user and tree, then attaches, walks, opens and reads `probe`. It holds the connection idle until the driver supplies the signed update. The client must see EOF and a new connection must receive an explicit server refusal, not a local RPC or dial error. The supervisor reaps the listener, starts a new agent and listener on the same port, and repeats the refusal and teardown.

Boot 4 restores the latest receipt from the host before starting the import listener in a fresh guest. The client deliberately retains the original valid publication and original credential. The restarted server must refuse it and be reaped. The prior worker-backed checks still exercise active and detached registrations separately.

## Evidence and boundaries

The five-boot run `target/gates/is4-live/run.AEdnAS` (`target/is4-native-integrated2.log`, ARM64 HVF kernel `a52a3ab1`) passed with 5,000 extra granted GIDs outside the local allowlist. Boot 5 used `#m/ctl` over loopback, mounted only `/usr/ada`, read `probe`, rejected an out-of-tree read, then stopped the export on the changed witness and rejected a second read. A clunk on the closed channel can log `client seal failed` during teardown.

`is4-clients.sh` tests the desktop session and Android FFI runtime on a Unix host. The two clients open a private raw PTY backed by the real segmented Factotum RPC implementation, connect to the loopback cpusrv admission and sealed clone code, serve console I/O and disconnect on witnessed revocation. The shell and namespace use the host test fixture. This covers the Rust client paths, not a managed Android device or graphical presentation.

The four-boot ARM64 HVF gate passed on kernel `5fe2ee40` (`target/gates/is4-live/run.xDSyZw/`, `target/is4-four-boots.log`). Boots 1–2 passed mounted TCP, worker revocation and both recovery checks. Boot 3 printed `is4-remote-cpu-ok`, rejected the other user and tree, read the sealed export and reported idle EOF after publication. The live and restarted import listeners both returned the protocol refusal. The supervisor reaped CPU PID 21 and import PIDs 53 and 96. Boot 4 refused the revoked client on a new listener and reaped PID 22. The CPU client now distinguishes cleanup of its own exportfs helper after clean inbound EOF from a helper that failed independently. All 57 host cpusrv tests passed.

The ARM64 TCG two-boot gate at `95900b43` passed using the isolated bootfs (`target/gates/is4-live/run.7VayVt/`). Guest PID 10 admitted both services and reported `revoked active=1 detached=1 EOF=2 denied=2`. PID 11 and a second boot rejected the stale cache and the revoked identity. The host checked the associated signatures, separate state and restart floors. The expiry route CLI and signed acknowledgement path are exercised separately by the host `enrollsrv` suite.

The worker-backed TCG run (`target/gates/is4-live/run.ZjTUhZ/`, `target/is4-worker-tcg.log`) passed with the same signed-update sequence. Supervisor PID 10 observed CPU worker 12 and import worker 14 stop with successful exit statuses. Both post-revocation dispatches were denied. Restarted PID 15 and a cold-boot PID 10 each rejected the stale cache and both revoked logins. The worker-enabled `is4live` executable also cross-built for x86-64.

`3e14886b` adds the optional TCP leg. In `target/gates/is4-live/run.WqZ36F/` (`target/is4-listener3.log`), the ARM64 HVF guest mounted a real `factotum -2` with a synthetic one-use input pipe. A new name group ran the agent and the listener together. With `-nic none`, the driver configured loopback, connected to `127.0.0.1:17010`, completed `r9mesh3` through the mounted RPC and verified the Noise reply. The test then ran the worker-backed revocation leg (supervisor 20, workers 22 and 24, restart 25 and cold-boot 10). Both boots passed. This tests the [listener's admission code](../../sys/src/libstd_r9/examples/cpusrv/src/admission/listener.rs), not a production address or a public account. Host tests cover the subsequent sealed terminal and import paths.

The test issuer, credentials and Noise fixture are isolated from ordinary images. These checks do not establish production custody, native guest-disk rollback protection, desktop login, kernel `#m` transport, SID migration or interoperability for every external client. IS-5 remains gated by the [identity exit criteria](IDENTITY-SCALING.md#exit-criteria--all-required-before-k-l2-finalization).
