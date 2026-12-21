# gates/nix/venti-scale-x64-node.nix — node for the manual x86_64 300 TiB Venti/Fossil scale gate (LB-4 Step 4).
{ ... }:
{
  system.arch = "x86_64";
  boot.loader.firmware = "bios";
  boot.kernelProfile = "q35";

  networking = { sysname = "venti-scale"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };
  system.stateVersion = "2026.12";
  system.pkgIndex = "/cfg/r9/pkgs.idx";

  # No indexDevice: slot 3 is the Fossil root (#S/sdF0) and slot 4 is the 300 TiB Venti disk (#S/sdF1).
  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 64;
  };
  boot.initrd.packages = [ "boot" ];

  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;

  environment.systemPackages = [ "coreutils" "echo" "cat" ];
  environment.variables = {
    PATH = "/bin";
    VENTITEST_DEVICE = "#S/sdF1/data";
  };
}
