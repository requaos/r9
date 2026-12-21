#![allow(clippy::upper_case_acronyms)]
#![allow(clippy::too_long_first_doc_paragraph)]
#![cfg_attr(not(any(test)), no_std)]
#![feature(allocator_api)]
#![feature(step_trait)]
#![forbid(unsafe_op_in_unsafe_fn)]

extern crate alloc;

// Production unsafe sites live in `globalalloc`, `mcslock`, `framestore`
// and `devip_waker`. The per-module forbids below extend to submodules.
#[forbid(unsafe_code)]
pub mod aead_loop;
#[forbid(unsafe_code)]
pub mod allocator;
#[forbid(unsafe_code)]
pub mod attach;
#[forbid(unsafe_code)]
pub mod bitmapalloc;
#[forbid(unsafe_code)]
pub mod chan;
#[forbid(unsafe_code)]
pub mod console;
#[forbid(unsafe_code)]
pub mod dat;
#[forbid(unsafe_code)]
pub mod devcons;
#[forbid(unsafe_code)]
pub mod devenv;
#[forbid(unsafe_code)] pub mod devaudio;
#[forbid(unsafe_code)]
pub mod devdup;
#[forbid(unsafe_code)]
pub mod devether;
#[forbid(unsafe_code)]
pub mod devdraw;
#[forbid(unsafe_code)]
pub mod devgpu;
#[forbid(unsafe_code)] pub mod devvm;
#[forbid(unsafe_code)]
pub mod devip;
#[forbid(unsafe_code)]
pub mod devperm;
// Keep the RawWaker bridge outside `devip`'s inherited unsafe-code ban.
#[path = "devip/waker.rs"]
pub mod devip_waker;
#[forbid(unsafe_code)]
pub mod devmnt;
#[forbid(unsafe_code)]
pub mod pager_bridge;
#[forbid(unsafe_code)]
pub mod devpipe;
#[forbid(unsafe_code)]
pub mod devproc;
#[forbid(unsafe_code)]
pub mod proc_mig;
#[forbid(unsafe_code)] pub mod principal;
#[forbid(unsafe_code)]
pub mod devsrv;
#[forbid(unsafe_code)]
pub mod devcap;
#[forbid(unsafe_code)]
pub mod hmacsha1;
#[forbid(unsafe_code)]
pub mod rc4;
#[forbid(unsafe_code)]
pub mod devssl;
#[forbid(unsafe_code)]
pub mod devroot;
#[forbid(unsafe_code)]
pub mod devsd;
pub mod exportfs;
pub mod legacy_9p;
pub mod mesh;
pub mod mesh_route;
#[forbid(unsafe_code)]
pub mod elf;
#[forbid(unsafe_code)]
pub mod errstr;
#[forbid(unsafe_code)]
pub mod fdgrp;
#[forbid(unsafe_code)]
pub mod fdt;
#[forbid(unsafe_code)]
pub mod driver_registry;
#[forbid(unsafe_code)]
pub mod fid;
pub mod globalalloc;
#[forbid(unsafe_code)]
pub mod image;
#[forbid(unsafe_code)]
pub mod kproc;
#[forbid(unsafe_code)]
pub mod maths;
pub mod mcslock;
#[forbid(unsafe_code)]
pub mod mem;
#[forbid(unsafe_code)] pub mod migration_wire;
#[forbid(unsafe_code)] pub mod reclaim_batch;
#[forbid(unsafe_code)]
pub mod namec;
#[forbid(unsafe_code)]
pub mod netif;
#[forbid(unsafe_code)]
pub mod pagealloc;
#[forbid(unsafe_code)]
pub mod palloc;
#[forbid(unsafe_code)]
pub mod superpage;
#[forbid(unsafe_code)]
pub mod swapindex;
#[forbid(unsafe_code)]
pub mod swap;
#[forbid(unsafe_code)]
pub mod swap_blk;
#[forbid(unsafe_code)]
pub mod pageout;
#[forbid(unsafe_code)]
pub mod pagecache;
#[forbid(unsafe_code)]
pub mod paqfs;
#[forbid(unsafe_code)]
pub mod pgrp;
#[forbid(unsafe_code)]
pub mod qlock;
#[forbid(unsafe_code)]
pub mod rendez;
#[forbid(unsafe_code)]
pub mod rfork;
#[forbid(unsafe_code)]
pub mod tod;
#[forbid(unsafe_code)]
pub mod sched;
// Arch crates use the SIMD and TPHT re-exports without depending on `ds`.
#[forbid(unsafe_code)]
pub mod setops {
    pub use ds::setops::{enable_simd, register_simd_guard, selftest_simd_matches_scalar};
}
#[forbid(unsafe_code)]
pub mod smp;
#[forbid(unsafe_code)]
pub mod tpht {
    pub use ds::tpht::flattened::TphtBucketHeader;
    pub use ds::tpht::growing::{Growth, GrowingTpht, Handback, Insert, Snapshot, Table};
    pub use ds::tpht::store::{
        CHAIN_END, OverflowNode, TphtStore, bank_layout, home_layout, overflow_layout,
    };
    pub use ds::tpht::{HOME_SLOTS, TphtError};
    pub use crate::framestore::{FrameStore, Frames, NoFrame};
    pub use crate::proclog::{LogLock, ProcLog, Record};
}
// Frame-backed TPHT storage relies on the architecture's unsafe `Frames` contract.
pub mod framestore;

#[forbid(unsafe_code)]
pub mod lease;

#[forbid(unsafe_code)]
pub mod union;

#[forbid(unsafe_code)]
pub mod ring;
#[forbid(unsafe_code)]
pub mod proclog;
#[forbid(unsafe_code)] pub mod devvirtioport;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-virtio"))]
pub mod virtio;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-dwc-pcie"))]
pub mod dwc_pcie;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-nvme"))]
pub mod nvme;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-phy-yt8531"))]
pub mod phy_yt8531;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-uart16550"))]
pub mod uart16550;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-dwmac4"))]
pub mod dwmac4;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-rk3588-soc"))]
pub mod rk3588_soc;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-rk3588-aux"))]
pub mod rk3588_aux;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-gicv3-its"))]
pub mod gicv3_its;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-k1-aux"))]
pub mod k1_aux;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-k1-emac"))]
pub mod k1_emac;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-k1-soc"))]
pub mod k1_soc;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-plic"))]
pub mod plic;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-ap6256-bt-wpa"))]
pub mod ap6256_bt_wpa;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-brcmfmac"))]
pub mod brcmfmac;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-dw-mshc"))]
pub mod dw_mshc;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-sdhci"))]
pub mod sdhci;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-bcm-genet"))]
pub mod bcm_genet;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-bcm2711-pcie"))]
pub mod bcm2711_pcie;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-xhci"))]
pub mod xhci;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
pub mod bcm2711_aux;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-bcm2711-audio"))]
pub mod bcm2711_audio;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-bcm2711-bus"))]
pub mod bcm2711_bus;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-dwc2"))]
pub mod dwc2;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-phy-bcm54213"))]
pub mod phy_bcm54213;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-bcm2711-hevc"))]
pub mod bcm2711_hevc;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-bcm2711-unicam"))]
pub mod bcm2711_unicam;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-v3d"))]
pub mod v3d;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-vc4-display"))]
pub mod vc4_display;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-usb-hid"))]
pub mod usb_hid;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-simplefb"))]
pub mod simplefb;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-rk3588-thermal-fan"))]
pub mod rk3588_thermal_fan;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-yt6801"))]
pub mod yt6801;
#[forbid(unsafe_code)]
#[cfg(any(test, feature = "drv-es8388"))]
pub mod es8388;

// Test arenas need raw pointers outside `allocator`'s unsafe-code ban.
#[cfg(test)]
mod allocator_tests;
#[cfg(test)]
mod driver_registry_tests;
#[cfg(test)]
mod virtio_tests;
#[cfg(test)]
mod virtio_gpu_tests;
#[cfg(test)]
mod virtio_input_tests;
#[cfg(test)]
mod virtio_console_tests;
#[cfg(test)]
mod devether_tests;
#[cfg(test)]
mod close_inflight_tests;
#[cfg(test)]
mod rx_chain_tests;
#[cfg(test)]
mod devip_tests;
#[cfg(test)]
mod namec_tests;
#[cfg(test)]
mod devcap_tests;
#[cfg(test)]
mod principal_tests;
#[cfg(test)]
mod devssl_tests;
#[cfg(test)]
mod console_tests;
#[cfg(test)]
mod virtio_blk_tests;
#[cfg(test)]
mod devsd_tests;
#[cfg(test)]
mod dwc_pcie_tests;
#[cfg(test)]
mod nvme_tests;
#[cfg(test)]
mod phy_yt8531_tests;
#[cfg(test)]
mod uart16550_tests;
#[cfg(test)]
mod dwmac4_tests;
#[cfg(test)]
mod rk3588_soc_tests;
#[cfg(test)]
mod rk3588_aux_tests;
#[cfg(test)]
mod gicv3_its_tests;
#[cfg(test)]
mod k1_aux_tests;
#[cfg(test)]
mod k1_emac_tests;
#[cfg(test)]
mod k1_soc_tests;
#[cfg(test)]
mod plic_tests;
#[cfg(test)]
mod ap6256_bt_wpa_tests;
#[cfg(test)]
mod brcmfmac_tests;
#[cfg(test)]
mod dw_mshc_tests;
#[cfg(test)]
mod sdhci_tests;
#[cfg(test)]
mod bcm_genet_tests;
#[cfg(test)]
mod bcm2711_pcie_tests;
#[cfg(test)]
mod xhci_tests;
#[cfg(test)]
mod bcm2711_aux_tests;
#[cfg(test)]
mod bcm2711_audio_tests;
#[cfg(test)]
mod bcm2711_bus_tests;
#[cfg(test)]
mod dwc2_tests;
#[cfg(test)]
mod phy_bcm54213_tests;
#[cfg(test)]
mod bcm2711_hevc_tests;
#[cfg(test)]
mod bcm2711_unicam_tests;
#[cfg(test)]
mod v3d_tests;
#[cfg(test)]
mod vc4_display_tests;
#[cfg(test)]
mod usb_hid_tests;
#[cfg(test)]
mod simplefb_tests;
#[cfg(test)]
mod rk3588_thermal_fan_tests;
#[cfg(test)]
mod yt6801_tests;
#[cfg(test)]
mod es8388_tests;

pub type Result<T> = core::result::Result<T, &'static str>;

/// The shared fixed capacity of kernel waiter sets:
/// one waiter slot per possible proc.  The port crate cannot import the
/// arch crates' `MAX_PROCS` (they depend on port), so the value is
/// defined HERE, once, and mirrors both arches' `MAX_PROCS` under the
/// same `cfg(dev_churn)` split (`x86_64/src/proc.rs` and
/// `aarch64/src/proc.rs`, each asserting `port::MAX_WAITERS == MAX_PROCS`
/// at compile time).  The waiter sets' loud full arm (counted + reported,
/// never a silent drop) remains as the runtime guard; callers drain in
/// [`WAKE_BATCH`]-sized stack chunks so 2,048 slots never put a 16 KiB
/// buffer on a 28 KiB kernel stack.
#[cfg(not(dev_churn))]
pub const MAX_WAITERS: usize = 512;
#[cfg(dev_churn)]
pub const MAX_WAITERS: usize = 2048;

/// Stack-buffer chunk size for allocation-free waiter drains (512 bytes
/// on the stack — safe even when an IRQ interrupts a deep kernel call).
pub(crate) const WAKE_BATCH: usize = 64;
