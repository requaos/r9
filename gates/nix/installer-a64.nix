{
  node = ./installer-a64-node.nix;
  venue = {
    series = "installer-r9";
    passMarker = "INSTALLER-PASS";
    bootstrap = false;
    blankRootMiB = 128;
    persistRoot = true;
    machine = "virt,gic-version=3";
    stageTimeout = 600;
    driver = ../aarch64/installer-a64.tail;
    stage2 = ./installer-target-a64.nix;
  };
}
