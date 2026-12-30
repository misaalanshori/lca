# Changelog

## 0.7 line

The interface changes on this line, newest first: gh #771 (below) adds the
`browse` interface and opt-in world, gh #192 P3 (below) adds the
always-granted `trust` import to the `tool`, `tool-catalog`, `command` and
`hooks` worlds and the `log` import to `command`, gh #192 P2 (below) adds
rich nested results, tool descriptions, `tool-result.images`, and the tool
world's `session-turns` import, gh #168 slice 3 (below)
adds the `credentials` import to the `command` world, gh #667 (below) adds the
`turn-identity` record and `current-turn`/`turn-at`/`turn-of-record` to
`lca:host/session-turns`, gh #168 slice 2 (below) adds
`state`, `credentials` and `clock` imports to the `serve-http` world, gh #171 slice 6 (below) adds
the optional `command-argv` companion export (`command-argv-verb` world) so a
command guest can receive real argv, gh #193 (below) adds the
`net` import to the `command` world, gh #5 (below) adds and then
withdraws `lca:host/session-archive` inside the unreleased 0.7 window (no
interface change survives), gh #4 (below) adds the always-granted
`lca:host/clock` interface and threads it through the `hooks`,
`hooks-message` and `hooks-tool-result` worlds, gh #194 (below) adds
the `hooks-stream-guard` world and the `stream-guard` capability, gh #223
(below) adds `delete` to the `fs` import, gh #135 (below) adds the
`session-control` capability and world, gh #407 §4.4 (below) adds the
`editor-component` world, gh #407 §4.4 (below) adds the `tool-renderer` world,
gh #407 §4.4 (below) gives
`net` an abortable consent budget, gh #634 (the questionnaire's answer shape,
below) is a **breaking** one that touches no guest export, gh #581 and gh #352 add
cases to exported
variants, gh #123 (below) types the `command` world's completion and turns its
`run` into an ordered plan, gh #354 (below) gives commands a read of the session
they run in, gh #353 (below) declares a tool's output schema, gh #149 (below) types
six closed vocabularies, gh #634 (below) gives a context transform the host's trust
answer **and** gives `command` and `hooks-tool-result` the `state` import (the
entry below), gh #629 (below) adds a parameter to the `oauth` import, gh #645
(below) adds a bounded stdout read to the `process` import, gh #407 (below)
opened the line with a host-import addition, and gh #407 §4.8 (below) adds the
dialog ladder's multi-line `editor` member.

### gh #771: the `browse` interface and opt-in `browse` world

A new host-import interface, `lca:host/browse` (`wit/deps/lca-host/browse.wit`),
and a new opt-in world, `browse` (`wit/world-browse.wit`), for loading
user-approved web pages and their files. A manifest declares
`worlds = ["tool-catalog", "browse"]` (or alongside whichever world invokes
the guest) and grants `[capabilities.browse]` with a required `reason`:

```wit
world browse {
  import lca:host/browse@0.7.0;
}
```

```toml
[capabilities.browse]
reason = "Loads documentation pages and their files in the built-in browser."
```

The interface has `open-visit`, `seal-visit`, `close-visit`, `start`, `wait`,
`take` and `cancel`, with `request` and `response` records and the `error`
variant `not-granted`, `permission`, `invalid`, `dns`, `tls`, `timeout`,
`limit`, `io`, `cancelled`. Header characters are bytes in both directions,
redirects are not followed, and bodies are at most 32 MiB. No existing world
changes and no existing guest is rebuilt: a new world is additive on the open
0.7 line. A manifest that declares the world without the capability is refused
at link time naming `[capabilities.browse]`; a runtime call without the grant
is a recorded `not-granted`. `lca 0.7.x` still ships `abi 0.7`.

### gh #752: the comments of `hooks-cache` say that it is not called yet

```
gh #752: the comments of `hooks-cache` say that it is not called yet. No interface change.
```

### gh #192 P3: `trust` on `tool`/`tool-catalog`/`command`/`hooks`, and `log` on `command`

Four worlds gain the already-registered, always-granted `lca:host/trust@0.7.0`
interface, and `command` also gains the already-registered `lca:host/log@0.7.0`:

```wit
world tool {
  import lca:host/trust@0.7.0;
  // ...existing imports unchanged
}
world tool-catalog {
  import lca:host/trust@0.7.0;
  // ...
}
world command {
  import lca:host/log@0.7.0;
  import lca:host/trust@0.7.0;
  // ...
}
world hooks {
  import lca:host/trust@0.7.0;
  // ...
}
```

Both interfaces are already implemented by the host (`trust` by the
context-transform world since gh #634; `log` by the tool world since the 0.6
line), so this is world lines, not new interfaces. Imports are host-satisfied
whether or not a guest names them: every component built against `@0.7.0`
keeps loading and no exported name moved. The `js-host` P3 dynamic loader uses
`trust.project-trusted()` to gate project `.js` files live (and `notify-once`
for its one-notice script errors), and `command` uses `log` for the same error
line. In-tree guests mapping these worlds add the two keys to their
`wit_bindgen::generate!` blocks; all committed component fixtures are rebuilt
and the interface comparison passes. `lca 0.7.x` still ships `abi 0.7`.

**What an author must do.** Nothing to keep loading: old components link
unchanged. To call `project-trusted()`/`notify-once()` from a `tool`,
`tool-catalog`, `command` or `hooks` guest, add
`"lca:host/trust@0.7.0": generate` to the world's `wit_bindgen::generate!`
mapping; a `command` guest that logs also adds
`"lca:host/log@0.7.0": generate`.

### gh #192 P2: rich nested results, tool descriptions, result images, and the tool world's `session-turns` import

`wit/deps/lca-host/tools.wit` gains two additive host-import functions and their records:

```wit
record image-content { media-type: string, bytes: list<u8> }
record tool-namespace { name: string, description: string, instructions: option<string> }
record tool-description {
  name: string, description: string, parameters: string,
  output-schema: option<string>, namespace: option<tool-namespace>,
}
record nested-rich-result {
  call-id: string, is-error: bool, content: string,
  structured-content: option<string>, images: list<image-content>,
}
execute-tool-rich: func(name: string, arguments: string) -> nested-rich-result;
describe-tool: func(name: string) -> option<tool-description>;
```

The existing `execute-tool`/`list-tools` shapes are unchanged; `describe-tool` answers over the same callable set as `list-tools` (`none` for hidden, model-only, disabled, inactive, or unknown tools). `wit/types.wit` adds `record image-content { media-type: string, bytes: list<u8> }` and the **`images: list<image-content>` field on `tool-result`**. Adding a record field is breaking (the table in `docs/abi-versioning.md`), which is why it rides the open line: no label moves, no window changes, and every tool-world guest rebuilds (`images: []` unless it returns images). `wit/world-tool.wit` also gains the additive `import lca:host/session-turns@0.7.0` (always granted) so a tool-world guest can key its own state by `session-id()`; because that interface uses `types.{message}`, tool-world guests mapping the world also map `"lca:host/types@0.7.0": generate`. Every in-tree tool-world guest and all committed component fixtures are rebuilt, and `fixture_current` re-measures the canonical pins (only `skills` fuel moved, 7,770 -> 17,975; every digest is unchanged). `docs/extension-authoring.md`, `docs/capabilities.md`, `docs/usage.md`, ADR-0060's P2 addendum and `docs/abi-versioning.md` carry the contract.

**What an author must do.** Nothing to keep loading: old components link unchanged. To return images or read rich nested results, rebuild against the current `wit/`, add `images: Vec::new()` to every `tool-result` you construct, add the `"lca:host/session-turns@0.7.0"` and `"lca:host/types@0.7.0"` keys to a `tool` world's `wit_bindgen::generate!` block, and call `execute-tool-rich`/`describe-tool` as needed.

### gh #168 slice 3: `command` gains `credentials`

`wit/world-command.wit` adds one additive import:

```wit
world command {
  import lca:host/credentials@0.7.0;
  // ...the existing ui-dialogs, session-turns, completion, fs, state,
  // net and session-control imports stay unchanged
  export command-spec;
  export invoke;
}
```

The interface is already registered for the tool, provider and serve-http
worlds, and the manifest's `[capabilities.credentials]` grant with `namespace`
equal to the extension name still gates every call, so an import is
host-satisfied whether or not an artifact names it. Every component built
against `@0.7.0` keeps loading and nothing a guest exports moved; a guest that
wants the import maps `"lca:host/credentials@0.7.0": generate` in its command
world's `wit_bindgen::generate!` block and rebuilds. `webcontrol` uses it for
`/webcontrol.settings` (checking whether a password is stored and discarding
the browser session token when the TUI turns auth off). The line stays 0.7, so
`lca 0.7.x` keeps shipping `abi 0.7`. `docs/abi-versioning.md`,
`docs/capabilities.md`, `docs/extension-authoring.md` and `docs/usage.md`
carry the contract.

### gh #667: active-branch turn identity on `lca:host/session-turns`

`wit/deps/lca-host/session.wit` adds an additive record and three functions to
the always-granted `session-turns` interface (imported by `command` and `hooks`):

```wit
record turn-identity { number: u32, record-id: string }
current-turn: func() -> option<turn-identity>;
turn-at: func(number: u32) -> option<turn-identity>;
turn-of-record: func(record-id: string) -> option<turn-identity>;
```

`number` is the 1-based branch-local turn and `record-id` the session-log id of
its non-steer user record, resolved over the active branch only (an abandoned
branch's record is `none`). The functions are additive host-import additions, so
every component built against `@0.7.0` keeps loading whether or not it calls
them; a guest that wants stable turn identities rebuilds (`revert`; the
`revert` fixture is refreshed). The line stays 0.7, so `lca 0.7.x` keeps
shipping `abi 0.7`. `docs/capabilities.md`, `docs/extension-authoring.md`,
`docs/usage.md` and `docs/abi-versioning.md` carry the contract.

### gh #168 slice 2: `serve-http` gains `state`, `credentials` and `clock`
`wit/world-serve-http.wit` adds three additive imports:
```wit
world serve-http {
  import lca:host/clock@0.7.0;
  import lca:host/credentials@0.7.0;
  import lca:host/log@0.7.0;
  import lca:host/screen@0.7.0;
  import lca:host/state@0.7.0;
  export handler;
}
```
`state` and `clock` are always granted; `credentials` is host-satisfied only
when the manifest declares `[capabilities.credentials]` with `namespace` equal
to the extension name, and an ungranted call is a recorded `not-granted`
refusal. All three are imports, so every component built against `@0.7.0` keeps
loading whether or not it maps them; an in-tree `serve-http` guest that maps
the world's `wit_bindgen` block adds the three keys and rebuilds (`webcontrol`,
`webkanban`, `conformance`). The host gateway also forwards non-`lca_token`
cookie pairs to guests (the gateway token itself is still stripped), which is
host behaviour with no WIT change. The line stays 0.7, so `lca 0.7.x` keeps
shipping `abi 0.7`. `docs/capabilities.md`, `docs/extension-authoring.md`,
`docs/usage.md`, `docs/abi-versioning.md` and ADR-0049 carry the contract.

### gh #168: the `lca:host/screen` import and the `screen` capability

A new host-import interface, `lca:host/screen` (`wit/deps/lca-host/screen.wit`),
exposes `snapshot() -> result<option<frame>, error>` and
`send-keys(data: string) -> result<_, error>`. `frame` is `{ cols: u16, rows:
u16, lines: list<string> }`; rows arrive as the renderer painted them (ANSI
SGR kept) and `none` means no live interface is attached. `send-keys` queues
raw terminal input into the active interface's input path and returns once
queued, never blocking on the interface loop.

```wit
interface screen {
  record frame { cols: u16, rows: u16, lines: list<string> }
  variant error { not-granted(string), invalid(string), io(string) }
  snapshot: func() -> result<option<frame>, error>;
  send-keys: func(data: string) -> result<_, error>;
}
```

The existing `serve-http` world gains `import lca:host/screen@0.7.0`. Both the
interface and the world import are **additive for old artifacts**: the host
satisfies an import whether or not a guest calls it, so every component built
against `@0.7.0` keeps loading; a guest that wants the screen rebuilds and maps
`"lca:host/screen@0.7.0": generate` in its `serve-http` bindgen block. The
host links the import unconditionally in a denied state. The manifest schema
gains the flag capability `[capabilities.screen]` with a required `reason` and a
consent line naming both reading the screen and sending keys; a guest calling
the import without the grant gets a recorded `not-granted` refusal (`snapshot`
also answers `none` without a source, `send-keys` `io`). The line stays 0.7, so
`lca 0.7.x` keeps shipping `abi 0.7`. `docs/capabilities.md` and
`docs/extension-authoring.md` carry the contract; the first consumer is
`extensions/webcontrol`.

### gh #171 slice 6: the optional `command-argv` export and the `command-argv-verb` companion world

`wit/world-command.wit` gains an optional export interface,
`lca:ext/command-argv`, whose single function reuses the existing `invoke.effect`
type, plus a companion bindgen world `command-argv-verb` that exports it:

```wit
interface command-argv {
  use invoke.{effect};
  invoke-argv: func(args: list<string>) -> list<effect>;
}

world command-argv-verb {
  export command-argv;
}
```

The `command` world itself is unchanged (it still exports only `command-spec`
and `invoke`), so a slice-1 guest that exports only those keeps loading and
receiving the one space-joined `argument: string`. The host probes the component
for `lca:ext/command-argv@0.7.0` at load and only builds a pre-instance for the
companion world when the export is present, exactly like `cli-spec`. A guest
opts in by generating `world "command-argv-verb"` alongside `world "command"`;
its manifest still declares only `worlds = ["command"]` - no new manifest
`worlds` entry, no manifest-schema change, and no new capability. With the
export, `lca <extension>.<verb> <words...>` delivers `args` as the words after
the verb with boundaries kept (including an empty word or a word with an
embedded space from the shell), and the TUI slash path splits its one argument
string with the existing POSIX shell-word splitter (`shell_words`, the same rule
prompt templates use; quotes group, `""` yields an empty word, an unbalanced
quote falls back to one raw argument). A guest without the export still gets
the joined string from the CLI and the raw argument string from the slash path.
`command-spec` still names the verb and carries completion/dialog metadata;
`invoke` stays for old guests and effects/ordering are unchanged. The frozen
pre-change witness is `tests/data/pre-command-argv/conformance-tool-world.wasm`,
loaded by `crates/lca-ext-host/tests/command_argv_171f.rs`. The conformance
fixture is rebuilt with the optional export; no WIT breaking change and the line
stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

**What an author must do.** Nothing to keep loading. To receive real argv:
rebuild against the current `wit/`, add a second
`wit_bindgen::generate!({ path: "../../wit", world: "command-argv-verb" })`
block alongside `world command`, export `command-argv.invoke-argv(args)` with
the same `effect` list the old `invoke` returns, and keep `worlds = ["command"]`
in the manifest.

### gh #171 slice 3: the optional `cli-spec` export and the `cli-verb` companion world

`wit/world-cli.wit` gains an optional interface, `lca:ext/cli-spec`, carrying
the verb declaration a `cli`-only extension needs:

```wit
interface cli-spec {
  record spec {
    name: string,
    hint: string,
    description: option<string>,
  }
  get-spec: func() -> spec;
}
```

and a companion bindgen world, `cli-verb`, that exports it. The `cli` world
itself is unchanged (it still exports only `wasi:cli/run@0.2.12`), so a
slice-2 `cli` guest that exports only `wasi:cli/run` keeps loading and running:
the host probes the component for `lca:ext/cli-spec@0.7.0` at load and only
builds the optional pre when it is present. A guest opts in by generating
`world "cli-verb"` alongside `world "cli"`; its manifest still declares only
`worlds = ["cli"]` (with `[capabilities.cli]`), and `cli-verb` is not a
manifest `worlds` entry. With the export, `lca <extension>.<spec.name>`
registers the verb for a `cli`-only manifest and `lca <verb> --help`/`-h`
prints `Usage: lca <verb> <hint>` plus the description without running the
guest. When both `command` and `cli` are declared, the `command` spec still
names the verb and a matching `cli-spec` only supplies help. The frozen
pre-change witness is `tests/data/pre-cli-spec/cli-probe.wasm`, loaded by
`crates/lca-ext-host/tests/cli_world_171.rs`. No manifest schema change; the
line stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

**What an author must do.** Nothing to keep loading. To name a `cli`-only verb
or provide per-verb help: rebuild against the current `wit/`, add a second
`wit_bindgen::generate!({ path: "../../wit", world: "cli-verb" })` block (no
`with:` imports), export `cli-spec.get-spec` with `{ name, hint, description }`,
and keep `worlds = ["cli"]` plus `[capabilities.cli]` in the manifest.

### gh #193: the `command` world gains the `net` import

`wit/world-command.wit` gains `import lca:host/net@0.7.0`, so a command guest
can fetch over the host's capability-gated `net`/`net-local` transports. It is
an import, host-satisfied whether or not a guest calls it, so every component
built against `@0.7.0` keeps loading and nothing a guest exports moved; the
host registered the `lca:host/net@0.7.0` interface already for the `tool` and
`provider` worlds. The `claude-plugins` extension is the caller (it fetches
Claude Code marketplace and plugin files). Imports are gated at call time by
the manifest's `[capabilities.net]`/`[capabilities.net-local]`, unchanged; a
command-world request with no matching grant is denied, never prompted (the
ad hoc consent path is the `tool`/`tool-catalog` worlds'). Every in-tree
command-world guest's `wit_bindgen::generate!` `with:` block names the new key
because the macro requires the world's import list exactly. The line stays
0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

**What an author must do.** Nothing to keep loading. To fetch from a command:
rebuild against the current `wit/`, map `"lca:host/net@0.7.0": generate` in the
`command` world's `generate!` block, declare `[capabilities.net]` or
`[capabilities.net-local]` in the manifest, and call
`lca::host::net::request(method, url, headers, body)`.

### gh #5: `lca:host/session-archive` added and withdrawn (no surviving interface change)

An experimental `lca:host/session-archive` interface and `session-query`
capability were added for one cycle inside the **unreleased** 0.7 development
window, then **withdrawn** after review: the owner's direction is generic
arbitrary-path access, not a session-only interface. `wit/deps/lca-host/session-archive.wit`
and its additive `tool`-world import are deleted, `lca:host/types` is no longer
imported by the `tool` world, and the `session-query` manifest capability is
removed from the schema, consent catalog, manifest parser and grants. No line
move and no compatibility shim are needed: 0.7 has not been released, and the
line stays 0.7 (`lca 0.7.x` keeps shipping `abi 0.7`). The in-tree `tool`-world
guest sources had the two extra `with:` keys removed and their committed
fixtures were rebuilt (`scripts/wasm-check.sh` verifies all 18).

**What an author must do.** Nothing to keep loading: the withdrawn import was
additive (`tests/data/pre-clock/conformance-tool-world.wasm`, built before it,
still links), and after withdrawal a guest simply no longer maps it. Path access
now uses the existing `lca:host/fs` import with a user-attached scope (see
`docs/capabilities.md` `### fs` and the `session-query` extension): the manifest
may declare `[capabilities.fs]` with no fixed scopes, the user attaches one
exact path under a chosen scope name (`lca ext grant-path <ext> <scope> <path>
[--read-write]`), and the guest calls the scope name. This is a manifest/schema
change only (empty `fs` table allowed; the schema no longer has a
`session-query` property), not a WIT signature change.

### gh #4: the always-granted `lca:host/clock` interface

A new host-import interface, `lca:host/clock` (`wit/deps/lca-host/clock.wit`),
carries one function: `now-ms: func() -> u64`, the host's wall clock in
milliseconds since the Unix epoch (1970-01-01T00:00:00Z). It is **always
granted** like `log` and `resources`: reading the host's clock is not a
consent-gated act, so there is no manifest capability and no install consent.
Three worlds gain it additively, together with the imports their hook bodies
need for per-session timing state: `hooks-message` gains `clock`, `state` and
`session-turns`; `hooks-tool-result` gains `clock` and `session-turns` (it
already had `state`); and the six-point `hooks` world gains `clock` and `state`
(it already had `session-turns`). Imports are host-satisfied whether or not a
guest calls them, so every component built against `@0.7.0` keeps loading -
`tests/data/pre-clock/conformance-tool-world.wasm` is the frozen pre-change
witness, loaded by `crates/lca-ext-host/tests/clock_4.rs`. The new experimental
`time-aware` extension (`worlds = ["hooks", "hooks-message",
"hooks-tool-result"]`, no capabilities) is the caller. `conformance` and the
`formatter` and `revert` hooks fixtures rebuild to map the new imports; the line
stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

**What an author must do.** Nothing to keep loading. To read the host clock:
rebuild against the current `wit/` and map `"lca:host/clock@0.7.0": generate`
in the `wit_bindgen::generate!` block for any of `hooks`, `hooks-message` or
`hooks-tool-result` (plus the `state`, `session-turns` and `types` keys the
world now declares), then call `lca::host::clock::now_ms()`. Subtract two
readings for a duration and clamp a negative difference to zero - the clock is
wall time, not monotonic.

### gh #194: the `hooks-stream-guard` world

A new opt-in world, `hooks-stream-guard` (`wit/world-hooks-stream-guard.wit`),
lets an extension answer a per-delta verdict on a live provider stream without
changing the observe-only `hooks-stream` world. It imports the always-granted
`log`, `fs` and `trust` interfaces and exports:

```wit
interface hook-stream-guard {
  record trigger { rule-id: string, reminder: string }
  variant verdict { continue, trip(trigger) }
  check-text: func(tail: string, window-dropped: bool) -> verdict;
}
```

The host passes a bounded tail ending with the newest text delta; `trip` cancels
the stream before the turn completes, emits a notice naming `rule-id` and queues
`reminder` as a follow-up for the next turn. The manifest schema gains
`hooks-stream-guard` in `worlds` and the opt-in flag capability
`[capabilities.stream-guard]` with a required `reason`; a manifest declaring the
world without the grant is refused at link time naming the capability and how to
grant it. A **new world is additive**: every component built against `@0.7.0`
keeps loading unchanged, and only a guest that opts into
`worlds = ["hooks-stream-guard"]` rebuilds. `conformance` implements the world in
both delivery modes and its committed fixture is rebuilt. The line stays 0.7, so
`lca 0.7.x` keeps shipping `abi 0.7`.

**What an author must do.** Nothing to keep loading. To intercept live streams:
declare `hooks-stream-guard` in `worlds` (beside the world you are invoked
through, e.g. `worlds = ["tool", "hooks-stream-guard"]`), add
`[capabilities.stream-guard]` with a `reason`, map `"lca:host/log@0.7.0":
generate`, `"lca:host/fs@0.7.0": generate` and `"lca:host/trust@0.7.0":
generate` in the `wit_bindgen::generate!` block, and export
`hook-stream-guard.check-text`. The line stays 0.7, so `lca 0.7.x` keeps
shipping `abi 0.7`.

### gh #224: the hooks world gains fs/log/session-turns; session-turns gains session-id

The `hooks` world gains three additive imports: `lca:host/log`, `lca:host/fs` and
`lca:host/session-turns`. A hook-driven extension with its own store in the
`private` fs scope (the new first-party `revert` extension's snapshot lifecycle)
needs the workspace and its own private area at pre-turn and post-turn-end. An
import is host-satisfied whether or not a guest names it, so every committed
`hooks` component keeps loading; only a guest that wants the imports rebuilds -
`conformance` and the committed `tool-world.wasm` fixture did.

`lca:host/session-turns` gains one always-granted function,
`session-id: func() -> option<string>`, returning the active session's id when
a session is attached and `none` on a host with no session. Reading which
session one is already inside is not a consent-gated act, like the feed
itself; the value lets worlds that are separate instances share one per-session
key. Additive for old artifacts on the same rule as the imports.

**What an author must do.** Nothing to keep loading. To snapshot the workspace
from a hook: rebuild against the current `wit/` and map `"lca:host/log@0.7.0":
generate`, `"lca:host/fs@0.7.0": generate`,
`"lca:host/session-turns@0.7.0": generate` and `"lca:host/types@0.7.0":
generate` in the `hooks` world's `wit_bindgen::generate!` block. The line stays
0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

### gh #408: the `autocomplete-trigger` world

A new opt-in world, `autocomplete-trigger` (`wit/world-autocomplete-trigger.wit`),
lets a guest own trigger prefixes in the prompt editor and answer completion
queries. It imports the always-granted `log`, `resources` and `state`, and
exports the `autocomplete` interface:

```wit
interface autocomplete {
  record row { value: string, label: string, description: option<string> }
  get-triggers: func() -> list<string>;
  query: func(prefix: string, token: string) -> result<list<row>, string>;
}
```

The manifest schema gains `autocomplete-trigger` in `worlds` and the opt-in
`[capabilities."autocomplete.trigger"]` with a required `reason`. A manifest that
declares the world without the grant is refused at link time, naming the
capability and how to grant it. A trigger prefix is one or more non-whitespace
characters; `/`, `@` and prefixes starting with either are refused by name, and
arbitration is longest-prefix-first. The host runs queries off the UI thread
with a time budget and a 20-row cap, supersedes an in-flight query on the next
keystroke, and renders rows through the existing popup with the extension's
origin tag; a failure, timeout or oversized answer is one dim `(unavailable)`
row naming the reason. The in-process `lca-tui` trigger seam and its `#` issues
provider are unchanged.

**What an author must do.** Nothing to keep loading. To complete tokens inline:
declare `autocomplete-trigger` in `worlds`, add
`[capabilities."autocomplete.trigger"]` with a `reason`, map
`"lca:host/log@0.7.0": generate`, `"lca:host/resources@0.7.0": generate` and
`"lca:host/state@0.7.0": generate` in the `wit_bindgen::generate!` block, and
export `autocomplete`'s `get-triggers` and `query`. The line stays 0.7, so
`lca 0.7.x` keeps shipping `abi 0.7`.

### gh #223: the `fs` import gains `delete`

`lca:host/fs` gained one member, `delete(scope: string, path: string) -> result<_, error>`,
so a read-write fs grant can remove a file through the same scoped capability
that reads and writes one. The same scope resolution, confinement, state-directory
exclusion, and deny-recording apply; a read-only grant refuses the operation,
a directory is refused as `invalid`, and a missing path is `not-found` (ADR-0059
carries the decision). The member is **additive for old artifacts** - the host
satisfies the interface whether or not a guest calls it - so committed components
kept loading, the line stays 0.7, and only a guest that wants to delete rebuilds
and maps `"lca:host/fs@0.7.0": generate` as before.

**What an author must do.** Nothing to keep loading. To delete a file:
rebuild against the current `wit/` and call `lca::host::fs::delete(scope, path)`
with a `read-write` scope grant.

### gh #135: the `session-control` capability and world

A new host import interface, `lca:host/session-control` (`wit/deps/lca-host/session-control.wit`),
gives a granted guest control of the active session: `submit-prompt`, `abort-turn`,
`get-session-info`, and `switch-session`. The `command` world imports it (additive:
the host satisfies an import whether or not a guest calls it, so old command
components keep loading) and a new opt-in world, `session-control`
(`wit/world-session-control.wit`), declares the surface; the manifest schema gains
`session-control` in the `worlds` enum and the opt-in `[capabilities.session-control]`
with a required `reason`. A manifest that declares the `session-control` world
without the grant is refused at link time, naming the capability and
`[capabilities.session-control]`, before any store or instantiation. A guest that
calls the import without the grant at runtime gets a recorded `not-granted`
refusal, not a trap.

```wit
interface session-control {
  variant error { not-granted(string), invalid(string), io(string) }
  record session-info {
    session-id: option<string>,
    provider: option<string>,
    model: option<string>,
    context-used: option<u64>,
    context-limit: option<u64>,
    turn-running: bool,
  }
  submit-prompt: func(text: string) -> result<_, error>;
  abort-turn: func() -> result<_, error>;
  get-session-info: func() -> session-info;
  switch-session: func(session-id: string) -> result<_, error>;
}
```

**What an author must do.** Nothing to keep loading. To drive the session:
declare `session-control` beside the world you are invoked through (for example
`worlds = ["command", "session-control"]`), add `[capabilities.session-control]`
with a `reason`, map `"lca:host/session-control@0.7.0": generate` in the
`wit_bindgen::generate!` block, and call the four functions. Scoped sub-grants
(`submit`/`abort`/`inspect`/`navigate`) are not part of this slice. The line stays
0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

### gh #171: the `cli` world runs a registered verb as a real WASI command

A new opt-in world, `cli` (`wit/world-cli.wit`), gives an extension whose `command`
world already declares a CLI verb a real command entry point: `lca
<extension>.<command> [words...]` instantiates it with the process's argv tail,
stdio and exit status. It is a **new world** on the 0.7 line, so every component
built against `@0.7.0` keeps loading unchanged; only a guest that declares
`worlds = ["command", "cli"]` builds it. `world` snippet:

```wit
world cli {
  import lca:host/log@0.7.0;
  import lca:host/resources@0.7.0;
  import lca:host/state@0.7.0;
  import wasi:cli/environment@0.2.12;
  import wasi:cli/exit@0.2.12;
  import wasi:cli/stdin@0.2.12;
  import wasi:cli/stdout@0.2.12;
  import wasi:cli/stderr@0.2.12;
  import wasi:io/error@0.2.12;
  import wasi:io/poll@0.2.12;
  import wasi:io/streams@0.2.12;
  export wasi:cli/run@0.2.12;
}
```

The manifest schema gains `cli` in the `worlds` enum and the opt-in
`[capabilities.cli]` with a required `reason`. The capability is checked at link
time: a manifest that declares the `cli` world without the grant fails to load,
naming the capability, before instantiation. The host supplies `argv[0]` = the
registered verb and the words with their boundaries kept (`wasi:cli/environment`
`get-arguments`), inherits the process's stdin/stdout/stderr for the `cli` store
only (the manifest-granted `env` names are still the only environment variables
visible), and propagates the exit status (`wasi:cli/exit` code as-is; a clean
`run` result maps `ok`/`err` to 0/1; a guest trap is a non-zero error, never a
panic). When both worlds are declared, `lca <verb>` uses `cli` and the slash
command still uses `command`. `wit/deps/wasi-{cli,io,clocks,filesystem,sockets,random}/`
vendors the wasi 0.2.12 WIT packages (the version wasmtime-wasi 50.0.4 links,
`@unstable` annotations stripped for the wit-bindgen 0.41 parser) so `wit/`
resolves offline. `cli-probe` is the reference guest and its committed component
is the fixture; the line stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

**What an author must do.** Nothing to keep loading. To run a CLI verb as a
command: declare `cli` beside `command` in `worlds`, add `[capabilities.cli]
reason = "..."`, and export `wasi:cli/run` in the wasm32-wasip2 half.

### gh #407 §4.4: the `editor-component` world draws the composer's rows

A new opt-in world, `editor-component`, lets an extension draw the composer's body rows without replacing the app editor (pi's `setEditorComponent` with the host keeping every shortcut). It is a **new world**, so every component built against `@0.7.0` keeps loading unchanged; only a guest that declares `worlds = ["editor-component"]` rebuilds.

```wit
world editor-component {
  import lca:host/log@0.7.0;
  import lca:host/resources@0.7.0;
  import lca:host/state@0.7.0;
  import lca:host/ui@0.7.0;
  import lca:host/ui-dialogs@0.7.0;
  export editor;
}

interface editor {
  use types.{widget};

  record composer {
    text: string,
    cursor-row: u32,
    cursor-col: u32,
    width: u32,
    max-rows: u32,
    focused: bool,
  }

  render: func(composer: composer) -> result<list<widget>, string>;
}
```

The host pulls `render` once per frame while it draws the composer and lays the rows out in the shared widget arena inside its own frame. The guest is render-only: every key, autocomplete, paste tier, focus-baton decision and the IME caret marker stay the host's, and the app editor keeps the draft/undo/kill history across override changes. A refusal (`err(reason)`), a trap or an invalid arena (empty, out-of-range child index, or cycle) falls back to the app editor for that frame only, journals one denial per extension, and never disables the extension; an absent or disabled guest leaves the app editor silently, and headless/print/JSON mount no override. The manifest schema gains `editor-component` in `worlds` and the opt-in `[capabilities.editor-component]` with a required `reason` (the consent names that the guest reads the prompt draft while you type). `conformance` implements the world in both delivery modes and its committed fixture is rebuilt.

**What an author must do.** Nothing to keep loading. To redraw the composer: declare the world in `worlds`, add `[capabilities.editor-component] reason = "..."`, export `editor.render`, and return rows in the region widget vocabulary (or `err(reason)` to fall back). Keys stay the host's; there is no input export. The line stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

### gh #407 §4.4: the `tool-renderer` world draws named tools' cards

A new opt-in world, `tool-renderer`, exports one interface that lets an extension say how one tool's transcript card looks (pi's `renderCall`/`renderResult` with first-class `{expanded, isPartial}`). It is a **new world**, so every component built against `@0.7.0` keeps loading unchanged; only a guest that declares `worlds = ["tool-renderer"]` rebuilds.

```wit
world tool-renderer {
  import lca:host/log@0.7.0;
  import lca:host/resources@0.7.0;
  import lca:host/state@0.7.0;
  import lca:host/ui@0.7.0;
  import lca:host/ui-dialogs@0.7.0;
  export tool-card;
}

interface tool-card {
  use types.{widget};

  record card {
    tool-name: string,
    arguments: string,
    content: option<string>,
    expanded: bool,
    is-partial: bool,
  }

  render: func(card: card) -> result<list<widget>, string>;
}
```

The host pulls `render` when it draws a card for a tool the manifest's new `[capabilities.tool-renderer]` capability grants (`tools = ["..."]`, exact names only, with a required `reason`; the install consent names them). The rows are the same arena widget vocabulary the regions use. A refusal (`err(reason)`), a trap, or an invalid arena (empty, out-of-range child index, or cycle) falls back to the host's generic card for that card only, records one denial per tool, and shows one notice naming the tool; an absent or disabled guest leaves the generic card silently. `is-partial` is true while the result is still arriving and the host re-asks with `false` on the settle; `expanded` is the host's collapse state. The manifest schema gains `tool-renderer` in `worlds` and `capabilities`, and the capability's authority hash emits one `tool-renderer:<tool>` fact per named tool. The in-tree `conformance` guest implements the world in both delivery modes and its committed fixture is rebuilt.

**What an author must do.** Nothing to keep loading. To draw a tool's card: declare the world in `worlds`, add `[capabilities.tool-renderer] tools = ["..."]` with a `reason`, export `tool-card.render`, and return rows in the region vocabulary (or `err(reason)` to fall back). The line stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

### gh #407 §4.7: the `ui` world's session lifecycle

`lca:host/ui` gains three additions, and `request-redraw`/`close-modal` gain a
contract they always wanted:

- **`session-generation() -> u64`** - a counter the host bumps whenever what an
  extension's UI is *of* changes: a session switch, a `/tree` branch jump,
  `/reload`, or the interface exiting. An extension that caches session-keyed
  state compares against the value it cached; a poll or watcher checks it each
  tick and stops when it moves - the **refresh lease**, with no new registry:
  the value is the lease and one bump revokes every one of them.
- **`read-state(key) -> option<string>`** and **`write-state(key, value:
  option<string>) -> result<_, error>`** - the extension's **branch-scoped
  widget state**, persisted as a `ui-state` `custom` record in the session log
  and folded latest-wins over the *active branch* (compaction unsuppressed). A
  write on one branch is invisible after a `/tree` jump and returns after
  jumping back; `none` clears; a widget with no record reads `none` and starts
  empty. Keys follow the `state` bag's identifier rule; values are capped at
  64 KiB.
- **`request-redraw` and `close-modal` are stamped with the generation their
  call began in.** A guest call that started before a session switch has its
  delivery dropped by the host, so a stale `close-modal` can never close the
  new session's modal. A guest needs no code for this.

**What an author must do.** Nothing to keep loading (`ui-example` and every
other `ui` guest loads unchanged). To make a widget's state survive `/resume`
and `/tree`: keep it with `write-state` on change and read it with `read-state`
when `session-generation()` differs from the one you last rendered for. To keep
a long poll or watcher from outliving its session: hold the generation you
started in and stop when it moves.

### gh #407 §4.4: the ambient regions and their two imports

The `ui` world's two host imports, `request-redraw` and `close-modal`, were
declared in `wit/deps/lca-host/ui.wit` but never registered in the linker, so a
guest that actually called one could not load at all. Both are now satisfied,
and the `render` export's contract states what was previously only in the
catalog and the interface code: `status-line` is one segment in the footer's
reserved row, `footer` is at most three rows **in total** above the editor, both
are width-limited (elided, never wrapped), rows are per-extension and compose,
and `none` adds no row. This is documentation plus a host registration, not a
signature change: a component built against the 0.7 line keeps loading, and a
guest that wants the new behaviour only has to call the import it already had.

**What an author must do.** Nothing to keep loading. To use an ambient surface:
answer `render("status-line")` or `render("footer")` from the manifest's
granted regions, keep the state in your extension, let the per-frame pull show
a key-driven change, and call `request-redraw()` only after async work lands -
never per frame or from `render`. The interface coalesces a burst into one frame
and treats both imports as no-ops when no frame exists (headless/print/JSON).

### gh #407 §4.4: `net` gains `request-with-timeout`

`lca:host/net` gains `request-with-timeout(method, url, headers, body, timeout-ms)`,
the same request with the caller's **consent budget**. The host starts the clock
when the call arrives and hands the deadline to the permission question, so a
question whose caller has given up is withdrawn and answered `permission` instead
of staying on screen with its countdown running - and the frame can print the
number. `0` means "already gone": nobody is asked.

```wit
request-with-timeout: func(
  method: string,
  url: string,
  headers: list<tuple<string, string>>,
  body: option<list<u8>>,
  timeout-ms: u64,
) -> result<u32, error>;
```

**What an author must do.** Nothing unless you want a bounded consent question.
`request` is unchanged, and an added host-import function is additive for
artifacts built before it. The in-tree `webfetch` is the caller that uses it (its
`timeout` argument now bounds the question as well as the transfer); before this
function it could pass neither, so a question outlived its asker for every WASM
caller. The line stays 0.7.

### gh #407 §4.8: `ui-dialogs` gains `editor`

`lca:host/ui-dialogs` gains `editor(title, prefill)`, the multi-line member of the
dialog ladder (pi's `ctx.ui.editor`). It is the one intent whose answer can hold a
line break, so a host that forwards it over a wire keeps LF framing rather than
re-splitting the payload.

```wit
editor: func(title: string, prefill: option<string>) -> result<option<string>, string>;
```

**What an author must do.** Nothing unless you call it. An added host-import
function is additive for artifacts built before it - the host satisfies the
interface whether or not the guest calls it - so a component built against the
0.7 line keeps loading and running. A guest that wants the editor rebuilds
(the in-tree `conformance` probe does, and `ask-editor` is the mode that
exercises it in both delivery modes). The line stays 0.7.

### gh #645 phase 2: `tool-catalog` gains the `net` import

`world tool-catalog` imports `lca:host/net@0.7.0`, the same interface the `tool`
world carries (gh #302). It is what lets an extension-host mount reach a
**remote** MCP server instead of only spawning a local child.

**What an author must do.** Nothing. An import is host-satisfied whether or not a
guest uses it, so a `tool-catalog` component built before this line keeps loading
and running; the host has registered this interface since gh #302, and the grant
(not the linker) does the gating - a world whose manifest declares no
`net`/`net-local` gets the same recorded permission refusal it would get from any
other capability (FR-PERM-3). A guest that wants a remote suite rebuilds and calls
it; the in-tree `mcp-server` guest (gh #645) does. The line stays 0.7.

### gh #645: `process` gains a bounded stdout read

`lca:host/process` gains `read-stdout-until(handle, max, timeout-ms)`. The
existing `read-stdout` keeps its blocking contract; a client of a server that
may never answer uses the bounded form, which returns an `io` error naming the
timeout and leaves the child running and killable.

**What an author must do.** Nothing unless you call it: an added host-import
function is additive for artifacts built before it (the host satisfies the
interface whether or not the guest calls it), so old components keep loading.
A guest that wants a bounded wait rebuilds and calls `read-stdout-until`; the
in-tree `mcp-server` guest (gh #645) does. The line stays 0.7.

### gh #622 (slice 2): a replacement may not rename a call

`hook-pre-tool-use`'s `replace` case carries a new record instead of the whole
call: the tool name and its argument string, and nothing else.

```wit
interface hook-pre-tool-use {
  record tool-replacement {
    name: string,
    arguments: string,
  }

  variant action {
    allow,
    deny(string),
    replace(tool-replacement),
  }

  on-pre-tool-use: func(call: tool-call) -> action;
}
```

**What an author must do.** A guest that builds a replacement now fills in two
fields, and a guest that tried to change `call-id` (or `parent`) no longer
compiles. That is the fix: those two values belong to the model's request, and
the host stamps them onto whatever runs. A replacement that carried its own id
orphaned the call it replaced - the persisted `ToolResult` answered a call the
assistant never made - and the next turn's read turned that into a permanent
`400` (gh #622's trace). A replacement may still name a **different tool**; the
host re-checks that name through the same callability predicate the model's call
went through, so a hook cannot smuggle in a disabled or hidden tool.

**Why a payload change and not a runtime refusal.** A refusal can only fire for
a shape the interface still allows, so the rename would stay expressible and a
later refactor could re-open it. `docs/abi-versioning.md` carries the line
annotation (the tenth change on the 0.7 line, no label bump); the alternative
design and why it was rejected are in the cycle report.

### gh #629: a cancelled `process.wait` / `pty.wait` keeps its child

No signature changes; a **semantic** one the docs now state. A host cancel (the turn
was stopped) ends the wait with an `io` error naming the cancellation instead of
blocking until the child exits, and the handle is **not** released: `kill` and a
second `wait` still work. A wait that returns an exit code releases the handle and
reaps the child. A guest that treats any `wait` error as "the child is gone" should
now tell the two apart — `not-found` still means released.

### gh #634 (gh #198): the pre-turn hook gains the turn's prompt and an answer

`hook-pre-turn.on-pre-turn: func()` becomes
`on-pre-turn: func(prompt: string) -> option<string>`: the turn's text in, and the
reasoning effort that turn runs at out (`none` keeps the session's level).

```wit
interface hook-pre-turn {
  on-pre-turn: func(prompt: string) -> option<string>;
}
```

**Why an exported function changes.** A hook that cannot see the turn cannot decide
anything about it, so `extensions/ultrathink` shipped a registered no-op: its
manifest declared a feature its body could not implement. The payload is what makes
the hook point mean something, and the answer is deliberately narrower than the
pre-tool verdict - **one turn's effort**, never the session's level, never a payload
that reaches a log (ADR-0057).

Breaking for every guest that exports `hooks`: it must implement the new signature.
In this tree that is `conformance` (which answers `none`, matching the native twin's
trait default) and `ultrathink` (which answers `max` on a triggering prompt). The
committed `tool-world.wasm` fixture is rebuilt; `docs/extension-authoring.md` states
the shape for authors.

### gh #634: the questionnaire's `answer` carries pieces, not a joined string

`ui-dialogs.answer` loses `value: string` and `custom: bool` and gains
`picks: list<pick>`, where `pick { text: string, custom: bool }` is one chosen
option or one typed answer.

```wit
record pick { text: string, custom: bool }
record answer { header: string, picks: list<pick> }
```

**Why it is breaking.** A multi-pick used to cross as one string joined with `", "`,
and every asker split it again - so a typed answer containing a comma came back
mangled, and a listed pick whose text contained `", "` was split in the wrong place.
No parser can tell a comma inside a typed answer from the host's own separator, so
the encoding, not the parser, was the defect. The list is the declared shape, and it
also carries `custom` **per piece** rather than per answer: a mixed multi-pick (two
toggles and one typed line) previously reported one flag for the whole thing.

Every guest that imports `lca:host/ui-dialogs` maps the new record in its
`wit_bindgen::generate!` and is answered positionally (entry `n` is question `n`), so
two questions sharing a `header` no longer collide. The `question` extension, the
conformance guest (both modes) and the committed `tool-world.wasm` fixture are
rebuilt; `docs/extension-authoring.md`'s questionnaire paragraph states the shape.

### gh #634: `command` and `hooks-tool-result` import `state`

Both worlds gain `import lca:host/state@0.7.0` - the extension's own key/value bag,
always granted and identity-scoped by the host.

```wit
world command {
  …
  import lca:host/state@0.7.0;
}
world hooks-tool-result {
  …
  import lca:host/state@0.7.0;
}
```

**Why an import and not a guest `static`.** A WASM extension's worlds are separate
instances with separate linear memories, so a `static` in the `command` world is
invisible to the `hooks-tool-result` world. `/formatter off` wrote one and the hook
read another: depending on which instance ran first the switch either did nothing
or silently turned back on. The bag is the only place two worlds can agree on a
value, and it is where the formatter's switch lives now.

Additive for every guest built before it: the host satisfies an import whether or
not the guest calls it, so nothing an extension *exports* moved. The cost is a
rebuild - the four `command` guests and the three `hooks-tool-result` guests map
the new interface in their `wit_bindgen::generate!`, and the formatter's committed
component was rebuilt for a canonical-call probe that calls the switch.

### gh #629: `oauth.begin` takes the flow's `state`

`begin(redirect-path: string)` becomes
`begin(redirect-path: string, state: string)`. The host answers a loopback request
only when it arrives on that flow's own path **and** carries that flow's `state`,
so a stray request (a browser's `/favicon.ico?v=1`, a second tab, another flow's
callback, a wrong state) is `404` and leaves the flow waiting instead of
completing or consuming the sign-in.

```wit
begin: func(redirect-path: string, state: string) -> result<tuple<string, u32>, error>;
```

**Why it is a parameter and not a host inference.** The state is the extension's
own CSRF token, built before the flow exists, and the host must know it before any
request can arrive. Reading it out of the authorization URL the extension later
passes to `open` would leave a window in which a request on the guessed path is
unvalidated - and `open` is best-effort, so a machine where it fails would never
have a state at all. An empty `state` means the authorization server does not echo
one (OpenRouter's shape); such a flow is identified by its path alone, which is why
that provider binds an unguessable one.

A guest built against the previous `begin` does not link against this host. The
line is unfrozen (`docs/abi-versioning.md`), every first-party component was
rebuilt, and the fix is what stops a stray request from killing a sign-in.

### gh #634: `context-transform` can ask whether the workspace is trusted

The line's eighth change: a new always-granted host interface, imported by the
`context-transform` world.

```wit
interface trust {
  project-trusted: func() -> bool;
  notify-once: func(key: string, message: string);
}
```

**Why it exists.** `project-memory` and `rules-compat` prepend workspace files
(`MEMORY.md`, `.cursorrules`) into `messages[0]`, and the WASM guest had no way to
ask whether that workspace was trusted - the guest's own comment said so
("the guest has no project-trust import"). The `learn` write path checked trust;
the *load* never did, so an untrusted clone's files reached the system prompt on
turn one. `project-trusted` is the missing question, answered by the host from its
grant store **at the moment the text is built**, so a `/trust` mid-session is
honoured on the next request.

`notify-once` is the other half: a transform has no UI region to draw in (ADR-0003),
and a withheld contribution must not be silent. The host deduplicates by key and
caps the number of distinct keys per extension per session, so the channel cannot
become a wall of text.

**Cost.** An **import**, so a component built before the line keeps loading and
running - the host satisfies an import whether or not the guest uses it. Every
`context-transform` guest that maps its imports in `wit_bindgen::generate!` gains
one `with:` line (four in-tree: `project-memory`, `rules-compat`, `skills`,
`conformance`), and the committed `conformance` and `skills` components are rebuilt.
Nothing a guest *exports* moved, so no label changes and no window changes:
`lca 0.6.x` still ships `abi 0.7` for this line.

### gh #149: the closed vocabularies are enums

The line's seventh change, and the **largest author-facing one**: six facts that
crossed the ABI as `string` are typed. WIT enums and variants serialise as their case
names, so **the bytes do not move** - a session log, a headless envelope and a
transcript read what they read before. What moves is where the vocabulary is checked:
from a comment (and, for a tool result's status, a `_ => Error` arm) to your compiler
and the canonical ABI.

```wit
enum tool-status { ok, error, denied, timeout }          // tool-result.status
enum message-role { system, user, assistant, tool }      // message.role
enum ui-region { status-line, footer, panel, modal }     // render/handle(region)
enum turn-status { ok, error }                           // post-turn-end, settle-summary
enum session-kind { session-start, user, assistant, /* … twenty, the log's `t` tags */ }

record tool-call {
  call-id: string,
  name: string,
  arguments: string,
  parent: option<string>,   // NEW: the call that made this nested one
  extras: list<extra-pair>,
}

record session-record {
  kind: session-kind,       // was `string`
  id: string,
  body: string,             // still JSON text (gh #149 scopes record typing out)
  extras: list<extra-pair>,
}
```

**Breaking for the contract, inside the open line** (ADR-0054). A record field is a
break; no world, name, window or `ABI_VERSION` moved, and every guest that exports a
record carrying one of these recompiles - the compiler names each one.

**What an author must do.** Rebuild against the 0.7 `wit/`. Then: a status is
`ToolStatus::Ok` rather than `"ok"`, a role is `MessageRole::User`, a session record's
kind is a `SessionKind` case, and a nested call's parent is `call.parent` rather than
a split of `call.call-id`. **There is no compat read this time**, deliberately: a new
enum *case* can have a typed alternative, but a record field cannot be read out of the
older shape at all, so the break is at the link. Do not write a `_ =>` arm to paper
over a case you do not handle - the compiler is the reason this change exists.

The two values that stay strings on purpose are named in the ADR: `tool-spec.exposure`
(additive by design, already refused when unknown) and `trust-decision.trusted`
(fails safe, and outside this item's six).

### gh #353: tools declare their output schema

A tool's structured result crossed as gh #49's untyped `output-schema` extras key,
so a guest/host skew on the payload surfaced at model-read time - a confused model
or a failed downstream parse - never at the boundary, and never naming the field
(ADR-0053).

```wit
record schema {          // the single-tool world
  name: string,
  description: string,
  parameters: string,
  /// JSON Schema for this tool's structured result, as JSON text, when it
  /// declares one.
  output-schema: option<string>,
  extras: list<extra-pair>,
}

record tool-spec {       // the catalog world - same field, same rule
  name: string,
  description: string,
  parameters: string,
  output-schema: option<string>,
  exposure: string,
  namespace: option<tool-namespace>,
  annotations: option<tool-annotations>,
  extras: list<extra-pair>,
}
```

**Breaking for the contract, inside the open line.** A **record field** is a break
(the versioning table), so every guest exporting `get-schema` or `get-tools`
rebuilds - the compiler names each one. No world, name or window moved.

**What the host does with it.** The payload a tool returns under the
`structured_content` result key is validated against this schema at **both**
crossings (the single-tool `run` and the catalog `run-tool`), with the argument
validator the tool-call path already uses. A payload that disagrees is **refused
as an error**, naming the failing path:

```
tool `report` returned a structured result that does not match its declared output schema:
  at $.answer: expected integer, found string
  the extension's schema and its payload disagree; rebuild the extension against this
  host's `wit/` (docs/extension-authoring.md, "Structured results") or fix the payload
```

It is not degraded to the text fallback: a tool whose structured payload
disagrees with its declaration has already failed, and handing the model the text
version hides that from everyone who could fix it.

**Absent means unvalidated** - exactly the behaviour before this field - and the
model-visible `content` path is untouched. A declaration the host cannot parse is
a **refused registration**, not a silent no-op.

**The vocabulary is this host's, not JSON Schema's**: `type` (a name or a union of
names), `enum`, `required`, `properties`, `items`. A keyword it does not model
matches everything, so a schema built on `oneOf`/`$ref`/numeric bounds is weaker
than it looks.

**What an author must do:** rebuild against the 0.7 `wit/` and move the schema text
from the spec's extras key into the typed field. The extras key is still **read**
as a compatibility fallback for one minor version (the typed field wins when both
are present), so a guest that has not moved yet keeps being validated; its removal
condition and scan row are in `docs/abi-versioning.md`'s "Compatibility reads".

### gh #354: `command` can read the session's own turns

`/handoff` could not see the conversation it was asked to hand off: `run(argument)`
carries the inline argument and nothing else, so the extension shipped a static
notice where its document belonged. A new host-package interface (ADR-0052), imported
by the `command` world:

```wit
// wit/deps/lca-host/session.wit
interface session-turns {
  use types.{message};
  /// The most recent display turns, newest last, at most `max-turns` of them.
  get-recent-turns: func(max-turns: u32) -> list<message>;
}
```

**Always granted** - no manifest capability, no consent text: reading the session one
is already inside is not a gated act. The host resolves it through the **display view**
the transcript reads (tip ancestry followed, context edits applied, compaction
summaries in place of what they replaced), so an abandoned branch is not in it and a
message a transform removed is not either. **Reasoning blocks are not in the feed**: a
handoff document is the conversation, and a model's private reasoning (and its replay
signature) is neither addressed to the next agent nor safe to paste into an artefact.

`max-turns` is a **request**: the host caps it at 200 turns, cuts any single message at
4 KiB head-and-tail, and keeps the whole answer under 256 KiB by spending the budget
from the newest end on whole turns. A guest cannot pull an unbounded document out of
the session it is inside.

**The same change gives the `command` world `completion` and `fs`.** Both were
reachable from the tool and compaction worlds only, so a command guest could declare
`[capabilities.completion]` and `[capabilities.fs]` in its manifest and call neither -
which is the other half of why `/handoff` had a notice instead of a document. Denied by
default like every capability; the manifest's grant raises them.

**Nothing breaks for an existing guest.** All three are imports, and the host
satisfies them whether or not a guest uses them, so a command component built before
this line keeps loading and running (the argument `world-tool.wit` makes for `tools`
and `net`).

**What an author must do:** nothing, unless you want the feed. Then rebuild against
the 0.7 `wit/` (each world's `wit_bindgen::generate!` maps exactly the imports it
declares, so a guest that does not add the import needs no change) and call
`get-recent-turns`. An empty or not-yet-started session answers an empty list rather
than an error.

### gh #123: `command` gains typed completions and ordered effects

The `command` world's spec and its one-shot `run` were the last stringly surface an
extension author touched (ADR-0051):

```wit
variant completion {
  none,
  file,
  candidates(list<string>),
}

record spec {
  name: string,
  hint: string,
  completion: completion,
  extras: list<extra-pair>,
}

variant effect {
  insert-text(string),
  submit-prompt(string),
  send-message(string),
  switch-session(string),
  set-model(string),
  show-widget(string),
  /// Ask the user; on yes the runner continues with the effects **after** this one.
  confirm(string),
  none,
}

run: func(argument: string) -> list<effect>;
```

**Breaking for the contract, inside the open line.** A guest that exports `command`
rebuilds its `run` as a `list<effect>` and maps the new cases (the compiler names
every site); a guest that *reads* a spec's `completion` now reads a variant. No
label moves and no window changes - `ABI_VERSION` stays `0.7`, and the line's
annotation in `docs/abi-versioning.md` records this as its fourth change.

**Why the shape is not exactly the issue's sketch** (ADR-0051 has the reasoning in
full): `list` is a WIT keyword, so the case is `candidates`; WIT has no recursive
types, so `confirm` is a **gate in the plan** rather than a pair of nested lists, and
that flat form is what the executor's stop rule wants anyway; `none` stays a member so
a no-op states itself; and `show-tree` is deliberately **not** here, because the `ui`
world's regions are pull-only (a guest's own `render` export) and a command's one-shot
tree has no slot in that model yet.

**`submit-prompt` vs `send-message`** is the editor: `submit-prompt` puts its text in
the editor and submits it (the composer ends empty), `send-message` delivers its text
without touching what the user was typing.

**What an author must do:** rebuild against the 0.7 `wit/`. If your guest exports
`command`, return a list (one element is the common case) and add arms for
`send-message`, `switch-session`, `set-model` and `confirm`; if it declares
`completion`, declare a variant case rather than a string - and note that a declared
completion now actually reaches the editor, which it did not before.

### gh #352: `content-block` gains a typed `reasoning` case

A record and one case added to the shared content variant (ADR-0050):

```wit
record reasoning-block {
  text: string,
  signature: option<string>,
}

variant content-block {
  text(string),
  image(tuple<string, list<u8>>),
  reasoning(reasoning-block),
}
```

**Breaking for the contract, additive for old artifacts.** A guest that maps content
blocks gains an arm (the compiler names every site); a guest that only constructs
messages is untouched. The case has to carry a payload, which is why it is a record and
not the payload-free shape gh #581's truncation case has.

**`signature` is `option<string>` on purpose.** Absent and empty are different facts: a
vendor that issued no signature must send no field, and the gateway rejects both casings
of an empty one. The `text` half may be empty - some vendors redact the reasoning and
keep only the signature, the shape the native path already carried.

**The old channel still works for one minor version.** The host keeps writing the
reserved `thinking-signature` message extra, because a guest built against `@0.7.0`
before this case rebuilds its reasoning block from that key; dropping the write would
lose its signature silently, and a provider then fails its replay check. Converted
guests read the typed case and never the key, and
`tests/regressions/352-typed-reasoning-block.rs` scans every guest source to keep that
true. The write goes away after the first minor release that follows this case, when no
in-tree guest names the key.

**The wire rule that came with it:** on the outgoing Gemini part the signature is a
**sibling** of `functionCall`, never nested inside it - the gateway rejects the nested
placement live, in both casings, and the public docs suggest the opposite. That is the
extension's own serialization, not the ABI's, but it is the reason the block carries the
signature rather than a separate field, so it is recorded here and in ADR-0050.

**What an author must do:** rebuild against the 0.7 `wit/`. If your guest maps content
blocks, handle the `reasoning` case (a provider that wants replay fidelity returns the
block with its signature; a transform that ignores it can pass it through unchanged). If
your guest needs a replay signature, read it from the block - the extras key is on its
way out.

### gh #581: `stream-event` gains a typed `truncated` case

One case added to the `provider` world's exported event variant, carrying no
payload:

```wit
variant stream-event {
  // ... text-delta, reasoning-delta, tool-call-*, usage, error ...
  truncated,
  vendor-event(tuple<string, string>),
}
```

**Breaking for the contract, and this is the case the escape hatch was for.** A
guest *consumes* this variant only if it does something other than construct it;
such a guest now has a case it must name (or cover with `_`). A guest that
*constructs* events needs no arm to keep compiling, and one that wants to report
a cut emits `truncated` instead of `vendor-event("truncated", "")`. The host is
the only consumer in this tree, and it gained the case in the same change.

**The old shape still works for one minor version.** `vendor-event("truncated",
"")` keeps mapping to the truncated fact on the host, because a component built
against `@0.7.0` before this case landed - or a third-party guest copying the
round trip from an older doc - can still send it, and dropping the read would
turn its truncated answer into a complete one silently. The typed case is the
path every in-tree guest now takes; `TRUNCATED_KIND` is kept as that compatibility
read and goes away after the first minor release that follows this one, once no
in-tree guest emits it (`tests/regressions/581-typed-truncated-event.rs` is the
scan that makes the condition checkable).

**Why:** the turn depends on the truncation for a user-visible banner, and before
this case the fact crossed the boundary as a string kind plus an empty payload -
checked on both sides, but a typo in either spelling was a compile-time no-op and
a runtime loss. A variant case makes the compiler carry it.

**What an author must do:** rebuild against the 0.7 `wit/`. If your guest reports
a truncation, emit `truncated` (not the vendor event). If your guest matches on
`stream-event`, add the case or a `_` arm.

### gh #407: `ui-dialogs` gains the tabbed questionnaire

**This change opens the 0.7 line.** The 0.6 line was frozen for interface
changes on 2026-10-08 (`docs/abi-versioning.md`), and the freeze says the next
WIT addition opens the next line with its own annotation — so the package
version moves `0.6.0` → `0.7.0` and every manifest rebuilt against this `wit/`
declares `abi = "0.7"`. The label moves; the support window does not shrink:
0.6 components keep loading on a 0.7 host (current line plus the one before).

One function and two records added to a host import interface:

```wit
record question {
  header: string,
  prompt: string,
  options: list<string>,
  multiple: bool,
}

record answer {
  header: string,
  value: string,
  custom: bool,
}

questionnaire: func(title: string, questions: list<question>) -> result<option<list<answer>>, string>;
```

**Breaking for the contract, additive for old artifacts.** A guest rebuilt
against this `wit/` sees the new function and records on
`lca:host/ui-dialogs@0.7.0` — the interface it already imports — so a guest
that wants the questionnaire has to be rebuilt, and one that does not is
untouched. A component built *before* this line imports the same interface and
never calls the new member, which the host satisfies whether or not it is
called (the rule `tools` established in gh #77 and `net` repeated in gh #302);
`tests/regressions/407-questionnaire-abi.rs` loads such a component and drives
its tool, so the claim is proven rather than asserted. That argument is about
**link** compatibility, and it is why the *window* keeps 0.6 artifacts loading;
it is not what decides which line a change belongs to — the freeze does, and
the freeze is why this is 0.7 rather than a quiet addition to a released 0.6.

**Why:** today a model asking three clarifications costs three sequential host
pickers - `extensions/question`'s `ask_all` loops `select`/`input` once per
question - with no progress indicator, no per-question state, no review and no
single submit. With this member N questions are answered in **one** modal, one
turn, one submit: tabs with `■`/`□` answered/pending markers, a review frame
before it fires, and an inline "type your own" editor per tab. The chrome stays
the host's (an extension still never draws a modal, `docs/extension-authoring.md`
§dialogs), so the spoof-proofing does not change with the answer count.

**What an author must do:** rebuild against the new `wit/` and declare
`abi = "0.7"`. No other source change is needed for any world — every export in
every `world-*.wit` is byte-identical to 0.6's; the only interface change is the
one recorded here, and it is an addition to a host import. An extension that
declares `abi = "0.6"` keeps loading on a 0.7 host (the window) but cannot use
`questionnaire`.

## 0.6 development window — gh #302: the `tool` world imports `net`

One import added to the `tool` world:

```wit
import lca:host/net@0.6.0;
```

**Breaking for the contract, additive for old artifacts.** A world that gains
an import requires every component built against the new `wit/` to satisfy it,
so a rebuilt guest must map the interface (thirteen tool-world crates gained the
one `with:` line). But the host satisfies an import whether the guest calls it
or not — the rule established for `tools` in gh #77 — so a component built
*before* this line still links and runs. That is the claim "additive" makes, and
it is proven rather than asserted:
`tests/regressions/302-tool-world-net-import.rs` loads `tool-legacy`'s
committed component (built against a tool world with no network at all).

**Why:** `extensions/webfetch` had no way to reach the network in WASM mode, so
its tool existed only on the native path and returned a deferral in the
sandbox. With this import both halves run the same `fetch` → `convert`
pipeline over a `NetView`, which is what NFR-25 asks. The interactive per-host
consent behaviour landed earlier under the same issue and is unchanged: a
request from the `tool` world asks for an ungranted host (the model or user
chose that URL), every other world keeps the plain deny, and `[capabilities.net]`
is still required — the import grants nothing by itself.

**No label bump.** This is an in-place window change (ADR-0028); `lca 0.6.x`
ships `abi 0.6`.

## 0.6.0 (ABI train, 2026-10-07 — cycles 3+4: gh #172 + #124, gh #77 + #45)

The train's last break, then the freeze: the `tool-catalog` world
(multi-tool suites with exposure and namespaces), the `lca:host/tools`
import (nested calls, active-set control, callable listing), and eight
opt-in hooks worlds. The `tool` world and the six-point `hooks` world
are byte-identical: single-tool guests and old hook guests load and
run unchanged. Same label, same window (`0.5..=0.6`); after this
cycle `wit/` + `schemas/` freeze for the 0.6 line (the freeze note in
`docs/abi-versioning.md`).

- **Added:** the `tool-catalog` world: `get-tools` over `tool-spec`
  (`name`, `description`, `parameters`, `exposure`, `namespace`,
  `annotations`, `extras`) and `run-tool(name, call)` (gh #77).
  Exposure is a validated string (`direct`, `model-only`, `codemode`,
  `deferred`, `hidden`); only `direct` tools declare.
- **Added:** the `lca:host/tools` import (`execute-tool`, `list-tools`,
  `set-active-tools`, `get-active-tools`), imported by the `tool` and
  `tool-catalog` worlds and gated by the `tools` manifest capability
  (gh #77). Nested calls run `<parent>/<n>` with the parent attached.
- **Added:** eight opt-in hooks worlds, each declared in the manifest:
  `hooks-message` (`message_end` replace), `hooks-tool-call`
  (composable mutation/block), `hooks-tool-result` (composable
  results), `hooks-stream` (normalized observation, replayed in
  order), `hooks-settle` (`turn_end` / `agent_before_settle` with
  append-and-continue-once), `hooks-compaction` (veto + failure),
  `hooks-cache` (warming votes), `hooks-trust` (trust votes) (gh #45).
  The six-point `hooks` world is untouched.
- **Changed (compatible):** the `tool` world imports `lca:host/tools`.
  Imports are host-satisfied whether the guest uses them or not, so
  single-tool guests built before it keep linking (gh #77).

**Migration (cycle 4):** suites declare `tool-catalog` (and keep or
drop the single-tool world); orchestrators declare
`[capabilities.tools]` and call through the import; hooks declare the
worlds they handle. No migration for single-tool or six-hook guests:
they rebuild with no source change.

The train's first real interface break: the `ui` world redesign plus the
`ui-dialogs` host import. `lca:ext@0.6.0` / `lca:host@0.6.0`; the host
loads manifests declaring `0.5` or `0.6` (the window), but a 0.5-built
`ui` component that links the old widget shapes is refused legibly -
interface bytes changed, so same-line indistinguishability no longer
applies to the `ui` world.

- **Added:** `text-style` (fg/bg role-or-hex plus bold/dim/italic/
  underline) and the `styled-text`, `markdown`, `button`, `table`, and
  `scroll-container` widget cases (gh #172).
- **Changed (breaking):** `boxed` carries the border role and
  background tint (`tuple<option<string>, option<string>,
  option<string>, u32>`); the `interaction` input gains
  `click-widget`, `click`, and `scroll` (gh #172).
- **Added:** the `lca:host/ui-dialogs` import (`confirm`, `select`,
  `input`, `notify`), imported by the `tool`, `command`, `hooks`, and
  `ui` worlds (gh #124, gh #172).

**Migration:** rebuild against `@0.6.0`, declare `abi = "0.6"`, and
adjust `boxed` constructions plus the `interaction` handler's new cases
(the handler must be exhaustive over the `input` variant). A `ui`
component still built against 0.5 shapes does not link (its imports name
`@0.5.0`, which the 0.6 host no longer provides) and is refused with
the window message; other worlds' 0.5 components are unaffected where
their shapes did not change.

## 0.4.0 (release train, 2026-09-27)

The ABI label now tracks the product minor (ADR-0028's second annotation):
`lca 0.4.y` ships `abi 0.4`. No interface bytes changed between the 0.2 line
and this label; this train carries the in-place 0.2 changes below under the
0.4 label. The train's breaking item is `provider-models.list-models`'s new
`settings` parameter (ADR-0035).

**Migration (0.4.0):** rebuild against `@0.4.0`, declare `abi = "0.4"`, implement the
`settings` parameter, and push both registry tags. A component still
declaring `abi = "0.2"` is refused at the manifest check with a message
naming the accepted `0.3..=0.4` window - a legible refusal, not a link error.

## 0.2.0 (in-place development line, 2026-09-26 — superseded by the 0.4.0 relabel)

- **Breaking (in-place):** `provider-models.list-models` now takes
  `settings: list<extra-pair>`, the same opaque `setting: value` pairs
  `provider-completion` carries in its request `extras` (ADR-0035). A
  provider can now see its own persisted configuration when asked for
  models, instead of only the environment. A component built against the
  previous 0.2 shape fails to link and is refused at load.

Written for extension authors. Each entry names the version, the date, and
every change grouped as added, deprecated, removed, or fixed, with a
migration note for anything breaking (docs/abi-versioning.md).

## 0.2 development — closed (2026-09-25 to 2026-09-27)

The ADR-0028 development window's single **in-place** line. Breaking changes
land here without a minor bump (ADR-0028's annotation): the package stays
`@0.2.0`, every manifest stays `abi = "0.2"`, and this section is the running
record rather than one entry per change. The host loads 0.2, the previous line
(0.1), and the 1.0 freeze line, so nothing installed stops loading. The 1.0
entry below is the freeze's; 1.0 is a snapshot-and-relabel of the final 0.2
with no interface change between them.

### Changed (breaking)

- The `provider` world gains the `provider-login` export: `login-options`
  and `login-submit`, the host-rendered picker over the extension's own
  presets (ADR-0033). A provider component must export it; the two
  first-party providers and the conformance extension are rebuilt in the
  same change. **Migration:** implement `login-options`/`login-submit`,
  returning `login-result::ok` with no options if the provider has none.
- `types.message.content` is now `list<content-block>` instead of a joined
  `string`, and the new `content-block` variant carries `text(string)` or
  `image(tuple<string, list<u8>>)`. A provider can carry a typed image
  instead of text only (ADR-0029). **Migration:** read each block in order;
  the `text` blocks join to the old string, and `image` blocks are new. A
  rebuilt component declares `abi = "0.2"`.

### Added

- The `resources` host import (`lca:host/resources`): `list-resources` and
  `read`, the extension's own read-only `resources/` data bag (ADR-0030).
  Always available (like `log`), package-scoped, own tree only, per-call size
  capped; the same seam serves both delivery modes (ADR-0032). Imported by
  the `tool`, `provider`, `compaction`, `context-transform`, and `ui` worlds.
  Additive: a new host import interface, so an extension built against the
  previous WIT keeps loading; a rebuilt component declares `abi = "0.2"`.
- The `state` host import (`lca:host/state`): `read`, `write`, `delete`, and
  `list-keys`, the extension's own mutable, non-secret data bag (ADR-0030).
  Always available, identity-namespaced, size-capped, wiped on uninstall;
  not secret-grade (secrets go in `credentials`). Imported by the same five
  worlds. Additive, same as `resources`.
- The `content-block` variant in the `types` interface.

##1.0.0 — 2026-09-23

The freeze release: the ABI is now stable under semver, no breaking
change ships without2.0, and the pre-freeze punch list is closed out in
this one line - `provider` gains the `login`/`logout`/`usage` identity
exports (ADR-0012), the `compaction` and `context-transform` worlds
join the surface (ADR-0015), the `completion`, `net-local`, and `pty`
capabilities join the catalog (ADR-0015/0011/0016), `usage` carries
`cost`, every record carries `extras`, the widget vocabulary gains
`image` with its reserved `vendor` case, and the hook points are fixed
at `pre-turn`, `pre-tool-use`, `post-tool-use`, `post-turn-end`,
`attention-required`, `session-close`.

A host at1.0 loads extensions built for0.1 unchanged: that line is
the freeze grandfather (docs/abi-versioning.md).

##0.1.0 — the pre-freeze line (superseded by1.0.0)

The initial surface, ahead of the Phase 8 freeze at 1.0.

### Added

- Worlds `tool`, `command`, and `hooks` with the hook points fixed at
  `pre-turn`, `pre-tool-use`, `post-tool-use`, `post-turn-end`,
  `attention-required`, `session-close`.
- The `types` interface: `tool-call`, `tool-result`, `message`, `usage`
  (with `cache-read`, `cache-write`, `cache-write-hour` — the WIT spelling
  of the JSON `cache_write_1h`, since a WIT identifier may not start a
  segment with a digit — and `cost`), and
  `session-record`. Every record carries a reserved `extras` list of
  key-value pairs; WIT has no map type, so the SRDD's "map of string
  pairs" is realized as `list<extra-pair>`.
- Host import `lca:host/log`, always granted, message truncation at the
  configured limit (FR-EXT-10).
- Pending (added by their phases before the freeze, per the punch list in
  docs/abi-versioning.md): worlds `provider`, `ui`, `compaction`,
  `context-transform`; host imports `fs`, `net`, `net-local`, `oauth`,
  `credentials`, `process`, `pty`, `completion`, `ui`.

## 0.5.0 (release train, 2026-09-29)

The ABI label tracks the product minor (ADR-0028's second annotation):
`lca 0.5.y` ships `abi 0.5`. **No interface bytes changed between the 0.4
line and this label** — it is a relabel, carrying the same in-place 0.4
interface forward under the 0.5 label, exactly as the 0.4 train carried
0.2's changes forward.

**Migration:** rebuild against `@0.5.0` and declare `abi = "0.5"`. A
component still declaring `abi = "0.4"` keeps loading (the window accepts
the previous line); one declaring `abi = "0.3"` is refused at the manifest
check with a message naming the accepted `0.4..=0.5` window — a legible
refusal, not a link error.
