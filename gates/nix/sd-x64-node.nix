# gates/nix/sd-x64-node.nix — node for boot-r9-sd-x64 and
# boot-r9-sd-high-frames-x64 (LB-4 Step 4).
# Fossil root at slot 3 (#S/sdF0) with no indexDevice so the venue's two
# 64 MiB data disks land at slots 4 (#S/sdF1) and 5 (#S/sdF2).
{ ... }:
{
  system.arch = "x86_64";
  boot.loader.firmware = "bios";
  boot.kernelProfile = "q35";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 64;
  };
  boot.debug.flags = [ "proc" ];
  boot.initrd.packages = [ "boot" ];

  networking = { sysname = "sd-x64"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  # baseManifest = "chain" stages /amd64/bin/sdtest, ls, cat, rc, etc.
  environment.systemPackages = [ "coreutils" "echo" "cat" "rc" "ls" ];
  environment.variables.PATH = "/bin";

  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";
}
