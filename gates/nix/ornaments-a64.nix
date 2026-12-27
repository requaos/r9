# aarch64 Rio living-window ornaments QEMU gate: the symmetric twin of
# gates/nix/ornaments-x64.nix on the headless HVF/TCG virtio-gpu 2D venue.
{
  node = ./ornaments-a64-node.nix;

  venue = {
    series = "rio-living-window-ornaments-a64";
    passMarker = "RIO-ORNAMENTS-A64-PASS";
    boots = 2;
    persistRoot = true;
    stageTimeout = 900;

    display = "none";
    gpu = "2d";
    gpuXres = 1024;
    gpuYres = 768;
    input = true;
    sound = true;

    imageBootstrap = false;
    baseManifest = "desktop-base";
    imageSizeMiB = 1024;
    imageBudgetMiB = 128;
    kernelParams = [ "gpu_res=1024x768" "desktop_autologin=1" ];

    driver = ../aarch64/ornament-a64.tail;

    extraFiles = {
      "cfg/r9/ornament-gate.rc" = {
        content = builtins.readFile ./ornament-gate.rc;
        mode = "0755";
      };
      "cfg/r9/ornament-classic.cfg" = ./ornament-classic.cfg;
    };
  };
}
