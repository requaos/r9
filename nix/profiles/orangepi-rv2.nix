# Default Plan r9 Orange Pi RV2 headless bring-up profile.
# Pins the canonical riscv64 architecture, board defaults and boot settings;
# mesh/CPU services stay off for the first serial/paqfs bring-up milestone.
{ lib, ... }:
{
  imports = [ ../hardware/boards/orangepi-rv2.nix ];

  networking = {
    sysname = lib.mkDefault "orangepi-rv2";
    domain = lib.mkDefault "glenda.r9";
  };

  mesh.authority.enable = lib.mkDefault false;
  mesh.join.enable = lib.mkDefault true;
  mesh.discover.enable = lib.mkDefault false;
  services.cpu.enable = lib.mkDefault false;
  services.cpu.migration.enable = lib.mkDefault false;

  system = {
    arch = "riscv64";
    stateVersion = "2026.12";
  };

  boot = {
    kernelProfile = lib.mkDefault "orangepi_rv2";
    root.method = lib.mkDefault "paqfs";
  };

  programs.rc.enable = lib.mkDefault true;

  environment.systemPackages = lib.mkDefault [
    "init"
    "rc"
    "cat"
    "ls"
    "inst"
    "r9-rebuild"
  ];
}
