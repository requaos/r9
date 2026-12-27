# First failure: input scroll before ornaments timing -> E_DESKTOP_SCROLL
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
    input.scroll.linesPerStep = 0;
    ornaments.dwellDelayMs = -1;
  };

  system.stateVersion = "2026.12";
}
