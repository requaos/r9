# ornaments.growthTickMs above 2000 -> E_DESKTOP_ORNAMENT_TIMING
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
    ornaments.growthTickMs = 2001;
  };

  system.stateVersion = "2026.12";
}
