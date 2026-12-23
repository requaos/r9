# theme.menu.cornerRadius above 64 -> E_DESKTOP_RADIUS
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
    theme.menu.cornerRadius = 65;
  };

  system.stateVersion = "2026.12";
}
