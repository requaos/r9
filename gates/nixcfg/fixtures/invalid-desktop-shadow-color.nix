# dropShadow.color without '#' -> E_DESKTOP_COLOR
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
    effects.dropShadow.color = "000000";
  };

  system.stateVersion = "2026.12";
}
