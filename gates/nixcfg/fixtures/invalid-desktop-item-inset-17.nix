# theme.menu.itemInset above 16 -> E_DESKTOP_MENU_LAYOUT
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
    theme.menu.itemInset = 17;
  };

  system.stateVersion = "2026.12";
}
