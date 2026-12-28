//! The project-trust question hook (gh #736): reads the live registry cell at
//! each call so a `/reload` swap is what answers next, not the launch one.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use lca_core::ExtensionRegistry;
use lca_permissions::GrantStore;

/// Whether a trust decision is needed. The registry cell is read per call.
pub(super) fn trust_needed_hook(
    grants: Arc<Mutex<GrantStore>>,
    cwd: PathBuf,
    registry: Arc<Mutex<Arc<ExtensionRegistry>>>,
) -> lca_ui::state::TrustNeeded {
    Arc::new(move || {
        // gh #80: a startup override settles the question
        // before any vote or prompt: forced distrust and a
        // session refusal both mean no ask.
        {
            let store = grants.lock().unwrap_or_else(|p| p.into_inner());
            if store.is_force_untrusted() || store.is_refused_for_session(&cwd) {
                return false;
            }
        }
        // Gh #45's vote runs before the operator is asked:
        // the first yes/no decides (remembered or not),
        // undecided falls through to the prompt below.
        let cwd_text = cwd.to_string_lossy().into_owned();
        // The current registry, for this call only (gh #736): a captured one
        // keeps its MCP servers running.
        let voter = crate::lock(&registry).clone();
        let (vote, remember) =
            lca_core::drive_blocking(async move { voter.project_trust(&cwd_text).await });
        match vote {
            lca_protocol::TrustVote::Yes | lca_protocol::TrustVote::No => {
                let trusted = vote == lca_protocol::TrustVote::Yes;
                let mut store = grants.lock().unwrap_or_else(|p| p.into_inner());
                if remember {
                    let _ = store.set_trusted(&cwd, trusted);
                } else if trusted {
                    store.trust_for_session(&cwd);
                } else {
                    // Gh #630: an unremembered "no" used to record
                    // nothing, so the vote that answered the
                    // question did not suppress the question and
                    // the next check asked again.
                    store.distrust_for_session(&cwd);
                }
                return false;
            }
            lca_protocol::TrustVote::Undecided => {}
        }
        // Prompt only when there is something to gate: a project
        // `.lca/config.toml` that is not trusted yet (ADR-0039),
        // or project-local extensions waiting on that same
        // trust (gh #138).
        let trusted = grants
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_trusted_here(&cwd);
        // gh #463: the same `cwd == data_dir` check the extension
        // scan makes, because a project config file is also the
        // user's own when the project root is the data home.
        let data_dir = crate::data_dir();
        let project_config_is_the_user_file =
            crate::project_ext::same_path(&cwd.join(".lca"), &data_dir);
        !trusted
            && !project_config_is_the_user_file
            && (cwd.join(".lca").join("config.toml").is_file()
                || super::hooks::project_extensions_wait(&cwd, &data_dir))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Verifies: gh #736 - the hook holds the registry cell, not its content: a
    // swap drops the old registry and the next call asks the new one.
    struct Voter;

    impl lca_ext_abi::ExtensionDispatch for Voter {
        fn name(&self) -> &str {
            "voter"
        }
        fn delivery(&self) -> lca_ext_abi::DeliveryMode {
            lca_ext_abi::DeliveryMode::Native
        }
        fn worlds(&self) -> Vec<lca_ext_abi::World> {
            vec![lca_ext_abi::World::HooksTrust]
        }
        fn tool_specs(&self) -> Result<Vec<lca_protocol::ToolSpec>, lca_protocol::DispatchError> {
            Ok(Vec::new())
        }
        fn execute_tool<'a>(
            &'a self,
            _call: &'a lca_protocol::ToolCall,
        ) -> lca_ext_abi::dispatch::DispatchFuture<
            'a,
            Result<lca_protocol::ToolResult, lca_protocol::DispatchError>,
        > {
            Box::pin(std::future::ready(Err(
                lca_protocol::DispatchError::MissingWorld {
                    extension: "voter".to_string(),
                    world: "tool",
                },
            )))
        }
        fn command_specs(
            &self,
        ) -> Result<Vec<lca_protocol::CommandSpec>, lca_protocol::DispatchError> {
            Ok(Vec::new())
        }
        fn invoke_command(
            &self,
            _name: &str,
            _argument: &str,
        ) -> Result<Vec<lca_protocol::CommandEffect>, lca_protocol::DispatchError> {
            Ok(Vec::new())
        }
        fn on_project_trust<'a>(
            &'a self,
            _cwd: &'a str,
        ) -> lca_ext_abi::dispatch::DispatchFuture<
            'a,
            Result<(lca_protocol::TrustVote, bool), lca_protocol::DispatchError>,
        > {
            Box::pin(std::future::ready(Ok((
                lca_protocol::TrustVote::Yes,
                false,
            ))))
        }
    }

    #[test]
    fn the_trust_hook_does_not_keep_an_old_registry_alive() {
        let old = Arc::new(ExtensionRegistry::new());
        let weak = Arc::downgrade(&old);
        let cell = Arc::new(Mutex::new(old));
        let root = lca_testkit::scratch_path("lca-trust-hook-736");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".lca")).expect("mkdir");
        std::fs::write(root.join(".lca/config.toml"), "").expect("config");
        let grants = Arc::new(Mutex::new(
            GrantStore::open(&root.join("grants.json")).expect("store"),
        ));
        let hook = trust_needed_hook(grants, root.clone(), cell.clone());
        assert!(
            hook(),
            "the old empty registry is undecided, so the project config asks"
        );
        let mut fresh = ExtensionRegistry::new();
        fresh.register(Arc::new(Voter));
        let fresh = Arc::new(fresh);
        let fresh_weak = Arc::downgrade(&fresh);
        *cell.lock().expect("cell") = fresh;
        assert!(
            weak.upgrade().is_none(),
            "the hook must not keep the old registry content alive"
        );
        assert!(
            fresh_weak.upgrade().is_some(),
            "the new registry is in the cell"
        );
        assert!(
            !hook(),
            "a call after the swap asks the new registry, whose vote is yes"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
