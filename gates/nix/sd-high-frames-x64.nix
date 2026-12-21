# gates/nix/sd-high-frames-x64.nix — x86_64 virtio-blk persistence gate with
# high frames (> 4 GiB) and BAR4 mapped above the 4 GiB alias (LB-4 Step 4).
{
  node = ./sd-x64-node.nix;
  # Wrapped in `config = { ... }` so nixpkgs lib.evalModules treats `require`
  # as venue.nix's option rather than the module-system alias for `imports`.
  venue = {
    config = {
      series = "sd-r9-high-frames-x64";
      boots = 2;
      persistRoot = false;
      stageTimeout = 600;
      bootstrap = false;
      imageBootstrap = false;
      baseManifest = "chain";
      imageSizeMiB = 128;
      imageBudgetMiB = 64;
      memory = "8G";
      kernelParams = [ "palloc_high_first=1" "blkbar=0x300000000" ];
      disks = [
        { size = "64M"; device = "virtio-blk-pci"; persist = true; }
        { size = "64M"; device = "virtio-blk-pci-non-transitional"; persist = true; }
      ];
      require = [
        "palloc: first frame above 4 GiB handed out"
        "virtio-blk: 3 disks bound; pages above the 4 GiB alias: 3 of 3; BARs above it, mapped: 3 of 3"
        "pci: bar4 0x300000000+0x4000 above the 4 GiB alias: mapped"
        "pci: bar4 0x300004000+0x4000 above the 4 GiB alias: mapped"
        "pci: bar4 0x300008000+0x4000 above the 4 GiB alias: mapped"
      ];
      driver = ../x86_64/sd-x64.tail;
    };
  };
}
