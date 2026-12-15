# Unknown option: theme.colors.accent.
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
    theme.colors.accent = "#ffffff";
  };

  system.stateVersion = "2026.12";
}
