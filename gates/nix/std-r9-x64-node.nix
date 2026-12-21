# gates/nix/std-r9-x64-node.nix — the x86_64 std gate's node: the chain
# manifest's tree on a Fossil root, debug=proc for the process-exit lines
# the driver reads.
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

  networking = { sysname = "std01"; domain = "glenda.r9"; };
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
    "beacon" "bind" "boot" "cat" "coreutils" "discover" "domctl" "echo"
    "factotum" "init" "ls" "mount" "nettools" "paqfs" "ramfs" "rc" "wc"
  ];
  environment.variables.PATH = "/bin";

  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";
}
