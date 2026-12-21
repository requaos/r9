# gates/nix/std-r9-x64.nix — the x86_64 std gate's configuration and
# venue: the chain manifest's tree on a Fossil root, debug=proc, the
# retired std-r9.expect's interactive legs in the tail.
{
  node = ./std-r9-x64-node.nix;
  venue = {
    series = "std-r9-x64";
    boots = 1;
    stageTimeout = 600;
    bootstrap = true;
    imageBootstrap = false;
    baseManifest = "chain";
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "1024M";
    driver = ../x86_64/std-r9-x64.tail;
  };
}
