# dropShadow.offsetX below -128 -> E_DESKTOP_SHADOW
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
    effects.dropShadow.offsetX = -129;
  };

  system.stateVersion = "2026.12";
}
