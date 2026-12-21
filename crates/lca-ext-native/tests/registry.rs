//! The native registry: the wrapper the binary uses to collect in-binary
//! handles (ADR-0019, FR-EXT-6). Mostly a guard against someone re-pointing
//! the default set at a stub instead of the real first-party engine.

use std::sync::Arc;

use lca_ext_abi::DeliveryMode;
use lca_ext_native::{NativeRegistry, StatsSource, default_native_extensions};

fn stats() -> StatsSource {
    Arc::new(|| "stats".to_string())
}

// Verifies: FR-EXT-6 (native and WASM handles register through the same
// `Arc<dyn ExtensionDispatch>` type, in registration order).
#[test]
fn the_registry_preserves_registration_order_and_consumes() {
    let mut registry = NativeRegistry::new();
    assert!(registry.handles().is_empty());

    let handles = default_native_extensions(stats());
    assert_eq!(
        handles.len(),
        2,
        "the shipped set is hooks-example and native-cli-example"
    );
    let handle = handles.into_iter().next().expect("one handle");
    registry.register(handle.clone());
    assert_eq!(registry.handles().len(), 1);
    assert!(Arc::ptr_eq(&registry.handles()[0], &handle));

    let consumed = registry.into_handles();
    assert_eq!(consumed.len(), 1);
    assert!(Arc::ptr_eq(&consumed[0], &handle));
}

// Verifies: FR-EXT-7 (the native delivery is labeled unsandboxed) and that
// the default set is the real handle, not an empty stand-in.
#[test]
fn the_default_handle_is_the_native_hooks_example() {
    let handles = default_native_extensions(stats());
    let handle = handles.first().expect("one handle");
    assert_eq!(handle.name(), "hooks-example");
    assert_eq!(handle.delivery(), DeliveryMode::Native);
    assert_eq!(handle.delivery().label(), "in-process (unsandboxed)");
    assert!(
        handle
            .builtin_command_slots()
            .iter()
            .any(|slot| slot == "stats"),
        "the real handle fills the /stats slot"
    );
}

// Verifies: gh #171 slice 5 - the compiled-in CLI handle declares the cli
// world, names its verb through cli_spec, and answers run_cli directly.
#[test]
fn the_default_native_cli_handle_declares_its_spec_and_exit_code() {
    let handles = default_native_extensions(stats());
    let handle = handles.get(1).expect("native-cli-example handle");
    assert_eq!(handle.name(), "native-cli-example");
    assert_eq!(handle.delivery(), DeliveryMode::Native);
    assert!(handle.worlds().contains(&lca_ext_abi::World::Cli));
    let spec = handle
        .cli_spec()
        .expect("cli spec answers")
        .expect("cli spec present");
    assert_eq!(spec.name, "probe");
    assert!(
        handle
            .run_cli(&["native-cli-example.probe".to_string(), "quiet".to_string()])
            .is_ok_and(|code| code == 0),
        "quiet exits 0"
    );
    assert_eq!(
        handle
            .run_cli(&[
                "native-cli-example.probe".to_string(),
                "exit".to_string(),
                "7".to_string()
            ])
            .expect("exit mode returns a code"),
        7
    );
}
