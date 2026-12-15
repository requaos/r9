# Bindings merged across modules; mkDefault, mkForce and mkIf over customization.
{ config, lib, ... }:
{
  imports = [ ./profiles/desktop-common.nix ];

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
      borderWidth = lib.mkForce 2;
    };
    input.mouse.bindings = [ "shift+right=cut" "meta+left=paste" ];
    effects.windowOpacity.unfocused = lib.mkIf config.services.desktop.effects.dropShadow.enable 90;
    shell.font.weight = lib.mkIf (config.services.desktop.theme.preset == "light") "bold";
  };

  system.stateVersion = "2026.12";
}
