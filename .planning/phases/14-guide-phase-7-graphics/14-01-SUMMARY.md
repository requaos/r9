# 14-01 — Live VirtIO-GPU wiring (GFX-01..GFX-04)

Executed 2026-12-12 on branch `phase-14/live-gpu-wiring`, worktree
`/Users/neilskinner/code/r9-phase14`.  Nothing was pushed.

## What landed

1. **`port/src/virtio.rs` — the modern GPU transport.**
   `VIRTIO_GPU_F_{VIRGL,RESOURCE_BLOB,CONTEXT_INIT}` (0|3|4) and
   `negotiate_gpu` through the one `negotiate_with` machine; `GpuQueue`,
   a synchronous request/response controlq over split virtqueue 0 with
   `BlkQueue`'s exact Release/Acquire discipline, `NO_INTERRUPT` and a
   request-page descriptor chain; `VirtioGpuBackend<M, D>` adapting the
   queue and the `GpuDma` scanout seam to `devgpu::GpuBackend`, including
   the 2D `RESOURCE_CREATE_2D` / `ATTACH_BACKING` / `SET_SCANOUT` /
   `TRANSFER_TO_HOST_2D` / `FLUSH` path and the Venus fence watermark.
2. **Arch PCI discovery and bind.**  `1af4:1050` is probed as the modern
   device and `0x1010` refused as transitional on both `q35` and `virt`;
   the BAR is sized/assigned through the existing >4 GiB-capable path,
   the caps parsed, the controlq brought up with 17 request pages and a
   response page, and the backend published through
   `port::devgpu::publish_live`.  A software `virtio-gpu-pci` (no Venus
   bits) binds the 2D path; `virtio-gpu-gl-pci` takes the Venus branch
   when the host offers capset 4.
3. **`#G`/`#i` and `segattach`.**  `DEV_GPU` (14) and `DEV_DRAW` (15)
   wired through `namec::registry_attach`, `dev_walk`, `open_chan`,
   `dev_read`/`pread`, `dev_write`/`pwrite`, `stat_chan` and
   `close_chan`; the arch `sys_pwrite` now routes through
   `namec::pwrite` (devcap's formatted error arm stays arch-side).
   `Class::Gpu` accepts `"gpu"` and `"gpu-blob-<ctx>-<slot>"` on the
   5-argument `SEGATTACH(30)` fd path; a `HostMappableStaging` blob
   allocates a real shared segment and the blob fd carries it.
4. **The live gate.**  `gates/gpu/gpu-smoke.sh` boots
   `aarch64/lib/config_virtgpu.toml` (and, on an x86_64-linux venue,
   `x86_64/lib/config_q35gpu.toml`) with
   `-display none -device virtio-gpu-pci`, and asserts discovery,
   negotiation, controlq, `#G` clone/ctl `GET_DISPLAY_INFO`, the `#i`
   64×64 draw and scanout flush, and `gpu: boot check PASS`.
   `gates/gpu/README.md` documents the `GFX-05` virglrenderer leg.
5. **Host pins.**  `port/src/virtio_gpu_tests.rs` (6 tests: chain and
   barrier order, NO_INTERRUPT, post errors, backend capset/display/
   context/ctl/scanout round trips, 2D-only clone/ctl, negotiation) plus
   `namec_tests` `#i`/`#G` attach-walk-open-read-close and the
   `attach` GPU class pin.

## Verification (2026-12-12, inside `nix develop`)

- `cargo xtask check` — rc 0
- `cargo xtask clippy` — rc 0; `cargo clippy -p port --all-targets` — rc 0;
  `cargo xtask clippy --arch aarch64 --config virtgpu` — rc 0;
  `cargo xtask clippy --arch x86-64 --config q35gpu` — rc 0
- `cargo test -p port --test devgpu_test --test devdraw_test` — 20/20
- `cargo xtask test` — rc 0
- `cargo xtask build --arch aarch64 --config virtshell` — rc 0
- `cargo xtask build --arch x86-64 --config q35cpu` — rc 0
- `gates/gpu/gpu-smoke.sh` (aarch64, `virtio-gpu-pci`, TCG) — PASS twice
  consecutively; the marker set is the one in `gates/gpu/README.md`
- `nix run .#boot-r9-smoke` — PASS

## Left open by name

- `GFX-05`'s live triangle needs QEMU with virglrenderer and
  `virtio-gpu-gl-pci`; this pinned QEMU does not offer the model.  The
  documented command and required markers are in `gates/gpu/README.md`.
- The Venus BLOB path needs the shared-memory BAR capability
  (`RESOURCE_MAP_BLOB`) to map a host-visible blob into the device; the
  guest mapping side is real, the device mapping side is next-phase work.
- The q35 live leg is the x86_64-linux venue (grub2 i386-pc); the local
  aarch64 leg is the evidence recorded here.
