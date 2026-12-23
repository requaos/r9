# Modern beveled pill-menu example configuration (docs/examples/desktop-modern-3d.nix).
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
    theme = {
      preset = "dark";
      borderWidth = 4;
      window = { cornerRadius = 12; bevel.enable = true; };
      menu = {
        cornerRadius = 14; itemCornerRadius = 11; itemGap = 4; itemInset = 5;
        itemBevel = { enable = true; thickness = 2; };
      };
      scrollbar = { trackCornerRadius = 6; thumbCornerRadius = 6; };
      colors = {
        focusBorder = "#65C5BB"; idleBorder = "#495563"; menuBg = "#182129";
        menuBorder = "#65C5BB"; menuItemBg = "#303D47"; menuHover = "#34766E";
        menuText = "#E8EDF2"; menuHoverText = "#FFFFFF"; scrollBg = "#273139";
        scrollThumb = "#8297AB"; scrollRule = "#566578";
      };
    };
  };

  system.stateVersion = "2026.12";
}
