# gates/nix/net-x64-node.nix — the x86_64 net gates' node (net-smoke, its
# venue variants, net-soak and stress): the net manifest's tree on a Fossil
# root, terminal service.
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

  networking = { sysname = "netgate"; domain = "glenda.r9"; };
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
    "bind" "boot" "cat" "coreutils" "echo" "init" "ls" "nettools"
    "paqfs" "rc" "wc"
  ];
  environment.variables.PATH = "/bin";

  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";
}
