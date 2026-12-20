{
  node = ./fossil-root-x64-node.nix;
  venue = {
    series = "fossil-root-r9-x64";
    passMarker = "FOSSIL-ROOT-PASS";
    boots = 2;
    persistRoot = true;
    stageTimeout = 600;
    bootstrap = false;
    imageBootstrap = false;
    imageSizeMiB = 128;
    imageBudgetMiB = 64;
    memory = "512M";
    firmware = "uefi";
    driver = ../x86_64/fossil-root-uefi-x64.tail;
  };
}
