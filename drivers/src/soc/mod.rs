#[cfg(any(test, feature = "drv-rk3588-soc"))]
pub mod rk3588_soc;
#[cfg(any(test, feature = "drv-rk3588-aux"))]
pub mod rk3588_aux;
#[cfg(any(
    test,
    feature = "drv-mali",
    feature = "drv-vop2",
    feature = "drv-rockchip-hdmi",
    feature = "drv-rockchip-dp",
    feature = "drv-lt8711uxd",
    feature = "drv-rknn"
))]
pub mod rk3588_accel;
#[cfg(any(test, feature = "drv-rk3588-thermal-fan"))]
pub mod rk3588_thermal_fan;
#[cfg(any(test, feature = "drv-vop2", feature = "drv-rockchip-hdmi"))]
pub mod rk3588_display_clk;
#[cfg(any(test, feature = "drv-mali"))]
pub mod rk3588_gpu_clk;
#[cfg(any(test, feature = "drv-k1-soc"))]
pub mod k1_soc;
#[cfg(any(test, feature = "drv-k1-aux"))]
pub mod k1_aux;
#[cfg(any(test, feature = "drv-bcm2711-aux"))]
pub mod bcm2711_aux;

#[cfg(test)]
mod rk3588_soc_tests;

#[cfg(test)]
mod rk3588_aux_tests;

#[cfg(test)]
mod rk3588_accel_tests;

#[cfg(test)]
mod rk3588_thermal_fan_tests;

#[cfg(test)]
mod rk3588_display_clk_tests;

#[cfg(test)]
mod rk3588_gpu_clk_tests;

#[cfg(test)]
mod k1_soc_tests;

#[cfg(test)]
mod k1_aux_tests;

#[cfg(test)]
mod bcm2711_aux_tests;
