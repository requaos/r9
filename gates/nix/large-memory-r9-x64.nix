# gates/nix/large-memory-r9-x64.nix — the x86_64 large-memory gate's
# configuration and venue: the largemem manifest's tree on a Fossil root;
# the app wrapper runs one r9-vm boot per R9_MEM_SIZES entry with its
# memory/backing venue values.
{
  node = ./large-memory-r9-x64-node.nix;
  venue = {
    series = "large-memory-r9-x64";
    boots = 1;
    stageTimeout = 900;
    bootstrap = true;
    imageBootstrap = false;
    baseManifest = "largemem";
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "8G";
    driver = ../x86_64/large-memory-r9-x64.tail;
  };
}
