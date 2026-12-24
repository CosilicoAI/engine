//! The number every exact evaluator computes with.
//!
//! A `Decimal` holds 28 significant digits, so `2 / 3` cannot be one. A
//! [`Number`] is a plain decimal, exact as it stands, or a [`Fraction`]: the
//! exact value as a ratio in lowest terms, with the *running decimal* beside
//! it. The running decimal is what the same operations give when each
//! quotient is rounded to a decimal, which is how the engine computed before
//! it kept fractions (#318). The two have separate jobs:
//!
//! * the exact value decides: comparisons, `min` and `max`, `floor` and
//!   `ceil`, declared rounding, zero tests, table keys, counts, and the exact
//!   value, the size and the range of every later result;
//! * the running decimal only gives digits to write. [`Fraction::written`] is
//!   the exact value when a `Decimal` can hold it, and otherwise the running
//!   decimal, unless that has drifted from the exact value.
//!
//! Nothing decided may depend on the running decimal: a sum over related
//! entities adds it up in the order an evaluator meets them, and evaluators
//! differ in that order.
//!
//! Only division makes a fraction. Two values that decimals hold add, subtract
//! and multiply as those decimals, however they were computed, rounding in the
//! 28th digit when they must. So a program that never divides computes exactly
//! what it did.
//!
//! Explain, fast and decimal dense share this module, [`RelatedSum`] included,
//! so its limits are the same in all three. `docs/execution-semantics.md`
//! ("Exact fractions") states them.
#![deny(clippy::arithmetic_side_effects)]

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use num_bigint::BigUint;
use rust_decimal::Decimal;
use rust_decimal::prelude::ToPrimitive;

use crate::engine::{
    ArithmeticError, EvalError, checked_add, checked_div, checked_mul, checked_sub,
    decimal_tie_prefers,
};
use crate::lazy::{RowMask, copied_rows, filled_rows};
use crate::model::{Extreme, Rounding, RoundingMode};

/// Read decimal text in a program or a request: plain digits as `Decimal`
/// reads them, or a number with an exponent, `-7.6e-13`, as programs write
/// very small and very large floats (#42). An exponent moves the decimal
/// point and nothing else, so `1.5e-3` is what `0.0015` is, digits past the
/// 28th decimal place round as they do there, and a number too large for a
/// `Decimal` is refused.
pub(crate) fn read_decimal(text: &str) -> Option<Decimal> {
    if text.contains(['e', 'E']) {
        Decimal::from_str(&without_exponent(text)?).ok()
    } else {
        Decimal::from_str(text).ok()
    }
}

/// [`read_decimal`], refusing text that a `Decimal` can't hold exactly.
pub(crate) fn read_decimal_exact(text: &str) -> Option<Decimal> {
    if text.contains(['e', 'E']) {
        Decimal::from_str_exact(&without_exponent(text)?).ok()
    } else {
        Decimal::from_str_exact(text).ok()
    }
}

/// `[+-]digits[.digits]e[+-]digits` with its exponent written out.
fn without_exponent(text: &str) -> Option<String> {
    let all_digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let (mantissa, exponent) = text.split_once(['e', 'E'])?;
    let (sign, unsigned) = match mantissa.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", mantissa.strip_prefix('+').unwrap_or(mantissa)),
    };
    let (whole, fraction) = match unsigned.split_once('.') {
        Some((whole, fraction)) if all_digits(fraction) => (whole, fraction),
        Some(_) => return None,
        None => (unsigned, ""),
    };
    let (down, power) = match exponent.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, exponent.strip_prefix('+').unwrap_or(exponent)),
    };
    if !all_digits(whole) || !all_digits(power) {
        return None;
    }
    let all = format!("{whole}{fraction}");
    let digits = all.trim_start_matches('0');
    if digits.is_empty() {
        return Some("0".to_string());
    }
    // Where the point stands, counted from the first digit that isn't zero.
    // A power too long for an `i64` puts it out of reach on either side.
    let power = power.parse::<i64>().unwrap_or(i64::MAX);
    let leading = i64::try_from(all.len() - digits.len()).ok()?;
    let point = i64::try_from(whole.len())
        .ok()?
        .saturating_sub(leading)
        .saturating_add(if down { power.saturating_neg() } else { power });
    // The largest `Decimal` has 29 digits before its point. Past 40 zeros
    // after the point, every number rounds to zero, or is refused as inexact.
    if point > 29 {
        return None;
    }
    let zeros = |count: i64| "0".repeat(usize::try_from(count).unwrap_or(0));
    if point <= 0 {
        return Some(format!(
            "{sign}0.{}{digits}",
            zeros(point.saturating_neg().min(40))
        ));
    }
    let point = usize::try_from(point).ok()?;
    Some(if point < digits.len() {
        format!("{sign}{}.{}", &digits[..point], &digits[point..])
    } else {
        format!("{sign}{digits}{}", "0".repeat(point - digits.len()))
    })
}

/// The longest denominator a fraction may carry, in bits. An operation whose
/// exact result has a longer one gives the nearest `Decimal` instead
/// (`Ratio::nearest`), and a [`RelatedSum`] that would have one adds its members
/// rounded that way.
///
/// A sum of thirty-five yearly amounts, each divided by its own 23-bit wage
/// index, needs about 800 bits, so a statute stays far below the bound. It
/// exists so that each operation of a long chain of divisions has a bounded
/// cost.
pub(crate) const MAX_FRACTION_BITS: u64 = 4096;

/// The largest mantissa of a `Decimal`: 2^96 - 1.
const MAX_MANTISSA: u128 = (1 << 96) - 1;

/// The largest scale of a `Decimal`.
const MAX_SCALE: u32 = 28;

/// `10^n` modulo 2^128, for the scales of a `Decimal` (all below 2^128) and
/// for twice as many, which [`divides_exactly`] uses.
const POWERS_OF_TEN: [u128; 57] = {
    let mut powers = [1_u128; 57];
    let mut index = 1;
    while index < powers.len() {
        powers[index] = powers[index - 1].wrapping_mul(10);
        index += 1;
    }
    powers
};

// ---------------------------------------------------------------------------
// Ratios
// ---------------------------------------------------------------------------

/// The unsigned integers a ratio's terms are held in. An operation whose
/// result does not fit answers `None`, and the ratio is computed again in the
/// wider type. [`BigUint`] always fits.
trait Natural: Clone + Ord {
    fn one() -> Self;
    fn is_zero(&self) -> bool;
    fn is_odd(&self) -> bool;
    fn bits(&self) -> u64;
    fn gcd(&self, other: &Self) -> Self;
    fn plus(&self, other: &Self) -> Option<Self>;
    /// `self - other`, for `other <= self`.
    fn minus(&self, other: &Self) -> Self;
    fn times(&self, other: &Self) -> Option<Self>;
    /// The quotient and the remainder, for a nonzero `divisor`.
    fn divided(&self, divisor: &Self) -> (Self, Self);
    /// `self * other` against `third * fourth`.
    fn compare_products(&self, other: &Self, third: &Self, fourth: &Self) -> Ordering;
}

// The operands these operators take are bounded where they are called: a
// divisor is a denominator, a power of ten or a common divisor of a nonzero
// term, so never zero, and `minus` takes the smaller value from the larger.
#[allow(clippy::arithmetic_side_effects)]
impl Natural for u128 {
    fn one() -> Self {
        1
    }

    fn is_zero(&self) -> bool {
        *self == 0
    }

    fn is_odd(&self) -> bool {
        self & 1 == 1
    }

    fn bits(&self) -> u64 {
        u64::from(u128::BITS - self.leading_zeros())
    }

    fn gcd(&self, other: &Self) -> Self {
        match (u64::try_from(*self), u64::try_from(*other)) {
            (Ok(left), Ok(right)) => u128::from(num_integer::gcd(left, right)),
            _ => num_integer::gcd(*self, *other),
        }
    }

    fn plus(&self, other: &Self) -> Option<Self> {
        self.checked_add(*other)
    }

    fn minus(&self, other: &Self) -> Self {
        self - other
    }

    fn times(&self, other: &Self) -> Option<Self> {
        self.checked_mul(*other)
    }

    fn divided(&self, divisor: &Self) -> (Self, Self) {
        // Most terms fit in 64 bits, where division is many times faster.
        match (u64::try_from(*self), u64::try_from(*divisor)) {
            (Ok(dividend), Ok(divisor)) => (
                u128::from(dividend / divisor),
                u128::from(dividend % divisor),
            ),
            _ => (self / divisor, self % divisor),
        }
    }

    fn compare_products(&self, other: &Self, third: &Self, fourth: &Self) -> Ordering {
        match (self.checked_mul(*other), third.checked_mul(*fourth)) {
            (Some(left), Some(right)) => left.cmp(&right),
            _ => wide_product(*self, *other).cmp(&wide_product(*third, *fourth)),
        }
    }
}

/// The 256-bit product of two `u128`s, high half first.
fn wide_product(left: u128, right: u128) -> (u128, u128) {
    const LOW: u128 = u64::MAX as u128;
    let (left_high, left_low) = (left >> 64, left & LOW);
    let (right_high, right_low) = (right >> 64, right & LOW);
    // Products of 64-bit halves fit in a u128, and the middle column adds
    // three values below 2^64, so nothing here wraps.
    let low = left_low.wrapping_mul(right_low);
    let first = left_low.wrapping_mul(right_high);
    let second = left_high.wrapping_mul(right_low);
    let high = left_high.wrapping_mul(right_high);
    let middle = (low >> 64)
        .wrapping_add(first & LOW)
        .wrapping_add(second & LOW);
    (
        high.wrapping_add(first >> 64)
            .wrapping_add(second >> 64)
            .wrapping_add(middle >> 64),
        (middle << 64) | (low & LOW),
    )
}

// `BigUint` grows as it must; the bounds on divisors and on `minus` are those
// of the `u128` implementation. `MAX_FRACTION_BITS` bounds the operands.
#[allow(clippy::arithmetic_side_effects)]
impl Natural for BigUint {
    fn one() -> Self {
        BigUint::from(1_u8)
    }

    fn is_zero(&self) -> bool {
        self.bits() == 0
    }

    fn is_odd(&self) -> bool {
        self.bit(0)
    }

    fn bits(&self) -> u64 {
        BigUint::bits(self)
    }

    fn gcd(&self, other: &Self) -> Self {
        num_integer::Integer::gcd(self, other)
    }

    fn plus(&self, other: &Self) -> Option<Self> {
        Some(self + other)
    }

    fn minus(&self, other: &Self) -> Self {
        self - other
    }

    fn times(&self, other: &Self) -> Option<Self> {
        Some(self * other)
    }

    fn divided(&self, divisor: &Self) -> (Self, Self) {
        num_integer::Integer::div_rem(self, divisor)
    }

    fn compare_products(&self, other: &Self, third: &Self, fourth: &Self) -> Ordering {
        (self * other).cmp(&(third * fourth))
    }
}

/// A ratio's terms. In a [`Ratio`] they are in lowest terms, the denominator
/// is not zero and zero is `0/1` without a sign, so equal ratios have equal
/// terms.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Terms<N> {
    negative: bool,
    numerator: N,
    denominator: N,
}

impl<N: Natural> Terms<N> {
    /// The sum in lowest terms, given both operands in lowest terms. Only a
    /// divisor the two denominators share can cancel (Knuth, TAOCP 4.5.1).
    fn sum(&self, other: &Self) -> Option<Self> {
        let shared = self.denominator.gcd(&other.denominator);
        let left_part = self.denominator.divided(&shared).0;
        let right_part = other.denominator.divided(&shared).0;
        let left = self.numerator.times(&right_part)?;
        let right = other.numerator.times(&left_part)?;
        let (negative, numerator) =
            Self::signed_sum((self.negative, left), (other.negative, right))?;
        if numerator.is_zero() {
            return Some(Self {
                negative: false,
                numerator,
                denominator: N::one(),
            });
        }
        let cancelled = numerator.gcd(&shared);
        Some(Self {
            negative,
            numerator: numerator.divided(&cancelled).0,
            denominator: left_part.times(&other.denominator.divided(&cancelled).0)?,
        })
    }

    /// The sum of two integers, each after whether it is negative. Zero is not.
    fn signed_sum(
        (left_negative, left): (bool, N),
        (right_negative, right): (bool, N),
    ) -> Option<(bool, N)> {
        let (negative, sum) = if left_negative == right_negative {
            (left_negative, left.plus(&right)?)
        } else if left < right {
            (right_negative, right.minus(&left))
        } else {
            (left_negative, left.minus(&right))
        };
        Some((negative && !sum.is_zero(), sum))
    }

    /// The sum over the least common multiple of the two denominators. The
    /// operands need not be in lowest terms and the sum is not reduced to
    /// them, so its denominator is the same whatever cancelled on the way.
    fn over_common(&self, other: &Self) -> Option<Self> {
        // The members of a sum mostly share a denominator, and then one
        // division finds that out.
        let (quotient, rest) = self.denominator.divided(&other.denominator);
        let (left_factor, right_factor) = if rest.is_zero() {
            (N::one(), quotient)
        } else {
            let shared = other.denominator.gcd(&rest);
            (
                other.denominator.divided(&shared).0,
                self.denominator.divided(&shared).0,
            )
        };
        let left = self.numerator.times(&left_factor)?;
        let right = other.numerator.times(&right_factor)?;
        let (negative, numerator) =
            Self::signed_sum((self.negative, left), (other.negative, right))?;
        Some(Self {
            negative,
            numerator,
            denominator: self.denominator.times(&left_factor)?,
        })
    }

    /// The same value in lowest terms.
    fn lowest(&self) -> Self {
        // The common divisor of zero and the denominator is the denominator.
        let shared = self.numerator.gcd(&self.denominator);
        Self {
            negative: self.negative,
            numerator: self.numerator.divided(&shared).0,
            denominator: self.denominator.divided(&shared).0,
        }
    }

    /// `(a / b) * (c / d)` in lowest terms, given each factor in lowest terms
    /// and `b` and `d` nonzero.
    fn product(negative: bool, (a, b): (&N, &N), (c, d): (&N, &N)) -> Option<Self> {
        if a.is_zero() || c.is_zero() {
            return Some(Self {
                negative: false,
                numerator: a.min(c).clone(),
                denominator: N::one(),
            });
        }
        let first = a.gcd(d);
        let second = c.gcd(b);
        Some(Self {
            negative,
            numerator: a.divided(&first).0.times(&c.divided(&second).0)?,
            denominator: b.divided(&second).0.times(&d.divided(&first).0)?,
        })
    }

    fn times(&self, other: &Self) -> Option<Self> {
        Self::product(
            self.negative != other.negative,
            (&self.numerator, &self.denominator),
            (&other.numerator, &other.denominator),
        )
    }

    /// The quotient by a nonzero `other`.
    fn over(&self, other: &Self) -> Option<Self> {
        Self::product(
            self.negative != other.negative,
            (&self.numerator, &self.denominator),
            (&other.denominator, &other.numerator),
        )
    }

    /// The order of the two values. The terms need not be the lowest.
    fn compare(&self, other: &Self) -> Ordering {
        let magnitudes = || {
            self.numerator
                .compare_products(&other.denominator, &other.numerator, &self.denominator)
        };
        match (self.negative, other.negative) {
            (false, false) => magnitudes(),
            (true, true) => magnitudes().reverse(),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
        }
    }

    /// The magnitude of `self * power` rounded to an integer under `mode`.
    fn rounded(&self, power: &N, mode: RoundingMode) -> Option<N> {
        let (whole, rest) = self.numerator.times(power)?.divided(&self.denominator);
        let away_from_zero = match mode {
            RoundingMode::Floor => self.negative && !rest.is_zero(),
            RoundingMode::Ceil => !self.negative && !rest.is_zero(),
            RoundingMode::HalfUp | RoundingMode::HalfEven => {
                match rest.cmp(&self.denominator.minus(&rest)) {
                    Ordering::Greater => true,
                    Ordering::Equal => mode == RoundingMode::HalfUp || whole.is_odd(),
                    Ordering::Less => false,
                }
            }
        };
        if away_from_zero {
            whole.plus(&N::one())
        } else {
            Some(whole)
        }
    }
}

impl Terms<u128> {
    fn widened(&self) -> Terms<BigUint> {
        Terms {
            negative: self.negative,
            numerator: BigUint::from(self.numerator),
            denominator: BigUint::from(self.denominator),
        }
    }
}

/// An exact rational value. The terms are `Small` whenever both fit in 128
/// bits, so equal values are equal ratios.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ratio {
    Small(Terms<u128>),
    Large(Terms<BigUint>),
}

impl Ratio {
    fn integer(value: u128) -> Self {
        Self::Small(Terms {
            negative: false,
            numerator: value,
            denominator: 1,
        })
    }

    /// A decimal's value, in lowest terms. A mantissa is below 2^96 and a
    /// scale at most 28, so both terms fit in 128 bits.
    fn from_decimal(value: Decimal) -> Self {
        let mut terms = decimal_terms(value);
        if terms.numerator == 0 {
            return Self::integer(0);
        }
        // The denominator is a power of ten, so only twos and fives cancel.
        let twos = terms
            .numerator
            .trailing_zeros()
            .min(terms.denominator.trailing_zeros());
        terms.numerator >>= twos;
        terms.denominator >>= twos;
        while terms.denominator.is_multiple_of(5) && terms.numerator.is_multiple_of(5) {
            terms.numerator = terms.numerator.divided(&5).0;
            terms.denominator = terms.denominator.divided(&5).0;
        }
        Self::Small(terms)
    }

    fn widened(&self) -> Cow<'_, Terms<BigUint>> {
        match self {
            Self::Small(terms) => Cow::Owned(terms.widened()),
            Self::Large(terms) => Cow::Borrowed(terms),
        }
    }

    /// `operation` in 128 bits when the operands and every step fit, in big
    /// integers otherwise.
    fn combine(
        &self,
        other: &Self,
        small: fn(&Terms<u128>, &Terms<u128>) -> Option<Terms<u128>>,
        large: fn(&Terms<BigUint>, &Terms<BigUint>) -> Option<Terms<BigUint>>,
    ) -> Self {
        if let (Self::Small(left), Self::Small(right)) = (self, other)
            && let Some(terms) = small(left, right)
        {
            return Self::Small(terms);
        }
        let terms = large(&self.widened(), &other.widened()).expect("a big integer always fits");
        Self::narrowed(terms)
    }

    /// `terms`, in 128 bits when both fit.
    fn narrowed(terms: Terms<BigUint>) -> Self {
        match (terms.numerator.to_u128(), terms.denominator.to_u128()) {
            (Some(numerator), Some(denominator)) => Self::Small(Terms {
                negative: terms.negative,
                numerator,
                denominator,
            }),
            _ => Self::Large(terms),
        }
    }

    fn plus(&self, other: &Self) -> Self {
        self.combine(other, Terms::sum, Terms::sum)
    }

    /// The sum of `values`, or `None` when the least common multiple of their
    /// denominators is longer than `MAX_FRACTION_BITS`. Neither depends on the
    /// order of the values: the multiple only grows as they are taken in, so
    /// one that is too long at some value is too long at the end. Stopping
    /// there bounds the work: a value whose denominator divides the multiple
    /// costs one division to tell, and any other at least doubles the multiple,
    /// which can happen `MAX_FRACTION_BITS` times.
    fn total_of<'a>(values: impl Iterator<Item = Cow<'a, Self>>) -> Option<Self> {
        // Over the common multiple, and so not in lowest terms, until the end.
        let mut total = Self::integer(0);
        for value in values {
            total = total.combine(&value, Terms::over_common, Terms::over_common);
            if total.is_too_long() {
                return None;
            }
        }
        Some(match total {
            Self::Small(terms) => Self::Small(terms.lowest()),
            Self::Large(terms) => Self::narrowed(terms.lowest()),
        })
    }

    fn minus(&self, other: &Self) -> Self {
        self.plus(&other.negated())
    }

    fn times(&self, other: &Self) -> Self {
        self.combine(other, Terms::times, Terms::times)
    }

    /// The quotient by a nonzero `other`.
    fn over(&self, other: &Self) -> Self {
        self.combine(other, Terms::over, Terms::over)
    }

    fn negated(&self) -> Self {
        let mut negated = self.clone();
        match &mut negated {
            Self::Small(terms) => terms.negative = !terms.negative && terms.numerator != 0,
            Self::Large(terms) => terms.negative = !terms.negative && !terms.numerator.is_zero(),
        }
        negated
    }

    fn magnitude(&self) -> Self {
        if self.is_negative() {
            self.negated()
        } else {
            self.clone()
        }
    }

    fn is_negative(&self) -> bool {
        match self {
            Self::Small(terms) => terms.negative,
            Self::Large(terms) => terms.negative,
        }
    }

    fn is_zero(&self) -> bool {
        matches!(self, Self::Small(terms) if terms.numerator == 0)
    }

    /// Whether the denominator is longer than `MAX_FRACTION_BITS`. The
    /// numerator has no test of its own: a value in `Decimal`'s range has one
    /// at most 96 bits longer than its denominator.
    fn is_too_long(&self) -> bool {
        let length = match self {
            Self::Small(terms) => terms.denominator.bits(),
            Self::Large(terms) => terms.denominator.bits(),
        };
        length > MAX_FRACTION_BITS
    }

    fn compare(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Small(left), Self::Small(right)) => left.compare(right),
            _ => self.widened().compare(&other.widened()),
        }
    }

    fn compare_decimal(&self, other: Decimal) -> Ordering {
        let other = decimal_terms(other);
        match self {
            Self::Small(terms) => terms.compare(&other),
            Self::Large(terms) => terms.compare(&other.widened()),
        }
    }

    /// Whether the magnitude is above `Decimal::MAX`.
    fn is_beyond_decimal(&self) -> bool {
        match self {
            Self::Small(terms) => {
                terms.numerator > MAX_MANTISSA
                    && terms
                        .numerator
                        .compare_products(&1, &MAX_MANTISSA, &terms.denominator)
                        .is_gt()
            }
            Self::Large(terms) => terms
                .numerator
                .compare_products(
                    &BigUint::one(),
                    &BigUint::from(MAX_MANTISSA),
                    &terms.denominator,
                )
                .is_gt(),
        }
    }

    /// The value rounded to `scale` decimal places under `mode`, or `None`
    /// when a `Decimal` cannot hold that many digits of it. A zero keeps the
    /// value's sign, as `Decimal`'s own rounding does.
    fn rounded(&self, scale: u32, mode: RoundingMode) -> Option<Decimal> {
        let power = POWERS_OF_TEN[scale as usize];
        let small = match self {
            Self::Small(terms) => terms.rounded(&power, mode),
            Self::Large(_) => None,
        };
        let mantissa = match small {
            Some(mantissa) => mantissa,
            None => self
                .widened()
                .rounded(&BigUint::from(power), mode)?
                .to_u128()?,
        };
        decimal_of(self.is_negative(), mantissa, scale)
    }

    /// The value rounded under `mode` to exactly `places` decimal places, or
    /// `None` when no `Decimal` holds the result. Only zeros at its end are
    /// dropped to make it fit, so the result is never the value rounded to
    /// fewer places.
    fn rounded_to_places(&self, places: u32, mode: RoundingMode) -> Option<Decimal> {
        if places <= MAX_SCALE
            && let Some(value) = self.rounded(places, mode)
        {
            return Some(value);
        }
        let ten = BigUint::from(10_u8);
        let mut mantissa = self.widened().rounded(&ten.pow(places), mode)?;
        let mut scale = places;
        while scale > MAX_SCALE || mantissa > BigUint::from(MAX_MANTISSA) {
            let (shorter, digit) = mantissa.divided(&ten);
            if scale == 0 || !digit.is_zero() {
                return None;
            }
            mantissa = shorter;
            scale = scale.saturating_sub(1);
        }
        decimal_of(self.is_negative(), mantissa.to_u128()?, scale)
    }

    /// The `Decimal` nearest the value: digits to write, or a value to go on
    /// with when the exact one is too long to carry. That is the value rounded
    /// half to even to as many places as a `Decimal` can hold of it, or the
    /// greatest `Decimal` with one place more, should that be nearer. The value
    /// must not be beyond `Decimal::MAX`, an integer, so rounding it to an
    /// integer never is either.
    fn nearest(&self) -> Decimal {
        let (scale, value) = (0..=MAX_SCALE)
            .rev()
            .find_map(|scale| Some((scale, self.rounded(scale, RoundingMode::HalfEven)?)))
            .expect("a value within Decimal's range rounds to an integer within it");
        if scale == MAX_SCALE {
            return value;
        }
        // At one place more the value rounds past every `Decimal`, so it lies
        // above them all. More places only lower the greatest.
        let greatest = decimal_of(self.is_negative(), MAX_MANTISSA, scale.saturating_add(1))
            .expect("the greatest mantissa");
        let distance = |decimal| self.minus(&Self::from_decimal(decimal)).magnitude();
        if distance(greatest).compare(&distance(value)).is_lt() {
            greatest
        } else {
            value
        }
    }

    /// The value as a decimal, when a `Decimal` holds it exactly.
    fn as_decimal(&self) -> Option<Decimal> {
        // A decimal's lowest terms fit in 128 bits, so a large ratio is none.
        let Self::Small(terms) = self else {
            return None;
        };
        let twos = terms.denominator.trailing_zeros();
        let mut rest = terms.denominator >> twos;
        let mut fives = 0_u32;
        while rest > 1 {
            let (quotient, remainder) = rest.divided(&5);
            if remainder != 0 {
                return None;
            }
            rest = quotient;
            fives = fives.saturating_add(1);
        }
        let scale = twos.max(fives);
        if scale > MAX_SCALE {
            return None;
        }
        let power = POWERS_OF_TEN[scale as usize].divided(&terms.denominator).0;
        decimal_of(terms.negative, terms.numerator.checked_mul(power)?, scale)
    }

    /// The value as an integer, or its integer part.
    fn whole(&self) -> (Option<i64>, bool) {
        let (whole, exact) = match self {
            Self::Small(terms) => {
                let (whole, rest) = terms.numerator.divided(&terms.denominator);
                (i128::try_from(whole).ok(), rest == 0)
            }
            Self::Large(terms) => {
                let (whole, rest) = terms.numerator.divided(&terms.denominator);
                (whole.to_i128(), rest.is_zero())
            }
        };
        let signed = whole.and_then(|whole| {
            if self.is_negative() {
                whole.checked_neg()
            } else {
                Some(whole)
            }
        });
        (signed.and_then(|whole| i64::try_from(whole).ok()), exact)
    }
}

/// A decimal's own terms: its mantissa over its power of ten.
fn decimal_terms(value: Decimal) -> Terms<u128> {
    Terms {
        negative: value.is_sign_negative() && !value.is_zero(),
        numerator: value.mantissa().unsigned_abs(),
        denominator: POWERS_OF_TEN[value.scale() as usize],
    }
}

/// `mantissa / 10^scale` for a scale of at most 28, or `None` when the
/// mantissa is wider than a `Decimal`'s.
fn decimal_of(negative: bool, mantissa: u128, scale: u32) -> Option<Decimal> {
    if mantissa > MAX_MANTISSA {
        return None;
    }
    let mut value = Decimal::from_i128_with_scale(i128::try_from(mantissa).ok()?, scale);
    value.set_sign_negative(negative);
    Some(value)
}

/// Whether `quotient`, the decimal nearest `dividend / divisor`, is exactly
/// that quotient.
fn divides_exactly(dividend: Decimal, divisor: Decimal, quotient: Decimal) -> bool {
    let dividend_scale = dividend.scale();
    // At most 56.
    let product_scale = quotient.scale().saturating_add(divisor.scale());
    let dividend = dividend.mantissa().unsigned_abs();
    let divisor = divisor.mantissa().unsigned_abs();
    let quotient = quotient.mantissa().unsigned_abs();
    if let Some(shift) = product_scale.checked_sub(dividend_scale) {
        // Compare `quotient * divisor` with the dividend at the product's
        // scale, modulo 2^128. The quotient is within one unit of its last
        // digit, so the two integers differ by at most the divisor's
        // mantissa, which is below 2^96: equal modulo 2^128 is equal.
        quotient.wrapping_mul(divisor) == dividend.wrapping_mul(POWERS_OF_TEN[shift as usize])
    } else {
        // The dividend has more decimal places than the product. It fits in
        // 96 bits, so a product that does not fit in 128 cannot equal it.
        let shift = dividend_scale.saturating_sub(product_scale);
        quotient
            .checked_mul(divisor)
            .and_then(|product| product.checked_mul(POWERS_OF_TEN[shift as usize]))
            == Some(dividend)
    }
}

// ---------------------------------------------------------------------------
// Numbers
// ---------------------------------------------------------------------------

/// A computed value that a `Decimal` does not hold exactly, or that the same
/// operations on rounded quotients would not reach. One of the second kind
/// computes as the decimal it equals. Only the engine makes a `Fraction`;
/// outside it a value is its [`written`](Fraction::written) decimal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fraction(Arc<Parts>);

#[derive(Debug, PartialEq, Eq)]
struct Parts {
    /// Never beyond `Decimal::MAX`, never with a denominator longer than
    /// `MAX_FRACTION_BITS`, and never equal to `running`.
    exact: Ratio,
    running: Decimal,
}

impl Fraction {
    /// The decimal written for this value: the value itself when a `Decimal`
    /// holds it, so a product that comes back to 200 writes 200. Otherwise the
    /// running decimal, whose digits are the ones the engine printed before it
    /// kept fractions; or, should cancellation have left that decimal more
    /// than one part in 10^18 (or 10^-18, for a value below one) away, the
    /// `Decimal` nearest the value.
    pub fn written(&self) -> Decimal {
        let Parts { exact, running } = &*self.0;
        if let Some(value) = exact.as_decimal() {
            return value;
        }
        let drift = exact
            .minus(&Ratio::from_decimal(*running))
            .magnitude()
            .times(&Ratio::integer(POWERS_OF_TEN[18]));
        if drift.compare(&Ratio::integer(1)).is_le() || drift.compare(&exact.magnitude()).is_le() {
            *running
        } else {
            exact.nearest()
        }
    }
}

impl fmt::Display for Fraction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.written().fmt(formatter)
    }
}

/// A number inside the explain, fast and decimal dense evaluators. Equality
/// and order are those of the exact values.
#[derive(Clone, Debug)]
pub(crate) enum Number {
    Decimal(Decimal),
    Fraction(Fraction),
}

impl From<Decimal> for Number {
    fn from(value: Decimal) -> Self {
        Self::Decimal(value)
    }
}

impl PartialEq for Number {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Number {}

impl PartialOrd for Number {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Number {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Decimal(left), Self::Decimal(right)) => left.cmp(right),
            (Self::Fraction(left), Self::Decimal(right)) => left.0.exact.compare_decimal(*right),
            (Self::Decimal(left), Self::Fraction(right)) => {
                right.0.exact.compare_decimal(*left).reverse()
            }
            (Self::Fraction(left), Self::Fraction(right)) => left.0.exact.compare(&right.0.exact),
        }
    }
}

impl Number {
    pub(crate) const ZERO: Self = Self::Decimal(Decimal::ZERO);

    /// The running decimal; a plain decimal is its own.
    #[inline]
    fn running(&self) -> Decimal {
        match self {
            Self::Decimal(value) => *value,
            Self::Fraction(fraction) => fraction.0.running,
        }
    }

    fn exact(&self) -> Cow<'_, Ratio> {
        match self {
            Self::Decimal(value) => Cow::Owned(Ratio::from_decimal(*value)),
            Self::Fraction(fraction) => Cow::Borrowed(&fraction.0.exact),
        }
    }

    /// The decimal this number equals, when there is one.
    #[inline]
    fn held(&self) -> Option<Decimal> {
        match self {
            Self::Decimal(value) => Some(*value),
            Self::Fraction(fraction) => fraction.0.exact.as_decimal(),
        }
    }

    /// The `Decimal` nearest the exact value.
    fn nearest(&self) -> Decimal {
        match self {
            Self::Decimal(value) => *value,
            Self::Fraction(fraction) => fraction.0.exact.nearest(),
        }
    }

    /// The decimal written for this number.
    pub(crate) fn written(&self) -> Decimal {
        match self {
            Self::Decimal(value) => *value,
            Self::Fraction(fraction) => fraction.written(),
        }
    }

    /// The number as an error message names it. A fraction says that it is
    /// one, because its digits can be those of a bound it is not equal to.
    pub(crate) fn described(&self) -> String {
        let digits = self.written().normalize();
        if self.held().is_some() {
            digits.to_string()
        } else {
            format!("a fraction written as {digits}")
        }
    }

    #[inline]
    pub(crate) fn is_zero(&self) -> bool {
        match self {
            Self::Decimal(value) => value.is_zero(),
            Self::Fraction(fraction) => fraction.0.exact.is_zero(),
        }
    }

    #[inline]
    pub(crate) fn checked_add(&self, other: &Self) -> Result<Self, ArithmeticError> {
        match (self, other) {
            (Self::Decimal(left), Self::Decimal(right)) => {
                checked_add(*left, *right).map(Self::Decimal)
            }
            _ => self.combined(other, "addition", checked_add, Ratio::plus),
        }
    }

    #[inline]
    pub(crate) fn checked_sub(&self, other: &Self) -> Result<Self, ArithmeticError> {
        match (self, other) {
            (Self::Decimal(left), Self::Decimal(right)) => {
                checked_sub(*left, *right).map(Self::Decimal)
            }
            _ => self.combined(other, "subtraction", checked_sub, Ratio::minus),
        }
    }

    #[inline]
    pub(crate) fn checked_mul(&self, other: &Self) -> Result<Self, ArithmeticError> {
        match (self, other) {
            (Self::Decimal(left), Self::Decimal(right)) => {
                checked_mul(*left, *right).map(Self::Decimal)
            }
            _ => self.combined(other, "multiplication", checked_mul, Ratio::times),
        }
    }

    /// The quotient: a plain decimal when that is exact, a fraction otherwise.
    /// A divisor whose exact value is zero is `DivisionByZero`, whatever its
    /// running decimal.
    #[inline]
    pub(crate) fn checked_div(&self, divisor: &Self) -> Result<Self, ArithmeticError> {
        if divisor.is_zero() {
            return Err(ArithmeticError::DivisionByZero);
        }
        // The decimal division has no result when the quotient is out of range,
        // or when a divisor too small for a `Decimal` runs as zero.
        let running = checked_div(self.running(), divisor.running()).ok();
        if let (Self::Decimal(left), Self::Decimal(right), Some(quotient)) =
            (self, divisor, running)
            && divides_exactly(*left, *right, quotient)
        {
            return Ok(Self::Decimal(quotient));
        }
        self.quotient(divisor, running)
    }

    /// A quotient that is not known to be a decimal.
    #[inline(never)]
    fn quotient(&self, divisor: &Self, running: Option<Decimal>) -> Result<Self, ArithmeticError> {
        Self::settled(self.exact().over(&divisor.exact()), running, "division")
    }

    /// A sum, difference or product with a fraction in it: the exact result,
    /// beside the decimal operation on the running decimals. Two values that
    /// decimals hold combine as those decimals, so the result depends on what
    /// the two values are and not on how they were computed.
    #[inline(never)]
    fn combined(
        &self,
        other: &Self,
        operation: &'static str,
        decimal: fn(Decimal, Decimal) -> Result<Decimal, ArithmeticError>,
        ratio: fn(&Ratio, &Ratio) -> Ratio,
    ) -> Result<Self, ArithmeticError> {
        let exact = if let Some(left) = self.held()
            && let Some(right) = other.held()
        {
            Ratio::from_decimal(decimal(left, right)?)
        } else {
            ratio(&self.exact(), &other.exact())
        };
        let running = decimal(self.running(), other.running()).ok();
        Self::settled(exact, running, operation)
    }

    /// The number whose exact value is `exact`, the result of `operation`.
    /// `running` is what the operation gives on the running decimals, or
    /// `None` where it gives no decimal. Only `exact` is tested, so neither
    /// the value nor an error can come from the running decimal.
    fn settled(
        exact: Ratio,
        running: Option<Decimal>,
        operation: &'static str,
    ) -> Result<Self, ArithmeticError> {
        if exact.is_beyond_decimal() {
            return Err(ArithmeticError::Overflow(operation));
        }
        let exact = if exact.is_too_long() {
            Ratio::from_decimal(exact.nearest())
        } else {
            exact
        };
        let running = running.unwrap_or_else(|| exact.nearest());
        Ok(if exact.compare_decimal(running).is_eq() {
            Self::Decimal(running)
        } else {
            Self::Fraction(Fraction(Arc::new(Parts { exact, running })))
        })
    }

    pub(crate) fn floor(&self) -> Self {
        self.integral(Decimal::floor, RoundingMode::Floor)
    }

    pub(crate) fn ceil(&self) -> Self {
        self.integral(Decimal::ceil, RoundingMode::Ceil)
    }

    fn integral(&self, decimal: fn(&Decimal) -> Decimal, mode: RoundingMode) -> Self {
        Self::Decimal(match self {
            Self::Decimal(value) => decimal(value),
            Self::Fraction(fraction) => fraction
                .0
                .exact
                .rounded(0, mode)
                .expect("a value within Decimal's range rounds to an integer within it"),
        })
    }

    /// The exact value under a rule's declared rounding: a plain decimal. A
    /// fraction is rounded to the places the rule declares and never to fewer,
    /// so it is an overflow when the rounded value needs more digits than a
    /// `Decimal` has. A plain decimal is rounded from digits it has, and
    /// always fits.
    pub(crate) fn rounded(&self, rounding: Rounding) -> Result<Decimal, ArithmeticError> {
        match self {
            Self::Decimal(value) => Ok(rounding.apply(*value)),
            Self::Fraction(fraction) => fraction
                .0
                .exact
                .rounded_to_places(u32::from(rounding.minor_units), rounding.mode)
                .ok_or(ArithmeticError::Overflow("rounding")),
        }
    }

    /// The number as a table key or a count: exactly an integer, and within
    /// `i64`.
    pub(crate) fn as_index(&self) -> Option<i64> {
        match self {
            Self::Decimal(value) if value.fract().is_zero() => value.to_i64(),
            Self::Decimal(_) => None,
            Self::Fraction(fraction) => match fraction.0.exact.whole() {
                (whole, true) => whole,
                (_, false) => None,
            },
        }
    }

    /// The integer part, toward zero, when it fits in an `i64`.
    pub(crate) fn truncated(&self) -> Option<i64> {
        match self {
            Self::Decimal(value) => value.trunc().to_i64(),
            Self::Fraction(fraction) => fraction.0.exact.whole().0,
        }
    }

    /// The order `min`, `max` and top-N rank numbers by: the exact value, then
    /// the running decimal, so that which of two equal values wins, and so
    /// what is written, does not depend on the order they are met in and is
    /// what it was when only the running decimals were compared.
    #[inline]
    pub(crate) fn rank(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Decimal(left), Self::Decimal(right)) => left.cmp(right),
            _ => self
                .cmp(other)
                .then_with(|| self.running().cmp(&other.running())),
        }
    }

    /// Whether `self` replaces `best` as a `min`/`max` over related entities:
    /// it ranks beyond it, or ranks equal and
    /// [`decimal_tie_prefers`](crate::engine::decimal_tie_prefers) its
    /// running decimal.
    pub(crate) fn replaces(&self, best: &Self, extreme: Extreme) -> bool {
        match self.rank(best) {
            Ordering::Equal => decimal_tie_prefers(&self.running(), &best.running()),
            order => extreme.improves(&order, &Ordering::Equal),
        }
    }
}

// ---------------------------------------------------------------------------
// Sums over related entities
// ---------------------------------------------------------------------------

/// The sum of one number from each of an entity's related entities. Explain
/// and fast meet the members in the order of their ids, dense in the order of
/// its batch, and the law gives them none, so the order must not decide.
///
/// * While a decimal holds every member's value, they add one at a time in the
///   order met, as decimals always did. That order can show in the 28th digit
///   of a sum that needs more, and in whether a sum leaves the range on the
///   way.
/// * Once one member's value is a fraction, the total depends on the members
///   alone. It is their exact sum, with no test on the way, unless the least
///   common multiple of their denominators is longer than `MAX_FRACTION_BITS`.
///   Then it is the exact sum of the members each rounded to a decimal
///   (`Ratio::nearest`), rounded once. Whether it is out of range is judged on
///   the total. The running decimals still add up in the order met; they give
///   digits to write and nothing else.
#[derive(Clone, Debug)]
pub(crate) struct RelatedSum {
    in_turn: InTurn,
    /// Every member so far. That their exact values are needed shows at the
    /// first fraction, which may come last.
    members: Vec<Number>,
}

/// The members of a [`RelatedSum`] so far, added one at a time.
#[derive(Clone, Debug)]
enum InTurn {
    /// A decimal holds each of them: their sum, or the error it ended with.
    Decimals(Result<Number, ArithmeticError>),
    /// One of them is a fraction: the sum of their running decimals, or `None`
    /// once that has left the range.
    Fractions(Option<Decimal>),
}

impl RelatedSum {
    pub(crate) fn new() -> Self {
        Self {
            in_turn: InTurn::Decimals(Ok(Number::ZERO)),
            members: Vec::new(),
        }
    }

    /// Take in one member. A sum that leaves the range is no error yet: a
    /// later member may be a fraction, and then only the total counts.
    pub(crate) fn add(&mut self, member: Number) {
        match &mut self.in_turn {
            InTurn::Decimals(total) if member.held().is_some() => {
                if let Ok(sum) = total {
                    *total = sum.checked_add(&member);
                }
            }
            InTurn::Decimals(total) => {
                let running = match total {
                    Ok(sum) => checked_add(sum.running(), member.running()).ok(),
                    Err(_) => None,
                };
                self.in_turn = InTurn::Fractions(running);
            }
            InTurn::Fractions(running) => {
                *running = running.and_then(|sum| checked_add(sum, member.running()).ok());
            }
        }
        self.members.push(member);
    }

    /// The error of a sum of decimals that has left the range. Decimals alone
    /// stop there, so this error comes before that of any later member: an
    /// evaluator that meets a failing member reports this one if there is one.
    pub(crate) fn overflow(&self) -> Option<ArithmeticError> {
        match &self.in_turn {
            InTurn::Decimals(Err(error)) => Some(*error),
            InTurn::Decimals(Ok(_)) | InTurn::Fractions(_) => None,
        }
    }

    /// The sum of every member taken in.
    pub(crate) fn total(self) -> Result<Number, ArithmeticError> {
        let running = match self.in_turn {
            InTurn::Decimals(total) => return total,
            InTurn::Fractions(running) => running,
        };
        let exact = match Ratio::total_of(self.members.iter().map(Number::exact)) {
            Some(exact) => exact,
            None => {
                let rounded = self
                    .members
                    .iter()
                    .map(|member| Cow::Owned(Ratio::from_decimal(member.nearest())));
                let total =
                    Ratio::total_of(rounded).expect("the denominators of decimals divide 10^28");
                if total.is_beyond_decimal() {
                    return Err(ArithmeticError::Overflow("addition"));
                }
                Ratio::from_decimal(total.nearest())
            }
        };
        Number::settled(exact, running, "addition")
    }
}

// ---------------------------------------------------------------------------
// Columns
// ---------------------------------------------------------------------------

/// One number per row. A column without a fraction is its decimals and
/// allocates nothing more, so a program that never divides pays nothing.
#[derive(Clone, Debug)]
pub struct ExactColumn {
    /// Each row's running decimal.
    running: Vec<Decimal>,
    /// Each row's fraction, or empty while no row has held one.
    fractions: Vec<Option<Fraction>>,
}

impl ExactColumn {
    pub fn len(&self) -> usize {
        self.running.len()
    }

    pub fn is_empty(&self) -> bool {
        self.running.is_empty()
    }

    /// Each row's written decimal (see [`Fraction::written`]).
    pub fn into_decimals(self) -> Vec<Decimal> {
        let mut decimals = self.running;
        for (row, fraction) in self.fractions.iter().enumerate() {
            if let Some(fraction) = fraction {
                decimals[row] = fraction.written();
            }
        }
        decimals
    }

    pub(crate) fn from_decimals(running: Vec<Decimal>) -> Self {
        Self {
            running,
            fractions: Vec::new(),
        }
    }

    /// `rows` copies of `value`, reserved fallibly, as every column is.
    pub(crate) fn filled(rows: usize, value: Decimal) -> Result<Self, EvalError> {
        Ok(Self::from_decimals(filled_rows(rows, value)?))
    }

    pub(crate) fn copied(&self) -> Result<Self, EvalError> {
        Ok(Self {
            running: copied_rows(&self.running)?,
            fractions: copied_rows(&self.fractions)?,
        })
    }

    /// Whether a row holds a fraction, or has held one.
    pub(crate) fn has_fractions(&self) -> bool {
        !self.fractions.is_empty()
    }

    /// The decimals, when no row holds a fraction.
    pub(crate) fn plain(self) -> Result<Vec<Decimal>, Self> {
        if self.has_fractions() {
            Err(self)
        } else {
            Ok(self.running)
        }
    }

    #[inline]
    pub(crate) fn get(&self, row: usize) -> Number {
        match self.fractions.get(row) {
            Some(Some(fraction)) => Number::Fraction(fraction.clone()),
            _ => Number::Decimal(self.running[row]),
        }
    }

    #[inline]
    pub(crate) fn set(&mut self, row: usize, value: Number) -> Result<(), EvalError> {
        match value {
            Number::Decimal(value) => {
                self.running[row] = value;
                if let Some(slot) = self.fractions.get_mut(row) {
                    *slot = None;
                }
            }
            Number::Fraction(fraction) => {
                if self.fractions.is_empty() {
                    self.fractions = filled_rows(self.running.len(), None)?;
                }
                self.running[row] = fraction.0.running;
                self.fractions[row] = Some(fraction);
            }
        }
        Ok(())
    }

    /// Move `source`'s numbers on `rows` into this column.
    pub(crate) fn assign(&mut self, mut source: Self, rows: &RowMask) -> Result<(), EvalError> {
        if self.fractions.is_empty() && !source.fractions.is_empty() {
            self.fractions = filled_rows(self.running.len(), None)?;
        }
        for row in rows.rows() {
            self.running[row] = source.running[row];
            if let Some(slot) = self.fractions.get_mut(row) {
                *slot = source.fractions.get_mut(row).and_then(Option::take);
            }
        }
        Ok(())
    }

    /// The column with its rows rearranged: `decimals` and `fractions` make
    /// the same selection of rows from the two vectors.
    pub(crate) fn rearranged(
        &self,
        decimals: impl FnOnce(&[Decimal]) -> Result<Vec<Decimal>, EvalError>,
        fractions: impl FnOnce(&[Option<Fraction>]) -> Result<Vec<Option<Fraction>>, EvalError>,
    ) -> Result<Self, EvalError> {
        Ok(Self {
            running: decimals(&self.running)?,
            fractions: if self.fractions.is_empty() {
                Vec::new()
            } else {
                fractions(&self.fractions)?
            },
        })
    }
}

#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn an_exponent_moves_the_point() {
        for (text, plain) in [
            ("-7.628695852107681e-13", "-0.0000000000007628695852107681"),
            ("1.5e-10", "0.00000000015"),
            ("1E3", "1000"),
            ("+1.25e+1", "12.5"),
            ("0.00125e5", "125"),
            (
                "79228162514264337593543950335e0",
                "79228162514264337593543950335",
            ),
            ("0.0e99999999999999999999", "0"),
            ("1e-99999999999999999999", "0"),
            // The point's place is past the smallest `i64` here.
            ("0.0001e-99999999999999999999", "0"),
            // Rounds in the 28th decimal place, as the plain digits do.
            ("1.23456789e-24", "0.0000000000000000000000012346"),
            // `Decimal` alone stops at the digit it rounds on, and never sees
            // the exponent after it.
            (
                "7.628695852107681000000000000001e-13",
                "0.0000000000007628695852107681",
            ),
        ] {
            let read = read_decimal(text).unwrap_or_else(|| panic!("`{text}` is a decimal"));
            assert_eq!(read, plain.parse::<Decimal>().unwrap(), "`{text}`");
        }
        for text in [
            "e",
            "1e",
            "e3",
            "1e+",
            "1.e3",
            ".5e3",
            "1_0e3",
            "1e1_0",
            "1e2e3",
            "1e0.5",
            "--1e3",
            "+-1e3",
            " 1e3",
            "1e3 ",
            "1e29",
            "8e28",
            "1e99999999999999999999",
            "\u{ff11}e3",
            "é",
            "1é",
        ] {
            assert_eq!(read_decimal(text), None, "`{text}`");
            assert_eq!(read_decimal_exact(text), None, "`{text}`");
        }
        assert!(read_decimal_exact("1.5e-3").is_some());
        // Only the exact reading refuses digits that a `Decimal` drops.
        for text in ["1.23456789e-24", "1e-29", "1e-99999999999999999999"] {
            assert!(read_decimal(text).is_some() && read_decimal_exact(text).is_none());
        }
    }

    proptest! {
        /// Reading `d.ddde±n` is reading its digits with the point moved.
        #[test]
        fn an_exponent_reads_as_the_digits_written_out(
            sign in "[+-]?", whole in "[0-9]{1,20}", fraction in "[0-9]{0,20}", power in -45i32..45,
        ) {
            let mantissa = if fraction.is_empty() { whole.clone() } else { format!("{whole}.{fraction}") };
            let digits = format!("{}{whole}{fraction}{}", "0".repeat(45), "0".repeat(45));
            let (left, right) = digits.split_at((45 + whole.len() as i32 + power) as usize);
            // `Decimal` counts leading zeros as nothing, so trim only zeros that say nothing.
            let left = left.trim_start_matches('0');
            let right = right.trim_end_matches('0');
            let plain = format!("{sign}{}{left}.{right}", if left.is_empty() { "0" } else { "" });
            let expected = Decimal::from_str(&plain).ok();
            for text in [format!("{sign}{mantissa}e{power}"), format!("{sign}{mantissa}E{power:+}")] {
                prop_assert_eq!(read_decimal(&text), expected, "{} is {}", &text, &plain);
            }
        }

        #[test]
        fn plain_digits_read_as_before(text in "[+-]?[0-9_]{0,32}[.]?[0-9_]{0,32}") {
            prop_assert_eq!(read_decimal(&text), Decimal::from_str(&text).ok());
            prop_assert_eq!(read_decimal_exact(&text), Decimal::from_str_exact(&text).ok());
        }
    }
    use num_bigint::{BigInt, Sign};
    use proptest::prelude::*;

    /// A ratio as big integers: signed numerator, positive denominator.
    type Reference = (BigInt, BigInt);

    fn reference(ratio: &Ratio) -> Reference {
        let terms = ratio.widened().into_owned();
        let sign = match (terms.numerator.is_zero(), terms.negative) {
            (true, _) => Sign::NoSign,
            (false, true) => Sign::Minus,
            (false, false) => Sign::Plus,
        };
        (
            BigInt::from_biguint(sign, terms.numerator),
            BigInt::from(terms.denominator),
        )
    }

    fn compare(left: &Reference, right: &Reference) -> Ordering {
        (&left.0 * &right.1).cmp(&(&right.0 * &left.1))
    }

    fn of_decimal(value: Decimal) -> Reference {
        (
            BigInt::from(value.mantissa()),
            BigInt::from(10).pow(value.scale()),
        )
    }

    /// Lowest terms, held in 128 bits whenever they fit.
    fn check_form(ratio: &Ratio) {
        let terms = ratio.widened().into_owned();
        assert!(!terms.denominator.is_zero());
        assert_eq!(
            Natural::gcd(&terms.numerator, &terms.denominator),
            BigUint::one()
        );
        assert!(!(terms.negative && terms.numerator.is_zero()));
        let bits = terms.numerator.bits().max(terms.denominator.bits());
        assert_eq!(matches!(ratio, Ratio::Small(_)), bits <= 128);
    }

    /// Integers of every size up to `bits`, the edges of the widths included.
    fn magnitude(bits: u32) -> impl Strategy<Value = u128> {
        let limit = if bits == 128 {
            u128::MAX
        } else {
            (1 << bits) - 1
        };
        prop_oneof![
            3 => (any::<u128>(), 0..bits).prop_map(move |(value, shift)| (value & limit) >> shift),
            1 => (0..bits, 0..3_u128)
                .prop_map(move |(shift, off)| ((1_u128 << shift) - 1 + off).min(limit)),
            1 => (0..29_usize).prop_map(move |power| POWERS_OF_TEN[power].min(limit)),
        ]
    }

    fn decimals() -> impl Strategy<Value = Decimal> {
        (magnitude(96), 0..=MAX_SCALE, any::<bool>()).prop_map(|(mantissa, scale, negative)| {
            decimal_of(negative, mantissa, scale).expect("96 bits")
        })
    }

    /// `n / d`, in lowest terms, possibly wider than 128 bits.
    fn ratios() -> impl Strategy<Value = Ratio> {
        let term = || magnitude(128).prop_map(|value| value.max(1));
        let small = (term(), term(), any::<bool>()).prop_map(|(n, d, negative)| {
            let quotient = Ratio::integer(n).over(&Ratio::integer(d));
            if negative {
                quotient.negated()
            } else {
                quotient
            }
        });
        let small = small.boxed();
        prop_oneof![
            4 => small.clone(),
            1 => decimals().prop_map(Ratio::from_decimal),
            2 => (small.clone(), small).prop_map(|(left, right)| left.times(&right)),
        ]
    }

    fn numbers() -> impl Strategy<Value = Number> {
        let whole = |value: u16| Number::Decimal(Decimal::from(value));
        prop_oneof![
            decimals().prop_map(Number::Decimal),
            (decimals(), 1..500_u16).prop_map(move |(value, divisor)| {
                Number::Decimal(value)
                    .checked_div(&whole(divisor))
                    .expect("nonzero")
            }),
            (any::<u16>(), 1..500_u16).prop_map(move |(value, divisor)| {
                whole(value).checked_div(&whole(divisor)).expect("nonzero")
            }),
        ]
    }

    /// Members of a sum, and the same members in another order.
    fn shuffled_members() -> impl Strategy<Value = (Vec<Number>, Vec<Number>)> {
        prop::collection::vec(numbers(), 1..8)
            .prop_flat_map(|members| (Just(members.clone()), Just(members).prop_shuffle()))
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 2_000,
            failure_persistence: None,
            rng_seed: proptest::test_runner::RngSeed::Fixed(318),
            ..ProptestConfig::default()
        })]

        #[test]
        fn wide_products_are_256_bits(left in magnitude(128), right in magnitude(128)) {
            let (high, low) = wide_product(left, right);
            prop_assert_eq!(
                (BigUint::from(high) << 128_u32) + BigUint::from(low),
                BigUint::from(left) * BigUint::from(right)
            );
        }

        #[test]
        fn ratio_operations_match_big_integers(left in ratios(), right in ratios()) {
            let ((a, b), (c, d)) = (reference(&left), reference(&right));
            let cases = [
                (left.plus(&right), (&a * &d + &c * &b, &b * &d)),
                (left.minus(&right), (&a * &d - &c * &b, &b * &d)),
                (left.times(&right), (&a * &c, &b * &d)),
                (
                    left.over(&right),
                    if c.sign() == Sign::Minus {
                        (-(&a * &d), -(&b * &c))
                    } else {
                        (&a * &d, &b * &c)
                    },
                ),
            ];
            for (actual, expected) in cases {
                check_form(&actual);
                prop_assert!(compare(&reference(&actual), &expected).is_eq());
            }
            prop_assert_eq!(left.compare(&right), compare(&(a, b), &(c, d)));
            prop_assert!(left.minus(&left).is_zero());
        }

        #[test]
        fn ratios_against_decimals_match_big_integers(ratio in ratios(), value in decimals()) {
            let expected = compare(&reference(&ratio), &of_decimal(value));
            prop_assert_eq!(ratio.compare_decimal(value), expected);
            let converted = Ratio::from_decimal(value);
            check_form(&converted);
            prop_assert!(converted.compare_decimal(value).is_eq());
            prop_assert_eq!(converted.as_decimal(), Some(value));
            let (n, d) = reference(&ratio.magnitude());
            prop_assert_eq!(ratio.is_beyond_decimal(), n > BigInt::from(MAX_MANTISSA) * d);
        }

        /// A rounded value is the multiple of the scale's unit the mode names.
        #[test]
        fn rounding_matches_its_definition(ratio in ratios(), scale in 0..=MAX_SCALE) {
            let (n, d) = reference(&ratio);
            let scaled = &n * BigInt::from(10).pow(scale);
            for mode in [
                RoundingMode::HalfUp,
                RoundingMode::HalfEven,
                RoundingMode::Floor,
                RoundingMode::Ceil,
            ] {
                let Some(rounded) = ratio.rounded(scale, mode) else {
                    // Only a mantissa wider than a decimal's is refused.
                    prop_assert!(
                        scaled.magnitude() + d.magnitude()
                            > BigUint::from(MAX_MANTISSA) * d.magnitude()
                    );
                    continue;
                };
                prop_assert_eq!(rounded.scale(), scale);
                let units = BigInt::from(rounded.mantissa());
                // Twice the distance from the value, against one unit.
                let above: BigInt = (&units * &d - &scaled) * 2;
                match mode {
                    RoundingMode::Floor => {
                        prop_assert!(above <= BigInt::ZERO && -&above < &d * 2);
                    }
                    RoundingMode::Ceil => {
                        prop_assert!(above >= BigInt::ZERO && above < &d * 2);
                    }
                    RoundingMode::HalfUp | RoundingMode::HalfEven => {
                        prop_assert!(above.magnitude() <= d.magnitude());
                        if above.magnitude() == d.magnitude() {
                            if mode == RoundingMode::HalfEven {
                                prop_assert!(!units.bit(0));
                            } else {
                                prop_assert!(units.magnitude() * d.magnitude() > *scaled.magnitude());
                            }
                        }
                    }
                }
            }
        }

        /// No decimal is nearer a value than the one it goes on as.
        #[test]
        fn no_decimal_is_nearer_than_the_nearest(ratio in ratios()) {
            prop_assume!(!ratio.is_beyond_decimal());
            let distance = |value| ratio.minus(&Ratio::from_decimal(value)).magnitude();
            let nearest = distance(ratio.nearest());
            for scale in 0..=MAX_SCALE {
                for mode in [RoundingMode::Floor, RoundingMode::Ceil] {
                    let other = ratio.rounded(scale, mode).unwrap_or_else(|| {
                        decimal_of(ratio.is_negative(), MAX_MANTISSA, scale).expect("96 bits")
                    });
                    prop_assert!(nearest.compare(&distance(other)).is_le());
                }
            }
        }

        /// The quick exactness test of a decimal quotient, against the product.
        #[test]
        fn exact_quotients_are_recognised(
            left in decimals(),
            right in decimals(),
            factor in magnitude(48),
        ) {
            let factor = Decimal::from_i128_with_scale(factor as i128, 0);
            for dividend in [Some(left), right.checked_mul(factor)].into_iter().flatten() {
                if right.is_zero() {
                    continue;
                }
                let Some(quotient) = dividend.checked_div(right) else {
                    continue;
                };
                let (a, b) = of_decimal(dividend);
                let (q, r) = of_decimal(quotient);
                let (c, d) = of_decimal(right);
                prop_assert_eq!(
                    divides_exactly(dividend, right, quotient),
                    q * c * b == a * r * d,
                    "{} / {} = {}", dividend, right, quotient
                );
            }
        }

        /// What every number promises, whatever it was computed from.
        #[test]
        fn numbers_keep_their_invariants(left in numbers(), right in numbers()) {
            let results = [
                left.checked_add(&right),
                left.checked_sub(&right),
                left.checked_mul(&right),
                left.checked_div(&right),
            ];
            for number in results.into_iter().flatten() {
                if let Number::Fraction(fraction) = &number {
                    let Parts { exact, running } = &*fraction.0;
                    check_form(exact);
                    prop_assert!(!exact.is_too_long());
                    prop_assert!(!exact.is_beyond_decimal());
                    prop_assert!(exact.compare_decimal(*running).is_ne());
                }
                let exact = number.exact().into_owned();
                prop_assert!(number.floor() <= number && number <= number.ceil());
                prop_assert_eq!(
                    number.as_index().is_some(),
                    number.floor() == number && number.truncated().is_some()
                );
                let written = number.written();
                let drift = exact.minus(&Ratio::from_decimal(written)).magnitude();
                let allowed = exact.magnitude().plus(&Ratio::integer(1));
                prop_assert!(
                    drift.times(&Ratio::integer(POWERS_OF_TEN[18])).compare(&allowed).is_le()
                );
                if let Some(value) = exact.as_decimal() {
                    prop_assert_eq!(value, written);
                }
            }
        }

        /// A number computes as the decimal it equals, whatever its running
        /// decimal has become.
        #[test]
        fn a_number_a_decimal_holds_computes_as_that_decimal(
            value in decimals(),
            divisor in 1..500_u16,
            other in decimals(),
        ) {
            let divisor = Number::Decimal(Decimal::from(divisor));
            let (plain, other) = (Number::Decimal(value), Number::Decimal(other));
            let back = plain
                .checked_div(&divisor)
                .and_then(|quotient| quotient.checked_mul(&divisor))
                .expect("within range");
            prop_assert_eq!(&back, &plain);
            for (actual, expected) in [
                (back.checked_add(&other), plain.checked_add(&other)),
                (back.checked_sub(&other), plain.checked_sub(&other)),
                (back.checked_mul(&other), plain.checked_mul(&other)),
                (other.checked_sub(&back), other.checked_sub(&plain)),
            ] {
                prop_assert_eq!(actual, expected);
            }
        }

        /// A sum with a fraction in it is the exact sum of its members, or an
        /// overflow when that is out of range, in every order.
        #[test]
        fn a_related_sum_is_exact_in_every_order((members, shuffled) in shuffled_members()) {
            prop_assume!(members.iter().any(|member| member.held().is_none()));
            let (mut n, mut d) = (BigInt::ZERO, BigInt::from(1));
            for member in &members {
                let (a, b) = reference(&member.exact());
                n = &n * &b + &a * &d;
                d *= b;
            }
            let beyond = *n.magnitude() > BigUint::from(MAX_MANTISSA) * d.magnitude();
            for order in [&members, &shuffled] {
                match related_sum(order) {
                    Ok(total) => {
                        prop_assert!(!beyond);
                        let exact = total.exact().into_owned();
                        check_form(&exact);
                        prop_assert!(compare(&reference(&exact), &(n.clone(), d.clone())).is_eq());
                    }
                    Err(error) => {
                        prop_assert!(beyond);
                        prop_assert_eq!(error, ArithmeticError::Overflow("addition"));
                    }
                }
            }
        }

        /// A sum of decimals is what adding them in turn gives, digit for
        /// digit, or its error.
        #[test]
        fn a_related_sum_of_decimals_adds_them_in_turn(
            members in prop::collection::vec(decimals(), 0..8),
        ) {
            let in_turn = members
                .iter()
                .try_fold(Decimal::ZERO, |sum, member| checked_add(sum, *member));
            let members = members.into_iter().map(Number::Decimal).collect::<Vec<_>>();
            match (related_sum(&members), in_turn) {
                // The text, so that trailing zeros count.
                (Ok(Number::Decimal(total)), Ok(in_turn)) => {
                    prop_assert_eq!(total.to_string(), in_turn.to_string());
                }
                (total, in_turn) => {
                    prop_assert_eq!(total, in_turn.map(Number::Decimal));
                }
            }
        }

        /// Declared rounding gives the value at the declared places, or fails
        /// when no decimal holds that value. It never gives another value.
        #[test]
        fn declared_places_are_kept_or_refused(ratio in ratios(), places in 0..=40_u32) {
            for mode in [
                RoundingMode::HalfUp,
                RoundingMode::HalfEven,
                RoundingMode::Floor,
                RoundingMode::Ceil,
            ] {
                let power = BigUint::from(10_u8).pow(places);
                let units = ratio.widened().rounded(&power, mode).expect("a big integer");
                let (mut digits, mut scale) = (units.clone(), places);
                while scale > 0 && (&digits % 10_u32).is_zero() {
                    digits /= 10_u32;
                    scale -= 1;
                }
                let held = scale <= MAX_SCALE && digits <= BigUint::from(MAX_MANTISSA);
                match ratio.rounded_to_places(places, mode) {
                    Some(value) => {
                        let sign = if ratio.is_negative() { Sign::Minus } else { Sign::Plus };
                        let expected = (BigInt::from_biguint(sign, units), BigInt::from(power));
                        prop_assert!(compare(&of_decimal(value), &expected).is_eq());
                    }
                    None => prop_assert!(!held),
                }
            }
        }
    }

    fn decimal(value: &str) -> Number {
        Number::Decimal(value.parse().expect("decimal"))
    }

    /// `dividend / divisor`.
    fn quotient(dividend: &str, divisor: &str) -> Number {
        decimal(dividend)
            .checked_div(&decimal(divisor))
            .expect("divides")
    }

    /// `1 / base` squared `times` times.
    fn squared(base: &str, times: u32) -> Number {
        (0..times).fold(quotient("1", base), |value, _| {
            value.checked_mul(&value).expect("in range")
        })
    }

    fn negated(value: &Number) -> Number {
        Number::ZERO.checked_sub(value).expect("in range")
    }

    fn related_sum(members: &[Number]) -> Result<Number, ArithmeticError> {
        let mut sum = RelatedSum::new();
        for member in members {
            sum.add(member.clone());
        }
        sum.total()
    }

    /// The sum of three members in each of their six orders.
    fn sums_in_every_order(members: [&Number; 3]) -> Vec<Result<Number, ArithmeticError>> {
        [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ]
        .into_iter()
        .map(|order| related_sum(&order.map(|index| members[index].clone())))
        .collect()
    }

    const MAX: &str = "79228162514264337593543950335";

    #[test]
    fn only_the_total_of_a_related_sum_can_overflow() {
        let third = quotient("1", "3");
        for total in sums_in_every_order([&third, &negated(&third), &decimal(MAX)]) {
            assert_eq!(total, Ok(decimal(MAX)));
        }
        // The decimals alone leave the range, and a fraction brings the total
        // back into it.
        let expected = decimal(MAX).checked_sub(&third).expect("in range");
        for total in sums_in_every_order([&decimal(MAX), &decimal("1"), &quotient("-4", "3")]) {
            assert_eq!(total, Ok(expected.clone()));
        }
        for total in sums_in_every_order([&decimal(MAX), &decimal("1"), &negated(&third)]) {
            assert_eq!(total, Err(ArithmeticError::Overflow("addition")));
        }
    }

    #[test]
    fn a_related_sum_reports_the_overflow_of_the_decimals_before_a_failure() {
        let mut sum = RelatedSum::new();
        sum.add(decimal(MAX));
        assert_eq!(sum.overflow(), None);
        sum.add(decimal("1"));
        assert_eq!(sum.overflow(), Some(ArithmeticError::Overflow("addition")));
        // From the first fraction on, only the total can overflow.
        sum.add(quotient("1", "3"));
        assert_eq!(sum.overflow(), None);
        assert_eq!(sum.total(), Err(ArithmeticError::Overflow("addition")));
    }

    #[test]
    fn a_related_sum_judges_its_size_by_the_members() {
        // 3^2048 has 3,247 bits and 7^1024 has 2,875, so their product is past
        // the limit although each of them is not. The first two cancel, but
        // that does not count: whether the third meets them first or last, the
        // members are rounded, to zero.
        let (long, other) = (squared("3", 11), squared("7", 10));
        for total in sums_in_every_order([&long, &negated(&long), &other]) {
            assert_eq!(total, Ok(Number::ZERO));
        }
        // With a third member whose divisor divides the others', it stays.
        let kept = squared("3", 10);
        for total in sums_in_every_order([&long, &negated(&long), &kept]) {
            let total = total.expect("in range");
            assert!(matches!(total, Number::Fraction(_)));
            assert_eq!(total, kept);
            assert!(total > Number::ZERO);
        }
    }

    /// 3^2584 has 4,096 bits, so `1 / 3^2584` is kept. The numerator of ten
    /// and that has 4,099, and is no reason to round the sum to ten.
    #[test]
    fn a_long_numerator_is_kept_while_its_denominator_is() {
        let third = quotient("1", "3");
        let tiny = (1..2_584).fold(third.clone(), |value, _| {
            value.checked_mul(&third).expect("in range")
        });
        let ten = decimal("10");
        for total in sums_in_every_order([&ten, &tiny, &Number::ZERO]) {
            assert!(total.expect("in range") > ten);
        }
        assert!(ten.checked_add(&tiny).expect("in range") > ten);
        // One power more is too long to keep.
        let tinier = tiny.checked_mul(&third).expect("in range");
        assert_eq!(tinier, Number::ZERO);
    }

    /// A fifteenth above the greatest decimal with one place, the next integer
    /// is 13/30 away.
    #[test]
    fn the_nearest_decimal_can_have_the_greatest_mantissa() {
        let greatest = decimal_of(false, MAX_MANTISSA, 1).expect("96 bits");
        let value =
            Ratio::from_decimal(greatest).plus(&Ratio::integer(1).over(&Ratio::integer(15)));
        assert_eq!(value.nearest(), greatest);
        assert_eq!(value.negated().nearest(), -greatest);
    }

    #[test]
    fn a_long_related_sum_does_not_depend_on_order() {
        // Divisors with little in common: the size limit is passed early on.
        let mut members = (0..5_000_u32)
            .map(|index| quotient("1", &(1_000_003 + 2 * index).to_string()))
            .collect::<Vec<_>>();
        let rounded = members
            .iter()
            .map(|member| of_decimal(member.nearest()).0)
            .sum::<BigInt>();
        let forward = related_sum(&members).expect("in range");
        members.reverse();
        let backward = related_sum(&members).expect("in range");
        members.rotate_left(1_234);
        let rotated = related_sum(&members).expect("in range");
        assert_eq!(forward, backward);
        assert_eq!(forward, rotated);
        // Each member rounds at 28 places here, and so does their sum.
        let total = of_decimal(forward.nearest());
        assert!(compare(&total, &(rounded, BigInt::from(10).pow(28))).is_eq());
    }

    #[test]
    fn a_number_past_the_size_limit_goes_on_as_a_decimal() {
        let (long, other) = (squared("3", 11), squared("7", 10));
        assert!(matches!(long, Number::Fraction(_)));
        assert!(long > Number::ZERO);
        assert_eq!(long.checked_mul(&other), Ok(Number::ZERO));
        assert_eq!(long.checked_add(&other), Ok(Number::ZERO));
        // This is above a half, and its square too long to say by how much it is
        // above a quarter.
        let above = decimal("0.5").checked_add(&long).expect("in range");
        assert!(above > decimal("0.5"));
        assert_eq!(above.checked_mul(&above), Ok(decimal("0.25")));
    }

    #[test]
    fn a_divisor_that_runs_as_zero_divides() {
        // 1 / (3 * 10^28) is not zero, though its running decimal is.
        let tiny = quotient("1", "10000000000000000000000000000")
            .checked_div(&decimal("3"))
            .expect("divides");
        assert!(tiny.running().is_zero());
        assert!(!tiny.is_zero());
        assert_eq!(tiny.checked_div(&tiny), Ok(decimal("1")));
        assert_eq!(
            decimal("1").checked_div(&tiny),
            Ok(decimal("30000000000000000000000000000"))
        );
        assert_eq!(
            decimal("3").checked_div(&tiny),
            Err(ArithmeticError::Overflow("division"))
        );
    }

    #[test]
    fn plain_decimals_stay_plain() {
        let decimal = |value: &str| Number::Decimal(value.parse().expect("decimal"));
        for (dividend, divisor, quotient) in [
            ("10", "4", "2.5"),
            ("1", "8", "0.125"),
            ("6", "3", "2"),
            ("0", "7", "0"),
        ] {
            // The decimal division's own digits, trailing zeros included
            // (`10 / 4` is written `2.50`), so written values do not change.
            let plain = checked_div(
                dividend.parse().expect("decimal"),
                divisor.parse().expect("decimal"),
            )
            .expect("divides");
            assert_eq!(plain, quotient.parse::<Decimal>().expect("decimal"));
            match decimal(dividend).checked_div(&decimal(divisor)) {
                Ok(Number::Decimal(value)) => assert_eq!(value.to_string(), plain.to_string()),
                other => panic!("{dividend} / {divisor}: {other:?}"),
            }
        }
        // A zero product ends the fraction, whatever the other factor.
        let third = decimal("1").checked_div(&decimal("3")).expect("divides");
        assert!(matches!(third, Number::Fraction(_)));
        assert!(matches!(
            third.checked_mul(&Number::ZERO),
            Ok(Number::Decimal(value)) if value.is_zero()
        ));
    }

    #[test]
    fn a_column_allocates_fractions_only_when_it_holds_one() {
        let one = Number::Decimal(Decimal::ONE);
        let third = one
            .checked_div(&Number::Decimal(Decimal::from(3)))
            .expect("divides");
        let mut column = ExactColumn::filled(3, Decimal::ZERO).expect("filled");
        column.set(0, one.clone()).expect("set");
        assert!(column.fractions.is_empty());
        column.set(1, third.clone()).expect("set");
        assert_eq!(column.get(0), one);
        assert_eq!(column.get(1), third);
        // A decimal written over a fraction replaces it.
        column.set(1, one.clone()).expect("set");
        assert_eq!(column.get(1), one);
        // A plain source clears a fraction in the rows it assigns, and only there.
        column.set(1, third.clone()).expect("set");
        column.set(2, third.clone()).expect("set");
        let source = ExactColumn::filled(3, Decimal::TWO).expect("filled");
        let rows = RowMask::from_bits(vec![false, true, false]);
        column.assign(source, &rows).expect("assigned");
        assert_eq!(column.get(1), Number::Decimal(Decimal::TWO));
        assert_eq!(column.get(2), third);
        assert_eq!(
            column.into_decimals(),
            [Decimal::ONE, Decimal::TWO, third.written()]
        );
    }
}
