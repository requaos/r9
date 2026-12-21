# gates/nix/churn-r9-x64.nix — the x86_64 churn gate's configuration and
# venue: the churn manifest's tree on a Fossil root, net-free, the
# q35churnshell kernel profile (kernel-x64) with the per-exit heap marker.
{
  node = ./churn-r9-x64-node.nix;
  venue = {
    series = "churn-r9-x64";
    boots = 1;
    stageTimeout = 2700;
    bootstrap = true;
    imageBootstrap = false;
    baseManifest = "churn";
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "1024M";
    network = "none";
    driver = ../x86_64/churn-r9-x64.tail;
  };
}
