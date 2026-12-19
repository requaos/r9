# TTF Nerd Font with fallback path and disabled true-color.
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
    shell = {
      trueColor = false;
      font = {
        source = "ttf";
        path = "/lib/font/ttf/JetBrainsMonoNerdFontMono-Regular.ttf";
        fallbackPaths = [ "/lib/font/ttf/SymbolsNerdFontMono-Regular.otf" ];
        size = 16;
        antialias = true;
      };
    };
  };

  system.stateVersion = "2026.12";
}
