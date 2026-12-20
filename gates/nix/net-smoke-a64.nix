# gates/nix/net-smoke-a64.nix — the aarch64 composed net smoke: its node
# and venue.
{
  node = ./net-smoke-a64-node.nix;
  venue = {
    series = "smoke-r9-net";
    passMarker = "R9-VM-PASS";
    boots = 1;
    persistRoot = false;
    stageTimeout = 900;
    baseManifest = "bootfs";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;
    machine = "virt,gic-version=3";
    driver = ../aarch64/net-smoke-a64.tail;
  };
}
