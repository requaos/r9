# gates/nix/tier1-a64.nix — the aarch64 tier-1 sweep gate: its node and venue.
{
  node = ./tier1-a64-node.nix;
  venue = {
    series = "tier1-r9";
    passMarker = "R9-VM-PASS";
    boots = 1;
    persistRoot = false;
    stageTimeout = 900;
    baseManifest = "bootfs";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;
    machine = "virt,gic-version=3";
    driver = ../aarch64/tier1-a64.tail;
  };
}
