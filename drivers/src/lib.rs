#![cfg_attr(not(test), no_std)]
#![allow(clippy::upper_case_acronyms)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![forbid(unsafe_code)]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod virt;
pub mod bus;
pub mod usb;
pub mod storage;
pub mod net;
pub mod serial;
pub mod irq;
pub mod soc;
pub mod display;
#[cfg(any(test, feature = "drv-bcm2711-v3d", feature = "drv-v3d", feature = "drv-mali"))]
pub mod gpu;
#[cfg(any(test, feature = "drv-rknn"))]
pub mod npu;
pub mod audio;
pub mod registry;
pub use registry as driver_registry;
pub use registry::*;

#[cfg(any(test, feature = "drv-virtio"))]
pub use virt::virtio;
#[cfg(any(test, feature = "drv-dwc-pcie"))]
pub use bus::dwc_pcie;
#[cfg(any(test, feature = "drv-bcm2711-pcie"))]
pub use bus::bcm2711_pcie;
#[cfg(any(test, feature = "drv-bcm2711-bus"))]
pub use bus::bcm2711_bus;
#[cfg(any(test, feature = "drv-xhci"))]
pub use usb::xhci;
#[cfg(any(test, feature = "drv-usb-hid"))]
pub use usb::usb_hid;
#[cfg(any(test, feature = "drv-usb-hid"))]
pub use usb::ohci;
#[cfg(any(test, feature = "drv-dwc2"))]
pub use usb::dwc2;
#[cfg(any(test, feature = "drv-nvme"))]
pub use storage::nvme;
#[cfg(any(test, feature = "drv-sdhci"))]
pub use storage::{sd_card, sdhci};
#[cfg(any(test, feature = "drv-dw-mshc"))]
pub use storage::dw_mshc;
#[cfg(any(test, feature = "drv-dwmac4"))]
pub use net::dwmac4;
#[cfg(any(test, feature = "drv-yt6801"))]
pub use net::yt6801;
#[cfg(any(test, feature = "drv-phy-yt8531"))]
pub use net::phy_yt8531;
#[cfg(any(test, feature = "drv-k1-emac"))]
pub use net::k1_emac;
#[cfg(any(test, feature = "drv-bcm-genet"))]
pub use net::bcm_genet;
#[cfg(any(test, feature = "drv-phy-bcm54213"))]
pub use net::phy_bcm54213;
#[cfg(any(test, feature = "drv-ap6256-bt-wpa"))]
pub use net::ap6256_bt_wpa;
#[cfg(any(test, feature = "drv-brcmfmac"))]
pub use net::brcmfmac;
#[cfg(any(test, feature = "drv-uart16550"))]
pub use serial::uart16550;
#[cfg(any(test, feature = "drv-gicv3-its"))]
pub use irq::gicv3_its;
#[cfg(any(test, feature = "drv-plic"))]
pub use irq::plic;
#[cfg(any(test, feature = "drv-rk3588-soc"))]
pub use soc::rk3588_soc;
#[cfg(any(test, feature = "drv-rk3588-aux"))]
pub use soc::rk3588_aux;
#[cfg(any(test, feature = "drv-rk3588-thermal-fan"))]
pub use soc::rk3588_thermal_fan;
#[cfg(any(test, feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
pub use soc::rk3588_display_clk;
#[cfg(any(test, feature = "drv-mali"))]
pub use soc::rk3588_gpu_clk;
#[cfg(any(test, feature = "drv-k1-soc"))]
pub use soc::k1_soc;
#[cfg(any(test, feature = "drv-k1-aux"))]
pub use soc::k1_aux;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
pub use soc::bcm2711_aux;
#[cfg(any(
    test,
    feature = "drv-vop2",
    feature = "drv-rockchip-hdmi",
    feature = "drv-rockchip-dp",
    feature = "drv-lt8711uxd"
))]
pub use display::edid;
#[cfg(any(test, feature = "drv-vop2"))]
pub use display::vop2;
#[cfg(any(test, feature = "drv-vop2", feature = "drv-mali"))]
pub use display::{dmabuf, present};
#[cfg(any(test, feature = "drv-rockchip-hdmi"))]
pub use display::rockchip_hdmi;
#[cfg(any(test, feature = "drv-rockchip-dp"))]
pub use display::dp;
#[cfg(any(test, feature = "drv-lt8711uxd"))]
pub use display::lt8711uxd;
#[cfg(any(test, feature = "drv-simplefb"))]
pub use display::simplefb;
#[cfg(any(test, feature = "drv-vc4-display"))]
pub use display::vc4_display;
#[cfg(any(test, feature = "drv-bcm2711-v3d", feature = "drv-v3d"))]
pub use gpu::{v3d, v3d_cl, v3d_mmu, v3d_qpu};
#[cfg(any(test, feature = "drv-mali"))]
pub use gpu::{mali, mali_csf, mali_mmu, mali_shader};
#[cfg(any(test, feature = "drv-rknn"))]
pub use npu::rocket;
#[cfg(any(test, feature = "drv-bcm2711-hevc"))]
pub use display::bcm2711_hevc;
#[cfg(any(test, feature = "drv-bcm2711-unicam"))]
pub use display::bcm2711_unicam;
#[cfg(any(test, feature = "drv-es8388"))]
pub use audio::es8388;
#[cfg(any(test, feature = "drv-bcm2711-audio"))]
pub use audio::bcm2711_audio;

#[cfg(test)]
mod registry_tests;
