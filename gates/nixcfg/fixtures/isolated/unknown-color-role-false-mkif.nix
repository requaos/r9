# Unknown option theme.colors.accent under a false mkIf while disabled.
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

  services.desktop = {
    enable = false;
    theme.colors = lib.mkIf false { accent = "#ffffff"; };
  };

  system.stateVersion = "2026.12";
}
