# Default Plan r9 bare-metal desktop configuration for Raspberry Pi 4B (8 GB).
#
# Maps Ctrl+Right-click to Plan 9 middle button (button2) by default so
# two-button trackpads such as the Logitech K400+ work cleanly in rio/acme.
{ lib, ... }:
{
  networking = {
    sysname = lib.mkDefault "raspi4b";
    domain = lib.mkDefault "glenda.r9";
  };

  mesh.join.enable = lib.mkDefault true;
  mesh.discover.enable = lib.mkDefault false;
  services.crlsync.enable = lib.mkDefault false;

  system = {
    arch = "arm64";
    stateVersion = "2026.12";
  };

  boot = {
    kernelProfile = lib.mkDefault "raspi4bshell";
    root.method = lib.mkDefault "paqfs";
  };

  services.desktop = {
    enable = lib.mkDefault true;
    plumber.enable = lib.mkDefault false;
    effects.dropShadow.enable = lib.mkDefault true;
    input.mouse.bindings = lib.mkDefault [
      "ctrl+right=button2"
    ];
  };

  programs = {
    rc.enable = lib.mkDefault true;
    starship.enable = lib.mkDefault true;
  };
}
