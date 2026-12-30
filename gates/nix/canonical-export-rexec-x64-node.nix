# gates/nix/canonical-export-rexec-x64-node.nix — a guest of the canonical
# export/rexec fixture: the cpu manifest's tree on a Fossil root, BIOS q35,
# launch-base termrc.  (The ISO form of this gate staged the same tree as a
# boot module; at 234 MB it no longer fits the kernel's 64 MiB stash.)  Both
# guests take this module, so they share one image and differ only by MAC and
# by which /is4/canonical-export-rexec-guest-?.rc their tail runs — the
# scripts, the fixture material under /is4 and the coreutils aliases the
# scripts type ride the venue's extraFiles (nix/gates/canonical-export-rexec-
# x64.sh writes that list per run).
{ ... }:
{
  system.arch = "x86_64";
  boot.loader.firmware = "bios";
  boot.kernelProfile = "q35";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 96;
  };
  boot.initrd.packages = [ "boot" ];

  networking = { sysname = "canonical-export-rexec"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  environment.systemPackages = [
    "coreutils" "echo" "cat" "nettools" "factotum" "bind" "mount"
  ];
  environment.variables.PATH = "/bin";

  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";
}
