# gates/nix/smp-stress-r9-x64-node.nix — the x86_64 two-CPU stress gate's
# node: the smpstress manifest's tree on a Fossil root with aeadloop=1 (the
# in-kernel 9P2000.aead loopback server publishing #M).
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
  boot.kernelParams = [ "aeadloop=1" ];
  boot.initrd.packages = [ "boot" ];

  networking = { sysname = "smp01"; domain = "glenda.r9"; };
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
    "boot" "cat" "coreutils" "echo" "init" "ls" "paqfs" "rc" "wc"
  ];
  environment.variables.PATH = "/bin";

  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";
}
