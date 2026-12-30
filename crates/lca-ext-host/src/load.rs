//! Loading an extension: manifest validation, grant resolution, linking, and
//! the per-world pre-instances (split from `lib.rs` at gate 11's ceiling).

use super::*;
use crate::compiled::{CompiledCopy, compile_component};
use std::time::Duration;

impl ExtHost {
    /// One opt-in hooks world (gh #45): instantiate its pre when the
    /// manifest declares it, so a guest that never heard of the world
    /// loads exactly as before.
    fn hooks_pre<T>(
        pre: &wasmtime::component::InstancePre<HostState>,
        worlds: &[String],
        world: &str,
        construct: impl FnOnce(
            wasmtime::component::InstancePre<HostState>,
        ) -> Result<T, wasmtime::Error>,
    ) -> Result<Option<T>, LoadError> {
        worlds
            .iter()
            .any(|declared| declared == world)
            .then(|| construct(pre.clone()).map_err(LoadError::link))
            .transpose()
    }

    /// Load an extension: validate the manifest (identity, capabilities,
    /// ABI window), resolve its grants, then link and probe-instantiate
    /// so a broken component fails here, before the first input
    /// (FR-EXT-1, FR-EXT-2, FR-EXT-8, `docs/flows.md`).
    ///
    /// This path compiles the component every time; installed extensions use
    /// [`Self::load_installed`] so a saved copy is reused (gh #770).
    pub fn load(&mut self, wasm: &[u8], manifest_text: &str) -> Result<WasmExtension, LoadError> {
        self.load_with_copy(wasm, manifest_text, None)
    }

    /// Load an installed extension, using `copy` when it holds a valid
    /// compiled copy for this engine or compiling and saving one otherwise
    /// (gh #770, FR-EXT-15).
    ///
    /// # Errors
    ///
    /// [`LoadError`] for the same manifest and link failures as [`Self::load`].
    pub fn load_installed(
        &mut self,
        wasm: &[u8],
        manifest_text: &str,
        copy: &CompiledCopy,
    ) -> Result<WasmExtension, LoadError> {
        self.load_with_copy(wasm, manifest_text, Some(copy))
    }

    fn load_with_copy(
        &mut self,
        wasm: &[u8],
        manifest_text: &str,
        copy: Option<&CompiledCopy>,
    ) -> Result<WasmExtension, LoadError> {
        let manifest = Manifest::parse(manifest_text)?;
        if !manifest.abi_in_window() {
            return Err(LoadError::AbiUnsupported {
                declared: manifest.abi.clone(),
                window: SUPPORTED_ABI_WINDOW,
            });
        }

        // Gh #456: the grant set comes from the manifest's one mapping, which
        // is the same call `lca-cli`'s native provider path makes. The set is
        // byte-identical to the hand-written literal this replaced - the
        // equality row in `tests/regressions/456-*` proves it field by field -
        // and a future grant field can no longer be added to one path only.
        // `adhoc_net` is empty here by construction: the install flow attaches
        // ad hoc grants (FR-PERM-16) from user consent, never a manifest.
        let mut cap = Capabilities::new(
            manifest.name.clone(),
            manifest.capability_grants(),
            self.env.roots.clone(),
            self.env.prompt.clone(),
            self.env.grant_store.clone(),
            self.env.project.clone(),
            self.env.proposals.clone(),
        );
        // ADR-0030/0032: the extension's own `resources/` bag, served from
        // the installed package directory. `None` when the package ships
        // none, so an extension without a bag lists empty rather than
        // erroring on a missing root. The seam is the same one a compiled-in
        // extension's embedded table uses.
        let resource_dir = self
            .env
            .roots
            .state_dir
            .join("extensions")
            .join(&manifest.name)
            .join("resources");
        if resource_dir.is_dir() {
            cap.set_resources(ResourceSource::Dir(resource_dir));
        }
        // Gh #628: the session's freshness record, so `fs_read`/`fs_write` obey
        // the same rule as the built-in tools.
        if let Some(freshness) = &self.freshness {
            cap.set_freshness(freshness.clone());
        }
        let cap = Arc::new(cap);

        // Which worlds the manifest declares, resolved once (gh #288) so the
        // linking path below never compares a world *string* - a literal there
        // was a second copy of the vocabulary and a typo in it would have been a
        // silent no-op that validation could not catch.
        let declared: Vec<lca_ext_abi::World> = manifest
            .worlds
            .iter()
            .filter_map(|world| lca_ext_abi::parse_world(world))
            .collect();
        // Gh #171: the `cli` world's WASI imports carry the process's real
        // argv, stdio and exit status. A manifest that declares the world
        // without granting `[capabilities.cli]` is refused at link time,
        // naming the capability, before any store is created - not loaded and
        // half-allowed at run time.
        if declared.contains(&lca_ext_abi::World::Cli) && !manifest.cli {
            return Err(LoadError::Link(
                "the `cli` world's WASI command imports are refused: the manifest does \
                 not grant the `cli` capability. Add `[capabilities.cli]` with a `reason` \
                 to let `lca <extension>.<command>` run it with your terminal's arguments, \
                 input and output."
                    .to_string(),
            ));
        }
        // Gh #135: the session-control world's import can drive the active
        // session, so a manifest that declares the world without granting
        // `[capabilities.session-control]` is refused at link time, naming the
        // capability and the fix, before any store or instantiation.
        if declared.contains(&lca_ext_abi::World::SessionControl) && !manifest.session_control {
            return Err(LoadError::Link(
                "the `session-control` world is refused: the manifest does not grant the \
                 `session-control` capability. Add `[capabilities.session-control]` with a \
                 `reason` to let this extension submit prompts, abort turns, switch sessions, \
                 and read the session's model and context usage."
                    .to_string(),
            ));
        }
        // Gh #771: the browse world can load web pages and files from other
        // public sites, so a manifest that declares the world without granting
        // `[capabilities.browse]` is refused at link time, naming the fix.
        if declared.contains(&lca_ext_abi::World::Browse) && !manifest.browse {
            return Err(LoadError::Link(
                "the `browse` world is refused: the manifest does not grant the \
                 `browse` capability. Add `[capabilities.browse]` with a `reason` to let \
                 this extension open web pages you approve."
                    .to_string(),
            ));
        }
        // Gh #408: the autocomplete-trigger world can read the token typed after
        // its prefix and complete it, so a manifest that declares the world
        // without granting `[capabilities."autocomplete.trigger"]` is refused at
        // link time, naming the capability and how to grant it.
        if declared.contains(&lca_ext_abi::World::AutocompleteTrigger)
            && !manifest.autocomplete_trigger
        {
            return Err(LoadError::Link(
                "the `autocomplete-trigger` world is refused: the manifest does not grant \
                 the `autocomplete.trigger` capability. Add \
                 `[capabilities.\"autocomplete.trigger\"]` with a `reason` to let this \
                 extension complete prompt tokens when you type one of its trigger prefixes."
                    .to_string(),
            ));
        }
        // Gh #194: the live stream-guard world can stop a model stream and
        // queue a reminder into the next turn, so a manifest that declares the
        // world without granting `[capabilities.stream-guard]` is refused at
        // link time, naming the capability and how to grant it.
        if declared.contains(&lca_ext_abi::World::HooksStreamGuard) && !manifest.stream_guard {
            return Err(LoadError::Link(
                "the `hooks-stream-guard` world is refused: the manifest does not grant the \
                 `stream-guard` capability. Add `[capabilities.stream-guard]` with a \
                 `reason` to let this extension inspect the live model stream and cancel it \
                 with a corrective reminder when one of its rules matches."
                    .to_string(),
            ));
        }
        // Resource limits come from the manifest, clamped to the
        // host's maxima (flows.md); a manifest without `limits` gets
        // the host's own values (the hints are optional).
        let ceiling = self.ceiling.as_ref().unwrap_or(&self.limits);
        let effective_limits = match manifest.limits {
            Some(requested) => ExtensionLimits {
                memory_bytes: requested.memory_bytes.min(ceiling.memory_bytes),
                fuel_per_call: requested.fuel_per_call.min(ceiling.fuel_per_call),
                log_limit_bytes: self.limits.log_limit_bytes,
                cancel_grace: requested.cancel_grace.min(Duration::from_millis(2000)),
                on_crash: requested.on_crash,
                exclusive: requested.exclusive,
            },
            None => self.limits.clone(),
        };
        // Gh #170: resolve the declared `env` grant now, at load, so a bad
        // manifest fails before the first call and the values are a
        // load-time fact rather than something a guest can widen later.
        // A manifest with no `env` capability resolves to an empty map.
        let granted_env = match &self.env_vars {
            Some(vars) => env_grant::declared_env(manifest_text, vars)?,
            None => env_grant::declared_env_from_process(manifest_text)?,
        };
        let engine = build_engine()?;
        let component = match copy.and_then(|copy| copy.load(&engine)) {
            Some(component) => {
                lca_debug::wasm::event("load.copy", "hit");
                component
            }
            None => {
                lca_debug::wasm::event("load.copy", "miss");
                let component = compile_component(&engine, wasm)?;
                if let Some(copy) = copy {
                    copy.save(&engine, &component);
                }
                component
            }
        };
        let mut linker: HostLinker = Linker::new(&engine);
        // Gh #553: every `add_to_linker` below returns `Result` and reports a
        // duplicate definition - a programming error, but one that reached a
        // `panic = "abort"` in release builds. `LoadError::Link` already exists
        // for "linking failed", so a collision now fails this load only.
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|err| LoadError::Link(format!("wasi imports: {err}")))?;
        Tool::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
            .map_err(|err| LoadError::Link(format!("world imports: {err}")))?;
        // The compaction world always imports `completion`; like every
        // capability interface it links in a denied state until the
        // manifest declares it (FR-PERM-3), so this is unconditional
        // and the grant does the gating (`log` is already defined by
        // the tool world above). It must be defined before
        // `instantiate_pre` validates the component against the linker.
        lca_ext_abi::host::compaction::lca::host::completion::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("completion imports: {err}")))?;
        // Gh #407 §4.4: the `ui` world's ambient imports. Declared since the
        // world existed but never linked, so a guest that actually called
        // `request-redraw` could not load at all. Linked unconditionally,
        // like `completion` and `trust`: the manifest grant decides what the
        // guest may render, and the slot's emptiness decides whether a
        // redraw has a frame to reach.
        lca_ext_abi::host::ui::lca::host::ui::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("ui imports: {err}")))?;
        // Gh #634/gh #192 P3: the `trust` answer and one-line notice. The
        // `tool` world imports trust now (P3), so `Tool::add_to_linker` above
        // already defines the one `lca:host/trust@0.7.0` entry shared by the
        // tool, tool-catalog, command, hooks and context-transform worlds; the
        // interface is always granted (asking whether the workspace is trusted
        // is not a consent-gated act) and the notice is capped host-side.
        // Gh #354 (ADR-0052): the `session-turns` feed is imported by the
        // `command`, hooks, and (gh #192 P2) `tool` worlds. `Tool::add_to_linker`
        // above already defines the one `lca:host/session-turns@0.7.0` entry for
        // all of them, so adding the command world's copy again would register
        // the same interface twice; the interface is always granted, and the
        // bound is the engine's (`lca_tools::MAX_TURNS`).
        // Gh #4: the host clock, always granted like `log` (reading the clock
        // is not a consent-gated act). Imported by `hooks`, `hooks-message`
        // and `hooks-tool-result`; the hooks world's generated registration
        // defines the one `lca:host/clock@0.7.0` interface for all of them.
        lca_ext_abi::host::hooks::lca::host::clock::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("clock imports: {err}")))?;
        // Gh #135: the session-control import. Linked unconditionally in a
        // denied state until the manifest grants it (FR-PERM-3), so a guest
        // that imports it links and a call without the grant returns a recorded
        // `not-granted` error; the world-level link gate above is the narrow
        // refusal for a manifest that declares the opt-in world without it.
        lca_ext_abi::host::command::lca::host::session_control::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("session-control imports: {err}")))?;
        // Gh #771: the browse import. Linked unconditionally in a denied state
        // until the manifest grants `browse` (FR-PERM-3), so a guest that
        // imports it links and an ungranted call returns a recorded
        // `not-granted` error; the world-level link gate above refuses a
        // manifest that declares the world without the grant.
        lca_ext_abi::host::browse::lca::host::browse::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("browse imports: {err}")))?;
        // Gh #168: the screen/keys import. Linked unconditionally in a denied
        // state until the manifest grants `screen` (FR-PERM-3), so a guest
        // that imports it links and an ungranted call returns a recorded
        // `not-granted` error.
        lca_ext_abi::host::serve_http::lca::host::screen::add_to_linker::<_, HasSelf<_>>(
            &mut linker,
            |state| state,
        )
        .map_err(|err| LoadError::Link(format!("screen imports: {err}")))?;
        // The provider world's remaining imports link unconditionally, in a
        // denied state until the manifest declares them - the same rule the
        // compaction world's `completion` follows (FR-PERM-3). A component
        // that references them keeps them in its import section even when
        // the manifest declares only the tool world (the conformance probe
        // is exactly that), so the grant does the gating, not the linker.
        {
            use lca_ext_abi::host::provider::lca::host as provider_host;
            // `net` is NOT added here since gh #302: the `tool` world imports
            // it now, so `Tool::add_to_linker` above already defines it, and
            // adding the provider world's copy again is the same interface
            // name registered twice ("map entry `request` defined twice").
            // Both worlds' `net` interfaces are generated from the one
            // `wit/deps/lca-host/capabilities.wit`, so the tool-world entry
            // satisfies a provider-world import as well.
            provider_host::oauth::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| LoadError::Link(format!("oauth imports: {err}")))?;
            provider_host::credentials::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)
                .map_err(|err| LoadError::Link(format!("credentials imports: {err}")))?;
        }
        let declares_provider = declared.contains(&lca_ext_abi::World::Provider);
        let pre = linker
            .instantiate_pre(&component)
            .map_err(LoadError::link)?;
        let hooks_message = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-message",
            lca_ext_abi::host::hooks_message::HooksMessagePre::new,
        )?;
        let hooks_tool_call = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-tool-call",
            lca_ext_abi::host::hooks_tool_call::HooksToolCallPre::new,
        )?;
        let hooks_tool_result = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-tool-result",
            lca_ext_abi::host::hooks_tool_result::HooksToolResultPre::new,
        )?;
        let hooks_stream = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-stream",
            lca_ext_abi::host::hooks_stream::HooksStreamPre::new,
        )?;
        let hooks_stream_guard = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-stream-guard",
            lca_ext_abi::host::hooks_stream_guard::HooksStreamGuardPre::new,
        )?;
        let hooks_settle = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-settle",
            lca_ext_abi::host::hooks_settle::HooksSettlePre::new,
        )?;
        let hooks_compaction = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-compaction",
            lca_ext_abi::host::hooks_compaction::HooksCompactionPre::new,
        )?;
        let hooks_cache = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-cache",
            lca_ext_abi::host::hooks_cache::HooksCachePre::new,
        )?;
        let hooks_trust = Self::hooks_pre(
            &pre,
            &manifest.worlds,
            "hooks-trust",
            lca_ext_abi::host::hooks_trust::HooksTrustPre::new,
        )?;
        let tool = declared
            .contains(&lca_ext_abi::World::Tool)
            .then(|| ToolPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let tool_catalog = declared
            .contains(&lca_ext_abi::World::ToolCatalog)
            .then(|| {
                lca_ext_abi::host::tool_catalog::ToolCatalogPre::new(pre.clone())
                    .map_err(LoadError::link)
            })
            .transpose()?;
        let command = declared
            .contains(&lca_ext_abi::World::Command)
            .then(|| {
                lca_ext_abi::host::command::CommandPre::new(pre.clone()).map_err(LoadError::link)
            })
            .transpose()?;
        // Gh #171 slice 6: the `command-argv` export is optional at load. A
        // slice-1 command guest exports only `command-spec` and `invoke`, so
        // the companion world's pre is built only when the component actually
        // exports the interface (checked on the component type, not assumed).
        let command_argv = declared
            .contains(&lca_ext_abi::World::Command)
            .then(|| {
                component
                    .get_export_index(None, crate::tool_hooks::COMMAND_ARGV_EXPORT)
                    .map(|_| {
                        lca_ext_abi::host::command_argv_verb::CommandArgvVerbPre::new(pre.clone())
                            .map_err(LoadError::link)
                    })
                    .transpose()
            })
            .transpose()?
            .flatten();
        let cli = declared
            .contains(&lca_ext_abi::World::Cli)
            .then(|| lca_ext_abi::host::cli::CliPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        // Gh #171 slice 3: the `cli-spec` export is optional at load. A
        // slice-2 `cli` guest exports only `wasi:cli/run`, so the companion
        // world's pre is built only when the component actually exports the
        // interface (checked on the component type, not assumed).
        let cli_spec = declared
            .contains(&lca_ext_abi::World::Cli)
            .then(|| {
                component
                    .get_export_index(None, crate::cli::CLI_SPEC_EXPORT)
                    .map(|_| {
                        lca_ext_abi::host::cli_verb::CliVerbPre::new(pre.clone())
                            .map_err(LoadError::link)
                    })
                    .transpose()
            })
            .transpose()?
            .flatten();
        let provider = declares_provider
            .then(|| ProviderPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let hooks = declared
            .contains(&lca_ext_abi::World::Hooks)
            .then(|| lca_ext_abi::host::hooks::HooksPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let compaction = declared
            .contains(&lca_ext_abi::World::Compaction)
            .then(|| CompactionPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let context_transform = declared
            .contains(&lca_ext_abi::World::ContextTransform)
            .then(|| ContextTransformPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let serve_http = declared
            .contains(&lca_ext_abi::World::ServeHttp)
            .then(|| {
                lca_ext_abi::host::serve_http::ServeHttpPre::new(pre.clone())
                    .map_err(LoadError::link)
            })
            .transpose()?;
        let tool_renderer = declared
            .contains(&lca_ext_abi::World::ToolRenderer)
            .then(|| ToolRendererPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let editor_component = declared
            .contains(&lca_ext_abi::World::EditorComponent)
            .then(|| EditorComponentPre::new(pre.clone()).map_err(LoadError::link))
            .transpose()?;
        let autocomplete_trigger = declared
            .contains(&lca_ext_abi::World::AutocompleteTrigger)
            .then(|| {
                lca_ext_abi::host::autocomplete_trigger::AutocompleteTriggerPre::new(pre.clone())
                    .map_err(LoadError::link)
            })
            .transpose()?;
        let ui = declared
            .contains(&lca_ext_abi::World::Ui)
            .then(|| UiPre::new(pre).map_err(LoadError::link))
            .transpose()?;

        Ok(WasmExtension {
            inner: Arc::new(Inner {
                engine,
                name: manifest.name,
                worlds: manifest.worlds.clone(),
                tool,
                tool_catalog,
                command,
                command_argv,
                cli,
                cli_spec,
                hooks,
                provider,
                compaction,
                context_transform,
                ui,
                tool_renderer,
                editor_component,
                autocomplete_trigger,
                ui_host: self.ui_host.clone(),
                serve_http,
                ui_regions: manifest.ui_regions.clone(),
                tool_cards: manifest.tool_cards.clone(),
                tool_card_failures: Mutex::new(std::collections::HashSet::new()),
                editor_component_granted: manifest.editor_component,
                editor_component_failed: AtomicBool::new(false),
                declared_specs: Mutex::new(std::collections::HashMap::new()),
                manifest_text: manifest_text.to_string(),
                granted_env,
                gate: effective_limits.exclusive.then(exclusive::Gate::new),
                limits: effective_limits,
                memory_refused: Arc::new(AtomicBool::new(false)),
                crashes: Mutex::new(Vec::new()),
                enabled: Arc::new(AtomicBool::new(true)),
                in_flight: AtomicU64::new(0),
                last_fuel: AtomicU64::new(NO_CALL_YET),
                interrupt_traps: AtomicU64::new(0),
                turn_cancel: AtomicBool::new(false),
                scopes: LiveScopes::default(),
                epoch: AtomicU64::new(0),
                cache: Mutex::new(InstanceCache::default()),
                driver: driver::Driver::new(),
                logs: Arc::new(Mutex::new(Vec::new())),
                cap,
                dialogs: self.env.dialogs.clone(),
                trusted: trust_source(&self.env),
                notices: Arc::new(Mutex::new(NoticeLedger::default())),
                tools_view: Arc::new(Mutex::new(None)),
                hooks_message,
                hooks_tool_call,
                hooks_tool_result,
                hooks_stream,
                hooks_stream_guard,
                stream_guard_granted: manifest.stream_guard,
                hooks_settle,
                hooks_compaction,
                hooks_cache,
                hooks_trust,
            }),
        })
    }
}
