//! The login endpoint-grant seam (gh #742): save the ad hoc host grant, then
//! check the remembered sign-in in the background and either report success
//! or ask for the secret again.
//!
//! Split from `tui/login.rs` for the workspace file ceiling (gate 11).

use std::path::Path;
use std::sync::Arc;

use lca_ext_native::NativeHandle;
use lca_protocol::LoginAnswer;
use lca_ui::LoginNext;

use super::Ui;

/// A dispatch failure's text without the host's `extension call failed:` prefix
/// for a plain provider refusal (gh #742).
pub(super) fn dispatch_error_text(err: lca_protocol::DispatchError) -> String {
    match err {
        lca_protocol::DispatchError::Failed(text) => text,
        other => other.to_string(),
    }
}

/// Ask the provider's login to run again with the remembered answer, then save
/// every returned pair through the real credential store once `still_wanted`
/// holds. `Ok(None)` means the check was cancelled before saving anything.
pub(super) fn refresh_provider(
    handle: NativeHandle,
    answer: &LoginAnswer,
    provider: &str,
    data: &Path,
    cwd: &Path,
    grants: &Arc<std::sync::Mutex<lca_permissions::GrantStore>>,
    still_wanted: impl Fn() -> bool,
) -> Result<Option<Vec<(String, String)>>, String> {
    let answer = answer.clone();
    let outcome = lca_core::drive_blocking(async move { handle.login_submit(answer).await });
    let settings = match outcome {
        Ok(settings) => settings,
        Err(err) => return Err(dispatch_error_text(err)),
    };
    if !still_wanted() {
        return Ok(None);
    }
    let credential_file = data.join("credentials").join(format!("{provider}.json"));
    for (key, value) in &settings {
        crate::store_provider_secret(data, cwd, provider, key, value, grants)
            .map_err(|err| format!("cannot save {key} in {}: {err}", credential_file.display()))?;
    }
    Ok(Some(settings))
}

/// Turn a finished background check into the next login step: success is the
/// grant message; a failure asks for the secret again with the reason above it.
fn settle_check(
    flow: &mut crate::login::LoginFlow,
    provider: &str,
    host: &str,
    answer: &LoginAnswer,
    result: Result<(), String>,
) -> LoginNext {
    match result {
        Ok(()) => LoginNext::Message(format!("{provider} may now reach {host}")),
        Err(why) => {
            let why = format!("{provider} may now reach {host}, but signing in failed: {why}");
            flow.retry(provider, &answer.choice, answer.values.clone(), &why)
        }
    }
}

impl Ui {
    /// Persists an ad hoc `net` grant the user approved at login.
    pub(super) fn login_confirm(self: &Arc<Self>) -> lca_ui::LoginConfirm {
        let ui = self.clone();
        Arc::new(move |provider: &str, host: &str| -> LoginNext {
            match crate::store_ad_hoc_grant(&ui.grants, &ui.cwd, host) {
                Ok(()) => {
                    let remembered = {
                        let mut slot = ui.login_answer.lock().unwrap_or_else(|p| p.into_inner());
                        if slot
                            .as_ref()
                            .is_some_and(|(target, _, _)| target == provider)
                        {
                            slot.take()
                                .map(|(_, choice, values)| LoginAnswer { choice, values })
                        } else {
                            None
                        }
                    };
                    let Some(answer) = remembered else {
                        return LoginNext::Message(format!("{provider} may now reach {host}"));
                    };
                    let provider = provider.to_string();
                    let host_for_wait = host.to_string();
                    let host = host.to_string();
                    let worker = ui.clone();
                    let step = ui.login_step();
                    let ticket = step.issue();
                    step.run(ticket, move |step_ref| {
                        let result = worker.refresh_models_after_grant(&provider, &answer, || {
                            step_ref.is_current(ticket)
                        });
                        let mut flow = worker.flow.lock().unwrap_or_else(|p| p.into_inner());
                        Some(settle_check(&mut flow, &provider, &host, &answer, result))
                    });
                    LoginNext::Waiting {
                        label: format!("checking the sign-in at {host_for_wait}… (esc cancels)"),
                    }
                }
                Err(err) => LoginNext::Message(format!("could not store the ad hoc grant: {err}")),
            }
        })
    }

    /// Check the remembered sign-in again now that the endpoint's ad-hoc grant
    /// is stored; save its returned settings and hand them to the live settings
    /// cell so `/model` sees them without a restart (gh #742).
    pub(super) fn refresh_models_after_grant(
        &self,
        provider: &str,
        answer: &LoginAnswer,
        still_wanted: impl Fn() -> bool,
    ) -> Result<(), String> {
        let Some(handle) = self.registry().provider(provider).cloned() else {
            return Err(format!("`{provider}` cannot sign in"));
        };
        let settings = refresh_provider(
            handle,
            answer,
            provider,
            &self.data,
            &self.cwd,
            &self.grants,
            still_wanted,
        )?;
        if let Some(settings) = settings {
            let mut cell = self.settings_cell.lock().unwrap_or_else(|p| p.into_inner());
            cell.clear();
            cell.extend(settings);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code.

    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use lca_ext_abi::{DispatchFuture, ExtensionDispatch, World};
    use lca_protocol::{DispatchError, LoginAnswer, LoginOption};
    use lca_ui::LoginNext;

    use super::{refresh_provider, settle_check};

    type LoginResult = Result<Vec<(String, String)>, DispatchError>;

    struct Stub {
        name: String,
        result: Mutex<Option<LoginResult>>,
        cancel_on_submit: Option<Arc<AtomicBool>>,
    }

    impl ExtensionDispatch for Stub {
        fn name(&self) -> &str {
            &self.name
        }
        fn delivery(&self) -> lca_ext_abi::DeliveryMode {
            lca_ext_abi::DeliveryMode::Native
        }
        fn worlds(&self) -> Vec<World> {
            vec![World::Provider]
        }
        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, DispatchError> {
            Ok(Vec::new())
        }
        fn execute_tool<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> DispatchFuture<'a, Result<lca_protocol::ToolResult, DispatchError>> {
            Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
                extension: self.name.clone(),
                world: "tool",
            })))
        }
        fn command_specs(&self) -> Result<Vec<lca_protocol::CommandSpec>, DispatchError> {
            Ok(Vec::new())
        }
        fn invoke_command(
            &self,
            _name: &str,
            _argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, DispatchError> {
            Ok(Vec::new())
        }
        fn login_submit(
            &self,
            _answer: LoginAnswer,
        ) -> DispatchFuture<'static, Result<Vec<(String, String)>, DispatchError>> {
            if let Some(flag) = &self.cancel_on_submit {
                flag.store(false, Ordering::SeqCst);
            }
            let result = self
                .result
                .lock()
                .expect("stub result")
                .take()
                .unwrap_or_else(|| Ok(Vec::new()));
            Box::pin(std::future::ready(result))
        }
    }

    fn fixture(tag: &str) -> (PathBuf, PathBuf) {
        let root = lca_testkit::scratch_path(&format!("gh742-grant-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        let cwd = root.join("workspace");
        std::fs::create_dir_all(&data).expect("mkdir data");
        std::fs::create_dir_all(&cwd).expect("mkdir cwd");
        (data, cwd)
    }

    fn grants() -> Arc<Mutex<lca_permissions::GrantStore>> {
        Arc::new(Mutex::new(lca_permissions::GrantStore::empty()))
    }

    fn answer() -> LoginAnswer {
        LoginAnswer {
            choice: "custom".to_string(),
            values: [
                (
                    "base-url".to_string(),
                    "https://llm.example.test/v1".to_string(),
                ),
                ("api-key".to_string(), "sk-secret-742".to_string()),
                ("model".to_string(), "old-model".to_string()),
            ]
            .into_iter()
            .collect(),
        }
    }

    fn option() -> LoginOption {
        LoginOption {
            id: "custom".to_string(),
            name: "Custom endpoint…".to_string(),
            kind: "custom".to_string(),
            host: String::new(),
            fields: vec![
                "base-url".to_string(),
                "api-key".to_string(),
                "model".to_string(),
            ],
            extras: Default::default(),
        }
    }

    // Verifies: gh #742 - a failed background check asks for the key again with
    // the reason above the field.
    #[test]
    fn a_failed_check_asks_for_the_key_again() {
        let (data, cwd) = fixture("failed");
        let stub: lca_ext_native::NativeHandle = Arc::new(Stub {
            name: "openai-compatible".to_string(),
            result: Mutex::new(Some(Err(DispatchError::Failed(
                "bad key sk-secret-742".to_string(),
            )))),
            cancel_on_submit: None,
        });
        let result = refresh_provider(
            stub,
            &answer(),
            "openai-compatible",
            &data,
            &cwd,
            &grants(),
            || true,
        );
        let err = result.expect_err("the stub refused the key");
        assert_eq!(err, "bad key sk-secret-742", "the host prefix is stripped");
        let mut flow = lca_cli_test_flow();
        let next = settle_check(
            &mut flow,
            "openai-compatible",
            "llm.example.test",
            &answer(),
            Err(err),
        );
        let LoginNext::AskAgain {
            why,
            provider,
            label,
            masked,
        } = next
        else {
            panic!("expected AskAgain, got {next:?}");
        };
        assert_eq!(provider, "openai-compatible");
        assert!(masked);
        assert!(label.contains("API key"), "{label}");
        assert!(
            why.contains("may now reach llm.example.test, but signing in failed: bad key"),
            "{why}"
        );
        assert!(why.contains("<hidden>"), "{why}");
        assert!(!why.contains("sk-secret-742"), "{why}");
    }

    fn lca_cli_test_flow() -> crate::login::LoginFlow {
        let mut flow = crate::login::LoginFlow::new();
        let _ = flow.offer(vec![("openai-compatible".into(), option())]);
        let _ = flow.pick("openai-compatible", "custom");
        let _ = flow.push("", "https://llm.example.test/v1");
        let _ = flow.push("", "sk-secret-742");
        let _ = flow.push("", "old-model");
        flow
    }

    // Verifies: gh #742 - a save failure names the credential file instead of
    // reporting success.
    #[test]
    fn a_failed_save_names_the_file() {
        let root = lca_testkit::scratch_path("gh742-grant-save");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir root");
        let data = root.join("data");
        std::fs::write(&data, "not a directory").expect("write file at data");
        let cwd = root.join("workspace");
        std::fs::create_dir_all(&cwd).expect("mkdir cwd");
        let stub: lca_ext_native::NativeHandle = Arc::new(Stub {
            name: "openai-compatible".to_string(),
            result: Mutex::new(Some(Ok(vec![(
                "profile.custom.api_key".to_string(),
                "sk-secret-742".to_string(),
            )]))),
            cancel_on_submit: None,
        });
        let err = refresh_provider(
            stub,
            &answer(),
            "openai-compatible",
            &data,
            &cwd,
            &grants(),
            || true,
        )
        .expect_err("the unwritable data path fails the save");
        assert!(
            err.contains("cannot save profile.custom.api_key in"),
            "{err}"
        );
        assert!(
            err.contains(
                &data
                    .join("credentials")
                    .join("openai-compatible.json")
                    .display()
                    .to_string()
            ),
            "{err}"
        );
    }

    // Verifies: gh #742 - Esc during the background check stops before saving
    // anything.
    #[test]
    fn a_cancelled_check_saves_nothing() {
        let (data, cwd) = fixture("cancelled");
        let wanted = Arc::new(AtomicBool::new(true));
        let stub: lca_ext_native::NativeHandle = Arc::new(Stub {
            name: "openai-compatible".to_string(),
            result: Mutex::new(Some(Ok(vec![(
                "profile.custom.api_key".to_string(),
                "sk-secret-742".to_string(),
            )]))),
            cancel_on_submit: Some(wanted.clone()),
        });
        let result = refresh_provider(
            stub,
            &answer(),
            "openai-compatible",
            &data,
            &cwd,
            &grants(),
            || wanted.load(Ordering::SeqCst),
        );
        assert!(result.expect("cancelled check is not an error").is_none());
        assert!(
            !data.join("credentials").exists(),
            "nothing was saved after the cancel"
        );
    }
}
