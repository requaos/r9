# dropShadow.color before dropShadow.opacity -> E_DESKTOP_COLOR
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
    effects.dropShadow = { color = "black"; opacity = 101; };
  };

  system.stateVersion = "2026.12";
}
