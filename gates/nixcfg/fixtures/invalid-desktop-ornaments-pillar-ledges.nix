# Unknown ornaments.pillarLedges -> E_DESKTOP_ORNAMENT_PILLAR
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
  };

  system.stateVersion = "2026.12";
}
