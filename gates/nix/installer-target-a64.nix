{
  node = ./installer-target-a64-node.nix;
  venue = {
    series = "installer-r9";
    passMarker = "INSTALLER-PASS";
    bootstrap = true;
    machine = "virt,gic-version=3";
    stageTimeout = 600;
    driver = ../aarch64/installer-target-a64.tail;
  };
}
