// Gh #85: the containerization guide and the explicit npm/Nix positions.
#[path = "85-containerization-guide.rs"]
mod containerization_guide;

#[path = "part0.rs"]
mod part0;

#[path = "part1.rs"]
mod part1;

#[path = "part2.rs"]
mod part2;

#[path = "part3.rs"]
mod part3;
// Gh #354: the session-turn feed's structural guard (the removed seam, no guest
// re-reading the log, the world's three imports, one install site).
#[path = "354-session-turn-feed.rs"]
mod session_turn_feed;
// Gh #353: the declared output schema's structural guard (no guest on the extras
// key, both crossings validate, both WIT records declare the field).
#[path = "353-declared-output-schema.rs"]
mod declared_output_schema;
// Gh #149: the typed vocabularies' structural guard (case names are the wire
// strings, no conversion defaults, no guest spells a role by hand).
#[path = "149-typed-wit-vocabularies.rs"]
mod typed_wit_vocabularies;
// Gh #190: the FR-CONC-1 row asserts the trap (handshake + receipt), not a clock.
#[path = "190-cancel-asserts-the-trap.rs"]
mod cancel_asserts_the_trap;
// Gh #414: the mutation configuration is the one the tool reads, its exclusions
// still name files (and say why), and the tier list is the issue's.
#[path = "414-mutation-baseline.rs"]
mod mutation_baseline;
// Gh #416: the PR gate's verdict semantics (a survivor fails, a timeout does
// not), the diff-scoped package set, and the tier inventory.
#[path = "416-mutation-gate.rs"]
mod mutation_gate;
// Gh #416 part two: the scheduled sweep's derived job list, the tier inventory,
// and the workflow that wires the gate and the sweep.
#[path = "416-mutation-sweep.rs"]
mod mutation_sweep;
// Gh #630: a rule's verb bounds the action kinds it admits (`read` stops
// approving writes and commands), across the store's own round trip.
#[path = "630-rule-verb-erasure.rs"]
mod rule_verb_erasure;
// Gh #630 slice 2: one trust state per project, the platform's own names and
// shapes at the gates, and the cross-process save.
#[path = "630-trust-and-platform-gates.rs"]
mod trust_and_platform_gates;
// A shared test double, kept at the crate root so every part can `crate::mid_turn_slash_dispatches_as_command`.
#[path = "mid-turn-slash-dispatches-as-command.rs"]
mod mid_turn_slash_dispatches_as_command;
// Gh #633 slice 1: one SSE parser for every provider (and the credential
// rotation rules it landed beside).
#[path = "633-one-sse-parser.rs"]
mod one_sse_parser;
// Gh #635 slice 1: every per-turn thing names its owner (cross-session prompt
// injection, the settle path's queue, and the host's write target).
#[path = "635-tab-ownership.rs"]
mod tab_ownership;
// Gh #636 slice 2: an auto-approved permission is recorded as one, and the
// launch's trust question is answered before anything opens.
#[path = "636-auto-approve-record.rs"]
mod auto_approve_record;
// Gh #637 slice 2: one login generation for every writer, and one owner for
// the compaction backend `/reload` replaces.
#[path = "637-login-generation.rs"]
mod login_generation;
// Gh #636 slice 3: the 25 overlay fields are one stack, and the shape guard
// that keeps a 26th from being added back.
#[path = "636-overlay-stack.rs"]
mod overlay_stack_shape;
// Gh #407 §4.4: a covered shrink must not emit ESC[0A - real terminals treat
// 0 as 1, moving the cursor one row up and painting the next composer frame
// one row high (a stale draft row on the pane).
#[path = "407-composer-shrink-move.rs"]
mod composer_shrink_move;
// The README's ABI line and ADR count drifted while the docs gate stayed green
// (2026-12-03, no issue): the rows that pin the current-state facts a reader
// meets first, read against the constant and the directory rather than a
// literal.
#[path = "docs-current-state-drift.rs"]
mod docs_current_state_drift;
// A shared test double, kept at the crate root so every part can `crate::doubles_275`.
#[path = "doubles_275.rs"]
mod doubles_275;
// Gh #380 gap 1: `@file` completed only at column 0.
#[path = "380-at-sign-completes-anywhere-a-word-starts.rs"]
mod at_sign_completes_anywhere_a_word_starts;
// Gh #366 gap 3: a split terminal reply is no longer typed into the prompt.
#[path = "366-split-reply-never-typed.rs"]
mod split_reply_never_typed;
// Gh #386 gap 1: the popup's ragged description column and missing provenance.
#[path = "386-autocomplete-column-and-provenance.rs"]
mod autocomplete_column_and_provenance;
// Gh #290: MCP OAuth sign-in and the untrusted metadata document.
#[path = "290-mcp-oauth-untrusted-metadata.rs"]
mod mcp_oauth_untrusted_metadata;
// Gh #304: a headerless `SKILL.md` lost its opening instruction lines.
#[path = "304-skill-headerless-body-loss.rs"]
mod skill_headerless_body_loss;
// Gh #333: a tab switch must not leave an overlay pinned over the next tab.
#[path = "333-overlays-close-on-tab-switch.rs"]
mod overlays_close_on_tab_switch;
// Gh #328: an expanded diff card must not print its result twice.
#[path = "328-diff-card-does-not-duplicate.rs"]
mod diff_card_does_not_duplicate;
// Gh #301: the reference ui extension must not leak a pty child or erase its panel.
#[path = "301-panel-screen-and-pty-leak.rs"]
mod panel_screen_and_pty_leak;
// Gh #578: a hook is deliverable only to an extension that declares its world.
#[path = "578-hooks-only-for-callers.rs"]
mod hooks_only_for_callers;
// Gh #325: the mermaid renderer must not leak, re-parse a repaint, or drop a label.
#[path = "325-mermaid-leak-and-asymmetric-label.rs"]
mod mermaid_leak_and_asymmetric_label;
// Gh #323: one cache policy, per-terminal Kitty state, checked console modes.
#[path = "323-engine-robustness.rs"]
mod engine_robustness;
// Gh #579: the crate-wide cache-policy guard that #323's engine-only version missed.
#[path = "579-one-cache-policy-crate-wide.rs"]
mod one_cache_policy_crate_wide;
// Gh #326: a narrow rail keeps its close button, and the ladder promises no Sixel.
#[path = "326-tabs-keep-close-and-no-sixel-claim.rs"]
mod tabs_keep_close_and_no_sixel_claim;
// Gh #267: `mcp.json` is written atomically, owner-only, and never truncated in place.
#[path = "267-mcp-json-write-atomic-and-owner-only.rs"]
mod mcp_json_write_atomic_and_owner_only;
// Gh #262: each resource flag names its own expectation in a failure message.
#[path = "262-per-flag-resource-copy.rs"]
mod per_flag_resource_copy;
// Gh #268: RPC honours `queue.follow_up_mode`, and the teardown is awaited not bridged.
#[path = "268-follow-up-mode-and-async-teardown.rs"]
mod follow_up_mode_and_async_teardown;
// Gh #381 gaps 1-2: a paste chip is one unit for every motion, wrap and delete path.
#[path = "381-chip-is-one-unit.rs"]
mod chip_is_one_unit;
// Gh #352: the reasoning block is a typed content case, and no guest uses the extras key.
#[path = "352-typed-reasoning-block.rs"]
mod typed_reasoning_block;
// Gh #581: the truncation is a typed stream case, and no guest smuggles it as a string.
#[path = "581-typed-truncated-event.rs"]
mod typed_truncated_event;
// Gh #617: every spawn that creates a process group arms the death-of-owner floor.
#[path = "617-every-group-spawn-arms-the-floor.rs"]
mod every_group_spawn_arms_the_floor;
// Gh #123: command specs carry typed completions and guests answer with ordered plans.
#[path = "123-typed-command-effects.rs"]
mod typed_command_effects;
// Gh #641: the residue of #624 - a parameterless tool runs, a cached turn
// reports its cost, and two thinking signatures both survive.
#[path = "gh641-residue-of-624.rs"]
mod gh641_residue_of_624;
// Gh #633 slice 3: one WASM provider adapter, and every provider's file is a declaration.
#[path = "633-one-adapter.rs"]
mod one_adapter;
// Gh #626 slice 2: the fork lifecycle and a turn's own error class.
#[path = "gh626b-fork-and-turn-state.rs"]
mod gh626b_fork_and_turn_state;
// Gh #194: live mid-stream interception for stream-guard (TTSR).
#[path = "194-live-stream-guard.rs"]
mod live_stream_guard;

/// Every implementation file a module is spread across, as
/// `(path, source)` pairs in declaration order.
///
/// Gh #574 split `lca-ui`'s near-ceiling files along their own seams, and gh #543
/// does the same for `lca-cli`; a structural guard that reads one **filename**
/// stops seeing the code it guards as soon as that code moves - and if it greps
/// for one line, it may pass *vacuously* instead of failing. Guards therefore
/// read the *module*: this walks the module file's own `mod` declarations
/// (skipping `#[cfg(test)]` ones) and reads each child it finds, recursively,
/// honouring `#[path = "…"]`. Generic over crate on purpose - the walk is
/// ordinary `mod` syntax, so `crates/lca-cli/src/tui/mod.rs` serves as well as
/// `crates/lca-ui/src/chat.rs`.
///
/// The pairs carry their path so a failure message can still name the file the
/// offending line is in.
pub fn module_sources(module_rel: &str) -> Vec<(String, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    collect_sources(root, module_rel, &mut out);
    assert!(!out.is_empty(), "{module_rel} does not exist");
    out
}

/// The concatenated source of a module's implementation files (see
/// [`module_sources`]). Use this when a guard greps for one line and the
/// line's file is an implementation detail the ceiling split may change.
pub fn module_text(module_rel: &str) -> String {
    module_sources(module_rel)
        .into_iter()
        .map(|(_, text)| text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strip `//`-prefixed comment lines so a rule *named in prose* cannot satisfy a
/// guard meant to check code.
///
/// Three rows needed it once `module_sources` learned to follow `pub(crate) mod`
/// (gh #551): a walk that reaches one more file also reaches its comments, and an
/// absence check over prose reads like health.
pub fn code_lines(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The concatenation of several roots, for a guard whose partition the module
/// walk cannot know: `chat_keys.rs`'s picker arms moved to a sibling declared
/// from the crate root, not from `chat_keys.rs`, so no single root reaches both.
/// The same applies to `lca-cli` files that have no submodules but gain one
/// (`ext.rs` becomes `ext/mod.rs` with `install`/`manage` beside it).
pub fn text_of(roots: &[&str]) -> String {
    roots
        .iter()
        .map(|root| module_text(root))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every provider extension's WASM guest module, as `(extension, path, text)`.
///
/// Gh #633 slice 3: a provider's guest is a **declaration** now
/// (`lca_subscription::wasm_provider_guest!`), so a row that guards an event mapping has two
/// halves to check - the one macro that owns the mapping, and the fact that every
/// provider goes through it. This walks the extensions that ship a
/// `src/wasm_mode.rs` or `src/wasm_provider.rs` and returns it, with its path
/// normalised to `/` so a Windows run matches the same literals.
pub fn provider_guest_modules() -> Vec<(String, String, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(root.join("extensions"))
        .expect("extensions/")
        .flatten()
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    let mut out = Vec::new();
    for dir in dirs {
        for name in ["src/wasm_mode.rs", "src/wasm_provider.rs"] {
            let path = dir.join(name);
            if !path.is_file() {
                continue;
            }
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            let extension = dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string()
                .replace('\\', "/");
            out.push((extension, rel, text));
        }
    }
    out
}

/// The macro a provider's guest declaration invokes, if it invokes one.
///
/// Gh #633 slice 3's seam: `wasm_provider_guest!` is **the one adapter**, for all
/// ten providers - the Responses specialisation that `codex` and `grok` shared was
/// folded into it, so there is one macro and one mapping. A guest file that does
/// not invoke it is a private adapter - the shape that produced the seventh copy -
/// and the scan row that owns this question lives in `633-one-adapter.rs`.
pub fn guest_macro_in(text: &str) -> Option<&'static str> {
    text.contains("wasm_provider_guest!")
        .then_some("wasm_provider_guest!")
}

/// The text after `mod ` in a module declaration, whatever its visibility.
///
/// `mod x;` → `x;`, `pub mod x;` → `x;`, `pub(crate) mod x;` → `x;`,
/// `pub(in some::path) mod x;` → `x;`. Returns `None` for anything else.
fn strip_mod_declaration(line: &str) -> Option<&str> {
    let mut rest = line;
    loop {
        match rest.strip_prefix("pub ") {
            Some(tail) => rest = tail,
            None => {
                // `pub(crate) `, `pub(super) `, `pub(self) `, `pub(in path) `.
                let Some(after_pub) = rest.strip_prefix("pub(") else {
                    break;
                };
                let close = after_pub.find(')')?;
                rest = after_pub[close + 1..].trim_start();
            }
        }
    }
    rest.strip_prefix("mod ")
}

fn collect_sources(root: &std::path::Path, rel: &str, out: &mut Vec<(String, String)>) {
    let path = root.join(rel);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) => panic!("read {}: {err}", path.display()),
    };
    out.push((rel.to_string(), text.clone()));

    // Where this file's children live: a `mod.rs` owns its directory, a plain
    // `name.rs` owns the sibling directory `name/`.
    let parent = std::path::Path::new(rel)
        .parent()
        .map(|dir| dir.to_string_lossy().to_string())
        .unwrap_or_default();
    let stem = std::path::Path::new(rel)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let child_dir = if stem == "mod" || stem == "lib" {
        parent.clone()
    } else {
        format!("{parent}/{stem}")
    };

    let mut pending_path: Option<String> = None;
    let mut gated = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#[cfg(test)]") {
            gated = true;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#[path = \"") {
            pending_path = rest.strip_suffix("\"]").map(|s| s.to_string());
            continue;
        }
        // Any other attribute keeps the state it is in; any real statement
        // resets it, so a `#[cfg(test)]` further up never gates a later `mod`.
        // Visibility is irrelevant to the walk: `pub mod x;`, `pub(crate) mod x;`,
        // `pub(super) mod x;`, `pub(in path) mod x;` and bare `mod x;` all name a
        // file. Only the bare form was accepted until gh #551's row found that
        // `pub mod dispatch;` made the walk stop at the declaring file - a guard
        // reading that module saw one fragment and passed vacuously.
        let Some(rest) = strip_mod_declaration(trimmed) else {
            if !trimmed.starts_with('#') && !trimmed.is_empty() {
                pending_path = None;
                gated = false;
            }
            continue;
        };
        // An inline `mod name { … }` has no file of its own.
        let Some(name) = rest.strip_suffix(';') else {
            pending_path = None;
            gated = false;
            continue;
        };
        let skip = gated;
        gated = false;
        let attribute = pending_path.take();
        if skip {
            continue;
        }
        let child = match attribute {
            // `#[path]` is relative to the directory the declaring file *is in*
            // (`std::path::Path::parent`), not to the module's own subdirectory.
            // For a `mod.rs` the two coincide; for a plain `name.rs` they do not,
            // which gh #552 found when `tests/provider.rs` grew `#[path]`
            // siblings in `tests/provider/`.
            Some(path) => format!("{parent}/{path}"),
            None => {
                let candidates = [
                    format!("{child_dir}/{name}.rs"),
                    format!("{child_dir}/{name}/mod.rs"),
                ];
                match candidates
                    .iter()
                    .find(|candidate| root.join(candidate).exists())
                {
                    Some(found) => found.clone(),
                    None => continue,
                }
            }
        };
        collect_sources(root, &child, out);
    }
}

// Gh #650: the single flight is keyed by the credential (provider plus a
// fingerprint of the token being refreshed), not the provider alone, so two
// logins in one process never join each other's outcome.
#[path = "650-single-flight-key-is-the-credential.rs"]
mod single_flight_key_is_the_credential;
// Gh #667 + gh #676: one stable branch-local turn identity for checkpoints and
// restore, and retention refusal by name instead of the session-start baseline.
#[path = "667-676-turn-identity-and-retention.rs"]
mod turn_identity_and_retention;

// Gh #668 + #669 + #679: live reload/settings apply recomposes tools, provider,
// command tables, skill loadout and the live display-config cell.
#[path = "668-669-679-live-reload-and-settings.rs"]
mod live_reload_and_settings;

// Gh #661 + #672 + #678 + #674 + #670: per-tab session ownership: turn-scoped
// identity for hooks/ui-state/model changes, fleet per tab, and one switch guard.
#[path = "661-670-672-674-678-tab-ownership.rs"]
mod tab_ownership_661;

// Gh #666: a compacted plan-mode session keeps its badge/HUD/choice across tab
// switches and close-tab landings via the shared audit-view hydration seam.
#[path = "666-tab-switch-plan-mode.rs"]
mod tab_switch_plan_mode_666;

// Gh #671: `/rename` and `/name` refresh the active tab title from the host
// listing immediately, sharing the inline-rename path.
#[path = "671-rename-tab-title.rs"]
mod rename_tab_title_671;

// Gh #675: a --no-session exit prints no resume hint; the volatile owner gates
// both the CLI exit hint and the fullscreen hint before any path is built.
#[path = "675-no-session-exit-hint.rs"]
mod no_session_exit_hint_675;

// Gh #680: `--no-session` export writes to cwd, import refuses by name, and
// volatile fork/clone/jump notices say the new session is run-only.
#[path = "680-no-session-export-import.rs"]
mod no_session_export_import_680;

// Gh #662: a persona tool loadout gates built-ins and extension tools through
// the shared ActiveSet selection path, never extension enablement.
#[path = "662-persona-tool-loadout.rs"]
mod persona_tool_loadout_662;

// Gh #663: delegated workers inherit the parent's run-scoped policy across the
// process boundary; role presets still win and a volatile parent refuses.
#[path = "663-delegate-policy.rs"]
mod delegate_policy_663;

// Gh #746: a publish run is on its release tag, and finished files stay.
#[path = "746-publish-builds-the-tag.rs"]
mod publish_builds_the_tag_746;

// Gh #749: a published extension version never changes its content.
#[path = "749-version-tags-do-not-move.rs"]
mod version_tags_do_not_move_749;

// Gh #748: a run that ships nothing cannot cancel an unstable release.
#[path = "748-unstable-is-not-cancelled.rs"]
mod unstable_is_not_cancelled_748;

// Gh #747: a release is public only when it is complete, and its binaries are the checked ones.
#[path = "747-release-pipeline.rs"]
mod release_pipeline_747;

// Gh #753: the timing gate builds and runs only the timing file, in two steps.
#[path = "753-timing-gate-by-file.rs"]
mod timing_gate_by_file_753;

// Gh #754: checks fail when the thing they check is broken.
#[path = "754-checks-that-check.rs"]
mod checks_that_check_754;

// Gh #682: the web target is in development, and its four ids stay deferred.
#[path = "682-web-target-status.rs"]
mod web_target_status_682;

// Gh #684: the wasm-safe workspace dependency base, proptest features, and the web-check gate.
#[path = "684-native-deps-and-web-check.rs"]
mod native_deps_and_web_check_684;

// Gh #685: no production std calls that trap on wasm, lockless grant saves,
// the wasip2 test runner, and the clippy guard.
#[path = "685-wasm-traps-and-lockless-saves.rs"]
mod wasm_traps_and_lockless_saves_685;

// Gh #687: unsupported backends on wasm, the early refusal, HostOps and the
// no-runner rule that hides shell/delegate, and the clipboard move.
#[path = "687-unsupported-surfaces-and-no-runner.rs"]
mod unsupported_surfaces_and_no_runner_687;

// Gh #688: one place that knows how to wait, the single-thread executor, the
// moved call sites, and the wasip2 turn.
#[path = "688-single-thread-turn-runtime.rs"]
mod single_thread_turn_runtime_688;

// Gh #689: the headless event envelope lives in lca-protocol and the sink
// delegates every row to it.
#[path = "689-headless-envelope-moved.rs"]
mod headless_envelope_moved_689;
// Gh #571 second half: public `lca-tools` functions return typed errors, not text.
#[path = "571-typed-tool-errors.rs"]
mod typed_tool_errors;

// Gh #392: edit/write previews precede permission; a match error asks nothing.
#[path = "392-preview-before-permission.rs"]
mod preview_before_permission_392;

// Gh #785: grep keeps the matches of the file in which it reaches the limit.
#[path = "785-grep-limit-keeps-matches.rs"]
mod grep_limit_keeps_matches_785;

// Gh #791: deleting a symbolic link removes the link itself, never its target.
#[path = "791-delete-removes-the-link.rs"]
mod delete_removes_the_link_791;

// Gh #786: ACP waits for configured MCP servers and permission requests wait for the session id.
#[path = "786-acp-offers-mcp-tools.rs"]
mod acp_offers_mcp_tools_786;

// Gh #787: a blank other than space, tab and newline makes the shell check ask.
#[path = "787-blanks-the-shell-does-not-know.rs"]
mod blanks_the_shell_does_not_know_787;

// Gh #788: later commands are checked in every folder a cd can reach.
#[path = "788-later-commands-follow-cd.rs"]
mod later_commands_follow_cd_788;

// Gh #789: PowerShell and cmd path spellings cannot hide an outside path.
#[path = "789-windows-path-spellings.rs"]
mod windows_path_spellings_789;

// Gh #790: second spellings of refused forms review.
#[path = "790-second-spellings-review.rs"]
mod second_spellings_review_790;

// Gh #792: dot-leading patterns a POSIX shell could expand to `..` review.
#[path = "792-dot-patterns-review.rs"]
mod dot_patterns_review_792;
