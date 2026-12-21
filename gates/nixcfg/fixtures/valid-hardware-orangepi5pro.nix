{ ... }:
{
  imports = [ ../../../nix/hardware/boards/orangepi5pro.nix ];

  networking = {
    sysname = "hw-orangepi5pro";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system = {
    arch = "arm64";
    stateVersion = "2026.12";
  };
}
