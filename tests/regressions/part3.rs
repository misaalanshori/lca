//! Regression guards, part 3 of 4.
//!
//! `mod.rs` is the index and hit gate 11's 1,200-line ceiling purely by being
//! append-only - one entry per shipped defect. These entries are split by
//! generation, not by meaning: nothing inside changed, only which file the `mod`
//! lives in. New guards append to the last part.

// Gh #459: the MCP error path reads a live child's stderr without waiting, so a
// silent failure lands `Failed` instead of hanging on `Connecting`.
#[path = "459-stderr-tail-never-blocks.rs"]
mod stderr_tail_never_blocks;

// Gh #405: macOS screenshot path variants and streaming-text safety, plus guards
// for the two behaviours the issue says are already at parity with pi.
#[path = "405-platform-paths-and-stream-safety.rs"]
mod platform_paths_and_stream_safety;

// Gh #402: a cache miss names its cause, once per cause, with counted-by-design
// worded as cost rather than as a defect.
#[path = "402-a-miss-names-its-cause.rs"]
mod a_miss_names_its_cause;

// Gh #489: the RPC loop must poll its turn future in place; a `take()` inside a
// `select!` branch drops the turn and the session's state with it.
#[path = "489-rpc-turn-future-is-never-dropped.rs"]
mod rpc_turn_future_is_never_dropped;

// Gh #481: from `$HOME` the user config is not a project config - the project
// layer does not exist when the two paths name the same file.
#[path = "481-user-config-is-not-a-project-config.rs"]
mod user_config_is_not_a_project_config;

// Gh #484: every extension that reads the environment declares it, or its read is
// gated out of the sandboxed build - the class-level audit behind #461 and this.
#[path = "484-every-env-read-is-declared.rs"]
mod every_env_read_is_declared;

// Gh #476: a capability call made from inside a runtime poll returns instead of
// unwinding - `/mcp` → Sign in used to kill the whole TUI session.
#[path = "476-a-capability-call-never-unwinds-a-ui.rs"]
mod a_capability_call_never_unwinds_a_ui;

// Gh #454: `ToolAnnotations` decodes the camelCase spelling every real payload
// uses, and still accepts the snake_case one this tree's fixtures wrote.
#[path = "454-annotations-decode-in-the-spelling-they-are-sent.rs"]
mod annotations_decode_in_the_spelling_they_are_sent;

// Gh #461: the provider declares the environment it reads, so the WASM guest sees
// it - and the hardcoded workaround that existed without it stays gone.
#[path = "461-workaround-deleted-capability-took-over.rs"]
mod workaround_deleted_capability_took_over;

// Gh #463: from `$HOME` the project-extension directory is the data home, so the
// scan read the install tree and wrongly warned for every installed extension.
#[path = "463-data-home-is-not-a-project.rs"]
mod data_home_is_not_a_project;

// Gh #458: a flag whose value is a program (or a shell string) reviews -
// `vim -c ':!id'`, `tar --to-command=id`, and the four sibling tar flags the
// enumeration found.
#[path = "458-program-valued-flags-review.rs"]
mod program_valued_flags_review;

// Gh #467: the discovery origin fallback parses instead of pattern-matching, so
// the last resort can succeed, and its branch is covered by a row.
#[path = "467-origin-fallback-reachable.rs"]
mod origin_fallback_reachable;

// Gh #412: `/persona` applies a bundle of model, thinking, loadout and
// instructions atomically, or nothing at all.
#[path = "412-persona-bundle-atomic.rs"]
mod persona_bundle_atomic;

// Gh #411: the diagnostic bundle is scrubbed before it is written, and the user
// inspects it first - while the session log on disk is never touched.
#[path = "411-bug-bundle-redaction.rs"]
mod bug_bundle_redaction;

// Gh #410: a key hint resolves from the live keybinding manager, so a rebind
// reaches every label - and the lying `key_text` free function is gone for good.
#[path = "410-key-hints-resolve-live.rs"]
mod key_hints_resolve_live;

// Gh #447: the real-terminal harness's readiness primitives exist in one place,
// the class they close is routed through them, and their negative behaviour (a
// pane that never settles must fail, not hang) is still pinned.
#[path = "447-readiness-primitives.rs"]
mod readiness_primitives;

// GitHub #449: two `conformance_diff` rows compiled the WASM fixture more than
// once, so they sat at ~1.6x nextest's default cap and timed out on a loaded
// runner. The measurement put the cost in `wasmtime::component::Component::new`
// (~6 s a compile in a test build), on a fresh *or* reused engine alike, and
// nextest forks a process per row - so the only reducible part was the
// redundant loads inside the two rows, and sharing them removed the need for
// any budget raise at all. The guard pins the compile count per row (a
// structural property, not a stopwatch, which would re-create the fragility).
#[path = "449-conformance-rows-compile-once.rs"]
mod conformance_rows_compile_once;

// GitHub #303 (NFR-24): `SharedPrompt` is the object every capability engine
// holds, and its `ask_annotated` was the trait default - so it dropped tool
// hints and called plain `ask`, and a user approving an MCP call never saw the
// server's `destructive`/`read-only` declaration. The delegation landed in
// `ba7f7fce`; this guard covers what that row does not: a *denying* prompt
// stays denying under every hint (ADR-0047's no-bypass line, which the landed
// allowing-prompt row cannot prove), plus the empty slot, the `None` shape, the
// lock discipline, and the class sweep that found `CallbackPrompt` in `lca-sdk`
// still relying on the default.
#[path = "303-shared-prompt-forwards-annotations.rs"]
mod shared_prompt_forwards_annotations;

// GitHub #294: a preset's declared `env` names were parsed and never read
// (fixed in e51dcab5, gh #292), its `supports_reasoning` declaration was inert
// because the reasoning gate read a static environment-derived setting instead
// of the resolved profile's preset, and the `ollama`/`lmstudio` presets could
// not discover models because the manifest declared `net` for one internet host
// and `net` refuses a loopback address by design (FR-PERM-13). The manifest now
// carries `net-local` for exactly `localhost` and `127.0.0.1` - not a CIDR, not
// `*.local` - and the guard asserts the declared set, because a too-broad grant
// would pass a behaviour-only row.
#[path = "294-preset-env-and-local-discovery.rs"]
mod preset_env_and_local_discovery;

// GitHub #365: inline *program text* carried as a positional argument
// auto-approved in a trusted folder. gh #347 policed flag-carried inline eval
// (`python3 -c`) through `INTERPRETER_EVAL_FLAGS`; `awk 'BEGIN{system(...)}'`,
// `sed 's/x/y/e'` and friends carry the same unfile-able code positionally and
// were never classified. The refuse-set is extended the way #347 extended it -
// a known program-text interpreter reviews unless its program arrives as an
// in-workspace file - because a "does this parse as a program" heuristic cannot
// be proven and fails open. Enumerating the cases also found a sharper hole in
// the same family: a denied program behind a wrapper (`timeout 5 curl ...`)
// auto-approved, since the wrapper is the program and `curl` was just an
// unclassified argument.
#[path = "365-inline-program-text.rs"]
mod inline_program_text;

// GitHub #170: a sandboxed WASM extension got an empty `WasiCtx`, so
// `std::env::var` always answered `NotPresent` inside a component while a
// native-linked extension read the host environment directly - the same
// provider worked compiled-in and broke as a `.wasm`. The fix is a real
// capability (#170 is a p2 capability addition, so it carries the catalog's
// seven obligations: ADR, catalog entry, schema section, consent text, denial
// behaviour, conformance entry, threat-model row). The model is *declared exact
// names forwarded at instantiation*, enforced by context construction rather
// than by a check, needing no new WIT import because `wasi:cli/environment`
// already exists. Wildcards are refused for the same reason `net`'s bare `*`
// was; an unset key is absent rather than `Some("")`; declared is not granted;
// and the ambient environment is never forwarded, not even `PATH`.
#[path = "170-env-capability.rs"]
mod env_capability;

// GitHub #363: an extension had no way to *receive* an HTTP request. `net` and
// `net-local` point outward, and `oauth`'s listener exists for one redirect and
// serves a page the host wrote, so a browser UI, a webhook receiver, or a
// documentation viewer could not be built as a WASM extension at all. The fix
// is a capability whose *grant is an export*: the host owns the loopback
// listener, routes `/<session-id>/<extension-name>/`, strips the prefix, and
// calls the extension's handler with a request record. The direction is
// inverted relative to every other capability, which is why the obligation
// rows here are wire-level: the bind address, the mandatory token, the `Host`
// rebinding check, the stripping contract, the port fallback, the no-free-port
// degradation, and clean shutdown. ADR-0049 records why loopback plus a token
// is the minimum rather than loopback alone: a page the user already has open
// can POST to 127.0.0.1 without a preflight.
#[path = "363-inbound-http-capability.rs"]
mod inbound_http_capability;

// GitHub #418 Phase G: the `/mcp` manager modal, and the boundary it sits on.
// Bare `/mcp` was a flat text block; it is now a server list, a per-server detail
// with the actions that state supports, a tool inspector, an exposure picker, and
// an OAuth sign-in screen with a paste field for the SSH case.
//
// The rows here are cross-crate on purpose. `lca-ui`'s own module has the screen
// journeys; what no single crate can check is the contract *between* them: the
// picker's four levels are the config parser's four, the documented transient
// statuses are the function's, the manager's modal types carry data rather than
// display instructions (ADR-0047's boundary, expressed where a test can read it),
// and the scriptable verbs still answer with a notice rather than a widget.
#[path = "418-mcp-manager-modal.rs"]
mod mcp_manager_modal;

// GitHub #404 gap 1: nested calls must not flood the transcript. A tool that
// makes ten nested calls produced eleven cards: gh #77 delivered the linkage
// (`ToolCall.parent_call_id`, `ToolResult.nested`) but nothing in the interface
// read it, so a codemod script that greps twenty times buried its own result
// under twenty cards.
//
// The rendering rows live beside the code (`transcript::nested_tests`). These
// guard the part a single crate cannot see: that the interface *consumes* both
// halves of the linkage at all (a perfect checklist fed by nothing is the state
// the tree was in for the issue's whole life), that the collapsed bound exists
// and keeps the tail (#391's rule reused, not re-derived), and that every child
// state has a glyph as well as a colour (NFR-28).
#[path = "404-nested-call-flood.rs"]
mod nested_call_flood;

// GitHub #464: the footer's `tok/s` cell reported 5,263,158 on a live session.
// The meter opened its window in the interface thread, which drains a bounded
// channel in a burst, so a finished response's deltas all landed within
// microseconds of each other; hidden reasoning tokens were in the numerator
// while their time was not. The authoritative span is now stamped where the
// stream is consumed, carried on the call's own `Usage` extras, and the
// interface divides provider tokens by it. The rendering rows (impossible
// number, zero span, the stale reading) live beside the code in
// `lca-ui/src/footer/meter.rs`.
#[path = "464-tokens-per-second-plausible.rs"]
mod tokens_per_second_plausible;

// GitHub #462: the tab-switch refusal defeated the primary reason tabs exist.
// #209 specified that switching tabs while an agent generates in Tab 1 does not
// cancel Tab 1's turn - it keeps streaming in the background, its item pulses,
// and an unread badge appears when it settles. The shipped implementation
// refused `open_tab`, `select_tab`, and `close_tab` mid-turn instead, and
// `chat_tab_tests::tab_moves_refuse_mid_turn` pinned that refusal as expected
// behaviour (sanctioned to change by this cycle's brief).
//
// The turn now belongs to the tab: `begin_turn` pins the owner, every event is
// routed by it, a background tab carries its own transcript and session totals,
// and `Ctrl+C` cancels only what the reader can see. The behaviour rows live
// beside the code (`chat::tests::tab_tests`); this file guards the wiring at
// the seams - the key handler, the tab bar, and the per-session accounting.
#[path = "462-background-turns-across-tabs.rs"]
mod background_turns_across_tabs;

// GitHub #456: the native provider path assembled its capability grants by hand
// and let `..Default::default()` absorb what it forgot, dropping `net_local`
// (and `net_declared`) while the WASM host copied both. A provider declaring
// `[capabilities.net-local]` therefore worked as a `.wasm` and silently failed
// as a built-in - the worse half of the #170 class, because a capability went
// *missing* rather than a feature. #294 had just added exactly that grant to
// `openai-compatible` for its `ollama`/`lmstudio` presets, so the native build's
// local-preset discovery was broken at the time this was filed.
//
// The fix is one shared constructor (`Manifest::capability_grants`) so a new
// grant field fails to compile rather than being silently omitted. The
// deliverable is the equality row: native and WASM assembly compared field by
// field over a manifest that populates every capability the schema allows.
#[path = "456-capability-parity-across-delivery-modes.rs"]
mod capability_parity_across_delivery_modes;

// GitHub #477: the pty read loop had no yield and treated the first "nothing
// yet" as the end of the stream. Two defects, one site, and the second one is
// what macOS CI caught: `echo pty-ok` exited 0 and its output was simply
// missing (`"exit 0 "`). The host answered "the session ended" from a single
// syscall's view; the conformance guest looped on that answer with no wait, at
// a measured 584,352 calls per second.
//
// The fix moves the answer to where the facts are - a read says done only when
// the child has exited *and* the buffer is drained, and waits when nothing is
// coming yet - so a caller written the naive way (loop until `None`) is
// correct by construction.
#[path = "477-pty-read-waits-and-drains.rs"]
mod pty_read_waits_and_drains;

// GitHub #406: the text clipboard write spawned a helper per copy
// (`pbcopy`/`clip`/`wl-copy`/`xclip`/`xsel`) while `arboard` - already a direct
// `lca-cli` dependency, already doing the *image* read - sat linked and unused.
// On a machine with none of those five (most Linux boxes, every container) a
// copy degraded to OSC 52 or failed outright for no reason. The fix is seam
// routing: one in-process backend, the helper ladder deleted, and a bound on the
// read so a hung X11 selection owner cannot freeze the interface.
#[path = "406-clipboard-through-the-linked-backend.rs"]
mod clipboard_through_the_linked_backend;

// GitHub #496: a compaction that happens while the user is in the session
// rendered nothing. `apply_turn_event` mapped `CompactionStarted |
// CompactionEnded` to `{}` as "reconstruction events for headless/rpc; rendered
// elsewhere" - but the live path is exactly where the user is when a threshold
// or overflow compaction fires, and the transcript they are reading has just
// been summarized underneath them. The replay path was already correct, so the
// fix adds a bare marker (reason and success, no summary) on the live path and
// pins replay so the working half cannot be traded away.
#[path = "496-live-compaction-marker.rs"]
mod live_compaction_marker;

// GitHub #409's first slice: a plan-mode badge over the regions that already
// exist. The issue is three features (badge, live todo widget, parallel subagent
// fleet capsules) with an `abi-0.7-breakage` label for a possible dedicated dock
// region; this takes the badge alone, driven by an extension through the
// existing `ui` world, because that is the smallest thing that proves the
// pattern. The guard here is the repo-level half - no ABI change, no new widget
// kind - because a behaviour row cannot see a region being added to make a badge
// nicer. The render rows live in `extensions/ui-example/tests/plan_badge.rs`,
// where the extension is first-class.
#[path = "409-plan-mode-badge.rs"]
mod plan_mode_badge;

// GitHub #407 pattern 3: `!vim`, `!git add -p` and `!... | less` hung, because
// every `!`/`!!` command went through `spawn_direct`'s pipes. A fullscreen
// program on a pipe either refuses or blocks for keystrokes that never arrive -
// a hang, with the interface still drawing so the user cannot tell slow from
// wedged. The fix is detection (a small explicit list, a `!i` opt-in, and a
// pipe-tail check, per pi's `isInteractiveCommand`) plus a handoff that reuses
// `$EDITOR`'s stop/run/start rather than growing a second one. Patterns 1 and 2
// of the issue stay open.
#[path = "407-interactive-shell-tty.rs"]
mod interactive_shell_tty;

// GitHub #502: the `@`-file fuzzy walk starved the match it should find. Its
// budget counted **matches** (`out.len() > 200`), so a wide shallow directory at
// the root spent the whole budget on scattered-letter hits and the walk never
// descended to a nested file the query named - `@mai` listed
// `home/.lca/private/mcp` and friends and never `src/main.rs`, while bare `@` did
// list it. The matcher was right; the walk order was wrong. The fix bounds
// **work** (visited entries and directories, each level sorted, breadth-first)
// rather than discovery, which also makes the result deterministic instead of
// `read_dir`-dependent.
#[path = "502-fuzzy-walk-budget.rs"]
mod fuzzy_walk_budget;

// GitHub #398 (gap 1): the sign-in URL over SSH/tmux. A 250-character OAuth URL
// wraps across three or four rows in the login modal; dragging the mouse across
// them grabs the `\n`s at the soft-wrap seams plus the modal's padding and `│`
// borders, and `OSC 8` click-through is unavailable exactly where this matters.
// The URL is the only way to finish the login, so the user had to reconstruct it
// by hand. Gap 1 fixes the two halves that matter: a one-key copy of the exact
// unwrapped URL with in-place `Copied URL to clipboard` feedback, and a short
// clickable label gated on the terminal actually forwarding `OSC 8`. Gaps 2-5
// (cumulative login history, expand-during-confirm, credential provenance, lazy
// themed text) stay open and are listed in the batch report.
#[path = "398-oauth-url-copy.rs"]
mod oauth_url_copy;

// GitHub #408: the trigger-provider seam (the in-process half). These rows read the
// source because the promise is about *shape*: a later cycle could pass every
// behavioural row while turning the decorator into a registry, unguarding the
// trigger validator, or letting the chain own `@`. The WIT import and the
// `autocomplete.trigger` capability are the deferred half (see the report).
#[path = "408-trigger-provider-seam.rs"]
mod trigger_provider_seam;

// GitHub #393: a compaction summary collapses to one self-describing card instead
// of printing a wall of prose the reader has already watched happen. These rows
// guard the shape - the default stays collapsed, the stored record does not
// change, the card reuses the tool-card override lifecycle rather than growing a
// second one, and the live and replay paths build the same card. A branch summary
// gets the same treatment; before this it rendered nowhere at all.
#[path = "393-compaction-card-collapses.rs"]
mod compaction_card_collapses;

// GitHub #395 (gap 1): threaded forks in `/resume`. The picker was a flat
// chronological list, so a fork family - the ordinary case after a few `/fork`s -
// showed the parent and its children as unrelated rows and the only ordering was
// last-write time. It is a tree now: parent heads a block, children hang under it
// with `│/├─/└─` connectors, families sort by their **subtree's** latest activity
// (a busy fork lifts its parent), a query flattens to the scored list and clearing
// it restores the tree. The linkage is ADR-0046's `fork-point` record's
// `parent_session` - **not** pi's `parentSessionPath`, which this design has no
// field for - already read into `SessionSummary::parent_session` by the store, so
// no storage change was needed. Gaps 2-5 (streaming progress + touch preservation,
// hierarchy colours, safe delete, scope toggle / rename / full-text) stay open and
// are listed in the batch report.
#[path = "395-fork-tree.rs"]
mod fork_tree;

// GitHub #396: the `/model` search ranks the real model above the proxies that
// resell it, and `/thinking` gains the save-as-default that `/model` already had.
// These rows guard the shapes a behaviour row cannot see: that the search no longer
// matches the display label, that the ranking is scored and stably sorted, that the
// thinking default uses the one persistence path, and that both pickers advertise
// the save from their live bindings.
#[path = "396-model-search-and-thinking-default.rs"]
mod model_search_and_thinking_default;

// GitHub #399: the owner-approved logo and the three-line startup header. The
// brief treats the logo as a **supplied asset**, so these rows guard the three ways
// a supplied asset silently stops being supplied: the grid gets prettified, the
// logo's three colours drift into the theme (the owner was explicit they are icon
// colours), or the Apple_Terminal fallback turns back into a guess. Behaviour rows
// live beside their modules - `logo_tests`, `startup_header_tests`,
// `startup_header_wired_tests`, and `terminal_tests`.
#[path = "399-logo-and-startup-header.rs"]
mod logo_and_startup_header;

// GitHub #266: a disabled extension runs nothing, and stays disabled however late
// it is registered. The primary half (MCP spawns nothing) landed as `16fc841e`
// with behavioural rows in `crates/lca-cli/tests/mcp_enablement.rs`; this file
// guards the seam that keeps the *next* registration path honest
// (`registry::register_gated`), plus the ordering property that makes disablement
// real rather than reported.
#[path = "266-disabled-extension-runs-nothing.rs"]
mod disabled_extension_runs_nothing;

// GitHub #331: the fullscreen tab bar takes a row from the transcript window, and
// four sites each computed that window themselves - three of them without the tab
// term - so clicks landed a row off, the top stepper never fired, the scroll extent
// was one short, and tooltips fired a row low. The behaviour rows live in
// `crates/lca-ui/src/chat_offset_tests.rs`; this file guards the *design* (one
// function, conditional on the renderer), because four green symptoms still leave a
// fifth copy of the arithmetic waiting to be written.
#[path = "331-tab-row-offset.rs"]
mod tab_row_offset;

// GitHub #329: the Extension Hub filter typed `[` on unhandled keys. The arm scanned
// raw input bytes for the first printable character, so an ANSI sequence's second
// byte (`[`) became text. The field now takes parsed text
// (`printable`/`paste_text`), the path every other inline field already used - which
// is why they were immune. Behaviour rows live in `chat_hub_tests.rs`; this file
// guards the shape and proves the character-blacklist "fix" stays rejected.
#[path = "329-hub-filter-takes-parsed-text.rs"]
mod hub_filter_takes_parsed_text;

// GitHub #332: `/reload` re-read the key map and replaced `Chat::keybindings`, while
// `Chat::editor` kept the map it was built with - one fact with two owners and nothing
// keeping them equal. The instance was already fixed by gh #410's single setter; what
// this file guards is the *seam*, so the next place that replaces the map cannot forget
// again: the field is no longer `pub`, exactly one function writes it, that function
// updates all three holders, and the editor holds no parsed-binding cache that would
// need its own invalidation. Behaviour rows: `crates/lca-ui/src/chat_reload_keys_tests.rs`.
#[path = "332-reload-rebinds-editor.rs"]
mod reload_rebinds_editor;

// GitHub #371 bugs 1 and 2: the fullscreen-free renderer recorded the caret's
// *requested* row while the terminal clamped the result at the viewport top, so the
// next frame's diff started from a screen row that never existed and the differential
// rendering desynchronised permanently; and the painted caret closed reverse video with
// a full `\x1b[0m`, stripping the style of everything after it. Behaviour rows live in
// `main_screen.rs` and `widgets/editor.rs`; this file guards the two shapes that would
// let either come back. Bug 3 (overlay marker ownership) landed on top and added three
// shape guards here; bug 4 (`show_hardware_cursor`, the accessibility opt-in) closed the
// issue and added two more - the key travels config -> caret, and `/settings` offers it.
#[path = "371-caret-row-and-sgr-close.rs"]
mod caret_row_and_sgr_close;

// Gh #388 gap 1: the separator's status and its `↑ N more` badge coexist on one
// row instead of overwriting each other.
#[path = "388-status-badge-coexistence.rs"]
mod status_badge_coexistence;

// Gh #372 bug 1: a toast must never wipe the scrollback. The painter's parameter
// is a screen slice by contract, and the scrollback path slices the frame out.
#[path = "372-toast-does-not-wipe-scrollback.rs"]
mod toast_does_not_wipe_scrollback;

// Gh #373 bug 1: a spliced overlay lands at its column, not at the end of the row's
// text; both seams go through the style-tracking instrument.
#[path = "373-splice-pads-to-column.rs"]
mod splice_pads_to_column;

// Gh #375 gaps 2 + 4: the scrollbar column keeps the block's background (the
// 1-cell hole down a shaded block's right edge), and plain Home/End belong to the
// editor while the viewport's top/bottom move to Ctrl+Home/Ctrl+End.
#[path = "375-scrollbar-background-and-home-split.rs"]
mod scrollbar_background_and_home_split;

// Gh #378 gaps 1-2: the width fast path allocates on nothing and declines rather than
// guessing an escape length; an SGR arriving at the slice seam keeps its order.
#[path = "378-fast-path-and-sgr-order.rs"]
mod fast_path_and_sgr_order;

// Gh #377: a binding on a shifted symbol (`?`, `ctrl+?`, `alt+~`) can be written down
// naturally and matches, through one shared rule for both key protocols.
#[path = "377-shifted-symbol-bindings.rs"]
mod shifted_symbol_bindings;

// Gh #383 gap 1: `Ctrl+W` deletes a segment, not a path - one classifier for
// `Alt+Left`, `Alt+Right` and deletion, with punctuation as its own class.
#[path = "383-word-motion-segments.rs"]
mod word_motion_segments;

// Gh #379 gap 1: the terminal colour query is a lifecycle closed by a DA1 sentinel,
// with one recogniser for every reply kind - so a slow link's answer still lands and a
// stray OSC 11 from a child process cannot repaint the palette mid-session.
#[path = "379-colour-query-lifecycle.rs"]
mod colour_query_lifecycle;

// Gh #370 flaw 1: the loop blocks on every source it has, not stdin alone - so a
// streamed token, a shell chunk or a permission request wakes it instead of waiting for
// the 50 ms tick; input is still tried first, and 200 ms of idle still paints nothing.
#[path = "370-loop-wakes-on-every-source.rs"]
mod loop_wakes_on_every_source;

// GitHub #384: table layout measured `natural`/`min_word` on raw Markdown,
// so one linked cell starved every other column.
#[path = "384-table-measures-rendered-cells.rs"]
mod table_measures_rendered_cells;

// Gh #367: on a terminal that cannot report the Shift modifier (Apple's Terminal.app,
// Windows consoles), `Enter` inserts a newline instead of submitting - the scoped,
// overridable policy that replaces a silent data-loss bug.
#[path = "367-enter-policy-on-shift-blind-terminals.rs"]
mod enter_policy_on_shift_blind_terminals;

// Gh #538: `terminal.clear_on_shrink` was implemented in the renderer (gh #372 bug 4)
// but nothing in production called the setter, so the documented key was inert. The
// wiring is one line; these rows pin the *path*, because a row that sets the flag by
// hand is exactly how the gap survived a cycle.
#[path = "538-clear-on-shrink-is-wired.rs"]
mod clear_on_shrink_is_wired;

// Gh #374 gap 1: leaving fullscreen wrote only the visible `height` rows and
// stripped every colour on the way out - a 200-line session became 24 uncoloured
// rows in the scrollback. These rows pin the seams: the narrow strip, the
// document rather than the frame, the one synchronized block, and the host that
// has to feed it.
//
// Gap 2 followed in the same file: `FOCUS_OUT` wiped a finished selection. That
// one had a shape worth remembering - the guarded `clear()` alone would have been
// dead code, because the host never dispatched the sequence to the renderer and
// the alt screen never asked the terminal to report focus. The two focus rows pin
// the dispatch and the `?1004h` request as well as the guard.
#[path = "374-fullscreen-exit-handoff.rs"]
mod fullscreen_exit_handoff;

// Gh #382: the composer's window (a cap already established by #388 gap 1, pinned here
// from the widget's side), the autocomplete that survives a caret move, and a click on a
// wrapped continuation row. The convergence question is the point: one cap in the
// renderer, one refresh-or-close helper, one "last row" predicate.
#[path = "382-composer-window-and-caret-seams.rs"]
mod composer_window_and_caret_seams;

// Gh #324 gap 1: every inline image used `i=1` and claimed one row, so a second
// image overwrote the first's texture and the entry after each one painted over
// it. Identity is now derived from the payload *and* the cell scale (stable, so a
// repaint places rather than re-uploads), and the render returns the reservation.
// The two halves are one defect: fixing the id alone leaves every multi-row image
// sliced by its successor.
#[path = "324-image-identity-and-rows.rs"]
mod image_identity_and_rows;

// Gh #270: the `/` completion list was built with positional inserts whose indices
// collided, so the menu's order was a scramble no reader could predict - and eight
// routed commands (`/label`, `/labels`, `/jump`, `/rename`, `/persona`, `/ext`,
// `/marketplace`, `/quit`) were never in it at all. One ordered literal now, plus
// the coverage direction #443's guard did not cover: every name the router answers
// must be completable.
#[path = "270-completion-list-coverage.rs"]
mod completion_list_coverage;

// Gh #390: a `length` stop had no representation in the protocol at all, so a
// truncated answer was silent, a call cut mid-arguments looked runnable, and the
// turn re-attempted it in a loop. And a diagram drafted in reasoning is source, not
// a second drawing (pi skips mermaid for `assistant-thinking`).
#[path = "390-truncation-banner-and-reasoning-draft.rs"]
mod truncation_and_reasoning_draft;

// Gh #368: three ways input reassembly corrupted typed input - a split reply's tail
// typed into the prompt, an introducer with no terminator swallowing every
// following keystroke, and Kitty flag 4's colon form inserting a character twice.
// The behavioural rows live in `stdin_buffer/recovery_tests.rs`; this pins the
// recovery's split shape, the two new reply families, the terminator table, the
// colon grammar, and the order that keeps #366's drop intact.
#[path = "368-input-reassembly.rs"]
mod input_reassembly;

// Gh #339: a cleanup batch, and the two cleanups whose fix is a deletion. The
// record vocabulary had a second 20-arm copy and could only drift silently; the pending
// session had an empty-path fallback that would have written `log.jsonl` into the
// process's own directory. Behavioural rows live beside the code; these pin that the
// deleted shapes stay deleted.
#[path = "339-deleted-duplicates.rs"]
mod deleted_duplicates;

// Gh #351 finding 1: the webfetch harness could only express one of the two ways a
// body ends, so every row exited through the input cap and the complete-fetch path had
// never run. Closing the gap exposed a defect instead of just a gap: the 1 MiB input cut
// was **silent** whenever the converted text stayed under 50 KiB, so a boilerplate-heavy
// page came back as an empty string with no marker. The behavioural rows live in
// `extensions/webfetch/tests/webfetch.rs`; this file pins the two distinct markers, that the input
// one survives the output bound, and that "the page continued" is asked of the transport
// rather than inferred from the loop's budget.
#[path = "351-webfetch-input-cut-is-reported.rs"]
mod webfetch_input_cut;

// Gh #582: `lca mcp list` borrowed the 10-second first-turn window as its handshake
// window, so a healthy server that needed 11 s was reported `connecting`, exited 1, and
// never connected on any later run - which is what made `main` red on `windows-latest`
// with an empty stderr. The behavioural rows drive the real binary
// (`crates/lca-cli/tests/mcp_cli.rs`: a slow-but-healthy server, and a failing one whose
// message now names the cause); this pins the number, its agreement with the HTTP default
// it was supposed to match, and the sentence that explains a `connecting` row.
#[path = "582-mcp-list-window.rs"]
mod mcp_list_window;

// Gh #405 gap 4, second round: where the characters were actually lost. The text
// accumulator was already correct (200 char-chunks == 1 chunk); `lca-core`'s per-read
// `from_utf8_lossy` was not, and the incomplete-escape sanitizer had two defects of
// its own. This pins the chunking invariant end to end plus the three endings a byte
// stream can have.
#[path = "405-stream-chunk-boundaries.rs"]
mod stream_chunk_boundaries;

// Gh #598: the kitty encoder must not claim a format it was not handed. A JPEG
// arriving through a tool result (the resize path emits one) used to be transmitted as
// `f=100`, the protocol's PNG code, so the terminal dropped the decode and drew
// nothing. These rows drive the **frame**, not the encoder.
#[path = "598-kitty-does-not-claim-png.rs"]
mod kitty_does_not_claim_png;

// Gh #405 gaps 1 and 3: the apostrophe is a code point (so the French screenshot
// stem needs both spellings as *separate candidates*, never a substitution), and the
// Windows/WSL keymap is a **delta** over the one table with a predicate over
// environment facts. These pin the structure the behavioural rows depend on.
#[path = "405-gap1-apostrophe-and-gap3-keymap.rs"]
mod apostrophe_and_keymap;

// Gh #535: a pty's post-exit drain gave a late tail one 4 ms window, and macOS CI
// lost `echo pty-ok` twice in a fortnight (`exit 0` with an empty result). The row
// that failed was not sampling - the conformance guest loops until end-of-stream - so
// the defect was the host declaring the session drained too early. This pins a bounded
// drain phase whose every attempt waits, so it cannot become gh #477's spin.
#[path = "535-pty-drain-window.rs"]
mod pty_drain_window;

// Gh #547: one OS thread per turn polled the cancel flag at 1,000 Hz and the turn
// blocked an async runtime on `join()` at its end. Cancellation is now a callback
// registered on the flag and fired inside `cancel()`, on the cancelling thread -
// and the sync attachment writer stops reporting a create race as a failure (plus
// the async twin's hash is no longer reported before its bytes are readable).
#[path = "547-cancel-listener.rs"]
mod cancel_listener;

// Gh #569: `process_read_stdout`, `process_read_stderr`,
// `process_read_stderr_buffered` and `process_write_stdin` held the shared handle
// table across a **blocking** pipe operation. Reading a silent child's stdout
// held that table for the child's whole lifetime, and `process_kill` - what
// cancellation, a timeout and `mcp`'s `Drop` all call - needs the same table. A
// reader waiting for output, a killer waiting for the lock, a child waiting for
// stdin: `process_kill` had not returned after three seconds. The stream is now
// taken out of the table, used with no lock held, and put back (or left absent if
// the handle is gone).
#[path = "569-blocked-pipe-holds-no-table.rs"]
mod blocked_pipe_holds_no_table;

// Gh #584: an MCP server that connects after `registry::assemble` registered the
// bridge never reached the model - `register` snapshotted `tool_specs()` once, so
// a late landing was missing from `tool_schemas` (never declared) and from `tools`
// (`unknown tool` at dispatch), while `/mcp` honestly showed it connected. The
// bridge now carries a specs **version** (bumped by every row-set mutation), and
// the registry re-plans a handle whose version moved, reusing the registration
// planner so the collision and built-in-shadowing rules are identical.
#[path = "584-late-landing-server-is-declared.rs"]
mod late_landing_server_is_declared;

// Gh #522: a resize that lands while a child owns the tty - the `$EDITOR` prompt handoff,
// an interactive `!` command, a suspend - was seen by nobody. `stop()` joins the reader
// thread and `start()` spawns a new one that seeds its baseline from the size it finds, so
// the change was never "different from" anything, no resize fired, and the resumed frame
// was composed at the width recorded before the handoff. Measured in a real pane: 140-cell
// caps painted into a 60-column terminal, 3 trials of 3; the no-handoff control was clean
// 5/5. `start` now adopts the size the tty has now, before the reader starts.
#[path = "522-resize-survives-the-handoff.rs"]
mod resize_survives_the_handoff;

// Gh #585: `lca mcp list` reported `resources: false` for every server, always - the
// flag came from `transport_of`, which reads a config entry and hard-coded both arms
// to `false`. A config file cannot know whether a handshake offered resources; the
// bridge does. `pi 1.3.0` printed `offers resources` on the same fixture while LCA
// printed nothing, and LCA was the one making a claim. The behavioural row drives the
// real binary over three servers (offers / tools-only / never connects) and asserts
// the text and JSON renderings of one report; this pins that the flag's source is the
// connection, so a future refactor cannot derive it from the entry again.
#[path = "585-mcp-list-offers-resources.rs"]
mod mcp_list_offers_resources;

// Gh #566: the shared subscription guest flattened a `StreamFailure` into a string
// (dropping the `retryable` the turn loop's retry rule reads) and wrote an empty extras
// map on messages whose WIT twin carries `list<extra-pair>` (dropping
// `extras["queue"]`, ADR-0038). Both are WASM/native parity omissions of the gh #316
// class. The behavioural half runs the real turn loop on the pair the guest now
// delivers (429 retries, 401 does not); the structural half pins that the guest keeps
// the failure type and copies the pairs.
#[path = "566-wasm-keeps-retryability-and-extras.rs"]
mod wasm_keeps_retryability_and_extras;

// Gh #574: the near-ceiling `lca-ui` files were split along the seams they already
// had, and 64 public names (`state.rs`'s 55 host-callback aliases and 9 prompt/modal
// structs) moved to sibling files. `state.rs` re-exports every one of them, so a
// caller's path does not move - the pattern `setting_row.rs` already used (gh #30).
// `rustc` proves it for today; this guard proves it stays true, because a name an
// **embedder** uses and this crate does not can vanish from `state.rs` while every
// in-crate file, every test here and `cargo build` stay green.
#[path = "574-moved-state-names-keep-their-paths.rs"]
mod moved_state_names_keep_their_paths;

// Gh #589: the harness's load allowance existed only on Linux. `load_factor()` read
// `/proc/loadavg` and defaulted the absent file to `0.0`, i.e. 1x — so
// `docs/testing-plan.md` §14's promise held on the developer's box and not on the
// macOS/Windows runners it was written for, and every gh #447 readiness primitive
// inherited the blind spot. The rule is now an `Option<f64>` selection with a
// portable scheduling-overshoot probe as the fallback, sampled once per process.
#[path = "589-load-allowance-is-portable.rs"]
mod load_allowance_is_portable;

// Gh #340: the normative manifest schema refused manifests the product ships - a first-party
// top-level `resources` key (ADR-0030's data-only shape), and `worlds` pinned at `minItems: 1`
// while the host requires `resources` exactly when `worlds` is empty. Plus a stale `$id`/fuel
// default (10M documented against the host's 25M). The rows here are the Rust *subset* of the
// schema's rules so they are pinned without the Python `jsonschema` module; the script's check
// (`scripts/docs-consistency.sh`) runs the complete validation.
#[path = "340-shipped-manifests-validate.rs"]
mod shipped_manifests_validate;

// Gh #576 + #577: `StreamFailure` was defined twice (two `From<CapabilityError>` impls that
// agreed by luck), had no constructors/`Display`/`Error`, and `lca-subscription` depended on
// `lca-wire-openai` only to name it. One definition now lives in `lca-protocol`; the rows here
// pin the classification table (all six variants), the constructors, `Display` verbatim, the
// `Error` bound, and that both kits re-export rather than redefine. #577's handle-leak rows live
// beside the driver (`crates/lca-wire-openai/tests/open_guard.rs`).
#[path = "576-one-stream-failure.rs"]
mod one_stream_failure;

// Gh #590: a failed turn painted its message twice - the turn's own `TurnEvent::Error`
// (`Entry::Error`) and the outcome's notice from `TurnState::reap`. The behavioural
// count rows live beside the reap seam (`crates/lca-ui/src/run_590_tests.rs`); this
// entry pins the structure a later simplification would undo (the gate, the setter,
// the per-tab swap) and the premise the brief got wrong - there is no persisted error
// record, so both paints are live-only and the decision rests on which channel owns a
// terminal failure.
#[path = "590-a-failed-turn-paints-one-line.rs"]
mod a_failed_turn_paints_one_line;

// Gh #591: `scripts/wasm-check.sh` verified ONE committed component (conformance) and
// hard-coded its path, so every other committed `component.wasm` was guarded by nothing
// - and two (`codex`, `grok`) had drifted against their own sources. The script now
// derives the list from `extensions/*/fixtures/*.wasm` and compares each against a fresh
// build of its crate, by interface (`wasm-tools component wit`), never by bytes. These
// rows pin that coverage and the honest failure modes; the comparison itself runs in
// the `extension components build` CI job. A load test cannot see this drift - measured:
// the stale files load fine, because they are a SUBSET of the fresh interface.
#[path = "591-every-committed-fixture-is-compared.rs"]
mod every_committed_fixture_is_compared;

// gh #557: `lca-permissions`' security boundary - `src/shell.rs` (11 lines from
// gate 11) became `src/shell/{mod,tokens,paths,grammar,tests}.rs`. Every public
// path still resolves, every containment decision is in `paths.rs`, and the
// analyzer's rows kept their names (test-set diff empty). These rows pin the
// two invariants that a line count cannot see.
#[path = "557-shell-split-keeps-paths.rs"]
mod shell_split_keeps_paths;

// gh #557 target 2: `lib.rs` (1,048 lines) became an index over `prompt.rs` +
// `store.rs`. The crate root still re-exports every path a caller names, and the
// store still behaves through those paths; `lib.rs` itself declares no item, so
// the file cannot silently grow back into the place code accumulates.
#[path = "557-crate-root-is-an-index.rs"]
mod crate_root_is_an_index;

// Gh #594: the interactive `/compact` summarized on the 4096-token stopgap while the
// headless path derived the budget from the model's window. The rows pin the wiring the
// interface was missing, that every model-landing path re-derives it, that every
// `ProviderBackend` site is classified, and that a cut at our budget is named as our
// budget while the session keeps working.
#[path = "594-tui-and-headless-derive-the-summarization-budget.rs"]
mod tui_and_headless_derive_the_summarization_budget;

// Gh #548 phase 1: `crates/lca-core/src/registry.rs` (1,159 lines, 41 from gate
// 11's ceiling) became `crates/lca-core/src/registry/` (mod + tools + hooks +
// plan + manage). Every method body moved byte-identically and `lib.rs` did not
// change; these rows pin the module-directory shape and the re-export obligations
// a later move could quietly break, and both fail on the pre-split tree.
#[path = "548-registry-is-a-module-directory.rs"]
mod registry_is_a_module_directory;

// Gh #548 phase 2: `crates/lca-core/src/turn/mod.rs` (1,142 lines, 1,018 of them in
// one function) gave its request/assembly and persist/compaction boundaries to
// `turn/request.rs` and `turn/persist.rs`, and the loop stayed put as one function.
// These rows pin the partition (which file owns what), that the module declares its
// children by plain `mod`, and that the loop file keeps its headroom.
#[path = "548b-turn-module-partition.rs"]
mod turn_module_partition;

// Gh #564 phase 1: `crates/lca-session/src/store.rs` (1,177 lines, 23 from gate 11)
// became the `store/` module directory (mod + rows + lines + read + write + forks).
// Every public path is re-exported from `store/mod.rs` unchanged; these rows pin
// the partition, the `mod`-only declarations, the append path's write/flush order
// (the one claim the behavioural suite cannot see), and the headroom.
#[path = "564-store-module-partition.rs"]
mod store_module_partition;

// Gh #560 / #558 / #546 / #562 / #568 - one class: a public API a caller can
// construct in a state its own validator would have refused, a `String` error
// escaping a library crate, and a panic where a `Result` belongs. Each of the
// five rows asserts the new *contract*, not the new shape, and each fails on the
// pre-cycle tree.
#[path = "560-provider-error-cannot-lie.rs"]
mod provider_error_cannot_lie;

#[path = "558-serve-http-settings-enforce-mount-rule.rs"]
mod serve_http_settings_enforce_mount_rule;

#[path = "546-parse-personas-typed-error.rs"]
mod parse_personas_typed_error;

#[path = "562-choose-reads-as-named-axes.rs"]
mod choose_reads_as_named_axes;

#[path = "568-try-build-names-the-turn.rs"]
mod try_build_names_the_turn;

// The second boundary-hygiene batch (#553 #559 #565 #567 #550), same class as
// `1f0c1e5d`: a boundary whose invariant lives only in a constructor, a
// `String` error on a library API, a file at the ceiling, and an attribute that
// forces work against the binary-size gate. Each row asserts the new contract.
#[path = "553-manifest-cannot-skip-its-parse.rs"]
mod manifest_cannot_skip_its_parse;

#[path = "559-record-split-and-typed-exposure.rs"]
mod record_split_and_typed_exposure;

#[path = "565-import-typed-and-named-warming.rs"]
mod import_typed_and_named_warming;

#[path = "567-subscription-split-by-flow.rs"]
mod subscription_split_by_flow;

#[path = "550-debug-inline-scoped-and-one-spare.rs"]
mod debug_inline_scoped_and_one_spare;

// The last desloppify batch (#573 #571 #556 #551). The safety rows are the
// substantive half: an `unsafe` block without a `SAFETY:` rationale is the one
// class AGENTS.md's exemption rule exists to refuse, so the guard is exhaustive
// across the named files rather than illustrative.
#[path = "573-tui-unsafe-is-documented.rs"]
mod tui_unsafe_is_documented;

#[path = "571-tools-unsafe-and-fd-restore.rs"]
mod tools_unsafe_and_fd_restore;

#[path = "556-mcp-typed-error-keeps-copy.rs"]
mod mcp_typed_error_keeps_copy;

#[path = "551-ext-abi-split-and-result-layers.rs"]
mod ext_abi_split_and_result_layers;

// Gh #549 / #544 - the error-shape batch: a turn ending is not a failure, and the
// CLI's "String errors" are printed messages rather than branch points.
#[path = "549-and-544-error-shapes.rs"]
mod error_shapes;

// Gh #403 gap 3: the paste ladder's missing **file tier** - files before images,
// on the existing clipboard seam, with no new crate and no new `unsafe`.
#[path = "403-gap3-paste-file-tier.rs"]
mod paste_file_tier;

// Gh #385: a list item's display math reaches `block_math` (the structural half;
// the behavioural rows live beside the router).
#[path = "385-list-math-reaches-block-math.rs"]
mod list_math_reaches_block_math;

// Gh #599: a resized image draws on kitty through a **render-time PNG derivative**
// (the wire JPEG, its hash and the record shape are untouched).
#[path = "599-the-kitty-lane-draws-a-resized-image.rs"]
mod the_kitty_lane_draws_a_resized_image;

// Gh #600: a 256-colour terminal keeps its palette - the ladder, the lowering, and
// the frame, driven from outside both crates.
#[path = "600-color-depth-tier.rs"]
mod color_depth_tier;

// Gh #602: a resumed session draws the tool-result images its replay used to drop.
#[path = "602-a-resumed-session-draws-tool-images.rs"]
mod a_resumed_session_draws_tool_images;

// Gh #605: no `print!`/`println!`/`eprintln!` in `lca-ui`'s production code - the one line
// a pane found in the shipped wizard path, and the walk that keeps the class out.
#[path = "605-no-print-in-lca-ui.rs"]
mod no_print_in_lca_ui;

// Gh #407: `lca:host/ui-dialogs` gained `questionnaire` - an in-place window addition,
// so a tool guest built before it still links and runs (proven, not asserted).
#[path = "407-questionnaire-abi.rs"]
mod questionnaire_abi;

// Gh #607 / RUSTSEC-2026-0548: the `zip` 9 header-consistency check is **opt-in**, so the
// registry's untrusted-archive read turns it on - a package whose local header names disagree
// with its central directory is refused, not silently believed.
#[path = "607-zip-local-header-consistency.rs"]
mod zip_local_header_consistency;

// Gh #596: MCP prompts are deliberately not surfaced (pi's shape); the client
// advertises no `prompts` capability, calls no prompt method, and registers no
// command/skill/tool from one. The absence is pinned, not assumed.
#[path = "596-mcp-prompts-not-surfaced.rs"]
mod mcp_prompts_not_surfaced;

// Gh #395: deleting a session is the store's `trash` and nothing else - a source
// scan for any second removal path, plus the interface's own route through the
// `delete_session` hook.
#[path = "395-session-delete-is-the-store-only.rs"]
mod session_delete_is_the_store_only;

// Gh #660: a sweep never mutates the tree it was run from - `scripts/mutants.sh`
// refuses `--in-place`, and section 13 carries the four hand-run rules.
#[path = "660-in-place-never-touches-the-tree.rs"]
mod in_place_never_touches_the_tree;

// Gh #5: the cross-session query interface is additive in the tool world and
// grant-gated, and the extension's output is stripped and never echoes the
// current session.
#[path = "5-session-query.rs"]
mod session_query;

// Gh #647: lca-ui and lca-ext-host declared anyhow with no use left; only the
// binary may declare it, and library source names it nowhere in code.
#[path = "647-unused-anyhow-manifests.rs"]
mod unused_anyhow_manifests;

// Gh #648: the MCP config file is mcp.json; no doc, source or manifest names
// the nonexistent mcp.toml.
#[path = "648-mcp-config-filename-is-json.rs"]
mod mcp_config_filename_is_json;

// Gh #649: the format doc's context-edit entry states whole-unit omission and
// assembly-side drop-and-count refusal (ADR-0056), with no stale warning.
#[path = "649-context-edit-whole-unit-doc.rs"]
mod context_edit_whole_unit_doc;

// Gh #652: the ABI policy makes no false "publishing is tracked" claim.
#[path = "652-wit-publishing-claim-honest.rs"]
mod wit_publishing_claim_honest;

// Gh #653: every workspace crate inherits the workspace version; no literal pin.
#[path = "653-workspace-version-inheritance.rs"]
mod workspace_version_inheritance;

// Gh #656: the dead manager_opt getter is gone; manager() stays.
#[path = "656-no-dead-manager-opt.rs"]
mod no_dead_manager_opt;

// Gh #654-#659: the dead pub-API batch-B removals (protocol/core/ui/tui/openai-compatible)
// stay gone while their surviving seams remain.
#[path = "654-659-dead-pub-api-removals.rs"]
mod dead_pub_api_removals;

// Gh #664 / #665: the serve-http listener is a live state and mounts follow
// every open tab session (regression guards for the listener/registry seam).
#[path = "664-665-live-registry-and-open-tabs.rs"]
mod live_registry_and_open_tabs;

// Gh #673: `--offline`/`LCA_OFFLINE` reaches `lca update` and the TUI hub
// fetch/install path (cache-only reads, refusal before network).
#[path = "673-offline-hub-and-update.rs"]
mod offline_hub_and_update;

// Gh #677: untrusted project `.lca/extensions.toml` and `.lca/prompts`
// readers stay unread until trust; `/config` ignores/refuses untrusted rules.
#[path = "677-untrusted-project-readers.rs"]
mod untrusted_project_readers;

// Gh #159: tool-result credential redaction at the one write boundary, export
// parity, and the shared pattern engine for `/bug`, debug, and session logs.
#[path = "159-credential-redaction.rs"]
mod credential_redaction;

// Gh #718: strict tool-text redaction never damages files or paths, and a
// masked write cannot replace a real credential.
#[path = "718-redaction-never-damages-files.rs"]
mod redaction_never_damages_files;

// Gh #715: live tool output is masked with the strict scanner before any
// consumer sees it.
#[path = "715-live-output-redaction.rs"]
mod live_output_redaction;

// Gh #719: parallel tool calls in one response form one chain and stay on the
// turn's path for the next request.
#[path = "719-parallel-tool-calls-stay-on-the-path.rs"]
mod parallel_tool_calls_stay_on_the_path;

// Gh #720: many or large tool results stay visible in the next requests.
#[path = "720-large-rounds-keep-their-results.rs"]
mod large_rounds_keep_their_results;

// Gh #758: a dangling symlink out of the workspace asks, the resolver
// re-resolves after folding `..`, and a write goes to the path checked.
#[path = "758-writes-do-not-follow-links-out.rs"]
mod writes_do_not_follow_links_out;

// Gh #756: the shell analyzer refuses every misread form and keeps ordinary
// workspace commands unasked.
#[path = "756-analyzer-refuses-what-it-misreads.rs"]
mod analyzer_refuses_what_it_misreads;

// Gh #757: "Always" approves exactly the command seen, and yolo leaves no
// approvals for later sessions.
#[path = "757-always-means-this-command.rs"]
mod always_means_this_command;

// Gh #762: a path rule matches the file it names, on every system.
#[path = "762-path-rules-match.rs"]
mod path_rules_match_762;

// Gh #759: searches respect read rules and skip credential files with a note.
#[path = "759-search-respects-read-rules.rs"]
mod search_respects_read_rules;

// Gh #764: write rules apply inside the project and to extension writes.
#[path = "764-write-rules-apply-everywhere.rs"]
mod write_rules_apply_everywhere;

// Gh #760: a project file cannot widen permissions, and `.lca` writes ask.
#[path = "760-project-files-cannot-widen-permissions.rs"]
mod project_files_cannot_widen_permissions;

// Gh #721: gc keeps an attachment a fork still shows after its parent compacts.
#[path = "721-gc-keeps-what-a-fork-shows.rs"]
mod gc_keeps_what_a_fork_shows;

// Gh #761: private files are owner-only from birth and tokens never reach a guest.
#[path = "761-private-files-and-tokens.rs"]
mod private_files_and_tokens;

// Gh #744: saving one setting changes one key and never drops or replaces another.
#[path = "744-saving-a-setting-changes-one-key.rs"]
mod saving_a_setting_changes_one_key;

// Gh #751: saved permission rules can be removed from `/grants`, `/permissions`, and the CLI.
#[path = "751-rules-can-be-removed.rs"]
mod rules_can_be_removed;

// Gh #717: every approving answer lets the approved host request out.
#[path = "717-approved-host-is-reachable.rs"]
mod approved_host_is_reachable;

// Gh #730: cancelling a turn stops a running MCP tool call, notifies the
// server, and leaves the bridge usable for the next call.
#[path = "730-cancel-reaches-mcp.rs"]
mod cancel_reaches_mcp;

// Gh #731: Responses `function_call.arguments` is a JSON string, and invalid
// arguments go back unchanged rather than as `{}`.
#[path = "731-responses-arguments-are-a-string.rs"]
mod responses_arguments_are_a_string;

// Gh #732: the Anthropic provider offers current models with a priced stub,
// live list cache, adaptive thinking, and a /model hint on a retired model.
#[path = "732-anthropic-models-are-current.rs"]
mod anthropic_models_are_current;

// Gh #726: work belongs to its tab by id - a prompt typed beside another tab's
// compaction stays in its own conversation, and closing a tab to the left keeps
// the owner.
#[path = "726-compaction-queue-stays-in-its-tab.rs"]
mod compaction_queue_stays_in_its_tab;

// Gh #728: `/revert latest` undoes one turn or refuses with a reason, and every
// restore can be undone once without discarding hand edits.
#[path = "728-revert-undoes-one-turn.rs"]
mod revert_undoes_one_turn;

// Gh #725: a rebuild keeps the session's live provider and model while they
// still exist; only a changed configuration or a removed provider moves them.
#[path = "725-install-keeps-the-provider.rs"]
mod install_keeps_the_provider;

// Gh #727: `ext update` sees a changed manifest or resource behind an
// unchanged component.
#[path = "727-update-sees-manifest-changes.rs"]
mod update_sees_manifest_changes;

// Gh #729: `lca update` runs the installer it staged, on every platform.
#[path = "729-windows-update-runs.rs"]
mod windows_update_runs;

// Gh #745: every build offers only extensions that are published for it.
#[path = "745-catalog-matches-what-is-published.rs"]
mod catalog_matches_what_is_published;

// Gh #777: allow all public sites with one answer, for this project or everywhere.
#[path = "777-allow-all-public-sites.rs"]
mod allow_all_public_sites;
// Gh #740: a search stops on cancel, never waits on a pipe, and survives an unreadable folder.
#[path = "740-search-is-interruptible.rs"]
mod search_is_interruptible;
// Gh #763: a search shows paths below the project, however it was opened.
#[path = "763-search-shows-relative-paths.rs"]
mod search_shows_relative_paths_763;
// Gh #739: following the offsets `read` prints shows every line of a file once.
#[path = "739-read-offsets-are-contiguous.rs"]
mod read_offsets_are_contiguous;
// Gh #742: a failed sign-in after a host approval reports its error and asks for the key again.
#[path = "742-login-failure-after-consent-is-shown.rs"]
mod login_failure_after_consent_is_shown;
// Gh #750: Codex, Grok and Antigravity honour the server's `retry-after`.
#[path = "750-retry-after-everywhere.rs"]
mod retry_after_everywhere;
// Gh #766: a service's model list replaces every name LCA had for it.
#[path = "766-no-invented-model-names.rs"]
mod no_invented_model_names;

// Gh #765: `lca update` replaces the program that runs, on its own channel.
#[path = "765-update-keeps-channel-and-folder.rs"]
mod update_keeps_channel_and_folder_765;
// Gh #738: ACP shows the tool call before asking permission and bounds live output.
#[path = "738-acp-order-and-volume.rs"]
mod acp_order_and_volume;
// Gh #737: queued prompts run in order and closing a tab lands on the previous one.
#[path = "737-tab-bookkeeping.rs"]
mod tab_bookkeeping;
// Gh #741: stray folders do not break session listing or forking.
#[path = "741-session-listing-survives-strays.rs"]
mod session_listing_survives_strays;

// Gh #724: a disabled extension stays disabled across reloads and installs.
#[path = "724-disabled-extension-stays-disabled.rs"]
mod disabled_extension_stays_disabled;

// Gh #716: session trust loads the project's files and only startup asks stored trust.
#[path = "716-approve-loads-project-files.rs"]
mod approve_loads_project_files;

// Gh #723: an MCP renewal keeps the stored refresh token and tolerates outages.
#[path = "723-mcp-keeps-its-refresh-token.rs"]
mod mcp_keeps_its_refresh_token;

// Gh #722: one login refresh across processes keeps the login.
#[path = "722-refresh-race-keeps-the-login.rs"]
mod refresh_race_keeps_the_login;

// Gh #752: "/settings" offered a cache-warming row that nothing read.
#[path = "752-every-setting-is-read.rs"]
mod every_setting_is_read;

// Gh #733: an unusable proxy must not silently connect directly.
#[path = "733-unusable-proxy-is-an-error.rs"]
mod unusable_proxy_is_an_error;

// Gh #735: complete tool calls were refused when a server ended with `stop`.
#[path = "735-lenient-tool-call-endings.rs"]
mod lenient_tool_call_endings;

// Gh #734: MCP client protocol header, server pings, and paged tool lists.
#[path = "734-mcp-protocol.rs"]
mod mcp_protocol;

// Gh #736: a reload stops the old MCP servers before starting the new ones.
#[path = "736-reload-replaces-mcp-servers.rs"]
mod reload_replaces_mcp_servers;

// Gh #776: webfetch uses an Apache-2.0 converter, reads ordinary pages within
// its shipped limit, and the licence check covers the extension crates.
#[path = "776-webfetch-reads-ordinary-pages.rs"]
mod webfetch_reads_ordinary_pages;

// Gh #779: webfetch is published in the next catalog and every workflow list,
// asks for the HTTPS address it will reach, and describes its script limit.
#[path = "779-webfetch-is-published-and-keeps-its-promise.rs"]
mod webfetch_is_published_and_keeps_its_promise;

// Gh #767: the MCP client speaks 2026-07-28 to modern-only servers and a
// legacy server never sees the new revision.
#[path = "767-mcp-2026-07-28.rs"]
mod mcp_2026_07_28;

// Gh #743: four small robustness faults: RPC input, shared temp names,
// extension handles, and large PTY writes.
#[path = "743-four-robustness-faults.rs"]
mod four_robustness_faults;

// Gh #755: provider adapters, lock helpers and empty command bodies exist once.
#[path = "755-one-copy-each.rs"]
mod one_copy_each;

// Gh #769: product hosts honour manifest limits up to the host ceiling.
#[path = "769-manifest-limits-reach-the-guest.rs"]
mod manifest_limits_reach_the_guest;

// Gh #770: an installed component changed after install is refused by digest.
#[path = "770-installed-components-are-checked.rs"]
mod installed_components_are_checked;

// Gh #771: the browse capability is additive on the 0.7 line and needs a reason.
#[path = "771-browse-capability.rs"]
mod browse_capability_771;

// Gh #686: outbound HTTP behind one transport trait; the gate stays above it.
#[path = "686-http-transport-seam.rs"]
mod http_transport_seam;

// Gh #640: an unstable leg that never got a runner is retried, an older
// release refuses to upload, and extension images wait for all binaries.
#[path = "640-unstable-unacquired-retry.rs"]
mod unstable_unacquired_retry_640;
