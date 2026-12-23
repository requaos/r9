# Mali CSF firmware (`mali_csffw.bin`)

Pinned Arm Mali CSF firmware for the Orange Pi 5 Pro (RK3588S, Mali-G610 MP4,
Valhall v10 / arch10.8) and other Panthor-driven Gen10 GPUs.

## Why it is required

Panthor, the mainline kernel driver for the Mali-G610, loads
`arm/mali/arch10.8/mali_csffw.bin` to bring up the Command Stream Frontend
before submitting jobs. Without the file at that path the GPU cannot
initialize and rendering fails cleanly to the SimpleFB fallback.

## Source and pin

| Field | Value |
|---|---|
| Upstream path | `arm/mali/arch10.8/mali_csffw.bin` |
| Source URL | https://git.kernel.org/pub/scm/linux/kernel/git/firmware/linux-firmware.git/plain/arm/mali/arch10.8/mali_csffw.bin |
| Mirror | https://raw.githubusercontent.com/armbian/firmware/master/arm/mali/arch10.8/mali_csffw.bin |
| Size | 282624 bytes |
| Pinned SHA-256 | `a27847ea11f8efb3136340c3ba8aab413ae25145eeb4a7f64ff5edd829a2405b` |
| Installed path | `/lib/firmware/arm/mali/arch10.8/mali_csffw.bin` |
| Hash file | `firmware/mali/mali_csffw.sha256` |
| Nix package | `packages.<system>.mali-csffw` (`nix/firmware/mali-csffw.nix`) |

The binary is not committed to the repository. The Nix derivation fetches it
with `fetchurl` pinned to the SHA-256 above, so a mismatched download fails
the build.

## Licence

The firmware is proprietary Arm firmware distributed under the Arm Mali
Firmware End User Licence Agreement. The full, verbatim EULA is committed at
`firmware/mali/LICENCE.mali_csffw` (SHA-256
`ebedc86d1767186a66dcb59ce8dcb97c5fd9ac10de2adaacad226714e4712f6d`,
9690 bytes) and installed by the Nix package at
`$out/share/licenses/mali_csffw/LICENCE.mali_csffw`.

The EULA text was fetched from linux-firmware tag `20241210`:
https://kernel.googlesource.com/pub/scm/linux/kernel/git/firmware/linux-firmware/+/refs/tags/20241210/LICENCE.mali_csffw?format=TEXT

`THIRD_PARTY_LICENSES.md` records the component and reproduces the EULA.

No `libmali` or `librknnrt` is packaged here. This package carries only the
CSF firmware binary and its licence.

## Verification

Place a downloaded copy at `firmware/mali/mali_csffw.bin` (do not commit it)
and run from the repository root:

```sh
sha256sum -c firmware/mali/mali_csffw.sha256
```

Run the packaging host check (optionally against a downloaded copy):

```sh
./firmware/mali/check.sh
FW_BIN=/path/to/mali_csffw.bin ./firmware/mali/check.sh
```
