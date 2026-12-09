use bigdecimal::{BigDecimal, num_bigint::Sign};

pub(super) const CALCULATOR_COEFFICIENT_CHARACTERS: u16 = 1024;

// The budget counts the minus sign. The returned digit count is unsigned.
pub(super) fn bounded_coefficient_digits(value: &BigDecimal, max_chars: u16) -> Option<u64> {
    let (coefficient, scale) = value.as_bigint_and_scale();
    if !(-256..=256).contains(&scale) {
        return None;
    }
    let digit_limit =
        u64::from(max_chars).checked_sub(u64::from(coefficient.sign() == Sign::Minus))?;
    // log2(10) < 10/3, so fitting coefficients need at most ceil(10 * digit_limit / 3) bits.
    if coefficient.bits() > (10 * digit_limit).div_ceil(3) {
        return None;
    }
    let digits = value.digits();
    (digits <= digit_limit).then_some(digits)
}
