# Backlog state — the 2026-12-14 inventory

Produced **2026-12-14** from `36c3e366` by the worker dispatched on
`LCA-PROMPT-W-AUDIT-20261214-0435.md`. It is a working document: the next briefs
aim at the `absent`/`partial` rows, and this file is kept current as items land
(update the row, not the narrative).

## How to read it, and how it was made

Three slices in a row (#395, #407, #397) found their issue text describing work
that had already landed, so this cycle checked every named behaviour against the
tree instead of the issue. For each row:

- **state** is `done` (a test proves it), `partial` (the code path exists but a
  named behaviour or its proof is missing), or `absent` (no path).
- **evidence** is a test name where one exists — a doc sentence or a commit
  subject is never enough; a code path (`file.rs`, a function) is the fallback
  and is why a row is `partial` rather than `done` when no test names it.
- **what is left** is the file or surface that would have to change.

Issue file:line references were not trusted; every one checked this week had
moved. Nothing was built in this cycle (gh #660 also forbids a mutation sweep).

## #159 — tool-result credential redaction and one shared pattern engine (2026-12-24)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| A tool result carrying a credential persists masked in `log.jsonl` (`OPENAI_API_KEY=sk-proj-...` → `OPENAI_API_KEY=<redacted>`, surrounding text/keys intact), and the live event, persistence, and replay all read one redacted truth; only `tool-result` payloads are rewritten, user/assistant/other records are outside the boundary; spill sidecars are masked too | done | `a_tool_result_carrying_a_key_persists_masked_in_the_session_log` (`lca-core`/`regressions`), `a_turn_persists_a_redacted_tool_result_and_replays_it_masked`, `user_and_assistant_messages_are_outside_the_tool_result_redaction_boundary` (`lca-core`), `spilled_full_output_is_redacted_before_it_is_written` (`lca-tools`) | Named not this slice: redacting user/assistant messages, retroactive rewrite of old logs, a new capability/extension hook |
| JSON and HTML exports apply the same redaction to raw old logs and are idempotent on already-redacted logs; audit-only records are still stripped by default and audit exports still mask tool results | done | `the_export_redacts_tool_results_and_matches_the_log` (`lca-session`/`regressions`), `exports_redact_tool_results_and_strip_audit_records_idempotently`, `direct_html_rendering_redacts_tool_result_text` (`lca-session`) | — |
| One shared pattern engine in `lca-debug::secret` owns both modes (key-name assignments/PEM and the `/bug` families) with a 1 MiB bound, idempotence, and linear scanning; `/bug`, debug redaction, and session write/export all call it | done | `redaction_is_idempotent_and_bounded`, `non_credential_hashes_and_counters_are_not_masked`, `the_shared_pattern_engine_is_the_one_source_for_bug_debug_and_session_redaction` (`lca-debug`/`regressions`), `every_credential_family_is_scrubbed` (gh #411), `#343` debug rows | — |

## #673 / #677 — offline propagation and untrusted `.lca` readers (2026-12-24)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `--offline`/`LCA_OFFLINE=1` reaches `lca update` (refuses before any request with exit 2 and actionable copy) and the TUI `/extensions` hub (cache-only fetch, warm rows marked stale, cold installed-only notice, remote install refused before resolve/grants/tree; online unchanged; local-path `ext install` allowed) | done | `offline_update_and_hub_perform_no_network_and_refuse_remote_installs` (`lca-cli` e2e + `regressions`), `offline_update_refuses_every_plan_before_any_request`, `offline_fetch_is_cache_only_with_a_cold_cache`, `offline_fetch_serves_cached_rows_marked_stale`, `online_fetch_still_uses_the_catalog_url` (`lca-cli`); `e2e_673_offline` real-tmux hub receipt | — |
| An untrusted project's `.lca/extensions.toml` is never opened or applied to packaged skills (global rules apply in both states); `/config` Project scope ignores project overrides, refuses Project writes naming `/trust`, and Global toggles still work; mid-session `/trust` applies and revocation reverts | done | `an_untrusted_project_extensions_toml_is_never_read_and_its_rules_do_not_apply`, `the_config_manager_ignores_untrusted_project_rules_and_refuses_project_writes` (`lca-cli`/`regressions`); `an_untrusted_project_extensions_toml_never_hides_a_packaged_skill`, `the_config_manager_ignores_untrusted_project_rules_and_refuses_project_toggles`, `a_mid_session_trust_toggles_the_project_selection_rule_and_revocation_reverts_it` (`lca-cli` e2e) | — |
| An untrusted project's `.lca/prompts` is never read (`/` completion, `/help`, expansion omit it; global templates work) and appears after `/trust` overriding user templates | done | `an_untrusted_project_prompts_directory_is_not_read_and_appears_after_trust` (`lca-tools`/`regressions`), `an_untrusted_project_prompt_template_is_ignored_until_trusted` (`lca-tools`), `an_untrusted_project_prompt_template_appears_only_after_trust` (`lca-cli` e2e) | — |

## #666 / #671 / #675 / #680 — tab restore, rename title, volatile honesty (2026-12-23)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| A compacted plan-mode session keeps its badge, HUD rows, phase and execute-choice across tab switches and close-tab landings, restored from the audit view with no new record (#666) | done | `a_compacted_plan_mode_session_keeps_its_plan_state_across_a_tab_switch` (`lca-ui`/`regressions`, real tmux `e2e_plan_tab_switch_666`), `an_uncompacted_tab_switch_keeps_its_display_derived_plan`; shared `Chat::restore_session_plan` used by startup, `/resume` and tab entry | — |
| `/rename` and `/name` refresh the active tab title immediately while other tabs keep theirs, sharing the `/resume` `Ctrl+R` refresh rule (#671) | done | `renaming_the_active_session_updates_the_tab_bar_title_immediately` (`lca-ui`/`regressions`, real tmux `e2e_rename_tab_671`), `a_refused_or_untitled_rename_keeps_the_existing_tab_title`; shared `Chat::refresh_tab_title` | — |
| A `--no-session` run prints no resume hint on `/exit`, `Ctrl+C`, `Ctrl+D` or the fullscreen exit, and deletes its volatile temp root; persistent runs still print the hint (#675) | done | `a_no_session_exit_prints_no_resume_hint`, `a_no_session_ctrl_c_exit_prints_no_resume_hint`, `a_no_session_ctrl_d_exit_prints_no_resume_hint`, `a_no_session_fullscreen_exit_prints_no_resume_hint` (`lca-cli` e2e), `a_no_session_exit_prints_no_resume_hint` (`regressions`), `a_volatile_run_names_no_session_for_the_exit_hint` (`lca-cli`) | — |
| In a `--no-session` run `/export` writes durable `export.json`/`export.html` in the working directory and names those paths, `/import` refuses by name creating nothing, and `/fork`/`/clone`/`/jump` notices say run-only; `/bug` already writes cwd (#680) | done | `a_no_session_export_writes_a_durable_file_and_names_its_real_path`, `a_no_session_import_is_honest_about_what_survives_exit` (`lca-cli` e2e + `regressions`), `a_no_session_fork_clone_and_jump_notices_say_run_only` (`regressions`), `SessionStore::export_to`/`export_html_to`; persistent export/import rows stay unchanged | JSON exports of image-bearing volatile sessions still reference the session sidecar paths (same `--output` caveat), named as a documented limit rather than copied |

## #662 / #663 — persona tool loadout and delegated run-scoped policy (2026-12-23)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `/persona` tool loadouts use the shared ActiveSet gate: built-ins and extension tools filtered individually, aliases canonicalized, `[]` declares no tools, extensions stay enabled (commands/hooks/providers untouched), the next prompt refreshes and `/reload` keeps the loadout; invalid bundles stay atomic (#412) | done | `a_persona_tool_loadout_gates_builtin_tools_and_extension_tools_without_disabling_extensions` (`lca-cli` e2e + `regressions`), `a_persona_tool_loadout_applies_the_active_set_without_disabling_extensions` (`regressions`), `the_shared_builder_carries_every_run_scoped_flag_and_effective_yolo` (`lca-cli`), shared `select_tool_allowlist`/`apply_tool_selection_to_registry` and `Ui.tool_loadout` reload reapply | parent tool flags are intentionally not propagated to a worker: the child's role `--tools` owns its tool scope |
| Delegated workers inherit the parent's run-scoped policy through one shared `delegate_policy` builder and explicit child flags (`--yolo`, `-a`/`--no-approve`, `--offline`, `--no-mcp`, resource paths/switches, `--allow-host`, prompt/model flags); a yolo/trusted parent's worker completes permission-gated tools, untrusted/`--no-approve` still denies, `--allow-host` crosses, `--no-session` refuses honestly leaving no worker session, and role presets still win (#663) | done | `a_delegated_worker_inherits_the_parents_run_scoped_policy`, `a_role_preset_still_wins_under_a_yolo_parent` (`lca-cli` e2e + `regressions`), `a_no_session_parent_refuses_delegation_before_spawning_a_worker` (`regressions`); `DelegatePolicy` in `SessionEnv`/`AgentConfig`, `child_command` builder in `lca-tools` | parent `--tools`/`--exclude-tools` selection is not forwarded; role presets remain the child's tool contract (worker uses the default full set) |

## #661 / #672 / #678 / #674 / #670 — per-tab session ownership (2026-12-23)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| A background turn's owner session is explicit for extension hooks, revert checkpoints, `ui-state`, and `session-control.get-session-info`; visible-tab commands restore the owner binding and never redirect in-flight writes (#661) | done | `a_background_turns_revert_checkpoint_lands_on_its_own_tab_after_a_tab_switch` (`lca-cli` e2e real revert; `regressions`), `a_command_in_the_visible_tab_does_not_retarget_a_background_turns_hooks_or_ui_state`, `a_turn_scoped_ui_state_write_lands_in_the_pinned_session_not_the_visible_cell`, `a_scoped_hook_reports_the_pinned_session_and_queues_targeted_actions` | — (a refused post-turn checkpoint now also sends a user-visible `ui-dialogs.notify` error; the context split prevents the split-key failure) |
| `Ctrl+P`/`Ctrl+Shift+P` cycles the visible tab's model and records `model-change`/`meta.model` in that tab's log only (#672) | done | `cycling_the_model_in_the_visible_tab_records_the_change_in_the_visible_tabs_session_log` (`lca-cli` e2e + `lca-ui`/`regressions`) | — |
| Delegate fleets are per-tab; switching tabs mid-delegate keeps rows/events and a completed worker reports its real Completed status, summary, turns, usage and session id; chained fleets continue (#674) | done | `switching_tabs_mid_delegate_keeps_the_fleet_and_a_completed_worker_reports_success`, `a_chained_delegate_continues_across_a_tab_switch_and_reports_both_completed` (`lca-cli` e2e), `switching_tabs_mid_delegate_keeps_the_fleet_and_a_completed_worker_reports_success` (`lca-ui`, `regressions`), `a_completed_worker_keeps_its_real_outcome_after_its_fleet_row_is_cleared` (`lca-tools`) | — |
| One per-tab switch/ownership guard: idle visible tab can fork/clone/jump/resume/branch/close while a background turn runs; owning tab refuses before creating hooks; created artifacts always announced with title/id and reach path (#678, #670) | done | `an_idle_visible_tab_can_fork_clone_jump_and_resume_while_a_background_turn_runs`, `the_owning_tab_refuses_fork_clone_jump_resume_without_creating_a_hidden_session`, `ctrl_w_closes_an_idle_active_tab_while_another_tab_runs_and_refuses_the_running_tabs_own_close` (`lca-ui`, `regressions`), `an_idle_visible_tab_can_clone_and_close_while_a_background_turn_runs` (`lca-cli` e2e) | `/resume` selection from the owning tab still opens the picker and refuses on Enter; opening a new tab mid-turn remains refused by design |

## #668 / #669 / #679 — one live reload/settings apply (2026-12-23)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `/reload` keeps the run-scoped tool selection (`--tools`, `--exclude-tools`, `--no-builtin-tools`, `--no-tools`) and re-resolves the configured provider/model against the fresh registry/config, rebuilding the live adapter, name, label, identity, agent config and compaction backend (zero-model state with recovery hint when the provider is absent or does not offer the current model) | done | `a_reload_keeps_the_run_scoped_tool_selection_excluded_tools_stay_refused`, `a_reload_rebuilds_the_provider_adapter_and_name_from_the_new_config` (`lca-cli` e2e); `reload_recomposes_tool_selection_provider_and_identity` (`regressions`); `resolve_provider`/`reload_model_choice` in `crates/lca-cli/src/tui/cells.rs` | `--model` is a run-start override, not re-applied as a CLI flag on reload; provider-world extensions still need one `/reload` after install/enable to bind their adapter |
| Chat's `slash_commands`, `dialog_commands`, `command_completions`, autocomplete provider, `/help`/`/`/dispatch, and the next turn's skill roots/system prompt follow every registry or config change (`/reload`, `/ext`, hub install, `/config`) | done | `a_reload_refreshes_extension_slash_commands_completions_and_skill_loadouts`, `config_toggling_a_skill_changes_the_next_turns_loadout_live` (`lca-cli` e2e); `registry_and_config_changes_refresh_live_commands_and_agent_config` (`regressions`) | extension autocomplete-trigger discovery still samples enabled triggers when `UiOptions` is built; config schema changes and provider-world hot-swap are named not this slice |
| Every `/settings` display tunable updates the live merged-config cell on a successful write, so the row, file and running UI agree on the next tick without `/reload` (autocomplete cap, editor padding, output margin, spinner frames, images/progress/title/notification/clear-on-shrink, hardware cursor, code-block border, mermaid, quiet startup) | done | `every_display_tunable_takes_effect_live_without_a_reload` (`lca-cli` e2e); `the_live_config_cell_refreshes_every_display_tunable`, `flags_and_yolo_precedence_survive_a_settings_refresh`, `a_failed_refresh_leaves_the_live_cell_unchanged`, `a_failed_display_tunable_write_says_nothing_changed` (`lca-cli`/`lca-ui`); `settings_writes_refresh_the_live_config_cell_and_tuning` (`regressions`) | `ui.color` and `shell.tool` remain startup-resolved and say `applies to the next session`; a failed display write leaves the cell untouched and reports `nothing changed` |

## #664 / #665 — serve-http live activation and open-tab namespaces (2026-12-23)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Mid-session install/enable of a `serve-http` extension binds the listener (or joins the running one), prints the URL notice once, and makes the extension's tools/commands live without `/reload` | done | `enabling_or_installing_a_serve_http_extension_mid_session_starts_the_listener_and_prints_the_url_once`, `disabling_a_serve_http_extension_404s_every_route_and_reenabling_restores_them`, `installing_a_non_serve_extension_mid_session_makes_its_tools_live_and_flips_the_hub_row` (`lca-cli` e2e); `reconcile_starts_the_listener_once_and_keeps_its_token_across_mount_changes`, `reconcile_bind_failure_degrades_once_then_recovers`, `an_enabled_second_handle_joins_the_live_table_without_a_rebind` (`lca-cli`); `a_second_serve_http_extension_joins_the_running_listener_without_a_second_port`, `a_bind_failure_mid_session_names_unavailability_and_prints_no_stale_url` (`regressions`) | provider-world extensions still hint `run /reload` because the live provider adapter is bound at startup, and that reload now rebuilds the adapter; listener stays bound inert (all routes 404) when every `serve-http` mount is disabled |
| Every open tab's session id is mounted; switching tabs keeps the mirror route alive and the frame follows the visible screen; closing a tab retires only its namespace | done | `a_mirror_route_for_an_open_tab_survives_a_tab_switch_and_shows_the_visible_screen`, `a_closed_tabs_namespace_returns_404_and_an_open_tabs_keeps_working` (`lca-cli` e2e), `a_mirror_route_for_an_open_tab_survives_a_tab_switch_and_shows_the_visible_screen`, `a_closed_tabs_namespace_returns_404_and_an_open_tabs_keeps_working`, `disabling_a_serve_http_extension_404s_every_route_and_reenabling_restores_them` (`regressions`), `tabs_sync_the_shared_open_session_set` (`lca-ui`) | — (the hub and `/ext` manager key handlers also consume their keys instead of leaking text/Enter to the composer) |

## #369 — OSC 9;4 progress keepalive, unified working/blocked status, ExternalEditor restore, opt-in ambient signals

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `OSC 9;4;3` keepalive: 1000 ms cadence, stops on clear/stop, no new thread | done | `progress_keepalive_reemits_active_every_second_and_stops_when_cleared`, `the_keepalive_re_emits_while_progress_is_active`, `the_keepalive_is_silent_once_progress_stops` (`lca-tui`); `ProgressKeepalive` in `crates/lca-tui/src/engine/terminal.rs` | — |
| Unified working: turn, background `/compact`, `!`/`!!` shell drive badge and progress; compaction settle is `done`/`error` | done | `compaction_and_shell_runs_report_working_and_drive_progress`, `a_finished_compaction_settles_the_badge_to_done_or_error` (`lca-ui`) | — |
| `world_blocked` includes install consent | done | `an_install_consent_modal_reports_blocked` (`lca-ui`), `every_blocked_modal_has_a_reader` | — |
| External editor handoff re-emits the live badge | done | `returning_from_external_editor_reemits_the_badge_state` (`lca-ui`) | — |
| Opt-in title spinner and completion notifications (OSC 777/99/9, tmux DCS wrap), privacy-safe, default off | done | `ambient_title_and_notifications_default_off_and_carry_no_conversation_text` (`lca-ui`), `a_notification_under_tmux_is_dcs_wrapped_with_doubled_escapes`, `a_completion_notification_picks_osc_by_terminal` (`lca-tui`), `ambient_signals_default_off_and_are_reachable_from_settings` (`lca-cli`), `osc_7501_payload_still_carries_only_state_and_app` (`lca-tui`) | — |

## #194 — live mid-stream interception for `stream-guard` (TTSR)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `hooks-stream-guard` world + `stream-guard` capability; ungranted manifest refused at link time by name; rules load behind the project-trust gate | done | `an_extension_without_the_grant_cannot_intercept_a_live_stream` (`lca-ext-host`), `the_stream_guard_capability_is_in_the_schema_and_has_a_consent_line` (`lca-registry`), `the_stateless_tail_scan_respects_the_dropped_front` (`stream-guard`), `the_live_stream_guard_is_a_separate_world_consumed_before_painting` (`regressions`); `wit/world-hooks-stream-guard.wit`, `crates/lca-ext-host/src/load.rs` | — |
| Matching text delta cancels the stream before the turn completes; split patterns catch in the bounded tail; clean and zero-guard streams unaffected | done | `a_streaming_delta_matching_a_rule_cancels_the_stream_before_the_turn_completes`, `a_pattern_split_across_two_deltas_is_caught_by_the_sliding_window`, `a_clean_stream_triggers_no_rule_and_completes_normally` (`lca-core`), `a_rule_in_an_untrusted_project_is_not_active_while_private_rules_are` (`lca-core`) | — |
| Trip emits a visible notice naming the rule id/reminder plus the extension record, keeps partial text, queues the reminder as a follow-up and the next request carries it | done | `a_tripped_rule_emits_a_notice_naming_the_rule_id_and_the_turn_shows_its_partial_text`, `the_tripped_rules_reminder_is_queued_as_a_follow_up_and_reaches_the_next_request` (`lca-core`), `a_stream_guard_follow_up_in_the_shared_queue_is_salvaged_for_the_next_turn` (`lca-ui`) | — |
| Fail-open bounded guard: error/timeout/slow guard skipped with one notice, stream continues; the interface and RPC salvage the queued follow-up | done | `a_failing_or_slow_guard_never_stalls_or_corrupts_the_stream` (`lca-core`), `crates/lca-core/src/turn/stream/guard.rs`, `crates/lca-ui/src/run_turns.rs`, `crates/lca-cli/src/rpc.rs` | rule hot-reload and multiple-guard conflict policy beyond first-trip-wins are named not-this-slice |

## #388 — editor-border status × overflow, states, key precedence, `$EDITOR`

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Border status and `↑ N more` share one width-exact row, staged degradation, cells measured | done | `a_long_prompt_and_a_turn_share_one_border_row_across_widths`, `the_degradation_order_is_status_then_spinner_then_bare`, `a_long_status_and_a_badge_never_overlap_at_any_width`, `every_width_decision_measures_cells_not_bytes`; `tests/regressions/388-status-badge-coexistence.rs` | — |
| Retry names HTTP reason + attempt + live countdown + interrupt key; Compacting names manual/threshold/overflow; dock height stable | done | `a_retry_countdown_ticks_each_second_and_names_the_reason`, `compaction_names_its_reason_and_the_dock_height_is_stable_across_states`, `every_compaction_reason_is_displayed`, `the_dock_keeps_its_height_across_a_turn`; `tests/regressions/388-dock-height-and-compacting.rs` | — |
| Escape closes autocomplete first; Ctrl+D deletes forward unless empty; user history beats app binding | done | `escape_closes_the_popup_before_interrupting_and_ctrl_d_deletes_forward_unless_empty`, `a_users_history_binding_wins_while_the_editor_is_focused`, `escape_closes_the_popup_as_a_dismissal` | — |
| Idle border carries thinking heat; `!`/`!!` recolour both rules live; status colour rules | done | `the_idle_border_carries_the_thinking_heat_and_the_bang_prefix_recolours_both_rules`, `the_dashes_carry_the_thinking_level`, `the_plain_theme_still_names_the_level_in_the_footer` | Embedded `Working` keeps pi's rendered single border colour (owner ruling F3); retry keeps its warning override |
| Configurable spinner frames (static/empty = no timer), progress obeys `terminal.show_progress`, motion silences without state loss | done | `spinner_frames_can_be_static_or_empty_with_no_timer_and_progress_obeys_show_progress`, `spinner_frames_config_reaches_the_tuning_and_refuses_multiline`, `the_spinner_advances_only_while_work_runs` | — |
| `$EDITOR` strips BOM + one terminator; Windows handoff inherits stdio without a keystroke reader | done | `an_external_editor_round_trip_adds_no_trailing_blank_line`, `one_editor_terminator_never_becomes_a_blank_line`, `a_deliberate_trailing_blank_line_survives`, `the_external_editor_handoff_inherits_stdio_and_stops_its_reader_first`; `tests/regressions/388-editor-trailing-newline.rs` | — |

## #374 — fullscreen exit handoff, selection, copy honesty, pointer precedence, `/fullscreen` state

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Styled full-document exit (capped, caret cleared), `FOCUS_OUT` guard, backward/upward word anchoring with wide-grapheme snap, renderer flash pill (1000/5000 ms), Windows unmodified right-click paste, `/copy [N]` native + OSC 52, recorded-geometry pointer precedence, `/fullscreen` state + scroll mapping | done | `exiting_fullscreen_writes_the_whole_styled_document_in_one_sync_block`, `the_exit_dump_clears_the_painted_caret_cell`, `a_very_tall_document_is_capped_to_its_newest_rows`, `focus_out_leaves_a_finished_selection_and_clears_an_active_drag`, `dragging_left_or_up_past_a_double_clicked_word_keeps_the_anchor_word_selected`, `char_selection_snaps_to_wide_grapheme_edges`, `copy_flashes_use_the_verified_one_second_and_unverified_five_second_windows`, `copy_on_release_flashes_copied_for_a_verified_copy_and_the_reason_for_an_unverified_one`, `a_right_click_in_fullscreen_requests_paste_on_windows_except_vscode`, `copy_command_emits_native_and_osc52_together_and_flashes_honestly`, `pointer_routing_prefers_drag_capture_then_chrome_then_editor_then_extension_then_toggle_then_link_then_selection`, `a_fullscreen_switch_keeps_the_draft_queue_toasts_and_maps_the_scroll_position`; `tests/regressions/374-fullscreen-exit-handoff.rs` | — |

## #407 — the UI seams (questionnaire, modal editor, `!`, dialogs, lifecycle, RPC)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Questionnaire tabs, answered `■`/`□` marks, per-tab state preserved | done | `a_three_question_ask_opens_one_modal_with_three_tabs`, `the_tab_row_marks_answered_pending_and_submit`, `tab_and_arrows_switch_tabs_and_preserve_each_tabs_state` | — |
| Inline "other" editor with `Esc` back, custom answer reviewed as wrote | done | `the_inline_editor_takes_the_arrows_and_esc_returns_to_the_options`, `the_review_marks_a_custom_answer_as_wrote` | — |
| Submit gate (`[✓ Submit (n/m)]`, jump to the first unanswered) | done | `submit_refuses_while_a_question_is_unanswered_and_jumps_to_it` | — |
| Modal editor: mode badge in the border, two-stage `Escape`, draft kept | done | `a_modal_editor_opens_inserting_and_says_so`, `the_first_escape_leaves_the_mode_and_keeps_the_draft`, `the_second_escape_closes_the_modal` | — |
| Steward rule: the modal editor *is* the app editor (non-mode keys delegate) | done | `a_control_chord_still_reaches_the_editor_from_normal_mode` (the editor is `lca_tui::widgets::Editor`) | — |
| Animation-effect budget: gated timers, glint-not-strobe, run-length SGR dedup per scanline | done | `a_pulse_changes_at_most_n_times_per_second`, `a_slow_frame_drops_the_tick_instead_of_queueing`, `a_hidden_or_unmounted_effect_never_advances`, `finish_is_idempotent_and_freezes_the_tick_count` (`lca-tui`), `a_working_effect_stops_on_submit_mode_exit_and_close`, `a_headless_run_mounts_no_effect_timer`, `the_working_effect_is_bounded_by_the_named_pulse_constant` (`lca-ui`), `adjacent_cells_with_the_same_style_emit_one_sgr_sequence`, `the_dedup_does_not_change_the_styled_cells`, `the_sgr_dedup_measurement_is_reported` (`lca-tui`); `crates/lca-tui/src/engine/effect.rs`, `crates/lca-tui/src/widgets/canvas.rs`, `crates/lca-ui/src/chat_effect.rs`, `crates/lca-ui/src/separator.rs`, `crates/lca-protocol/src/ui.rs` (`SharedUiHost::is_mounted`) | — |
| `hasUI` fence: headless/print/JSON deny a dialog instead of mounting it | done | `a_print_mode_run_denies_a_dialog_without_a_record`, `an_interactive_host_emits_no_request_record` (`e2e_rpc_ui.rs`) | — |
| `!` interactive routing: detector, TTY handoff vs streamed card, warn-then-run | done | `a_pipe_tail_command_is_interactive`, `a_pipe_tail_positive_control_stays_streamed`, `the_force_marker_is_recognised_after_the_prefix_is_stripped` (`crates/lca-ui/src/chat_shell.rs`, `chat_shell_tests.rs`), `a_pipe_tail_of_a_pager_or_fullscreen_program_is_detected`, `the_three_named_hangs_are_detected`, `the_explicit_opt_in_forces_the_interactive_path` (`tests/regressions/407-interactive-shell-tty.rs`), `an_interactive_command_takes_the_terminal`, `a_non_interactive_command_still_streams`, `an_interactive_run_deposits_a_collapsed_card` (`crates/lca-cli/tests/e2e_interactive_shell_407.rs`); `needs_tty`/`without_force` in `chat_shell.rs`, `Action::InteractiveShell`/`UiHooks::run_interactive` (`run.rs`, `run_turns.rs`); commits `e9c6f8de`, `202ecd5c` | — |
| Progressive dialogs: `select`/`confirm`/`input`/`editor`, abortable | done | `e2e_rpc_ui.rs` rows; `overlays::abort` + `DialogExchange` | a per-dialog `timeout` argument is absent (the permission countdown is the only clock) |
| `notify` → the toast fuse (5 s, max-3, generation-checked) | done | `a_toast_carries_its_own_dwell`, `chat_toasts.rs` | — |
| Ambient regions + `request-redraw()` (no push imports) | done | `e2e_extui.rs`, gh #407 §4.4's rows | — |
| Tool-renderer overrides (`renderCall`/`renderResult`, first-class `{expanded, isPartial}`) | done | `a_guest_renders_its_tools_card_in_the_transcript`, `a_partial_result_asks_with_is_partial_and_grows`, `a_broken_renderer_falls_back_to_the_generic_card`, `the_expanded_flag_follows_the_readers_toggle`, `an_exported_transcript_carries_the_overridden_card`, `the_tool_card_rows_agree_across_modes` (both delivery modes); `wit/world-tool-renderer.wit`, `transcript/tool_card.rs`, `e2e_tool_card_407.rs` | — |
| Chrome replacement: header/footer regions, custom modal, editor-component override | done | `a_declared_editor_override_draws_the_composer`, `a_host_keys_still_work_under_an_override`, `an_editor_override_falls_back_to_the_app_editor_when_broken`, `a_headless_run_mounts_no_editor_override`, `an_editor_override_keeps_the_caret_marker_with_its_owner`; `editor_component_rows_agree_across_modes`, `editor_component_407.rs` (both delivery modes); `e2e_editor_component_407.rs`; `wit/world-editor-component.wit`, `chat_composer.rs`, `open.rs` registry adapter | — |
| Focus batons (`unfocus({target})`) for composed inputs | done | `enter_moves_the_baton_into_the_inline_editor_and_escape_returns_it_to_the_list`, `an_escape_ladder_on_a_composed_surface_is_field_then_list_then_close`, `a_floating_reference_stays_visible_while_the_field_has_the_keyboard`, `only_the_focused_target_owns_the_caret_marker`; `overlays::FocusTarget`/`focus`/`unfocus` in `overlay_stack.rs` | — |
| Shared shell + idempotent `finish()` (dispose before resolve) | done | `every_dialog_draws_the_same_frame`, `the_shell_list_covers_every_dialog_the_tree_has`, `overlays::finish` | — |
| Extension UI lifecycle: session-generation guard, branch-scoped widget records, leases | done | `a_late_ui_result_from_the_previous_session_changes_nothing`, `a_session_switch_revokes_every_lease`, `a_reload_revokes_every_lease`, `a_revoked_lease_callback_does_nothing_and_releases_its_timer`, `a_widgets_state_reconstructs_for_the_branch_after_a_tree_jump` (session + core), `a_widget_with_no_record_starts_empty_not_failed` | the generation is `SharedUiHost`'s counter (bumped in `Chat::load_records`, `/reload`, loop exit), `request-redraw`/`close-modal` are stamped with the call's generation at `arm`, and `lca:host/ui` carries `session-generation`/`read-state`/`write-state` over `ui-state` `custom` records; `ui_events` needs no lease because it runs synchronously on the loop thread |
| RPC bridge: `extension_ui_request`/`extension_ui_response`, stray-response refusal | done | `a_headless_select_emits_a_request_and_resolves_from_the_response`, `a_stray_response_is_refused_by_name_and_the_turn_carries_on` | ambient fire-and-forget (`setTitle`/`setEditorText`) is not in the request set |
| Draft-return rule (`setEditorText`, never auto-submit) | done | `fork_choice_switches_and_restores_the_text`, `CommandEffect::InsertText` | — |

## #409 — plan mode, fleet capsules, ambient feedback

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Read-only toggle, `⏸ plan` badge, `Plan:` step extraction, `[DONE:n]` HUD | done | `one_projection_derives_both_badge_forms`, `the_hud_shows_the_plans_steps_with_their_states`, `done_n_flips_exactly_that_row` | — |
| Execute-choice (track / clear-first / stay / refine), recorded, phase-aware guard | done | `the_execute_choice_offers_four_answers_when_a_plan_exists`, `clear_context_first_keeps_the_plan_across_compaction`, `the_choice_s_phase_is_what_the_guard_reads` | a finished plan does not auto-exit executing (`/plan` is the exit) |
| Fleet capsules: per-worker rows, rollup, `Ctrl+O` reports, `Escape` abort, no zombies | done | `a_fleet_row_shows_the_childs_status_tokens_and_current_call`, `a_worker_row_shows_its_recent_tools_and_plus_n_more`, `a_running_tool_in_the_ring_is_the_current_one`, `the_fleet_row_and_report_name_the_role`, `the_fleet_rollup_sums_the_childrens_usage`, `the_fleet_rollup_sums_parallel_workers`, `a_parallel_delegate_runs_each_task_in_its_own_child_with_a_row`, `the_parallel_cap_is_enforced`, `a_chained_delegate_feeds_the_previous_summary_into_the_next_task`, `a_failed_chain_step_stops_the_chain_and_says_which`, `ctrl_o_expands_the_fleet_to_per_worker_markdown_reports`, `the_reports_collapse_again`, `escape_aborts_a_parallel_fleet_and_leaves_no_child_process`, `a_delegate_returns_a_compact_summary_and_leaves_the_childs_bulk_out`, `an_aborted_fleet_leaves_no_child_process_and_records_the_abort`, `a_delegate_is_a_builtin_that_no_builtin_tools_can_switch_off`, `a_scout_role_cannot_write`, `a_reviewer_and_a_planner_are_read_only_but_a_worker_is_not`, `an_absent_role_is_a_worker`, `each_role_contract_reaches_the_child_command_line`, `read_only_git_accepts_only_single_inspection_commands`, `e2e_delegate_409.rs`, `e2e_delegate_roles_409g.rs`; `crates/lca-tools/src/delegate.rs`, `crates/lca-tools/src/delegate/roles.rs`, `crates/lca-ui/src/chat_fleet.rs`, `crates/lca-ui/src/transcript/fleet_report.rs`, `lca_protocol::fleet` | single, parallel (cap 4) and chained (cap 8, summary handoff, fail-stop) fleets, live rows, recent-tools ring, summed rollup, `Ctrl+O` per-worker Markdown reports with tool history, Escape abort, and the four built-in role presets (`scout`/`planner`/`reviewer`/`worker`, enforced in the child through `--tools` and the reviewer read-only git shell guard) landed. A per-role model override is named not included: model ids are provider-profile specific, so the child keeps the parent session's model |
| Seams: badge/HUD as extension `render()` state | partial | the regions exist, but the badge/HUD are **host-owned** (slice 3's documented deviation), not an extension's state | an extension-side plan producer if the host-owned placement is ever revisited |
| Turn caption override with auto-restore | done | `a_turn_caption_shows_while_the_turn_is_live_and_restores_on_end`, `an_explicit_clear_restores_the_status_immediately`, `a_caption_set_during_a_fleet_does_not_survive_the_fleets_end`; `crates/lca-ui/src/status.rs` (`CaptionOwner`/`WorkingCaption`, `Chat::set_working_caption`/`clear_working_caption`, `delegate_caption`), `crates/lca-ui/src/separator.rs` (render + `idle()` auto-restore), `crates/lca-ui/src/chat_turn_events.rs` (fleet install/Fleet-end clear) | — |
| Multi-fetch result-relay replacement (in place, stable order) | partial | tool cards update in place (`transcript/render.rs`); no multi-slot relay row | a widget slot API |
| Toast fuse for extension `notify` | done | `a_toast_carries_its_own_dwell` (the host side; extension notify reaches it) | — |

## #404 — nested codemode cards, MCP menus, downloads, HTML export

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Nested calls collapse into one parent checklist card (icons, counts, no top-level flood) | done | `a_parent_with_many_children_renders_one_card_with_a_checklist`, `a_collapsed_checklist_keeps_the_tail_and_counts_the_rest_above` | — |
| Exact micro-costs on nested rows | done | `a_nested_child_row_carries_its_own_cost`, `a_child_without_usage_shows_dash_not_zero`, `the_parent_card_states_its_nested_model_cost`, `a_nested_child_records_its_duration_on_the_parents_record`, `a_nested_record_keeps_its_child_duration_and_old_lines_load_without_one`, `cost_prints_two_decimals_from_a_cent_and_two_significant_digits_below_it` | the child's cost is its duration (`NestedCallRecord.duration_ms`, additive); per-child dollars do not exist - nested-model usage is attributed to the parent's `extras[\"usage\"]` and stated there as pi's `Model calls: $…`. The `format_cost` this row named did not exist (the footer's `$0.0000` is a session total); one micro-cost formatter now lives in `lca_ui::format_cost` |
| Codemode parent strips only its own wrapper boilerplate | done | `a_codemode_parent_strips_only_its_own_wrapper_boilerplate` | — |
| MCP menu: live state, subscribe/refresh, cursor restore | done | `a_background_refresh_keeps_the_cursor_on_the_same_server`, `the_modal_sorts_servers_by_attention_not_config_order` | — |
| SSH OAuth via pasted redirect URL | done | `a_pasted_redirect_url_finishes_the_flow_when_the_loopback_cannot_fire` | — |
| Download race-then-confirm (hub pulls), exact-ID bypass | done | `a_second_install_request_while_consent_is_open_does_not_replace_the_prompt`, `a_refresh_under_the_prompt_cannot_change_what_the_reader_approves`, `an_install_by_id_still_passes_the_consent_gate` | there never was an install-by-id path in `chat_hub.rs` (one `confirm_install` call site, one `InstallConsent` constructor, source-guarded); the guard against a second request while a prompt is open was added (it used to be prevented only by key routing) |
| HTML export: self-contained page, sidebar, hidden-message toggle | done | `html_export_renders_text_images_and_hidden`, `html_export_writes_beside_the_json_export` | — |
| HTML export: dual-state collapsed *and* expanded tool views | done | `an_exported_card_carries_both_views_and_opens_in_the_state_it_had`, `a_card_that_never_finished_says_so`, `slash_export_snapshots_the_open_cards_and_the_live_theme`, `a_replayed_card_keeps_its_call_id_for_the_export` | — |
| Export theme vars (`pageBg`/`cardBg`/`infoBg`, luminance fallback) | done | `a_dark_theme_derives_the_page_from_the_user_message_band`, `a_light_theme_derives_a_light_page`, `a_theme_without_colour_roles_falls_back_by_luminance`, `a_theme_file_may_pin_the_page_surfaces`, `an_exported_page_carries_the_themes_colours_as_variables` | the page's `--*` vocabulary is fixed at fourteen roles; a role the page does not print is not exported |
| Export branch sidebar (fork points, bookmarks, branch summaries), role filter, in-page search, expand/collapse all | done | `an_exported_page_filters_by_role`, `the_role_filter_and_the_search_compose`, `a_search_match_inside_a_collapsed_card_is_reachable`, `expand_all_then_reload_returns_to_the_exported_state`, `a_forked_sessions_export_marks_its_branch_points`, `the_page_works_with_scripting_off`, `the_page_still_makes_no_external_request` | — |
| Reactive views truncate to width | done | `renders_at_eighty_columns`, pervasive `truncate_to_width` | — |
| `/mcp` action sieve (state-derived actions, no dead choices) | done | `a_detail_shows_only_the_actions_its_state_supports` | — |
| Warning gate (second explicit confirm for destructive server actions) | done | `a_destructive_mcp_action_asks_a_second_time_and_cancels_safely`, `disabling_a_stopped_server_does_not_ask`, `signing_out_asks_a_second_time`, `a_refresh_under_the_armed_confirm_cannot_turn_stop_into_start` | the modal has no remove-from-config action, so none was invented; the two destructive actions it does have - disable a running server, sign out - ask a second time, painted in the error role |
| Stacked TUIs flush 25 ms on handoff | not-applicable | `the_writer_flushes_every_write_behind_one_gate` (gh #403 slice 3) | LCA has no stacked TUIs: trust is answered inside the main interface, there is one `Screen`, and `raw_write` writes and flushes synchronously behind the hangup gate - the pi behaviour this row names was removed by this architecture, so there is no handoff to flush for |

## #397 — settings wizards, theme pairs, the resource manager

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Stepped wizard engine (dynamic steps, preselect, cancel applies nothing) | done | `a_later_step_derives_its_options_from_the_pending_choice`, `a_wizard_cancelled_at_a_later_step_applies_nothing`, `a_completed_wizard_commits_every_step_in_order` | — |
| Per-model thinking wizard with supported-level filtering | done | `the_wizard_walks_with_existing_keys`, `the_wizard_paints_its_steps_and_pending_values` | — |
| Cycle lists union the current (custom) value; default stop removes the key | done | `a_custom_value_is_a_stop_on_its_own_cycle`, `the_default_stop_removes_the_key_rather_than_writing_a_value` | — |
| Theme picker live preview + `Esc` restore | done | `theme_picker_previews_and_restores` | — |
| Theme **pair** (single + per-mode) preview and mode switch in place | done | `the_theme_submenu_previews_a_pair_and_switches_modes_in_place`, `leaving_the_theme_submenu_without_choosing_rolls_back` | — |
| `/config` resource manager: grouped rows, header-skipping, `Tab` global↔project | done | `the_config_manager_lists_resources_grouped_by_owner_and_scope`, `toggling_a_packaged_resource_synthesizes_its_scope_rule` | — |
| Resources grouped by owning package; `+`/`-` pattern synthesis for packaged files | done | `toggling_a_packaged_resource_writes_a_pattern_in_its_scope`, `a_global_toggle_writes_the_global_selection_file`; `crates/lca-cli/src/tui/resources.rs`, `crates/lca-ui/src/chat_config.rs` | — |
| Dimmed disabled-via-pattern rows, untrusted-project banner | done | `a_disabled_via_pattern_row_is_dimmed_and_names_its_pattern`, `an_untrusted_projects_resources_show_the_banner_and_are_not_loaded` | — |
| Custom theme hot-reload (last-valid kept, non-destructive notice) | done | `saving_a_theme_file_repaints_without_a_restart`, `an_invalid_theme_save_keeps_the_last_valid_theme_and_names_the_error`, `the_next_valid_save_clears_the_notice`, `a_deleted_theme_file_keeps_the_last_valid_theme_and_says_so`, `a_theme_watch_does_not_outlive_the_session_or_a_theme_switch` | — |
| Submenu close restores the opener row; `Esc` returns to the list | done | `close_submenu(SubmenuExit::opener(...))` and the wizard's `Esc` rows | — |
| Optimistic row render before the disk write | done | `a_failed_write_is_not_hidden_by_the_optimistic_value`, `the_wizard_writes_through_the_shared_persist_path`, `a_failed_config_write_is_surfaced_by_the_optimistic_render` | — |
| Descriptions state cost, scope, alternative, with live key names | done | `a_setting_description_names_its_scope_and_its_live_key`, `a_description_states_cost_and_alternative_where_it_matters`; `setting_meta_with`/`setting_description` in `crates/lca-cli/src/tui/display.rs` | — |
| Actionable empty states and collection summaries | done | `an_empty_picker_names_its_next_action`, `picker_empty_copy_lives_in_one_catalogue`, `a_collection_value_summarizes_as_none_or_counted`; `crates/lca-ui/src/empty_states.rs` | — |
| Preview bursts reuse parsed tokens (no re-lex per cursor move) | done | `a_preview_burst_does_not_re_lex_the_transcript`; width-keyed late-paint layout cache (`transcript/paint.rs`) | — |
| MCP manager rows (status, tool count, exposure, scope badges) | done | `the_tool_inspector_lists_every_tool_with_its_effective_exposure`, `the_exposure_picker_persists_through_the_verb_and_rereads_the_detail` | — |

## #395 — the `/resume` manager

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Threaded tree, subtree-activity sort, orphan roots, cycle guard | done | `the_tree_orders_families_by_their_subtree_activity`, `a_session_whose_parent_is_gone_is_a_root`, `a_self_parent_and_a_two_cycle_do_not_hang` | — |
| Query flattens; clearing restores the tree on the same session (id anchor) | done | `a_query_flattens_the_list_and_clearing_it_restores_the_tree_on_the_same_session`, `the_connectors_are_not_searchable_text` | — |
| Row budget (fields never truncate, indent capped, title truncates) | done | `a_narrow_pane_keeps_the_row_fields_readable` | — |
| Native trash delete, confirm lock, live-session guard, `Ctrl+Backspace` | done | `tests/regressions/395-session-delete-is-the-store-only.rs`; slice 1's rows | — |
| `Loading n/m` header with streaming batches | done | `the_header_counts_what_has_loaded`, `the_list_shows_its_first_rows_before_the_store_is_finished`; the store's `session_ids`/`summary` seam and the host's thread + channel (`session_hooks.rs`); pane: `e2e_resume_stream_395c` | — |
| Selection-touch preservation across background batches | done | `a_batch_landing_before_the_first_touch_keeps_the_top_row_selected`, `a_batch_landing_after_a_touch_keeps_the_touched_session_selected`, `a_batch_that_removes_the_anchored_row_selects_its_neighbour`; a burst is one repaint (`a_burst_of_batches_produces_one_repaint`) | — |
| 2-line rich rows (bold title line, muted preview line) | partial | single-line rows with the fields; no conversation-preview line | `resume.rs`'s `compose_row` |
| Color-coded title/date (named gold, active accent, deleting error) | partial | deleting is the error role; named/active colors not found | `chat_overlays.rs`'s resume branch |
| Actionable empties | done | `the_empty_state_names_the_widening_key` (both scopes, and a filtered list) | — |
| `Tab` scope toggle (Current-Folder ↔ All) | done | `tab_widens_the_scope_and_the_header_says_which`, `a_row_in_all_scope_names_its_project`, `a_scope_switch_keeps_a_touched_anchor_that_is_still_in_scope`, `a_scope_switch_to_a_list_without_the_anchor_says_it_fell_back`; e2e `e2e_resume_scope_395d` | — |
| Full-transcript search index (lazy per-session text) | done | `a_query_matches_text_inside_a_sessions_messages`, `a_query_is_answered_before_the_index_finishes_and_narrows_as_it_fills`, `one_frame_of_index_chunks_costs_one_rebuild`, `a_session_that_grew_since_it_was_indexed_is_re_indexed`, `an_unreadable_log_is_skipped_and_the_query_still_answers`, `an_unclosed_quote_falls_back_to_fuzzy`; the host's `conversation_text`/`indexed_text`; pane: `e2e_resume_index_395e` | — |
| `Ctrl+R` inline rename with validation | done | `ctrl_r_renames_in_place_and_enter_commits`, `escape_restores_the_row_byte_identically`, `a_rename_that_races_a_batch_wins`, `the_delete_lock_holds_while_renaming`, `an_empty_rename_is_refused_and_says_the_rule`; e2e `e2e_resume_rename_395d` | — |
| Responsive hinge panel / detail lens (`width >= 88`) | absent | no second pane in the resume overlay | `chat_overlays.rs`, `render.rs` |

## #364 — `lca-webkanban`

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `capabilities.serve-http` host half (the dependency) | done | `crates/lca-ext-host/src/serve_http.rs`, `wit/world-serve-http.wit`, gh #363 | — |
| The `webkanban` extension: `kanban` tool, `.lca/kanban/board.json`, web UI, real-time sync | done | `the_kanban_tool_creates_lists_searches_updates_and_moves_cards`, `a_kanban_mutation_persists_to_the_workspace_board_json`, `the_web_board_serves_the_embedded_page_and_the_current_board_state`, `a_human_edit_through_the_web_api_is_visible_to_the_next_agent_list`, `a_corrupt_or_unreadable_board_is_refused_by_name_and_not_overwritten`, `a_board_path_escape_is_refused_by_name`, `the_wasm_webkanban_guest_uses_only_granted_capabilities`, `the_wasm_webkanban_mount_serves_over_the_host_listener`; `extensions/webkanban` | — (real-time sync is a 2 s poll plus refresh after own writes; SSE/WebSocket not expressible in the one-response serve-http world, named deferral in ADR-0049) |

## #394 — `/tree` layout and branch-back code-restore choice (AC 1–4)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Flat single-child chains, active-trunk ordering, ancestor-anchored filtering, fold glyphs/pan/dual keys | done | `tests/regressions/394-tree-layout-math.rs`, `crates/lca-cli/tests/e2e_tree_layout.rs`, `crates/lca-ui/src/chat_tree_tests.rs` | — |
| Older-row branch-back offers Restore code to that turn's checkpoint vs Keep the files as they are; choice/outcome announced; cancel cancels branch; missing revert refuses Restore by name while Keep works | done | `branching_back_to_an_older_turn_offers_restore_code_or_keep_files`, `choosing_restore_code_runs_the_revert_extension_for_that_turn_and_announces_the_outcome`, `choosing_keep_files_announces_the_choice_and_leaves_the_workspace_untouched`, `restoring_without_the_revert_extension_is_refused_by_name_and_keep_files_still_works` (`lca-ui`), `a_real_tree_branch_back_restores_through_the_revert_extension`, `a_real_branch_back_without_revert_refuses_restore_and_keeps_working` (`e2e_revert_394`) | cross-session restore, host-owned checkpoints, automatic restore without asking |
| Revert extension `to-turn <N>`: per-session turn counter in `state`, checkpoint `turn` (old checkpoints read by `seq`), restore the state before turn N via the existing plan/caps machinery, named refusal without baseline/checkpoint, fixture rebuilt | done | `revert_to_turn_restores_the_code_state_before_that_turn_and_refuses_by_name_without_a_baseline`, `checkpoints_record_their_turn_number_and_older_checkpoints_still_read` (`revert`), `the_wasm_revert_guest_records_turns_and_restores_before_a_turn` (`revert_delivery`) | — |

## #667 — one stable branch-local turn identity for `/tree` restore and `revert to-turn`

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `session-turns` gains `turn-identity` + `current-turn`/`turn-at`/`turn-of-record` from the shared active-branch resolver; checkpoints record `turn_record_id`; `/tree` dispatches `to-turn-record <row id>`; `to-turn N` resolves branch-locally and legacy checkpoints keep `seq`/`turn` | done | `a_branch_local_turn_restore_uses_that_branchs_pre_state_not_an_abandoned_checkpoint`, `a_branch_switch_round_trip_restores_each_turns_own_pre_state`, `legacy_checkpoints_without_a_turn_record_id_restore_by_seq_and_turn` (`revert`), `turn_identity_and_retention::a_branch_local_turn_restore_uses_that_branchs_pre_state_not_an_abandoned_checkpoint` (`lca-regressions`), `a_real_branch_then_continue_then_branch_back_restores_the_branch_local_pre_state` (`e2e_revert_394`) | — |

## #676 — retention refusal by name for evicted checkpoints

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Fixed-size `retention.json` counts pruning; evicted turn restores refuse naming turn + `keeps the last 8 turns` and leave workspace byte-identical; no-change turn after oldest retained uses nearest earlier end; turn 1 keeps baseline; `/tree` dialog marks unavailable/retained and Escape cancels untouched | done | `an_evicted_checkpoint_restore_refuses_by_name_naming_retention_and_leaves_the_workspace_untouched`, `a_no_change_turn_after_the_oldest_retained_checkpoint_still_uses_the_nearest_earlier_end`, `a_first_turn_restore_still_uses_the_session_start_baseline`, `retention_keeps_the_last_checkpoints_and_prunes_the_rest` (`revert`), `the_tree_restore_dialog_marks_an_unavailable_turn_and_escape_cancels_untouched` (`lca-ui`), `turn_identity_and_retention::an_evicted_checkpoint_restore_refuses_by_name_naming_retention_and_leaves_the_workspace_untouched` (`lca-regressions`) | wire the same retention-aware dialog check into a real-terminal retention row if the suite grows one |

## #224 — the `revert` extension (shadow git snapshots, `/diff`, `/revert`)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Shadow snapshot store, turn checkpoints, `/diff`, `/revert` with a selection modal | done | `a_shadow_snapshot_never_touches_the_users_git_index_or_refs`, `diff_shows_a_unified_diff_of_files_changed_since_the_session_start`, `revert_restores_modified_files_to_their_pre_turn_state_and_removes_added_ones`, `a_turn_that_changed_nothing_records_no_checkpoint`, `changes_from_any_tool_are_captured_by_the_physical_tree_snapshot`, `the_revert_modal_offers_latest_turn_since_start_and_specific_files`, `a_workspace_escaping_path_is_refused_and_an_ungranted_scope_fails_by_name`, `the_wasm_revert_guest_uses_only_granted_capabilities`; `extensions/revert` | — (in-guest private-scope store + unified diff; no `process` capability, since `process.spawn` carries no env and a guest cannot address its absolute `private` path) |

## #223 — the multi-file atomic `patch` extension

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Atomic multi-file `*** Begin Patch` envelope tool | done | `a_patch_envelope_applies_add_update_and_delete_together`, `a_failing_hunk_leaves_every_file_untouched`, `a_patch_path_escaping_the_workspace_is_refused_before_any_write`, `a_patch_envelope_outside_the_markers_is_refused_by_name`, `the_patch_tool_schema_is_the_same_in_both_delivery_modes`, `the_wasm_patch_guest_applies_an_envelope_through_capabilities_fs`, `an_ungranted_fs_scope_refuses_the_wasm_patch_call_without_writing`; `extensions/patch` | — |

## #193 — Claude Code plugin ingestion

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `/claude-plugins add/list/install/remove`, marketplace parsing, skills/MCP mapping, preview/confirm, isolated remove, atomic refusal | done | `claude_plugins_add_fetches_and_registers_a_marketplace_catalog`, `claude_plugins_list_shows_installed_and_available_plugins`, `installing_a_plugin_extracts_skills_into_the_project_skills_dir_and_merges_mcp_servers`, `installing_requires_the_preview_confirmation_and_a_decline_writes_nothing`, `removing_a_plugin_deletes_only_its_extracted_files_and_mcp_entries_and_updates_the_manifest`, `a_failed_fetch_or_bad_marketplace_json_is_refused_by_name_without_partial_writes`, `a_plugin_file_path_escaping_the_workspace_is_refused_before_any_write`, `the_wasm_claude_plugins_guest_runs_through_the_command_world_and_net_fs_capabilities`, `an_install_write_failure_rolls_back_earlier_writes` (`claude-plugins`); `extensions/claude-plugins` fixture + probe pin + catalog/CI/publish rows; additive `net` import on `command` world (`wit/world-command.wit`) | hooks/commands/agents, skill companion files, git-URL/object plugin sources, non-GitHub forges, user-global `~/.lca` installs and catalog removal are named not this slice; manifest lives in the extension's `private` scope and project files land in `.lca/skills` + `.lca/mcp.json` |

## #192 — the QuickJS `js-host` extension

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Design: engine choice, double-sandbox boundary, script->tool ABI, dynamic loader surface, risk register and phased plan | design | `docs/adr/0060-sandboxed-javascript-extension.md` (proposed); measured `/tmp` probes: QuickJS via rquickjs 0.15 builds wasm32-wasip2 cleanly (746,225 B with WIT closure, load 1693 ms/call 4 ms/fuel 2,695,863), Boa 0.22 builds cleanly (4,096,610 B, load 3899 ms/call 7 ms/fuel 3,201,145); both closure-call `lca:host/state` under ExtHost | owner sign-off on pinned WASI SDK 24 (or Boa fallback), global script path, consent copy and image ABI; implementation is a later brief |
| P0 pinned-engine fixture: `extensions/js-host` embeds pinned `rquickjs 0.15` (QuickJS-NG C), builds `wasm32-wasip2` against the pinned WASI SDK 24.0 via `scripts/wasi-sdk.sh` (per-platform SHA-256, `.cache/wasi-sdk-24`, no build-script curl), registers the capability-free `js_probe` tool (`6 * 7` -> `quickjs result 42`), committed 733,948-byte component + probe pin (fuel 2,665,396) + catalog/CI/publish wiring | done | `the_js_host_component_builds_for_wasm32_wasip2_and_links_the_tool_world`, `the_wasm_build_uses_the_pinned_wasi_sdk_and_never_downloads`, `the_js_host_fixture_answers_its_canonical_call` (`js-host`); `every_committed_component_answers_its_canonical_call_the_same_way`, `the_probe_table_covers_every_committed_component` (`lca-ext-host`); `scripts/wasi-sdk.sh`, `extensions/js-host/fixtures/component.wasm`, `extensions/catalog.toml`, `ci.yml`, `publish-extensions.yml`, `unstable.yml` | P1 includes the pure VM surface; no `codemode` tool, host capability grant, script API or dynamic loader yet |
| Implementation remainder: P1 pure VM, P2 codemode tool + nested dispatch/budget, P3 dynamic loader + trust + commands/hooks, P4 optional parity | absent | no `codemode` tool, no `[capabilities.tools]`, no script API or dynamic loader; the P0 fixture imports no `lca:host/*` interface | P1-P3 as sequenced in ADR-0060 (each phase carries its guard rows); P4 only if the owner asks |

## #171 — dynamic CLI subcommand delegation

| behaviour | state | evidence | what is left |
|---|---|---|---|
| CLI verb delegation to an installed extension's `command` world (slice 1) | done | `an_unknown_subcommand_resolves_to_an_installed_extensions_command`, `an_unknown_subcommand_with_no_match_is_refused_by_name_and_lists_the_commands`, `a_builtin_subcommand_never_reads_the_extension_registry`, `help_does_not_advertise_the_fallback_as_a_command`, `argv_beyond_the_verb_is_delivered_or_refused_by_name`; `crates/lca-cli/src/ext_cli.rs`, `crates/lca-cli/src/cli_args.rs` (`External`), `crates/lca-cli/src/registry.rs` (`assemble_count`) | — |
| A real WASI CLI entry point: the `cli` world exports `wasi:cli/run` with host argv/stdio/exit wiring and link-time `[capabilities.cli]` gating (slice 2) | done | `a_cli_world_extension_receives_its_argv_words_and_echoes_them`, `a_cli_world_extension_exits_and_lca_carries_the_exit_code`, `a_cli_world_extension_reads_stdin_and_writes_stdout`, `a_cli_world_without_the_capability_is_refused_at_link_time_by_name`, `a_command_world_only_extension_still_uses_the_slice_one_route`, `a_cli_world_guest_trap_is_an_error_with_nonzero_exit_not_a_panic`, `a_cli_world_wins_over_the_command_world_for_the_cli_verb`; `wit/world-cli.wit`, `crates/lca-ext-host/src/cli.rs`, `crates/lca-cli/src/ext_cli.rs`, `extensions/cli-probe`; `zero_cost_171` unchanged | an argv list on the `command` world's `argument: string` if the one-string form is ever revisited |
| A verb name for a `cli`-only extension and per-verb `--help` (slice 3): optional `lca:ext/cli-spec` export (`cli-verb` companion world), slice-2 `cli` guests unchanged, `lca <verb> --help`/`-h` prints usage without running the guest | done | `a_cli_only_extension_registers_a_verb_from_its_cli_spec`, `per_verb_help_prints_usage_from_the_cli_spec_without_running_the_guest`, `a_slice_two_cli_guest_without_the_spec_export_still_loads_and_runs`, `a_command_world_extension_keeps_its_slice_one_and_two_behaviour`; `extensions/cli-only-probe`, frozen witness `tests/data/pre-cli-spec/cli-probe.wasm`; `wit/CHANGELOG.md`, `docs/abi-versioning.md`, ADR-0044 annotation | — |
| Hidden runtime completion query `lca __complete` (slice 4): extension verbs (command-world, cli-only, provider identity) and `command-spec.completion` candidates, one per line sorted/exit 0, never runs a guest; shell snippet in `docs/usage.md` | done | `the_completion_query_lists_registered_extension_verbs_for_a_partial_first_word`, `a_command_world_verbs_argument_candidates_come_from_its_spec_completion`, `a_cli_only_verb_is_offered_with_no_argument_candidates`, `the_completion_query_never_invokes_a_guest`, `the_completion_query_is_hidden_from_help_and_built_ins_stay_registry_free`; `crates/lca-cli/src/complete.rs`, `cli_args.rs` (`Complete` hidden), `session_cmds/mod.rs`, `zero_cost_171` positive control; ADR-0044 annotation, `docs/usage.md`, `docs/extension-authoring.md` | static generated completion files and built-in flag/option completion stay declined/out of scope (ADR-0044) |
| Native-linked CLI entry points (slice 5): a compiled-in handle with `World::Cli` + `cli_spec`/`run_cli` registers a dotted verb through the same registry/planning path, runs with real argv boundaries and exit code, prints `--help` without running, appears in `lca __complete`, and bare built-in-slot names stay slash commands | done | `a_native_handle_with_a_cli_spec_registers_and_runs_a_dotted_cli_verb`, `a_native_cli_verbs_help_prints_usage_without_running_it`, `a_native_command_world_handle_keeps_its_slice_one_behaviour`, `the_completion_query_offers_the_native_cli_verb`, `a_bare_word_still_sends_a_message_and_is_not_a_verb`, `the_default_native_cli_handle_declares_its_spec_and_exit_code`; `extensions/native-cli-example`, `crates/lca-ext-native`, `crates/lca-cli/tests/cli_native_171e.rs`; `docs/extension-authoring.md`, `docs/usage.md` | — |
| `command` world's argument as a real argv list (slice 6): optional `lca:ext/command-argv` export + `command-argv-verb` companion world; CLI passes raw words with boundaries, TUI slash splits via `shell_words`, slice-1 `invoke` guests keep joined CLI / raw slash strings; `command-spec`, completion, dialogs, effects, `__complete` unchanged | done | `a_command_with_the_argv_export_receives_real_argv_boundaries_from_the_cli`, `a_slice_one_command_guest_without_the_argv_export_still_gets_the_joined_string`, `the_tui_slash_path_builds_argv_by_the_documented_rule`, `effects_and_the_dialog_capable_command_path_are_unchanged`, `the_wasm_handle_routes_command_argv_to_the_optional_export`, `a_pre_command_argv_guest_still_loads_and_receives_the_joined_string`; `wit/world-command.wit`, `crates/lca-ext-host/tests/command_argv_171f.rs`, `crates/lca-cli/tests/cli_command_argv_171f.rs`, `crates/lca-cli/tests/e2e_command_argv_171f.rs`, frozen witness `tests/data/pre-command-argv/conformance-tool-world.wasm`; `wit/CHANGELOG.md`, `docs/abi-versioning.md` | — |

## #168 — `lca-webcontrol` (browser TUI mirror via wterm)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Slice 1: polled browser mirror of the rendered screen + Termux-style key bar, behind the host `lca:host/screen` seam (`snapshot`, `send-keys`, `capabilities.screen`) | done | `an_ungranted_screen_capability_cannot_snapshot_or_send_keys`, `the_webcontrol_page_serves_the_mirror_page_a_frame_api_and_a_key_api`, `the_frame_reflects_the_hosts_rendered_screen`, `a_key_post_reaches_the_host_input_path_and_is_queued_not_blocking`, `the_wasm_webcontrol_guest_serves_through_the_host_gateway`, `the_screen_capability_is_in_the_schema_and_has_a_consent_line`; `extensions/webcontrol`; `crates/lca-tools/src/capabilities/screen.rs`; `crates/lca-cli/src/tui/screen.rs`; `crates/lca-ui/src/screen_frame.rs` | WebSocket/SSE streaming (serve-http refuses upgrades), bundling wterm (slice uses an inline ANSI SGR renderer), `/webcontrol.settings` + auth/username/password + port/bind (host gateway owns them), TUI output tee, host TLS/remote exposure (loopback only) |
| Slice 2: persisted settings in the extension state bag, web toolbar, server-side view-only, optional password auth with salted hash in credentials + session cookie, host gateway forwards guest cookies while stripping `lca_token` | done | `the_web_toolbar_settings_persist_view_only_in_the_state_bag_and_survive_a_reload`, `view_only_refuses_key_posts_server_side_by_name`, `auth_enabled_requires_sign_in_for_every_route_and_a_good_login_sets_the_session_cookie`, `auth_cannot_be_enabled_without_a_stored_username_and_password`, `the_password_lives_in_credentials_not_state_and_is_not_echoed`, `the_page_script_has_no_external_urls_and_shows_the_toolbar`, `the_gateway_round_trip_persists_settings_refuses_view_only_keys_and_passes_the_login_cookie`, `the_gateway_strips_only_its_own_token_cookie_before_the_guest`; `extensions/webcontrol`; `wit/world-serve-http.wit`; `crates/lca-tools/src/capabilities/serve_http/mod.rs`; rebuilt `webcontrol`/`webkanban`/`conformance` fixtures | WebSocket/SSE streaming (serve-http refuses upgrades), bundling wterm, in-TUI `/webcontrol.settings` modal (`ui` + `command` worlds), TUI output tee, host TLS/remote exposure, port/bind settings (host gateway owns loopback and per-process port) |
| Slice 3: `command` world `/webcontrol.settings` over host `ui-dialogs` (summary, view-only toggle, auth-off for the local user; never asks for a password because dialog input echoes), additive `lca:host/credentials` import on the `command` world | done | `the_webcontrol_settings_command_shows_and_toggles_view_only_through_host_dialogs`, `the_webcontrol_settings_command_never_prompts_for_a_password`; `extensions/webcontrol/src/command.rs`; rebuilt `webcontrol` + command-world fixtures | WebSocket/SSE streaming (serve-http refuses upgrades), bundling wterm, TUI output tee, host TLS/remote exposure, port/bind settings (host gateway owns loopback and per-process port) |

## #135 — capability-gated session control

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `capabilities.session-control` + `lca:host/session-control` (submit/steer/abort/inspect/navigate) | done | `a_session_control_world_without_the_capability_is_refused_at_link_time_by_name`, `a_granted_extension_gets_session_info_and_submits_a_prompt`, `a_granted_extension_switches_session_and_aborts_a_turn`, `a_session_control_call_with_no_session_is_an_error_by_name`, `the_session_control_capability_is_in_the_schema_and_has_a_consent_line`, `a_command_world_extension_without_the_grant_still_links`, `the_session_control_probe_drives_the_live_session_in_a_real_pane`, `a_queued_session_control_submit_and_switch_reach_the_interface`, `a_queued_abort_turn_cancels_the_running_turn`, `the_cli_source_validates_and_queues_session_control_actions`; `wit/deps/lca-host/session-control.wit`, `wit/world-session-control.wit`, `crates/lca-ext-host/src/host_imports/session_control.rs`, `crates/lca-cli/src/tui/session_control.rs`, `extensions/session-control-probe`; fixture pin in `fixture_current` | scoped sub-grants (`submit`/`abort`/`inspect`/`navigate`), a separate `steer`/`fork` call, a guest-side session-event subscription, and SDK (non-WIT) bindings — all named not-this-slice |

## #127 — project trust scope (Pi's `defaultProjectTrust`)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Trust gates project resources: memory, skills, extensions, config | done | `e2e_634_untrusted_memory`, `e2e_634_untrusted_skills`, `e2e_project_ext`; `crates/lca-config`'s trusted layer | — |
| `defaultProjectTrust` fallback (`ask`/`always`/`never`), flags beat it | done | `trust.default_project` in `docs/configuration.md`; `default_project_trust_defaults_to_ask_and_refuses_project_files`; gh #80 | — |
| A `project_trust` extension event | done | `wit/world-hooks-trust.wit` | — |
| Command auto-approval kept as LCA's additional layer (the accepted divergence) | done | ADR-0039; `docs/capabilities.md`'s trust section | — |

## #54 — codemode (a QuickJS script tool)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Deterministic `batch` tool (option b): one model round runs a JSON list of up to 32 tool calls through `capabilities.tools`, per-call `lines_containing`/`max_chars` filters, whole-output `total_chars` budget, named refusals, sequential execution | done | `a_batch_call_runs_two_or_more_tool_calls_in_one_turn_and_returns_filtered_output`, `a_calls_max_chars_and_lines_containing_filter_the_output_and_report_what_was_dropped`, `the_total_output_budget_caps_the_whole_batch_and_marks_the_cut`, `a_failing_nested_call_is_reported_with_its_error_and_the_batch_continues`, `the_batch_tool_refuses_invalid_arguments_and_too_many_calls_by_name`, `malformed_batch_arguments_never_panic_and_always_name_their_refusal`, `an_ungranted_batch_extension_cannot_call_other_tools`, `the_wasm_batch_guest_executes_nested_calls_through_the_tools_capability`, `the_batch_tool_schema_is_the_same_in_both_delivery_modes` (`batch`); `extensions/batch` fixture + `fixture_current` probe pin + catalog/CI/publish rows | parallel execution, loops/conditionals/expressions, and a persistent `store`/`load` are the script runtime's job (option a / #192) |
| A model-written JS script tool (`tools.<name>`, parallelism, `store`/`load`, output budget) | absent | `codemode` in the tree is a tool-**exposure** class for MCP tools (`ToolExposure::Codemode`), not a script engine; the deterministic `batch` tool above is option (b) of this issue | #192's engine plus the tool surface (option (a)) |

## #372 — scrollback toasts, short-transcript padding, Termux height resizes, `clear_on_shrink`, redraw forensics and the global debug chord

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Scrollback toast paints inside the bottom visible viewport and never clears scrollback (`2J`/`3J`) | done | `a_toast_in_a_tall_scrollback_transcript_paints_in_the_visible_rows_and_never_clears_scrollback`, `a_toast_over_a_tall_document_never_clears_the_scrollback`, `a_toast_in_scrollback_mode_lands_in_the_visible_frame`, `the_renderers_document_has_no_toast_in_its_early_rows`; `tests/regressions/372-toast-does-not-wipe-scrollback.rs` | — |
| One scrollback document-build path (dead duplicate block removed) | done | `scrollback_mode_has_one_document_build_path`; `crates/lca-ui/src/chat_render.rs` | — |
| Short scrollback transcript is not padded to height without an overlay/toast | done | `a_short_scrollback_transcript_is_not_padded_to_the_height`, `a_short_session_with_no_overlay_is_not_padded`, `an_open_overlay_still_composites_over_the_padded_viewport`, `an_open_panel_counts_as_an_overlay_for_padding` | — |
| Termux height-only resize is a differential update without clearing | done | `a_termux_height_resize_is_a_differential_update`, `a_height_only_change_on_termux_does_not_wipe_the_scrollback`, `a_width_change_on_termux_still_does_the_full_render`, `a_height_change_elsewhere_still_does_the_full_render` | — |
| `terminal.clear_on_shrink` clears on shrink below the rendered maximum, resets the mark, default off | done | `clear_on_shrink_clears_when_the_document_shrinks_below_the_rendered_maximum`, `clear_on_shrink_clears_emptied_rows_when_enabled`, `clear_on_shrink_is_off_by_default`, `clear_on_shrink_does_not_fire_when_content_grows`; `tests/regressions/538-clear-on-shrink-is-wired.rs` | — |
| `LCA_DEBUG_REDRAW=1` logs every full-redraw branch reason, width-violation forensics, 1 MiB char-boundary chunks | done | `debug_redraw_logs_each_full_redraw_reason_and_a_width_violation`, `a_huge_redraw_chunks_at_the_megabyte_boundary_on_char_boundaries`; `crates/lca-tui/src/engine/main_screen.rs` | — |
| Global debug chord snapshots focus, overlays/donors and viewport/cursor metrics before focused components | done | `the_debug_chord_snapshots_live_tui_state_before_focused_components_see_the_key`; `crates/lca-ui/src/debug_snapshot.rs`, `crates/lca-tui/src/engine/keybindings.rs` | — |

## #380 — completion: quoted paths, skill bare-name ranking, scoped depth scoring, `.gitignore`, `Tab` drill-vs-commit

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Mid-line `@` tokenisation with unclosed wrappers, CJK punctuation, email refusal, leading-space slash and `/` asymmetry | done | `at_file_triggers_after_whitespace_and_cjk_punctuation_but_not_inside_an_email`, `text_after_an_unclosed_wrapper_completes_and_closed_brackets_stay_in_the_path`, `a_leading_space_still_opens_slash_completion_but_a_url_does_not`, `a_mid_sentence_slash_does_not_pop_a_command_menu`; `crates/lca-tui/src/widgets/autocomplete/token.rs` | — |
| Quoted space paths auto-quote; directory accept parks inside the quote with no doubled quote; files add space, dirs do not | done | `quoted_space_paths_autoquote_and_a_directory_accept_parks_inside_the_quote_without_doubling`, `tab_on_a_directory_drills_with_the_popup_open_and_file_accept_closes_with_a_space` | — |
| Two-tier skill ranking: bare-name matches before full `skill:`-only hits | done | `slash_s_ranks_settings_above_skills_while_skill_colon_still_reaches_them` | — |
| Scoped `@dir/query`, score ladder, depth → length → alphabetical tie-breaks, multi-token AND and alphanumeric swap | done | `at_dir_query_scopes_to_the_directory_with_depth_length_alpha_tiebreaks`, `multi_token_and_alphanumeric_swap_queries_match`; `crates/lca-tui/src/widgets/autocomplete/files.rs`, `fuzzy.rs` | — |
| `.gitignore` respected with hardcoded `.git`/`target`/`node_modules` fallback | done | `gitignored_directories_are_excluded_with_the_hardcoded_triple_as_fallback`; `crates/lca-tui/src/widgets/autocomplete/ignore.rs` | — |
| `Tab`/`Enter`/`Escape` choreography (drill, commit, slash submit, no-op submit, dismiss-only) | done | `tab_on_a_directory_drills_with_the_popup_open_and_file_accept_closes_with_a_space`, `enter_on_a_slash_command_submits`, `enter_that_changed_nothing_still_submits_and_escape_dismisses_the_popup_without_interrupting` | — |

## #382 — editor viewport cap with scroll-count borders, autocomplete refresh on cursor moves, wrapped-row click clamping, and history recall/cap

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Composer viewport capped at `max(5, floor(rows*30%))` with caret-following window and `↑ N more` / `↓ N more` embedded in the existing rules, degrading in one width-exact row | done | `a_tall_prompt_caps_the_editor_viewport_and_embeds_the_overflow_counts_in_its_rules`, `narrow_widths_degrade_the_editor_border_labels_gracefully` (`lca-ui`); `the_window_is_the_renderers_and_the_widget_stays_total`; `editor_view`, `editor_row_budget`, `render_top_with`, `render_bottom_with` | — |
| Caret moves (Left/Right/Up/Down, history, click-to-place) re-query an open popup and close only on the provider's empty answer; stale argument picker cannot `Tab`-concatenate | done | `left_right_inside_an_open_token_refilters_and_leaving_the_token_closes_the_popup`, `no_tab_concat_onto_a_stale_argument_picker`, `clicking_inside_a_token_refilters_and_clicking_out_closes_the_popup` (`lca-tui`); `every_caret_move_refreshes_or_closes` (`382` guard) | — |
| Wrapped-row click and vertical movement clamp a non-last row to its last grapheme (never next row column 0); last row still reaches line end | done | `a_click_past_the_end_of_a_wrapped_non_last_row_lands_on_its_last_grapheme`, `vertical_movement_onto_a_wrapped_row_lands_on_its_last_grapheme` (`lca-tui`); `cluster_start_at`, `is_last_row_of_line` | — |
| History recall places the cursor at entry start on `Up`/`historyPrevious` and entry end on `Down`/`historyNext`; capped at 100 entries; consecutive duplicates skipped; marker + paste registry preserved | done | `history_recall_puts_the_cursor_at_entry_start_on_up_and_entry_end_on_down`, `history_is_capped_at_100_and_consecutive_duplicates_are_skipped` (`lca-tui`); `HISTORY_MAX`, `submit`, `cursor_up`, `cursor_down`, `history_browse` | — |

## #411 — interactive `/bug`: description prompt, inspection, content redaction, summary alternative

| behaviour | state | evidence | what is left |
|---|---|---|---|
| `/bug` asks `What happened?` / `What did you expect?`, answers land in `report.txt`, inspection lists file sizes, record count and redaction count, and only confirm writes | done | `bug_asks_for_a_description_inspects_the_staged_bundle_and_writes_only_on_confirm`, `bug_asks_for_a_description_before_inspecting_the_staged_bundle`, `confirming_the_bug_inspection_writes_it`; `crates/lca-cli/src/bug.rs`, `crates/lca-ui/src/chat_bug.rs` | — |
| `Escape` at any step aborts the flow and leaves nothing on disk (no staged copy, no zip) | done | `escape_at_any_step_of_bug_leaves_nothing_on_disk`, `escape_before_staging_closes_the_flow_without_staging`, `escape_during_the_summary_wait_cancels_the_worker`, `cancelling_the_bug_inspection_writes_nothing`; `crates/lca-ui/src/chat_bug.rs`, `crates/lca-cli/src/tui/bug.rs` | — |
| Pasted secrets in chat text are scrubbed and counted without touching roles/timestamps/count/non-secret text; credential store never read into any bundle path | done | `pasted_secrets_in_chat_text_are_scrubbed_and_counted_with_structure_intact`, `the_credential_store_file_is_never_read_into_the_bundle`, `every_credential_family_is_scrubbed`, `the_session_log_is_byte_identical_afterwards`; `crates/lca-cli/src/bug_redact.rs` | — |
| `summarize instead` writes a labeled summary bundle (`summary.md`, `-summary.zip`, no transcript rows) through the session's completion backend, and refuses by name with the remedy when no model is available | done | `the_summary_alternative_writes_a_labeled_summary_bundle_with_no_transcript_rows`, `summarizing_starts_the_worker_and_polls_into_the_inspection`, `a_summary_refusal_keeps_the_mode_screen_and_offers_the_remedy`, `a_failed_summary_worker_returns_to_the_mode_screen_with_the_error`; `crates/lca-cli/src/tui/bug.rs` | — |

## #398 — one-key auth URL copy, cumulative login, expand-during-confirm, credential provenance, lazy themed dialog text

| behaviour | state | evidence | what is left |
|---|---|---|---|
| One-key exact OAuth URL copy + in-place confirmation (gh #398 gap 1) | done | `the_copy_target_is_the_url_byte_for_byte`, `the_copy_confirmation_appears_in_place_and_keeps_the_url`, `one_key_copies_the_exact_unwrapped_oauth_url_and_confirms_in_place`; `crates/lca-ui/src/chat_auth_url_tests.rs`, `crates/lca-ui/src/chat_overlays.rs` | — |
| Cumulative multi-step login trail, masked secrets, spill on completion (gh #398 gap 2) | done | `a_multi_step_login_keeps_the_url_and_prior_answers_on_screen_through_completion`, `a_secret_step_stays_masked_after_the_flow_advances`, `a_three_step_flow_keeps_every_step`; `crates/lca-ui/src/login_trail.rs`, `crates/lca-ui/src/chat_login_trail_tests.rs` | — |
| Expand/thinking inspect keys reach the transcript while a confirm modal holds focus (gh #398 gap 3) | done | `expand_keys_reach_transcript_cards_while_a_confirm_modal_holds_focus`, `the_thinking_toggle_also_reaches_the_transcript_under_a_modal`; `crates/lca-ui/src/chat_modals.rs` (`handle_modal_inspect_key`) | — |
| `/login` rows name credential source and cross-type coverage; uniform lists omit badges (gh #398 gap 4) | done | `login_rows_name_their_credential_source_and_cross_type_coverage`, `stored_credentials_provide_fallback_provenance_for_identity_and_override_rows`, `a_stored_api_key_covers_a_fallback_subscription_row` (`lca-cli`), same-named UI row (`lca-ui`); `crates/lca-cli/src/login_status.rs`, `crates/lca-ui/src/login_picker.rs` | — |
| Dialog/static text recolours on theme change and palette settle; modal editor keeps full editor + external `$EDITOR` (gh #398 gap 5) | done | `dialog_text_recolours_on_theme_change_and_palette_settle`, `a_dialog_modal_editor_offers_the_external_editor_for_its_draft`; `crates/lca-ui/src/chat_dialog_gap_398_tests.rs`, `crates/lca-ui/src/chat_modal_editor.rs` | — |

## #408 — extension-provided async autocomplete triggers

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Extension trigger world + capability: granted guest declares prefixes and answers structured rows in both delivery modes; ungranted world refused at link time by name | done | `a_granted_extension_declares_triggers_and_answers_structured_rows`, `an_ungranted_extension_cannot_register_an_autocomplete_trigger`, `the_autocomplete_trigger_rows_agree_across_modes` (`lca-ext-host`), `the_autocomplete_trigger_capability_is_in_the_schema_and_has_a_consent_line` (`lca-registry`) | — |
| Trigger arbitration: longest-prefix-first, `/`/`@`/whitespace/empty refused by name, `/` and `@` keep priority, multi-character/namespaced prefixes | done | `trigger_collisions_resolve_longest_prefix_first_and_never_steal_slash_or_at`, `a_namespaced_word_trigger_matches_its_whole_prefix`, `a_slash_at_line_start_keeps_command_priority`, `an_at_sign_keeps_attachment_priority` (`lca-tui`) | — |
| Abort-on-keystroke, single dim failure row, host timeout and 20-row cap named, origin tags and window/column cap in the one popup | done | `rapid_typing_never_shows_stale_rows_for_an_aborted_query`, `an_aborted_older_failure_never_replaces_a_newer_answer`, `a_failing_trigger_query_shows_one_dim_unavailable_row`, `a_slow_trigger_query_times_out_by_name`, `an_oversized_result_is_refused_as_one_named_dim_row` (`lca-tui`), `an_extension_trigger_offers_async_rows_inline_with_origin_tags` (`lca-ui`), `an_extension_trigger_renders_inline_with_origin_tag_and_survives_real_typing` (`lca-cli` e2e) | — |
| Standard accept verdict for extension rows (commit+close; Tab/Enter/Escape parity with `@`) | done | `accepting_an_extension_row_follows_the_standard_trailing_space_verdict` (`lca-ui`) | — |
| Live registry adapter: disabled extension refuses by name, invalid guest prefixes refused by name at discovery | done | `the_registry_adapter_refuses_invalid_triggers_by_name`, `a_disabled_extension_trigger_refuses_by_name`, `the_registry_adapter_lists_rows_with_the_extension_origin` (`lca-cli`) | — |

## #4 — the time-aware experimental extension and the additive `lca:host/clock`

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Always-granted `lca:host/clock` (`now-ms`) and additive world imports on `hooks`, `hooks-message`, `hooks-tool-result`; a pre-clock guest still links | done | `the_clock_interface_returns_host_epoch_milliseconds`, `a_guest_built_without_the_clock_import_still_links` (`lca-ext-host`); `crates/lca-ext-host/tests/clock_4.rs`, `tests/data/pre-clock/conformance-tool-world.wasm`, `wit/deps/lca-host/clock.wit` | — |
| End-of-message time notice appended at the end only, original text an exact byte prefix; user message fires `message_end` before the first request and assistant after persist | done | `a_finalized_message_gets_its_time_notice_appended_at_the_end` (`time-aware`), `a_user_message_is_finalized_through_message_end_before_the_first_request` (`lca-core`); `crates/lca-core/src/turn/mod.rs`, `crates/lca-core/src/turn/persist.rs` | steered mid-turn user injects (`drain_steer`) do not pass through `message_end` |
| Elapsed since session start and previous message from a deterministic clock; state keyed per session with a documented `none` fallback | done | `the_notice_names_elapsed_since_session_start_and_previous_message`, `state_is_keyed_per_session_so_two_sessions_do_not_share_elapsed`, `utc_timestamps_format_correctly`, `elapsed_durations_humanize_compactly` (`time-aware`) | — |
| Tool duration notice (`Tool took <duration> to run, finished at <datetime>`); start recorded in `hooks` `pre-tool-use`, consumed in `hooks-tool-result`; missing start appends the finish time with no invented duration; state failure skips the notice | done | `a_tool_result_gets_its_duration_and_finish_time_appended`, `a_missing_tool_start_still_appends_the_finish_time_without_a_fake_duration`, `a_state_failure_skips_the_notice_instead_of_breaking_the_turn`, `the_tool_start_map_is_bounded_and_prunes_the_oldest_entries` (`time-aware`) | — |
| A tool-result role is not double-stamped with the standard notice | done | `a_tool_result_role_gets_no_second_time_notice` (`time-aware`), `a_user_message_is_finalized_through_message_end_before_the_first_request` (`lca-core`) | — |
| Extension ships real: committed component, canonical probe pin, catalog row, CI test-split, publish lists | done | `the_wasm_time_aware_guest_injects_time_through_the_hook_worlds` (`time-aware`); `every_committed_component_answers_its_canonical_call_the_same_way`, `the_probe_table_covers_every_committed_component` (`lca-ext-host`); `extensions/time-aware/fixtures/component.wasm`, `extensions/catalog.toml`, `ci.yml`, `publish-extensions.yml` | — |

Named not this slice: local timezones (UTC only), a configurable notice format, and model-behaviour experiments beyond the proposed mechanics.

## The headline

- **Mostly done**: #127 (trust scope — the whole finding is closed, including the
  Pi setting and the hook), #395's tree half (threading, sort, orphans, flatten,
  anchor, budget, trash), #397's wizard/settings half (wizards, cycles, tri-state,
  navigation memory, optimistic render), #407's dialog half (questionnaire,
  modal editor, shared shell, RPC bridge, draft rule), #409's plan mode.
- **Design-only / in progress**: #192 has ADR-0060 (proposed) and its **P0** pinned QuickJS engine fixture landed in `extensions/js-host` (capability-free `js_probe`; P1-P3 script runtime remain unbuilt - #54's deterministic `batch` slice is still option (b)), #168/#364 (the two
  browser extensions), #395's hinge panel. #171 is
  closed: CLI delegation slices 1-6 landed - `lca <extension>.<command>`
  resolves through the registry's command table, a `cli`-world extension runs
  as a real WASI command with argv, stdio, exit status and link-time
  `[capabilities.cli]` gating, a `cli`-only extension gets its verb and
  per-verb `--help` from the optional `cli-spec` export, the hidden runtime
  `lca __complete` query answers extension-verb and `command-spec` argument
  completion without running a guest (static generated completions stay
  declined by ADR-0044), a compiled-in native handle declares the same
  `cli_spec`/`run_cli` surface as a dotted verb (`native-cli-example`), and a
  `command` guest can export the optional `command-argv` interface to receive
  a real argv list on both CLI and slash paths (old `invoke` guests keep the
  joined/raw string). #409's fleet
  capsules are now partial: single/parallel/chain fleets,
  live rows, recent-tools ring, rollup, `Ctrl+O` reports, whole-fleet abort,
  the self-restoring working caption, and role presets landed; the row is
  done.
- **Closed since the inventory**: #1 (`lca acp` — ACP stdio server over `lca-sdk` with native framing, sessions, streaming updates, cancel, resume/list and permission flow), #5 (`extensions/session-query` moved onto
  generic ad hoc `fs` path grants - user-attached exact path, read or
  read-write, per project and extension, revocable; the interim
  `lca:host/session-archive` interface was withdrawn inside the unreleased 0.7
  development window), #4 (`extensions/time-aware` plus the additive
  `lca:host/clock` interface and the hooks-world `clock`/`state`/`session-turns`
  imports), #193 (`extensions/claude-plugins` plus the additive `net` import
  on the `command` world, project `.lca/skills` and `.lca/mcp.json` writers),
  #54 slice 1 (`extensions/batch`, the deterministic `batch` tool over
  `capabilities.tools`; the JS runtime stays #192),
  #223 (`extensions/patch` plus the `fs`
  `delete` capability, ADR-0059), #224 (`extensions/revert` plus the additive
  hooks-world fs/log/session-turns imports, `session-turns.session-id`, and
  off-loop dialog commands), #364 (`extensions/webkanban`, the `kanban` tool
  plus the embedded polling web board over `serve-http`), #372 (scrollback
  toast/padding/Termux/clear_on_shrink
  plus redraw forensics and the global debug chord), #404 (all rows `done`, its one remaining
  `absent` row re-classified `not-applicable` - LCA has no stacked TUIs to flush),
  in slices `a8ad61e1`/`8f3380df` (export state + theme), `57966b3b` (export
  navigation) and the slice-3 commit (nested micro-costs, the hub download race
  and the MCP warning gate).
- **Partial with a named next step** (the ones a brief can aim at directly):
  #395's 2-line rows and colour coding. **#397 is complete** (the copy slice
  closed descriptions cost/scope/alternative with live key names, actionable
  empty states and `none`/`N configured` collection summaries). **#407 is
  complete**: the animation budget, UI lifecycle leases, focus batons,
  tool-renderer overrides, `!` interactive detector and the editor-component
  override all landed.

## #5 — cross-session query via generic ad hoc fs path grants

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Generic ad hoc fs path grants: attach an exact file/dir to one extension under a user-chosen scope and mode, persisted per project+extension in `grants.json`, live per call, revocable via CLI and `/grants`; fixed scopes unchanged; escape/symlink/read-mode refusals; unattached scope refused by name and recorded | done | `an_attached_directory_resolves_under_its_scope_and_confines_children`, `a_read_grant_refuses_write_and_a_read_write_grant_allows_it`, `a_symlink_escaping_the_attached_root_is_refused`, `an_attached_state_dir_path_is_allowed_while_unattached_state_paths_stay_refused`, `path_grants_persist_per_project_and_extension_and_revoke_removes_them`, `path_grant_validation_refuses_reserved_names_and_missing_paths` (`lca-permissions`), `attaching_a_directory_then_reading_a_file_under_it_succeeds`, `writing_and_deleting_under_a_read_grant_refuse`, `a_path_escaping_the_attached_root_including_a_symlink_refuses`, `a_non_attached_state_dir_path_refuses_and_an_explicitly_attached_one_succeeds`, `revoking_an_attached_path_stops_access`, `an_unattached_scope_name_is_refused_by_name_and_recorded`, `a_read_write_attachment_marks_the_engine_as_mutating` (`lca-tools`), `an_empty_fs_table_declares_fs_with_no_fixed_scopes`, `a_manifest_cannot_declare_a_path_scope` (`lca-ext-host`), `path_grants_attach_persist_list_and_revoke_in_the_shared_store`, `the_ext_path_grant_subcommands_parse` (`lca-cli`) | a full extension-settings UI for path grants and per-call arbitrary-path prompts are named not this slice |
| Empty `[capabilities.fs]` declaration (no fixed scopes), schema/consent/authority entries, exact-path consent sentence naming scope/path/mode, `/grants` + `lca ext paths`/`grant-path`/`revoke-path` | done | `an_empty_fs_table_and_an_adhoc_path_grant_have_honest_consent_lines` (`lca-registry`); `docs/usage.md` and `docs/capabilities.md`; `schemas/extension-manifest.schema.json`, `crates/lca-registry/src/consent.rs`, `crates/lca-cli/src/ext/manage.rs`, `crates/lca-cli/src/tui/hooks.rs` | — |
| Bespoke `lca:host/session-archive` interface and `session-query` capability withdrawn inside the unreleased 0.7 window; docs/ABI note that no interface survives; tool-world guest maps/fixtures rebuilt | done | `the_session_query_extension_uses_the_generic_ad_hoc_fs_grant_not_a_session_interface` (`lca-regressions`), `wit/world-tool.wit`, `wit/CHANGELOG.md`, `docs/abi-versioning.md`; `scripts/wasm-check.sh` (18 fixtures match) | — |
| `session-query` extension over the ad hoc `sessions` scope: guest-side JSONL parse keeping only user/assistant text (no reasoning/tool schema), list newest-first with bounded previews, read turns, search hits with id+turn+snippet, unknown/malformed ids refused by name, caps (rows/hits/sessions/bytes/turns/messages), attach hint and no data without a grant | done | `the_wasm_session_query_guest_reads_a_seeded_sessions_dir_through_the_ad_hoc_fs_grant`, `without_an_attached_grant_the_tool_refuses_with_the_attach_hint_and_no_data`, `the_session_query_tool_output_is_compact_and_stripped_and_reports_caps`, `the_session_query_budgets_cap_rows_hits_sessions_and_bytes`, `the_native_session_query_answers_the_same_compact_output_as_the_wasm_guest`, `the_native_and_wasm_session_query_tool_schemas_agree`, `the_manifest_declares_fs_with_no_fixed_scopes` (`session-query`), `the_session_query_tool_refuses_without_grant_and_is_stripped_with_one` (`lca-regressions`); committed fixture + `fixture_current` probe pin, catalog/CI/publish bookkeeping | honest projection limits (no fork ancestry, compaction summaries, context edits, branch navigation, or current-session exclusion without the host) are documented; cross-machine sharing, writing/editing/forgetting sessions, semantic search, and a UI command are named not this slice |

## #1 — `lca acp` (Agent Client Protocol stdio server)

| behaviour | state | evidence | what is left |
|---|---|---|---|
| Native stdio JSON-RPC 2.0 framing (no new dependency), protocolVersion 1 negotiation, no auth methods; unknown majors refused | done | `the_stdio_framer_handles_split_merged_and_escaped_newline_messages`, `initialize_negotiates_protocol_version_1_and_refuses_an_unknown_major`, `an_unknown_method_and_invalid_json_answer_json_rpc_errors_and_auth_methods_are_refused` (`lca-cli`); `docs/acp.md` dependency decision | — |
| `session/new` → `session/prompt` streams user message, text deltas, tool call rows, terminal idle update and matching prompt stop reason | done | `session_new_prompt_streams_deltas_tool_calls_and_a_terminal_idle_update` (`lca-cli`) | — |
| `session/cancel` mid-tool-call aborts to idle and the next prompt works; idle cancel is a no-op | done | `session_cancel_mid_tool_call_aborts_to_idle_and_the_next_prompt_works` (`lca-cli`) | — |
| `session/resume` reattaches and `session/list` lists prior sessions; unknown ids refused by name | done | `session_resume_reattaches_a_prior_session_and_session_list_lists_it` (`lca-cli`) | — |
| Permission-gated tool calls surface `session/request_permission` with named allow/deny options and honor allow/deny; malformed options refused by name | done | `a_permission_gated_tool_call_surfaces_a_request_permission_and_honors_allow_and_deny` (`lca-cli`) | — |
| Client-supplied `mcpServers`, client `fs/*`/`terminal/*`, history replay on resume, pagination, auth methods, v2-unstable features | named not this slice | `docs/acp.md` limits; `session/new` refuses non-empty `mcpServers` by name | follow-up when an editor integration needs them |

## The next two, in order

1. **#395's close-out** (2-line rows and colour coding are the only rows left;
   the hinge panel is deliberately out of the epic). Everything else in the
   picker - tree, streaming, touch, scope, rename, full-text - is done, so the
   remaining work is cosmetic and can ride any future UI slice.
2. **The script engine** or **#395's close-out**; #409's feature rows are all
   done (two documented partial seams remain: host-owned plan badge/HUD and
   multi-fetch result relay) and #407 has no rows left.

Deliberately **not** next: the fleet capsules (#409) and the remaining script
engine phases (#192 P1-P3; P0's pinned QuickJS fixture landed, #54 slice 1's
deterministic `batch` tool shipped, and ADR-0060 carries the phase plan). Both
need an owner decision and a new subsystem, not a slice of an existing one;
starting either before the two above would repeat the pattern this cycle exists
to stop — a brief aimed at text rather than at the tree.
