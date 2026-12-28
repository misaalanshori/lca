//! Gh #752: the `/settings` row "Cache warming" was offered and read by nothing.
//!
//! The row is gone; the key still loads so an existing file keeps working, and
//! `idle` prints one line at start-up. Every remaining row has a production
//! reader (pinned in `crates/lca-cli/src/tui/settings_inventory_tests.rs`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use lca_config::{Config, LoadInput};

fn load(name: &str, body: &str) -> Config {
    let dir = lca_testkit::scratch_path(name);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("user.toml");
    std::fs::write(&path, body).expect("write");
    Config::load(&LoadInput {
        user_file: Some(path),
        ..Default::default()
    })
    .expect("config loads")
}

// Verifies: gh #752 - `idle` still loads and names itself as having no effect.
#[test]
fn a_config_with_cache_warming_still_loads_and_says_it_does_nothing() {
    let config = load("752-warming-idle", "cache.warming = \"idle\"\n");
    assert_eq!(config.cache_warming(), "idle");
    assert_eq!(
        lca_cli::setting_without_effect(&config),
        Some("cache.warming has no effect yet")
    );
}

// Verifies: gh #752 - the default and an explicit `off` say nothing.
#[test]
fn cache_warming_off_says_nothing() {
    let off = load("752-warming-off", "cache.warming = \"off\"\n");
    assert_eq!(off.cache_warming(), "off");
    assert_eq!(lca_cli::setting_without_effect(&off), None);
    let empty = load("752-warming-empty", "");
    assert_eq!(empty.cache_warming(), "off");
    assert_eq!(lca_cli::setting_without_effect(&empty), None);
}
