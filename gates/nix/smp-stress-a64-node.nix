# gates/nix/smp-stress-a64-node.nix — the aarch64 two-CPU stress gate's node.
# The bootfs base tree stages the same member set the retired manifest
# assembled; the node's closure names the catalog packages it carries.  The
# venue's boot string supplies aeadloop=1 (the in-kernel 9P2000.aead
# loopback server) and debug=proc through boot.debug.flags.
{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virt";

  networking = { sysname = "smp01"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };
  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 128;
  };
  boot.debug.flags = [ "proc" ];
  boot.kernelParams = [ "aeadloop=1" ];
  boot.initrd.packages = [ "boot" ];
  boot.postBootCommands = [ "/arm64/bin/stacksmoke" ];

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  environment.systemPackages = [
    "archivetools"
    "beacon"
    "bind"
    "boot"
    "cat"
    "coreutils"
    "devtools"
    "discover"
    "domctl"
    "echo"
    "enroll"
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
  environment.variables.PATH = "/bin";
}
