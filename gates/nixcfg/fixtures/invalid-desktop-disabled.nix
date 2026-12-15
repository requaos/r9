# customization is validated while the desktop is disabled -> E_DESKTOP_COLOR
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
    enable = false;
    theme.colors.menuBg = "#ggg";
  };

  system.stateVersion = "2026.12";
}
