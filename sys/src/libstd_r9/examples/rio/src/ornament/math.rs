//! Deterministic math, timing, and seeding helpers shared by ornament themes.

use r9_desktop_config::Rgba;
use r9_draw::geom::Rectangle;

use crate::window::WinId;

/// Reference procedural quantum (125 ms). Themes convert elapsed time into these
/// virtual quanta; the manager bounds a single tick to at most 16 of them.
pub const REFERENCE_QUANTUM_MS: u64 = 125;

const TAU: f32 = core::f32::consts::TAU;
const PI: f32 = core::f32::consts::PI;
const FRAC_PI_2: f32 = core::f32::consts::FRAC_PI_2;

/// Sub-pixel 2D vector used by vector-curve themes.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    #[inline(always)]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    #[inline(always)]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            x: self.x + (other.x - self.x) * t,
            y: self.y + (other.y - self.y) * t,
        }
    }
}

/// Pure-software sine approximation accurate to ~3.5e-6 across all quadrants.
/// Non-finite inputs yield `0.0`; reduction is deterministic on every target.
#[inline]
pub fn sin_f32(mut x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    let turns = (x * (1.0 / TAU)) as i32;
    x -= (turns as f32) * TAU;
    if x > PI {
        x -= TAU;
    } else if x < -PI {
        x += TAU;
    }
    if !(-PI..=PI).contains(&x) {
        x = x.rem_euclid(TAU);
        if x > PI {
            x -= TAU;
        }
    }
    if x > FRAC_PI_2 {
        x = PI - x;
    } else if x < -FRAC_PI_2 {
        x = -PI - x;
    }
    let x2 = x * x;
    x * (1.0
        + x2 * (-1.0 / 6.0
            + x2 * (1.0 / 120.0 + x2 * (-1.0 / 5040.0 + x2 * (1.0 / 362_880.0)))))
}

#[inline]
pub fn sin_cos_f32(theta: f32) -> (f32, f32) {
    (sin_f32(theta), sin_f32(theta + FRAC_PI_2))
}

#[inline]
pub fn floor_i32(x: f32) -> i32 {
    if !x.is_finite() {
        return 0;
    }
    if x >= i32::MAX as f32 {
        return i32::MAX;
    }
    if x <= i32::MIN as f32 {
        return i32::MIN;
    }
    let xi = x as i32;
    xi - i32::from(x < xi as f32)
}

#[inline]
pub fn ceil_i32(x: f32) -> i32 {
    if !x.is_finite() {
        return 0;
    }
    if x >= i32::MAX as f32 {
        return i32::MAX;
    }
    if x <= i32::MIN as f32 {
        return i32::MIN;
    }
    let xi = x as i32;
    xi + i32::from(x > xi as f32)
}

/// Scales a colour's alpha by `alpha_scale` (clamped to `0..=1`).
/// The resulting alpha is truncated toward zero: `(a * scale) as u8`.
#[inline]
pub fn with_alpha(color: Rgba, alpha_scale: f32) -> Rgba {
    let scale = if alpha_scale.is_finite() {
        alpha_scale.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let a = (color.a as f32 * scale) as u8;
    Rgba { a, ..color }
}

/// Fixed seed mixing for `(win_id, canonical rectangle, salt)`, matching the
/// reference prototype's SplitMix64 seeding style.
#[inline]
pub fn mix_seed(win_id: WinId, rect: Rectangle, salt: u64) -> u64 {
    let rect = rect.canonical();
    let mut h = (win_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt;
    h ^= (rect.min.x as i64 as u64).rotate_left(17);
    h ^= (rect.min.y as i64 as u64).rotate_left(33);
    h ^= (rect.max.x as i64 as u64).rotate_left(45);
    h ^= (rect.max.y as i64 as u64).rotate_left(9);
    h | 1
}

/// Compact deterministic SplitMix64 PRNG seeded by `(win_id, rect, salt)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Rng64(u64);

impl Rng64 {
    #[inline]
    pub fn seeded(win_id: WinId, rect: Rectangle, salt: u64) -> Self {
        Self(mix_seed(win_id, rect, salt))
    }

    #[inline]
    pub fn from_state(state: u64) -> Self {
        Self(state | 1)
    }

    #[inline]
    pub fn state(&self) -> u64 {
        self.0
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    #[inline]
    pub fn next_f32(&mut self) -> f32 {
        ((self.next_u32() >> 8) as f32) * (1.0 / 16_777_216.0)
    }

    /// Uniform integer in `lo..=hi_inclusive`.  Returns `lo` when `hi <= lo`.
    #[inline]
    pub fn range_i32(&mut self, lo: i32, hi_inclusive: i32) -> i32 {
        if hi_inclusive <= lo {
            return lo;
        }
        let span = (hi_inclusive as i64 - lo as i64 + 1) as u64;
        let pick = if span <= u32::MAX as u64 {
            (self.next_u32() as u64) % span
        } else {
            self.next_u64() % span
        };
        (lo as i64 + pick as i64) as i32
    }

    /// Uniform float in `[lo, hi)`.  Returns `lo` when the range is empty.
    #[inline]
    pub fn range_f32(&mut self, lo: f32, hi: f32) -> f32 {
        if hi <= lo || !lo.is_finite() || !hi.is_finite() {
            return lo;
        }
        lo + (hi - lo) * self.next_f32()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_matches_known_values() {
        assert!(sin_f32(0.0).abs() < 1e-6);
        assert!((sin_f32(core::f32::consts::FRAC_PI_2) - 1.0).abs() < 1e-5);
        assert!((sin_f32(PI) - 0.0).abs() < 1e-5);
        assert!(sin_f32(f32::NAN).abs() == 0.0);
        assert!(sin_f32(f32::INFINITY).abs() == 0.0);
        let (s, c) = sin_cos_f32(0.5);
        assert!((s * s + c * c - 1.0).abs() < 1e-4);
    }

    #[test]
    fn rng_is_deterministic_and_rect_canonical() {
        let r = Rectangle::from_coords(10, 20, 40, 80);
        let inv = Rectangle::from_coords(40, 80, 10, 20);
        let mut a = Rng64::seeded(7, r, 0xABC);
        let mut b = Rng64::seeded(7, inv, 0xABC);
        assert_eq!(a.next_u64(), b.next_u64());
        let mut c = Rng64::seeded(8, r, 0xABC);
        assert_ne!(Rng64::seeded(7, r, 0xABC).next_u64(), c.next_u64());
        for _ in 0..100 {
            let v = a.range_i32(-5, 5);
            assert!((-5..=5).contains(&v));
            let f = a.next_f32();
            assert!((0.0..1.0).contains(&f));
        }
    }

    #[test]
    fn floor_ceil_and_alpha_are_bounded() {
        assert_eq!(floor_i32(-1.2), -2);
        assert_eq!(ceil_i32(-1.2), -1);
        assert_eq!(floor_i32(f32::NAN), 0);
        assert_eq!(ceil_i32(f32::INFINITY), 0);
        assert_eq!(floor_i32(f32::NEG_INFINITY), 0);
        let c = Rgba::rgb(10, 20, 30);
        assert_eq!(with_alpha(c, 0.5).a, 127);
        assert_eq!(with_alpha(c, 2.0).a, 255);
        assert_eq!(with_alpha(c, f32::NAN).a, 0);
    }
}
