# Unknown ornaments.defaultTheme -> E_DESKTOP_ORNAMENT_THEME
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
    enable = true;
    ornaments.defaultTheme = "neon";
  };

  system.stateVersion = "2026.12";
}
