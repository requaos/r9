# Default Plan r9 Orange Pi RV2 headless bring-up profile (A3 schema/profile plumbing).
# The userland image manifest and SD installer packaging remain pending; this profile
# pins the canonical riscv64 architecture, board defaults and boot settings.
{ lib, ... }:
{
  imports = [ ../hardware/boards/orangepi-rv2.nix ];

  networking = {
    sysname = lib.mkDefault "orangepi-rv2";
    domain = lib.mkDefault "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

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
