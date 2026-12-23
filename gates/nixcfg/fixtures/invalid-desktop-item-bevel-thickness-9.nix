# theme.menu.itemBevel.thickness above 8 -> E_DESKTOP_BEVEL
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
    theme.menu.itemBevel.thickness = 9;
  };

  system.stateVersion = "2026.12";
}
