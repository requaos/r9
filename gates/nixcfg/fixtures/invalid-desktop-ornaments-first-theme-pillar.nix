# First failure: ornaments defaultTheme before pillar -> E_DESKTOP_ORNAMENT_THEME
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
    ornaments = {
      defaultTheme = "neon";
      pillarLedges = "ceiling";
      pillarFade = "alpha";
    };
  };

  system.stateVersion = "2026.12";
}
