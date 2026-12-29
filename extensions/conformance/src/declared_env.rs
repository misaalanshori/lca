//! The env grant names this package declares (split from `lib.rs` for gh #769).

/// The variable names this package declares under `capabilities.env`
/// (gh #170), read from the manifest the host also reads.
///
/// A native twin has no `WasiCtx` to forward into, so it must apply the same
/// declared list itself - otherwise "compiled-in" would be a way to read a
/// variable the sandbox refuses, and the two modes would differ for a reason
/// nobody chose.
///
/// Parsed by scanning the one `[capabilities.env]` block's `keys = [...]` line
/// rather than by pulling a TOML parser into this crate: the block is three
/// lines of our own file, and the alternative is a dependency for a test
/// fixture. A missing block reads as "declares nothing", which is the honest
/// answer for a manifest without the grant.
pub fn declared_env_names() -> Vec<String> {
    let manifest = include_str!("../extension.toml");
    let Some(block) = manifest.split("[capabilities.env]").nth(1) else {
        return Vec::new();
    };
    let Some(keys_line) = block
        .lines()
        .find(|line| line.trim_start().starts_with("keys"))
    else {
        return Vec::new();
    };
    let Some(list) = keys_line
        .split_once('[')
        .and_then(|(_, rest)| rest.split_once(']'))
    else {
        return Vec::new();
    };
    list.0
        .split(',')
        .map(|key| key.trim().trim_matches('"').trim_matches('\'').to_string())
        .filter(|key| !key.is_empty())
        .collect()
}
