//! GPU driver cores: Broadcom V3D 4.2 and Arm Mali-G610 Panthor CSF.

#[cfg(any(test, feature = "drv-bcm2711-v3d", feature = "drv-v3d"))]
pub mod v3d;
#[cfg(any(test, feature = "drv-bcm2711-v3d", feature = "drv-v3d"))]
pub mod v3d_cl;
#[cfg(any(test, feature = "drv-bcm2711-v3d", feature = "drv-v3d"))]
pub mod v3d_mmu;
#[cfg(any(test, feature = "drv-bcm2711-v3d", feature = "drv-v3d"))]
pub mod v3d_qpu;
#[cfg(any(test, feature = "drv-bcm2711-v3d", feature = "drv-v3d"))]
pub mod v3d_selftest;

#[cfg(any(test, feature = "drv-mali"))]
pub mod mali;
#[cfg(any(test, feature = "drv-mali"))]
pub mod mali_mmu;
#[cfg(any(test, feature = "drv-mali"))]
pub mod mali_csf;
#[cfg(any(test, feature = "drv-mali"))]
pub mod mali_shader;

#[cfg(test)]
mod v3d_tests;

#[cfg(test)]
mod mali_tests;

#[cfg(test)]
mod mali_mmu_tests;

#[cfg(test)]
mod mali_csf_tests;

#[cfg(test)]
mod mali_shader_tests;
