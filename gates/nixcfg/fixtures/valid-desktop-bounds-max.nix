# Every bounded integer at its maximum, size at its nonzero minimum alternative.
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
    theme.borderWidth = 16;
    effects.dropShadow = { offsetX = 128; offsetY = 128; radius = 64; spread = 32; opacity = 100; };
    effects.windowOpacity = { focused = 100; unfocused = 100; };
    shell.font = { scale = 6; size = 96; lineSpacing = 32; padding = 32; weight = "bold"; antialias = true; };
    input.mouse = { chordWindowMs = 250; chordSlopPx = 32; };
    input.scroll.linesPerStep = 9223372036854775807;
    background.fit = "tile";
  };

  system.stateVersion = "2026.12";
}
