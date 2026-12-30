//! Per-instance identifiers and scratch roots that work on every target
//! (gh #685).
//!
//! `std::process::id()` and `std::env::temp_dir()` compile on
//! `wasm32-wasip2` and then trap at run time. Every caller that only needs a
//! number to put in a name or a hash uses [`instance_id`], and every caller
//! that needs a scratch directory uses [`temp_root`].

/// This instance's number: the process id natively. On wasm there is no
/// process id, so it is one random value drawn on first use and then fixed.
///
/// The value goes only into names and hashes. Do not use it to signal or look
/// up a process.
#[must_use]
pub fn instance_id() -> u32 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::process::id()
    }
    #[cfg(target_arch = "wasm32")]
    {
        static ID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
        *ID.get_or_init(draw)
    }
}

/// One random value for a wasm instance: std seeds `RandomState` from the
/// host's random source on every target we build.
#[cfg(target_arch = "wasm32")]
fn draw() -> u32 {
    use std::hash::BuildHasher as _;
    std::collections::hash_map::RandomState::new().hash_one(0u8) as u32
}

/// Where scratch files go: `std::env::temp_dir()` natively. On wasm:
/// `$TMPDIR`, else `$HOME/.lca/tmp`, else `/tmp`. An empty variable counts as
/// unset. **It may not exist yet**; create it first.
#[must_use]
pub fn temp_root() -> std::path::PathBuf {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::temp_dir()
    }
    #[cfg(target_arch = "wasm32")]
    {
        root_from(std::env::var_os("TMPDIR"), std::env::var_os("HOME"))
    }
}

/// Resolve the wasm scratch root from the two environment variables, with an
/// empty value treated as unset.
#[cfg(any(target_arch = "wasm32", test))]
fn root_from(
    tmpdir: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> std::path::PathBuf {
    let set = |value: Option<std::ffi::OsString>| {
        value
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    };
    set(tmpdir)
        .or_else(|| set(home).map(|home| home.join(".lca").join("tmp")))
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn the_native_instance_id_is_the_process_id() {
        assert_eq!(instance_id(), std::process::id());
    }

    #[test]
    fn an_instance_id_never_changes_within_one_instance() {
        let first = instance_id();
        for _ in 0..100 {
            assert_eq!(instance_id(), first, "the instance number is fixed");
        }
    }

    #[test]
    fn a_temp_root_prefers_tmpdir_then_home_then_tmp() {
        use std::ffi::OsString;
        use std::path::PathBuf;
        let cases: Vec<(Option<&str>, Option<&str>, &str)> = vec![
            (Some("/scratch/tmp"), Some("/home/u"), "/scratch/tmp"),
            (Some(""), Some("/home/u"), "/home/u/.lca/tmp"),
            (None, Some("/home/u"), "/home/u/.lca/tmp"),
            (Some(""), Some(""), "/tmp"),
            (None, None, "/tmp"),
        ];
        for (tmpdir, home, want) in cases {
            let got = root_from(tmpdir.map(OsString::from), home.map(OsString::from));
            assert_eq!(got, PathBuf::from(want), "tmpdir={tmpdir:?} home={home:?}");
        }
    }
}
