# Every customization option spelled out at its design default.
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
    background = { image = null; fit = "cover"; color = null; };
    theme = {
      preset = "plan9-classic";
      borderWidth = 4;
      window = { cornerRadius = 0; bevel.enable = false; };
      menu = {
        cornerRadius = 0; itemCornerRadius = 0; itemGap = 0; itemInset = 0;
        itemBevel = { enable = false; thickness = 1; };
      };
      scrollbar = { trackCornerRadius = 0; thumbCornerRadius = 0; };
      colors = {
        desktop = null;
        windowBg = null;
        windowBgUnfocused = null;
        windowFg = null;
        cursor = null;
        focusBorder = null;
        idleBorder = null;
        scrollBg = null;
        scrollThumb = null;
        scrollRule = null;
        menuBg = null;
        menuItemBg = null;
        menuBorder = null;
        menuHover = null;
        menuText = null;
        menuHoverText = null;
        sweep = null;
        selectionBg = null;
        selectionFg = null;
        pointerFill = null;
        pointerOutline = null;
        titleBg = null;
        titleFocused = null;
        titleIdle = null;
        gpuPlaceholder = null;
        vdbarBg = null;
        vdbarActive = null;
        vdbarTab = null;
        vdbarText = null;
        vdbarBadge = null;
      };
    };
    effects = {
      dropShadow = {
        enable = false; offsetX = 4; offsetY = 6; radius = 8; spread = 0;
        color = "#000000"; opacity = 35;
      };
      windowOpacity = { focused = 100; unfocused = 100; };
    };
    shell.font = {
      source = "builtin"; family = "mono"; path = null; scale = 2; size = 0;
      lineSpacing = 2; padding = 6; weight = "normal"; antialias = false;
    };
    input = {
      mouse = { bindings = [ ]; chordWindowMs = 55; chordSlopPx = 4; };
      scroll = { linesPerStep = 1; invert = false; followsPointer = true; wheel.enable = true; };
    };
  };

  system.stateVersion = "2026.12";
}
