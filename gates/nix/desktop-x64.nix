# The x86_64 desktop gate (T6, docs/r9-desktop-convergence-plan.md §2): the
# shared module through gates/nix/desktop-x64-node.nix (system.arch and
# boot.kernelProfile alone, contract 2) and this architecture's KVM venue.
#
#   nix run .#r9-vm -- gates/nix/desktop-x64.nix
#
# The venue is host-side Nix (never an r9 option).  The GL/Venus device needs
# a GL display, so gpuDisplay is always set: a GTK GL window — whose grab is
# where this venue's pixels live (a GL device answers no screendump).  The
# window shows the virtio-gpu's scanout only when QEMU runs -nodefaults
# (otherwise it keeps the default VGA's last picture), hence qemuArgs.
# firmware stays bios here, in the VENUE, so the node keeps its two
# assignments (the x86_64 default is uefi; T5's desktop boots BIOS).
{
  node = ./desktop-x64-node.nix;

  venue = {
    accel = "kvm";
    firmware = "bios";
    gpu = "venus";
    gpuDisplay = "gtk,gl=on";
    qemuArgs = [ "-nodefaults" ];
    input = true;
    sound = true;

    imageBootstrap = true;
    installerMode = "none";
    baseManifest = "desktop-base";
    persistRoot = true;
    boots = 2;

    # (venue.require is unusable here: the module system reads it as its own
    # meta-option and imports the strings as module files.  The GL device's
    # two boot selftests, the E-BOOT-1 markers and E-BOOT-2's gen-0001 are
    # enforced per boot by the tail's tail_capture instead.)

    series = "desktop-x64";
    passMarker = "DESKTOP-X64-PASS";
    driver = ../x86_64/desktop-x64.tail;
  };
}
