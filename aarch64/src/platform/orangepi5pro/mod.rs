//! Orange Pi 5 Pro (Rockchip RK3588S, 16 GB LPDDR5) bare-metal platform.
//!
//! Boot flow: eMMC bootloader (SPL/TF-A/U-Boot or EDK2) -> r9 loaded from
//! NVMe; polling NVMe bring-up on pcie2x1l1, GIC-600 + ITS0, 24 MHz generic
//! timer and 1.5 Mbps DW-APB uart2 console.  Shared driver cores live in
//! `port`; this module owns the RK3588S wiring and FDT memory parsing.

pub mod board;
#[cfg(any(test, dev_exec))]
#[path = "../virt/bootconf.rs"]
pub mod bootconf;
pub mod devcons;
pub mod drivers;
pub mod gic;
#[cfg(all(feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
pub mod hdmi;
#[cfg(feature = "drv-mali")]
pub mod mali;
#[cfg(feature = "drv-lt8711uxd")]
pub mod lt8711uxd;
pub mod mailbox;
pub mod mem;
#[cfg(feature = "drv-rknn")]
pub mod npu;
pub mod rtc;
pub mod smp;
pub mod timer;
pub mod uart;
pub mod wfi;

/// Compatibility shim: the aarch64 trap/proc/timer paths refer to the
/// console module as `platform::pl011`; on the OPi5Pro that facade is the
/// DW-APB 16550 `uart2` driver.
pub mod pl011 {
    #[allow(unused_imports)]
    pub use super::uart::*;
}
