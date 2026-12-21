{ ... }:
{
  networking = {
    sysname = "hw-extra";
    domain = "glenda.r9";
  };

  mesh.authority = {
    enable = true;
    mode = "standalone";
  };

  system = {
    arch = "x86_64";
    stateVersion = "2026.12";
  };

  hardware = {
    platform = "q35";
    drivers.virt.virtio.enable = true;
    extraKernelFeatures = [ "drv-simplefb" ];
  };
}
