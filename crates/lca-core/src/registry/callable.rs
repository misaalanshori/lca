//! The one callability decision (gh #622): may this tool be **declared** to the
//! model, and may it **run**?
//!
//! # The defect this replaces
//!
//! `build_request` filtered the request's tool list through `ActiveSet`,
//! `ToolExposure`, `entry.is_enabled()` and `is_builtin_active`, and then the
//! execution path (`execute_after_permission`) checked **none of them**:
//! `tool_owner` looked a name up in the table and ran whatever it found. The
//! system assumed "the model only calls what was declared", which is exactly the
//! assumption a prompt injection, a resumed session's old tool calls, or a model
//! with priors about `shell` breaks. A disabled extension, a `Hidden` tool, an
//! orchestrator-only `Codemode` tool, a deactivated `ActiveSet` entry, or a
//! built-in excluded with `--no-builtin-tools` all executed when called.
//!
//! # The rule now
//!
//! One function answers for both halves, [`ExtensionRegistry::callable`], and
//! both halves read it: [`ExtensionRegistry::declared_tool_specs`] (what the
//! request offers) and `execute_after_permission` (what may run) cannot disagree,
//! because there is nothing to disagree with. The answer depends on
//! [`DispatchOrigin`], because the two origins are genuinely different sets -
//! an orchestrator may reach a `Codemode` tool the model may not - but each
//! origin's declaration and execution read the same answer.
//!
//! A refusal is [`Refusal`]: it names the tool and says which rule refused it, so
//! the model is told what happened instead of reading a generic failure.

use std::sync::Arc;

use lca_ext_abi::ExtensionDispatch;
use lca_protocol::ToolExposure;

use super::ExtensionRegistry;

/// How a call reached the host (gh #622).
///
/// The distinction is load-bearing: the model's own call may only reach what the
/// request *declared*, while a nested call an orchestrating tool makes through
/// the `tools` import may reach what an orchestrator may see. Conflating them is
/// how `Codemode` tools became directly callable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DispatchOrigin {
    /// The model's own top-level call.
    ModelTopLevel,
    /// A nested call, served from the `tools` import at depth > 0.
    Nested,
}

impl DispatchOrigin {
    /// The origin a call at `depth` has: depth 0 is the model's, deeper is an
    /// orchestrator's. The nesting depth is already the fact, so it is not a
    /// second parameter a caller could get wrong.
    pub(crate) fn of_depth(depth: u32) -> DispatchOrigin {
        if depth == 0 {
            DispatchOrigin::ModelTopLevel
        } else {
            DispatchOrigin::Nested
        }
    }
}

/// What a call may reach (gh #622).
#[derive(Clone)]
pub(crate) enum Callable {
    /// An extension owns the name; the handle is the one to call.
    Extension(Arc<dyn ExtensionDispatch>),
    /// A built-in from the executor's own table.
    Builtin,
    /// The `tool_search` built-in, which the turn handles itself.
    ToolSearch,
}

/// Why a call may not run (gh #622): named, and phrased as what happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// No extension registered the name, and no built-in has it either.
    Unknown {
        /// The name that was called.
        name: String,
    },
    /// The owning extension is disabled for this session.
    Disabled {
        /// The name that was called.
        name: String,
        /// The extension that owns it.
        extension: String,
    },
    /// The tool exists but is not declared to the caller that asked.
    NotDeclared {
        /// The name that was called.
        name: String,
        /// The exposure the tool declares.
        exposure: ToolExposure,
    },
    /// A built-in excluded from this session's tool selection.
    BuiltinInactive {
        /// The name that was called.
        name: String,
    },
    /// An opt-in built-in that the default selection does not declare (gh #409
    /// §4.2): unlike an excluded built-in, there is a flag that offers it.
    BuiltinNotEnabled {
        /// The name that was called.
        name: String,
    },
    /// `tool_search` is not offered by this session's selection.
    SearchNotOffered {
        /// The name that was called.
        name: String,
    },
    /// Plan mode is on and this call can change the workspace or the system.
    PlanMode {
        /// The name that was called.
        name: String,
    },
    /// This build cannot run the built-in at all (gh #687).
    NotInThisBuild {
        /// The name that was called.
        name: String,
    },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Unknown { name } => {
                write!(f, "`{name}` is not a tool this session knows; nothing ran")
            }
            Refusal::Disabled { name, extension } => write!(
                f,
                "`{name}` belongs to `{extension}`, which is disabled for this session; nothing ran (enable it with /extensions, or with `lca ext enable {extension}`)"
            ),
            Refusal::NotDeclared { name, exposure } => write!(
                f,
                "`{name}` is not available to this caller (`{}` exposure); nothing ran",
                exposure_word(*exposure)
            ),
            Refusal::BuiltinInactive { name } => write!(
                f,
                "`{name}` is a built-in this session excluded from its tool selection; nothing ran"
            ),
            Refusal::BuiltinNotEnabled { name } => write!(
                f,
                "`{name}` is an opt-in built-in; include it in --tools (for example `--tools delegate`) to offer it; nothing ran"
            ),
            Refusal::SearchNotOffered { name } => write!(
                f,
                "`{name}` is not offered by this session's tool selection; nothing ran"
            ),
            Refusal::PlanMode { name } => write!(
                f,
                "`{name}` can change files or run commands, and plan mode is on; nothing \
                 ran. Leave plan mode with /plan (or Ctrl+Alt+P), then call it again."
            ),
            Refusal::NotInThisBuild { name } => write!(
                f,
                "`{name}` cannot run here: this build cannot start programs; nothing ran"
            ),
        }
    }
}

/// The manifest spelling of an exposure, for a refusal a model reads.
fn exposure_word(exposure: ToolExposure) -> &'static str {
    match exposure {
        ToolExposure::Direct => "direct",
        ToolExposure::ModelOnly => "model-only",
        ToolExposure::Codemode => "codemode",
        ToolExposure::Deferred => "deferred",
        ToolExposure::Hidden => "hidden",
    }
}

impl ExtensionRegistry {
    /// Whether a **model-emitted** call for `name` may run (gh #622).
    ///
    /// The same answer the request builder used to decide whether to declare it,
    /// exposed as a question an embedder (and this crate's own rows) can ask. Two
    /// public questions - this one and [`Self::is_callable`] - and one predicate
    /// behind both, so they cannot disagree.
    pub fn is_model_callable(&self, name: &str) -> bool {
        self.callable(name, DispatchOrigin::ModelTopLevel, false)
            .is_ok()
    }

    /// **The one callability decision** (gh #622).
    ///
    /// Declaration and execution both ask this, with the same origin, so a call
    /// the model should not have made is refused by the same rule that would have
    /// kept it out of the request.
    ///
    /// The rules, per origin:
    ///
    /// | exposure | model's own call | nested call |
    /// |---|---|---|
    /// | `direct` | active only | active only |
    /// | `deferred` | only once discovered | yes |
    /// | `codemode` | **never** | yes |
    /// | `model-only` | never | never |
    /// | `hidden` | never | never |
    ///
    /// The active set binds **both** origins for `direct` tools: deactivating a
    /// tool is the user's selection, and an orchestrator is the model's arm, so
    /// letting it reach a tool the user withdrew would make the selection
    /// advisory (gh #622; this is the rule `is_callable` already stated, now
    /// stated once). `codemode` and `deferred` are not in the selection - they are
    /// never declared, so the selection has nothing to say about them - which is
    /// why they are nested-only and unbound.
    ///
    /// A disabled extension's tools are refused everywhere, and a built-in
    /// excluded from the session's selection is refused at both origins - the
    /// `--no-builtin-tools` hole was the second half of this defect.
    pub(crate) fn callable(
        &self,
        name: &str,
        origin: DispatchOrigin,
        plan_mode: bool,
    ) -> Result<Callable, Refusal> {
        self.refresh();
        // Extension tools: the owner, its enabled bit, its exposure, and the
        // spec's own read-only claim (plan mode, gh #409).
        let found = {
            let table = self.lock_table();
            table.tools.get(name).map(|index| {
                let spec = table.tool_schemas.get(name);
                (
                    *index,
                    spec.map(|spec| spec.exposure),
                    spec.and_then(|spec| spec.annotations.as_ref())
                        .and_then(|hints| hints.read_only_hint),
                )
            })
        };
        if let Some((index, exposure, read_only_hint)) = found {
            let entry = &self.entries[index];
            if !entry.enabled.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(Refusal::Disabled {
                    name: name.to_string(),
                    extension: entry.handle.name().to_string(),
                });
            }
            if plan_mode
                && super::plan_mode::mutates(super::plan_mode::ToolFacts::Extension {
                    handle: entry.handle.as_ref(),
                    read_only_hint,
                })
            {
                return Err(Refusal::PlanMode {
                    name: name.to_string(),
                });
            }
            let exposure = exposure.unwrap_or(ToolExposure::Direct);
            let declared = match (origin, exposure) {
                // Neither origin may reach a tool registered as unreachable.
                (_, ToolExposure::Hidden) | (_, ToolExposure::ModelOnly) => false,
                // The model reaches what the request declared.
                (DispatchOrigin::ModelTopLevel, ToolExposure::Direct) => {
                    self.is_active(name, exposure)
                }
                (DispatchOrigin::ModelTopLevel, ToolExposure::Deferred) => self.is_discovered(name),
                (DispatchOrigin::ModelTopLevel, ToolExposure::Codemode) => false,
                // An orchestrator reaches any enabled tool it can see, and the
                // selection still binds the tools the selection names.
                (DispatchOrigin::Nested, ToolExposure::Direct) => self.is_active(name, exposure),
                (DispatchOrigin::Nested, ToolExposure::Codemode | ToolExposure::Deferred) => true,
            };
            return if declared {
                Ok(Callable::Extension(entry.handle.clone()))
            } else {
                Err(Refusal::NotDeclared {
                    name: name.to_string(),
                    exposure,
                })
            };
        }

        // `tool_search` is not in the executor table: it is offered by the
        // session's selection and answered by the turn.
        if name == super::TOOL_SEARCH_NAME {
            return if self.tool_search_offered() {
                Ok(Callable::ToolSearch)
            } else {
                Err(Refusal::SearchNotOffered {
                    name: name.to_string(),
                })
            };
        }

        // Built-ins: a name excluded by `--no-builtin-tools` / `--exclude-tools`
        // is excluded at both origins. The pi-name aliases (`bash`, `find`, `ls`)
        // ask about the tool that will actually run, which is what the selection
        // holds.
        let Some(canonical) = super::canonical_builtin(name) else {
            return Err(Refusal::Unknown {
                name: name.to_string(),
            });
        };
        // Gh #687: unavailable in this build is checked before the selection,
        // so the aliases are covered and `--tools delegate` cannot bring one
        // back.
        if self.is_builtin_unavailable(canonical) {
            return Err(Refusal::NotInThisBuild {
                name: name.to_string(),
            });
        }
        if !self.is_builtin_active(canonical) {
            if super::is_opt_in_builtin(canonical) && self.builtin_selection_is_default() {
                return Err(Refusal::BuiltinNotEnabled {
                    name: name.to_string(),
                });
            }
            return Err(Refusal::BuiltinInactive {
                name: name.to_string(),
            });
        }
        if plan_mode && super::plan_mode::mutates(super::plan_mode::ToolFacts::Builtin(canonical)) {
            return Err(Refusal::PlanMode {
                name: name.to_string(),
            });
        }
        Ok(Callable::Builtin)
    }
}
