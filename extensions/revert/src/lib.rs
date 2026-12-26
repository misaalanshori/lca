//! Non-destructive workspace snapshots, `/diff` and `/revert` (gh #224).
//!
//! The `hooks` world captures a session-start baseline and a pre-turn snapshot
//! before every turn, then records an end-of-turn checkpoint only when the
//! physical workspace tree changed. The `command` world serves `/diff` (the
//! unified diff against the session-start baseline) and `/revert` (restore from
//! a pre-turn snapshot, the session-start snapshot, or a picked file set).
//!
//! The store lives in this extension's own `private` fs scope, keyed by the
//! session id the always-granted `session-turns` import supplies, and is
//! content-addressed (`private/revert/v1/sessions/<key>/`). Nothing ever
//! touches the workspace's `.git` directory or invokes an external program: the
//! issue's shadow-git wording is implemented as an in-guest snapshot store plus
//! an in-guest unified-diff engine because `process.spawn` carries no
//! environment and a guest cannot learn the absolute path of its `private`
//! scope (documented in `docs/extension-authoring.md`; the deviation is the
//! mechanical constraint, not a preference).
//!
//! # Unsafe-code exemption
//!
//! The `wasm32` half carries generated `wit-bindgen` export shims; the module
//! holds the allowance.

#![deny(unsafe_code)]

pub mod commands;
pub mod diff;
pub mod restore;
pub mod store;

/// The manifest this form ships with.
pub const MANIFEST: &str = include_str!("../extension.toml");

#[cfg(target_arch = "wasm32")]
#[allow(unsafe_code)] // generated wit-bindgen export shims
mod wasm_mode {
    mod wasm_hooks {
        wit_bindgen::generate!({
                path: "../../wit",
                world: "hooks",
                export_macro_name: "export_revert_hooks",
                with: {
                    "lca:host/ui-dialogs@0.7.0": generate,
                    "lca:host/log@0.7.0": generate,
                    "lca:host/fs@0.7.0": generate,
                    "lca:host/session-turns@0.7.0": generate,
                    "lca:host/types@0.7.0": generate,
                    // Gh #4: the clock and the extension's own state bag (additive).
                    "lca:host/clock@0.7.0": generate,
                    "lca:host/state@0.7.0": generate,
                    "lca:host/trust@0.7.0": generate,
        },
            });

        use exports::lca::ext::hook_attention_required::Guest as AttentionGuest;
        use exports::lca::ext::hook_post_tool_use::Guest as PostToolGuest;
        use exports::lca::ext::hook_post_turn_end::{Guest as PostTurnGuest, TurnStatus};
        use exports::lca::ext::hook_pre_tool_use::{Action, Guest as PreToolGuest};
        use exports::lca::ext::hook_pre_turn::Guest as PreTurnGuest;
        use exports::lca::ext::hook_session_close::Guest as CloseGuest;
        use lca::host::{fs, log, session_turns, state, ui_dialogs};

        fn state_error(err: state::Error) -> String {
            match err {
                state::Error::Invalid(detail) => format!("invalid: {detail}"),
                state::Error::Permission(detail) => format!("permission: {detail}"),
                state::Error::Io(detail) => format!("io: {detail}"),
            }
        }

        fn fs_error(err: fs::Error) -> String {
            match err {
                fs::Error::Permission(detail) => format!("permission denied: {detail}"),
                fs::Error::NotGranted(detail) => format!("not granted: {detail}"),
                fs::Error::NotFound(detail) => format!("not found: {detail}"),
                fs::Error::Io(detail) => format!("i/o error: {detail}"),
                fs::Error::Invalid(detail) => format!("invalid argument: {detail}"),
            }
        }

        struct WasmFs;

        impl super::super::store::RevertFs for WasmFs {
            fn read(&self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
                match fs::read(scope, path) {
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(fs::Error::NotFound(_)) => Ok(None),
                    Err(err) => Err(fs_error(err)),
                }
            }

            fn write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
                fs::write(scope, path, bytes).map_err(fs_error)
            }

            fn delete(&self, scope: &str, path: &str) -> Result<(), String> {
                match fs::delete(scope, path) {
                    Ok(()) | Err(fs::Error::NotFound(_)) => Ok(()),
                    Err(err) => Err(fs_error(err)),
                }
            }

            fn list(&self, scope: &str, path: &str) -> Result<Vec<String>, String> {
                match fs::list_entries(scope, path) {
                    Ok(entries) => Ok(entries),
                    Err(fs::Error::NotFound(_)) => Ok(Vec::new()),
                    Err(err) => Err(fs_error(err)),
                }
            }

            fn stat(
                &self,
                scope: &str,
                path: &str,
            ) -> Result<Option<super::super::store::Stat>, String> {
                match fs::stat(scope, path) {
                    Ok(info) => Ok(Some(super::super::store::Stat {
                        is_dir: info.is_dir,
                        len: info.len,
                    })),
                    Err(fs::Error::NotFound(_)) => Ok(None),
                    Err(err) => Err(fs_error(err)),
                }
            }
        }

        struct WasmState;

        impl super::super::store::StateBag for WasmState {
            fn read_state(&self, key: &str) -> Option<Vec<u8>> {
                state::read(key)
            }

            fn write_state(&self, key: &str, value: &[u8]) -> Result<(), String> {
                state::write(key, value).map_err(state_error)
            }
        }

        pub struct RevertHooks;

        impl PreTurnGuest for RevertHooks {
            fn on_pre_turn(_prompt: String) -> Option<String> {
                let session = session_turns::session_id();
                let identity = session_turns::current_turn().map(|identity| {
                    super::super::store::TurnIdentity {
                        number: identity.number,
                        record_id: identity.record_id,
                    }
                });
                let turn = match &identity {
                    Some(identity) => identity.number,
                    None => {
                        super::super::store::begin_turn(&WasmFs, &WasmState, session.as_deref())
                    }
                };
                let record_id = identity
                    .as_ref()
                    .map(|identity| identity.record_id.as_str());
                if let Err(err) = super::super::store::take_pre_turn_for_turn(
                    &WasmFs,
                    session.as_deref(),
                    turn,
                    record_id,
                ) {
                    log::warn(&format!("revert: pre-turn snapshot refused: {err}"));
                    // Gh #728: tell the user once per cause. A workspace that is
                    // always too large would otherwise notify on every turn.
                    let last_refused =
                        super::super::store::latest_checkpoint(&WasmFs, session.as_deref())
                            .ok()
                            .flatten()
                            .and_then(|checkpoint| checkpoint.refused);
                    if last_refused.as_deref() != Some(err.as_str()) {
                        ui_dialogs::notify(
                            &format!(
                                "revert: no snapshot before this turn: {err}; /revert latest cannot undo it"
                            ),
                            "error",
                        );
                    }
                }
                None
            }
        }

        impl PreToolGuest for RevertHooks {
            fn on_pre_tool_use(_call: exports::lca::ext::hook_pre_tool_use::ToolCall) -> Action {
                Action::Allow
            }
        }

        impl PostToolGuest for RevertHooks {
            fn on_post_tool_use(
                _call: exports::lca::ext::hook_post_tool_use::ToolCall,
                _outcome: exports::lca::ext::hook_post_tool_use::ToolResult,
            ) {
            }
        }

        impl PostTurnGuest for RevertHooks {
            fn on_post_turn_end(status: TurnStatus) {
                let session = session_turns::session_id();
                let label = match status {
                    TurnStatus::Ok => "ok",
                    TurnStatus::Error => "error",
                };
                let identity = session_turns::current_turn().map(|identity| {
                    super::super::store::TurnIdentity {
                        number: identity.number,
                        record_id: identity.record_id,
                    }
                });
                match super::super::store::take_post_turn_for(
                    &WasmFs,
                    session.as_deref(),
                    label,
                    identity.as_ref(),
                ) {
                    Ok(_) => {}
                    Err(err) => {
                        log::warn(&format!("revert: end-of-turn checkpoint refused: {err}"));
                        // Gh #661: a refused checkpoint must be visible to the
                        // user, not only in the extension diagnostic log.
                        ui_dialogs::notify(
                            &format!(
                                "revert: could not save this turn's checkpoint: {err}; \
                                 /revert latest will not include this turn"
                            ),
                            "error",
                        );
                    }
                }
            }
        }

        impl AttentionGuest for RevertHooks {
            fn on_attention_required(_reason: String) {}
        }

        impl CloseGuest for RevertHooks {
            fn on_session_close() {}
        }

        export_revert_hooks!(RevertHooks);
    }

    mod wasm_command {
        wit_bindgen::generate!({
                path: "../../wit",
                world: "command",
                export_macro_name: "export_revert_command",
                with: {
                    "lca:host/ui-dialogs@0.7.0": generate,
                    "lca:host/session-turns@0.7.0": generate,
                    "lca:host/completion@0.7.0": generate,
                    "lca:host/fs@0.7.0": generate,
                    "lca:host/state@0.7.0": generate,
                    "lca:host/session-control@0.7.0": generate,
                    "lca:host/net@0.7.0": generate,
                    // Gh #168 slice 3: the command world's additive credentials import.
                    "lca:host/credentials@0.7.0": generate,
                    "lca:host/types@0.7.0": generate,
                    "lca:host/trust@0.7.0": generate,
            "lca:host/log@0.7.0": generate,
        },
            });

        use exports::lca::ext::command_spec::{Completion, Guest as SpecGuest, Spec};
        use exports::lca::ext::invoke::{Effect, Guest as InvokeGuest};
        use lca::ext::types::ExtraPair;
        use lca::host::{fs, session_turns, ui_dialogs};

        /// Host active-branch turn resolver (gh #667) over `session-turns`.
        struct WasmTurns;

        impl super::super::store::TurnLookup for WasmTurns {
            fn available(&self) -> bool {
                true
            }

            fn current(&self) -> Option<super::super::store::TurnIdentity> {
                session_turns::current_turn().map(|identity| super::super::store::TurnIdentity {
                    number: identity.number,
                    record_id: identity.record_id,
                })
            }

            fn at(&self, number: u32) -> Option<super::super::store::TurnIdentity> {
                session_turns::turn_at(number).map(|identity| super::super::store::TurnIdentity {
                    number: identity.number,
                    record_id: identity.record_id,
                })
            }

            fn of_record(&self, record_id: &str) -> Option<super::super::store::TurnIdentity> {
                session_turns::turn_of_record(record_id).map(|identity| {
                    super::super::store::TurnIdentity {
                        number: identity.number,
                        record_id: identity.record_id,
                    }
                })
            }
        }

        fn fs_error(err: fs::Error) -> String {
            match err {
                fs::Error::Permission(detail) => format!("permission denied: {detail}"),
                fs::Error::NotGranted(detail) => format!("not granted: {detail}"),
                fs::Error::NotFound(detail) => format!("not found: {detail}"),
                fs::Error::Io(detail) => format!("i/o error: {detail}"),
                fs::Error::Invalid(detail) => format!("invalid argument: {detail}"),
            }
        }

        struct WasmFs;

        impl super::super::store::RevertFs for WasmFs {
            fn read(&self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
                match fs::read(scope, path) {
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(fs::Error::NotFound(_)) => Ok(None),
                    Err(err) => Err(fs_error(err)),
                }
            }

            fn write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
                fs::write(scope, path, bytes).map_err(fs_error)
            }

            fn delete(&self, scope: &str, path: &str) -> Result<(), String> {
                match fs::delete(scope, path) {
                    Ok(()) | Err(fs::Error::NotFound(_)) => Ok(()),
                    Err(err) => Err(fs_error(err)),
                }
            }

            fn list(&self, scope: &str, path: &str) -> Result<Vec<String>, String> {
                match fs::list_entries(scope, path) {
                    Ok(entries) => Ok(entries),
                    Err(fs::Error::NotFound(_)) => Ok(Vec::new()),
                    Err(err) => Err(fs_error(err)),
                }
            }

            fn stat(
                &self,
                scope: &str,
                path: &str,
            ) -> Result<Option<super::super::store::Stat>, String> {
                match fs::stat(scope, path) {
                    Ok(info) => Ok(Some(super::super::store::Stat {
                        is_dir: info.is_dir,
                        len: info.len,
                    })),
                    Err(fs::Error::NotFound(_)) => Ok(None),
                    Err(err) => Err(fs_error(err)),
                }
            }
        }

        struct WasmDialogs;

        impl super::super::commands::RevertDialogs for WasmDialogs {
            fn select(
                &mut self,
                title: &str,
                options: &[String],
            ) -> Result<Option<String>, String> {
                ui_dialogs::select(title, options)
            }

            fn questionnaire(
                &mut self,
                title: &str,
                questions: &[super::super::commands::Question],
            ) -> Result<Option<Vec<super::super::commands::Answer>>, String> {
                let asked: Vec<ui_dialogs::Question> = questions
                    .iter()
                    .map(|question| ui_dialogs::Question {
                        header: question.header.clone(),
                        prompt: question.prompt.clone(),
                        options: question.options.clone(),
                        multiple: question.multiple,
                    })
                    .collect();
                let answers = ui_dialogs::questionnaire(title, &asked)?;
                Ok(answers.map(|answers| {
                    answers
                        .into_iter()
                        .map(|answer| super::super::commands::Answer {
                            header: answer.header,
                            picks: answer
                                .picks
                                .into_iter()
                                .map(|pick| super::super::commands::Pick {
                                    text: pick.text,
                                    custom: pick.custom,
                                })
                                .collect(),
                        })
                        .collect()
                }))
            }
        }

        pub struct RevertCommand;

        impl SpecGuest for RevertCommand {
            fn get_spec() -> Spec {
                Spec {
                    name: "revert".to_string(),
                    hint: "[latest [--force]|start|to-turn <N>|to-turn-record <ID>|undo [--force]]"
                        .to_string(),
                    completion: Completion::None,
                    // Gh #224: the command may call ui-dialogs; the interface
                    // runs it off its own thread so the modal can be answered.
                    extras: vec![ExtraPair {
                        key: "dialogs".to_string(),
                        value: "true".to_string(),
                    }],
                }
            }
        }

        impl InvokeGuest for RevertCommand {
            fn run(argument: String) -> Vec<Effect> {
                let session = session_turns::session_id();
                let mut dialogs = WasmDialogs;
                let text = match super::super::commands::run_command_with_turns(
                    &WasmFs,
                    &mut dialogs,
                    session.as_deref(),
                    &argument,
                    &WasmTurns,
                ) {
                    Ok(text) => text,
                    Err(reason) => format!("revert: {reason}"),
                };
                vec![Effect::ShowWidget(text)]
            }
        }

        export_revert_command!(RevertCommand);
    }
}
