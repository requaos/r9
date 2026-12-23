# Every bounded integer at its minimum.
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
    theme.borderWidth = 0;
    theme.window = { cornerRadius = 0; bevel.enable = false; };
    theme.menu = {
      cornerRadius = 0; itemCornerRadius = 0; itemGap = 0; itemInset = 0;
      itemBevel = { enable = false; thickness = 1; };
    };
    theme.scrollbar = { trackCornerRadius = 0; thumbCornerRadius = 0; };
    effects.dropShadow = { enable = true; offsetX = -128; offsetY = -128; radius = 0; spread = 0; opacity = 0; };
    effects.windowOpacity = { focused = 0; unfocused = 0; };
    shell.font = { scale = 1; size = 0; lineSpacing = 0; padding = 0; };
    input.mouse = { chordWindowMs = 0; chordSlopPx = 0; };
    input.scroll.linesPerStep = 1;
    background.fit = "center";
  };

  system.stateVersion = "2026.12";
}
