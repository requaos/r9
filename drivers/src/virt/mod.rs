#[cfg(any(test, feature = "drv-virtio"))]
pub mod virtio;

#[cfg(test)]
mod virtio_tests;

#[cfg(test)]
mod virtio_gpu_tests;

#[cfg(test)]
mod virtio_input_tests;

#[cfg(test)]
mod virtio_console_tests;

#[cfg(test)]
mod virtio_blk_tests;

#[cfg(test)]
mod rx_chain_tests;

#[cfg(test)]
mod virtio_console_e2e_tests;

#[cfg(test)]
mod virtio_sound_e2e_tests;

#[cfg(test)]
mod audit_fdt_virtio_tests;
