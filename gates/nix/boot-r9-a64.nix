# gates/nix/boot-r9-a64.nix — the aarch64 boot gate: its node and venue.
{
  node = ./boot-r9-a64-node.nix;
  venue = {
    series = "boot-r9";
    passMarker = "R9-VM-PASS";
    boots = 1;
    persistRoot = false;
    stageTimeout = 600;
    baseManifest = "bootfs";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;
    machine = "virt,gic-version=3";
    driver = ../aarch64/boot-r9-a64.tail;
  };
}
