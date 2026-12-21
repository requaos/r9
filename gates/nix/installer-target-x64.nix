{
  node = ./installer-target-x64-node.nix;
  venue = {
    series = "installer-r9-x64";
    passMarker = "INSTALLER-X64-PASS";
    bootstrap = true;
    stageTimeout = 600;
    driver = ../x86_64/installer-target-x64.tail;
  };
}
