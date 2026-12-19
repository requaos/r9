# Relative fallback font path -> E_DESKTOP_PATH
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
    shell.font.fallbackPaths = [ "relative.ttf" ];
  };

  system.stateVersion = "2026.12";
}
