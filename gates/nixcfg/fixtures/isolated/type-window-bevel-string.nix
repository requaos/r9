# Wrong type: theme.window.bevel.enable as a string.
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
    theme.window.bevel.enable = "true";
  };

  system.stateVersion = "2026.12";
}
