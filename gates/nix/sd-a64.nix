# gates/nix/sd-a64.nix — the aarch64 virtio-blk persistence gate: its node
# and venue (LB-4 Step 4).  Two boots with a fresh Fossil root at slot 3
# (#S/sdF0) and one shared pair of 64 MiB data disks at slots 4 and 5:
# transitional virtio-blk-pci (1af4:1001, #S/sdF1) and modern
# virtio-blk-pci-non-transitional (1af4:1042, #S/sdF2).
{
  node = ./sd-a64-node.nix;
  venue = {
    series = "sd-r9";
    passMarker = "R9-VM-PASS";
    boots = 2;
    persistRoot = false;
    stageTimeout = 600;
    baseManifest = "bootfs";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;
    machine = "virt,gic-version=3";
    disks = [
      { size = "64M"; device = "virtio-blk-pci"; persist = true; }
      { size = "64M"; device = "virtio-blk-pci-non-transitional"; persist = true; }
    ];
    driver = ../aarch64/sd-a64.tail;
  };
}
