# theme.window.cornerRadius above 256 -> E_DESKTOP_RADIUS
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
  };

  system.stateVersion = "2026.12";
}
