# SpacemiT K1 SoC driver defaults.
{ lib, ... }:
{
  hardware.drivers = {
    soc = {
      k1.enable = lib.mkDefault true;
      k1Aux.enable = lib.mkDefault true;
    };
    irq = {
      plic.enable = lib.mkDefault true;
    };
    serial = {
      uart16550.enable = lib.mkDefault true;
    };
    bus = {
      dwcPcie.enable = lib.mkDefault true;
    };
  };
}
