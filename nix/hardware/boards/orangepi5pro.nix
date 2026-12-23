# Orange Pi 5 Pro board defaults.
{ lib, ... }:
{
  imports = [ ../soc/rk3588.nix ];

  hardware.platform = lib.mkDefault "orangepi5pro";
  hardware.drivers = {
    storage = {
      nvme.enable = lib.mkDefault true;
      sdhci.enable = lib.mkDefault true;
      dwMshc.enable = lib.mkDefault true;
    };
    network = {
      dwmac4.enable = lib.mkDefault true;
      phyYt8531.enable = lib.mkDefault true;
      yt6801.enable = lib.mkDefault true;
      ap6256BtWpa.enable = lib.mkDefault true;
      brcmfmac.enable = lib.mkDefault true;
    };
    bus = {
      xhci.enable = lib.mkDefault true;
      usbHid.enable = lib.mkDefault true;
    };
    gpu.mali.enable = lib.mkDefault false;
    display = {
      simplefb.enable = lib.mkDefault true;
      vop2.enable = lib.mkDefault false;
      rockchipHdmi.enable = lib.mkDefault false;
      rockchipDp.enable = lib.mkDefault false;
      lt8711uxd.enable = lib.mkDefault false;
    };
    npu.rknn.enable = lib.mkDefault false;
    audio.es8388.enable = lib.mkDefault true;
  };
}
