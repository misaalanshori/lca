//! The one money formatter (gh #404 slice 3), shared so tool summaries and
//! transcript cards print the same shape.
//!
//! pi's `formatCost` (`codemode/renderer.ts`): two decimals from a cent up
//! (`$0.12`), two **significant digits** below it (`$0.00038`). The footer keeps
//! its own four-decimal running-total presentation on purpose.

/// Format one micro-cost in USD (pi's `formatCost` rule): two decimals from a
/// cent up, two significant digits below it, `$0.0` for zero/nonsense.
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
