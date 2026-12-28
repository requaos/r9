# Certified sessions in isolated guests

Run the following from the repository root inside `nix develop`. On Apple silicon use `R9_ACCEL=hvf`; on Linux use `tcg`. The test generates synthetic canonical credentials, retains the signing material and latest `R9ACK\0\0\0` witness receipt on the host, and stages disposable guest filesystems under `target/gates/is4-live/`.

```sh
R9_ACCEL=hvf R9_IS4_TCP=1 R9_IS4_DEPLOY=1 R9_IS4_NATIVE=1 \
  R9_IS5_SESSIONS=1 R9_IS5_MIGRATE=1 R9_IS5_VIEW=1 \
  bash gates/mesh/is4-live-a64.sh
bash gates/mesh/is4-clients.sh
```

The service legs use loopback with no NIC. Each migration leg connects two separate ARM64 virtual machines with a private Unix socket. The graphical leg boots the desktop kernel with a VirtIO GPU and saves the nested, full-screen and restored displays. The host client gate runs the desktop and Android Rust clients against a loopback service; `bash gates/mesh/is4-clients.sh` passed on 2026-12-28. These are opt-in tests, not a production profile or an Android device provisioning flow. No guest, mobile-device, or bare-metal hardware venue was rerun for this documentation update, and those venues remain pending unless a dated run record is cited.

## Working with sessions

`factotum login /absolute/client-profile /absolute/command [args...]` takes the protected login input on a private pipe. The profile names resident keys and trust material; the private pipe supplies the single-use static secret and PSK. The login receives a fresh 128-bit session ID (SID), even when another login uses the same certificate. Read `#c/principal` to inspect the process's identity. It stays attached to the process tree across fork and exec. The profile, witness, and activation design rationale is recorded in the [certified-session activation record](../.planning/desktop-milestone/IS4-ACTIVATION.md).

Start `rio --seat` for the physical viewer and `rio --persistent` in a separate login for the same domain and user. The persistent compositor keeps its windows and shells running while detached. From the viewer's shell:

```text
session list
session attach -w SID
session attach -f SID
session detach
session logout
```

`list` shows SID, presentation generation and mode. Use either attach command on a detached session. In the guest shell, `session detach` returns to the original desktop. Ctrl-] also detaches the focused view. The red control closes a nested view without logging it out. `session logout` ends only the calling login. Administrative revocation operates on the full domain and UID or on the domain, issuer ID and serial.

## What moves between guests

The live test uses `migd --send IP:PORT /client-profile` and `migd --receive IP:PORT /server-profile` with dedicated Factotum migration profiles (`migd --receive` delegates to the `factotum receive` worker). The destination checks signed `migrate` and `cpu_access` membership. The source job is `migsum`, an ARM64 integer checksum loop whose working state fits in registers. The kernel freezes it and exports a canonical `R9PSNAP\0` snapshot with a mandatory trailing `R9LOGIN\0` identity block. The destination verifies the job image digest, authenticated login, current policy, and a one-use Factotum destination grant that is burned on attempt. The source reaps the original before the destination resumes. A second kernel snapshot must show the inherited count, an independently tracked positive delta, a correct checksum, and the original SID.

The login and display stay on the source. The destination supervises the job over the sealed connection; missing heartbeats stop the job after five seconds. The gate tests both logout and domain revocation. This backend only restores the register-only job in the test image. It does not relocate arbitrary address spaces, stacks, descriptors, or GPU state. General `migd --serve` / `--migrate` is a separate path with classic `9P2000` transport, plaintext page writes, canonical identity-bearing snapshots, and different evidence; see [live process migration](architecture/live-process-migration.md). On r9, `migd --serve` selects `--live` by default and `--sim` on the host.

Reviewed changes, resource bounds, and evidence are in the [certified handoff record](../.planning/desktop-milestone/IS5-HANDOFF.md).
