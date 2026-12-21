# gates/nix/cpu-session-x64-b-node.nix — client half of the x86_64 cpusrv
# session gate (cpu manifest on a Fossil root, boot.service = "terminal").
{ ... }:
{
  system.arch = "x86_64";
  boot.loader.firmware = "bios";
  boot.kernelProfile = "q35";
  boot.service = "terminal";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 96;
  };
  boot.initrd.packages = [ "boot" ];

  networking = { sysname = "cpu-session-b"; domain = "glenda.r9"; };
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
    "coreutils" "echo" "cat" "nettools" "factotum" "cpusrv" "bind" "mount" "ramfs"
  ];
  environment.variables.PATH = "/bin";

  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";
}
