# gates/nix/smoke-r9-net-x64.nix — the x86_64 net smoke gate's configuration
# and venue: the net manifest's tree on a Fossil root with the slirp user
# NIC (the emitter's D-04 hostfwd pair), one venue shared by the five
# variant apps through their overrides.
{
  node = ./net-x64-node.nix;
  venue = {
    series = "smoke-r9-net-x64";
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
      "-netdev" "user,id=n0,hostfwd=tcp:127.0.0.1:17010-:17010,hostfwd=tcp:127.0.0.1:5670-:567"
      "-device" "virtio-net-pci-non-transitional,netdev=n0"
    ];
    driver = ../x86_64/smoke-r9-net-x64.tail;
  };
}
