# Wrong type: theme.scrollbar.thumbCornerRadius as a string.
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
    theme.scrollbar.thumbCornerRadius = "6";
  };

  system.stateVersion = "2026.12";
}
