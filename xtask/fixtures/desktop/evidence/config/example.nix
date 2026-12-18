# Evidence venue staged generation: the design §2 example fragment, with the
# wallpaper pointed at the venue's own generated immutable test image.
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
    background = { image = "/lib/wall/test-shore.png"; fit = "fill"; color = "#18252D"; };
    theme = {
      preset = "dark";
      borderWidth = 3;
      colors = { focusBorder = "#65D9BF"; cursor = "#FFCA68"; windowBgUnfocused = "#232830F0"; };
    };
    effects = {
      dropShadow = { enable = true; offsetX = -3; offsetY = 6; radius = 10; spread = 1;
                     color = "#051020CC"; opacity = 40; };
      windowOpacity = { focused = 100; unfocused = 85; };
    };
    shell.font = { source = "builtin"; family = "mono"; scale = 2; lineSpacing = 3; padding = 8; };
    input = {
      mouse.bindings = [ "ctrl+right=button2" "alt+left=button3" "shift+right=cut"
                         "meta+left=paste" "left+right=middle" "ctrl+alt+middle=button1" ];
      scroll = { linesPerStep = 5; invert = true; followsPointer = false; };
    };
  };

  system.stateVersion = "2026.12";
}
