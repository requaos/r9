# Ornament settings are validated while the desktop is disabled -> E_DESKTOP_ORNAMENT_THEME
{ ... }:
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
    ornaments.enable = false;
    ornaments.defaultTheme = "neon";
  };

  system.stateVersion = "2026.12";
}
