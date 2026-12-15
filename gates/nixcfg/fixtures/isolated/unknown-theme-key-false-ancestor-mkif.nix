# Unknown option theme.accent under a false mkIf on services.desktop.
{ lib, ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop = lib.mkIf false { theme.accent = "#ffffff"; };

  system.stateVersion = "2026.12";
}
