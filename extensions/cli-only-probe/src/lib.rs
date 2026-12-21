//! The gh #171 slice 3 cli-only probe: a component that exports only
//! `wasi:cli/run` and the optional `lca:ext/cli-spec` interface, with no
//! `command` world at all. Its manifest declares `worlds = ["cli"]`, so the
//! verb name, usage and description all come from the `cli-spec` export.
//!
//! Modes (chosen by `argv[1]`, default `echo`): `echo`, `quiet`.

#![deny(unsafe_code)]

/// The verb declaration the `cli-spec` export carries (`cli-only-probe.probe`).
#[must_use]
pub fn cli_spec() -> lca_protocol::CliSpec {
    lca_protocol::CliSpec {
        name: "probe".to_string(),
        hint: "echo|quiet".to_string(),
        description: Some("CLI-only probe: no command world, only cli-spec.".to_string()),
    }
}

/// One line per argv entry, including `argv[0]` (the verb).
#[must_use]
pub fn argv_report(args: &[String]) -> String {
    let mut out = format!("argc={}\n", args.len());
    for (index, arg) in args.iter().enumerate() {
        out.push_str(&format!("[{index}]={arg}\n"));
    }
    out
}

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm;
