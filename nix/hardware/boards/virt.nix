# Generic virt machine board defaults.
{ lib, ... }:
{
  hardware.platform = lib.mkDefault "virt";
  hardware.drivers = {
    virt.virtio.enable = lib.mkDefault true;
    storage.nvme.enable = lib.mkDefault true;
  };
}
