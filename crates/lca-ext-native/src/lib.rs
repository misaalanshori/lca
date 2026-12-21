//! Native-linked extensions: registered exactly like WASM ones, through
//! `Arc<dyn ExtensionDispatch>` (ADR-0019, FR-EXT-6). No marshaling and
//! no sandbox, which is why the extension list labels these handles
//! `in-process (unsandboxed)` (FR-EXT-7, ADR-0013: first-party code
//! only).

#![forbid(unsafe_code)]

use std::sync::Arc;

use lca_ext_abi::ExtensionDispatch;

/// The handle type both delivery modes produce.
pub type NativeHandle = Arc<dyn ExtensionDispatch>;

/// Source of session statistics text for commands that display it.
pub type StatsSource = Arc<dyn Fn() -> String + Send + Sync>;

/// Collects the extensions compiled into this binary.
#[derive(Default)]
pub struct NativeRegistry {
    handles: Vec<NativeHandle>,
}

impl NativeRegistry {
    /// An empty registry.
    pub fn new() -> NativeRegistry {
        NativeRegistry::default()
    }

    /// Register one in-binary extension (collision checks belong to
    /// core's dispatch table, which owns ordering).
    pub fn register(&mut self, handle: NativeHandle) {
        self.handles.push(handle);
    }

    /// The registered handles, in registration order.
    pub fn handles(&self) -> &[NativeHandle] {
        &self.handles
    }

    /// Consume the registry into its handles.
    pub fn into_handles(self) -> Vec<NativeHandle> {
        self.handles
    }
}

/// The first-party handles this binary ships **compiled in**: `hooks-example`
/// (the `/stats` slot and reference hooks policy) and `native-cli-example`
/// (a compiled-in `cli` verb, gh #171 slice 5).
///
/// Narrowed deliberately (gh #339 finding 8). The doc used to read "the first-party
/// extensions this binary ships compiled in (`extensions/`, each behind its own crate)",
/// which described the *whole* `extensions/` tree as in-process - it is not. Everything
/// else there is a WASM component installed from the catalog (ADR-0019, ADR-0013), and
/// that distinction is the one a reader of this function needs: what comes back from here
/// runs unsandboxed, so the list staying short is a property, not an oversight.
///
/// `stats` feeds the `/stats` command's text; the Phase 2 move that proved the path was
/// relocating that built-in behavior out of the TUI and into `hooks-example`.
/// `native-cli-example` proves a compiled-in handle can own a dotted CLI verb through
/// the same registry path a WASM `cli` guest uses.
pub fn default_native_extensions(stats: StatsSource) -> Vec<NativeHandle> {
    vec![
        Arc::new(hooks_example::HooksExample::new(stats)),
        Arc::new(native_cli_example::NativeCliExample::new()),
    ]
}
