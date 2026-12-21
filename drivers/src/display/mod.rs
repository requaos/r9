#[cfg(any(test, feature = "drv-simplefb"))]
pub mod simplefb;
#[cfg(any(test, feature = "drv-vc4-display"))]
pub mod vc4_display;
#[cfg(any(test, feature = "drv-v3d"))]
pub mod v3d;
#[cfg(any(test, feature = "drv-bcm2711-hevc"))]
pub mod bcm2711_hevc;
#[cfg(any(test, feature = "drv-bcm2711-unicam"))]
pub mod bcm2711_unicam;

#[cfg(test)]
mod simplefb_tests;

#[cfg(test)]
mod vc4_display_tests;

#[cfg(test)]
mod v3d_tests;

#[cfg(test)]
mod bcm2711_hevc_tests;

#[cfg(test)]
mod bcm2711_unicam_tests;
