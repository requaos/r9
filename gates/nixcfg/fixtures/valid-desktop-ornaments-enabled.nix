# Ornaments enabled with every setting at a non-default valid value.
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
      dwellDelayMs = 250;
      growthTickMs = 50;
      defaultTheme = "pillars";
      pillarLedges = "screen-bottom";
      pillarFade = "smooth-alpha";
      vineSway = true;
    };
  };

  system.stateVersion = "2026.12";
}
