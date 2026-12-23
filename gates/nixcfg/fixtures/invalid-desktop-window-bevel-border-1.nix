# window bevel with borderWidth 1 -> E_DESKTOP_BORDER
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
    theme.borderWidth = 1;
    theme.window.bevel.enable = true;
  };

  system.stateVersion = "2026.12";
}
