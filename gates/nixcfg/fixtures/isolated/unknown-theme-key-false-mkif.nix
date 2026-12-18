# Unknown option theme.accent under a false mkIf.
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

  services.desktop.theme = lib.mkIf false { accent = "#ffffff"; };

  system.stateVersion = "2026.12";
}
