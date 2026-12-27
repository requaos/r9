# ornaments.growthTickMs below 10 -> E_DESKTOP_ORNAMENT_TIMING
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
    ornaments.growthTickMs = 0;
  };

  system.stateVersion = "2026.12";
}
