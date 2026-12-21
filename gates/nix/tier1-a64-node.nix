# gates/nix/tier1-a64-node.nix — the aarch64 tier-1 sweep's node: the
# bootfs userland on a Fossil root with the launch-base termrc.  The old
# driver typed one line at the prompt, `rc /lib/tier1-sweep.rc r9`; it is
# boot.postBootCommands here, and gates/aarch64/tier1-a64.tail computes
# the expected marker sets from the pinned tree as the old script did.
{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virt";

  networking = { sysname = "tier101"; domain = "glenda.r9"; };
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
  boot.initrd.packages = [ "boot" ];
  boot.postBootCommands = [
    "/arm64/bin/stacksmoke"
    "echo '% rc /lib/tier1-sweep.rc r9'"
    "rc /lib/tier1-sweep.rc r9"
  ];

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
