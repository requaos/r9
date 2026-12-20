# gates/nix/std-suite-x64-node.nix — the std suite x86_64 image's node
# (LB-3 Task 6 measurement).  The package closure matches the catalog names
# the suite manifest stages (xtask/manifests/amd64/suite.toml); the image
# builder injects the real publisher key into mesh.join.rootCaPub, so the
# zero placeholder here only lets the launch plan evaluate on the host.
{ ... }:
{
  networking = {
    sysname = "suite";
    domain = "glenda.r9";
  };

  mesh = {
    join = {
      enable = true;
      rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
    };
    discover.enable = false;
  };

  system = {
    arch = "x86_64";
    stateVersion = "2026.12";
    pkgIndex = "/cfg/r9/pkgs.idx";
  };

  boot = {
    kernelProfile = "q35";
    loader.firmware = "bios";
    root = {
      method = "fossil";
      device = "#S/sdF0/data";
      budgetMiB = 128;
    };
    initrd.packages = [ "boot" ];
  };

  services = {
    cpu.migration.enable = false;
    crlsync.enable = false;
  };
  programs.git.enable = false;

  environment.systemPackages = [
    "beacon"
    "bind"
    "boot"
    "cat"
    "coreutils"
    "discover"
    "domctl"
    "echo"
    "factotum"
    "init"
    "ls"
    "mount"
    "nettools"
    "paqfs"
    "ramfs"
    "rc"
    "wc"
  ];
}
