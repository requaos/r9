# Rockchip RK3588 SoC driver defaults.
{ lib, ... }:
{
  hardware.drivers = {
    soc = {
      rk3588.enable = lib.mkDefault true;
      rk3588Aux.enable = lib.mkDefault true;
      rk3588ThermalFan.enable = lib.mkDefault true;
    };
    irq = {
      gicv3Its.enable = lib.mkDefault true;
    };
    serial = {
      uart16550.enable = lib.mkDefault true;
    };
    bus = {
      dwcPcie.enable = lib.mkDefault true;
    };
  };
}
