# gates/nix/std-a64-node.nix — the aarch64 std gate's node.  The bootfs
# base tree carries the std examples (rhello, thrtest, timetest, synctest,
# fstest, alloctest, proctest, nettest, srvtest, semrace, elftest, Rust
# factotum and factotumtest); the node's closure is the catalog set the
# bootfs manifest stages.  debug=proc supplies the process-exit lines the
# legacy driver reads; stacksmoke replaces the old bootfs termrc's first
# command.
{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virt";

  networking = { sysname = "std01"; domain = "glenda.r9"; };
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
