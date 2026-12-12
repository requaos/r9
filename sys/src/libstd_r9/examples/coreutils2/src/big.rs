//! Arbitrary-precision decimal arithmetic for `bc` and `dc`.
//!
//! [`BigInt`] is sign and base-10^9 digits; [`BigDec`] is a `BigInt` and
//! a count of decimal places.  Division truncates toward zero, as `bc`'s
//! does, and a result's scale is the caller's.

use std::cmp::Ordering;
use std::fmt;

const BASE: u64 = 1_000_000_000;
const BASE_DIGITS: usize = 9;

/// An arbitrary-precision integer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BigInt {
    negative: bool,
    digits: Vec<u32>,
}

impl BigInt {
    pub fn zero() -> BigInt {
        BigInt { negative: false, digits: Vec::new() }
    }

    pub fn from_i64(value: i64) -> BigInt {
        let negative = value < 0;
        let mut magnitude = value.unsigned_abs();
        let mut digits = Vec::new();
        while magnitude > 0 {
            digits.push((magnitude % BASE) as u32);
            magnitude /= BASE;
        }
        BigInt { negative, digits }.normalized()
    }

    pub fn parse(text: &str) -> Result<BigInt, String> {
        let text = text.trim();
        let (negative, digits) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(format!("bad number {text}"));
        }
        let mut number = BigInt::zero();
        for character in digits.chars() {
            number = number.mul_small(10);
            number = number.add_small(character.to_digit(10).expect("digit"));
        }
        number.negative = negative && !number.is_zero();
        Ok(number)
    }

    fn normalized(mut self) -> BigInt {
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.negative = false;
        }
        self
    }

    fn from_digits(negative: bool, digits: Vec<u32>) -> BigInt {
        BigInt { negative, digits }.normalized()
    }

    fn add_small(self, value: u32) -> BigInt {
        self.add(&BigInt::from_i64(i64::from(value)))
    }

    pub fn is_zero(&self) -> bool {
        self.digits.is_empty()
    }

    pub fn is_negative(&self) -> bool {
        self.negative
    }

    pub fn abs(&self) -> BigInt {
        BigInt { negative: false, digits: self.digits.clone() }
    }

    pub fn negate(&self) -> BigInt {
        if self.is_zero() {
            self.clone()
        } else {
            BigInt { negative: !self.negative, digits: self.digits.clone() }
        }
    }

    fn cmp_abs(&self, other: &BigInt) -> Ordering {
        match self.digits.len().cmp(&other.digits.len()) {
            Ordering::Equal => {
                for (left, right) in self.digits.iter().rev().zip(other.digits.iter().rev()) {
                    match left.cmp(right) {
                        Ordering::Equal => {}
                        other => return other,
                    }
                }
                Ordering::Equal
            }
            other => other,
        }
    }

    pub fn cmp(&self, other: &BigInt) -> Ordering {
        match (self.negative, other.negative) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => self.cmp_abs(other),
            (true, true) => other.cmp_abs(self),
        }
    }

    pub fn add(&self, other: &BigInt) -> BigInt {
        if self.negative == other.negative {
            return BigInt::from_digits(self.negative, add_digits(&self.digits, &other.digits));
        }
        match self.cmp_abs(other) {
            Ordering::Equal => BigInt::zero(),
            Ordering::Greater => {
                BigInt::from_digits(self.negative, sub_digits(&self.digits, &other.digits))
            }
            Ordering::Less => {
                BigInt::from_digits(other.negative, sub_digits(&other.digits, &self.digits))
            }
        }
    }

    pub fn sub(&self, other: &BigInt) -> BigInt {
        self.add(&other.negate())
    }

    pub fn mul(&self, other: &BigInt) -> BigInt {
        if self.is_zero() || other.is_zero() {
            return BigInt::zero();
        }
        let mut digits = vec![0u32; self.digits.len() + other.digits.len()];
        for (index, &left) in self.digits.iter().enumerate() {
            let mut carry = 0u64;
            for (offset, &right) in other.digits.iter().enumerate() {
                let at = index + offset;
                let value = u64::from(digits[at]) + u64::from(left) * u64::from(right) + carry;
                digits[at] = (value % BASE) as u32;
                carry = value / BASE;
            }
            let mut at = index + other.digits.len();
            while carry > 0 {
                let value = u64::from(digits[at]) + carry;
                digits[at] = (value % BASE) as u32;
                carry = value / BASE;
                at += 1;
            }
        }
        BigInt::from_digits(self.negative != other.negative, digits)
    }

    pub fn mul_small(&self, value: u32) -> BigInt {
        if value == 0 || self.is_zero() {
            return BigInt::zero();
        }
        let mut digits = Vec::with_capacity(self.digits.len() + 1);
        let mut carry = 0u64;
        for &digit in &self.digits {
            let product = u64::from(digit) * u64::from(value) + carry;
            digits.push((product % BASE) as u32);
            carry = product / BASE;
        }
        while carry > 0 {
            digits.push((carry % BASE) as u32);
            carry /= BASE;
        }
        BigInt::from_digits(self.negative, digits)
    }

    pub fn div_rem(&self, other: &BigInt) -> Result<(BigInt, BigInt), String> {
        if other.is_zero() {
            return Err("divide by zero".into());
        }
        if self.is_zero() {
            return Ok((BigInt::zero(), BigInt::zero()));
        }
        let divisor = other.abs();
        if self.abs().cmp_abs(&divisor) == Ordering::Less {
            return Ok((BigInt::zero(), self.clone()));
        }
        let mut quotient = Vec::with_capacity(self.digits.len());
        let mut remainder = BigInt::zero();
        for &digit in self.digits.iter().rev() {
            remainder.digits.insert(0, digit);
            remainder = remainder.normalized();
            let mut low = 0u64;
            let mut high = BASE;
            while low + 1 < high {
                let middle = (low + high) / 2;
                if divisor.mul_small(middle as u32).cmp_abs(&remainder) != Ordering::Greater {
                    low = middle;
                } else {
                    high = middle;
                }
            }
            let product = divisor.mul_small(low as u32);
            remainder = BigInt::from_digits(false, sub_digits(&remainder.digits, &product.digits));
            quotient.push(low as u32);
        }
        quotient.reverse();
        let quotient = BigInt::from_digits(self.negative != other.negative, quotient);
        let remainder = BigInt::from_digits(self.negative, remainder.digits);
        Ok((quotient, remainder))
    }

    pub fn pow(&self, exponent: u32) -> BigInt {
        let mut result = BigInt::from_i64(1);
        let mut base = self.clone();
        let mut exponent = exponent;
        while exponent > 0 {
            if exponent & 1 == 1 {
                result = result.mul(&base);
            }
            exponent >>= 1;
            if exponent > 0 {
                base = base.mul(&base);
            }
        }
        result
    }

    pub fn sqrt(&self) -> Result<BigInt, String> {
        if self.negative {
            return Err("square root of a negative number".into());
        }
        if self.is_zero() {
            return Ok(BigInt::zero());
        }
        let mut estimate = self.clone();
        loop {
            let quotient = self.div_rem(&estimate)?.0;
            let next = estimate.add(&quotient).div_rem(&BigInt::from_i64(2))?.0;
            if next.cmp(&estimate) != Ordering::Less {
                return Ok(estimate);
            }
            estimate = next;
        }
    }

    pub fn to_i64(&self) -> Option<i64> {
        let mut value: i128 = 0;
        for &digit in self.digits.iter().rev() {
            value = value.checked_mul(BASE as i128)?.checked_add(i128::from(digit))?;
        }
        if self.negative {
            value = -value;
        }
        i64::try_from(value).ok()
    }
}

impl fmt::Display for BigInt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_zero() {
            return write!(formatter, "0");
        }
        if self.negative {
            write!(formatter, "-")?;
        }
        let mut digits = self.digits.iter().rev();
        write!(formatter, "{}", digits.next().expect("not zero"))?;
        for digit in digits {
            write!(formatter, "{digit:09}")?;
        }
        Ok(())
    }
}

fn add_digits(left: &[u32], right: &[u32]) -> Vec<u32> {
    let mut digits = Vec::with_capacity(left.len().max(right.len()) + 1);
    let mut carry = 0u64;
    for (l, r) in (0..left.len().max(right.len())).map(|index| {
        (left.get(index).copied().unwrap_or(0), right.get(index).copied().unwrap_or(0))
    }) {
        let value = u64::from(l) + u64::from(r) + carry;
        digits.push((value % BASE) as u32);
        carry = value / BASE;
    }
    if carry > 0 {
        digits.push(carry as u32);
    }
    digits
}

fn sub_digits(left: &[u32], right: &[u32]) -> Vec<u32> {
    let mut digits = Vec::with_capacity(left.len());
    let mut borrow = 0i64;
    for (index, &left) in left.iter().enumerate() {
        let value = i64::from(left) - i64::from(*right.get(index).unwrap_or(&0)) - borrow;
        if value < 0 {
            digits.push((value + BASE as i64) as u32);
            borrow = 1;
        } else {
            digits.push(value as u32);
            borrow = 0;
        }
    }
    digits
}

/// A decimal: a `BigInt` and a number of places.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BigDec {
    pub value: BigInt,
    pub scale: usize,
}

impl BigDec {
    pub fn zero(scale: usize) -> BigDec {
        BigDec { value: BigInt::zero(), scale }
    }

    pub fn from_i64(value: i64, scale: usize) -> BigDec {
        let unit = pow10(scale);
        BigDec { value: BigInt::from_i64(value).mul(&unit), scale }
    }

    pub fn parse(text: &str) -> Result<BigDec, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("bad number".into());
        }
        let (negative, body) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        let (whole, fraction) = match body.split_once('.') {
            Some((whole, fraction)) => (whole, fraction),
            None => (body, ""),
        };
        if whole.is_empty() && fraction.is_empty() {
            return Err(format!("bad number {text}"));
        }
        if !whole.bytes().all(|byte| byte.is_ascii_digit())
            || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(format!("bad number {text}"));
        }
        let mut digits = String::new();
        digits.push_str(if whole.is_empty() { "0" } else { whole });
        digits.push_str(fraction);
        let mut value = BigInt::parse(&digits)?;
        if negative {
            value = value.negate();
        }
        Ok(BigDec { value, scale: fraction.len() })
    }

    pub fn is_zero(&self) -> bool {
        self.value.is_zero()
    }

    pub fn negate(&self) -> BigDec {
        BigDec { value: self.value.negate(), scale: self.scale }
    }

    pub fn abs(&self) -> BigDec {
        BigDec { value: self.value.abs(), scale: self.scale }
    }

    /// The same value at a larger scale, or truncated at a smaller one.
    pub fn rescale(&self, scale: usize) -> BigDec {
        if scale == self.scale {
            return self.clone();
        }
        if scale > self.scale {
            let value = self.value.mul(&pow10(scale - self.scale));
            return BigDec { value, scale };
        }
        let (value, _) = self
            .value
            .div_rem(&pow10(self.scale - scale))
            .expect("a power of ten is not zero");
        BigDec { value, scale }
    }

    pub fn add(&self, other: &BigDec) -> BigDec {
        let scale = self.scale.max(other.scale);
        let left = self.rescale(scale);
        let right = other.rescale(scale);
        BigDec { value: left.value.add(&right.value), scale }
    }

    pub fn sub(&self, other: &BigDec) -> BigDec {
        self.add(&other.negate())
    }

    pub fn mul(&self, other: &BigDec, scale: usize) -> BigDec {
        let raw = BigDec {
            value: self.value.mul(&other.value),
            scale: self.scale + other.scale,
        };
        let keep = raw.scale.min(scale.max(self.scale).max(other.scale));
        raw.rescale(keep)
    }

    pub fn div(&self, other: &BigDec, scale: usize) -> Result<BigDec, String> {
        if other.is_zero() {
            return Err("divide by zero".into());
        }
        let exponent = scale as i64 + other.scale as i64 - self.scale as i64;
        let (numerator, denominator) = if exponent >= 0 {
            (self.value.mul(&pow10(exponent as usize)), other.value.clone())
        } else {
            (self.value.clone(), other.value.mul(&pow10((-exponent) as usize)))
        };
        let (quotient, _) = numerator.div_rem(&denominator)?;
        Ok(BigDec { value: quotient, scale })
    }

    pub fn modulo(&self, other: &BigDec, scale: usize) -> Result<BigDec, String> {
        let quotient = self.div(other, scale)?;
        let product = quotient.mul(other, scale);
        Ok(self.sub(&product))
    }

    pub fn pow(&self, exponent: i64, scale: usize) -> Result<BigDec, String> {
        if exponent == 0 {
            return Ok(BigDec::from_i64(1, 0));
        }
        if exponent < 0 {
            if self.is_zero() {
                return Err("divide by zero".into());
            }
            let positive = self.pow(-exponent, scale.max(self.scale))?;
            return BigDec::from_i64(1, 0).div(&positive, scale);
        }
        let mut result = BigDec::from_i64(1, 0);
        let mut base = self.clone();
        let mut exponent = exponent as u32;
        while exponent > 0 {
            if exponent & 1 == 1 {
                result = result.mul(&base, scale);
            }
            exponent >>= 1;
            if exponent > 0 {
                base = base.mul(&base, scale);
            }
        }
        Ok(result.rescale(result.scale.min(scale.max(self.scale))))
    }

    pub fn sqrt(&self, scale: usize) -> Result<BigDec, String> {
        if self.value.is_negative() {
            return Err("square root of a negative number".into());
        }
        let shift = 2 * scale as i64 - self.scale as i64;
        let radicand = if shift >= 0 {
            self.value.mul(&pow10(shift as usize))
        } else {
            self.value.div_rem(&pow10((-shift) as usize))?.0
        };
        let root = radicand.sqrt()?;
        Ok(BigDec { value: root, scale })
    }

    pub fn cmp(&self, other: &BigDec) -> Ordering {
        let scale = self.scale.max(other.scale);
        self.rescale(scale).value.cmp(&other.rescale(scale).value)
    }

    pub fn to_i64(&self) -> Option<i64> {
        if self.scale == 0 {
            return self.value.to_i64();
        }
        self.value.div_rem(&pow10(self.scale)).ok()?.0.to_i64()
    }
}

impl fmt::Display for BigDec {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.scale == 0 || self.value.is_zero() {
            return write!(formatter, "{}", self.value);
        }
        let negative = self.value.is_negative();
        let absolute = self.value.abs().to_string();
        let digits = if absolute.len() <= self.scale {
            format!("{}{absolute}", "0".repeat(self.scale + 1 - absolute.len()))
        } else {
            absolute
        };
        let split = digits.len() - self.scale;
        if negative {
            write!(formatter, "-")?;
        }
        write!(formatter, "{}.{}", &digits[..split], &digits[split..])
    }
}

fn pow10(exponent: usize) -> BigInt {
    let mut value = BigInt::from_i64(1);
    for _ in 0..exponent {
        value = value.mul_small(10);
    }
    value
}

/// The digits of `10^exponent`, for `bc`'s `obase`.
pub fn power_of_ten(exponent: usize) -> BigInt {
    pow10(exponent)
}

/// `count` places of a `BigInt`, decimal, for the callers' formatting.
pub const DIGITS_PER_LIMB: usize = BASE_DIGITS;

#[cfg(test)]
mod tests {
    use super::*;

    fn dec(text: &str) -> BigDec {
        BigDec::parse(text).unwrap()
    }

    #[test]
    fn integers_add_subtract_and_multiply() {
        assert_eq!(BigInt::parse("999999999999999999").unwrap().to_string(), "999999999999999999");
        let a = BigInt::parse("123456789012345678901234567890").unwrap();
        let b = BigInt::parse("987654321098765432109876543210").unwrap();
        assert_eq!(
            a.add(&b).to_string(),
            "1111111110111111111011111111100"
        );
        assert_eq!(
            b.sub(&a).to_string(),
            "864197532086419753208641975320"
        );
        assert_eq!(
            a.mul(&BigInt::from_i64(1_000_000_000)).to_string(),
            "123456789012345678901234567890000000000"
        );
    }

    #[test]
    fn division_truncates_and_keeps_the_sign() {
        let (quotient, remainder) =
            BigInt::parse("100000000000000000000").unwrap().div_rem(&BigInt::from_i64(7)).unwrap();
        assert_eq!(quotient.to_string(), "14285714285714285714");
        assert_eq!(remainder.to_string(), "2");
        let (quotient, _) =
            BigInt::from_i64(-10).div_rem(&BigInt::from_i64(3)).unwrap();
        assert_eq!(quotient.to_string(), "-3");
        assert!(BigInt::from_i64(1).div_rem(&BigInt::zero()).is_err());
    }

    #[test]
    fn decimal_scale_is_bcs() {
        assert_eq!(dec("1.50").to_string(), "1.50");
        assert_eq!(dec("-0.25").to_string(), "-0.25");
        assert_eq!(dec(".5").to_string(), "0.5");
        assert_eq!(dec("5.").to_string(), "5");
        assert_eq!(dec("1.5").add(&dec("2.25")).to_string(), "3.75");
        assert_eq!(dec("1.5").mul(&dec("2.5"), 1).to_string(), "3.7");
        assert_eq!(dec("1.5").mul(&dec("2.5"), 2).to_string(), "3.75");
        assert_eq!(dec("1").div(&dec("3"), 5).unwrap().to_string(), "0.33333");
        assert_eq!(dec("10").div(&dec("4"), 0).unwrap().to_string(), "2");
        assert_eq!(dec("2").pow(10, 0).unwrap().to_string(), "1024");
        assert_eq!(dec("2").sqrt(0).unwrap().to_string(), "1");
        assert_eq!(dec("2").sqrt(5).unwrap().to_string(), "1.41421");
        assert_eq!(dec("10").modulo(&dec("3"), 0).unwrap().to_string(), "1");
    }

    #[test]
    fn comparisons_and_conversions() {
        assert_eq!(dec("1.5").cmp(&dec("1.50")), Ordering::Equal);
        assert_eq!(dec("1.5").cmp(&dec("1.51")), Ordering::Less);
        assert_eq!(dec("3.9").to_i64(), Some(3));
        assert_eq!(BigInt::from_i64(-7).to_i64(), Some(-7));
    }

    #[test]
    fn square_roots_of_large_integers() {
        assert_eq!(
            BigInt::parse("152415787532388345526596755677489").unwrap().sqrt().unwrap().to_string(),
            "12345678901234567"
        );
    }
}
