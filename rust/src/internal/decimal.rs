use std::cmp::Ordering;
use std::hash::{Hash, Hasher};

use crate::internal::json::{MAX_INTEGER_DIGITS, StrictJsonNumber};

pub(crate) const MAX_DECIMAL_DIGITS: usize = 4096;
const PRICE_ADJUSTED_LIMIT: i64 = 30;
const CHUNK_BASE: u32 = 1_000_000_000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BigUint {
    limbs: Vec<u32>,
}

impl BigUint {
    pub(crate) const fn zero() -> Self {
        Self { limbs: Vec::new() }
    }

    pub(crate) fn from_u64(value: u64) -> Self {
        let low = u32::try_from(value & 0xFFFF_FFFF).unwrap_or(0);
        let high = u32::try_from(value >> 32).unwrap_or(0);
        Self::from_limbs(vec![low, high])
    }

    pub(crate) fn from_limbs(mut limbs: Vec<u32>) -> Self {
        while limbs.last() == Some(&0) {
            limbs.pop();
        }
        Self { limbs }
    }

    pub(crate) fn from_validated_digits(digits: &[u8]) -> Self {
        let mut value = Self::zero();
        let mut chunk: u32 = 0;
        let mut chunk_scale: u32 = 1;
        for &byte in digits {
            chunk = chunk * 10 + u32::from(byte.wrapping_sub(b'0'));
            chunk_scale *= 10;
            if chunk_scale == CHUNK_BASE {
                value = value.multiplied_by(chunk_scale, chunk);
                chunk = 0;
                chunk_scale = 1;
            }
        }
        if chunk_scale == 1 {
            value
        } else {
            value.multiplied_by(chunk_scale, chunk)
        }
    }

    pub(crate) const fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn add(&self, other: &Self) -> Self {
        let max_len = self.limbs.len().max(other.limbs.len());
        let mut result = Vec::with_capacity(max_len + 1);
        let mut carry: u64 = 0;
        for index in 0..max_len {
            let left = u64::from(self.limbs.get(index).copied().unwrap_or(0));
            let right = u64::from(other.limbs.get(index).copied().unwrap_or(0));
            let sum = left + right + carry;
            result.push(u32::try_from(sum & 0xFFFF_FFFF).unwrap_or(0));
            carry = sum >> 32;
        }
        if carry != 0 {
            result.push(u32::try_from(carry).unwrap_or(0));
        }
        Self::from_limbs(result)
    }

    pub(crate) fn multiplied_by(&self, factor: u32, addend: u32) -> Self {
        let mut result = Vec::with_capacity(self.limbs.len() + 1);
        let mut carry = u64::from(addend);
        let factor = u64::from(factor);
        for &limb in &self.limbs {
            let product = u64::from(limb) * factor + carry;
            result.push(u32::try_from(product & 0xFFFF_FFFF).unwrap_or(0));
            carry = product >> 32;
        }
        if carry != 0 {
            result.push(u32::try_from(carry).unwrap_or(0));
        }
        Self::from_limbs(result)
    }

    pub(crate) fn mul(&self, other: &Self) -> Self {
        if self.is_zero() || other.is_zero() {
            return Self::zero();
        }
        let mut result = vec![0_u32; self.limbs.len() + other.limbs.len()];
        for (left_index, &left_limb) in self.limbs.iter().enumerate() {
            let mut carry: u64 = 0;
            let left_value = u64::from(left_limb);
            for (right_index, &right_limb) in other.limbs.iter().enumerate() {
                let slot = left_index + right_index;
                let existing = result.get(slot).copied().unwrap_or(0);
                let product = left_value * u64::from(right_limb) + u64::from(existing) + carry;
                if let Some(target) = result.get_mut(slot) {
                    *target = u32::try_from(product & 0xFFFF_FFFF).unwrap_or(0);
                }
                carry = product >> 32;
            }
            if let Some(target) = result.get_mut(left_index + other.limbs.len()) {
                *target = u32::try_from(carry).unwrap_or(0);
            }
        }
        Self::from_limbs(result)
    }

    pub(crate) fn rem(&self, divisor: &Self) -> Option<Self> {
        if divisor.is_zero() {
            return None;
        }
        if self < divisor {
            return Some(self.clone());
        }
        if let [single] = divisor.limbs.as_slice() {
            let divisor_u64 = u64::from(*single);
            let remainder = self.limbs.iter().rev().fold(0_u64, |acc, &limb| {
                ((acc << 32) | u64::from(limb)) % divisor_u64
            });
            return Some(Self::from_u64(remainder));
        }
        let remainder_limbs = knuth_remainder(&self.limbs, &divisor.limbs)?;
        Some(Self::from_limbs(remainder_limbs))
    }

    pub(crate) fn power_of_ten(mut exponent: usize) -> Self {
        let mut result = Self::from_u64(1);
        while exponent >= 9 {
            result = result.multiplied_by(CHUNK_BASE, 0);
            exponent -= 9;
        }
        while exponent > 0 {
            result = result.multiplied_by(10, 0);
            exponent -= 1;
        }
        result
    }

    pub(crate) fn pow_mod(base: &Self, mut exponent: u64, modulus: &Self) -> Option<Self> {
        let mut result = Self::from_u64(1).rem(modulus)?;
        let mut square = base.rem(modulus)?;
        while exponent > 0 {
            if exponent & 1 == 1 {
                result = result.mul(&square).rem(modulus)?;
            }
            exponent >>= 1;
            if exponent > 0 {
                square = square.mul(&square).rem(modulus)?;
            }
        }
        Some(result)
    }
}

impl Ord for BigUint {
    fn cmp(&self, other: &Self) -> Ordering {
        self.limbs
            .len()
            .cmp(&other.limbs.len())
            .then_with(|| self.limbs.iter().rev().cmp(other.limbs.iter().rev()))
    }
}

impl PartialOrd for BigUint {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn shifted_left(limbs: &[u32], shift: u32) -> Vec<u32> {
    if shift == 0 {
        return limbs.to_vec();
    }
    let mut result = Vec::with_capacity(limbs.len() + 1);
    let mut carry: u32 = 0;
    for &limb in limbs {
        result.push((limb << shift) | carry);
        carry = limb >> (32 - shift);
    }
    if carry != 0 {
        result.push(carry);
    }
    result
}

fn knuth_remainder(dividend: &[u32], divisor: &[u32]) -> Option<Vec<u32>> {
    let divisor_len = divisor.len();
    if divisor_len < 2 || dividend.len() < divisor_len {
        return None;
    }
    let top_divisor = *divisor.last()?;
    if top_divisor == 0 {
        return None;
    }
    let shift = top_divisor.leading_zeros();
    let norm_divisor = shifted_left(divisor, shift);
    let mut norm_dividend = shifted_left(dividend, shift);
    if norm_dividend.len() == dividend.len() {
        norm_dividend.push(0);
    }

    let steps = norm_dividend.len().checked_sub(divisor_len)?;
    for offset in (0..steps).rev() {
        let estimate = estimate_quotient(&norm_dividend, &norm_divisor, offset)?;
        if subtract_multiple(&mut norm_dividend, &norm_divisor, estimate, offset)? {
            add_back(&mut norm_dividend, &norm_divisor, offset)?;
        }
    }

    let low = norm_dividend.get(0..divisor_len)?;
    if shift == 0 {
        return Some(low.to_vec());
    }
    let mut out = Vec::with_capacity(divisor_len);
    for (index, &limb) in low.iter().enumerate() {
        let high = low.get(index + 1).map_or(0, |&next| next << (32 - shift));
        out.push((limb >> shift) | high);
    }
    Some(out)
}

fn estimate_quotient(dividend: &[u32], divisor: &[u32], offset: usize) -> Option<u64> {
    let count = divisor.len();
    let top = u64::from(*divisor.get(count - 1)?);
    let next = u64::from(*divisor.get(count - 2)?);
    let d_hi = u64::from(*dividend.get(offset + count)?);
    let d_mid = u64::from(*dividend.get(offset + count - 1)?);
    let d_lo = u64::from(*dividend.get(offset + count - 2)?);
    let numerator = (d_hi << 32) | d_mid;
    let mut estimate = numerator / top;
    let mut remainder = numerator % top;
    let max_u32 = u64::from(u32::MAX);
    while estimate > max_u32 || estimate * next > ((remainder << 32) | d_lo) {
        estimate -= 1;
        remainder += top;
        if remainder > max_u32 {
            break;
        }
    }
    Some(estimate)
}

fn subtract_multiple(
    dividend: &mut [u32],
    divisor: &[u32],
    estimate: u64,
    offset: usize,
) -> Option<bool> {
    let mut carry: u64 = 0;
    for (index, &d_limb) in divisor.iter().enumerate() {
        let slot = dividend.get_mut(offset + index)?;
        let product = u128::from(estimate) * u128::from(d_limb) + u128::from(carry);
        let low = u32::try_from(product & 0xFFFF_FFFF).ok()?;
        let (diff, borrowed) = slot.overflowing_sub(low);
        *slot = diff;
        carry = u64::try_from(product >> 32).ok()? + u64::from(borrowed);
    }
    let top = dividend.get_mut(offset + divisor.len())?;
    let (diff, underflow) = u64::from(*top).overflowing_sub(carry);
    *top = u32::try_from(diff & 0xFFFF_FFFF).ok()?;
    Some(underflow)
}

fn add_back(dividend: &mut [u32], divisor: &[u32], offset: usize) -> Option<()> {
    let mut carry: u64 = 0;
    for (index, &d_limb) in divisor.iter().enumerate() {
        let slot = dividend.get_mut(offset + index)?;
        let sum = u64::from(*slot) + u64::from(d_limb) + carry;
        *slot = u32::try_from(sum & 0xFFFF_FFFF).ok()?;
        carry = sum >> 32;
    }
    let top = dividend.get_mut(offset + divisor.len())?;
    let sum = u64::from(*top) + carry;
    *top = u32::try_from(sum & 0xFFFF_FFFF).ok()?;
    Some(())
}

#[derive(Clone, Debug)]
pub(crate) struct ExactDecimal {
    is_negative: bool,
    normalized_coefficient: BigUint,
    normalized_exponent: i64,
    normalized_digit_count: usize,
}

impl ExactDecimal {
    pub(crate) fn from_integer_lexeme(lexeme: &str) -> Option<Self> {
        let bytes = lexeme.as_bytes();
        let (is_negative, digits) = match bytes.first()? {
            b'-' => (true, bytes.get(1..)?),
            _ => (false, bytes),
        };
        if digits.is_empty() || digits.len() > MAX_INTEGER_DIGITS {
            return None;
        }
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        if digits.len() > 1 && digits.first() == Some(&b'0') {
            return None;
        }
        Some(Self::from_parts(is_negative, digits, 0))
    }

    pub(crate) fn from_float_lexeme(lexeme: &str) -> Option<Self> {
        if lexeme.len() > MAX_DECIMAL_DIGITS {
            return None;
        }
        let parts = DecimalLexeme::parse(lexeme)?;
        if parts.exponent.unsigned_abs() > MAX_DECIMAL_DIGITS as u64 {
            return None;
        }
        let binary = lexeme.parse::<f64>().ok()?;
        let has_nonzero_digit = parts.digits.iter().any(|&byte| byte != b'0');
        if !binary.is_finite() || (binary == 0.0 && has_nonzero_digit) {
            return None;
        }
        Some(Self::from_parts(
            parts.is_negative,
            &parts.digits,
            parts.exponent,
        ))
    }

    pub(crate) fn from_number(number: &StrictJsonNumber) -> Option<Self> {
        if number.is_integer {
            Self::from_integer_lexeme(&number.raw)
        } else {
            Self::from_float_lexeme(&number.raw)
        }
    }

    pub(crate) fn from_u64(value: u64) -> Self {
        let digits = value.to_string();
        Self::from_parts(false, digits.as_bytes(), 0)
    }

    #[cfg(test)]
    pub(crate) fn from_i64(value: i64) -> Self {
        let digits = value.unsigned_abs().to_string();
        Self::from_parts(value < 0, digits.as_bytes(), 0)
    }

    fn from_parts(is_negative: bool, raw_digits: &[u8], exponent: i64) -> Self {
        let without_leading = strip_leading_zeros(raw_digits);
        let significant = strip_trailing_zeros(without_leading);
        if significant.is_empty() {
            return Self {
                is_negative: false,
                normalized_coefficient: BigUint::zero(),
                normalized_exponent: 0,
                normalized_digit_count: 0,
            };
        }
        let trailing_zeros = without_leading.len() - significant.len();
        let normalized_exponent =
            exponent.saturating_add(i64::try_from(trailing_zeros).unwrap_or(i64::MAX));
        Self {
            is_negative,
            normalized_coefficient: BigUint::from_validated_digits(significant),
            normalized_exponent,
            normalized_digit_count: significant.len(),
        }
    }

    pub(crate) const fn is_zero(&self) -> bool {
        self.normalized_coefficient.is_zero()
    }

    pub(crate) const fn is_integer(&self) -> bool {
        self.is_zero() || self.normalized_exponent >= 0
    }

    pub(crate) fn write_canonical_key(&self, out: &mut String) {
        use std::fmt::Write as _;
        let _ = write!(out, "{}:{}:", self.signum(), self.normalized_exponent);
        for limb in &self.normalized_coefficient.limbs {
            let _ = write!(out, "{limb:08x}");
        }
    }

    const fn signum(&self) -> i8 {
        if self.is_zero() {
            0
        } else if self.is_negative {
            -1
        } else {
            1
        }
    }

    pub(crate) fn is_multiple_of(&self, divisor: &Self) -> bool {
        if divisor.is_zero() {
            return false;
        }
        if self.is_zero() {
            return true;
        }
        let shift_i128 =
            i128::from(self.normalized_exponent) - i128::from(divisor.normalized_exponent);
        let Ok(shift) = u64::try_from(shift_i128) else {
            return false;
        };
        let modulus = &divisor.normalized_coefficient;
        let Some(scale) = BigUint::pow_mod(&BigUint::from_u64(10), shift, modulus) else {
            return false;
        };
        let Some(left_rem) = self.normalized_coefficient.rem(modulus) else {
            return false;
        };
        left_rem
            .mul(&scale)
            .rem(modulus)
            .is_some_and(|remainder| remainder.is_zero())
    }

    fn cmp_magnitude(&self, other: &Self) -> Ordering {
        if self.is_zero() || other.is_zero() {
            return Ordering::Equal;
        }
        let left_adjusted = i128::from(self.normalized_exponent)
            + i128::try_from(self.normalized_digit_count).unwrap_or(0);
        let right_adjusted = i128::from(other.normalized_exponent)
            + i128::try_from(other.normalized_digit_count).unwrap_or(0);
        if left_adjusted != right_adjusted {
            return left_adjusted.cmp(&right_adjusted);
        }
        let shift = i128::from(self.normalized_exponent) - i128::from(other.normalized_exponent);
        match shift.cmp(&0) {
            Ordering::Greater => {
                let Some(scale) = usize::try_from(shift).ok() else {
                    return Ordering::Greater;
                };
                self.normalized_coefficient
                    .mul(&BigUint::power_of_ten(scale))
                    .cmp(&other.normalized_coefficient)
            }
            Ordering::Less => {
                let Some(scale) = usize::try_from(-shift).ok() else {
                    return Ordering::Less;
                };
                self.normalized_coefficient.cmp(
                    &other
                        .normalized_coefficient
                        .mul(&BigUint::power_of_ten(scale)),
                )
            }
            Ordering::Equal => self
                .normalized_coefficient
                .cmp(&other.normalized_coefficient),
        }
    }
}

impl PartialEq for ExactDecimal {
    fn eq(&self, other: &Self) -> bool {
        self.signum() == other.signum()
            && self.normalized_coefficient == other.normalized_coefficient
            && self.normalized_exponent == other.normalized_exponent
    }
}

impl Eq for ExactDecimal {}

impl Hash for ExactDecimal {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.signum().hash(state);
        self.normalized_coefficient.hash(state);
        self.normalized_exponent.hash(state);
    }
}

impl Ord for ExactDecimal {
    fn cmp(&self, other: &Self) -> Ordering {
        match self.signum().cmp(&other.signum()) {
            Ordering::Equal => {
                let order = self.cmp_magnitude(other);
                if self.signum() >= 0 {
                    order
                } else {
                    order.reverse()
                }
            }
            other_order => other_order,
        }
    }
}

impl PartialOrd for ExactDecimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub(crate) fn validate_price_string(value: &str) -> Option<String> {
    if value.starts_with('-') {
        return None;
    }
    let parts = DecimalLexeme::parse(value)?;
    let sig_digits = strip_leading_zeros(&parts.digits).len();
    let adjusted_offset = i64::try_from(sig_digits.max(1)).ok()? - 1;
    let adjusted = parts.exponent.checked_add(adjusted_offset)?;
    (-PRICE_ADJUSTED_LIMIT..=PRICE_ADJUSTED_LIMIT)
        .contains(&adjusted)
        .then(|| value.to_owned())
}

struct DecimalLexeme {
    is_negative: bool,
    digits: Vec<u8>,
    exponent: i64,
}

impl DecimalLexeme {
    fn parse(lexeme: &str) -> Option<Self> {
        let mut bytes = lexeme.as_bytes();
        let is_negative = bytes.first() == Some(&b'-');
        if is_negative {
            bytes = bytes.get(1..)?;
        }
        let int_len = bytes
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if int_len == 0 {
            return None;
        }
        let integer = bytes.get(..int_len)?;
        bytes = bytes.get(int_len..)?;
        let fraction = if bytes.first() == Some(&b'.') {
            let after_dot = bytes.get(1..)?;
            let frac_len = after_dot
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if frac_len == 0 {
                return None;
            }
            bytes = after_dot.get(frac_len..)?;
            after_dot.get(..frac_len)?
        } else {
            &[]
        };
        let written = parse_exponent(bytes)?;
        let frac_len_i64 = i64::try_from(fraction.len()).ok()?;
        let exponent = written.checked_sub(frac_len_i64)?;
        let mut digits = Vec::with_capacity(integer.len() + fraction.len());
        digits.extend_from_slice(integer);
        digits.extend_from_slice(fraction);
        Some(Self {
            is_negative,
            digits,
            exponent,
        })
    }
}

fn parse_exponent(bytes: &[u8]) -> Option<i64> {
    let Some(&marker) = bytes.first() else {
        return Some(0);
    };
    if marker != b'e' && marker != b'E' {
        return None;
    }
    let mut rest = bytes.get(1..)?;
    let negative = rest.first() == Some(&b'-');
    if negative || rest.first() == Some(&b'+') {
        rest = rest.get(1..)?;
    }
    if rest.is_empty() || !rest.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let significant = strip_leading_zeros(rest);
    let mut value: i64 = 0;
    for &byte in significant {
        value = value
            .checked_mul(10)?
            .checked_add(i64::from(byte.wrapping_sub(b'0')))?;
    }
    if negative {
        value.checked_neg()
    } else {
        Some(value)
    }
}

fn strip_leading_zeros(digits: &[u8]) -> &[u8] {
    let start = digits.iter().position(|&byte| byte != b'0');
    start.and_then(|index| digits.get(index..)).unwrap_or(&[])
}

fn strip_trailing_zeros(digits: &[u8]) -> &[u8] {
    let end = digits.iter().rposition(|&byte| byte != b'0');
    end.and_then(|index| digits.get(..=index)).unwrap_or(&[])
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;

    use super::*;

    fn hash_of<T: Hash>(value: &T) -> u64 {
        let mut hasher = DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn big_uint_arithmetic_and_knuth_remainder() {
        let a = BigUint::from_u64(0xFFFF_FFFF_FFFF_FFFF);
        let b = BigUint::from_u64(1);
        let sum = a.add(&b);
        assert_eq!(sum, BigUint::from_limbs(vec![0, 0, 1]));

        let shifted_zero_divisor = BigUint::from_limbs(vec![0x0000_0007, 0x8000_0000]);
        let rem_zero_shift = BigUint::from_limbs(vec![0x0000_0001, 0x7FFF_FFFF]);
        let dividend_zero_shift = shifted_zero_divisor
            .mul(&BigUint::from_u64(123_456))
            .add(&rem_zero_shift);
        assert_eq!(
            dividend_zero_shift.rem(&shifted_zero_divisor),
            Some(rem_zero_shift)
        );

        let shifted_divisor = BigUint::from_limbs(vec![0x0000_0009, 0x0000_0003, 0x0001_0000]);
        let rem_shifted = BigUint::from_limbs(vec![0x1234_5678, 0x9ABC_DEF0, 0x0000_FFFF]);
        let dividend_shifted = shifted_divisor
            .mul(&BigUint::from_u64(987_654_321))
            .add(&rem_shifted);
        assert_eq!(dividend_shifted.rem(&shifted_divisor), Some(rem_shifted));
        assert_eq!(dividend_shifted.rem(&BigUint::zero()), None);

        // shift == 31 (top_divisor == 1)
        let shift_31_divisor = BigUint::from_limbs(vec![0xDEAD_BEEF, 1]);
        let rem_shift_31 = BigUint::from_limbs(vec![0xCAFE_BABE, 0]);
        let dividend_shift_31 = shift_31_divisor
            .mul(&BigUint::from_u64(0x1_0000_0005))
            .add(&rem_shift_31);
        assert_eq!(dividend_shift_31.rem(&shift_31_divisor), Some(rem_shift_31));

        // estimate > u32::MAX (clamped to u32::MAX) and add_back recovery
        let clamp_divisor = BigUint::from_limbs(vec![1, 0x8000_0000]);
        let clamp_dividend = BigUint::from_limbs(vec![0, 0, 0x8000_0000]);
        assert_eq!(
            clamp_dividend.rem(&clamp_divisor),
            Some(BigUint::from_limbs(vec![1, 0x7FFF_FFFF]))
        );

        // Quotient refinement loop in estimate_quotient
        let refine_divisor = BigUint::from_limbs(vec![0xFFFF_FFFF, 0x8000_0000]);
        let refine_dividend = BigUint::from_limbs(vec![0, 0xFFFF_FFFF, 0x7FFF_FFFF]);
        assert_eq!(
            refine_dividend.rem(&refine_divisor),
            Some(BigUint::from_limbs(vec![0xFFFF_FFFE, 1]))
        );

        // 3-limb add_back recovery when estimate passes D3 without decrementing
        let add_back_divisor = BigUint::from_limbs(vec![0xFFFF_FFFF, 0, 0x8000_0000]);
        let add_back_dividend = BigUint::from_limbs(vec![0, 0, 0, 0x7FFF_FFFF]);
        assert_eq!(
            add_back_dividend.rem(&add_back_divisor),
            Some(BigUint::from_limbs(vec![0xFFFF_FFFD, 3, 0x7FFF_FFFF]))
        );

        assert_eq!(
            BigUint::pow_mod(&BigUint::from_u64(10), 6, &BigUint::from_u64(7)),
            Some(BigUint::from_u64(1))
        );
    }

    #[test]
    fn exact_decimal_equality_ordering_and_hash() {
        let hundred_exp = ExactDecimal::from_float_lexeme("1e2");
        let hundred_frac = ExactDecimal::from_float_lexeme("100.00");
        assert_eq!(hundred_exp, hundred_frac);
        assert_eq!(
            hundred_exp.as_ref().map(hash_of),
            hundred_frac.as_ref().map(hash_of)
        );
        assert_eq!(
            hundred_exp.as_ref().map(ExactDecimal::is_integer),
            Some(true)
        );

        let neg_zero = ExactDecimal::from_float_lexeme("-0.0");
        let pos_zero = ExactDecimal::from_integer_lexeme("0");
        assert_eq!(neg_zero, pos_zero);
        assert_eq!(
            neg_zero.as_ref().map(hash_of),
            pos_zero.as_ref().map(hash_of)
        );
        assert_eq!(neg_zero.as_ref().map(ExactDecimal::is_zero), Some(true));

        let small = ExactDecimal::from_float_lexeme("0.09");
        let tenth = ExactDecimal::from_float_lexeme("0.1");
        assert!(small < tenth);
        assert!(ExactDecimal::from_float_lexeme("-0.1") < ExactDecimal::from_float_lexeme("-0.09"));

        // Equal adjusted-exponent comparisons exercising shift > 0, shift < 0, and shift == 0
        let ten = ExactDecimal::from_integer_lexeme("10");
        let eleven = ExactDecimal::from_integer_lexeme("11");
        let twelve = ExactDecimal::from_integer_lexeme("12");
        assert!(ten < twelve);
        assert!(twelve > ten);
        assert!(eleven < twelve);

        let one = ExactDecimal::from_integer_lexeme("1");
        let one_point_09 = ExactDecimal::from_float_lexeme("1.09");
        let one_point_1 = ExactDecimal::from_float_lexeme("1.1");
        let one_point_0001 = ExactDecimal::from_float_lexeme("1.0001");
        assert!(one_point_09 < one_point_1);
        assert!(one_point_1 > one_point_09);
        assert!(one < one_point_0001);
        assert!(one_point_0001 > one);
        assert!(ExactDecimal::from_float_lexeme("-1.1") < ExactDecimal::from_float_lexeme("-1.09"));
        assert!(
            ExactDecimal::from_float_lexeme("-1.0001") < ExactDecimal::from_integer_lexeme("-1")
        );
        assert_eq!(
            Some(ExactDecimal::from_i64(42)),
            ExactDecimal::from_integer_lexeme("42")
        );
        assert_eq!(
            Some(ExactDecimal::from_i64(i64::MIN)),
            ExactDecimal::from_integer_lexeme("-9223372036854775808")
        );
    }

    #[test]
    fn exact_decimal_integer_vs_float_bounds() {
        let digits_311 = "1".repeat(311);
        let parsed_311 = ExactDecimal::from_integer_lexeme(&digits_311);
        assert!(parsed_311.is_some());
        assert_eq!(
            parsed_311.as_ref().map(ExactDecimal::is_integer),
            Some(true)
        );

        let digits_4300 = "9".repeat(4300);
        assert!(ExactDecimal::from_integer_lexeme(&digits_4300).is_some());
        let digits_4301 = "9".repeat(4301);
        assert!(ExactDecimal::from_integer_lexeme(&digits_4301).is_none());

        let too_long_float = format!("0.{}", "1".repeat(4095));
        assert!(ExactDecimal::from_float_lexeme(&too_long_float).is_none());
        assert!(ExactDecimal::from_float_lexeme("0e4096").is_some());
        assert!(ExactDecimal::from_float_lexeme("0e4097").is_none());
        assert!(ExactDecimal::from_float_lexeme("0e-4097").is_none());
        assert!(ExactDecimal::from_float_lexeme("0e1000000000").is_none());
        assert!(ExactDecimal::from_float_lexeme("1e309").is_none());
        assert!(ExactDecimal::from_float_lexeme("1e-400").is_none());
        assert!(ExactDecimal::from_float_lexeme("1.0e4096").is_none());
        assert_eq!(
            ExactDecimal::from_number(&StrictJsonNumber {
                raw: digits_311,
                is_integer: true,
                float_value: f64::INFINITY,
            }),
            parsed_311
        );
        assert_eq!(
            ExactDecimal::from_number(&StrictJsonNumber {
                raw: "0e1000000000".to_owned(),
                is_integer: false,
                float_value: 0.0,
            }),
            None
        );
    }

    #[test]
    fn exact_decimal_is_multiple_of_handles_extreme_exponents()
    -> std::result::Result<(), &'static str> {
        let big_int = ExactDecimal::from_integer_lexeme(&format!("1{}", "0".repeat(310)))
            .ok_or("expected 311-digit integer")?;
        let tiny_divisor = ExactDecimal::from_float_lexeme("1e-300").ok_or("expected 1e-300")?;
        assert!(big_int.is_multiple_of(&tiny_divisor));

        let value = ExactDecimal::from_float_lexeme("0.0075").ok_or("expected 0.0075")?;
        let step = ExactDecimal::from_float_lexeme("0.0001").ok_or("expected 0.0001")?;
        let bad_step = ExactDecimal::from_float_lexeme("0.0002").ok_or("expected 0.0002")?;
        assert!(value.is_multiple_of(&step));
        assert!(!value.is_multiple_of(&bad_step));

        let zero = ExactDecimal::from_integer_lexeme("0").ok_or("expected 0")?;
        assert!(zero.is_multiple_of(&step));
        assert!(!value.is_multiple_of(&zero));
        Ok(())
    }

    #[test]
    fn validate_price_string_edge_cases() {
        for valid in [
            "0",
            "0.0",
            "0.00",
            "00.5",
            "1e-30",
            "1e30",
            "1.000e30",
            "0.000000000000000000000000000001",
            "1000000000000000000000000000000",
        ] {
            assert_eq!(validate_price_string(valid).as_deref(), Some(valid));
        }
        for invalid in [
            "",
            "-1",
            "+1",
            "0e100",
            "0e31",
            "0e-31",
            "1e-31",
            "1e31",
            "1e99999999999999999999999",
            "0.0000000000000000000000000000001",
            "10000000000000000000000000000000",
            "NaN",
            "Infinity",
            "1.",
            ".5",
        ] {
            assert_eq!(
                validate_price_string(invalid),
                None,
                "expected None for {invalid}"
            );
        }
    }
}
