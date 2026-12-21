# Raspberry Pi 4B board defaults.
{ lib, ... }:
{
  imports = [ ../soc/bcm2711.nix ];

  hardware.platform = lib.mkDefault "raspi4b";
  hardware.drivers = {
    audio.bcm2711Audio.enable = lib.mkDefault true;
    network = {
      bcmGenet.enable = lib.mkDefault true;
      phyBcm54213.enable = lib.mkDefault true;
      ap6256BtWpa.enable = lib.mkDefault true;
      brcmfmac.enable = lib.mkDefault true;
    };
    storage.sdhci.enable = lib.mkDefault true;
    bus = {
      xhci.enable = lib.mkDefault true;
      usbHid.enable = lib.mkDefault true;
      dwc2.enable = lib.mkDefault true;
    };
  };
}
