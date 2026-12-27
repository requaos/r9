# gates/minimega/images/nodes/cpu05.nix — canonical compute persona node image.
{ arch, ... }:
let
  isArm = arch == "aarch64" || arch == "arm64";
in
{
  boot.kernelProfile = if isArm then "virtmm" else "q35mm";
  boot.loader.firmware = if isArm then "virt" else "bios";

  networking = { sysname = "cpu05"; domain = "lab.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };
  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";

  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 64;
  };
  boot.initrd.packages = [ "boot" ];
  boot.nvram.partition = "ram-ephemeral";
  boot.postBootCommands = [ ];
  # termrc starts a fallback r9-cc before activation; stop that arg-bearing
  # instance before the configured r9-cc unit starts so the supervisor owns the port.
  boot.preActivationCommands = [
    "/bin/sleep 0.5"
    "r9cc_old=`{/bin/ps -a | /bin/awk '/r9[-]cc .*virtio-ports.cc/ {print $2}'}"
    "for(p in $r9cc_old) {"
    "  /bin/echo kill > /proc/$p/note"
    "}"
    "/bin/sleep 0"
  ];

  services.ccAgent.enable = "always";
  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  environment.systemPackages = [
    "archivetools" "beacon" "bind" "boot" "cat" "coreutils" "devtools"
    "discover" "domctl" "echo" "enroll" "factotum" "init" "ipconfig" "ls"
    "meshsetup" "mount" "nettools" "paqfs" "ramfs" "r9-cc" "rc" "wc"
    "cpusrv" "exportfs" "migd" "migctl" "r9-infer" "r9sl" "rio"
  ];
  environment.variables.PATH = "/bin";
}
