# gates/nix/cpu-a64.nix — the aarch64 cpu fixture gate: its node and venue
# (LB-4 Step 6).  The bootfs base tree on a Fossil root with the launch-base
# cpurc; the retired fixture cpurc is staged at /rc/bin/cpurc-fixture and run
# as a post-boot hook by gates/nix/cpu-a64-node.nix.
{
  node = ./cpu-a64-node.nix;
  venue = {
    series = "cpu-r9";
    passMarker = "R9-VM-PASS";
    boots = 1;
    persistRoot = false;
    stageTimeout = 600;
    baseManifest = "bootfs";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;
    machine = "virt,gic-version=3";
    driver = ../aarch64/cpu-a64.tail;
    extraFiles = {
      "rc/bin/cpurc-fixture" = {
        content = builtins.readFile ../../xtask/fixtures/root/build/aarch64/root-tree/rc/bin/cpurc;
        mode = "0755";
      };
    };
  };
}
