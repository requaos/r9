# dropShadow.radius above 64 -> E_DESKTOP_SHADOW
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
    effects.dropShadow.radius = 65;
  };

  system.stateVersion = "2026.12";
}
