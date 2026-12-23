# Unknown option: theme.menu.width.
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
    theme.menu.width = 100;
  };

  system.stateVersion = "2026.12";
}
