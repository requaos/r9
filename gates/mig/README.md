# `gates/mig` — Tier-1 live two-VM QEMU migration gate

`mig-two-vm-a64.sh` builds the aarch64 `virtshell` kernel with the
`#P/cc` device cfg, and `mig-two-vm-x64.sh` does the symmetric q35
`q35shell` build. Both stage the six guest programs (`r9-cc migd migctl
r9-rebuild rhello migwork`) into a disposable bootfs overlay, then boot
Node A (`169.254.9.1`) and Node B (`169.254.9.2`) over an unprivileged
QEMU `-netdev stream` L2 link. `mig_orchestrator.py` drives both guests
over separate `#P/cc` UNIX sockets with `r9-cc` NDJSON.

## Files

| File | Purpose |
|---|---|
| `mig-two-vm-a64.sh` | aarch64 build, overlay, DTB patch, QEMU run, cleanup |
| `mig-two-vm-x64.sh` | x86_64 q35 build, chain overlay, ISO compose, QEMU run, cleanup |
| `mig_orchestrator.py` | concurrent `#P/cc` clients and the live migration checks |
| `dev-vport-rustc.sh` | adds `--cfg dev_vport` to the landed `virtshell`/`q35shell` build |

## Prerequisites

Run inside the repository devshell:

```sh
nix develop -c gates/mig/mig-two-vm-a64.sh
nix develop -c gates/mig/mig-two-vm-x64.sh   # x86_64-linux venue
```

The devshell supplies `qemu-system-aarch64`, `qemu-system-x86_64`,
`fdtput`, `mkpaqfs`, `objcopy`, and the Rust toolchain. `R9_ACCEL`
defaults to `hvf` on a Darwin arm64 host (or Darwin x86_64 for q35),
`kvm` on a Linux x86_64 host with `/dev/kvm`, and `tcg` elsewhere.

The landed `virtshell` and `q35shell` profiles predate the `#P/cc`
transport's `vport` dev key. The gate compiles it in through
`RUSTC_WRAPPER` only for the gate kernel; no file under `aarch64/` or
`x86_64/` is edited. The x86_64 gate also needs `R9_ISO_BUILDER`
(the flake's `r9-iso-builder`; built automatically via `nix build` when
unset) because its q35 channel boots a GRUB ISO with the bootconf append
`init=/amd64/init -c`.

## Boot shape

* aarch64: `virt,gic-version=3`, `-smp 2`, 1 GiB per guest, `-kernel`
  plus patched DTB and `-device loader` initrd at `0x48000000`.
* x86_64: `q35`, `-smp 2`, 1 GiB per guest, `-cdrom` composed ISO with
  the disposable `chain`-derived paq as `/boot/bootfs.paq`.
* Per-VM `-device virtio-serial-pci,disable-legacy=on` with
  `-chardev socket,...,server=on,wait=off` and a
  `virtserialport,name=org.sandia.minimega.cc`; the guest exposes it at
  `/tmp/virtio-ports/cc`.
* Per-VM `virtio-net-pci-non-transitional` on `-netdev stream` over one
  host UNIX socket (A is the server, B the client).
* The disposable overlay mounts a ramfs at `/tmp`, binds `#l`/`#I` at
  `/net` and `/net.alt`, binds `#P` at `/tmp/virtio-ports`, and starts
  `/bin/r9-cc`.

## Checks

1. `ping` over `#P/cc` on both guests (matching `PONG <arch>`), then an
   ICMP round-trip from B to A over the L2 stream link.
2. Node A: spawn `rhello read` on `/dev/cons`, `dirtylog on`, `freeze`,
   read `/proc/<pid>/dirty` and `/proc/<pid>/snap`, then `thaw`. The
   gate requires the `R9DIRTY1` and `R9PSNAP\0` magics and the mandatory
   `R9LOGIN\0` identity block (captured while frozen and re-read with
   `get_file`); legacy `R9PSNAP1` is rejected.
3. Node A: mark the same process `private` + `noswap`, freeze it, and
   require `/proc/<pid>/snap` and `/proc/<pid>/dirty` to fail closed with
   the `non-migratable` rule.
4. Node B: write a minimal `r9-nixcfg` config, configure the NIC, start
   live `migd --serve --live --listen 0.0.0.0:564`, verify it stays
   alive, run `migctl status` and `r9-rebuild check --arch <arch>`.
5. `check_live_compute_migration`: start `migwork compute --ticks 40
   --delay-ms 150 --out /tmp/work.log` on Node A, wait for `TICK 3`,
   migrate with `migd --migrate <pid> --to <node_b_ip>:564`, verify the
   source pid is gone and the destination pid alive, and require Node B
   to finish with `MIGWORK-COMPUTE-PASS` and strictly monotonic `TICK`s.
6. `check_live_threads_migration`: start `migwork threads --ticks 30
   --delay-ms 150`, wait for `THREADS-TICK 2`, migrate, and verify
   `MIGWORK-THREADS-PASS` on Node B.
7. `check_live_nsfd_migration`: start `migwork nsfd --ticks 30
   --delay-ms 150 --work-dir /tmp/migwork-ns`, wait for `NSFD-READY`,
   migrate, and verify `MIGWORK-NSFD-PASS` on Node B.
8. `check_live_rollback`: record Node B `/proc` PID count, start
   `migwork compute`, run `migd --migrate ... --fail-before-commit`,
   assert non-zero exit with `ROLLBACK-INJECTED` on stderr, source
   completes with `MIGWORK-COMPUTE-PASS` on Node A, and Node B PID count
   returns to baseline (0 leaked containers).
9. `check_security_fail_closed`: retain the `private+noswap` refusal,
   open `/proc/migclone` on Node B, write a corrupt/legacy `R9PSNAP1`
   to `/proc/<cid>/snap` asserting an error (legacy snapshot magic fails
   closed), `reap` the container via ctl, and assert 0 leaked PIDs.

On success the driver prints:

```text
MIG-TWO-VM PASS
```

Serial captures and `migd` logs live under
`target/gates/mig-two-vm-{a64,x64}/run-<tag>/`.

## Environment

| Variable | Default |
|---|---|
| `R9_GATE_OUT` | `target/gates/mig-two-vm-{a64,x64}` |
| `R9_ACCEL` | `auto` (`hvf`/`kvm`/`tcg`) |
| `R9_CPU` | `host` on hvf/kvm, `cortex-a72`/`qemu64` on tcg |
| `R9_MIG_VENUE` | `stream` (also `vde`) |
| `R9_KERNEL` | the gate's gate-profile ELF |
| `R9_DTB_SRC` | `aarch64/lib/virt-gicv3.dtb` (a64 only) |
| `R9_ISO_BUILDER` | `nix build .#iso-builder` result (x64 only) |
| `R9_MKPAQFS` | the devshell's host `mkpaqfs` |
| `R9_OBJCOPY` | `llvm-objcopy`/`objcopy` |
| `R9_MIG_TIMEOUT` | `600` seconds |
| `R9_MIG_SKIP_BUILD=1` | reuse the guest ELFs and kernel |
| `R9_MIG_SKIP_IMAGE=1` | reuse the arch bootfs/chain stage |

`R9_MIG_VENUE=vde` additionally needs `vde_switch` on `PATH`; the
devshell does not ship it.

## Live-kernel prerequisites

The gate exercises the landed transport; three small `port/` changes are
needed for the live r9 address space and the responder's per-request port
reopen:

* `proc_mig::encode_proc_dirty` keys dirty pages by the full page index
  (the wire container key is still `vpage >> 16`), because r9 user stacks
  sit at `0x7fff_ffff_...`, above the old 44-bit byte range.
* the `dev_vport` kernel heap is 64 MiB (the default stays 32 MiB), and
  the allocator's header index is `u32` with 1024 chunks, so the
  responder's reopen churn cannot exhaust the side table mid-gate.

`migctl status` reads the guest's `/mnt/mig` control tree; the
unprivileged gate provisions the `MigFs`-shaped status line because
mounting the live 9P service needs a dial helper, while the live `migd`
process is started and checked for liveness.

## Repetition

```sh
nix develop -c gates/mig/mig-two-vm-a64.sh
nix develop -c gates/mig/mig-two-vm-a64.sh
nix develop -c gates/mig/mig-two-vm-x64.sh
nix develop -c gates/mig/mig-two-vm-x64.sh
```

Both runs must print `MIG-TWO-VM PASS`; the shell trap and the
orchestrator's `finally` tear down every QEMU child.
