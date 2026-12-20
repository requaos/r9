{
  node = ./fossil-root-a64-node.nix;
  venue = {
    series = "fossil-root-r9";
    passMarker = "FOSSIL-ROOT-PASS";
    boots = 2;
    persistRoot = true;
    stageTimeout = 600;
    bootstrap = false;
    imageBootstrap = false;
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    machine = "virt,gic-version=3";
    driver = ../aarch64/fossil-root-a64.tail;
  };
}
