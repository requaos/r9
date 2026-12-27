# gates/nix/desktop-a64.nix — the aarch64 desktop gate: its node and venue
# (T8.7).  Host-side venue only; the node is the shared desktop module plus
# the architecture's arm64 choices.
{
  node = ./desktop-a64-node.nix;

  venue = {
    series = "desktop-a64";
    passMarker = "DESKTOP-A64-PASS";
    accel = "hvf";
    smp = 4;
    gpu = "2d";
    gpuXres = 1024;
    gpuYres = 768;
    input = true;
    sound = true;
    display = "none";
    kernelParams = [ "gpu_res=1024x768" "desktop_autologin=1" ];
    boots = 2;
    persistRoot = true;
    imageBootstrap = true;
    installerMode = "none";
    # The live-switch boot writes gen-0002 beside gen-0001; the 1 GiB image
    # fills on the second generation's source trees (T8.6 used 8 GiB).
    imageSizeMiB = 8192;
    stageTimeout = 600;
    driver = ../aarch64/desktop-a64.tail;

    extraConfigs = {
      "cfg/r9/configuration-gen2.nix" = { module = ./desktop-a64-gen2-node.nix; };
    };
    extraFiles = {
      "cfg/r9/check-a2.rc" = ./desktop-a64-check.rc;
    };
  };
}
