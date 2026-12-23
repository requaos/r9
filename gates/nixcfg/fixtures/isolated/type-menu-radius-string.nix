# Wrong type: theme.menu.cornerRadius as a string.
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
    theme.menu.cornerRadius = "12";
  };

  system.stateVersion = "2026.12";
}
