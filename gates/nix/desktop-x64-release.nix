# The x86_64 desktop's release boot — the desktop a person sits at, not a
# gate (boot-r9-desktop-x64; the aarch64 boot-r9-desktop's twin on the
# launch base):
#
#   nix run .#boot-r9-desktop-x64
#
# The gate file's configuration (gates/nix/desktop-x64.nix: the shared
# desktop module, the full program set of the arm64 desktop manifest) and
# its KVM venue — the GL/Venus device in a GTK GL window, virtio-input and
# sound — plus gfx05 in the set (desktop-x64-release-node.nix), and NO
# test: the tail leaves the seat to the person at the window until QEMU
# leaves.  Nothing here is a CI job (D-32: no desktop leg).
#
# What differs from the gate, and why:
#
#   imageBootstrap = false  The generation is realized when the image is
#     built, so every launch boots to the login in seconds.  The builder
#     runs the host r9-rebuild install for either value; true discards
#     the result and leaves the first boot to the guest, which is the
#     gate's first-boot path (D-10, D-16) — about twelve minutes under
#     KVM.  The gate keeps it; the desktop you sit at does not wait for
#     it.  --set venue.imageBootstrap=true is the gate's path, here.
#
#   boots = 1, no persistRoot  A fresh root each launch, a copy of the
#     image: nothing of a session outlives it (the arm64 desktop's paqfs
#     root behaves the same).  What is written goes to the copy in the
#     run directory.
#
# The seat is the guest's own: the fbcons login (glenda / glenda, the
# image's test domain), then rio.  The serial console is the capture.
{
  node = ./desktop-x64-release-node.nix;

  venue = {
    accel = "kvm";
    firmware = "bios";
    gpu = "venus";
    gpuDisplay = "gtk,gl=on";
    qemuArgs = [ "-nodefaults" ];
    input = true;
    sound = true;

    imageBootstrap = false;
    baseManifest = "desktop-base";
    boots = 1;

    series = "desktop-x64-release";
    passMarker = "DESKTOP-X64-RELEASE: the session ended";
    driver = ../x86_64/desktop-x64-release.tail;
  };
}
