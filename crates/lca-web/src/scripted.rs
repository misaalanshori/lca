//! The JSON-scripted provider for the wasmtime host tests (gh #690), behind
//! the `scripted-provider` feature: provider name `scripted`, reading
//! `<data-dir>/scripted.json`.

use std::path::Path;

use lca_protocol::{CompletionRequest, ModelInfo};
use lca_provider::{BoxFuture, EventSender, Provider, ProviderError};
use lca_testkit::{FakeProvider, fake_usage};

/// The scripted test provider named `scripted`.
pub struct ScriptedProvider {
    inner: FakeProvider,
}

enum ScriptStep {
    Text(String),
    Pause(u64),
    Tool { name: String, arguments: String },
}

impl ScriptedProvider {
    /// Read `<data-dir>/scripted.json` and script one provider from it.
    ///
    /// # Errors
    ///
    /// Returns a message naming the unreadable file or the invalid turn shape.
    pub fn load(data_dir: &Path) -> Result<ScriptedProvider, String> {
        let path = data_dir.join("scripted.json");
        let text = std::fs::read_to_string(&path)
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        let value: serde_json::Value = serde_json::from_str(&text)
            .map_err(|err| format!("cannot parse {}: {err}", path.display()))?;
        let turns = value
            .get("turns")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("{} has no turns array", path.display()))?;
        let mut builder = FakeProvider::builder();
        for (index, turn) in turns.iter().enumerate() {
            let steps = turn
                .as_array()
                .ok_or_else(|| format!("turn {index} is not an array"))?;
            let mut script = Vec::new();
            for step in steps {
                if let Some(text) = step.get("text").and_then(serde_json::Value::as_str) {
                    script.push(ScriptStep::Text(text.to_string()));
                } else if let Some(ms) = step.get("pause_ms").and_then(serde_json::Value::as_u64) {
                    script.push(ScriptStep::Pause(ms));
                } else if let Some(tool) = step.get("tool") {
                    let name = tool
                        .get("name")
                        .and_then(serde_json::Value::as_str)
                        .ok_or_else(|| format!("turn {index} tool has no name"))?
                        .to_string();
                    let arguments = tool
                        .get("arguments")
                        .map(serde_json::Value::to_string)
                        .ok_or_else(|| format!("turn {index} tool has no arguments"))?;
                    script.push(ScriptStep::Tool { name, arguments });
                } else {
                    return Err(format!("turn {index} has an unknown step"));
                }
            }
            builder = builder.turn(move |mut builder| {
                for step in &script {
                    match step {
                        ScriptStep::Text(text) => builder = builder.text(text),
                        ScriptStep::Pause(ms) => builder = builder.pause(*ms),
                        ScriptStep::Tool { name, arguments } => {
                            builder = builder.tool_call(name, arguments);
                        }
                    }
                }
                builder.usage(fake_usage(10, 2, 0, 0))
            });
        }
        let inner = builder
            .try_build()
            .map_err(|err| format!("cannot build the scripted provider: {err}"))?;
        Ok(ScriptedProvider { inner })
    }
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted"
    }

    fn list_models(&self) -> Vec<ModelInfo> {
        self.inner.list_models()
    }

    fn stream(
        &self,
        request: CompletionRequest,
        tx: EventSender,
    ) -> BoxFuture<Result<(), ProviderError>> {
        self.inner.stream(request, tx)
    }
}
