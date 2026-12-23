# Unknown option: theme.window.shadow.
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
    theme.window.shadow = true;
  };

  system.stateVersion = "2026.12";
}
