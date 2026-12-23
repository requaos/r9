#[cfg(any(test, feature = "drv-nvme"))]
pub mod nvme;
#[cfg(any(test, feature = "drv-sdhci"))]
pub mod sdhci;
#[cfg(any(test, feature = "drv-sdhci"))]
pub mod sd_card;
#[cfg(any(test, feature = "drv-dw-mshc"))]
pub mod dw_mshc;

#[cfg(test)]
mod nvme_tests;

#[cfg(test)]
mod sdhci_tests;

#[cfg(test)]
mod sd_card_tests;

#[cfg(test)]
mod dw_mshc_tests;
