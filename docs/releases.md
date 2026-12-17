# Tag releases

The [release workflow](../.github/workflows/release.yml) runs for any pushed tag, including tags containing `/`. The two images, two desktop packages and Android package build independently. Only the final job can publish a GitHub Release. It requires all five assets and includes `SHA256SUMS` for `sha256sum -c SHA256SUMS`.

## Boot images

Both images include a release kernel and a boot filesystem. The workflow runs a command at the guest shell from the ISO before uploading it. Use the following QEMU profiles (TCG works across host architectures):

```sh
qemu-system-x86_64 -M q35 -cpu qemu64 -m 1024 -smp 1 -accel tcg \
  -cdrom r9-x86_64.iso -nic none -nographic

qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a72 -m 1024 -smp 2 -accel tcg \
  -bios /path/to/edk2-aarch64-code.fd -device virtio-scsi-pci \
  -drive file=r9-aarch64.iso,media=cdrom,if=none,id=cd -device scsi-cd,drive=cd \
  -nic none -nographic
```

The q35 image uses the GRUB BIOS and EFI builder with `chain.paq`. The ARM64 image targets **QEMU virt with 1 GiB, two CPUs and GICv3**. Its EFI application carries the virt DTB, flat kernel and `bootfs.paq`, and hands off at EL1 using the same addresses as the direct virt boot. This image is machine-specific. See [the smoke driver](../nix/release-boot.expect) for the firmware path in the pinned QEMU package.

## r9term

- The macOS and Linux jobs build with native Cargo and the pinned Rust toolchain. They do not build the [desktop flake packages](../tools/r9term/crates/r9term-desktop/README.md). Run without arguments for the demo, or pass `--help` for connection options.
- **macOS arm64:** open the DMG and drag `r9term.app` to Applications. The app is ad-hoc signed, without Apple notarization.
- **Linux x86-64:** extract `r9term-linux-x86_64.tgz` and run `bin/r9term` under X11 or Wayland. The binary targets Ubuntu 24.04; provide the system graphics drivers and Wayland/XKB libraries.
- **Android:** the [Gradle build](../tools/r9term/android-app/README.md) uses the Android development flake, `assembleRelease` and release Rust JNI libraries for `arm64-v8a` and `x86_64`. The tag sets `versionName` and the workflow run number sets `versionCode`.

For an installable signed APK configure repository Actions secrets `R9TERM_KEYSTORE_BASE64` (base64-encoded release keystore), `R9TERM_STORE_PASSWORD`, `R9TERM_KEY_ALIAS` and `R9TERM_KEY_PASSWORD`. Use the same signing identity across updates. With a configured keystore, signing or verification failure stops publication. Without one the asset is explicitly `r9term-android-unsigned.apk` and needs signing before installation.
