//! Gh #688: a provider may read its own settings while it lists models.
//!
//! `ExtensionProvider::list_models` held the settings mutex across the
//! synchronous `provider_models` call. On wasm a recursive std lock panics and
//! ends the instance; natively it deadlocks forever. The row runs on a helper
//! thread with a five-second limit because the old code would hang forever.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use lca_core::ExtensionProvider;
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{
    CommandEffect, CommandSpec, DispatchError, ModelInfo, ToolCall, ToolResult, ToolSpec,
};
use lca_provider::Provider as _;

struct ReadingProvider {
    settings: Arc<Mutex<Vec<(String, String)>>>,
}

impl ExtensionDispatch for ReadingProvider {
    fn name(&self) -> &str {
        "reading"
    }

    fn delivery(&self) -> DeliveryMode {
        DeliveryMode::Native
    }

    fn worlds(&self) -> Vec<World> {
        vec![World::Provider]
    }

    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Ok(Vec::new())
    }

    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: "reading".to_string(),
            world: "tool",
        })))
    }

    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Ok(Vec::new())
    }

    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Ok(Vec::new())
    }

    fn provider_models(
        &self,
        settings: &[(String, String)],
    ) -> Result<Vec<ModelInfo>, DispatchError> {
        let live = self
            .settings
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(live, settings, "the provider sees its settings");
        Ok(vec![ModelInfo {
            id: "listed".to_string(),
            name: "Listed".to_string(),
            context_window: 0,
            max_tokens: 0,
            extras: Default::default(),
        }])
    }
}

// Verifies: gh #688 - `list_models` releases the settings lock before calling
// the provider, so a provider that reads the same settings does not deadlock.
#[test]
fn a_provider_may_read_its_settings_while_it_lists_models() {
    let settings = Arc::new(Mutex::new(vec![(
        "endpoint".to_string(),
        "https://example.test".to_string(),
    )]));
    let provider = ExtensionProvider::new_with_settings(
        Arc::new(ReadingProvider {
            settings: settings.clone(),
        }),
        settings,
    );
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let models = provider.list_models();
        let _ = tx.send(models.len());
    });
    let count = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("listing must not deadlock on the settings lock");
    assert_eq!(count, 1);
}
