//! Hardware platform, device tree and driver option tree, projection and
//! validation.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Arch, DefaultRule, LeafType, OptionNode, get_submap, group, json_object, json_opt_str,
    json_str, json_str_list, leaf, normalize_arch, opt_bool, opt_str, opt_str_list,
};
use crate::error::NixCfgError;
use crate::value::AnnotatedValue;

const DRIVER_ENABLE: OptionNode =
    group(&[("enable", leaf(LeafType::Bool, DefaultRule::Bool(false)))]);

const VIRT_DRIVERS: OptionNode = group(&[("virtio", DRIVER_ENABLE)]);

const BUS_DRIVERS: OptionNode = group(&[
    ("dwcPcie", DRIVER_ENABLE),
    ("bcm2711Pcie", DRIVER_ENABLE),
    ("bcm2711Bus", DRIVER_ENABLE),
    ("xhci", DRIVER_ENABLE),
    ("usbHid", DRIVER_ENABLE),
    ("dwc2", DRIVER_ENABLE),
]);

const STORAGE_DRIVERS: OptionNode = group(&[
    ("nvme", DRIVER_ENABLE),
    ("sdhci", DRIVER_ENABLE),
    ("dwMshc", DRIVER_ENABLE),
]);

const NETWORK_DRIVERS: OptionNode = group(&[
    ("dwmac4", DRIVER_ENABLE),
    ("yt6801", DRIVER_ENABLE),
    ("phyYt8531", DRIVER_ENABLE),
    ("k1Emac", DRIVER_ENABLE),
    ("bcmGenet", DRIVER_ENABLE),
    ("phyBcm54213", DRIVER_ENABLE),
    ("ap6256BtWpa", DRIVER_ENABLE),
    ("brcmfmac", DRIVER_ENABLE),
]);

const SERIAL_DRIVERS: OptionNode = group(&[("uart16550", DRIVER_ENABLE)]);

const IRQ_DRIVERS: OptionNode = group(&[("gicv3Its", DRIVER_ENABLE), ("plic", DRIVER_ENABLE)]);

const SOC_DRIVERS: OptionNode = group(&[
    ("rk3588", DRIVER_ENABLE),
    ("rk3588Aux", DRIVER_ENABLE),
    ("rk3588ThermalFan", DRIVER_ENABLE),
    ("k1", DRIVER_ENABLE),
    ("k1Aux", DRIVER_ENABLE),
    ("bcm2711Aux", DRIVER_ENABLE),
]);

const GPU_DRIVERS: OptionNode = group(&[("mali", DRIVER_ENABLE)]);

const DISPLAY_DRIVERS: OptionNode = group(&[
    ("simplefb", DRIVER_ENABLE),
    ("vc4", DRIVER_ENABLE),
    ("v3d", DRIVER_ENABLE),
    ("vop2", DRIVER_ENABLE),
    ("rockchipHdmi", DRIVER_ENABLE),
    ("rockchipDp", DRIVER_ENABLE),
    ("lt8711uxd", DRIVER_ENABLE),
]);

const NPU_DRIVERS: OptionNode = group(&[("rknn", DRIVER_ENABLE)]);

const MEDIA_DRIVERS: OptionNode =
    group(&[("bcm2711Hevc", DRIVER_ENABLE), ("bcm2711Unicam", DRIVER_ENABLE)]);

const AUDIO_DRIVERS: OptionNode =
    group(&[("es8388", DRIVER_ENABLE), ("bcm2711Audio", DRIVER_ENABLE)]);

const HARDWARE_DRIVERS: OptionNode = group(&[
    ("virt", VIRT_DRIVERS),
    ("bus", BUS_DRIVERS),
    ("storage", STORAGE_DRIVERS),
    ("network", NETWORK_DRIVERS),
    ("serial", SERIAL_DRIVERS),
    ("irq", IRQ_DRIVERS),
    ("soc", SOC_DRIVERS),
    ("gpu", GPU_DRIVERS),
    ("display", DISPLAY_DRIVERS),
    ("npu", NPU_DRIVERS),
    ("media", MEDIA_DRIVERS),
    ("audio", AUDIO_DRIVERS),
]);

pub(super) const HARDWARE: OptionNode = group(&[
    (
        "platform",
        leaf(
            LeafType::Enum(&[
                "virt",
                "q35",
                "raspi3b",
                "raspi4b",
                "orangepi5pro",
                "orangepi_rv2",
            ]),
            DefaultRule::HardwarePlatform,
        ),
    ),
    ("dtb", leaf(LeafType::NullOrStr, DefaultRule::Null)),
    ("extraKernelFeatures", leaf(LeafType::ListOfStr, DefaultRule::List(&[]))),
    ("drivers", HARDWARE_DRIVERS),
]);

pub(super) fn default_platform(arch: &str) -> &'static str {
    match normalize_arch(arch) {
        Some("aarch64") => "virt",
        Some("riscv64") => "orangepi_rv2",
        _ => "q35",
    }
}

struct DriverDef {
    key: &'static str,
    feature: &'static str,
    required_arch: Option<&'static str>,
}

const DRIVER_DEFS: &[DriverDef] = &[
    DriverDef { key: "virt.virtio", feature: "drv-virtio", required_arch: None },
    DriverDef { key: "bus.dwcPcie", feature: "drv-dwc-pcie", required_arch: None },
    DriverDef { key: "bus.bcm2711Pcie", feature: "drv-bcm2711-pcie", required_arch: Some("aarch64") },
    DriverDef { key: "bus.bcm2711Bus", feature: "drv-bcm2711-bus", required_arch: Some("aarch64") },
    DriverDef { key: "bus.xhci", feature: "drv-xhci", required_arch: None },
    DriverDef { key: "bus.usbHid", feature: "drv-usb-hid", required_arch: None },
    DriverDef { key: "bus.dwc2", feature: "drv-dwc2", required_arch: None },
    DriverDef { key: "storage.nvme", feature: "drv-nvme", required_arch: None },
    DriverDef { key: "storage.sdhci", feature: "drv-sdhci", required_arch: None },
    DriverDef { key: "storage.dwMshc", feature: "drv-dw-mshc", required_arch: None },
    DriverDef { key: "network.dwmac4", feature: "drv-dwmac4", required_arch: None },
    DriverDef { key: "network.yt6801", feature: "drv-yt6801", required_arch: None },
    DriverDef { key: "network.phyYt8531", feature: "drv-phy-yt8531", required_arch: None },
    DriverDef { key: "network.k1Emac", feature: "drv-k1-emac", required_arch: Some("riscv64") },
    DriverDef { key: "network.bcmGenet", feature: "drv-bcm-genet", required_arch: Some("aarch64") },
    DriverDef {
        key: "network.phyBcm54213",
        feature: "drv-phy-bcm54213",
        required_arch: Some("aarch64"),
    },
    DriverDef { key: "network.ap6256BtWpa", feature: "drv-ap6256-bt-wpa", required_arch: None },
    DriverDef { key: "network.brcmfmac", feature: "drv-brcmfmac", required_arch: None },
    DriverDef { key: "serial.uart16550", feature: "drv-uart16550", required_arch: None },
    DriverDef { key: "irq.gicv3Its", feature: "drv-gicv3-its", required_arch: None },
    DriverDef { key: "irq.plic", feature: "drv-plic", required_arch: Some("riscv64") },
    DriverDef { key: "soc.rk3588", feature: "drv-rk3588-soc", required_arch: Some("aarch64") },
    DriverDef { key: "soc.rk3588Aux", feature: "drv-rk3588-aux", required_arch: Some("aarch64") },
    DriverDef {
        key: "soc.rk3588ThermalFan",
        feature: "drv-rk3588-thermal-fan",
        required_arch: Some("aarch64"),
    },
    DriverDef { key: "soc.k1", feature: "drv-k1-soc", required_arch: Some("riscv64") },
    DriverDef { key: "soc.k1Aux", feature: "drv-k1-aux", required_arch: Some("riscv64") },
    DriverDef { key: "soc.bcm2711Aux", feature: "drv-bcm2711-aux", required_arch: Some("aarch64") },
    DriverDef { key: "gpu.mali", feature: "drv-mali", required_arch: Some("aarch64") },
    DriverDef { key: "display.simplefb", feature: "drv-simplefb", required_arch: None },
    DriverDef { key: "display.vc4", feature: "drv-vc4-display", required_arch: Some("aarch64") },
    DriverDef { key: "display.v3d", feature: "drv-v3d", required_arch: Some("aarch64") },
    DriverDef { key: "display.vop2", feature: "drv-vop2", required_arch: Some("aarch64") },
    DriverDef {
        key: "display.rockchipHdmi",
        feature: "drv-rockchip-hdmi",
        required_arch: Some("aarch64"),
    },
    DriverDef {
        key: "display.rockchipDp",
        feature: "drv-rockchip-dp",
        required_arch: Some("aarch64"),
    },
    DriverDef {
        key: "display.lt8711uxd",
        feature: "drv-lt8711uxd",
        required_arch: Some("aarch64"),
    },
    DriverDef { key: "npu.rknn", feature: "drv-rknn", required_arch: Some("aarch64") },
    DriverDef { key: "media.bcm2711Hevc", feature: "drv-bcm2711-hevc", required_arch: Some("aarch64") },
    DriverDef {
        key: "media.bcm2711Unicam",
        feature: "drv-bcm2711-unicam",
        required_arch: Some("aarch64"),
    },
    DriverDef { key: "audio.es8388", feature: "drv-es8388", required_arch: None },
    DriverDef { key: "audio.bcm2711Audio", feature: "drv-bcm2711-audio", required_arch: Some("aarch64") },
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtDriversSpec {
    pub virtio: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BusDriversSpec {
    pub dwc_pcie: bool,
    pub bcm2711_pcie: bool,
    pub bcm2711_bus: bool,
    pub xhci: bool,
    pub usb_hid: bool,
    pub dwc2: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StorageDriversSpec {
    pub nvme: bool,
    pub sdhci: bool,
    pub dw_mshc: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetworkDriversSpec {
    pub dwmac4: bool,
    pub yt6801: bool,
    pub phy_yt8531: bool,
    pub k1_emac: bool,
    pub bcm_genet: bool,
    pub phy_bcm54213: bool,
    pub ap6256_bt_wpa: bool,
    pub brcmfmac: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SerialDriversSpec {
    pub uart16550: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IrqDriversSpec {
    pub gicv3_its: bool,
    pub plic: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SocDriversSpec {
    pub rk3588: bool,
    pub rk3588_aux: bool,
    pub rk3588_thermal_fan: bool,
    pub k1: bool,
    pub k1_aux: bool,
    pub bcm2711_aux: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GpuDriversSpec {
    pub mali: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DisplayDriversSpec {
    pub simplefb: bool,
    pub vc4: bool,
    pub v3d: bool,
    pub vop2: bool,
    pub rockchip_hdmi: bool,
    pub rockchip_dp: bool,
    pub lt8711uxd: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NpuDriversSpec {
    pub rknn: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MediaDriversSpec {
    pub bcm2711_hevc: bool,
    pub bcm2711_unicam: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioDriversSpec {
    pub es8388: bool,
    pub bcm2711_audio: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HardwareDriversSpec {
    pub virt: VirtDriversSpec,
    pub bus: BusDriversSpec,
    pub storage: StorageDriversSpec,
    pub network: NetworkDriversSpec,
    pub serial: SerialDriversSpec,
    pub irq: IrqDriversSpec,
    pub soc: SocDriversSpec,
    pub gpu: GpuDriversSpec,
    pub display: DisplayDriversSpec,
    pub npu: NpuDriversSpec,
    pub media: MediaDriversSpec,
    pub audio: AudioDriversSpec,
}

impl HardwareDriversSpec {
    pub fn is_enabled(&self, key: &str) -> bool {
        match key {
            "virt.virtio" => self.virt.virtio,
            "bus.dwcPcie" => self.bus.dwc_pcie,
            "bus.bcm2711Pcie" => self.bus.bcm2711_pcie,
            "bus.bcm2711Bus" => self.bus.bcm2711_bus,
            "bus.xhci" => self.bus.xhci,
            "bus.usbHid" => self.bus.usb_hid,
            "bus.dwc2" => self.bus.dwc2,
            "storage.nvme" => self.storage.nvme,
            "storage.sdhci" => self.storage.sdhci,
            "storage.dwMshc" => self.storage.dw_mshc,
            "network.dwmac4" => self.network.dwmac4,
            "network.yt6801" => self.network.yt6801,
            "network.phyYt8531" => self.network.phy_yt8531,
            "network.k1Emac" => self.network.k1_emac,
            "network.bcmGenet" => self.network.bcm_genet,
            "network.phyBcm54213" => self.network.phy_bcm54213,
            "network.ap6256BtWpa" => self.network.ap6256_bt_wpa,
            "network.brcmfmac" => self.network.brcmfmac,
            "serial.uart16550" => self.serial.uart16550,
            "irq.gicv3Its" => self.irq.gicv3_its,
            "irq.plic" => self.irq.plic,
            "soc.rk3588" => self.soc.rk3588,
            "soc.rk3588Aux" => self.soc.rk3588_aux,
            "soc.rk3588ThermalFan" => self.soc.rk3588_thermal_fan,
            "soc.k1" => self.soc.k1,
            "soc.k1Aux" => self.soc.k1_aux,
            "soc.bcm2711Aux" => self.soc.bcm2711_aux,
            "gpu.mali" => self.gpu.mali,
            "display.simplefb" => self.display.simplefb,
            "display.vc4" => self.display.vc4,
            "display.v3d" => self.display.v3d,
            "display.vop2" => self.display.vop2,
            "display.rockchipHdmi" => self.display.rockchip_hdmi,
            "display.rockchipDp" => self.display.rockchip_dp,
            "display.lt8711uxd" => self.display.lt8711uxd,
            "npu.rknn" => self.npu.rknn,
            "media.bcm2711Hevc" => self.media.bcm2711_hevc,
            "media.bcm2711Unicam" => self.media.bcm2711_unicam,
            "audio.es8388" => self.audio.es8388,
            "audio.bcm2711Audio" => self.audio.bcm2711_audio,
            _ => false,
        }
    }

    fn dependencies_satisfied(&self, key: &str) -> bool {
        match key {
            "bus.usbHid" => self.bus.xhci,
            "network.yt6801" => {
                self.bus.dwc_pcie && self.network.dwmac4 && self.network.phy_yt8531
            }
            "network.brcmfmac" => {
                self.network.ap6256_bt_wpa && (self.storage.sdhci || self.storage.dw_mshc)
            }
            _ => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardwareSpec {
    pub platform: String,
    pub dtb: Option<String>,
    pub drivers: HardwareDriversSpec,
    pub extra_kernel_features: Vec<String>,
    pub kernel_features: Vec<String>,
}

impl HardwareSpec {
    pub fn validate(&self, arch: Arch) -> Result<(), NixCfgError> {
        let arch_str = arch.as_str();
        let platform_allowed = match arch_str {
            "x86_64" => matches!(self.platform.as_str(), "virt" | "q35"),
            "aarch64" => {
                matches!(
                    self.platform.as_str(),
                    "virt" | "raspi3b" | "raspi4b" | "orangepi5pro"
                )
            }
            "riscv64" => self.platform == "orangepi_rv2",
            _ => false,
        };
        if !platform_allowed {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_HW_PLATFORM_ARCH",
                message: format!(
                    "hardware.platform '{}' is not supported on system.arch '{}'",
                    self.platform, arch_str
                ),
            });
        }

        for def in DRIVER_DEFS {
            if self.drivers.is_enabled(def.key)
                && let Some(required) = def.required_arch
                && arch_str != required
            {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_HW_DRIVER_ARCH",
                    message: format!(
                        "hardware.drivers.{}.enable requires system.arch '{required}' (got '{arch_str}')",
                        def.key
                    ),
                });
            }
        }

        for def in DRIVER_DEFS {
            if self.drivers.is_enabled(def.key) && !self.drivers.dependencies_satisfied(def.key) {
                return Err(NixCfgError::SchemaInvariant {
                    code: "E_HW_DRIVER_DEP",
                    message: format!(
                        "hardware.drivers.{}.enable has an unsatisfied driver dependency",
                        def.key
                    ),
                });
            }
        }

        if let Some(unknown) = self
            .extra_kernel_features
            .iter()
            .find(|feature| !DRIVER_DEFS.iter().any(|def| def.feature == feature.as_str()))
        {
            return Err(NixCfgError::SchemaInvariant {
                code: "E_HW_UNKNOWN_FEATURE",
                message: format!(
                    "hardware.extraKernelFeatures entry '{unknown}' is not a known driver kernel feature"
                ),
            });
        }

        Ok(())
    }
}

fn feature_dependencies(feature: &str) -> &'static [&'static str] {
    match feature {
        "drv-usb-hid" => &["drv-xhci"],
        "drv-yt6801" => &["drv-dwmac4", "drv-phy-yt8531"],
        "drv-brcmfmac" => &["drv-ap6256-bt-wpa"],
        _ => &[],
    }
}

fn collect_feature(feature: &str, out: &mut BTreeSet<String>) {
    if !out.insert(feature.to_owned()) {
        return;
    }
    for dependency in feature_dependencies(feature) {
        collect_feature(dependency, out);
    }
}

fn compute_kernel_features(
    drivers: &HardwareDriversSpec,
    extra_kernel_features: &[String],
) -> Vec<String> {
    let mut features = BTreeSet::new();
    for def in DRIVER_DEFS {
        if drivers.is_enabled(def.key) {
            collect_feature(def.feature, &mut features);
        }
    }
    for extra in extra_kernel_features {
        features.insert(extra.clone());
    }
    features.into_iter().collect()
}

pub(super) fn extract_hardware(
    root: &BTreeMap<String, AnnotatedValue>,
    arch: Arch,
) -> Result<HardwareSpec, NixCfgError> {
    let hardware = get_submap(root, "hardware")?;
    let platform = opt_str(&hardware, "hardware.platform", "platform")?
        .unwrap_or_else(|| default_platform(arch.as_str()).to_owned());
    let dtb = opt_str(&hardware, "hardware.dtb", "dtb")?;
    let extra_kernel_features =
        opt_str_list(&hardware, "hardware.extraKernelFeatures", "extraKernelFeatures")?
            .unwrap_or_default();

    let drivers_map = get_submap(&hardware, "drivers")?;
    let virt = get_submap(&drivers_map, "virt")?;
    let bus = get_submap(&drivers_map, "bus")?;
    let storage = get_submap(&drivers_map, "storage")?;
    let network = get_submap(&drivers_map, "network")?;
    let serial = get_submap(&drivers_map, "serial")?;
    let irq = get_submap(&drivers_map, "irq")?;
    let soc = get_submap(&drivers_map, "soc")?;
    let gpu = get_submap(&drivers_map, "gpu")?;
    let display = get_submap(&drivers_map, "display")?;
    let npu = get_submap(&drivers_map, "npu")?;
    let media = get_submap(&drivers_map, "media")?;
    let audio = get_submap(&drivers_map, "audio")?;

    let drivers = HardwareDriversSpec {
        virt: VirtDriversSpec { virtio: driver_enabled(&virt, "virt", "virtio")? },
        bus: BusDriversSpec {
            dwc_pcie: driver_enabled(&bus, "bus", "dwcPcie")?,
            bcm2711_pcie: driver_enabled(&bus, "bus", "bcm2711Pcie")?,
            bcm2711_bus: driver_enabled(&bus, "bus", "bcm2711Bus")?,
            xhci: driver_enabled(&bus, "bus", "xhci")?,
            usb_hid: driver_enabled(&bus, "bus", "usbHid")?,
            dwc2: driver_enabled(&bus, "bus", "dwc2")?,
        },
        storage: StorageDriversSpec {
            nvme: driver_enabled(&storage, "storage", "nvme")?,
            sdhci: driver_enabled(&storage, "storage", "sdhci")?,
            dw_mshc: driver_enabled(&storage, "storage", "dwMshc")?,
        },
        network: NetworkDriversSpec {
            dwmac4: driver_enabled(&network, "network", "dwmac4")?,
            yt6801: driver_enabled(&network, "network", "yt6801")?,
            phy_yt8531: driver_enabled(&network, "network", "phyYt8531")?,
            k1_emac: driver_enabled(&network, "network", "k1Emac")?,
            bcm_genet: driver_enabled(&network, "network", "bcmGenet")?,
            phy_bcm54213: driver_enabled(&network, "network", "phyBcm54213")?,
            ap6256_bt_wpa: driver_enabled(&network, "network", "ap6256BtWpa")?,
            brcmfmac: driver_enabled(&network, "network", "brcmfmac")?,
        },
        serial: SerialDriversSpec {
            uart16550: driver_enabled(&serial, "serial", "uart16550")?,
        },
        irq: IrqDriversSpec {
            gicv3_its: driver_enabled(&irq, "irq", "gicv3Its")?,
            plic: driver_enabled(&irq, "irq", "plic")?,
        },
        soc: SocDriversSpec {
            rk3588: driver_enabled(&soc, "soc", "rk3588")?,
            rk3588_aux: driver_enabled(&soc, "soc", "rk3588Aux")?,
            rk3588_thermal_fan: driver_enabled(&soc, "soc", "rk3588ThermalFan")?,
            k1: driver_enabled(&soc, "soc", "k1")?,
            k1_aux: driver_enabled(&soc, "soc", "k1Aux")?,
            bcm2711_aux: driver_enabled(&soc, "soc", "bcm2711Aux")?,
        },
        gpu: GpuDriversSpec { mali: driver_enabled(&gpu, "gpu", "mali")? },
        display: DisplayDriversSpec {
            simplefb: driver_enabled(&display, "display", "simplefb")?,
            vc4: driver_enabled(&display, "display", "vc4")?,
            v3d: driver_enabled(&display, "display", "v3d")?,
            vop2: driver_enabled(&display, "display", "vop2")?,
            rockchip_hdmi: driver_enabled(&display, "display", "rockchipHdmi")?,
            rockchip_dp: driver_enabled(&display, "display", "rockchipDp")?,
            lt8711uxd: driver_enabled(&display, "display", "lt8711uxd")?,
        },
        npu: NpuDriversSpec { rknn: driver_enabled(&npu, "npu", "rknn")? },
        media: MediaDriversSpec {
            bcm2711_hevc: driver_enabled(&media, "media", "bcm2711Hevc")?,
            bcm2711_unicam: driver_enabled(&media, "media", "bcm2711Unicam")?,
        },
        audio: AudioDriversSpec {
            es8388: driver_enabled(&audio, "audio", "es8388")?,
            bcm2711_audio: driver_enabled(&audio, "audio", "bcm2711Audio")?,
        },
    };
    let kernel_features = compute_kernel_features(&drivers, &extra_kernel_features);
    Ok(HardwareSpec { platform, dtb, drivers, extra_kernel_features, kernel_features })
}

fn driver_enabled(
    group_map: &BTreeMap<String, AnnotatedValue>,
    group_name: &str,
    driver_name: &str,
) -> Result<bool, NixCfgError> {
    let driver_map = get_submap(group_map, driver_name)?;
    let path = format!("hardware.drivers.{group_name}.{driver_name}.enable");
    Ok(opt_bool(&driver_map, &path, "enable")?.unwrap_or(false))
}

pub(super) fn hardware_json(hardware: &HardwareSpec) -> String {
    let enable = |value: bool| json_object(vec![("enable", value.to_string())]);
    let drivers = &hardware.drivers;

    let virt_json = json_object(vec![("virtio", enable(drivers.virt.virtio))]);
    let bus_json = json_object(vec![
        ("dwcPcie", enable(drivers.bus.dwc_pcie)),
        ("bcm2711Pcie", enable(drivers.bus.bcm2711_pcie)),
        ("bcm2711Bus", enable(drivers.bus.bcm2711_bus)),
        ("xhci", enable(drivers.bus.xhci)),
        ("usbHid", enable(drivers.bus.usb_hid)),
        ("dwc2", enable(drivers.bus.dwc2)),
    ]);
    let storage_json = json_object(vec![
        ("nvme", enable(drivers.storage.nvme)),
        ("sdhci", enable(drivers.storage.sdhci)),
        ("dwMshc", enable(drivers.storage.dw_mshc)),
    ]);
    let network_json = json_object(vec![
        ("dwmac4", enable(drivers.network.dwmac4)),
        ("yt6801", enable(drivers.network.yt6801)),
        ("phyYt8531", enable(drivers.network.phy_yt8531)),
        ("k1Emac", enable(drivers.network.k1_emac)),
        ("bcmGenet", enable(drivers.network.bcm_genet)),
        ("phyBcm54213", enable(drivers.network.phy_bcm54213)),
        ("ap6256BtWpa", enable(drivers.network.ap6256_bt_wpa)),
        ("brcmfmac", enable(drivers.network.brcmfmac)),
    ]);
    let serial_json = json_object(vec![("uart16550", enable(drivers.serial.uart16550))]);
    let irq_json = json_object(vec![
        ("gicv3Its", enable(drivers.irq.gicv3_its)),
        ("plic", enable(drivers.irq.plic)),
    ]);
    let soc_json = json_object(vec![
        ("rk3588", enable(drivers.soc.rk3588)),
        ("rk3588Aux", enable(drivers.soc.rk3588_aux)),
        ("rk3588ThermalFan", enable(drivers.soc.rk3588_thermal_fan)),
        ("k1", enable(drivers.soc.k1)),
        ("k1Aux", enable(drivers.soc.k1_aux)),
        ("bcm2711Aux", enable(drivers.soc.bcm2711_aux)),
    ]);
    let display_json = json_object(vec![
        ("simplefb", enable(drivers.display.simplefb)),
        ("vc4", enable(drivers.display.vc4)),
        ("v3d", enable(drivers.display.v3d)),
        ("vop2", enable(drivers.display.vop2)),
        ("rockchipHdmi", enable(drivers.display.rockchip_hdmi)),
        ("rockchipDp", enable(drivers.display.rockchip_dp)),
        ("lt8711uxd", enable(drivers.display.lt8711uxd)),
    ]);
    let gpu_json = json_object(vec![("mali", enable(drivers.gpu.mali))]);
    let npu_json = json_object(vec![("rknn", enable(drivers.npu.rknn))]);
    let media_json = json_object(vec![
        ("bcm2711Hevc", enable(drivers.media.bcm2711_hevc)),
        ("bcm2711Unicam", enable(drivers.media.bcm2711_unicam)),
    ]);
    let audio_json = json_object(vec![
        ("es8388", enable(drivers.audio.es8388)),
        ("bcm2711Audio", enable(drivers.audio.bcm2711_audio)),
    ]);

    let drivers_json = json_object(vec![
        ("virt", virt_json),
        ("bus", bus_json),
        ("storage", storage_json),
        ("network", network_json),
        ("serial", serial_json),
        ("irq", irq_json),
        ("soc", soc_json),
        ("gpu", gpu_json),
        ("display", display_json),
        ("npu", npu_json),
        ("media", media_json),
        ("audio", audio_json),
    ]);

    json_object(vec![
        ("platform", json_str(&hardware.platform)),
        ("dtb", json_opt_str(&hardware.dtb)),
        ("drivers", drivers_json),
        ("extraKernelFeatures", json_str_list(&hardware.extra_kernel_features)),
        ("kernelFeatures", json_str_list(&hardware.kernel_features)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hardware(platform: &str) -> HardwareSpec {
        HardwareSpec {
            platform: platform.to_owned(),
            dtb: None,
            drivers: HardwareDriversSpec::default(),
            extra_kernel_features: Vec::new(),
            kernel_features: Vec::new(),
        }
    }

    fn expect_code(result: Result<(), NixCfgError>, code: &'static str) {
        match result {
            Err(NixCfgError::SchemaInvariant { code: actual, .. }) => assert_eq!(actual, code),
            other => panic!("expected [{code}], got {other:?}"),
        }
    }

    #[test]
    fn option_tree_covers_43_hardware_leaves() {
        fn walk(
            prefix: &mut Vec<String>,
            node: &'static OptionNode,
            paths: &mut Vec<(String, LeafType, DefaultRule)>,
        ) {
            for (name, child) in node.children {
                prefix.push((*name).to_owned());
                match child.kind {
                    super::super::OptionKind::Group => walk(prefix, child, paths),
                    super::super::OptionKind::Leaf(leaf_type) => {
                        paths.push((prefix.join("."), leaf_type, child.default));
                    }
                }
                prefix.pop();
            }
        }
        let mut all = Vec::new();
        walk(&mut Vec::new(), &HARDWARE, &mut all);
        assert_eq!(all.len(), 43);
        assert!(all.iter().any(|(path, kind, default)| {
            path == "platform"
                && *kind
                    == LeafType::Enum(&[
                        "virt",
                        "q35",
                        "raspi3b",
                        "raspi4b",
                        "orangepi5pro",
                        "orangepi_rv2",
                    ])
                && *default == DefaultRule::HardwarePlatform
        }));
        assert!(all.iter().any(|(path, kind, default)| {
            path == "dtb" && *kind == LeafType::NullOrStr && *default == DefaultRule::Null
        }));
        assert!(all.iter().any(|(path, kind, default)| {
            path == "extraKernelFeatures"
                && *kind == LeafType::ListOfStr
                && *default == DefaultRule::List(&[])
        }));
        for accelerator in [
            "drivers.gpu.mali.enable",
            "drivers.display.vop2.enable",
            "drivers.display.rockchipHdmi.enable",
            "drivers.display.rockchipDp.enable",
            "drivers.display.lt8711uxd.enable",
            "drivers.npu.rknn.enable",
        ] {
            assert!(
                all.iter().any(|(path, _, _)| path == accelerator),
                "missing accelerator leaf {accelerator}"
            );
        }
        let enables: Vec<_> =
            all.iter().filter(|(path, _, _)| path.ends_with(".enable")).collect();
        assert_eq!(enables.len(), 40);
        assert!(enables.iter().all(|(_, kind, default)| {
            *kind == LeafType::Bool && *default == DefaultRule::Bool(false)
        }));
    }

    #[test]
    fn platform_default_depends_on_arch() {
        assert_eq!(default_platform("x86_64"), "q35");
        assert_eq!(default_platform("amd64"), "q35");
        assert_eq!(default_platform("aarch64"), "virt");
        assert_eq!(default_platform("arm64"), "virt");
        assert_eq!(default_platform("riscv64"), "orangepi_rv2");
    }

    #[test]
    fn platform_arch_validation() {
        assert!(hardware("q35").validate(Arch::X86_64).is_ok());
        assert!(hardware("virt").validate(Arch::X86_64).is_ok());
        assert!(hardware("virt").validate(Arch::Aarch64).is_ok());
        assert!(hardware("raspi3b").validate(Arch::Aarch64).is_ok());
        assert!(hardware("raspi4b").validate(Arch::Aarch64).is_ok());
        assert!(hardware("orangepi5pro").validate(Arch::Aarch64).is_ok());
        assert!(hardware("orangepi_rv2").validate(Arch::Riscv64).is_ok());
        expect_code(hardware("raspi4b").validate(Arch::X86_64), "E_HW_PLATFORM_ARCH");
        expect_code(hardware("q35").validate(Arch::Aarch64), "E_HW_PLATFORM_ARCH");
        expect_code(hardware("orangepi_rv2").validate(Arch::X86_64), "E_HW_PLATFORM_ARCH");
        expect_code(hardware("orangepi_rv2").validate(Arch::Aarch64), "E_HW_PLATFORM_ARCH");
        expect_code(hardware("bogus").validate(Arch::Aarch64), "E_HW_PLATFORM_ARCH");
    }

    #[test]
    fn driver_arch_validation_uses_canonical_order() {
        let mut hw = hardware("virt");
        hw.drivers.bus.bcm2711_pcie = true;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_ARCH");
        assert!(hw.validate(Arch::Aarch64).is_ok());

        let mut hw = hardware("virt");
        hw.drivers.irq.plic = true;
        expect_code(hw.validate(Arch::Aarch64), "E_HW_DRIVER_ARCH");

        let mut hw = hardware("virt");
        hw.drivers.network.k1_emac = true;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_ARCH");
    }

    #[test]
    fn driver_dependency_validation() {
        let mut hw = hardware("q35");
        hw.drivers.bus.usb_hid = true;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_DEP");
        hw.drivers.bus.xhci = true;
        assert!(hw.validate(Arch::X86_64).is_ok());

        let mut hw = hardware("q35");
        hw.drivers.network.yt6801 = true;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_DEP");
        hw.drivers.bus.dwc_pcie = true;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_DEP");
        hw.drivers.network.dwmac4 = true;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_DEP");
        hw.drivers.network.phy_yt8531 = true;
        assert!(hw.validate(Arch::X86_64).is_ok());

        let mut hw = hardware("q35");
        hw.drivers.network.brcmfmac = true;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_DEP");
        hw.drivers.network.ap6256_bt_wpa = true;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_DEP");
        hw.drivers.storage.sdhci = true;
        assert!(hw.validate(Arch::X86_64).is_ok());

        let mut hw = hardware("q35");
        hw.drivers.network.brcmfmac = true;
        hw.drivers.network.ap6256_bt_wpa = true;
        hw.drivers.storage.dw_mshc = true;
        assert!(hw.validate(Arch::X86_64).is_ok());
    }

    #[test]
    fn validation_order_prefers_platform_then_arch_then_dep_then_feature() {
        let mut hw = hardware("raspi4b");
        hw.drivers.bus.bcm2711_pcie = true;
        hw.drivers.bus.usb_hid = true;
        hw.extra_kernel_features = vec!["drv-unknown".to_owned()];
        expect_code(hw.validate(Arch::X86_64), "E_HW_PLATFORM_ARCH");

        hw.platform = "virt".to_owned();
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_ARCH");

        hw.drivers.bus.bcm2711_pcie = false;
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_DEP");

        hw.drivers.bus.usb_hid = false;
        expect_code(hw.validate(Arch::X86_64), "E_HW_UNKNOWN_FEATURE");
    }

    #[test]
    fn unknown_extra_feature_is_rejected() {
        let mut hw = hardware("q35");
        hw.extra_kernel_features = vec!["drv-virtio".to_owned(), "drv-nope".to_owned()];
        expect_code(hw.validate(Arch::X86_64), "E_HW_UNKNOWN_FEATURE");
        let mut hw = hardware("q35");
        hw.extra_kernel_features =
            DRIVER_DEFS_FOR_TEST.iter().map(|feature| (*feature).to_owned()).collect();
        assert!(hw.validate(Arch::X86_64).is_ok());
    }

    const DRIVER_DEFS_FOR_TEST: &[&str] = &[
        "drv-virtio",
        "drv-dwc-pcie",
        "drv-bcm2711-pcie",
        "drv-bcm2711-bus",
        "drv-xhci",
        "drv-usb-hid",
        "drv-dwc2",
        "drv-nvme",
        "drv-sdhci",
        "drv-dw-mshc",
        "drv-dwmac4",
        "drv-yt6801",
        "drv-phy-yt8531",
        "drv-k1-emac",
        "drv-bcm-genet",
        "drv-phy-bcm54213",
        "drv-ap6256-bt-wpa",
        "drv-brcmfmac",
        "drv-uart16550",
        "drv-gicv3-its",
        "drv-plic",
        "drv-rk3588-soc",
        "drv-rk3588-aux",
        "drv-rk3588-thermal-fan",
        "drv-k1-soc",
        "drv-k1-aux",
        "drv-bcm2711-aux",
        "drv-simplefb",
        "drv-vc4-display",
        "drv-v3d",
        "drv-vop2",
        "drv-rockchip-hdmi",
        "drv-rockchip-dp",
        "drv-lt8711uxd",
        "drv-mali",
        "drv-rknn",
        "drv-bcm2711-hevc",
        "drv-bcm2711-unicam",
        "drv-es8388",
        "drv-bcm2711-audio",
    ];

    #[test]
    fn kernel_features_expand_transitive_deps_and_sort() {
        let mut drivers = HardwareDriversSpec::default();
        drivers.bus.usb_hid = true;
        drivers.network.yt6801 = true;
        drivers.network.brcmfmac = true;
        drivers.network.dwmac4 = true;
        drivers.network.phy_yt8531 = true;
        drivers.network.ap6256_bt_wpa = true;
        drivers.storage.sdhci = true;
        let extra = vec![
            "drv-virtio".to_owned(),
            "drv-sdhci".to_owned(),
            "drv-uart16550".to_owned(),
        ];
        let features = compute_kernel_features(&drivers, &extra);
        assert_eq!(
            features,
            vec![
                "drv-ap6256-bt-wpa",
                "drv-brcmfmac",
                "drv-dwmac4",
                "drv-phy-yt8531",
                "drv-sdhci",
                "drv-uart16550",
                "drv-usb-hid",
                "drv-virtio",
                "drv-xhci",
                "drv-yt6801",
            ]
        );
        assert!(!features.contains(&"drv-nvme".to_owned()));
    }

    #[test]
    fn extra_features_are_not_recursively_expanded() {
        let drivers = HardwareDriversSpec::default();
        let extra = vec!["drv-usb-hid".to_owned()];
        assert_eq!(compute_kernel_features(&drivers, &extra), vec!["drv-usb-hid".to_owned()]);
    }

    #[test]
    fn default_driver_metadata_matches_feature_table() {
        assert_eq!(DRIVER_DEFS.len(), 40);
        for def in DRIVER_DEFS {
            assert!(DRIVER_DEFS_FOR_TEST.contains(&def.feature), "{}", def.feature);
        }
        let mut features: Vec<_> = DRIVER_DEFS.iter().map(|def| def.feature).collect();
        features.sort();
        features.dedup();
        assert_eq!(features.len(), 40);
    }

    #[test]
    fn accelerator_drivers_default_off_require_aarch64_and_project_features() {
        let drivers = HardwareDriversSpec::default();
        assert!(!drivers.gpu.mali);
        assert!(!drivers.display.vop2);
        assert!(!drivers.display.rockchip_hdmi);
        assert!(!drivers.display.rockchip_dp);
        assert!(!drivers.display.lt8711uxd);
        assert!(!drivers.npu.rknn);
        for key in [
            "gpu.mali",
            "display.vop2",
            "display.rockchipHdmi",
            "display.rockchipDp",
            "display.lt8711uxd",
            "npu.rknn",
        ] {
            assert!(!drivers.is_enabled(key), "{key}");
        }

        let mut enabled = HardwareDriversSpec::default();
        enabled.gpu.mali = true;
        enabled.display.vop2 = true;
        enabled.display.rockchip_hdmi = true;
        enabled.display.rockchip_dp = true;
        enabled.display.lt8711uxd = true;
        enabled.npu.rknn = true;
        assert!(enabled.is_enabled("gpu.mali"));
        assert!(enabled.is_enabled("display.vop2"));
        assert!(enabled.is_enabled("display.rockchipHdmi"));
        assert!(enabled.is_enabled("display.rockchipDp"));
        assert!(enabled.is_enabled("display.lt8711uxd"));
        assert!(enabled.is_enabled("npu.rknn"));
        assert_eq!(
            compute_kernel_features(&enabled, &[]),
            vec![
                "drv-lt8711uxd".to_owned(),
                "drv-mali".to_owned(),
                "drv-rknn".to_owned(),
                "drv-rockchip-dp".to_owned(),
                "drv-rockchip-hdmi".to_owned(),
                "drv-vop2".to_owned(),
            ]
        );

        let mut hw = HardwareSpec {
            platform: "orangepi5pro".to_owned(),
            dtb: None,
            drivers: enabled,
            extra_kernel_features: Vec::new(),
            kernel_features: Vec::new(),
        };
        assert!(hw.validate(Arch::Aarch64).is_ok());
        hw.platform = "virt".to_owned();
        expect_code(hw.validate(Arch::X86_64), "E_HW_DRIVER_ARCH");
    }

    #[test]
    fn canonical_json_matches_nix_shape() {
        let hw = HardwareSpec {
            platform: "raspi4b".to_owned(),
            dtb: Some("/boot/bcm2711-rpi-4-b.dtb".to_owned()),
            drivers: HardwareDriversSpec {
                virt: VirtDriversSpec { virtio: true },
                network: NetworkDriversSpec { dwmac4: true, ..Default::default() },
                ..Default::default()
            },
            extra_kernel_features: vec!["drv-nvme".to_owned()],
            kernel_features: vec!["drv-dwmac4".to_owned(), "drv-nvme".to_owned(), "drv-virtio".to_owned()],
        };
        let json: serde_json::Value =
            serde_json::from_str(&hardware_json(&hw)).expect("hardware JSON");
        assert_eq!(json["platform"], "raspi4b");
        assert_eq!(json["dtb"], "/boot/bcm2711-rpi-4-b.dtb");
        assert_eq!(json["extraKernelFeatures"], serde_json::json!(["drv-nvme"]));
        assert_eq!(
            json["kernelFeatures"],
            serde_json::json!(["drv-dwmac4", "drv-nvme", "drv-virtio"])
        );
        assert_eq!(json["drivers"]["virt"]["virtio"]["enable"], true);
        assert_eq!(json["drivers"]["bus"]["xhci"]["enable"], false);
        assert_eq!(json["drivers"]["network"]["dwmac4"]["enable"], true);
        assert_eq!(json["drivers"]["serial"]["uart16550"]["enable"], false);
        assert_eq!(json["drivers"]["gpu"]["mali"]["enable"], false);
        assert_eq!(json["drivers"]["display"]["vop2"]["enable"], false);
        assert_eq!(json["drivers"]["display"]["rockchipHdmi"]["enable"], false);
        assert_eq!(json["drivers"]["display"]["rockchipDp"]["enable"], false);
        assert_eq!(json["drivers"]["display"]["lt8711uxd"]["enable"], false);
        assert_eq!(json["drivers"]["npu"]["rknn"]["enable"], false);
        assert_eq!(json["drivers"]["audio"]["bcm2711Audio"]["enable"], false);
    }
}
