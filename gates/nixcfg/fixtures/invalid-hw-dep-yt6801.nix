{ ... }:
{
  networking = {
    sysname = "hw-bad-dep-yt6801";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system = {
    arch = "x86_64";
    stateVersion = "2026.12";
  };

  hardware.drivers.network.yt6801.enable = true;
}
