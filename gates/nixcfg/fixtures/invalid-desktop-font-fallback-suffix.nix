# Fallback font path must end .ttf or .otf -> E_DESKTOP_PATH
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
    shell.font.fallbackPaths = [ "/lib/font/ttf/foo.woff" ];
  };

  system.stateVersion = "2026.12";
}
