# First failure: ornaments pillar before startup windows -> E_DESKTOP_ORNAMENT_PILLAR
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
    ornaments.pillarLedges = "ceiling";
    startupWindows = [ { command = "rc"; x = 0; y = 0; width = 1; height = 1; workspace = 65; } ];
  };

  system.stateVersion = "2026.12";
}
