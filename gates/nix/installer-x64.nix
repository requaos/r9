{
  node = ./installer-x64-node.nix;
  venue = {
    series = "installer-r9-x64";
    passMarker = "INSTALLER-X64-PASS";
    bootstrap = false;
    blankRootMiB = 128;
    persistRoot = true;
    stageTimeout = 600;
    driver = ../x86_64/installer-x64.tail;
    stage2 = ./installer-target-x64.nix;
  };
}
