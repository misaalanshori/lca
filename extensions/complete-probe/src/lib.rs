//! The gh #171 slice 4 completion probe: a `command` world whose `run` writes
//! a workspace marker (`side-effect.txt`) so a test can prove `lca __complete`
//! never invokes the guest's command. The spec declares a candidate list
//! (`touch`, `list`) so argument completion has metadata to print.

#![deny(unsafe_code)]

/// The command leaf the host namespaces as `complete-probe.probe`.
#[must_use]
pub fn command_leaf() -> lca_protocol::CommandSpec {
    lca_protocol::CommandSpec {
        name: "probe".to_string(),
        hint: "touch|list".to_string(),
        completion: lca_protocol::Completion::List(
            ["touch", "list"].into_iter().map(str::to_string).collect(),
        ),
        extras: Default::default(),
    }
}

/// The workspace marker a real command run writes.
pub const SIDE_EFFECT_FILE: &str = "side-effect.txt";

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
