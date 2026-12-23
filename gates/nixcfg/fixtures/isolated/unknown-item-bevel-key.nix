# Unknown option: theme.menu.itemBevel.color.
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
    theme.menu.itemBevel.color = "#ffffff";
  };

  system.stateVersion = "2026.12";
}
