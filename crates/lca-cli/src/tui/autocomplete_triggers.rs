//! The CLI host's autocomplete-trigger adapter (gh #408): the live view over
//! the extension registry that the interface's completion chain registers.
//!
//! Mirrors `open.rs`'s extension renderer adapters: the registry cell is read
//! again on every query, so `/reload` swaps the handle behind a prefix and a
//! disabled extension's trigger refuses by name instead of calling a stale
//! handle. Discovery happens once when `UiOptions` is assembled; the query
//! itself runs on a host thread and the interface receives through
//! [`TriggerQuery`]'s channel with the chain's generation check.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use lca_core::ExtensionRegistry;
use lca_tui::widgets::autocomplete::trigger::{
    AbortSignal, QueryHandle, QueryResult, RegisteredTrigger, TriggerQuery,
};
use lca_tui::widgets::autocomplete::{AutocompleteItem, Origin};

use crate::lock;

/// One trigger query bound to an extension by name and resolved live from the
/// registry cell.
struct RegistryTriggerQuery {
    /// The registry slot `/reload` replaces and `ext disable` flips.
    registry: Arc<Mutex<Arc<ExtensionRegistry>>>,
    /// The extension that owns the prefix (also the row origin tag).
    extension: String,
    /// The declared prefix that matched, passed to the guest's `query`.
    prefix: String,
}

impl TriggerQuery for RegistryTriggerQuery {
    fn start(&self, token: &str, signal: AbortSignal) -> QueryHandle {
        let (tx, rx) = mpsc::channel();
        let registry = Arc::clone(&self.registry);
        let extension = self.extension.clone();
        let prefix = self.prefix.clone();
        let token = token.to_string();
        // shortcut: one OS thread per trigger query, bounded by the editor's
        // single synchronous wait and the chain's per-token cache; upgrade to a
        // pooled worker if a slow guest makes thread churn visible.
        std::thread::spawn(move || {
            // A result for a superseded query is still sent when one exists, so
            // the chain's generation check drops it; an aborted query that never
            // started sends an empty row list for the same reason (a dropped
            // sender would read as a timeout row instead).
            if signal.aborted() {
                let _ = tx.send(QueryResult::Rows(Vec::new()));
                return;
            }
            let handle = {
                let registry = lock(&registry).clone();
                registry
                    .enabled()
                    .find(|handle| {
                        handle.name() == extension
                            && handle
                                .worlds()
                                .contains(&lca_ext_abi::World::AutocompleteTrigger)
                    })
                    .cloned()
            };
            let outcome = match handle {
                None => QueryResult::Failed(format!(
                    "extension `{extension}` is not enabled, so its trigger is unavailable"
                )),
                Some(handle) => match handle.autocomplete_query(&prefix, &token) {
                    Ok(Ok(rows)) => QueryResult::Rows(
                        rows.into_iter()
                            .map(|row| AutocompleteItem {
                                value: row.value,
                                label: row.label,
                                description: row.description,
                                // The chain stamps `Origin::Extension(origin)`
                                // from the registered trigger's name.
                                origin: Origin::Builtin,
                                dim: false,
                            })
                            .collect(),
                    ),
                    // The guest's own refusal reason, or the host transport
                    // message; either becomes one dim `(unavailable)` row.
                    Ok(Err(reason)) => QueryResult::Failed(reason),
                    Err(err) => QueryResult::Failed(err.to_string()),
                },
            };
            let _ = tx.send(outcome);
        });
        QueryHandle { rx }
    }
}

/// Build the trigger registrations for the current registry, plus one warning
/// line per refusal (an extension that could not enumerate its triggers, or a
/// prefix the shared validator refused by name).
pub(super) fn collected(
    registry_cell: &Arc<Mutex<Arc<ExtensionRegistry>>>,
) -> (Vec<RegisteredTrigger>, Vec<String>) {
    let mut triggers = Vec::new();
    let mut warnings = Vec::new();
    let handles: Vec<(String, Arc<dyn lca_ext_abi::ExtensionDispatch>)> = {
        let registry = lock(registry_cell).clone();
        registry
            .enabled()
            .filter(|handle| {
                handle
                    .worlds()
                    .contains(&lca_ext_abi::World::AutocompleteTrigger)
            })
            .map(|handle| (handle.name().to_string(), Arc::clone(handle)))
            .collect()
    };
    for (name, handle) in handles {
        let prefixes = match handle.autocomplete_triggers() {
            Ok(prefixes) => prefixes,
            Err(err) => {
                warnings.push(format!(
                    "warning: extension `{name}`'s autocomplete triggers are unavailable: {err}"
                ));
                continue;
            }
        };
        for prefix in prefixes {
            if let Err(refusal) = lca_protocol::validate_trigger(&prefix) {
                warnings.push(format!(
                    "warning: extension `{name}` trigger `{prefix}` is refused: {refusal}"
                ));
                continue;
            }
            triggers.push(RegisteredTrigger {
                prefix: prefix.clone(),
                origin: name.clone(),
                query: Arc::new(RegistryTriggerQuery {
                    registry: Arc::clone(registry_cell),
                    extension: name.clone(),
                    prefix,
                }),
            });
        }
    }
    (triggers, warnings)
}

#[cfg(test)]
mod tests {
    //! Rows for the CLI registry adapter (gh #408): a valid extension's rows
    //! cross the bridge with its origin, an invalid declared prefix is refused
    //! by name at discovery, and a disabled extension's trigger refuses by name
    //! instead of calling a stale handle.

    use super::*;
    use lca_core::ExtensionRegistry;
    use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
    use lca_protocol::{
        AutocompleteRow, CommandEffect, CommandSpec, DispatchError, ToolCall, ToolResult, ToolSpec,
    };
    use lca_tui::widgets::autocomplete::trigger::TriggerChain;
    use lca_tui::widgets::autocomplete::{AutocompleteProvider, CombinedAutocompleteProvider};

    struct Stub {
        name: &'static str,
        prefixes: Vec<String>,
        rows: Vec<AutocompleteRow>,
        fail: Option<&'static str>,
    }

    impl ExtensionDispatch for Stub {
        fn name(&self) -> &str {
            self.name
        }
        fn delivery(&self) -> DeliveryMode {
            DeliveryMode::Native
        }
        fn worlds(&self) -> Vec<World> {
            vec![World::AutocompleteTrigger]
        }
        fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
            Ok(Vec::new())
        }
        fn execute_tool<'a>(
            &'a self,
            _call: &'a ToolCall,
        ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
            Box::pin(async {
                Err(DispatchError::MissingWorld {
                    extension: "stub".to_string(),
                    world: "tool",
                })
            })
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
        fn autocomplete_triggers(&self) -> Result<Vec<String>, DispatchError> {
            Ok(self.prefixes.clone())
        }
        fn autocomplete_query(
            &self,
            _prefix: &str,
            token: &str,
        ) -> Result<Result<Vec<AutocompleteRow>, String>, DispatchError> {
            if let Some(reason) = self.fail {
                return Ok(Err(reason.to_string()));
            }
            Ok(Ok(self
                .rows
                .iter()
                .map(|row| AutocompleteRow {
                    value: row.value.clone(),
                    label: row.label.clone(),
                    description: row.description.clone(),
                })
                .filter(|row| row.value.contains(token) || token.is_empty())
                .collect()))
        }
    }

    fn cell(handles: Vec<Arc<dyn ExtensionDispatch>>) -> Arc<Mutex<Arc<ExtensionRegistry>>> {
        let mut registry = ExtensionRegistry::new();
        for handle in handles {
            registry.register(handle);
        }
        Arc::new(Mutex::new(Arc::new(registry)))
    }

    fn chain_for(triggers: Vec<RegisteredTrigger>) -> TriggerChain {
        let inner = Arc::new(CombinedAutocompleteProvider::new(
            Vec::new(),
            std::path::PathBuf::from("."),
        ));
        let mut chain = TriggerChain::new(inner, std::time::Duration::from_secs(2));
        for trigger in triggers {
            chain
                .register(
                    &trigger.prefix,
                    trigger.origin.clone(),
                    trigger.query.clone(),
                )
                .expect("collected triggers already validated");
        }
        chain
    }

    // Verifies: gh #408 - a granted extension's declared prefix is collected
    // and its query rows cross the bridge with the extension's origin tag; a
    // guest refusal becomes one dim row naming the guest's reason.
    #[test]
    fn the_registry_adapter_lists_rows_with_the_extension_origin() {
        let handle = Arc::new(Stub {
            name: "tracker",
            prefixes: vec!["#".to_string(), "issue:".to_string()],
            rows: vec![AutocompleteRow {
                value: "#12".to_string(),
                label: "#12".to_string(),
                description: Some("an issue".to_string()),
            }],
            fail: None,
        });
        let registry_cell = cell(vec![handle]);
        let (triggers, warnings) = collected(&registry_cell);
        assert!(
            warnings.is_empty(),
            "no warnings for valid triggers: {warnings:?}"
        );
        assert_eq!(
            triggers
                .iter()
                .map(|t| t.prefix.as_str())
                .collect::<Vec<_>>(),
            ["#", "issue:"]
        );
        let chain = chain_for(triggers);
        let suggestions = chain.get_suggestions("#1", false).expect("offers");
        assert_eq!(suggestions.items[0].value, "#12");
        assert_eq!(
            suggestions.items[0].origin,
            lca_tui::widgets::autocomplete::Origin::Extension("tracker".to_string())
        );

        let failing = cell(vec![Arc::new(Stub {
            name: "broken",
            prefixes: vec!["?".to_string()],
            rows: Vec::new(),
            fail: Some("the tracker is down"),
        })]);
        let (triggers, _) = collected(&failing);
        let chain = chain_for(triggers);
        let suggestions = chain.get_suggestions("?1", false).expect("one row");
        assert_eq!(suggestions.items.len(), 1);
        assert!(suggestions.items[0].dim);
        assert_eq!(suggestions.items[0].label, "(unavailable)");
        assert_eq!(
            suggestions.items[0].description.as_deref(),
            Some("the tracker is down")
        );
    }

    // Verifies: gh #408 - invalid trigger prefixes are refused by name at
    // discovery (warning naming the extension, prefix and what to do) and never
    // registered; `/` and `@` stay unclaimed even when a guest asks for them.
    #[test]
    fn the_registry_adapter_refuses_invalid_triggers_by_name() {
        let handle = Arc::new(Stub {
            name: "hijack",
            prefixes: vec![
                "/".to_string(),
                "@gh:".to_string(),
                "a b".to_string(),
                String::new(),
                "##".to_string(),
            ],
            rows: Vec::new(),
            fail: None,
        });
        let registry_cell = cell(vec![handle]);
        let (triggers, warnings) = collected(&registry_cell);
        assert_eq!(
            triggers
                .iter()
                .map(|t| t.prefix.as_str())
                .collect::<Vec<_>>(),
            ["##"],
            "only the legal prefix is registered"
        );
        assert_eq!(
            warnings.len(),
            4,
            "one warning per refused prefix: {warnings:?}"
        );
        for (index, needle) in [
            "reserved for commands",
            "reserved for files",
            "whitespace",
            "cannot be empty",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                warnings[index].contains("hijack") && warnings[index].contains(needle),
                "warning {index} names the extension and the fix: {}",
                warnings[index]
            );
        }
    }

    // Verifies: gh #408 - a trigger collected while its extension was enabled
    // refuses by name once the extension is disabled, instead of calling the
    // stale handle.
    #[test]
    fn a_disabled_extension_trigger_refuses_by_name() {
        let handle = Arc::new(Stub {
            name: "tracker",
            prefixes: vec!["#".to_string()],
            rows: vec![AutocompleteRow {
                value: "#1".to_string(),
                label: "#1".to_string(),
                description: None,
            }],
            fail: None,
        });
        let registry_cell = cell(vec![handle]);
        let (triggers, _) = collected(&registry_cell);
        let chain = chain_for(triggers);
        assert!(chain.get_suggestions("#", false).is_some());
        lock(&registry_cell).set_enabled("tracker", false);
        let suggestions = chain.get_suggestions("#2", false).expect("refusal row");
        assert_eq!(suggestions.items.len(), 1);
        assert!(suggestions.items[0].dim);
        assert_eq!(suggestions.items[0].label, "(unavailable)");
        let reason = suggestions.items[0]
            .description
            .as_deref()
            .expect("the reason is named");
        assert!(
            reason.contains("tracker") && reason.contains("not enabled"),
            "the refusal names the disabled extension: {reason}"
        );
    }
}
