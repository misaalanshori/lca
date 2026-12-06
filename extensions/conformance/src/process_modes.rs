//! The process and pty probe modes (gh #629 §2/§3).
//!
//! Split from `lib.rs` for the workspace file ceiling. The WASM guest and the
//! native twin both call this module, so their answers agree by construction -
//! which is the property the conformance diff reads.

use super::{Cap, ModeOutcome, fail, string_list};
use lca_protocol::CapabilityError;

/// Dispatch the process/pty modes. `mode` is one of `spawn`, `spawn-hold`,
/// `wait-handle`, `kill-handle`, `pty`; anything else is a fixture bug.
pub fn run(cap: &dyn Cap, mode: &str, args: &serde_json::Value) -> ModeOutcome {
    match mode {
        "wait-handle" => {
            let Some(handle) = args.get("handle").and_then(|v| v.as_u64()) else {
                return fail(CapabilityError::Invalid(
                    "wait-handle needs a numeric `handle`".to_string(),
                ));
            };
            match cap.process_wait(handle as u32) {
                Ok(code) => ModeOutcome {
                    ok: true,
                    text: format!("exit {code}"),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "kill-handle" => {
            let Some(handle) = args.get("handle").and_then(|v| v.as_u64()) else {
                return fail(CapabilityError::Invalid(
                    "kill-handle needs a numeric `handle`".to_string(),
                ));
            };
            match cap.process_kill(handle as u32) {
                Ok(()) => ModeOutcome {
                    ok: true,
                    text: format!("killed {handle}"),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        // Gh #629 §3: spawn and **keep** the handle, reporting its id. The trap row
        // needs a handle that is unambiguously another call's, and only the guest
        // knows the id.
        "spawn-hold" => {
            let (Some(program), Some(cwd)) = (
                args.get("program").and_then(|v| v.as_str()),
                args.get("cwd").and_then(|v| v.as_str()),
            ) else {
                return fail(CapabilityError::Invalid(
                    "spawn-hold needs program and cwd".to_string(),
                ));
            };
            let program_args = string_list(args.get("args"));
            match cap.process_spawn(program, &program_args, cwd) {
                Ok(handle) => ModeOutcome {
                    ok: true,
                    text: format!("handle {handle}"),
                    extras: Default::default(),
                },
                Err(err) => fail(err),
            }
        }
        "spawn" => {
            let (Some(program), Some(cwd)) = (
                args.get("program").and_then(|v| v.as_str()),
                args.get("cwd").and_then(|v| v.as_str()),
            ) else {
                return fail(CapabilityError::Invalid(
                    "spawn needs program and cwd".to_string(),
                ));
            };
            let program_args = string_list(args.get("args"));
            let handle = match cap.process_spawn(program, &program_args, cwd) {
                Ok(handle) => handle,
                Err(err) => return fail(err),
            };
            let mut output = Vec::new();
            loop {
                match cap.process_read_stdout(handle, 4096) {
                    Ok(Some(chunk)) => output.extend_from_slice(&chunk),
                    Ok(None) => break,
                    Err(err) => {
                        let _ = cap.process_kill(handle);
                        return fail(err);
                    }
                }
            }
            let code = cap.process_wait(handle).unwrap_or(-1);
            let _ = cap.process_kill(handle);
            ModeOutcome {
                ok: code == 0,
                text: format!("exit {code} {}", String::from_utf8_lossy(&output).trim()),
                extras: Default::default(),
            }
        }
        "pty" => {
            let (Some(program), Some(cwd)) = (
                args.get("program").and_then(|v| v.as_str()),
                args.get("cwd").and_then(|v| v.as_str()),
            ) else {
                return fail(CapabilityError::Invalid(
                    "pty needs program and cwd".to_string(),
                ));
            };
            let rows = args.get("rows").and_then(|v| v.as_u64()).unwrap_or(24) as u16;
            let cols = args.get("cols").and_then(|v| v.as_u64()).unwrap_or(80) as u16;
            let program_args = string_list(args.get("args"));
            let handle = match cap.pty_spawn(program, &program_args, cwd, rows, cols) {
                Ok(handle) => handle,
                Err(err) => return fail(err),
            };
            let mut output = Vec::new();
            loop {
                match cap.pty_read(handle, 4096) {
                    Ok(Some(chunk)) => output.extend_from_slice(&chunk),
                    Ok(None) => break,
                    Err(err) => {
                        let _ = cap.pty_kill(handle);
                        return fail(err);
                    }
                }
            }
            let code = cap.pty_wait(handle).unwrap_or(-1);
            let _ = cap.pty_kill(handle);
            ModeOutcome {
                ok: code == 0,
                text: format!("exit {code} {}", String::from_utf8_lossy(&output).trim()),
                extras: Default::default(),
            }
        }
        other => fail(CapabilityError::Invalid(format!(
            "process mode `{other}` is not one of spawn, spawn-hold, wait-handle, kill-handle, pty"
        ))),
    }
}
