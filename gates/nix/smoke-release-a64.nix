# gates/nix/smoke-release-a64.nix — the aarch64 release-profile composed
# smoke: its node and venue (the old app shared smoke-r9.sh and its driver,
# with its own capture directory and kernel-virt-release).
{
  node = ./smoke-release-a64-node.nix;
  venue = {
    series = "smoke-r9-release";
    passMarker = "R9-VM-PASS";
    boots = 1;
    persistRoot = false;
    stageTimeout = 900;
    baseManifest = "bootfs";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;
    machine = "virt,gic-version=3";
    driver = ../aarch64/smoke-release-a64.tail;
  };
}
