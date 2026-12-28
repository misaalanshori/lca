# Configuration reference

Version 0.1, 2026-09-20.

This is the key reference for the merged configuration the requirements document summarizes. It names every key, its type, its default, and which source can set it. `lca config` prints the resolved value of each key and the source that set it, per FR-CFG-2; collection-valued keys summarise as `none` or `N configured` rather than dumping a raw list or table. **`lca config` is print-only by design** (PG-032): it is the script- and CI-readable form of the merged configuration, never a menu. The interactive editor is `/settings` in the interface - a selector over the user-facing keys that shows each key's value and winning source, cycles a value with `Enter`/`→`, opens the theme and thinking pickers for those rows, writes every edit through the same comment-preserving writer, and applies what it can to the running session (gh #30). It filters as you type (pi's `ConfigSelector` behavior, gh #272): the query matches the key, the row label, and the row's description, case-insensitively, so `retry`, `steering`, or `ui.color` all find their rows; `Esc` clears the query before a second `Esc` closes the list, and a query that matches nothing says `No matching settings - esc clears the search` rather than showing a blank pane.  The cursor indexes the filtered set, never the full list, so a filter can never leave `Enter` aimed at a row that is not on screen. A boolean key also carries a **project override** (gh #397), shown as a word on the row (`project inherit`, `project on`, `project off`) and cycled with `Tab`: `inherit` means this project's file does not mention the key and the user file or default wins, `on`/`off` write an explicit `true`/`false` into `.lca/config.toml`. `Tab` is separate from `Enter` because they write different files - `Enter` writes the user file for every project, `Tab` states something about this one. Returning to `inherit` **removes** the key rather than writing `false`, and a clear that empties the file removes the file (and its `.lca/` when nothing else is in it), so the round trip leaves the file byte-identical to before. A project override is inert until the project is trusted (FR-PERM-9): the row then shows the value that actually won, and the write reports "project not trusted, so this does not take effect yet" rather than claiming it applied.

**A cycle never destroys a value it passed through** (gh #397). The stops on a row's cycle are `default`, then the row's presets **union the value the file actually holds**, union-sorted. So a hand-set `ui.fullscreen_wheel_lines = 4` — which is not one of the presets `1, 2, 3, 5, 10` — is a stop like any other: cycling forward reaches a preset and, after a full lap, comes back to `4`. Before, the cycle looked the current value up in the preset list and fell back to index 0 on a miss, so the *first* press wrote the second preset and the user's value was gone from the file with no way back — the same one-way door the tri-state fix closed for booleans, in the enum case. `default` leads the list and is written as a **key removal** (the same unset contract `inherit` uses), never as a magic value, which is what closes the round trip: `custom → default → a → b → custom`. Numeric lists sort numerically, so `4` sits between `3` and `5` rather than at the end; a masked secret (`********`) is never added as a stop, or cycling would write the mask into the file.

**A stepped wizard walks a group, and applies nothing until it finishes** (gh #397). A related set (a model and its thinking level) is presented as ordered steps with the pending choice visible on each, using keys the selector already binds: `↑↓` picks a value, `Enter`/`→` advances, `←` steps back, `Esc` cancels the **whole** wizard. Every step before the last is a *proposal* held in the wizard's pending map — nothing is written — so cancelling at the last step applies nothing at all, not "the steps you already confirmed". A later step that depends on an earlier answer (a model's allowed thinking levels) reads the **pending** choice rather than the applied one, so a cancel cannot leave the session describing a value the user never confirmed. On finishing, the wizard commits every step through the same `persist_setting` writer the selector uses — it holds no writer of its own — and puts the cursor back on the row that opened it.

## Sources and precedence

Highest first: command line flags, environment variables, the project file at `.lca/config.toml`, the user file in the platform config directory, built-in defaults (FR-CFG-1).

A key this build does not know is an **error**, naming the key and the layer that set it (gh #273): a typo'd or invented setting is refused rather than accepted-and-ignored, because silence reads as "configured" to the user. The copy points at the two real causes - a spelling mistake, or a config written for a newer `lca`. Two consequences worth knowing:

* **A config file newer than the binary fails loudly.** Writing a key a newer release added, then running an older `lca`, is an error rather than a silently dropped setting. That is the deliberate trade: the alternative is a file that means different things on different machines.
* **This diverges from pi by design.** pi's settings loader says so in its own source ("Settings files are not validated; a malformed value replaces instead of throwing here"): an unknown JSON key is simply carried along, and a malformed value is stored as-is. LCA refuses both, at the layer that knows the vocabulary. The choice follows from the rest of LCA's model - a capability that was never granted is a refusal, not a silent default - and the cost is the compat trade above.
* **The untrusted project file stays inert, junk keys included.** FR-PERM-9 means the file is not read at all until the project is trusted, so a repository cannot brick startup by shipping a bad key. The trust prompt is the boundary: files the user opted into are validated, the one they did not is ignored wholesale.

Table-valued keys (`thinking.budgets`, `models.thinking_levels`, `extensions.catalogs`, `permissions.proposals`, `personas`) own their subtrees: their children are that key's vocabulary (level names, model ids, catalog entries), validated by the key's own parser rather than by the key walk.

The project file is read only after the user marks the project as trusted. An untrusted project file cannot enable extensions or change permission defaults (FR-PERM-9).

Five keys are **user-only** (gh #760): `trust.default_project`, `permissions.mode`, `shell.path`, `shell.command_prefix`, and `extensions.catalogs`. Each decides what runs without a question or where code comes from, so a trusted project file that holds one stops the load with an error naming the key, the file and where to set it instead. Set them in the user file (or the `LCA_` variables and flags where documented); start with `lca --no-approve` to skip the project file while removing the line. The same refused keys in an untrusted project file are ignored like the rest of that file.

**When the project root *is* the data home, there is no project layer.** Running `lca` from `$HOME` makes `<cwd>/.lca/config.toml` and `~/.lca/config.toml` the same file, so reading it twice would classify the user's own settings as a project's — and FR-CFG-7 refuses `trust.default_project` in a project file, which turned a documented user setting into a fatal error (gh #481). The two paths are compared **canonically** (a symlinked `$HOME`, macOS's `/var` → `/private/var`, and Windows's verbatim path prefix all defeat a lexical comparison), and when they name the same file the project layer does not participate: every key keeps the `user file` source it earned, and `lca config` / `/settings` say so. A genuine project file — a different file — still participates normally and still cannot grant its own trust.

The user file is **`~/.lca/config.toml`** on every platform (R7). Theme files live under `~/.lca/themes/`, the `/fullscreen` toggle writes `~/.lca/ui.json`, and `make`/provider preset overrides live at `~/.lca/provider-presets.toml`. The platform config directory (`$XDG_CONFIG_HOME` or `~/.config` on Linux, `~/Library/Application Support` on macOS, `%APPDATA%` on Windows) is *not* where the agent's own files live; it is what the `fs` capability's `home-config` scope resolves to, for reading another tool's configuration.

Environment variables use the `LCA_` prefix with the key uppercased and dots replaced by underscores, so `tool.timeout_seconds` is `LCA_TOOL_TIMEOUT_SECONDS`.

## Resource selection files (gh #397)

The `/config` resource manager and `lca ext config` share one per-package filter
vocabulary. A package's selected resources are the array `resources` under
`[extensions."<name>"]` in a scope's `extensions.toml`: global
`~/.lca/extensions.toml` or project `<project>/.lca/extensions.toml`. The project
file overrides the global file for any package it names; a package it does not
name inherits the global selection. **The project file is read only while the
project is trusted** (FR-PERM-9): an untrusted project's
`.lca/extensions.toml` is never opened, only the global rules apply, and
`/config`'s Project scope shows the untrusted banner and refuses Project-scope
toggles with a `/trust` hint (Global toggles still work). `lca ext config
<name>` explicitly shows or replaces the project file's rule list; its help
notes that the project file applies only after the folder is trusted, so the
CLI edit is intentional and inert until `/trust`.

Rules name paths relative to the package's `resources/` bag (`skills/demo/SKILL.md`):

- `+path` includes a file exactly or a directory subtree;
- `-path` excludes the same shapes;
- `!pattern` excludes glob matches (`*` stays in its segment).

With no `+` rules everything loads unless a `-` or `!` rule hits; with `+` rules a
path must sit under one, and exclusions still win. The loader checks these rules
for packaged skill files (`.lca/extensions/<name>/resources/skills/<name>/SKILL.md`);
the selection never exposes a path the package does not ship. The global
`~/.lca/extensions.toml` rules apply in both trusted and untrusted folders; the
project file's rules take effect after `/trust` and stop applying when trust is
revoked. A file that is not valid is left alone and the change is refused. While
it is not valid, its choices do not apply, and LCA says so at the start.

`/config` lists project `.lca/themes` rows beside the user's; the loader reads a
trusted project's `.lca/themes` (project beats the user's themes dir; `--theme`
beats both; an untrusted project's dir is never read). It writes the same
vocabulary for the user: toggling a packaged resource
off adds `-<path>` to the owning scope's file (global or project, chosen by `Tab`)
and toggling it on replaces that target's rule with `+<path>` instead of
accumulating duplicates. A row hidden by a rule is painted dimmed and names the
rule (`off · -skills/demo/SKILL.md` or `!skills/tmp*`), and the write follows the
same optimistic render and failed-write notice as `/settings` (gh #397 §4.3).

## Secret references (gh #218)

TOML string values in either config file (and in `provider-presets.toml`) may reference secrets without containing them:

```toml
base_url = "{env:DEV_PROXY_URL}"
model = "{file:~/.secrets/model-name}"
```

* `{env:VAR}` expands the process environment (unset substitutes empty).
* `{file:path}` reads the file and trims trailing whitespace. `~/` grows from the home directory, relative paths root at the referencing file's directory, absolute paths stand as written.
* There is no execution hook: `!command` is inert text.
* Credential stores refuse loudly: any `{file:}` touching `credentials/`, `sessions/`, or `grants` is an error, as is a missing or unreadable file. The refusal is by **where the path resolves**, not how it is spelled (gh #341): the path is canonicalized first, so a symlink into `~/.lca/credentials/` is refused exactly like a literal one, and any path resolving into the agent state directory `~/.lca` (sessions, extensions, credentials, grants, private, state, tmp, themes, `ui.json`) is refused wholesale.
* `lca config` and `/settings` print substituted values as `********`; only the fact that a key substituted is recorded, never the secret.

`LCA_HYPERLINKS` is the one host variable outside that scheme: `1` forces OSC 8 terminal hyperlinks on, `0` forces the `text (url)` fallback, and unset leaves it to the capability ladder (the tmux client's own features, `screen` off, known-capable terminals on, unknown off), which is pi's `PI_HYPERLINKS` shape.

## Key bindings

`~/.lca/keybindings.toml` maps action names to keys (gh #66, pi's
`keybindings.json` shape in our TOML): one key as a string, several
as a list, an empty list to disable the action:

```toml
app.clear = "ctrl+x"
tui.editor.cursorLeft = ["left", "ctrl+b"]
tui.altScreen.pageUp = []
```

A key may be named by the symbol it produces or by the physical keys
that produce it, and both spellings work: `ctrl+?` and `ctrl+shift+/`
are the same keystroke. The symbol spelling is the one to write - it
survives a keyboard layout where `/` is somewhere else - and the
physical spelling is kept so existing files do not change meaning.
`shift` on a *symbol* is what makes the two equivalent; a shifted
letter keeps its own identity (`shift+a` is not `A`).

A configured value replaces the default for that action (a list
replaces the whole default list). On the precedence ladder the file
is the user rung: below flags and environment, which have no key
surface, and above the built-in defaults. There is no project key
file. `/hotkeys` prints the effective bindings, and the startup
notice names any problem loud while keeping defaults: an unknown
action name (a typo that would otherwise silently do nothing), a key
value that names no key (`ctrl+xyz` keeps defaults for its action),
a key claimed by two actions, or a file that does not parse. `/reload`
applies an edit without restarting (settings, extensions, prompts,
themes, the key map `/hotkeys` prints, the run-scoped tool selection,
and the provider/model generation resolved from the fresh registry and
config); credentials, the shell backend, markdown transformers, and
already-applied interface chrome follow after restart. A successful
`/settings` write refreshes the merged config cell the display tunables
read, so those rows take effect on the next tick without `/reload`.

**Windows and WSL get a different default table** (gh #405 gap 3). Windows Terminal
and a native Windows console swallow several chords the Unix defaults spend, so a
native Windows build and a Linux build under WSL resolve their defaults from pi's
`windowsKeybindings` remap: follow-up `ctrl+q`, dequeue `alt+q`, transcript search
`ctrl+f`, fullscreen search `ctrl+f`, prompt jumps `ctrl+up`/`ctrl+down`,
model-cycle-backward `alt+p`, undo `ctrl+z` (native) or `alt+z` (WSL), and suspend
unbound on native Windows. The predicate is pi's, over runtime facts rather than a
compile-time check — `win32 || (linux && (WSL_DISTRO_NAME || WSL_INTEROP))`, with
`WT_SESSION` deliberately excluded, because a terminal is not a keymap. **macOS and
plain Linux are unchanged**; `keybindings.toml` is the same rung either way, and an
override replaces that family's default list exactly as before. `/hotkeys` prints
whichever table applies, so the remap is checkable rather than assumed.

Editor bindings — `tui.editor.*` and `tui.input.*` — reload with
everything else: a new cursor or newline binding takes effect on the
next keystroke, with no restart. `/hotkeys` prints the map the editor
is actually accepting keys with, so it is a check rather than a guess.

`tui.onDebug` defaults to `shift+ctrl+d` (pi's global debug chord, gh #372).
It runs before any focused editor, picker or modal sees the key and writes a
JSON snapshot of focus, raised overlays/donors, viewport and cursor metrics to
`~/.lca/logs/tui-state.json` (overwritten each press); rebind or unbind it in
`~/.lca/keybindings.toml` like any other action, and `/hotkeys` lists it.

`app.clear` defaults to `Ctrl+C` and `app.exit` to `Ctrl+D` (gh #388).
`Ctrl+C` clears non-empty input and arms a five-second two-press exit on an empty
idle prompt; `Ctrl+D` exits only when the editor is empty and otherwise falls
through to `tui.editor.deleteCharForward`. With the autocomplete popup open, the
first `Escape` closes the popup and only a second press interrupts. A user history
binding (`tui.editor.historyPrevious`/`historyNext`) wins over the app-level action
for the same key while the editor has focus.

Plain `Home` and `End` belong to the editor (`tui.editor.cursorLineStart`
and `tui.editor.cursorLineEnd`) unconditionally, and the fullscreen
viewport's top and bottom are `Ctrl+Home` and `Ctrl+End`
(`tui.altScreen.top`/`.bottom`) — pi's split, which removes the
ambiguity by construction instead of deciding a winner per keystroke
(gh #375 gap 4). Only the **defaults** changed: a binding for any of
those four actions in this file still wins, so an existing remap keeps
working.

## Diagnostics

Internal warnings and errors (`tracing` events from the agent loop,
the permission store, and the extension host) are written to
`~/.lca/logs/lca.log` (#152 — before that change they evaporated).
The log is bounded by startup rotation: an `lca.log` over 1 MiB moves
to a single `lca.log.1` spare. `--verbose` also routes the same events
to stderr. The level follows the `tracing-subscriber` `EnvFilter`
convention: `LCA_LOG`, then `RUST_LOG`, then `warn` by default
(`debug` under `--verbose`).

`LCA_DEBUG_REDRAW=1` enables main-screen redraw forensics: every full redraw
appends its branch reason (`first render`, width/height change,
`clearOnShrink`, or a changed range above the viewport) and every width
violation logs each offending row's index, visible width, raw bytes and the
`truncate_to_width`/`splice_segment` contract it broke, before the defensive
truncation and with huge frames chunked at 1 MiB on character boundaries. The
log lands in `~/.lca/logs/tui-redraw.log`; unset or non-`1` adds no work. The
global `tui.onDebug` chord writes `~/.lca/logs/tui-state.json` as described
under [key bindings](#key-bindings).

## Keys

| Key | Type | Default | Notes |
|---|---|---|---|
| `provider` | string | `openai-compatible` | The active provider extension's name. Distinct from the `--provider` command-line flag (gh #8), which scopes the `--model` lookup to one profile *inside* an extension and requires `--model`. |
| `model` | string | the provider's own default | The active model identifier. `/model` overrides it for a session, and `Ctrl+S` in the model picker writes it: the saved default every new session resolves when no `--model` is given (gh #8). Only this key is written - the provider extension is the configured one, and a model's profile rides its entry in the models list (gh #31). |
| `thinking.budgets` | table: level -> tokens | pi's built-ins (minimal 1024, low 2048, medium 8192, high 16384) | Per-level token budgets for budget-taking vendors (gh #41, pi's `thinkingBudgets`): the turn's level resolves to `thinking.enabled` with `budget_tokens` on the Anthropic wire, clamped so 1024 tokens remain for the answer. `xhigh`/`max` spend `high`'s budget; unset and `off` budget nothing. File-only: it is a table, so there is no single-value environment form: `[thinking.budgets]` then `low = 3000`. Unknown level names are refused at load. The `/thinking` picker offers only the current model's allowed set (a model without `high` never shows it); the pick is still clamped on select. |
| `models.thinking_levels` | table: model id -> list of levels | unset (every level the vocabulary allows) | Per-model sets of the reasoning levels that model accepts, and a model's default on switch - pi's `modelThinkingLevels`, gh #8 phase 4. `--thinking`, `/thinking`, a `:thinking` suffix, and the level a turn sends are all clamped into the set; outside it the level becomes the model's own default (its **first** entry), which is also what a switch to that model applies. Unset means no restriction; "unset" itself is never clamped (the provider's choice). File-only: it is a table, so there is no single-value environment form. A model id carries dots, so its key is quoted: `[models.thinking_levels]` then `"mimo-v2.6-flash-free" = ["low", "high"]`. |
| `models.enabled` | list of strings | empty (every offered model) | The model scope: the `/model` listing, the startup pick, and the `Ctrl+P`/`Shift+Ctrl+P` cycle are all cut to it (gh #8, pi's `enabledModels`). A pattern is an exact id, a case-insensitive substring, or a `*` glob, matched against the id, `profile/id`, and the row's label - so `["zen/*"]` and `["zen"]` both scope to the zen profile (gh #31). A file holds a TOML array; `LCA_MODELS_ENABLED` and `--models` take a comma list. Empty means no restriction. `/scoped-models` edits the rotation from a checklist (gh #204). |
| `compaction.threshold` | float 0.0–1.0 | `0.8` | Context-window fraction that derives the default reserve (FR-SESS-4). |
| `compaction.enabled` | boolean | `true` | Automatic compaction on/off (gh #36 phase 1). |
| `compaction.reserve_tokens` | integer ≥ 0 | `0` | Absolute token reserve; `0` derives `(1 − threshold) × window`. The trigger is `context_tokens > context_window − reserve` (gh #36 phase 1). |
| `compaction.keep_recent_tokens` | integer ≥ 0 | `20000` | Recent tokens kept verbatim past the cut; `0` keeps nothing (gh #36 phase 1). No per-model overrides: the settings ladder has no per-model rung (documented divergence from pi's `compaction.modelOverrides`). |
| `provider.retry_limit` | integer | `3` | Retry attempts for retryable transport errors, exponential backoff (FR-CORE-6). `0` disables retries (pi's `retry.enabled`). |
| `provider.retry_base_delay_ms` | integer | `250` | First retry delay in milliseconds (gh #83, pi's `retry.baseDelayMs`); doubles per attempt. |
| `provider.retry_max_delay_ms` | integer | `60000` | The longest wait before a retry, in milliseconds (gh #52, gh #750). LCA's own backoff never waits longer. A server's `Retry-After` up to this value is followed exactly; a longer one ends the turn at once with a message that names the time. `0` means no maximum. |
| `queue.steering_mode` | `all` or `one-at-a-time` | `all` | How queued steering messages flush (gh #76, pi's `steeringMode`): `all` joins everything waiting at the next boundary (historical); `one-at-a-time` drains one per boundary, in order. Default differs from pi's by decision (changing it would change long-standing behavior). |
| `queue.follow_up_mode` | `one-at-a-time` or `all` | `one-at-a-time` | How queued follow-ups flush at turn end (gh #76, pi's `followUpMode`): one per turn end, or all joined as one submission. |
| `compaction.strategy` | string | unset (automatic) | The preferred compaction extension (gh #3): names the strategy `/ext` picks; unset or unknown falls back to the first enabled one. |
| `tool.timeout_seconds` | integer | explicit-only (see below) | Shell command timeout when set; the command's process tree is killed on expiry (FR-TOOL-5). Unset means no timeout where the user can cancel (interactive, pi's default) and the historical 120s backstop where nobody can (headless, documented divergence: an unbounded hang in CI is worse than a timeout error). A per-call `timeout` in the `shell` arguments overrides either default for that call. |
| `tool.result_limit_bytes` | integer | `65536` | Tool results above this are truncated and marked (FR-TOOL-7). |
| `tool.max_iterations` | integer | `0` (unlimited) | Maximum tool calls within one turn; `0` disables the cap (FR-CORE-9, amended 2026-10-02: long-horizon tasks need the room, and pi caps nothing). A positive value re-enables the runaway guard and the notice names that number. History: `50`, then `100` - both were work caps in disguise. |
| `tool.edit_requires_read` | boolean | `false` | Whether `edit`/`write` demand a prior fresh `read` (gh #117). Off is pi parity (the model edits right after `grep`); on keeps LCA's staleness guard (never read, or changed since, refuses with a re-read prompt). Cycled in `/settings`; applies to the next turn. Since gh #628 the rule is **one session-scoped tracker**, shared by every path that reads or writes, and the setting lives inside it rather than in a process-global flag: the built-in `read`/`edit`/`write`, an extension's `fs_read`/`fs_write`, and `hash_edit` all record into and ask the same object, so a read through one authorises an edit through another. Two sessions in one process do not see each other's reads, and one session's setting does not reach another's. `hash_edit`'s content anchors do **not** substitute for it — a 3-character line hash carries no file identity, so an anchor fetched from one file resolves in another and a change-then-revert revives a stale one. |
| `ui.quiet_startup` | boolean \| `"header"` | `false` | The startup header level (gh #131, pi's `quietStartup`): `false` shows the version line plus the loaded resources (context paths, extension/skill/template counts); `"header"` keeps the version line only; `true` hides the header entirely. Cycled in `/settings`; applies live to the running header. |
| `ui.double_escape_action` | `tree` \| `fork` \| `none` | `tree` | What Esc Esc with an empty editor does (gh #132, pi's `doubleEscapeAction`): opens the branch tree, the fork picker, or nothing. Cycled in `/settings`. |
| `ui.tree_filter_mode` | `default` \| `no-tools` \| `user-only` \| `labeled-only` \| `all` | `default` | The `/tree` navigator's opening filter (gh #231, pi's `treeFilterMode`): `default` hides tool rows, `no-tools` also hides textless tool-call assistants, `user-only` keeps prompts, `labeled-only` keeps bookmarks, `all` shows everything. `f` cycles from it inside the navigator. |
| `cache.noise_floor_tokens` | integer | `1024` | Cache misses below this are not counted (FR-CACHE-3). |
| `cache.warming` | `off` \| `idle` | `off` | No effect yet (gh #752). LCA does not refresh an idle prompt cache. The key is accepted so that existing files load; `idle` prints one line at start-up. Not in `/settings`. |
| `cache.miss_notices` | boolean | `false` | Notice when a counted cache miss lands (gh #42), naming **why** it happened and showing **once per cause** (gh #402): a skill matched, project instructions changed, an extension rewrote cached context, the cache expired while idle, or you switched models. A model switch is worded as counted cost rather than a fault, because FR-CACHE-2 makes it deliberate; a miss nothing explains says `cause unknown` instead of guessing. Aggregates always live under `/session`. |
| `extensions.log_limit_bytes` | integer | `4096` | Extension log messages above this are truncated (FR-EXT-10). |
| `extensions.catalogs` | list of `{id, name, url}` tables | unset | User-configured custom extension catalogs (#227), merged behind the official catalog with their own provenance in `/extensions`. User file only (gh #760): no flag or environment form; a project file that sets it is refused at load. The `id` names the catalog's TTL cache file (`~/.lca/catalogs/<id>.toml`), so it is restricted to ASCII letters, digits, `-`, and `_` (gh #348): a value outside that vocabulary is refused at load, naming the id, rather than joined onto a path. The official list is cached per build (`~/.lca/catalogs/official-next.toml` on the unstable channel, `official-<version>.toml` for a release), so versions never share a cache. A row may carry `min_host = "0.8.0"`; releases older than that do not show it. v0.7.0 ignores the key.
| `update.check` | boolean | `true` interactive, `false` headless | Daily background version check (FR-CFG-6). |
| `ui.color` | `auto` or `never` | `auto` | `never` forces plain text on terminals without color support (FR-UI-5). `auto` spends the **deepest rung the terminal actually has** (gh #600): 24-bit when `COLORTERM` says `truecolor`/`24bit`, palette indices (`38;5;n`) when `TERM` names `256color`, the sixteen ANSI codes otherwise, and nothing at all for `TERM=dumb` or a pipe. `never` sits above every rung, including `LCA_COLOR_DEPTH`. |
| `ui.theme` | string | `auto` | The theme (S5): `auto` follows the detected terminal scheme; `dark`/`light`/`plain`/`system` are built in (`system` derives foreground/background roles from the detected terminal palette and repaints on scheme change; `plain` emits no SGR); any other name loads `<config dir>/themes/<name>.toml` (or `<name>.light.toml` / `<name>.dark.toml` for a scheme pair); a trusted project's `.lca/themes` is searched too (project beats the user dir, explicit `--theme` dirs beat both, and an untrusted project's dir is never read). The `/theme` submenu lists a pair once as `name (light/dark)`; `m` previews the other half in place, and Enter commits the bare `name` (terminal detection picks the side). An active custom file is watched: a valid save repaints without a restart, while a mid-write invalid save or a deleted file keeps the last valid palette and shows a non-destructive notice naming the file and error until the next valid save. A theme file names any of the ~50 roles in `#rrggbb`, `#rgb`, 256-index, `""` (terminal default), or `vars` reference form; an invalid file keeps the previous palette and says why. A file may name only the roles it wants to change: every role it omits resolves through its **declared parent role** rather than an arbitrary default (gh #387), so setting `accent` also sets `mdLink`, `mdCode`, `mdListBullet`, `syntaxKeyword`, `customMessageLabel` and `bashMode`, and a theme written before a role existed does not change how it renders when that role is added. See [Theme fallbacks](#theme-fallbacks). |
| `ui.fullscreen` | boolean | `false` | Also settable in the config file (gh #112): a persisted `<config dir>/ui.json` wins when present, else this key, else scrollback. Malformed `ui.json` falls back and warns on the transcript head. The `/fullscreen` toggle's persisted choice (FR-UI-21). `false` (the default, S1) is the main-screen terminal scrollback renderer, which appends to the real scrollback so the terminal's native selection, scrollbar, right-click paste, and Ctrl+V work by construction. `true` opts into the alt-screen renderer with app-owned scroll and selection. Written to `<config dir>/ui.json` when toggled, not to the config file, so the runtime toggle never rewrites user config. In this mode the viewport is a pinned dock (separator, notice, queue, editor, footer) over a scrolling transcript window with a scrollbar on its right margin and a jump-to-bottom indicator; `Ctrl+End` returns to the live bottom and `Ctrl+Home` jumps to the transcript's top; plain `Home`/`End` stay with the editor, which is pi's split (gh #375 gap 4). `PageUp`/`PageDown` scroll by a page less a four-row overlap (gh #375 gap 5). |
| `shell.tool` | `auto`, `bash`, `pwsh`, `powershell`, or `cmd` | `auto` | The `shell` tool's interpreter (ADR-0041). `auto` on Windows walks Git Bash at its known install locations, then `pwsh.exe`, then `powershell.exe`, then `cmd.exe`; on Unix it is `sh`. A configured tool that cannot be found fails every shell call with the locations searched - never a silent fallback to a different shell. |
| `shell.path` | string | unset | An exact interpreter path, which wins over `shell.tool`. User file or `LCA_SHELL_PATH` only (gh #760); a project file that sets it is refused at load. It may name anything, including the WSL stub (`C:\Windows\System32\bash.exe`), because naming a path is deliberate; auto mode skips that stub (it runs in a different filesystem namespace). `lca config` shows the key rows and a `shell.resolved` row naming what the ladder actually picked (gh #30 moved the dump there; `/settings` is the editor for the keys themselves). |
| `shell.command_prefix` | string | unset | A prefix prepended to every shell command (gh #133, pi's `shellCommandPrefix`), joined with a newline so `export`/`source` lines take effect for the command (e.g. profile setup or alias support). Applies to both transports. User file or `LCA_SHELL_COMMAND_PREFIX` only (gh #760); a project file that sets it is refused at load.
| `skills.inject_matched` | boolean | `false` | Matched skill full-text injection into the prompt (gh #43). Off by default: the system prompt carries the skill catalog (name, description, source) and bodies load on demand through the `skill` tool or `/skill:name`. On restores the previous behavior (matched skills inject full text). Restricted skills (`disable-model-invocation`) never inject either way. |
| `ui.thinking` | `snippet`, `full`, or `hidden` | `snippet` | How much of a reasoning run the transcript shows (R6). `snippet` (the default) renders the first three non-empty lines and then `… +N lines`; `full` renders the whole run; `hidden` keeps pi's single dim line. Alt+T overrides the *latest* run in place (gh #209 moved it off Ctrl+T, which opens a session tab), and the toggle is per run - older runs keep this setting. Distinct from `thinking` below, which is the effort level the model is asked for. |
| `markdown.codeblock_border` | `full`, `horizontal`, or `none` | `full` | How fenced code blocks are framed (gh #32). `full` is the shipped four-sided frame; `horizontal` draws a `── python ──` bar above and a bar below with no side pipes, so a terminal mouse selection copies the code with nothing to clean up; `none` draws the code lines alone. Every shape keeps the fence's syntax highlighting. Applies live. The environment variable is `LCA_MARKDOWN_CODEBLOCK_BORDER`. |
| `ui.autocomplete_max_visible` | integer 3-20 | `5` | Autocomplete popup rows (gh #82, pi's `autocompleteMaxVisible`). Applies live. |
| `ui.editor_padding_x` | integer 0-3 | `0` | Editor horizontal padding cells (gh #82, pi's `editorPaddingX`). Applies live. |
| `ui.spinner_frames` | comma-separated string | `⠋,⠙,⠹,⠸,⠼,⠴,⠦,⠧,⠇,⠏` | Glyphs for the editor-border spinner and the opt-in title spinner (gh #388). Comma-separated frames animate on the existing 125 ms pulse; a single entry is a static glyph and an empty string (`""`) draws no spinner and runs no animation timer, while the border's state words remain. Applies live. Out of scope for 0.7 is a per-frame interval setting (`ui.spinner_frames` covers only the glyph list). |
| `ui.output_pad` | `0` or `1` | `1` | Assistant transcript left margin (gh #82, pi's `outputPad`). The user bubble keeps its own inset. Applies live. |
| `ui.fullscreen_scrollbar` | `auto`, `always`, or `hidden` | `auto` | Fullscreen scrollbar behavior (gh #82, pi's `fullscreenScrollbar`): `auto` paints pi's geometry when the transcript overflows, `always` paints a full-track bar even when it fits, `hidden` paints nothing. Applies live. |
| `ui.fullscreen_copy_on_select` | boolean | `true` | Copy on text selection in fullscreen (gh #82, pi's `fullscreenCopyOnSelect`). Applies on the next screen switch. |
| `ui.fullscreen_wheel_lines` | `auto` or integer 1-100 | `auto` | Fullscreen wheel lines per event (gh #82, pi's `fullscreenWheelScrollLines`): a number moves that many lines per tick; `auto` is pi's velocity curve (gh #206) - an isolated notch moves one line, a fast spin scales toward six, Alt multiplies by five either way. **On a local macOS session `auto` is always one line** (gh #375 gap 1): the terminal has already accelerated the trackpad's deltas, so applying the curve there would double it - `LCA_WHEEL_ACCEL=1`/`0` forces either answer. A numeric setting is the same everywhere, macOS included. Applies on the next screen switch. |
| `ui.fullscreen_exit_output` | `transcript` or `resume-hint` | `transcript` | What leaving fullscreen prints (gh #82, pi's `fullscreenExitOutput`): `transcript` leaves the scrollback alone, `resume-hint` adds a `resume with: lca --resume <id>` notice. Applies live. The same command string is what a normal exit prints (gh #403 gap 2) — one formatter, so the two cannot drift. |
| `ui.show_hardware_cursor` | boolean | `false` | Ask the terminal to show its own cursor at the caret as well as the painted one (gh #82, gh #371 bug 4, wired in the same cycle; pi's `showHardwareCursor`). An **accessibility opt-in** for screen-reader, magnifier and blinking-cursor users, who need a real cursor rather than a reverse-video cell painted into a row. It changes only the `?25h`/`?25l` visibility at the caret marker - the marker's position and the renderer's cursor bookkeeping are identical either way - and it applies live. **Off by default, and the default is unchanged: the painted caret remains the product**, because it is what makes selection, scrolling and repainting trustworthy (ADR-0037). On a plain theme there is nothing to paint, so the terminal cursor is already the caret and the key changes nothing. |
| `terminal.show_images` | boolean | `true` | Display inline images (gh #82, pi's `terminal.showImages`). `false` drops image rows from the transcript. Applies live. |
| `terminal.image_width_cells` | positive integer | `60` | Inline image width cap in cells (gh #82, pi's `terminal.imageWidthCells`). Applies live. |
| `terminal.clear_on_shrink` | boolean | `false` | Clears the rows content left behind when it shrinks (gh #82, gh #372 bug 4, wired in gh #538; pi's `terminal.clearOnShrink`). On, a scrollback frame whose document shrank below the rendered high-water mark performs a full clear-and-repaint (the `2J/H/3J` path clears the screen and scrollback before repainting the current document) and resets the high-water mark to the new length, so emptied rows do not linger; off, the previous rows stay as they were and growth or an equal-length frame never clears. Scrollback mode only - the fullscreen renderer repaints its whole viewport anyway - and it applies live. Off is pi's default: the redraw can flicker and clears history, so it is the user's call rather than a guess. |
| `terminal.show_progress` | boolean | `true` | OSC 9;4 taskbar progress around turns (gh #82, pi's `terminal.showTerminalProgress`). On is current behavior; `false` silences it. Applies live (next turn). |
| `terminal.title_spinner` | boolean | `false` | Opt-in ambient title spinner (gh #369): while the unified working condition holds (a turn, a background `/compact`, or a `!`/`!!` run), the terminal title becomes `⠋ lca — <workspace> — working…`, advancing one braille frame per 125 ms animation pulse (at most 8 changes a second, the existing gated effect budget - a new clock is not created), and restores the idle title on settle. The idle title carries the short session id (`lca — <workspace> — <id>`), never prompt or output text. Off by default because a periodic title change is visible to window managers and tab bars; the pulse freezes behind a modal/overlay and headless/print/JSON runs never mount it. Applies live and is offered in `/settings`. |
| `terminal.notify_on_complete` | boolean | `false` | Opt-in desktop notification when a turn finishes (gh #369): OSC 777 by default, OSC 99 under Kitty, OSC 9 under iTerm2, wrapped in tmux's DCS passthrough with doubled ESCs when `TMUX` is set. The body carries only a fixed outcome line and the short session id (provider auth failures suggest `/login`, context overflow suggests `/compact`); it never carries prompt, output, file, or error-message text. Off by default so no notification leaves the terminal without consent. Applies live and is offered in `/settings`. |
| `terminal.hyperlinks` | boolean or `auto` | `auto` | Accepted but inert (gh #82): pi's `terminal.hyperlinks` overrides detection, while `LCA_HYPERLINKS=1\|0` already forces LCA's ladder and detection lives below config's reach. Use the environment variable. |
| `terminal.images` | `kitty`, `iterm2`, `auto`, or `false` | `auto` | Accepted but inert (gh #82): pi's `terminal.images` overrides protocol detection, while LCA's kitty/iTerm2 auto-detection stands. No effect. |
| `terminal.true_color` | boolean or `auto` | `auto` | Accepted but inert (gh #82): pi's `terminal.trueColor` overrides color detection, while `ui.color` (`auto`\|`never`) owns color in LCA. No effect. |
| `images.auto_resize` | boolean | `true` | Downscale images before sending (gh #82, pi's `images.autoResize`). `false` passes originals through. Applies to the next turn. |
| `images.block_images` | boolean | `false` | Accepted but inert (gh #82): pi's `images.blockImages` needs a model-send gate LCA has not built; viewing gates through `terminal.show_images`. No effect yet. |
| `markdown.code_block_indent` | short single-line string | `"  "` | Code block content indent (gh #82, pi's `markdown.codeBlockIndent`): prefixed to every rendered block line. Applies live. |
| `markdown.mermaid` | `off`, `final`, or `streaming` | `streaming` | Mermaid rendering (gh #82, pi's `markdown.mermaid`): `off` keeps fences raw, `final` renders settled messages, `streaming` renders mid-stream too. A fence inside a **reasoning run** always stays raw (gh #390 gap 2) — reasoning is the model sketching to itself, so a diagram there is a draft, not the answer, and drawing it would show the same picture twice. Applies live. |
| `thinking` | `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, or `max` | unset | The session's reasoning level, pi's vocabulary. Unset means the provider chooses; `/thinking` sets it live, and `--thinking <level>` sets it from the command line (a level outside this vocabulary is exit 2). `--model <pattern>:<level>` sets it for the session too, without persisting anything. It rides the request extras as `reasoning-effort`, which a provider honors where meaningful. `Ctrl+S` in the thinking picker writes this key: the saved default every new session resolves, mirroring the model picker's `Ctrl+S` on `model` (gh #396). Saving `unset` removes the key, so the provider chooses again. |
| `trust.default_project` | `ask`, `always`, or `never` | `ask` | The fallback project-trust behavior when no stored decision exists (gh #80, pi's `defaultProjectTrust`): `always` trusts for the session at startup, `never` skips the trust prompt and stays untrusted, `ask` prompts as before. User file or `LCA_TRUST_DEFAULT_PROJECT` only (gh #760) - a project file that granted its own trust would defeat FR-PERM-9, so one that tries is refused at load. `-a`/`--approve` (trust for the run) and `--no-approve`/`--na` (untrusted for the run) beat the fallback; the two refuse each other. An explicit `/trust` answer mid-run still wins. All three trust states (stored, `always`, `--approve`) load the same project files - `config.toml`, `AGENTS.md`, skills, prompts, themes, `mcp.json`, project extensions - and session trust persists nothing; `--no-approve` withholds them everywhere, including `lca acp`.
| `permissions.mode` | `ask` or `yolo` | `ask` | User file, `LCA_PERMISSIONS_MODE`, or `--yolo` only (gh #760); a project file that sets it is refused at load. How permission prompts are answered (ADR-0042). `yolo` approves every prompt for this run only: each approval is recorded in the session log as `auto_once` with no pattern, and nothing is saved for later sessions. Explicit deny rules still deny. `--yolo` sets it for one process, beating any file. While it is on, the footer carries a `YOLO` line in the error role. Reads outside the workspace never prompt in either mode. |
| `permissions.proposals` | table | empty | Project file only. Proposals with no force; see ADR-0006. |
| `personas` | table: name -> bundle | empty | Named bundles for `/persona` (gh #412): a model, a thinking level, a tool loadout, and optional instructions, applied as one command. See [Personas](#personas). |

`provider` and `thinking` are each a setting and the head of a section, and TOML does not allow both in one file. Write the longer key in quotes at the top of the file: `"provider.retry_limit" = 5` beside `provider = "name"`, and `["thinking.budgets"]` beside `thinking = "high"`. Any dotted key may be written this way, and the quoted form wins over the section form. `/settings` and `/thinking` do this themselves (gh #744), so saving one setting changes one key and leaves every other key, comment, line ending and link in place; a file that cannot be read or parsed is left untouched and the refusal names the reason.

Network and retry inventory (gh #83, pi's "Network and retries"): attempts, base delay, and the longest wait are the tunable layer; there is no transport selection (hyper-only, no WebSocket/SSE switch) and no per-request timeout key. The proxy is environment-only by decision — `HTTP_PROXY`/`HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY`, see Environment above — never a `net.proxy_url` key: a proxy URL carries credentials that must not land in config files, and per-machine routing is what process env is for.

## Personas

`[personas.<name>]` defines a bundle that `/persona <name>` applies in one
step (gh #412). The point is gear-shifting: a `plan` persona is a read-only
loadout at a high reasoning level with a planning prologue, and switching to it
should not cost four commands and a pasted paragraph.

```toml
[personas.plan]
model = "opus"
thinking = "high"
tools = ["read", "grep", "glob"]
instructions = "You are planning. Read and reason; do not modify files."

[personas.fast]
model = "local-model"
thinking = "off"
tools = []
```

The four fields:

- **model** - the model id (or pattern) to switch to. Omitted leaves the model
  alone.
- **thinking** - a level from the `thinking` vocabulary, or `""` for the provider
  default. Omitted leaves the level alone.
- **tools** - an exact tool allowlist applied through the same active-set gate as
  `--tools` (built-ins and extension tools filtered individually; aliases resolve
  to canonical names). `[]` means **no tools**, which is a real persona. Extension
  enablement and non-tool worlds stay untouched, `/reload` keeps the loadout, and
  omitted leaves the loadout alone.
- **instructions** - a prologue injected as a **conversational** message,
  attributed to the persona. Never a `System` message: a trailing `System` message
  mutates the root prompt and busts the prompt cache (gh #299). They land **once, at
  apply time** - they are not re-sent every turn, so a persona's framing does not
  quietly outlive the persona or pay a cache cost for the session. A lasting
  standing instruction belongs in `AGENTS.md`, which is read as project context.

`/persona` with no argument lists every persona with what it carries, because a
bundle whose contents you cannot see is a bundle you cannot trust. `/persona
<name>` validates the **whole** bundle against the running session - does the
model exist, does *that model* accept that thinking level, is every tool
registered - and applies only if all of it holds. **A persona that fails any check
applies nothing**, not even the fields that would have worked: a half-applied
persona leaves you believing you are in one you are not in.

Applying writes through the same paths `/model` and `/thinking` use, so the
footer, the thinking border ramp, and the per-model thinking overrides are in sync
without a second thing to keep in step. There is no separate "active persona"
state: the three settings it sets *are* the state.

**Precedence.** A persona is a bundle, not a set of individually-mergeable
values, so a `[personas.plan]` in a project file replaces a same-named one in the
user file **wholesale** - fields are not combined, because a merged bundle is a
persona nobody wrote.

**Trust.** A persona names a model, a tool loadout, and instructions, which is a
config-driven behaviour switch - exactly what an untrusted project must not be able
to set (FR-PERM-9). An untrusted project file is not read at all, so its personas
do not exist for the session rather than existing-but-blocked.

**Not `[preset]`.** *Preset* is reserved for provider endpoint entries
(`~/.lca/provider-presets.toml` and an extension's own `resources/`). This feature
is `[personas]` and `/persona` everywhere, so the two vocabularies do not collide.

## Theme fallbacks

A theme file under `~/.lca/themes/` may name only the roles it wants to
change. Every role it omits resolves through a **declared parent role**
(gh #387 gap 5), so a small theme still renders coherently and an old
theme does not change appearance when the vocabulary grows.

The rule has two halves:

*Every role belongs to a slot* - `foreground` (what is painted as ink)
or `background` (what is painted as a band). A parent is always in the
same slot as its child, so a band can never inherit a text colour.

*Every role except a slot root declares one parent.* The two roots are
`text` (foreground) and `selectedBg` (background); they have no parent.
Everything else names a semantically related role, one hop away in the
common case:

| Role | Falls back to | Why that parent |
|---|---|---|
| This role: `accent` | `text` | an accent is a text colour that stands out |
| These roles: `border`, `success`, `error`, `warning`, `muted`, `mdHeading`, `mdCodeBlock`, `toolTitle`, `userMessageText`, `customMessageText`, `syntaxFunction`, `syntaxVariable`, `syntaxOperator`, `scrollbarThumb`, `searchMatchText` | `text` | they are body-adjacent ink |
| These roles: `borderAccent`, `borderMuted` | `border` | both are border variants |
| These roles: `dim` | `muted` | dimmer than muted, same family |
| These roles: `thinkingText`, `toolOutput`, `mdLinkUrl`, `mdQuote`, `toolDiffContext`, `syntaxComment`, `syntaxPunctuation`, `scrollbarTrack` | `muted` | secondary ink |
| These roles: `mdLink`, `mdCode`, `mdListBullet`, `syntaxKeyword`, `customMessageLabel`, `bashMode` | `accent` | they *are* the accent, in a different place |
| These roles: `syntaxType` | `mdCode` | types are rendered like inline code |
| These roles: `syntaxString`, `toolDiffAdded` | `success` | strings are the "values" green |
| These roles: `syntaxNumber` | `warning` | numbers are the "attention" amber |
| These roles: `toolDiffRemoved` | `error` | a removed line is the error red |
| These roles: `mdCodeBlockBorder`, `mdQuoteBorder`, `mdHr` | `borderMuted` | rules and fences are quiet borders |
| These roles: `thinkingOff` | `borderMuted` | the quietest thinking level matches a quiet border |
| These roles: `thinkingMinimal` | `thinkingOff` | one step hotter than `off` |
| These roles: `thinkingLow` | `thinkingMinimal` | the ramp is **linear** - each level's parent is the level one cooler, so naming a level also sets every hotter level |
| These roles: `thinkingMedium` | `thinkingLow` | as above |
| These roles: `thinkingHigh` | `thinkingMedium` | as above |
| These roles: `thinkingXhigh` | `thinkingHigh` | as above |
| These roles: `thinkingMax` | `thinkingXhigh` | hottest; pi's top level falls back the same way |
| These roles: `searchMatchBg`, `userMessageBg`, `customMessageBg`, `sidePanel`, `toolPendingBg` | `selectedBg` | they are all selection-like bands |
| These roles: `toolSuccessBg`, `toolErrorBg` | `toolPendingBg` | the settled states shade from the pending one |

**Setting a parent carries its children.** If your file sets
`accent = "#7aa2f7"`, then `mdLink`, `mdCode`, `mdListBullet`,
`syntaxKeyword`, `customMessageLabel` and `bashMode` all become that
colour, because they declare `accent` as their parent. Naming a child
yourself always wins over its parent - the chain is a default, not an
override of your own words. A role whose entire chain is absent, and
one you did not name, keeps the base palette's value, so a small theme
does not flatten the whole palette onto one colour.

Two consequences worth knowing:

- Naming the *root* of a slot is the broadest edit you can make.
  `text = "#cccccc"` moves every foreground role that has no closer
  named ancestor; `selectedBg` does the same for the bands.
- Setting a slot root to `""` (the terminal default) makes its
  unnamed children the terminal default too. That is how the `system`
  theme works, and it is why a translucent terminal stays translucent.

The table above is enforced, not advisory: the shipped table is
validated at load (every role has exactly one entry, every parent is
in the same slot, no chain loops) and a failure names the role. If you
name a role that is not in the vocabulary, it is **skipped** rather
than fatal, so a theme written against a newer LCA still loads in an
older one - only a malformed *value* for a known role is an error.

## Export colours

An exported HTML transcript paints itself from the theme it was exported under
(gh #404 slice 1), so a dark session does not open as a white page with dark
text. A theme file may pin the page's three surfaces in an `[export]` table:

```toml
[colors]
userMessageBg = "#343541"

[export]
pageBg = "#18181e"   # the page behind everything
cardBg = "#1e1e24"   # a tool card, a message bubble
infoBg = "#3c3728"  # the header, a notice, inline code
```

Absent keys are **derived from `userMessageBg`**, by pi's rule and its exact
factors: relative luminance above 0.5 means a light theme (page = band × 0.96,
card = the band itself, info = red +10, green +5, blue −20); below it, a dark one
(page = band × 0.7, card = band × 0.85, info = red +20, green +15, blue
unchanged). A theme that names no `userMessageBg` at all (`plain`, and `system`
on a terminal that answered nothing) exports pi's literal dark surfaces,
`#18181e` / `#1e1e24` / `#3c3728`.

The page prints with the theme's own roles for ink (`text`, `muted`, `accent`,
`border`, `userMessageBg`/`userMessageText`, the three `tool*Bg` and the
`success`/`error` state inks), and body text is checked against the surface it
lands on: a theme's `text` is kept when it clears the WCAG AA body floor (4.5:1)
against the page and replaced with neutral ink when it does not - which is what
keeps a pinned white page in a dark theme readable. `""` (the vocabulary's
terminal default) means "derive it" here, because a page has no terminal to fall
back to. A malformed `[export]` value refuses the file like a malformed role
would, and says which key.

The colours a page carries are the **resolved** ones for the session that
exported it: a 256-colour terminal exports the lowered palette (the colours the
reader actually saw), while `lca export --html` from a script resolves the
configured theme at truecolor.

## Model metadata overrides

`~/.lca/models.toml` fixes per-model metadata without a release (gh
#64), mirroring what `~/.lca/provider-presets.toml` does for endpoints:

```toml
[[model]]
id = "gpt-4o"             # matches the `list-models` id
provider = "openai-compatible"  # optional: scope to one provider
context_window = 128000   # or "$MY_WINDOW"
input = ["text", "image"]
# Reasoning tiers the model supports, canonical names (`off`,
# `low`, ...); an empty list means it does not reason (gh #242).
# `/thinking` offers exactly these, in canonical order; unknown
# levels drop. Absent means unknown and offers everything, as
# `[models.thinking_levels]` still wins when both say.
thinking_levels = ["low", "medium", "high"]

[model.input_limits.images.resize]
max_width = 1568
max_height = 1568
max_bytes = 524288

[model.prompt_cache]
short = 300
long = 3600
```

Precedence is user-beats-curated-beats-discovered: the file beats the
endpoint's own answer and the curated tables, never an explicit
`OPENAI_CONTEXT_WINDOW`. Unknown ids are ignored; a malformed file
yields no entries (an optional file must not break sign-in); an absent
file changes nothing. `$VAR`/`${VAR}` values read the environment. A
leading `!command` never executes — pi loads keys from shell commands,
and running arbitrary commands from a config file turns the permission
model inside out (documented divergence). The lifetimes are stored for a later cache refresh; nothing reads them yet (gh #752).

## Prompt files and context discovery

The system prompt assembles in fixed sections — preamble, tool
declarations, project context, additional instructions, skills catalog,
workspace facts — each gathered block carrying an attribution header
(gh #43, #68, #74).

`~/.lca/SYSTEM.md` replaces the built-in preamble; `~/.lca/APPEND_SYSTEM.md`
appends to it. In a trusted project, `.lca/SYSTEM.md` (resp.
`.lca/APPEND_SYSTEM.md`) wins by replacement, never combined — pi's
same-name precedence. `--system-prompt <path>` and
`--append-system-prompt <path>` override for one run; a flag naming a
missing file fails the startup.

Context files steer the prompt with attribution: `AGENTS.md`,
`AGENTS.MD`, `CLAUDE.md`, `CLAUDE.MD` from the user directory
(`~/.lca/`) and from the project directory, plus a same-directory
`AGENTS.override.md` that replaces its siblings. `-n` /
`--no-context-files` disables all of it (note: `-c` already means
`--continue`, so pi's `-nc` cluster is not offered).

Trust divergence from pi, by design: pi reads context files from the
working directory through its parents trust-free. LCA reads them from
the user dir and the trusted project only — never untrusted parent
traversal. A parent directory's `AGENTS.md` is prompt text from a
project the user never approved, which is a prompt-injection surface
the folder-trust model exists to close; the trust prompt already fires
on first open, so this costs one keypress, not the feature. Project
files load when the project is trusted at startup - session trust
counts, so `-a`, an `always` fallback, and a mid-session `/trust`
followed by `/reload` all open them without a restart.

Mid-session edits (gh #217): the startup sources re-scan every turn;
a change appends a unified diff as a trailing system message while
`messages[0]` stays byte-identical, so the provider cache survives.

Subfolder discovery (gh #219): when a `read` or `list` lands under a
subdirectory carrying its own instruction file (same names and
override rule), the first such read injects it once — `Loaded
localized instructions from <dir>/AGENTS.md:` — nearest directory
first, walking up to the workspace root. The walk never leaves the
workspace, so untrusted directories cannot inject; each file injects
at most once per session.

## Prompt templates

Markdown files become `/` commands (gh #58, pi's prompt templates):
`~/.lca/prompts/<name>.md` and `.lca/prompts/<name>.md` load direct
`.md` children only, project winning ties. **The project directory is read only
while the project is trusted** (gh #677, FR-PERM-9): an untrusted repository's
`.lca/prompts` is never opened, so `/` completion, `/help` and template
expansion see only `~/.lca/prompts`; after `/trust` (and `/reload` if needed)
project templates appear and override user templates. Frontmatter carries
`description` (else the first non-empty line) and `argument-hint`;
both show in completion. The body substitutes `$1..$9`,
`$@`/`$ARGUMENTS`, `${1:-default}`, `${@:-default}`, `${@:N}`,
and `${@:N:L}` over shell-like arguments. Invoking fills the editor
(reviewable, never auto-submitted); an extension command with the
same name wins. Packages and explicit paths stay out (user/project
covers the workflow).

## Environment

Environment variables are read by the provider extension that speaks the
shape, not by the host, and they take precedence over what the login flow
persisted. With provider profiles (gh #31), they act on the **default**
profile only: a model owned by a named profile is that profile's endpoint
and key, environment notwithstanding. The bundled `openai-compatible`
provider reads:

| Variable | Meaning |
|---|---|
| `OPENAI_BASE_URL` | The endpoint's base URL - the default profile's (gh #31; a named profile keeps its own). A non-default host needs the ad hoc `net` grant (FR-PERM-16): interactively the first request offers it and `allow` persists it for the project (prompt once per host); headless exits 4 naming the host and the fix; `--allow-host <host>` allows it for that run only, never written to the grant store (`docs/headless.md`, gh #29). |
| `OPENAI_API_KEY` | The API key for the default profile (gh #31; a named profile keeps its own). `OPENCODE_API_KEY` is accepted as a synonym. |
| `OPENAI_MODEL` | The model id. `LCA_MODEL` is accepted as a synonym. |
| `OPENAI_CONTEXT_WINDOW` | The context window, in tokens, for every model of this provider. It overrides the per-model window: a value set here beats a limit the endpoint reported *and* the extension's curated catalog (`docs/providers/openai-compatible.md`, "Context windows"). |
| `OPENAI_PROMPT_CACHE_KEY` | Set to `0` to stop sending `prompt_cache_key`. **Default: on.** The key is the clamped session id, which is OpenAI's native cache-affinity parameter; some strict proxies reject unknown body fields, which is what the opt-out is for. |
| `OPENAI_SUPPORTS_REASONING` | Set to `0` to stop sending `reasoning_effort` when the session's `thinking` level is set. **Default: on.** Same reason as the cache-key opt-out: a strict proxy that rejects unknown body fields. |

Proxy variables are standard, not `LCA_`-prefixed (gh #145): `HTTP_PROXY`/`HTTPS_PROXY` (lowercase honored), `ALL_PROXY` as the fallback, `NO_PROXY` for bypasses (curl's tail match, `:port` qualifiers, `*`). They route the `net` host client's outbound requests and the extension registry's own fetches (absolute form for http, `CONNECT` tunnels for https); loopback targets need an explicit `NO_PROXY` entry or they route into the proxy too. Read once per client build: changing them needs a restart. A value LCA cannot use stops the request instead of connecting directly (gh #733); see [environment variables](environment-variables.md#proxies-standard-names-no-prefix).

Shell children of a turn see the session context as `LCA_*` (gh #129, pi's `PI_*` row): `LCA_SESSION_ID`, `LCA_SESSION_DIR`, `LCA_PROVIDER`, `LCA_MODEL`, `LCA_THINKING` (unset when the session sets no level), `LCA_DATA_DIR`. Identifiers and paths only — nothing secret, safe to echo.

## What does not live here

**Credentials.** Tokens and keys go in the credential store, never in configuration and never in the session log (FR-CFG-5).

**Extension enablement, project trust, and ad hoc grants.** These live in the user grant store, keyed by the canonical project path, not in any file inside the project directory (FR-PERM-8, FR-PERM-19).

**Provider endpoints and keys.** Each provider's base URL and login are set through that provider's own setup or login flow, so the ad hoc `net` grant for a user-chosen host attaches at the moment the host is named (FR-PERM-16).

**Named custom endpoints.** The user's own presets live at `<config>/provider-presets.toml`, outside every project directory: a plain TOML list of `[[preset]]` entries (`id`, `name`, `base_url`, `auth = "bearer"|"none"`, `models`), merged into the `/login` picker alongside the extension's own presets (D1's override layer). It is user data in the config directory, not project configuration, so it never travels with a repository.

**Telemetry.** There is none in 1.0 (FR-CFG-3).

## The model catalog (gh #260)

Per-model prices, context windows, and reasoning flags come from a
`models.dev` catalog, not from a hand-curated table in the binary. Three
sources, highest precedence first:

1. **The provider's own wire cost.** OpenRouter and a few others report the
   exact cost of a request; a reported number is never overwritten.
2. **`~/.lca/catalogs/models.json`** - a user drop-in. Same schema as
   `models.dev/api.json`, so a raw download works as-is, and a
   hand-written file naming three models and their rates works too. A
   model the file does not mention falls through to the embedded catalog;
   a model it does mention uses the file's row verbatim (no merge of
   fields, so an override states everything it wants to change).
3. **The embedded catalog** - a build-time stripped `models.dev` document,
   gzipped into the binary. It is generated by
   `scripts/sync-models-catalog.py` during `cargo build`; it is **never
   committed**. Where the bytes come from depends on the build:

   | Build | Embedded catalog | Why |
   |---|---|---|
   | `LCA_MODELS_CATALOG=<path>` | that file, stripped | the pinned path; a release that wants full coverage uses this |
   | **CI / release** (`CI` or `GITHUB_ACTIONS` set) | **the stub** | a release must be a function of its commit; see below |
   | local, first build | fetched from `models.dev`, then cached | convenience |
   | local, later builds | the cache at `$CARGO_TARGET_DIR/models-catalog.json.gz` (else `<workspace>/target/`) | no refetch |
   | offline (`LCA_MODELS_CATALOG_OFFLINE=1`) | the stub | builds and tests never need the internet |

   `LCA_MODELS_CATALOG_REFRESH=1` refetches over a warm cache (local builds
   only - CI never fetches, refresh or not).

   **What ships in a release is the stub unless the release pins an input.**
   The bundled coverage in a CI-built binary is therefore the stub's: **13
   models across 5 providers** (`openai`, `anthropic`, `google`, `deepseek`,
   `groq`), not models.dev's 9,075. Every other model still reports tokens
   only - correct, but `$0.00`. A release that wants the full matrix builds
   with `LCA_MODELS_CATALOG=<file>`, where the file is either a raw
   `api.json` or an already-stripped gzip; either way it gets the same
   ~134 KiB catalog the developer path produces, and no step of that build
   touches a network.

   CI never fetches because `docs/release-policy.md`'s NFR-17 requires a
   tagged commit to build byte-identically, and the pipeline checks that by
   running two independent `CARGO_TARGET_DIR` builds on a fresh checkout and
   comparing the two binary hashes. A network fetch in either half would let
   an upstream or CDN difference change a compressed blob inside the binary
   and fail the gate for a reason that has nothing to do with the commit.
4. **Nothing.** A model the catalog does not list records tokens only, with
   `$0.00` cost. A rate nobody verified is never invented.

The lookup is keyed by **provider and model together**, because the same
model is a different price on every service that resells it. Resolution
tries the configured provider's own row, then the model id without any
`profile/` prefix, then any provider's row for that id (preferring one whose
`canonical_model_id` names the model). Provider ids are the `models.dev`
ones (`openai`, `anthropic`, `groq`, `opencode-go`, `openrouter`, ...).

There is no runtime fetch: the catalog is build-time data only, which is
what keeps FR-CFG-3 true. Refreshing it means a new build.

**Initialization order (gh #631).** The data home is a *prerequisite* of the
drop-in, not a setting applied afterwards. `set_user_data_dir` reads
`<data>/catalogs/models.json` and stores the parsed catalog with it, so a lookup
made before the home is known answers from the embedded catalog and caches
nothing - it cannot latch "there is no user catalog" for the rest of the
process, which the old two-cell shape did permanently while still reporting the
home as set. The first home wins (a session's home does not change mid-run, and
a swap would change prices under the user). A drop-in that does not parse is not
fatal: the embedded rows still answer, and the debug trace names the file and
says it was unusable, so a typo costs its own rates visibly rather than
silently.


## Calibrated accents

The built-in `dark` and `light` palettes are **calibrated**, not hand-picked
(gh #387 gap 3). Every accent role - `success`, `error`, `warning`, `accent`,
`borderAccent` - sits at one perceptual lightness, so a warning and a success
in the same list read at the same weight and only their hue and saturation tell
them apart. `muted` and `dim` hold that same weight at near-zero saturation:
de-emphasis by colour removal, not by shrinking the text's presence.

The targets are `OKHSL 67%` for `dark` and `OKHSL 41%` for `light`, measured in
**OKLab** rather than HSL (equating blue and yellow at HSL `50%` is what made the
old palettes feel flat). The light target is deliberately lower than pi's `47%`:
at 47%, four of the five accents fall below the 4.5:1 contrast floor on LCA's own
user-message band. If you are writing a theme that should match a built-in's
balance, those are the two numbers to aim for.

This changes the **built-in palettes only**. A theme file under
`~/.lca/themes/` is unaffected: it wins for every role it names, and a role it
omits keeps whatever palette is underneath.
