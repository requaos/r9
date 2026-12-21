# gates/nix/smoke-x64-chain-node.nix — the x86_64 smoke gate's CHAIN leg's
# node (LB-4 Step 1).  The chain manifest's tree (baseManifest = "chain",
# set by the gate file) on a Fossil root, terminal service: the same
# packaged tree the retired nix/gates/smoke-r9-x64.sh composed into the
# chain ISO, now realized by r9Image, with gen-0001 preinstalled on the
# host (imageBootstrap = false) so the first boot runs boot-activate.
#
# No sysname: the chain leg's driver reads #c/sysname unset, writes it,
# and reads it back, so the configuration must not name one (nothing sets
# #c/sysname at boot; r9-rebuild writes it only on an in-guest switch).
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
  boot.initrd.packages = [ "boot" ];

  # A sysname the schema requires — inert at boot: nothing writes
  # #c/sysname until an in-guest switch, and the chain leg's driver proves
  # #c/sysname unset, written, and read back.
  networking = { sysname = "smoke-chain"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  # The chain leg's driver sweeps rc ls cat echo ps (staged by the chain
  # manifest into /amd64/bin, at /bin through the namespace's dir bind) and
  # runs clitest, whose children are /bin/bind and /bin/mount; the catalog
  # closure carries the same tools so gen-0001 binds them too.
  environment.systemPackages = [
    "coreutils" "echo" "cat" "rc" "ls" "bind" "mount"
  ];
  environment.variables.PATH = "/bin";

  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";
}
