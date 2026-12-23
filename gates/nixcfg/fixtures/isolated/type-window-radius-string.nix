# Wrong type: theme.window.cornerRadius as a string.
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
    theme.window.cornerRadius = "10";
  };

  system.stateVersion = "2026.12";
}
