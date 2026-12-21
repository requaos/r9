{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virt";
  boot.root = {
    method = "fossil";
    device = "#S/sdF0/data";
    budgetMiB = 64;
  };

  networking = { sysname = "inst01"; domain = "glenda.r9"; };
  mesh.join = {
    enable = true;
    rootCaPub = "0000000000000000000000000000000000000000000000000000000000000000";
  };
  boot.nvram.partition = "ram-ephemeral";
  services.crlsync.enable = false;
  mesh.discover.enable = false;
  services.cpu.migration.enable = false;
  programs.git.enable = false;
  services.webfs.enable = false;
  system.stateVersion = "2026.12";
}
