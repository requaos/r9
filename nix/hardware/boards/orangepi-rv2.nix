# Orange Pi RV2 board defaults.
{ lib, ... }:
{
  imports = [ ../soc/spacemit-k1.nix ];

  hardware.platform = lib.mkDefault "orangepi_rv2";
  hardware.drivers = {
    storage = {
      nvme.enable = lib.mkDefault true;
      sdhci.enable = lib.mkDefault true;
    };
    network = {
      k1Emac.enable = lib.mkDefault true;
      phyYt8531.enable = lib.mkDefault true;
      ap6256BtWpa.enable = lib.mkDefault true;
      brcmfmac.enable = lib.mkDefault true;
    };
    bus = {
      xhci.enable = lib.mkDefault true;
      usbHid.enable = lib.mkDefault true;
    };
    display.simplefb.enable = lib.mkDefault true;
    audio.es8388.enable = lib.mkDefault true;
  };
}
