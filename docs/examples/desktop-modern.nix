# Sleek modern, mostly flat desktop example.
{ ... }:
{
  services.desktop = {
    enable = true;

    theme = {
      preset = "dark";
      borderWidth = 2;

      window = {
        cornerRadius = 10;
        bevel.enable = false;
      };

      menu = {
        cornerRadius = 12;
        itemCornerRadius = 0;
        itemGap = 2;
        itemInset = 3;
        itemBevel.enable = false;
      };

      scrollbar = {
        trackCornerRadius = 5;
        thumbCornerRadius = 5;
      };

      colors = {
        focusBorder = "#65C5BB";
        idleBorder = "#495563";
        menuBg = "#1B232B";
        menuBorder = "#3D515B";
        menuItemBg = "#273139";
        menuHover = "#28665F";
        menuText = "#E8EDF2";
        menuHoverText = "#FFFFFF";
        scrollBg = "#273139";
        scrollThumb = "#8297AB";
        scrollRule = "#566578";
      };
    };

    effects.dropShadow = {
      enable = true;
      offsetX = 0;
      offsetY = 5;
      radius = 12;
      opacity = 30;
    };
  };
}
