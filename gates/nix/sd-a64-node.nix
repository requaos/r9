# gates/nix/sd-a64-node.nix — the aarch64 virtio-blk persistence gate's node
# (LB-4 Step 4).  The bootfs userland on a Fossil root at #S/sdF0/data with
# debug=proc for the driver's `process N exited: "<status>"` checks; the
# two 64 MiB test disks sit at PCI slots 4 and 5 (#S/sdF1 and #S/sdF2) in
# gates/nix/sd-a64.nix.
{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virt";

  networking = { sysname = "sd01"; domain = "glenda.r9"; };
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
