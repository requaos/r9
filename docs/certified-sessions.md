# Certified sessions in isolated guests

Run the following from the repository root inside `nix develop`. On Apple silicon use `R9_ACCEL=hvf`; on Linux use `tcg`. The test generates synthetic credentials, retains the signing material and latest receipt on the host, and stages disposable guest filesystems under `target/gates/is4-live/`.

```sh
R9_ACCEL=hvf R9_IS4_TCP=1 R9_IS4_DEPLOY=1 R9_IS4_NATIVE=1 \
  R9_IS5_SESSIONS=1 R9_IS5_MIGRATE=1 R9_IS5_VIEW=1 \
  bash gates/mesh/is4-live-a64.sh
bash gates/mesh/is4-clients.sh
```

The service legs use loopback with no NIC. Each migration leg connects two separate ARM64 virtual machines with a private Unix socket. The graphical leg boots the desktop kernel with a VirtIO GPU and saves the nested, full-screen and restored displays. The host client gate runs the desktop and Android Rust clients against a loopback service. These are opt-in tests, not a production profile or an Android device provisioning flow.

## Working with sessions

`factotum login-v3 /absolute/client-profile /absolute/command [args...]` takes the protected login input on a private pipe. See the [profile and witness contract](../.planning/desktop-milestone/IS4-ACTIVATION.md). The login receives a fresh 128-bit session ID (SID), even when another login uses the same certificate. Read `#c/principal` to inspect the process's identity. It stays attached to the process tree across fork and exec.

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

The live test uses `migd --send-v3 IP:PORT /client-profile` and `migd --receive-v3 IP:PORT /server-profile` with dedicated `migration` profiles. The destination checks signed `migrate` and `cpu_access` membership. The source job is `migsum`, an ARM64 integer checksum loop whose working state fits in registers. The kernel freezes it and exports a v3 snapshot. The destination verifies the job image, authenticated login, current policy and a one-use Factotum grant. The source reaps the original before the destination resumes. A second kernel snapshot must show the inherited count, an independently tracked positive delta, a correct checksum and the original SID.

The login and display stay on the source. The destination supervises the job over the sealed connection; missing heartbeats stop the job after five seconds. The gate tests both logout and domain revocation. This backend only restores the register-only job in the test image. It does not relocate arbitrary address spaces, stacks, descriptors or GPU state. `migd --serve` remains the simulation interface.

See [the handoff record](../.planning/desktop-milestone/IS5-HANDOFF.md) for the reviewed diffs, resource bounds and verification evidence.
