//! Settings that load and do nothing yet.

/// The line to show when the user turned such a setting on, or `None`.
pub fn setting_without_effect(config: &lca_config::Config) -> Option<&'static str> {
    // Gh #752: refreshing an idle prompt cache does not exist. `off` is the truth.
    (config.cache_warming() != "off").then_some("cache.warming has no effect yet")
}
