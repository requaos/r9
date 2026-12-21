#[cfg(any(test, feature = "drv-uart16550"))]
pub mod uart16550;

#[cfg(test)]
mod uart16550_tests;
