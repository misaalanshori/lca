# Glossary

Version 0.1, 2026-09-20.

Terms as used across this document set specifically. Several of these have a broader meaning elsewhere in software; where that's likely to cause confusion, the broader sense is named and set aside.

**ABI.** Here, specifically the `lca:ext` WIT package: the set of worlds and host imports an extension is built against. Not the platform calling-convention sense of the term, which this project also has, incidentally, at the level of the Rust toolchain, but never discusses under this name.

**Ad hoc grant.** A single specific path or host the user attaches to an extension's grant outside the manifest's fixed vocabulary, at install time or later, with consent text naming the exact path or host. A manifest can never request one; see `docs/capabilities.md` and FR-PERM-16.

**Alt screen.** The fullscreen rendering mode where the interface owns the whole terminal and restores the previous screen on exit. Text selection in it belongs to the renderer, not the terminal, because entering it enables mouse tracking. Swapped at runtime with `/fullscreen`, or persisted via `ui.fullscreen = true` in `<config dir>/ui.json`. Opt-in since S1 (ADR-0037 third annotation). Since gh #35 it is a pinned dock: the separator, notice, queued messages, editor, and footer hold the bottom of the viewport while the transcript alone scrolls above them, with a one-column scrollbar on that window's right margin (shown when the transcript overflows it) and a `↓ Jump to latest message` indicator while scrolled away - `End` returns to the live bottom. The scrollbar is an adornment: a selection copies the transcript's text and nothing else.

**Build-time backend.** In the sense of ADR-0013, code with more than one implementation, all supplied by the project and chosen when the binary or web bundle is built: no manifest, no consent screen. The read, write, and shell tools are the clearest case. Distinct from both fixed core and a runtime extension.

**Capability.** A named, manifest-declared grant an extension holds: `net`, `net-local`, `fs`, `credentials`, `oauth`, `process`, `pty`, `ui`, `completion`, or `tools` (gh #77: call another tool through the host). The host links every capability interface a world carries in a denied state; an ungranted call returns a recorded permission error (FR-PERM-3), and an interface a world does not import at all is absent from the link. See `docs/capabilities.md`.

**Compaction.** The mechanism that replaces an old range of session records with a summary when usage crosses a threshold, implemented by a `compaction`-world extension and written back as a durable log record. Not a general synonym for shrinking data; a `context-transform` extension also shrinks what goes out on the wire but is never called compaction, because it touches nothing durable. See ADR-0015.

**Component.** A WebAssembly Component Model artifact: a `.wasm` file conforming to the Component Model, built with typed imports and exports described by WIT, as distinct from a plain "core" WebAssembly module with no such typing. Every extension is a component. When this document set says "component" without qualification, this is the sense meant.

**Conformance extension.** The extension under `extensions/conformance/` that exercises every world and every host import, including denied paths, and is run in both native-linked and WASM mode with the two results diffed. Not a general term for any extension that happens to be well-tested.

**Context-transform.** The world that reshapes the outbound message list on every turn without touching the session log. See `compaction` above for the distinction, and ADR-0015 and ADR-0017 for how the two interact around the cache boundary.

**Core.** In the narrow sense from ADR-0013, code with exactly one implementation and no extension point at all: the agent loop's shape, the session log's framing, the permission enforcement path. Not a loose synonym for "the main codebase" or "the important part"; a build-time backend, such as the read and write tools, is not core in this sense even though it ships unconditionally, because it has more than one implementation selected at build time.

**Data-only extension.** A package with `worlds = []` and no component: a manifest and a `resources` bag, nothing else. Installs and removes through the same pipeline as any other package, and the loader skips registering it because there is nothing to register. A skill pack is the common case. See ADR-0030 and ADR-0032.

**Delivery mode.** Whether a given extension instance runs native-linked, compiled directly into the binary with no sandbox, or as a WASM component under the capability-enforced host. A single extension's source can support both; delivery mode is a build-time or install-time choice, not a property of the source itself. See ADR-0002 and ADR-0013.

**Dynamic suffix.** The portion of a resolved message list after the stable prefix: the turns since the most recent compaction. See `stable prefix` below.

**Extension.** A runtime-installed, capability-gated unit of behavior implementing one or more WIT worlds, in either delivery mode. Not every pluggable piece of the system is an extension in this sense; see `core` and the build-time-backend sense under `delivery mode`. See ADR-0013 for the full three-way distinction.

**Follow-up.** A prompt submitted while a turn runs with the intent to run after that turn ends, in submission order with any other queued prompts. The counterpart of `steering` below; the two are the queued-prompt modes of ADR-0038.

**Grant.** The result of resolving an extension's declared capabilities against what the user has approved; the actual, enforced permission set an instance runs with, as opposed to what its manifest merely asked for. A manifest can declare more than it's granted; the import table reflects the grant, not the declaration.

**Guest.** The extension's own code, from the perspective of the WASM runtime hosting it. The counterpart term is `host` below. "Guest" and "extension" are near-synonyms in casual use; "guest" specifically emphasizes the WASM-runtime relationship, which matters when discussing something like the sibling-instantiation hosting model in ADR-0018, where there are two guests, the agent and an extension, sharing one host engine.

**Harness.** The shared test infrastructure in `lca-testkit`, including the fake provider and the sandboxed test environment, that integration and end-to-end tests are written against. See `docs/testing-plan.md`.

**Hit-test map.** The transcript's record of which rendered rows belong to a collapsible reasoning run, so a mouse click in the alt-screen renderer toggles the run it lands on (pi's `MouseRegion`, gh #11). Alt-screen only: the main screen never captures the mouse, so there is nothing to hit-test there.

**Hook.** A registered callback at a defined point in the agent loop: before a turn, before a tool call, after a tool call, after a turn, when attention is required, or when a session closes. Only the pre-tool hook can alter behavior, returning allow, deny, or replace; every other hook point observes. Not the mechanism `context-transform` uses, even though both run on every turn in similar places in the loop; see ADR-0015 for why they're kept separate.

**Host.** The `lca` process itself, from the perspective of an extension running inside it: the thing that instantiates a component, builds its import table, and implements every host import the extension calls. Not "host operating system," though the two senses are related; where ambiguity is possible, "host process" or "host OS" is used instead.

**Hyperlink.** An OSC 8 escape that makes rendered text clickable, carrying the URL invisibly instead of printing it. Whether it survives the trip to the screen is a capability question with a ladder: under tmux the client's `client_termfeatures` decides (probed, 250 ms), `screen` is off, known-capable terminals are on, an IDE terminal is off, and an unknown terminal is off so a URL can never vanish from the display. `LCA_HYPERLINKS=1|0` forces the answer (pi's `PI_HYPERLINKS` shape), which is how a receipt captures the bytes under tmux. Off, markdown prints `text (url)` instead. Not OSC 52, which is clipboard, not a link.

**Interpreter, JIT, AOT.** The three ways a WASM runtime can execute a component. An interpreter walks bytecode with no code generation and needs no executable memory. A JIT compiles to native code at load or call time and needs executable memory, which some environments forbid. AOT compiles once, ahead of time, to a cached native artifact that runs like ordinary native code afterward with no runtime compiler resident. See ADR-0001.

**LaTeX.** The math notation `$…$`/`\(…\)` inline and `$$…$$`/`\[…\]` display, typeset to Unicode by the `latex` widget (a port of pi's `latex.ts`): fractions, limits, scripts, matrices, cases, accents, and 224 symbol commands, stacked by a baseline-joined layout. Fail-soft by contract: unsupported or malformed input prints the raw source, and math that has not finished streaming stays raw until its closing delimiter arrives. An unsupported command is not an error state - it is the source showing.

**Lockfile.** The extension lockfile `lca-registry` owns, recording each installed extension's resolved component digest, whole-package digest, source reference, and approved-capability hash. Not `Cargo.lock`, which also exists in this project and means the ordinary Rust-ecosystem thing; where both could be meant, "extension lockfile" and "Cargo lockfile" are used explicitly.

**Login surface.** The `provider-login` export (ADR-0033): `login-options` returns the picker choices the host renders, and `login-submit` consumes the user's answers, stores the secret in the extension's own credentials namespace, and returns opaque `setting: value` pairs the host persists. The host is UI, courier, and consent only - it never interprets a preset's shape. Not the same as `login`, which is the extension's own self-contained authentication flow (an OAuth dance).

**Main screen.** The scrollback rendering mode where the transcript is appended to the terminal's real scrollback buffer and remains after exit, so the terminal's native history, selection, scrollbar, right-click paste, and Ctrl+V apply. It emits no mouse-tracking sequences. The default mode (S1 / ADR-0037 third annotation), matching pi's regular mode contract. `/fullscreen` toggles to alt screen.

**Manifest.** The TOML file, `extension.toml`, declaring an extension's identity, ABI target, implemented worlds, and requested capabilities. The install-time consent surface; see `schemas/extension-manifest.schema.json`.

**Markdown transform.** A pre-parse rewrite of markdown source, in registration order, before the parser sees it (pi's `registerMarkdownTransformer`, gh #12). A native extension provides one through the `ExtensionDispatch::markdown_transformer` Rust method; the host collects them into the transcript's pipeline. A transform that panics behaves as identity. Not a WIT world: there is no WASM-facing export yet, so a WASM extension cannot register one.

**Mermaid.** A ```` ```mermaid ```` fenced diagram rendered as Unicode art by the `mermaid` widget: the flowchart and sequence subset, painted through the theme with grok-mermaid's span classes (border, text, edge, edgeLabel, title). A diagram too wide for the pane, or outside the subset (`pie`, `classDiagram`, and the rest), falls back to the framed source; a parse warning appears under the raw block only after streaming settles. It is that subset, not the full mermaid language - the fence is what makes the difference visible.

**OCI artifact.** A component and its manifest, published to any registry implementing the OCI Distribution Specification, resolved by reference and pinned by digest. One of the source kinds `lca-registry` understands; see ADR-0010 for the others.

**Paste marker.** The atomic editor segment a large paste becomes: one unit that does not reflow into surrounding text or split across history entries. An editor behavior, not a clipboard feature; see FR-UI-10.

**Folder trust.** The per-project decision (persistent or session-only, ADR-0039) that lets the workspace-scoped analyzer auto-approve in-workspace shell commands, and that gates the project's `.lca/config.toml` proposals and extension enablement. Asked once, Pi-style, and reopened with `/trust`.

**Rule.** An allow or deny glob at session, project, or global scope (ADR-0039). A deny rule refuses a matching action without prompting and takes precedence over an allow rule; session rules and session trust never persist.

**Workspace-scoped command.** A shell command the analyzer (`lca_permissions::shell`) can prove stays inside the workspace root, so a trusted folder runs it without a prompt. The bias is strict: a command it cannot reason about is reviewed, not allowed.

**Preopen.** A WASI term: a directory handle an extension receives already opened and scoped by the host, so the extension resolves paths relative to a handle it was given rather than an absolute path it constructed itself. The mechanism underneath every `fs` capability grant.

**Preset.** A named endpoint entry an extension ships in its own `resources/provider-presets.toml`: id, display name, base URL, auth kind, curated model list. Extension data, not host data - disabling the extension takes its presets with it. The host's `login-options` query maps presets to picker rows and nothing more. A user's own presets live at `<config>/provider-presets.toml`. See ADR-0031.

**Prompt jump.** Keyboard navigation between the user's own messages in the transcript, using the transcript's own user-message offsets (the port does not emit OSC 133 zones; see `tui-port2-audit.md`). Not navigation of model output.

**Provider.** An extension implementing the `provider` world: model listing, streaming completions, authentication, and the `login`, `logout`, and `usage` exports from ADR-0012. Not a synonym for "vendor" or "API"; a single vendor's API is what a provider extension talks to, not what the term itself names.

**Resources (bag).** An extension's own read-only package data, served by `lca:host/resources` from `resources/` and visible only to the extension that owns it - never the filesystem, never another extension. Not "system resources" (memory, handles) and not the everyday plural of "resource" in a URL sense; where ambiguity is possible, "the resources bag" is used. The host also reads some kinds for its own features, notably `resources/skills/<name>/SKILL.md`. See ADR-0030.

**Scope.** In the `fs` capability specifically, one of the named vocabulary entries, `workspace`, `private`, `home-config`, or `temp`, that a manifest grants read or write access to. See `workspace` below for a term collision worth knowing about.

**Context edit.** A `context-edit` session record: an append-only omission or replacement of one earlier context-producing entry, applied latest-wins per target at assembly time. The target record itself is never rewritten. See `docs/session-log-format.md`.

**Custom message.** A `custom-message` session record: extension-injected context the host appends on the extension's behalf. Unlike `custom` (extension state, never model-visible), a custom message enters model context as a user message. See `docs/session-log-format.md`.

**Label (record).** A `label` session record: a user bookmark on one entry, cleared by writing it absent. Read by the resume and title surfaces, never by the model. See `docs/session-log-format.md`.

**Separator.** The one-row divider between the transcript and the composer. Plain dashes at rest, in the thinking-level border color (`thinkingOff`, the same darkGray as `borderMuted`, when no level is set - pi's editor-border rule); while work runs it carries pi's spinner-in-the-border - `── ⠴ Working ─────…` painted end to end in `separator_border` - spinner, label and dashes one color, pi's rendered look - or `Retrying (n/m) in Ns…` on a warning spinner with a muted label - animated by `Chat::tick` on the gated pulse timer, one frame per 125 ms (at most 8 changes a second, gh #407 §4.2), and never while idle or overlaid, so an idle interface does not repaint. LCA's composer has no border of its own, so this row plays both parts pi composes (its editor's top border and the status embedded in it).

**Session info.** A `session-info` session record: the user-defined display name the session selector shows instead of the first message. See `docs/session-log-format.md`.

**Session.** One durable, append-only conversation record on disk, with its own log, its own metadata, and its own identity, forkable and resumable. See `docs/session-log-format.md`.

**Stable prefix.** The leading portion of a resolved message list that a provider's prompt cache can reuse across turns unchanged. It is anchored at the most recent compaction and then grows between compaction records (gh #275): everything durably sent through this turn's user message, further bounded by the divergence check when content inside it changed. The host computes this boundary and passes it to the active provider extension on every completion call. See ADR-0017.

**State (bag).** An extension's own mutable, non-secret data, served by `lca:host/state` from `<state_dir>/state/<name>/`: caches, last-used values, counters. Keyed by the extension's own identity so a cross-namespace read has no address; size-capped; wiped on uninstall. Not secret-grade - secrets go in `credentials`. Not session state and not the `stable prefix`/`dynamic suffix` sense of "state" used elsewhere. See ADR-0030.

**Steering.** A prompt submitted while a turn runs that joins the turn's input at the next model-call boundary, after the current tool or model step completes. It never mutates a streaming response. The counterpart of `follow-up` above; see ADR-0038.

**Theme role.** One named entry in the palette (`Role`, `crates/lca-ui/src/theme/mod.rs`): pi's `ThemeColor`/`ThemeBg` tokens - including the background roles and the nine `syntax*` classes - fifty-six in all, each a color in every built-in palette and overridable from a custom theme file. Two accessors: `theme.role(r)` paints the foreground and `theme.bg(r)` the background, and both reset only the channel they opened (`ESC[39m` / `ESC[49m`). A role is data, never a literal in a renderer; the cycle-9 audit (role to where it is used to pi's own usage) is in the cycle report.

**Usage (record).** A `usage` session record: model-attributed usage outside any assistant message (cache warms, compaction calls, reported nested work). Accounting, never model content. See `docs/session-log-format.md`.

**Turn.** One round of the agent loop: a user or system input, a model's response, any tool calls that response triggers and their results, repeated until the model stops without requesting a tool. Not the same as a single model API call; a turn with three sequential tool calls involves four calls to the provider.

**Vendor-event.** The reserved, open-ended case in the provider stream's typed event variant, carrying a vendor-specific kind string and a JSON payload, for anything the other typed cases don't cover. Exists specifically so a new vendor concept doesn't force an ABI break; see ADR-0004.

**Shell selection (the ladder).** The resolution order that picks the `shell` tool's interpreter (ADR-0041, R1): `shell.path`, then `shell.tool`, then the platform ladder - Git Bash by known install location, `pwsh`, `powershell`, `cmd` on Windows; `sh` on Unix. Not "the user's login shell": the tool always has an explicit interpreter, and the model is told which one in the tool description.

**Thinking-level change.** A `thinking-level-change` session record: the thinking level the next request runs at. Read by the request, never by the model as content. Distinct from `thinking visibility`, which is how much reasoning the transcript shows. See `docs/session-log-format.md`.

**Thinking visibility.** The `ui.thinking` setting (`snippet`, `full`, `hidden`, R6): how much of a reasoning run the transcript shows by default, with the expand/collapse key overriding the *latest* run. Distinct from `thinking`, which is the effort level the model is asked for.

**Yolo mode.** `permissions.mode = "yolo"` (or `--yolo`, R3/ADR-0042): every permission prompt is approved without asking for this run only. Each approval is recorded in the session log as `auto_once` with no pattern and nothing is saved for later sessions. Explicit deny rules still deny. The mode itself is never persisted by the agent, and is loud in the footer while it is on.

**WIT.** WebAssembly Interface Types, the interface-description language the Component Model uses to define worlds and their imports and exports. The `.wit` files under `wit/` are the normative source for the extension ABI's shape.

**World.** A named bundle of typed functions a component can export. Sixteen exist, the authoritative list being the `worlds` enum in `schemas/extension-manifest.schema.json`: `provider`, `tool`, `tool-catalog`, `command`, `hooks`, the eight per-point hook worlds (`hooks-message`, `hooks-tool-call`, `hooks-tool-result`, `hooks-stream`, `hooks-settle`, `hooks-compaction`, `hooks-cache`, `hooks-trust`), `ui`, `compaction`, and `context-transform`. An extension implements as many worlds as it needs; nothing about implementing one constrains which others it can also implement. The `ui` world carries interaction (mouse, keys) as an export rather than a separate world.

**Workspace.** Two distinct things share this word, and context is what disambiguates them. The `workspace` scope, lowercase, unqualified, is the `fs` capability's name for the current project's root directory, defined in `docs/capabilities.md`. The Cargo workspace, always paired with "Cargo" in this document set when meant, is the single top-level `Cargo.toml` that ties together every crate under `crates/` and `extensions/`, defined in ADR-0002. The two are unrelated; a reader who sees "workspace" without "Cargo" attached should assume the `fs` scope is meant.

**Fork-point.** The `fork-point` session record, which opens a forked session's log: it names the parent session and the record identifier the fork was taken at. Not the fork itself - a fork is a new session directory, and this record is how its log declares where it came from. See `docs/session-log-format.md` and ADR-0046.

**Branch point.** A `branch-point` session record: it navigates within one log by naming the record the branch continues from (`target_id`). Later records chain through it and the ancestry walk treats it as transparent. Distinct from `fork-point`, which opens a *new* session; a branch point stays inside one log.

**Branch summary.** A `branch-summary` session record: what an abandoned path learned. `parent` names the navigation point, `from_id` the abandoned tip, `summary` the lesson, which assembly injects as context where the new branch continues - like a compaction summary, but for a path rather than a range.

**Bookmark.** A user's named marker on one entry, stored as a `label` session record and cleared by writing it absent; `/label` writes one, `/labels` lists them, `/jump` branches at one. Not model-visible. Distinct from a git tag and from a `branch-point`.

**Compaction queue.** Prompts typed while a `/compact` runs. The compaction owns the session, so a submit cannot start a turn; the message parks here and flushes when compaction ends, rather than being refused (gh #401). Distinct from the steer and follow-up queues, which drain at model-call boundaries and turn end.

**Mechanical summary.** The summary a compaction strategy produces without a model call. `compaction-default`'s is the leading user requests plus the last exchange, carried forward with any earlier compaction summary already in range (gh #281) - what a summary can still get right when no completion is available. It is the fallback when the summarizing round-trip fails, so a failed compaction still frees context instead of leaving the session stuck. See ADR-0015.
