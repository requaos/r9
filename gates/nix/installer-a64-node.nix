{ ... }:
{
  system.arch = "aarch64";
  boot.loader.firmware = "virt";
  boot.kernelProfile = "virt";
  boot.root.method = "paqfs";
  boot.initrd.profile = "install";

  networking = { sysname = "installer"; domain = "glenda.r9"; };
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
