# r9sl — the r9SL userspace VMM core

`r9sl` is the pure-Rust userspace half of Plan r9's Linux subsystem.  It
speaks the kernel's `#V` (`/dev/vm`) protocol, loads an unmodified Linux
kernel into guest physical memory, and emulates VirtIO-MMIO v2 devices.
The whole VMM core, the MMIO bus and every device model are
`#![forbid(unsafe_code)]`.

## Layout

| Path | What it holds |
| :--- | :--- |
| `src/vm_dev.rs` | `#V` ctl/wait/regs encoders, `VmBackend`, `FsVmBackend`, `MockVmBackend`, `BackendMemory` |
| `src/mem.rs` | Safe `GuestMemory` (`VecMemory`, `MemFile`), bounds checks, `MemoryMap` slots |
| `src/loader.rs` | x86_64 `bzImage`/`boot_params`/E820 and aarch64 `Image`/DTB loaders |
| `src/fdt.rs` | Version-17 DTB builder and validating reader |
| `src/mmio.rs` | VirtIO-MMIO v2 register bank and the guest MMIO bus |
| `src/virtio/` | Split virtqueues and the net, console, block, 9P, GPU and input models |
| `src/p9fs.rs` | Host directory exported as a 9P handler for `--share` |
| `src/cli.rs` | `r9sl` command line, dry-run plan and live `#V` loop |

## Usage

```sh
r9sl --kernel /boot/bzImage --initrd /boot/initramfs.cpio.gz \
     --mem-mib 4096 --disk /dev/sd0 --share r9host=/usr/glenda --dry-run
```

`--dry-run` validates the image, lays out guest memory and builds the
MMIO device plan without opening `/dev/vm` or starting a vCPU.  A live
run maps guest RAM through the `#V` `mem` node; the five-argument
`segattach` variant can supply another `GuestMemory` implementation at
the Plan 9 syscall boundary.

## Tests

```sh
cargo test --manifest-path sys/src/libstd_r9/examples/r9sl/Cargo.toml
cargo clippy --manifest-path sys/src/libstd_r9/examples/r9sl/Cargo.toml --all-targets
cargo xtask std --arch aarch64 --program r9sl
cargo xtask std --arch x86-64 --program r9sl
```

The host suite drives scripted VM exits through `MockVmBackend`: the
VirtIO-MMIO handshake, a console text round trip, block sector
write/read/flush, a net frame round trip, 9P version and fid state, GPU
Venus forwarding, and evdev input delivery from `r9-draw` events.
