# `gates/mig` — Tier-1 live two-VM QEMU migration gate

`mig-two-vm-a64.sh` builds the aarch64 `virtshell` kernel with the
`#P/cc` device cfg, the five guest programs, and a disposable bootfs
`.paq` overlay.  It then boots Node A (`169.254.9.1`) and Node B
(`169.254.9.2`) over an unprivileged QEMU `-netdev stream` L2 link.
`mig_orchestrator.py` drives both guests over separate `#P/cc` UNIX
sockets with `r9-cc` NDJSON.

## Files

| File | Purpose |
|---|---|
| `mig-two-vm-a64.sh` | build, overlay, DTB patch, QEMU run, cleanup |
| `mig_orchestrator.py` | concurrent `#P/cc` clients and the four live checks |
| `dev-vport-rustc.sh` | adds `--cfg dev_vport` to the landed `virtshell` build |

## Prerequisites

Run inside the repository devshell:

```sh
nix develop -c gates/mig/mig-two-vm-a64.sh
```

The devshell supplies `qemu-system-aarch64`, `fdtput`, `mkpaqfs`,
`objcopy`, and the Rust toolchain.  `R9_ACCEL` defaults to `hvf` on a
Darwin arm64 host and `tcg` elsewhere.

The landed `virtshell` profile predates the `#P/cc` transport's `vport`
dev key.  The gate compiles it in through `RUSTC_WRAPPER` only for the
gate kernel; no file under `aarch64/` is edited.

## Boot shape

* `virt,gic-version=3`, `-smp 2`, 1 GiB per guest.
* Per-VM `-device virtio-serial-pci,disable-legacy=on` with
  `-chardev socket,...,server=on,wait=off` and a
  `virtserialport,name=org.sandia.minimega.cc`; the guest exposes it at
  `/tmp/virtio-ports/cc`.
* Per-VM `virtio-net-pci-non-transitional` on `-netdev stream` over one
  host UNIX socket (A is the server, B the client).
* The disposable overlay appends `cpurc` lines that mount a ramfs at
  `/tmp`, bind `#l`/`#I` at `/net` and `/net.alt`, bind `#P` at
  `/tmp/virtio-ports`, and start `/bin/r9-cc`.

## Checks

1. `ping` over `#P/cc` on both guests, then an ICMP round-trip from B to
   A over the L2 stream link.
2. Node A: spawn `rhello read` on `/dev/cons`, `dirtylog on`, `freeze`,
   read `/proc/<pid>/dirty` and `/proc/<pid>/snap`, then `thaw`.  The
   gate requires the `R9DIRTY1` and `R9PSNAP1` magics (captured while
   frozen and re-read with `get_file`).
3. Node A: mark the same process `private` + `noswap`, freeze it, and
   require `/proc/<pid>/snap` and `/proc/<pid>/dirty` to fail closed with
   the `non-migratable` rule.
4. Node B: write a minimal `r9-nixcfg` config, configure the NIC, start
   live `migd --serve`, verify it stays alive, run `migctl status` and
   `r9-rebuild check`, then kill `migd`.

On success the driver prints:

```text
MIG-TWO-VM PASS
```

Serial captures, `migd` logs, and the run's DTB/paq live under
`target/gates/mig-two-vm-a64/run-<tag>/`.

## Environment

| Variable | Default |
|---|---|
| `R9_GATE_OUT` | `target/gates/mig-two-vm-a64` |
| `R9_ACCEL` | `auto` (`hvf`/`tcg`) |
| `R9_CPU` | `host` on hvf, `cortex-a72` on tcg |
| `R9_MIG_VENUE` | `stream` (also `vde`) |
| `R9_KERNEL` | the gate's `virtshell`+`dev_vport` ELF |
| `R9_DTB_SRC` | `aarch64/lib/virt-gicv3.dtb` |
| `R9_MKPAQFS` | the devshell's host `mkpaqfs` |
| `R9_OBJCOPY` | `llvm-objcopy`/`objcopy` |
| `R9_MIG_TIMEOUT` | `600` seconds |
| `R9_MIG_SKIP_BUILD=1` | reuse the guest ELFs and kernel |
| `R9_MIG_SKIP_IMAGE=1` | reuse `target/images/aarch64/bootfs.stage` |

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
```

Both runs must print `MIG-TWO-VM PASS`; the shell trap and the
orchestrator's `finally` tear down every QEMU child.
