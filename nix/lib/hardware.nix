# Pure hardware driver metadata, feature closure and validation helpers shared
# by the Nix option module and normalizedSpec projection.
{ lib }:

let
  driverDefs = [
    { subsystem = "virt"; driver = "virtio"; feature = "drv-virtio"; requiredArch = null; }
    { subsystem = "bus"; driver = "dwcPcie"; feature = "drv-dwc-pcie"; requiredArch = null; }
    { subsystem = "bus"; driver = "bcm2711Pcie"; feature = "drv-bcm2711-pcie"; requiredArch = "aarch64"; }
    { subsystem = "bus"; driver = "bcm2711Bus"; feature = "drv-bcm2711-bus"; requiredArch = "aarch64"; }
    { subsystem = "bus"; driver = "xhci"; feature = "drv-xhci"; requiredArch = null; }
    { subsystem = "bus"; driver = "usbHid"; feature = "drv-usb-hid"; requiredArch = null; }
    { subsystem = "bus"; driver = "dwc2"; feature = "drv-dwc2"; requiredArch = null; }
    { subsystem = "storage"; driver = "nvme"; feature = "drv-nvme"; requiredArch = null; }
    { subsystem = "storage"; driver = "sdhci"; feature = "drv-sdhci"; requiredArch = null; }
    { subsystem = "storage"; driver = "dwMshc"; feature = "drv-dw-mshc"; requiredArch = null; }
    { subsystem = "network"; driver = "dwmac4"; feature = "drv-dwmac4"; requiredArch = null; }
    { subsystem = "network"; driver = "yt6801"; feature = "drv-yt6801"; requiredArch = null; }
    { subsystem = "network"; driver = "phyYt8531"; feature = "drv-phy-yt8531"; requiredArch = null; }
    { subsystem = "network"; driver = "k1Emac"; feature = "drv-k1-emac"; requiredArch = "riscv64"; }
    { subsystem = "network"; driver = "bcmGenet"; feature = "drv-bcm-genet"; requiredArch = "aarch64"; }
    { subsystem = "network"; driver = "phyBcm54213"; feature = "drv-phy-bcm54213"; requiredArch = "aarch64"; }
    { subsystem = "network"; driver = "ap6256BtWpa"; feature = "drv-ap6256-bt-wpa"; requiredArch = null; }
    { subsystem = "network"; driver = "brcmfmac"; feature = "drv-brcmfmac"; requiredArch = null; }
    { subsystem = "serial"; driver = "uart16550"; feature = "drv-uart16550"; requiredArch = null; }
    { subsystem = "irq"; driver = "gicv3Its"; feature = "drv-gicv3-its"; requiredArch = null; }
    { subsystem = "irq"; driver = "plic"; feature = "drv-plic"; requiredArch = "riscv64"; }
    { subsystem = "soc"; driver = "rk3588"; feature = "drv-rk3588-soc"; requiredArch = "aarch64"; }
    { subsystem = "soc"; driver = "rk3588Aux"; feature = "drv-rk3588-aux"; requiredArch = "aarch64"; }
    { subsystem = "soc"; driver = "rk3588ThermalFan"; feature = "drv-rk3588-thermal-fan"; requiredArch = "aarch64"; }
    { subsystem = "soc"; driver = "k1"; feature = "drv-k1-soc"; requiredArch = "riscv64"; }
    { subsystem = "soc"; driver = "k1Aux"; feature = "drv-k1-aux"; requiredArch = "riscv64"; }
    { subsystem = "soc"; driver = "bcm2711Aux"; feature = "drv-bcm2711-aux"; requiredArch = "aarch64"; }
    { subsystem = "gpu"; driver = "mali"; feature = "drv-mali"; requiredArch = "aarch64"; }
    { subsystem = "display"; driver = "simplefb"; feature = "drv-simplefb"; requiredArch = null; }
    { subsystem = "display"; driver = "vc4"; feature = "drv-vc4-display"; requiredArch = "aarch64"; }
    { subsystem = "display"; driver = "v3d"; feature = "drv-v3d"; requiredArch = "aarch64"; }
    { subsystem = "display"; driver = "vop2"; feature = "drv-vop2"; requiredArch = "aarch64"; }
    { subsystem = "display"; driver = "rockchipHdmi"; feature = "drv-rockchip-hdmi"; requiredArch = "aarch64"; }
    { subsystem = "display"; driver = "rockchipDp"; feature = "drv-rockchip-dp"; requiredArch = "aarch64"; }
    { subsystem = "display"; driver = "lt8711uxd"; feature = "drv-lt8711uxd"; requiredArch = "aarch64"; }
    { subsystem = "npu"; driver = "rknn"; feature = "drv-rknn"; requiredArch = "aarch64"; }
    { subsystem = "media"; driver = "bcm2711Hevc"; feature = "drv-bcm2711-hevc"; requiredArch = "aarch64"; }
    { subsystem = "media"; driver = "bcm2711Unicam"; feature = "drv-bcm2711-unicam"; requiredArch = "aarch64"; }
    { subsystem = "audio"; driver = "es8388"; feature = "drv-es8388"; requiredArch = null; }
    { subsystem = "audio"; driver = "bcm2711Audio"; feature = "drv-bcm2711-audio"; requiredArch = "aarch64"; }
  ];

  featureDeps = {
    "drv-usb-hid" = [ "drv-xhci" ];
    "drv-yt6801" = [ "drv-dwmac4" "drv-phy-yt8531" ];
    "drv-brcmfmac" = [ "drv-ap6256-bt-wpa" ];
  };

  platformArchs = {
    virt = [ "x86_64" "aarch64" ];
    q35 = [ "x86_64" ];
    raspi3b = [ "aarch64" ];
    raspi4b = [ "aarch64" ];
    orangepi5pro = [ "aarch64" ];
    orangepi_rv2 = [ "riscv64" ];
  };

  normalizeArch = arch:
    if arch == "x86_64" || arch == "amd64" then "x86_64"
    else if arch == "aarch64" || arch == "arm64" then "aarch64"
    else if arch == "riscv64" then "riscv64"
    else arch;

  isEnabled = drivers: def: drivers.${def.subsystem}.${def.driver}.enable;

  expandFeature = feature:
    [ feature ] ++ lib.concatMap expandFeature (featureDeps.${feature} or [ ]);

  dependenciesSatisfied = drivers: def:
    if def.subsystem == "bus" && def.driver == "usbHid" then
      drivers.bus.xhci.enable
    else if def.subsystem == "network" && def.driver == "yt6801" then
      drivers.bus.dwcPcie.enable
      && drivers.network.dwmac4.enable
      && drivers.network.phyYt8531.enable
    else if def.subsystem == "network" && def.driver == "brcmfmac" then
      drivers.network.ap6256BtWpa.enable
      && (drivers.storage.sdhci.enable || drivers.storage.dwMshc.enable)
    else
      true;

  knownFeatures = map (def: def.feature) driverDefs;

in
{
  inherit driverDefs featureDeps platformArchs normalizeArch knownFeatures;

  platformAllowed = platform: arch:
    builtins.elem arch (platformArchs.${platform} or [ ]);

  driverArchViolations = drivers: arch:
    builtins.filter
      (def: isEnabled drivers def && def.requiredArch != null && arch != def.requiredArch)
      driverDefs;

  driverDepViolations = drivers:
    builtins.filter
      (def: isEnabled drivers def && !(dependenciesSatisfied drivers def))
      driverDefs;

  unknownExtraFeatures = extraKernelFeatures:
    builtins.filter
      (feature: !(builtins.elem feature knownFeatures))
      extraKernelFeatures;

  kernelFeatures = drivers: extraKernelFeatures:
    let
      enabledFeatures =
        lib.concatMap
          (def: expandFeature def.feature)
          (builtins.filter (isEnabled drivers) driverDefs);
    in
    lib.sort (a: b: a < b) (lib.unique (enabledFeatures ++ extraKernelFeatures));
}
