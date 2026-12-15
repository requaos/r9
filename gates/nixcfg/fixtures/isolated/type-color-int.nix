# Wrong type: theme.colors.desktop as an integer.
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
    theme.colors.desktop = 7;
  };

  system.stateVersion = "2026.12";
}
