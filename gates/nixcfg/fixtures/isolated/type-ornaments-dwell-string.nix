# Wrong type: ornaments.dwellDelayMs as a string.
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
    ornaments.dwellDelayMs = "10000";
  };

  system.stateVersion = "2026.12";
}
