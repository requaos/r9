# Disabled desktop with dormant non-default ornament settings at lower timing bounds.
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
    ornaments = {
      enable = false;
      dwellDelayMs = 0;
      growthTickMs = 10;
      defaultTheme = "moss";
      pillarLedges = "screen-bottom";
      pillarFade = "smooth-alpha";
      vineSway = true;
    };
  };

  system.stateVersion = "2026.12";
}
