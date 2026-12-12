//! A software register model for host tests and for a host `fpprobe` run.
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicU64, Ordering};

use crate::fp::{FpBackend, FpDiff};

/// Eight bytes standing in for the architecture's register image.
#[derive(Debug, Default)]
pub struct ModelFp {
    state: AtomicU64,
}

const LEN: usize = 8;

impl FpBackend for ModelFp {
    fn save(&self) -> Vec<u8> {
        self.state.load(Ordering::Acquire).to_le_bytes().to_vec()
    }

    fn restore(&self, state: &[u8]) {
        let mut bytes = [0u8; LEN];
        let n = state.len().min(LEN);
        bytes[..n].copy_from_slice(&state[..n]);
        self.state.store(u64::from_le_bytes(bytes), Ordering::Release);
    }

    fn pattern(&self, seed: i32, round: i32) -> Vec<u8> {
        let mut x = (seed as u64) << 32 | round as u64 | 0x5a5a;
        let mut out = vec![0u8; LEN];
        for byte in &mut out {
            x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            *byte = (x >> 56) as u8;
        }
        out
    }

    fn default_state(&self) -> Vec<u8> {
        vec![0u8; LEN]
    }

    fn diff(&self, want: &[u8], got: &[u8]) -> Option<FpDiff> {
        let nbad = want.iter().zip(got).filter(|(a, b)| a != b).count();
        let at = want.iter().zip(got).position(|(a, b)| a != b)?;
        Some(FpDiff {
            field: format!("byte{at}"),
            want: format!("{:02x}", want[at]),
            got: format!("{:02x}", got[at]),
            nbad,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_seed_and_round_unique() {
        let model = ModelFp::default();
        assert_ne!(model.pattern(1, 0), model.pattern(1, 1));
        assert_ne!(model.pattern(1, 0), model.pattern(2, 0));
        assert_eq!(model.diff(&model.pattern(1, 0), &model.pattern(1, 0)), None);
    }

    #[test]
    fn restore_round_trips() {
        let model = ModelFp::default();
        let pattern = model.pattern(3, 4);
        model.restore(&pattern);
        assert_eq!(model.save(), pattern);
    }
}
