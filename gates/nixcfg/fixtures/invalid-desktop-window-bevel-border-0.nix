# window bevel with borderWidth 0 -> E_DESKTOP_BORDER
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
    theme.borderWidth = 0;
    theme.window.bevel.enable = true;
  };

  system.stateVersion = "2026.12";
}
