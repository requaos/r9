# minimega on Apple Silicon with nested KVM

This standalone Nix flake creates an Ubuntu 24.04 arm64 Lima VM, enables nested virtualization, installs Open vSwitch and QEMU, builds minimega from the pinned upstream commit, and launches a small Alpine arm64 guest as a smoke test.

## One-liner

From the repository root on Apple Silicon with Nix installed:

```sh
nix run ./tools/minimega-arm64#minimega-arm64
```

Requirements:

- Apple M3 or newer.
- macOS 15 or newer with Virtualization.framework nested virtualization support.
- Network access for the Ubuntu image, apt packages, minimega source, and Alpine ISO.
- Approximately 40 GiB of free disk space for the outer VM and guest images.

The launcher is non-destructive by default. It creates only the `minimega-arm64` instance and leaves other Lima instances alone. The outer Ubuntu VM and Open vSwitch remain running after a successful smoke test; the nested smoke guest is stopped.

## Use minimega

```sh
limactl shell minimega-arm64
sudo /home/lima/minimega/bin/minimega -e vm info
```

The minimega source and built binaries are in `$HOME/minimega` inside the guest. The Alpine smoke ISO is in `$HOME/images`.

## Options

| Environment variable | Default | Purpose |
|---|---|---|
| `MINIMEGA_LIMA_INSTANCE` | `minimega-arm64` | Lima instance name |
| `MINIMEGA_CPUS` | `4` | Outer VM CPU count |
| `MINIMEGA_MEMORY` | `8` | Outer VM memory in GiB |
| `MINIMEGA_DISK` | `40` | Outer VM disk in GiB |
| `MINIMEGA_REF` | `3284a63ba8f1486c46a88be06f8abb3fc7d15d53` | minimega commit to build |
| `MINIMEGA_GO_VERSION` | `1.24.13` | Official Go arm64 toolchain version |
| `MINIMEGA_GO_SHA256` | `74d97be1cc3a474129590c67ebf748a96e72d9f3a2b6fef3ed3275de591d49b3` | Expected Go tarball digest |
| `MINIMEGA_ALPINE_VERSION` | `3.22.8` | Alpine virt ISO version |
| `MINIMEGA_ALPINE_SHA256` | `dd3cec79d32a726d40bace8fc97c2d04f58d7da9dd9084e62a817ed6228181b7` | Expected ISO digest |
| `MINIMEGA_SKIP_SMOKE` | `0` | Set to `1` to install/build without launching the nested guest |
| `MINIMEGA_KEEP_NESTED` | `0` | Set to `1` to leave the smoke guest running |
| `MINIMEGA_RECREATE` | `0` | Set to `1` to stop/delete and recreate the named instance |
| `MINIMEGA_VERBOSE` | `0` | Set to `1` for shell tracing |

Example with a fresh instance name:

```sh
MINIMEGA_LIMA_INSTANCE=minimega-test nix run ./tools/minimega-arm64#minimega-arm64
```

Example replacing the default instance explicitly:

```sh
MINIMEGA_RECREATE=1 nix run ./tools/minimega-arm64#minimega-arm64
```

## Notes

- The launcher requires Apple Silicon macOS; it intentionally rejects other hosts.
- The smoke configuration uses `qemu-system-aarch64`, `machine virt`, `cpu host`, `virtio-gpu-pci`, and `usb-kbd` on `xhci.0`, avoiding the upstream `virt` display/input issue.
- The Alpine ISO is SHA-256 checked before use.
- `MINIMEGA_RECREATE=1` is the only mode that deletes an existing VM.
