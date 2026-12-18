# dropShadow.opacity above 100 -> E_DESKTOP_OPACITY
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
    effects.dropShadow.opacity = 101;
  };

  system.stateVersion = "2026.12";
}
