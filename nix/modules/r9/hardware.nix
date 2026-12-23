# Composable hardware platform, device tree and driver options and assertions.
{ config, lib, ... }:

let
  inherit (lib) mkEnableOption mkOption types;

  hardwareLib = import ../../lib/hardware.nix { inherit lib; };

  normalizedArch = hardwareLib.normalizeArch config.system.arch;
  drivers = config.hardware.drivers;

  platformAllowed =
    hardwareLib.platformAllowed config.hardware.platform normalizedArch;
  archViolations = hardwareLib.driverArchViolations drivers normalizedArch;
  depViolations = hardwareLib.driverDepViolations drivers;
  unknownFeatures =
    hardwareLib.unknownExtraFeatures config.hardware.extraKernelFeatures;

  driverArchMessage =
    if archViolations == [ ] then
      "enabled hardware driver requires a specific system.arch"
    else
      let def = builtins.head archViolations;
      in "hardware.drivers.${def.subsystem}.${def.driver}.enable requires system.arch '${def.requiredArch}' (got '${normalizedArch}')";

  driverDepMessage =
    if depViolations == [ ] then
      "enabled hardware driver has an unsatisfied driver dependency"
    else
      let def = builtins.head depViolations;
      in "hardware.drivers.${def.subsystem}.${def.driver}.enable has an unsatisfied driver dependency";

  unknownFeatureMessage =
    if unknownFeatures == [ ] then
      "hardware.extraKernelFeatures entry is not a known driver kernel feature"
    else
      "hardware.extraKernelFeatures entry '${builtins.head unknownFeatures}' is not a known driver kernel feature";

in
{
  options.hardware = {
    platform = mkOption {
      type = types.enum [
        "virt"
        "q35"
        "raspi3b"
        "raspi4b"
        "orangepi5pro"
        "orangepi_rv2"
      ];
      default =
        if config.system.arch == "aarch64" || config.system.arch == "arm64" then "virt"
        else if config.system.arch == "riscv64" then "orangepi_rv2"
        else "q35";
      description = "Target hardware platform model.";
    };

    dtb = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "Optional device tree blob path.";
    };

    extraKernelFeatures = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Additional drv-* kernel features appended to kernelFeatures.";
    };

    drivers = {
      virt = {
        virtio.enable = mkEnableOption "virtio driver";
      };
      bus = {
        dwcPcie.enable = mkEnableOption "DesignWare PCIe driver";
        bcm2711Pcie.enable = mkEnableOption "BCM2711 PCIe driver";
        bcm2711Bus.enable = mkEnableOption "BCM2711 bus driver";
        xhci.enable = mkEnableOption "xHCI USB host driver";
        usbHid.enable = mkEnableOption "USB HID driver";
        dwc2.enable = mkEnableOption "DWC2 USB controller driver";
      };
      storage = {
        nvme.enable = mkEnableOption "NVMe storage driver";
        sdhci.enable = mkEnableOption "SDHCI storage driver";
        dwMshc.enable = mkEnableOption "DesignWare MSHC storage driver";
      };
      network = {
        dwmac4.enable = mkEnableOption "DWMAC4 Ethernet driver";
        yt6801.enable = mkEnableOption "YT6801 Ethernet driver";
        phyYt8531.enable = mkEnableOption "YT8531 PHY driver";
        k1Emac.enable = mkEnableOption "K1 EMAC Ethernet driver";
        bcmGenet.enable = mkEnableOption "BCM GENET Ethernet driver";
        phyBcm54213.enable = mkEnableOption "BCM54213 PHY driver";
        ap6256BtWpa.enable = mkEnableOption "AP6256 Bluetooth/WPA driver";
        brcmfmac.enable = mkEnableOption "Broadcom FullMAC Wi-Fi driver";
      };
      serial = {
        uart16550.enable = mkEnableOption "16550 UART driver";
      };
      irq = {
        gicv3Its.enable = mkEnableOption "GICv3 ITS interrupt controller driver";
        plic.enable = mkEnableOption "PLIC interrupt controller driver";
      };
      soc = {
        rk3588.enable = mkEnableOption "RK3588 SoC driver";
        rk3588Aux.enable = mkEnableOption "RK3588 auxiliary drivers";
        rk3588ThermalFan.enable = mkEnableOption "RK3588 thermal/fan driver";
        k1.enable = mkEnableOption "SpacemiT K1 SoC driver";
        k1Aux.enable = mkEnableOption "SpacemiT K1 auxiliary drivers";
        bcm2711Aux.enable = mkEnableOption "BCM2711 auxiliary drivers";
      };
      gpu = {
        mali.enable = mkEnableOption "Mali-G610 GPU driver";
      };
      display = {
        simplefb.enable = mkEnableOption "simple framebuffer driver";
        vc4.enable = mkEnableOption "VC4 display driver";
        v3d.enable = mkEnableOption "V3D GPU driver";
        vop2.enable = mkEnableOption "Rockchip VOP2 display controller driver";
        rockchipHdmi.enable = mkEnableOption "Rockchip native HDMI QP/HDPTX driver";
        rockchipDp.enable = mkEnableOption "Rockchip DP TX display driver";
        lt8711uxd.enable = mkEnableOption "Lontium LT8711UXD bridge driver";
      };
      npu = {
        rknn.enable = mkEnableOption "RKNN compute-only NPU driver";
      };
      media = {
        bcm2711Hevc.enable = mkEnableOption "BCM2711 HEVC media driver";
        bcm2711Unicam.enable = mkEnableOption "BCM2711 Unicam media driver";
      };
      audio = {
        es8388.enable = mkEnableOption "ES8388 audio driver";
        bcm2711Audio.enable = mkEnableOption "BCM2711 audio driver";
      };
    };
  };

  config.system.assertions = [
    {
      code = "E_HW_PLATFORM_ARCH";
      assertion = platformAllowed;
      message = "hardware.platform '${config.hardware.platform}' is not supported on system.arch '${normalizedArch}'";
    }
    {
      code = "E_HW_DRIVER_ARCH";
      assertion = archViolations == [ ];
      message = driverArchMessage;
    }
    {
      code = "E_HW_DRIVER_DEP";
      assertion = depViolations == [ ];
      message = driverDepMessage;
    }
    {
      code = "E_HW_UNKNOWN_FEATURE";
      assertion = unknownFeatures == [ ];
      message = unknownFeatureMessage;
    }
  ];
}
