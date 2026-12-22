#[allow(unused_imports)]
pub use crate::platform::raspi3b::{mailbox, uartmini, uartpl011};

pub mod board;
#[cfg(any(test, dev_exec))]
#[path = "../virt/bootconf.rs"]
pub mod bootconf;
pub mod devcons;
pub mod drivers;
pub mod gic;
pub mod mem;
pub mod pl011;
#[cfg(any(test, dev_exec))]
pub mod rtc;
pub mod smp;
pub mod timer;

#[cfg(any(test, feature = "drv-bcm2711-v3d"))]
pub mod v3d;
