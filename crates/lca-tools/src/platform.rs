//! Whether this build has an operating system behind it (gh #687).
//!
//! One switch for every surface the web target cannot provide: child
//! processes, ptys, loopback listeners and URL launchers. Code after a
//! `!has_os()` check stays compiled on wasm, checked and free of dead-code
//! warnings; `cfg` is used only where a type does not exist.

use std::cell::Cell;

thread_local! {
    static PRETEND_NONE: Cell<bool> = const { Cell::new(false) };
}

/// Whether this build can start programs and threads and open ports.
pub(crate) fn has_os() -> bool {
    #[cfg(test)]
    if PRETEND_NONE.with(Cell::get) {
        return false;
    }
    cfg!(any(unix, windows))
}

/// The one wording for a refused spawn on a build with no operating system.
pub(crate) fn unsupported_text(program: &str) -> String {
    format!("this build cannot start programs; `{program}` did not run")
}

/// A test guard that makes [`has_os`] answer `false` on this thread, so the
/// native rows can take the web path. Native-only: the wasm build never
/// needs to pretend.
#[cfg(test)]
pub(crate) struct NoOsGuard;

#[cfg(test)]
impl Drop for NoOsGuard {
    fn drop(&mut self) {
        PRETEND_NONE.with(|cell| cell.set(false));
    }
}

/// Make [`has_os`] answer `false` on this thread until the guard drops.
#[cfg(test)]
pub(crate) fn without_os() -> NoOsGuard {
    PRETEND_NONE.with(|cell| cell.set(true));
    NoOsGuard
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn without_os_switches_only_this_thread() {
        assert!(has_os(), "the native test binary has an operating system");
        {
            let _guard = without_os();
            assert!(!has_os(), "the guard switches the answer off");
        }
        assert!(has_os(), "and dropping it switches the answer back");
    }

    #[test]
    fn unsupported_text_names_the_program_and_says_nothing_ran() {
        let text = unsupported_text("git");
        assert!(text.contains("cannot start programs"));
        assert!(text.contains("`git`"));
        assert!(text.contains("did not run"));
    }
}
