# VirtIO-Sound / `#V` gate

`audio-smoke-a64.sh` boots the kernel-only `virtaudio` profile with a
modern `virtio-sound-pci` (`1af4:1059`) and a no-op host audio backend,
then asserts the serial evidence:

- PCI discovery of `1af4:1059`;
- VERSION_1 negotiation and `#A` publication;
- PCM stream 0 configured at bind (`virtio-sound: PCM stream 0 configured`);
  a `virtio-sound: PCM stream not configured` line fails the gate with an
  `AUDIO-SMOKE-FAIL:` marker, since `audio: boot check PASS` only reads
  audiostat and would pass over a dead stream;
- the 64-byte `"R9AUSTAT"` `/dev/audiostat` record;
- the CPUID/`CurrentEL` hypervisor probe and `#V/clone`;
- clean boot checks with no panic or fault line.

Run it twice consecutively inside `nix develop`:

```sh
nix develop --command gates/audio/audio-smoke-a64.sh
nix develop --command gates/audio/audio-smoke-a64.sh
```

The x86_64 leg is skipped off an x86_64-linux host (the q35 channel needs
`grub-mkrescue`); the aarch64 leg is the local evidence.

`R9_AUDIO_CHECK=<capture>` judges an existing serial capture without a
build or a boot.
