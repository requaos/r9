# gates/minimega/images/nodes/fossil01.nix — canonical Fossil/mail/chat storage node image.
{ arch, ... }:
let
  isArm = arch == "aarch64" || arch == "arm64";
in
{
  boot.kernelProfile = if isArm then "virtmm" else "q35mm";
  boot.loader.firmware = if isArm then "virt" else "bios";

  networking = {
    sysname = "fossil01";
    domain = "lab.r9";
    interfaces = {
      # First NIC is the storage VLAN (110); mesh VLAN 120 is ether1.
      ether0 = { ipv4 = "none"; };
      ether1 = { ipv4 = { address = "10.120.0.10/24"; }; };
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
    "/bin/echo -n fossil01 > /dev/sysname"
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
    "chat-rs" "fossilsrv" "upas" "upas-tools" "ventisrv"
  ];
  environment.variables.PATH = "/bin";
}
