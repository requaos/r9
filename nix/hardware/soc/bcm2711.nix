# Broadcom BCM2711 SoC driver defaults.
{ lib, ... }:
{
  hardware.drivers = {
    soc = {
      bcm2711Aux.enable = lib.mkDefault true;
    };
    bus = {
      bcm2711Pcie.enable = lib.mkDefault true;
      bcm2711Bus.enable = lib.mkDefault true;
    };
  };
}
