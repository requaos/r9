# gates/nix/venti-scale-x64.nix — venue for boot-r9-venti-scale-x64 (LB-4 Step 4).
# Sizing from LB-3 Task 6 (docs/r9-x64-gate-venues.md): std-suite-x64 ready in 31.0-36.4 s TCG and
# fossil-root-x64 in 67-122 s TCG (stageTimeout = 600 gives 5x-18x headroom); 512M matches fossil-root-x64.
{
  node = ./venti-scale-x64-node.nix;
  venue = {
    series = "venti-scale-x64";
    passMarker = "GATE-PASS venti-scale";
    boots = 1;
    stageTimeout = 600;
    bootstrap = true;
    imageBootstrap = false;
    baseManifest = "chain";
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "512M";
    disks = [
      { size = "300T"; device = "virtio-blk-pci"; }
    ];
    driver = ../x86_64/venti-scale-x64.tail;
  };
}
