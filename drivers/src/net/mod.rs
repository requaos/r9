#[cfg(any(test, feature = "drv-dwmac4"))]
pub mod dwmac4;
#[cfg(any(test, feature = "drv-yt6801"))]
pub mod yt6801;
#[cfg(any(test, feature = "drv-phy-yt8531"))]
pub mod phy_yt8531;
#[cfg(any(test, feature = "drv-k1-emac"))]
pub mod k1_emac;
#[cfg(any(test, feature = "drv-bcm-genet"))]
pub mod bcm_genet;
#[cfg(any(test, feature = "drv-phy-bcm54213"))]
pub mod phy_bcm54213;
#[cfg(any(test, feature = "drv-ap6256-bt-wpa"))]
pub mod ap6256_bt_wpa;
#[cfg(any(test, feature = "drv-brcmfmac"))]
pub mod brcmfmac;

#[cfg(test)]
mod dwmac4_tests;

#[cfg(test)]
mod yt6801_tests;

#[cfg(test)]
mod phy_yt8531_tests;

#[cfg(test)]
mod k1_emac_tests;

#[cfg(test)]
mod bcm_genet_tests;

#[cfg(test)]
mod phy_bcm54213_tests;

#[cfg(test)]
mod ap6256_bt_wpa_tests;

#[cfg(test)]
mod brcmfmac_tests;
