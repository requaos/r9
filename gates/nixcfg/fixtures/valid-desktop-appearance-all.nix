# All appearance geometry options at representative interior values.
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
      preset = "light";
      borderWidth = 6;
      window = { cornerRadius = 20; bevel.enable = true; };
      menu = {
        cornerRadius = 18; itemCornerRadius = 16; itemGap = 8; itemInset = 7;
        itemBevel = { enable = true; thickness = 3; };
      };
      scrollbar = { trackCornerRadius = 9; thumbCornerRadius = 11; };
      colors.menuItemBg = "#A0B0C0";
    };
  };

  system.stateVersion = "2026.12";
}
