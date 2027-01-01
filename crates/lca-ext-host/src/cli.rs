//! The `cli` world's host half (gh #171): instantiate one `wasi:cli/run`
//! command with the real process argv tail and inherited stdio, and hand back
//! its exit status.
//!
//! **Why inherited stdio, not a pipe.** A CLI verb is a real command: output
//! should stream as it is produced, stdin may be a terminal or a pipe, and
//! programs that inspect their own tty should see the host's. `inherit_stdio`
//! gives the guest the process's own handles, which is also why the CLI
//! invocation builds a fresh store per call instead of using `InstanceCache`
//! (the cached store's `WasiCtx` would hold the previous call's argv).
//!
//! **Exit status** (the brief's contract): a clean `wasi:cli/run` result maps
//! `ok` to 0 and `err` to 1, WASI's command convention; a guest that calls
//! `wasi:cli/exit` ends through wasmtime-wasi's `I32Exit` error carrying the
//! chosen code, which is read before the normal trap classifier so it is an
//! exit code and not a reported trap. Any other wasmtime failure goes through
//! [`Inner::classify`] like every other world (a trap disables the extension
//! and names it; the CLI prints that message and exits non-zero, never panics).

use super::*;

/// Run one `cli` world command. `argv[0]` is the registered verb, the rest are
/// the words the user typed after it (boundaries intact).
pub(crate) fn cli_run_work(inner: &Inner, argv: &[String]) -> Result<i32, CallError> {
    let pre = inner
        .cli
        .as_ref()
        .ok_or_else(|| CallError::InvalidArguments("no cli world".into()))?;
    let mut store = inner.build_store_for(CallKind::OutOfTurn, Some(argv))?;
    // Instantiation is a platform-engine cost (the codex probe's first call
    // measured 2,262 fuel on Linux and 47,319 on macOS), and a CLI store is
    // built fresh per invocation instead of served warm from `InstanceCache`.
    // The guest still runs with the full call budget, but the recorded reading
    // is the component's own work after instantiation, so the canonical pin is
    // comparable across platforms.
    let before_instantiate = store.get_fuel().unwrap_or(inner.limits.fuel_per_call);
    let instance = pre
        .instantiate(&mut store)
        .map_err(|err| inner.classify(err, store.data().limits.refused()))?;
    let instantiate_used =
        before_instantiate.saturating_sub(store.get_fuel().unwrap_or(inner.limits.fuel_per_call));
    let outcome = {
        let _inside_guest = inner.in_flight_guard();
        instance.wasi_cli_run().call_run(&mut store)
    };
    inner.finish_scope(&mut store);
    if let Ok(remaining) = store.get_fuel() {
        let consumed = inner
            .limits
            .fuel_per_call
            .saturating_sub(remaining)
            .saturating_sub(instantiate_used);
        inner
            .last_fuel
            .store(consumed, std::sync::atomic::Ordering::Relaxed);
    }
    match outcome {
        Ok(Ok(())) => Ok(0),
        Ok(Err(())) => Ok(1),
        Err(err) => match exit_code(&err) {
            Some(code) => Ok(code),
            None => Err(inner.classify(err, store.data().limits.refused())),
        },
    }
}

/// The optional `cli-spec` export's component export name (gh #171 slice 3).
/// Presence of this export is what makes a slice-2 guest load unchanged: the
/// host probes it before building a typed pre for the companion world.
pub(crate) const CLI_SPEC_EXPORT: &str = "lca:ext/cli-spec@0.7.0";

/// Read the optional `cli-spec` export (`lca:ext/cli-spec`, gh #171 slice 3).
/// `Ok(None)` when the component does not export it; a malformed/trapping
/// guest is the usual call error.
pub(crate) fn cli_spec_work(inner: &Inner) -> Result<Option<lca_protocol::CliSpec>, CallError> {
    if inner.cli_spec.is_none() {
        return Ok(None);
    }
    let (mut store, instance) = inner.checkout_cli_spec(CallKind::OutOfTurn)?;
    let spec = instance
        .lca_ext_cli_spec()
        .call_get_spec(&mut store)
        .map_err(|err| inner.classify(err, store.data().limits.refused()))?;
    inner.checkin_cli_spec(store, instance);
    Ok(Some(lca_protocol::CliSpec {
        name: spec.name,
        hint: spec.hint,
        description: spec.description,
    }))
}

/// The code a guest asked `wasi:cli/exit` for, when that is why the call
/// ended. wasmtime-wasi reports it as an `I32Exit` error (possibly wrapped in
/// context), so the chain is walked rather than downcasting only the top.
fn exit_code(err: &wasmtime::Error) -> Option<i32> {
    if let Some(exit) = err.downcast_ref::<wasmtime_wasi::I32Exit>() {
        return Some(exit.0);
    }
    err.chain().find_map(|cause| {
        cause
            .downcast_ref::<wasmtime_wasi::I32Exit>()
            .map(|exit| exit.0)
    })
}
