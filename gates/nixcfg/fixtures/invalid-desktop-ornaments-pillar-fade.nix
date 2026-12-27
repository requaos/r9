# Unknown ornaments.pillarFade -> E_DESKTOP_ORNAMENT_PILLAR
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
    ornaments.pillarFade = "alpha";
  };

  system.stateVersion = "2026.12";
}
