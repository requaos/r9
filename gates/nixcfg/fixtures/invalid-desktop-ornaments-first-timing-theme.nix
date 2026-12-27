# First failure: ornaments timing before theme and pillar -> E_DESKTOP_ORNAMENT_TIMING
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
      dwellDelayMs = 3600001;
      growthTickMs = 1;
      defaultTheme = "neon";
      pillarLedges = "ceiling";
    };
  };

  system.stateVersion = "2026.12";
}
