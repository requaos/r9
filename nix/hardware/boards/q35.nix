# QEMU q35 machine board defaults.
{ lib, ... }:
{
  hardware.platform = lib.mkDefault "q35";
  hardware.drivers = {
    virt.virtio.enable = lib.mkDefault true;
  };
}
