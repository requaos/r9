# gates/minimega/images/nodes/cpu03.nix — canonical compute persona node image.
{ arch, ... }:
let
  isArm = arch == "aarch64" || arch == "arm64";
in
{
  boot.kernelProfile = if isArm then "virtmm" else "q35mm";
  boot.loader.firmware = if isArm then "virt" else "bios";

  networking = {
    sysname = "cpu03";
    domain = "lab.r9";
    interfaces = {
      # Relay C: VLAN 122 on ether0, VLAN 123 on ether1; ether0 also carries
      # the pair-share VLAN 120 address in the mesh topology.
      ether0 = { ipv4 = { address = "10.122.0.3/24 10.120.0.13/24"; }; };
      ether1 = { ipv4 = { address = "10.123.0.3/24"; }; };
    };
  };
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
  # Expose the #P multiport console at the ccAgent path before units start.
  # /dev is dev#c, so union a small /tmp directory carrying virtio-ports.
  boot.preActivationCommands = [
    "/bin/echo -n cpu03 > /dev/sysname"
    "/bin/mkdir -p /tmp/vpdir/virtio-ports"
    "/bin/bind '#P' /tmp/vpdir/virtio-ports"
    "/bin/bind -a /tmp/vpdir /dev"
  ];

  services.ccAgent.enable = "always";
  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  environment.systemPackages = [
    "archivetools" "auxtools" "beacon" "bind" "boot" "cat" "coreutils" "devtools"
    "discover" "domctl" "echo" "enroll" "factotum" "init" "ipconfig" "ls"
    "meshsetup" "mount" "nettools" "paqfs" "ramfs" "r9-cc" "rc" "wc"
    "cpusrv" "exportfs" "migd" "migctl" "r9-infer" "r9sl" "rio"
  ];
  environment.variables.PATH = "/bin";
}
