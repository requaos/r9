# gates/gpu — the Phase 14 live VirtIO-GPU graphics smoke

The gate boots the kernel-only GPU profiles with a real modern
`virtio-gpu-pci` (PCI `1af4:1050`) and no host window, then asserts the
serial proof of `GFX-01`..`GFX-04`:

| Marker | Requirement |
|---|---|
| `pci: virtio-gpu 1af4:1050 at` | the PCI walk found the modern device (`0x1010` is refused as transitional) |
| `virtio-gpu: 1af4:1050 features offered … venus off (2D scanout)` | the `0|3|4` negotiation ran; the software device offers none and the 2D path is chosen |
| `virtio-gpu: controlq 0 of 64 entries up` | `GpuQueue` over split virtqueue 0 (`controlq`), NO_INTERRUPT, polled |
| `virtio-gpu: 2D scanout <w>x<h> bound (resource 1)` | host mode (or 1024×768 fallback) through `RESOURCE_CREATE_2D` + `RESOURCE_ATTACH_BACKING` + `SET_SCANOUT` |
| `virtio-gpu: live backend published` | `port::devgpu` owns the backend; `#i`'s flush hook is installed |
| `devgpu: #G clone ctx 1 ctl "… mode 2d display <w>x<h>"` | `#G/clone` attach and the ctl's `GET_DISPLAY_INFO` round trip |
| `devdraw: #i client 1 screen <w>x<h> draw 64x64 flush ok` | `#i/new` → `data` `b`/`d`/`v` → the scanout `TRANSFER_TO_HOST_2D` + `RESOURCE_FLUSH` and the refresh rect |
| `gpu: boot check PASS` | no panic/fault line |

Run it inside `nix develop`:

```sh
nix develop --command gates/gpu/gpu-smoke.sh
```

* `aarch64` always runs: the `virtgpu` profile's ELF boots with
  `-kernel` and the committed `virt-gicv2.dtb`; `R9_ACCEL=hvf` selects
  the GICv3 shape.
* `x86_64` needs the grub-mkrescue ISO channel, which only an
  x86_64-linux host builds (`grub2`'s i386-pc modules).  On any other
  host the q35 leg prints `GATE-VENUE: … skipped` and the aarch64 leg
  remains the local evidence.  The script uses `R9_ISO_BUILDER` when
  set, else `nix build .#iso-builder` on Linux.  The leg boots under TCG
  by default (`-cpu qemu64`); `R9_ACCEL=kvm` boots it under KVM as
  `-cpu host`.

## GFX-05 (Venus capset 4, hardware triangle)

`GFX-05`'s live leg needs a QEMU built with virglrenderer and the
`virtio-gpu-gl-pci` device model.  Darwin's stock QEMU has neither
(`nix/qemu-virgl.nix` builds one with Cocoa GLES, ANGLE, VirGL and
Venus); the Linux devshell's `pkgs.qemu` has both — QEMU 11.1.2 lists the
model with `blob`, `venus` and `hostmem` (measured 2026-12-18 on the
x86_64 KVM host).  Two facts of that device shape the leg:

* it needs a GL display: `-display none` is refused ("OpenGL is not
  supported by display backend 'none'"), so the leg boots under
  `-display egl-headless` (`R9_GPU_DISPLAY`);
* the plain `virtio-gpu-gl-pci` offers `VIRTIO_GPU_F_VIRGL` and
  `CONTEXT_INIT` (bits 0 and 4), not `RESOURCE_BLOB`: the script asks for
  `blob=true,venus=true,hostmem=` (`R9_GPU_HOSTMEM`, 256M), and the device
  then advertises `0|3|4` and Venus capset 4.

On a host that has them:

```sh
R9_ARCHS=x86_64 R9_ACCEL=kvm R9_GPU_DEVICE=virtio-gpu-gl-pci \
    nix develop --command gates/gpu/gpu-smoke.sh
```

Against `main` at `f0ef48fd` and at `d31363be` the q35 leg of this shape is
red — the kernel's portable capset decode (`14-02-PLAN.md`, task T1b, in
`.planning/phases/14-guide-phase-7-graphics/`) — until that plan's task
T2 lands.

The same markers are required with `venus on` and `mode venus`, and one
more for the host memory aperture (plan 14-02, task T4): the serial log's
`virtio-gpu: host memory aperture <n> bytes at pa <pa>` names the BAR the
shared-memory capability gives, and `devgpu: blob map selftest ok (…)` is
the kernel's own round trip through it — two host-mappable blobs mapped
with `RESOURCE_MAP_BLOB`, written and read, one unmapped (its range reads
clear, and a third blob takes it) and mapped again elsewhere with its
bytes intact.  The kernel runs it at every boot check on a Venus device
that has an aperture and prints a `FAIL` or a `skipped` line instead; the
gate takes only the `ok`.

One more, for the readback (plan 14-02, task T3): `devgpu: readback
selftest ok (…)` is the kernel's own proof of the path a Venus stream's
pixels take to the display — one host-mappable blob holding two patterns,
three rectangles of it drawn through the aperture into the 2D scanout
(`TRANSFER_TO_HOST_2D` and `RESOURCE_FLUSH` of each), and each read back
from the scanout's backing.  It runs at the same boot check, last, and
leaves its patterns on the display; the gate takes only the `ok`.

What the leg does not yet carry is the `GFX-05` triangle proof itself: a `SUBMIT_3D` stream through
`#G/<ctx>/cmd` (Venus `vkCmdDraw` of three vertices into the bound
window resource) whose fence retires and whose pixels appear in the rio
window.  The host-side `port/src/virtio_gpu_tests.rs` pins the controlq
order and the `VirtioGpuBackend` round trips (capset, display info,
context/ctl, 2D scanout) over a mock `RingMem`, so the substrate under
that leg is already gated.

## Profiles

* `aarch64/lib/config_virtgpu.toml` — `platform = "virt"`,
  `dev = ["gpu"]`, `extra = ["-display","none","-device","virtio-gpu-pci"]`
* `x86_64/lib/config_q35gpu.toml` — `platform = "q35"`, same dev set and
  device token.

Both are kernel-only (no `exec`/`bootchain` and no `[dist] module`), so
the boot reaches the pre-unmask self-check and then the idle loop; the
gate's `timeout` kill is the normal end of a passing run.
