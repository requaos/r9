# window radius before menu radius -> E_DESKTOP_RADIUS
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
    theme.window.cornerRadius = 257;
    theme.menu.cornerRadius = 65;
  };

  system.stateVersion = "2026.12";
}
