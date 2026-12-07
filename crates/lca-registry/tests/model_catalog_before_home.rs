//! Gh #631: the model catalog's data home is a **prerequisite**, not a field set
//! later.
//!
//! One row per file on purpose: `set_user_data_dir` is a process-wide
//! `OnceLock`, so a binary that had already established a home could not observe
//! the "before the home is known" half of this row.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_registry::models;

/// Write `<data>/catalogs/models.json` holding one row for `acme-corp` and
/// return the data home.
fn home_with_a_drop_in(rate: f64) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path("lca-models-before-home");
    let _ = std::fs::remove_dir_all(&root);
    let data = root.join("data");
    std::fs::create_dir_all(data.join("catalogs")).expect("mkdir");
    std::fs::write(
        data.join("catalogs/models.json"),
        format!(
            r#"{{"acme-corp": {{"models": {{"acme-1": {{"cost": {{"input": {rate}, "output": 6.0}}}}}}}}}}"#
        ),
    )
    .expect("write the drop-in");
    data
}

// Verifies: gh #631 - a lookup that runs before the data home is known does not
// latch a miss. The early answer is the embedded catalog's (here: none), the
// home then arrives, and the *same* lookup reads the drop-in instead of the
// cached `None` the old `OnceLock`-over-a-late-field shape returned forever.
#[test]
fn a_catalog_lookup_before_the_data_dir_is_known_does_not_latch_a_miss() {
    // A fresh process: no home, and a lookup must not invent one.
    assert!(
        !models::user_home_is_known(),
        "a fresh process has no data home"
    );
    let before_lookup = models::lookup("acme-corp", "acme-1");
    let before_known = models::user_home_is_known();
    assert!(
        before_lookup.is_none(),
        "the embedded catalog cannot price a provider it does not list"
    );
    assert!(
        !models::user_home_is_known(),
        "a lookup is not an initialisation: it must not latch a home"
    );

    let data = home_with_a_drop_in(1.5);
    assert!(
        models::set_user_data_dir(&data),
        "the first home is accepted"
    );
    assert!(models::user_home_is_known(), "the home is known now");

    let found =
        models::lookup("acme-corp", "acme-1").expect("the drop-in answers after the home arrives");
    let rate = found.cost.as_ref().and_then(|cost| cost.input);
    assert_eq!(
        rate,
        Some(1.5),
        "the row is the drop-in's, not a latched miss"
    );
    // The pane receipt (gh #631): the same lookup, before and after.
    eprintln!(
        "before the home: user_home_is_known={:?} lookup={:?}",
        before_known,
        before_lookup.is_some()
    );
    eprintln!(
        "after the home:  user_home_is_known={:?} lookup.input={:?}",
        models::user_home_is_known(),
        rate
    );
}
