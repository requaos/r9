# Evidence venue: the Plan 9 file-face case over the generated r9test face,
# with a TGA wallpaper tiled over a solid fallback colour.
{ ... }:
{
  networking = {
    sysname = "evdesk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop = {
    enable = true;
    background = { image = "/lib/wall/test-check.tga"; fit = "tile"; color = "#334455"; };
    theme.preset = "light";
    shell.font = { source = "plan9"; family = "mono"; path = "/lib/font/r9test/r9test.font"; size = 18; antialias = true; };
  };

  system.stateVersion = "2026.12";
}
