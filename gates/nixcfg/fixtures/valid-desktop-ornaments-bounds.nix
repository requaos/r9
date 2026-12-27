# Ornament timing at its upper bounds, with explicit default theme/pillar values.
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
      enable = true;
      dwellDelayMs = 3600000;
      growthTickMs = 2000;
      defaultTheme = "by-label";
      pillarLedges = "windows";
      pillarFade = "bayer-dither";
      vineSway = false;
    };
  };

  system.stateVersion = "2026.12";
}
