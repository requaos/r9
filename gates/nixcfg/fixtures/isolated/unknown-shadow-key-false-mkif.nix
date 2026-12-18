# Unknown option effects.dropShadow.blur under an mkIf that is false.
{ config, lib, ... }:
{
  networking = {
    sysname = "desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  services.desktop.effects.dropShadow = lib.mkIf config.services.desktop.enable { blur = 3; };

  system.stateVersion = "2026.12";
}
