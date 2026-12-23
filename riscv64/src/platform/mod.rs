#[cfg(platform = "nezha")]
pub mod nezha;
#[cfg(platform = "nezha")]
pub use crate::platform::nezha::*;

#[cfg(any(test, platform = "virt", not(any(platform = "nezha", platform = "orangepi_rv2"))))]
pub mod virt;
#[cfg(any(test, platform = "virt", not(any(platform = "nezha", platform = "orangepi_rv2"))))]
pub use crate::platform::virt::*;

#[cfg(any(test, platform = "orangepi_rv2"))]
pub mod orangepi_rv2;
#[cfg(platform = "orangepi_rv2")]
pub use crate::platform::orangepi_rv2::*;
