//! A small deterministic PRNG so games replay identically from a seed.

#[derive(Clone, Debug)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self { state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1 }
    }

    pub fn next_u32(&mut self) -> u32 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        (x >> 32) as u32
    }

    /// Uniform in `0..n`; `n` must be positive.
    pub fn below(&mut self, n: u32) -> u32 {
        self.next_u32() % n.max(1)
    }

    pub fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }

    pub fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            let j = self.below(i as u32 + 1) as usize;
            items.swap(i, j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Rng;

    #[test]
    fn sequences_are_reproducible() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..32 {
            assert_eq!(a.next_u32(), b.next_u32());
        }
        assert_neighbouring_values(&mut Rng::new(1));
    }

    fn assert_neighbouring_values(rng: &mut Rng) {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..64 {
            seen.insert(rng.below(16));
        }
        assert!(seen.len() > 8);
        assert!(rng.below(1) == 0);
        assert!(rng.below(0) == 0);
    }

    #[test]
    fn shuffle_is_a_permutation() {
        let mut rng = Rng::new(3);
        let mut items: Vec<u32> = (0..16).collect();
        rng.shuffle(&mut items);
        items.sort_unstable();
        assert_eq_to_range(&items);
    }

    fn assert_eq_to_range(items: &[u32]) {
        assert_eq!(items, &(0..16).collect::<Vec<_>>());
    }
}
