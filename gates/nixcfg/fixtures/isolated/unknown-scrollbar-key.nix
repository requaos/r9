# Unknown option: theme.scrollbar.ruleCornerRadius.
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
    theme.scrollbar.ruleCornerRadius = 1;
  };

  system.stateVersion = "2026.12";
}
