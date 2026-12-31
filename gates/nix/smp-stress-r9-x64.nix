# gates/nix/smp-stress-r9-x64.nix — the x86_64 two-CPU stress gate's
# configuration and venue: the smpstress manifest's tree on a Fossil root,
# aeadloop=1 on the boot string, two CPUs.
{
  node = ./smp-stress-r9-x64-node.nix;
  venue = {
    series = "smp-stress-r9-x64";
    boots = 1;
    stageTimeout = 1800; # TCG: the three-worker stress stage alone ran past 600 s
    bootstrap = true;
    imageBootstrap = false;
    baseManifest = "smpstress";
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "1024M";
    driver = ../x86_64/smp-stress-r9-x64.tail;
  };
}
