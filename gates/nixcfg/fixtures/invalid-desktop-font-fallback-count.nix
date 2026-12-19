# More than 8 fallback font paths -> E_DESKTOP_PATH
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
    shell.font.fallbackPaths = [
      "/lib/font/ttf/a.ttf" "/lib/font/ttf/b.ttf" "/lib/font/ttf/c.ttf"
      "/lib/font/ttf/d.ttf" "/lib/font/ttf/e.ttf" "/lib/font/ttf/f.ttf"
      "/lib/font/ttf/g.ttf" "/lib/font/ttf/h.ttf" "/lib/font/ttf/i.ttf"
    ];
  };

  system.stateVersion = "2026.12";
}
