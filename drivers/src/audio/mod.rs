#[cfg(any(test, feature = "drv-es8388"))]
pub mod es8388;
#[cfg(any(test, feature = "drv-bcm2711-audio"))]
pub mod bcm2711_audio;

#[cfg(test)]
mod es8388_tests;

#[cfg(test)]
mod bcm2711_audio_tests;
