#[cfg(any(
    test,
    feature = "drv-vop2",
    feature = "drv-rockchip-hdmi",
    feature = "drv-rockchip-dp",
    feature = "drv-lt8711uxd"
))]
pub mod edid;
#[cfg(any(test, feature = "drv-vop2"))]
pub mod vop2;
#[cfg(any(test, feature = "drv-vop2", feature = "drv-mali"))]
pub mod dmabuf;
#[cfg(any(test, feature = "drv-vop2", feature = "drv-mali"))]
pub mod present;
#[cfg(any(test, feature = "drv-rockchip-hdmi"))]
pub mod rockchip_hdmi;
#[cfg(any(test, feature = "drv-rockchip-dp"))]
pub mod dp;
#[cfg(any(test, feature = "drv-lt8711uxd"))]
pub mod lt8711uxd;
#[cfg(any(test, feature = "drv-simplefb"))]
pub mod simplefb;
#[cfg(any(test, feature = "drv-vc4-display"))]
pub mod vc4_display;
#[cfg(any(test, feature = "drv-bcm2711-hevc"))]
pub mod bcm2711_hevc;
#[cfg(any(test, feature = "drv-bcm2711-unicam"))]
pub mod bcm2711_unicam;

#[cfg(test)]
mod edid_tests;

#[cfg(test)]
mod vop2_tests;

#[cfg(test)]
mod dmabuf_tests;

#[cfg(test)]
mod present_tests;

#[cfg(test)]
mod rockchip_hdmi_tests;

#[cfg(test)]
mod dp_tests;

#[cfg(test)]
mod lt8711uxd_tests;

#[cfg(test)]
mod simplefb_tests;

#[cfg(test)]
mod vc4_display_tests;


#[cfg(test)]
mod bcm2711_hevc_tests;

#[cfg(test)]
mod bcm2711_unicam_tests;
