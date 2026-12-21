{ ... }:
{
  networking = {
    sysname = "hw-bad-unknown-feature";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system = {
    arch = "aarch64";
    stateVersion = "2026.12";
  };

  hardware.extraKernelFeatures = [ "drv-not-a-real-driver" ];
}
