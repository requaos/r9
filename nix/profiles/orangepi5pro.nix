# Default Plan r9 bare-metal desktop configuration for Orange Pi 5 Pro (16 GB).
#
# RK3588S target: 128 GB eMMC bootloader + recovery, 1 TB NVMe primary
# root/boot, AP6256 SDIO Wi-Fi + YT6801 PCIe GbE.  Maps Ctrl+Right-click to
# Plan 9 middle button (button2) as on raspi4b.
{ lib, ... }:
{
  imports = [ ../hardware/boards/orangepi5pro.nix ];

  networking = {
    sysname = lib.mkDefault "orangepi5pro";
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
    kernelProfile = lib.mkDefault "orangepi5proshell";
    root.method = lib.mkDefault "paqfs";
  };

  services.desktop = {
    enable = lib.mkDefault true;
    plumber.enable = lib.mkDefault false;
    effects.dropShadow.enable = lib.mkDefault true;
    input.mouse.bindings = lib.mkDefault [
      "ctrl+right=button2"
    ];

    autoLaunch = lib.mkDefault [ ];
    startupWindows = lib.mkDefault [
      {
        command = "netmgr";
        x = "right";
        y = "top";
        width = 240;
        height = 44;
        label = "netmgr";
      }
      {
        command = "clock";
        x = "right-248";
        y = "top";
        width = 240;
        height = 44;
        label = "clock";
      }
      {
        command = "stats";
        x = "left";
        y = "top";
        width = "full-496";
        height = 44;
        label = "stats";
      }
      {
        command = "rc";
        x = "left";
        y = "top+52";
        width = "full";
        height = "full-52";
        label = "rc";
      }
    ];
  };

  programs = {
    rc.enable = lib.mkDefault true;
    starship.enable = lib.mkDefault true;
  };
}
