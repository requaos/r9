# Wrong type: theme.menu.itemGap as a string.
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
    theme.menu.itemGap = "4";
  };

  system.stateVersion = "2026.12";
}
