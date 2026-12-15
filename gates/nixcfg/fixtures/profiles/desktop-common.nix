{ config, lib, ... }:
{
  services.desktop = {
    theme = {
      preset = lib.mkDefault "light";
      borderWidth = 3;
    };
    input.mouse.bindings = [ "ctrl+right=button2" "alt+left=plumb" ];
    input.scroll.linesPerStep = lib.mkDefault 3;
    effects = lib.mkIf config.services.desktop.enable {
      dropShadow.enable = true;
    };
  };
}
