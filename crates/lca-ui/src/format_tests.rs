//! Rows for the one money formatter (gh #404 slice 3).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::format_cost;

// Verifies: gh #404 slice 3 - the micro-cost rule is pi's `formatCost`: two
// decimals from a cent up, two significant digits below it, and zero as the
// `$0.0` `toPrecision(2)` prints. Every case is a value a card can actually
// show: a free model, a sub-cent call, a call that rounds up into a cent, a
// call in dollars.
#[test]
fn cost_prints_two_decimals_from_a_cent_and_two_significant_digits_below_it() {
    assert_eq!(format_cost(0.0), "$0.0");
    assert_eq!(format_cost(0.00038), "$0.00038");
    assert_eq!(format_cost(0.0000042), "$0.0000042");
    assert_eq!(format_cost(0.00999), "$0.010");
    assert_eq!(format_cost(0.01), "$0.01");
    assert_eq!(format_cost(0.12), "$0.12");
    assert_eq!(format_cost(1.5), "$1.50");
    assert_eq!(format_cost(12.345), "$12.35");
}

// Verifies: gh #404 slice 3 - a value that is not a real cost (negative, NaN,
// infinity) prints as `$0.0` rather than as `$NaN` or `$-inf` in a card: a
// confident wrong number is worse than the zero a reader reads as "not
// measured".
#[test]
fn a_nonsense_cost_prints_as_zero_not_as_nan() {
    assert_eq!(format_cost(-0.5), "$0.0");
    assert_eq!(format_cost(f64::NAN), "$0.0");
    assert_eq!(format_cost(f64::INFINITY), "$0.0");
}
