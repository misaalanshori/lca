//! Gh #631: the effective catalog is the one built **from** the data home that
//! arrived, and the first home wins.
//!
//! A separate binary from `model_catalog_before_home.rs` because
//! `set_user_data_dir` is process-wide: this row needs a process where the home
//! has not been set yet.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_registry::models;

/// Write `<data>/catalogs/models.json` holding one row for `acme-corp` at
/// `rate` and return the data home.
fn home_with_a_drop_in(name: &str, rate: f64) -> std::path::PathBuf {
    let root = lca_testkit::scratch_path(name);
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

// Verifies: gh #631 - the catalog is (re)built when the data dir arrives: before
// the home there is none, the home's arrival produces the one its file declares,
// and a second home is refused rather than swapping prices under the user.
#[test]
fn the_catalog_is_rebuilt_when_the_data_dir_arrives() {
    assert!(
        models::user_catalog().is_none(),
        "no home yet means no user catalog, and that is not a cached miss"
    );

    let first = home_with_a_drop_in("lca-models-after-home", 2.0);
    assert!(models::set_user_data_dir(&first), "the home arrives");
    let user = models::user_catalog().expect("the drop-in is the one this home holds");
    assert!(
        user["acme-corp"].models.contains_key("acme-1"),
        "the catalog was built from the home, not from a stale cell"
    );
    let found = models::lookup("acme-corp", "acme-1").expect("the drop-in answers");
    assert_eq!(found.cost.and_then(|cost| cost.input), Some(2.0));

    // A second home is refused, and prices do not move: a session's home does
    // not change mid-run.
    let second = home_with_a_drop_in("lca-models-second-home", 9.0);
    assert!(
        !models::set_user_data_dir(&second),
        "the first home wins and the later call says so"
    );
    let again = models::lookup("acme-corp", "acme-1").expect("still answers");
    assert_eq!(
        again.cost.and_then(|cost| cost.input),
        Some(2.0),
        "the refused home changed nothing"
    );
}
