# Orange Pi RV2 board defaults.
{ lib, ... }:
{
  imports = [ ../soc/spacemit-k1.nix ];

  hardware.platform = lib.mkDefault "orangepi_rv2";
  hardware.dtb = lib.mkDefault "/boot/spacemit/k1-orangepi-rv2.dtb";
  hardware.drivers = {
    storage = {
      # NVMe stays disabled for initial RV2 bring-up: enable only after the
      # read-only probe and K1 PCIe/NVMe support are validated (plan A4).
      nvme.enable = lib.mkDefault false;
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
