//! The one money formatter (gh #404 slice 3).
//!
//! # The rule
//!
//! pi's `formatCost` (`codemode/renderer.ts`): two decimals from a cent up
//! (`$0.12`), two **significant digits** below it (`$0.00038`). The row's job is
//! "which of nine nested calls was expensive", and a fixed four-decimal format
//! turns every sub-cent call into `$0.0000` — a row that cannot tell cheap from
//! free. The rule is kept exact so a card reads the way pi's does:
//!
//! | cost | text |
//! |---|---|
//! | `0.0` | `$0.0` (pi's `toPrecision(2)` of zero) |
//! | `0.00038` | `$0.00038` |
//! | `0.00999` | `$0.010` (rounds to two significant digits) |
//! | `0.01` | `$0.01` |
//! | `1.5` | `$1.50` |
//!
//! # One divergence, stated
//!
//! pi's `toPrecision(2)` switches to exponent form below `1e-6` (`$4.0e-7`);
//! this never does, because a card is prose, not a log line — `$0.00000040`
//! reads in a terminal where `e-7` does not. No billed call costs that little.
//!
//! # The footer is a different presentation on purpose
//!
//! The session total in the footer is `$0.0000` (four decimals, zero included):
//! it is a running sum, where "measured and free" and "nothing measured yet" must
//! look different. pi separates the two the same way (`toFixed(3)` in its footer,
//! `formatCost` in its codemode card), so this function is the one *micro-cost*
//! formatter and the footer keeps its own printf. A second micro-cost formatter
//! anywhere else would be the bug.

/// One cost in USD, the way a card's micro-cost line prints it (pi's `formatCost`).
///
/// A negative or non-finite value (a provider that reported nonsense) renders as
/// `$0.0` rather than as `$-inf` or `$NaN` in the card: a wrong number shown
/// confidently is worse than the zero the reader reads as "not measured".
#[must_use]
pub fn format_cost(cost: f64) -> String {
    let cost = if cost.is_finite() && cost > 0.0 {
        cost
    } else {
        0.0
    };
    if cost >= 0.01 {
        return format!("${cost:.2}");
    }
    if cost == 0.0 {
        return "$0.0".to_string();
    }
    // Two significant digits below a cent: the decimals follow the magnitude,
    // and the rounding can carry into the next one (`0.00999` -> `0.010`), so
    // the places are chosen from the *rounded* value.
    let decimals = two_significant_places(cost);
    let scale = 10f64.powi(decimals as i32);
    let rounded = (cost * scale).round() / scale;
    let decimals = two_significant_places(rounded);
    format!("${rounded:.decimals$}")
}

/// How many decimal places hold two significant digits of a positive, sub-cent
/// value (`0.00038` -> 5, `0.00999` -> 4, `0.01` -> 3).
fn two_significant_places(value: f64) -> usize {
    let exponent = value.log10().floor() as i32;
    (1 - exponent).max(0) as usize
}

#[cfg(test)]
#[path = "format_tests.rs"]
mod format_tests;
