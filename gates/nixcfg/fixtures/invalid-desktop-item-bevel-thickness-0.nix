# theme.menu.itemBevel.thickness below 1 -> E_DESKTOP_BEVEL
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
    theme.menu.itemBevel.thickness = 0;
  };

  system.stateVersion = "2026.12";
}
