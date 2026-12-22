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
//!   `ceil`, declared rounding, zero tests, table keys and counts;
//! * [`Fraction::written`] gives the decimal that stands for the value outside
//!   the evaluators: the exact value when a `Decimal` can hold it, the running
//!   decimal otherwise.
//!
//! Only division makes a fraction. Two plain decimals add, subtract and
//! multiply as decimals, rounding in the 28th digit when they must, so a
//! program that never divides computes exactly what it did.
//!
//! Explain, fast and decimal dense share this module, so its limits are the
//! same in all three. `docs/execution-semantics.md` ("Exact fractions") states
//! them.
#![deny(clippy::arithmetic_side_effects)]

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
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

/// The longest numerator or denominator a fraction may carry, in bits. An
/// operation whose exact result is longer gives that result's written decimal
/// instead, as a plain decimal, which is what every inexact quotient gave
/// before #318.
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
        let (negative, numerator) = if self.negative == other.negative {
            (self.negative, left.plus(&right)?)
        } else if left < right {
            (other.negative, right.minus(&left))
        } else {
            (self.negative, left.minus(&right))
        };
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

    fn bits(&self) -> u64 {
        match self {
            Self::Small(terms) => terms.numerator.bits().max(terms.denominator.bits()),
            Self::Large(terms) => terms.numerator.bits().max(terms.denominator.bits()),
        }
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

    /// The value rounded under `mode` to `scale` decimal places, or to as many
    /// as a `Decimal` can hold. The value must not be beyond `Decimal::MAX`,
    /// an integer, so rounding it to an integer never is either.
    fn rounded_to_fit(&self, scale: u32, mode: RoundingMode) -> Decimal {
        (0..=scale.min(MAX_SCALE))
            .rev()
            .find_map(|scale| self.rounded(scale, mode))
            .expect("a value within Decimal's range rounds to an integer within it")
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
/// operations on rounded quotients would not reach. Only the engine makes one;
/// outside it a value is its [`written`](Fraction::written) decimal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fraction(Arc<Parts>);

#[derive(Debug, PartialEq, Eq)]
struct Parts {
    /// Never beyond `Decimal::MAX`, never longer than `MAX_FRACTION_BITS`, and
    /// never equal to `running`.
    exact: Ratio,
    running: Decimal,
}

impl Fraction {
    /// The decimal written for this value: the value itself when a `Decimal`
    /// holds it, so a product that comes back to 200 writes 200. Otherwise the
    /// running decimal, whose digits are the ones the engine printed before it
    /// kept fractions; or, should cancellation have left that decimal more
    /// than one part in 10^18 (or 10^-18, for a value below one) away, the
    /// value rounded half to even to the digits a `Decimal` holds.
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
            exact.rounded_to_fit(MAX_SCALE, RoundingMode::HalfEven)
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

    /// The decimal written for this number.
    pub(crate) fn written(&self) -> Decimal {
        match self {
            Self::Decimal(value) => *value,
            Self::Fraction(fraction) => fraction.written(),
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
        if let (Self::Decimal(left), Self::Decimal(right)) = (self, divisor) {
            let quotient = checked_div(*left, *right)?;
            if divides_exactly(*left, *right, quotient) {
                return Ok(Self::Decimal(quotient));
            }
        }
        self.combined(divisor, "division", checked_div, Ratio::over)
    }

    /// An operation on at least one fraction, or an inexact quotient: the
    /// exact result, beside the decimal operation on the running decimals.
    #[inline(never)]
    fn combined(
        &self,
        other: &Self,
        operation: &'static str,
        decimal: fn(Decimal, Decimal) -> Result<Decimal, ArithmeticError>,
        ratio: fn(&Ratio, &Ratio) -> Ratio,
    ) -> Result<Self, ArithmeticError> {
        let exact = ratio(&self.exact(), &other.exact());
        if exact.is_beyond_decimal() {
            return Err(ArithmeticError::Overflow(operation));
        }
        // The decimal operation can fail where the exact one does not: a
        // divisor too small for a `Decimal` runs as zero.
        let running = decimal(self.running(), other.running())
            .unwrap_or_else(|_| exact.rounded_to_fit(MAX_SCALE, RoundingMode::HalfEven));
        if exact.compare_decimal(running).is_eq() {
            return Ok(Self::Decimal(running));
        }
        let too_long = exact.bits() > MAX_FRACTION_BITS;
        let fraction = Fraction(Arc::new(Parts { exact, running }));
        Ok(if too_long {
            Self::Decimal(fraction.written())
        } else {
            Self::Fraction(fraction)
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
            Self::Fraction(fraction) => fraction.0.exact.rounded_to_fit(0, mode),
        })
    }

    /// The exact value under a rule's declared rounding: a plain decimal.
    pub(crate) fn rounded(&self, rounding: Rounding) -> Decimal {
        match self {
            Self::Decimal(value) => rounding.apply(*value),
            Self::Fraction(fraction) => fraction
                .0
                .exact
                .rounded_to_fit(u32::from(rounding.minor_units), rounding.mode),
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

    /// The decimals, when no row holds a fraction.
    pub(crate) fn plain(self) -> Result<Vec<Decimal>, Self> {
        if self.fractions.is_empty() {
            Ok(self.running)
        } else {
            Err(self)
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
        assert_eq!(matches!(ratio, Ratio::Small(_)), ratio.bits() <= 128);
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
                    prop_assert!(exact.bits() <= MAX_FRACTION_BITS);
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
