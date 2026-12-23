# theme.scrollbar.thumbCornerRadius above 32 -> E_DESKTOP_RADIUS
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
    theme.scrollbar.thumbCornerRadius = 33;
  };

  system.stateVersion = "2026.12";
}
