#[cfg(any(test, feature = "drv-gicv3-its"))]
pub mod gicv3_its;
#[cfg(any(test, feature = "drv-plic"))]
pub mod plic;

#[cfg(test)]
mod gicv3_its_tests;

#[cfg(test)]
mod plic_tests;
