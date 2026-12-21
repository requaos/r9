# gates/nix/cpu-a64-node.nix — the aarch64 cpu fixture gate's node
# (LB-4 Step 6): the bootfs base tree on a Fossil root, kernelProfile
# virtcpu (the devcap-carrying kernel, with `sd` for the root's #S at PCI
# slot 3), cpu service so init runs /rc/bin/cpurc and then its own rc.  The
# launch base's cpurc runs the activation; the retired fixture cpurc is
# staged at /rc/bin/cpurc-fixture (venue.extraFiles) and invoked verbatim as
# a post-boot hook, keeping its seven markers in the guest.  Its stat leg
# expects the kernel's wstat/remove refusals on /lib/namespace (the old
# devroot root was read-only; the Fossil root is writable), so the hook
# first takes a private namespace copy and binds the kernel pseudo-file
# /dev/time over /lib/namespace: DEV_CONS refuses wstat and remove with the
# same namec errors as devroot, and OREAD returns bytes for the read leg.
{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virtcpu";
  boot.service = "cpu";

  networking = { sysname = "cpu01"; domain = "glenda.r9"; };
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
    "rfork n"
    "/bin/bind /dev/time /lib/namespace"
    "/bin/rc -c /rc/bin/cpurc-fixture"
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
