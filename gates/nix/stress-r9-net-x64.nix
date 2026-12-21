# gates/nix/stress-r9-net-x64.nix — the x86_64 net stress gate's
# configuration and venue: the net manifest's tree on a Fossil root; the
# app wrapper supplies the venue's tap/slirp netdev argv, the qemu -d
# cascade path and the host echo peer.
{
  node = ./net-x64-node.nix;
  venue = {
    series = "stress-r9-net-x64";
    boots = 1;
    stageTimeout = 600;
    bootstrap = true;
    imageBootstrap = false;
    baseManifest = "net";
    imageSizeMiB = 256;
    imageBudgetMiB = 96;
    memory = "1024M";
    network = "none";
    qemuArgs = [
      "-netdev" "tap,id=n0,br=br0,helper=/run/wrappers/bin/qemu-bridge-helper"
      "-device" "virtio-net-pci-non-transitional,netdev=n0"
    ];
    driver = ../x86_64/stress-r9-net-x64.tail;
  };
}
