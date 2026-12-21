#[cfg(any(test, feature = "drv-dwc-pcie"))]
pub mod dwc_pcie;
#[cfg(any(test, feature = "drv-bcm2711-pcie"))]
pub mod bcm2711_pcie;
#[cfg(any(test, feature = "drv-bcm2711-bus"))]
pub mod bcm2711_bus;

#[cfg(test)]
mod dwc_pcie_tests;

#[cfg(test)]
mod bcm2711_pcie_tests;

#[cfg(test)]
mod bcm2711_bus_tests;
