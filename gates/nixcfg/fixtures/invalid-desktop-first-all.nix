# every group invalid: background.image reported first -> E_DESKTOP_PATH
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
    background = { image = "wall.png"; fit = "zoom"; color = "blue"; };
    theme = { preset = "neon"; borderWidth = 99; colors.desktop = "#1"; };
    effects.dropShadow = { offsetX = 999; color = "x"; opacity = 999; };
    effects.windowOpacity.focused = 999;
    shell.font = { source = "ttf"; family = "sans"; scale = 0; weight = "thin"; };
    input.mouse = { bindings = [ "bad" "bad" ]; chordWindowMs = 999; };
    input.scroll.linesPerStep = 0;
  };

  system.stateVersion = "2026.12";
}
