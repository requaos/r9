# Explicit aarch64 (arm64 alias) architecture configuration covering arch-specific
# boot/loader/r9sl options and standalone + alias r9pkgs programs.
{ config, lib, pkgs, ... }:
{
  networking = {
    sysname = "a64desk";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system = {
    arch = "arm64";
    autoUpgrade.enable = true;
    stateVersion = "2026.12";
  };

  boot = {
    loader.firmware = "virt";
    kernelProfile = "virtdesktop";
    service = "terminal";
  };

  services = {
    cpu.enable = true;
    gpu = {
      enable = true;
      inferDaemon.enable = true;
    };
    desktop = {
      enable = true;
      plumber.enable = true;
    };
    r9sl.enable = true;
    upas.enable = true;
    ccAgent.enable = "always";
  };

  environment.systemPackages = with pkgs; [
    init
    echo
    ls
    wc
    cpu
    pkgs.import
    samterm
    astro
    crop
    getmap
    graph
    kbmap
    pkgs.map
    mug
    plot
    resample
    scat
    screenlock
    tweak
    v210
    yuv
  ];
}
