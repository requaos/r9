# gates/nix/sd-x64.nix — x86_64 virtio-blk persistence gate (LB-4 Step 4).
# Two boots over one persisted pair of 64 MiB data disks: transitional
# virtio-blk-pci (1af4:1001) at slot 4 (#S/sdF1) and modern-only
# virtio-blk-pci-non-transitional (1af4:1042) at slot 5 (#S/sdF2).
{
  node = ./sd-x64-node.nix;
  venue = {
    series = "sd-r9-x64";
    boots = 2;
    persistRoot = false;
    stageTimeout = 600;
    bootstrap = false;
    imageBootstrap = false;
    baseManifest = "chain";
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "512M";
    disks = [
      { size = "64M"; device = "virtio-blk-pci"; persist = true; }
      { size = "64M"; device = "virtio-blk-pci-non-transitional"; persist = true; }
    ];
    driver = ../x86_64/sd-x64.tail;
  };
}
