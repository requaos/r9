# Wrong type: theme.menu.itemBevel.thickness as a string.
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
    theme.menu.itemBevel.thickness = "2";
  };

  system.stateVersion = "2026.12";
}
