# Using LCA in the terminal

Run `lca` from the folder you want to work in. That folder is the
workspace: file tools resolve inside it, sessions group under it, and
its `.lca/` directory holds project settings once you trust it. New
here? Install first ([installation](installation.md)), then come back.

## First session

1. `lca` opens on an empty session with `no model` in the status line.
2. `/login` opens the endpoint picker — 19 presets ship (OpenAI,
   OpenRouter, DeepSeek, OpenCode Go, …) plus `Custom endpoint…` for
   any OpenAI-compatible base URL. Each row names its credential
   provenance when it has one (`✓ env: VAR` or `✓ configured`), warns
   when another login kind covers the provider (for example
   `• API key configured` on a subscription row), and shows a type
   badge only when the list mixes credential types. Pick one, paste
   the API key into the masked field. The key lands in that
   extension's own credential namespace, never in the session log.
3. If the endpoint is not covered by the extension's manifest, a
   consent prompt names the exact host and asks once; allowing it
   persists an ad hoc grant for the project. After the approval LCA
   checks the sign-in against the endpoint's model list: a refused key
   is reported with the endpoint's message and the key is asked for
   again, keeping the base URL and model already entered (gh #742).
4. **A multi-step login keeps its trail.** Each finished step stays on
   the modal above the next one, and a value you typed is shown as
   input (`> value`) rather than as prose — so if a step fails you can
   still read the URL you were told to visit and the code you were
   told to paste. A step the flow collects **as a secret** (the API
   key) is shown as asterisks and is never stored in the clear, so it
   cannot reach the scrollback or the transcript. When the flow ends —
   success, failure, or `Esc` — the trail moves into the transcript,
   where scrolling cannot lose it.
5. `/model` filters the live model list from that endpoint; pick one.
   `Ctrl+P` cycles enabled models (`Ctrl+Shift+P` or `Alt+P` cycles
   back), `Ctrl+S` saves the highlighted one as the default every new
   session starts on.
5. Type a prompt and press `Enter`. Answers stream as they arrive;
   `Ctrl+C` cancels the turn and keeps everything already written. A
   running MCP tool call is released at once and its server is told; the
   server process keeps running for the next call.
   While a permission/question/extension confirm modal asks for an
   answer, `Ctrl+O` still expands or collapses the tool cards behind it
   so you can read the full command or diff before deciding; `Esc`
   still dismisses the modal.

## Offline mode

`--offline` (or `LCA_OFFLINE=1`) silences automatic network activity for the
run; model traffic still flows. It reaches every surface that would otherwise
fetch on its own:

- `lca update` (including `--check`, `--extensions`, `--models`, and `--all`)
  refuses before any request with exit code 2 and says to run it without
  `--offline`. `lca ext install <local-path>` still works because it needs no
  network; remote extension installs and updates keep their existing refusal.
- The `/extensions` hub reads only cached catalog documents. With no cache it
  shows the installed rows and an honest `offline - ... showing installed only`
  notice; with a warm cache it shows the cached available rows and marks them
  stale. Approving a remote install is refused before any resolve, naming the
  offline mode and how to proceed, and leaves the install tree and grants
  untouched.
- The daily update check, automatic catalog refreshes, and remote installs are
  skipped; explicit model requests are not.

## Update lca

`lca update` replaces the program that runs it, in its own folder, on its own channel, and never edits the `PATH`; it runs the same installer the one-liner does, after fetching the script fresh: `--check` only reports, `--extensions` updates installed extensions, `--models` refreshes catalogs, `--all` does everything, and `--force` reinstalls when current. On Windows it works while `lca` is running: the old `lca.exe` is renamed aside and removed by the next run (gh #729). Windows builds of 0.7.0 and older cannot install this version through `lca update`; run once: `irm https://raw.githubusercontent.com/misaalanshori/lca/main/install.ps1 | iex`.

## Installed extensions and disk use

Installed extensions live under `~/.lca/extensions/<name>/`: the manifest, the
component named by its digest, and a `compiled/` folder holding the newest
compiled copy for this computer (keyed by the component's digest and LCA's
runtime compatibility hash). The copy takes about 3.5 times the component's
size (the 20 MB browser prototype's copy is 67 MB), is prepared during
`lca ext install` and `lca ext update`, is ignored and rebuilt when damaged or
made by another LCA version, is replaced on update, and is removed with
`lca ext remove`. A component over 5 MB prints one `Preparing ...` line while
its copy is made; a preparation failure is a warning, not a failed install.

At load the component is checked against the lockfile digest. A changed file
is skipped with `warning: skipping `NAME`: its file changed after you installed it. Install it again: lca ext install NAME`,
and `lca ext info NAME` prints `file: changed after install`.

## Send a prompt

The editor holds one message. `Enter` sends it; `Shift+Enter` inserts
a newline (or `Ctrl+J` where the terminal eats modified keys).
`Tab` completes file paths. An `@` anywhere a word starts completes
file paths too — `Check @src/m`, `(@src/m` and `请查看，@src/m` all work —
while a `/` only opens the command menu at the start of a message, so a
url or a path you type mid-sentence never raises one. Quote a path with
spaces (`@"My Docs/` or `"src/my component/`): values auto-quote, accepting a
quoted directory keeps the caret inside the quote, `Tab` on a directory drills
deeper with the popup open, and accepting a file adds a trailing space and
closes. `@pkg/tui/ed` scopes the search to that directory, shallow matches rank
first, and `.gitignore`d directories stay out of the list. When the menu has
descriptions, they share one column measured from the widest label, and
rows that come from somewhere other than the agent itself say so —
`[skill]`, `[extension: name]`, `[prompt: project]`; `/s` ranks `/settings`
above the `skill:*` rows while `/skill:…` still reaches skills. A long prompt does not push the
transcript off the screen: the editor shows at most 30% of the terminal's rows (never
fewer than five) and keeps the caret's row in view, and the rows out of view are
counted in the composer's own border — `─── ↑ 4 more ───` above, `─── ↓ 12 more ───`
below — so the window costs no extra rows. Arrow keys move the completion menu with
the caret rather than dismissing it: stepping back into `/mod` narrows the list, and it
closes only when the caret leaves the token. `!command` runs a
shell command and sends its output with your message; `!!command` runs one the model
never sees. The card says which one you ran: `!bash …` in the accent
color, `!!bash …` quiet, so the context boundary is visible at a glance
and still readable with color off. Paste an image and it rides the turn
when the model takes vision (`/attach` does the same from a path). A
transcript can hold several images: each one gets its own place on screen,
keeps the rows its own height needs, and the next message starts below it
rather than on top of it. Scrolling back over an image does not re-send it.
On a terminal without inline graphics — tmux, most editors' terminals — it
shows a labelled placeholder instead of guessing. When the image came from a
**file** (`/attach`) and the terminal forwards hyperlinks, that label is a
link to the file — `[Image: ~/pics/chart.png [image/png] 320x240]` — so it can
be clicked open; the `~/` form keeps your home directory name off the screen.
A clipboard paste has no file to link to, and an attachment whose file has
been pruned is shown as a plain label rather than a link to something gone.

A large paste — more than ten lines, or over a thousand characters — is
replaced by a chip, `[paste #1 +25 lines]`. The chip is one object: `Left`
and `Right` cross it in a single press, `Backspace` removes all of it, and
the caret on it highlights the whole badge. A **multi-line paste never
submits**, whatever line endings it carries, so it is safe to paste code
whose lines end in `\r\n`. `Up` recalls an earlier prompt with its chips
intact rather than expanding them back into the editor, and a recalled
prompt sends exactly the bytes the original did. `Ctrl+X Ctrl+E`
opens the prompt in `$EDITOR`/`$VISUAL` with every chip **expanded to its
content** — an editor has no way to know about
the chips — and the buffer you save comes back as plain text, so editing
inside an expanded paste replaces that paste: the old content is dropped
rather than kept behind a label that no longer describes it. The editor's
buffer file is created `0600` (owner-only), because a prompt can contain
secrets.

## Follow the work

Every tool call lands on the transcript as its own card with its
arguments, result, and cost. Click a card to collapse it; `Alt+T`
toggles how much of a reasoning run shows (snippet, full, hidden).
An `edit` shows its change as numbered rows — the file's own line numbers
down a dim gutter, with no `@@`/`---`/`+++` chrome, because the card header
already names the file — and when one line replaced another the changed
words are inverted so a one-word fix reads as one word (gh #392). A `read`
names the lines it asked for (`src/lib.rs:100-149`), and a tool with no
purpose-built summary lists its arguments as `key="value"` on the card and
one per line when expanded.
The footer tracks the folder, session, model, context share, and
accumulated cost.

**Meta events fold** (gh #393). A compaction summary, a branch summary, a skill
invocation and an extension's own message are all prose you have already watched
happen, so each one is a card that names itself in one line — `[compaction] Compacted
from 128,450 tokens via llm (ctrl+o to expand)` — instead of a wall in the transcript.
`ctrl+o` opens every card at once (it is the key that already expands a tool card's
output), and clicking anywhere on one card opens just that one. A compaction or
branch summary with a usage record also adds one muted line underneath with its
tokens and cost, and that line returns on `/resume`. The prose is the record
you already have: a compaction's summary is still in the session log, reached through the
card, and a skill's instructions still reach the model in full — only the view folds.
Folded is not hidden: the line names the kind, the strategy that produced it, the record
range it replaced, and its entry or token count, so you can see your context was
summarised without opening anything.

The startup header is a block (gh #399, gh #400). Its first lines are the LCA mark
beside a line of key hints and a line telling you how to see more; beneath them sits
**one line** naming the version, the resource counts, and the key that reveals the
rest (`ctrl+o`, the same key that expands a tool card). Press it and the resource
line opens into the full table — every context path that loaded, one row per
non-empty resource section — so a missing resource is visible without being a wall
on every launch. Sections with nothing in them print nothing, and a long path is
shortened with an ellipsis rather than pushing the row past the pane. The header
keeps its expanded state across `/new`, so opening a fresh session does not make you
press it again.

After an upgrade, a fresh interactive start prints one line under the header,
`Updated to X.Y.Z. /changelog shows what is new.`, while a first start and a
resumed session print nothing.

The mark's three colours are the logo's own — they do not follow `/theme`, because
they are icon colours rather than app colours. Every key on the hint line comes from
your live keybindings, so a rebind changes what the header says; an action you have
unbound is left off rather than shown as a blank key. On a narrow terminal the
header degrades rather than wrapping: the mark becomes the word `LCA` and the text
follows beneath it, and on a terminal too narrow for that the version line is
printed alone. Apple's Terminal mishandles the half-block glyphs the mark is built
from, so it always gets the wordmark. Set `ui.quiet_startup` to `"header"` for the
version line only, or `true` for no header at all.

**A shadowed extension says so.** When two extensions claim the same name the
registry keeps the first (`installed` beats `bundled`, a project copy beats an
installed one) and disables the other for the session. That decision is reported
rather than silent: a line like

    extension "formatter" collision: ✓ ~/.lca/extensions/formatter / ✗ bundled (skipped)

names the name, both sides and which one won. It is a **diagnostic, not decoration**,
so it shows even with `ui.quiet_startup = true` — that setting hides the header, not
the reason your install is not the thing answering. Nothing about the session
changes: the winner runs, the loser is skipped, and the turn continues. You can start typing before the header finishes:
the keyboard is read from the first frame, so what you type is
buffered and lands in the editor in order rather than being lost or
appearing late. `Ctrl+C` during that startup window is honoured too,
so leaving a slow start does not require waiting for it.

LCA does not ask before every tool call. Watch the transcript,
review diffs, and keep credentials out of the room (see
[Security](security.md)).

## Search tools

The model searches the workspace with `list`, `glob` and `grep`. `Esc`/`Ctrl+C`
cancels a running search along with the rest of the turn; the search runs off
the turn's own task, so the cancel is read while it works and the answer says
`Search cancelled`. Searches cover folders and regular files only: pipes,
sockets and devices are left out, and `read`, `write`, `edit` and `grep` on one
refuse it by name instead of waiting. An unreadable folder or file no longer
ends the search; the others are searched and the result carries a counted note
(`[1 folder could not be read]`, `[1 file could not be read]`). `grep` skips
files over 10 MB while walking a tree and says `[1 file over 10 MB was skipped]`;
a file named directly in `path` is searched whatever its size. Search results
show paths relative to the workspace, including on Windows and in a project
opened through a link; `list` shows names as given. Searches still follow
`#759`'s read rules: a deny rule hides an entry and a credential file that needs
approval is skipped and named under the result.

## Reading large files

`read` returns at most 2,000 lines or the result size limit, whichever comes
first, starting at the requested `offset` (or the file's start). A page keeps
whole lines from the beginning of the window, and its note names the last line
shown and the next `offset` to use, so following the notes visits every line of
a file exactly once. A single line larger than the whole limit is named
instead of shown, with a `shell` `sed`/`head -c` command that prints its first
bytes and the offset to continue after it. `limit` accepts a positive number;
`limit: 0` is refused.

## Run a batch of tool calls

The optional `batch` extension lets the model run several tool calls in one
model round and read only a filtered, budgeted summary instead of every raw
output:

```sh
lca ext install batch
```

It is one model-visible `batch` tool (a `tool`-world guest) holding the `tools`
grant. Every listed call goes through `lca:host/tools` and the host's
`execute-tool`, so it runs with the same argument validation, hooks, and
permission checks as a call issued by the model; the nested calls carry
`<parent>/<n>` ids in the transcript and session log. The install consent names
the grant and its reason: "This lets it list, activate, and call other tools in
the session."

The model calls `batch` with:

```json
{
  "calls": [
    {
      "tool": "read",
      "arguments": {"path": "src/lib.rs"},
      "lines_containing": "pub fn",
      "max_chars": 2000
    },
    {"tool": "list", "arguments": {"path": "src"}}
  ],
  "total_chars": 8000
}
```

- `calls` (required) holds 1 to 32 calls, run **sequentially in input order**.
  A WASM guest is single-threaded, so calls do not run in parallel; the
  `codemode` script's `Promise.all`/`Promise.allSettled` preserve result order
  for the same reason, not concurrency.
- `tool` names any callable tool (direct tools while active, codemode and
  deferred tools whenever registered; never hidden or model-only tools).
  Calling `batch` inside `batch` is refused by name; the host's eight-level
  nesting cap still applies to other orchestrators.
- `arguments` is the tool's argument object, or a JSON object string; it
  defaults to `{}` and is normalized to compact JSON object text.
- `lines_containing` keeps only lines containing that literal substring and
  reports `omitted N of M lines` (lines are split on `\n`). The filter runs
  first.
- `max_chars` then keeps at most that many characters of the filtered text
  (1 to 32000) and appends `[max_chars: truncated N chars]` naming how much was
  cut; the marker itself is additive and does not count against `max_chars`.
- `total_chars` caps the whole returned text (default 16000, hard cap 32000).
  When the rendered text would exceed it, the result keeps a prefix and appends
  `[batch budget: omitted N chars; K of M calls not fully shown]`; the returned
  text never exceeds the budget (a budget smaller than the marker returns the
  marker truncated to the budget).

The summary has one section per call, in input order, headed
`[1] read ok (call-1/1)` (or `error` with the nested error text). A failing
nested call does not abort the batch: its section reports the error and the
remaining calls still run; only invalid batch arguments make `batch` itself
fail. Invalid JSON, a missing or empty `calls`, more than 32 calls, unknown
fields, wrong field types, empty tool names, non-object arguments, and nested
`batch` are refused with a message starting `batch: ` that names the rule;
malformed arguments never panic.

## Run a JavaScript codemode script

The optional `js-host` extension registers the model-visible `codemode` tool: a
sandboxed QuickJS script (one fresh VM per call, 256 MiB heap). Its manifest
grants `[capabilities.tools]` for nested tool dispatch and `[capabilities.fs]`
(`workspace = "read"`, `private = "read-write"`) for the dynamic `.js`
extensions in the next section; `net`, `process`, `pty`, `credentials` and
`ui` are not granted. The always-granted `log`, `state`, `session-turns`,
`ui-dialogs` (host questions) and live `trust` imports are host-satisfied, and
the install consent names the grants and their reasons once:

```sh
lca ext install js-host
```

The model calls it with raw JavaScript source in `{ "code": "..." }`; the source
runs as the body of an `async` function, so top-level `await` and `return` work.
An optional first line `// @options: {"max_output_tokens": 2000,
"timeout_ms": 60000}` bounds the model output tokens (default 10,000) and the
wall deadline (default 300 s); options must be the first line and only those two
keys are accepted.

```js
const files = await tools.list({ path: "src" });
const read = await tools.read({ path: "src/lib.rs" });
text("files: " + files.split("\n").length);
return read.slice(0, 500);
```

- `await tools.<name>(args)` runs any callable tool through the real nested
  dispatch path: the callable gate, schema validation, hooks, permissions,
  approvals, redaction, `<parent>/<n>` call ids and the eight-level nesting cap
  all apply, and the parent keeps the bounded nested-call record. Calls are
  synchronous at the boundary, so `Promise.all`/`Promise.allSettled` preserve
  result order but do **not** run in parallel. A failed call rejects with the
  tool's error text. A tool with a declared output schema and a
  `structured_content` payload resolves to that parsed value; an image result
  resolves to an image block `{ type: "image", data, mimeType }` (an array for
  several); otherwise it resolves to text. Hidden, model-only, disabled,
  inactive-direct and recursive `codemode` calls are refused by name.
- `ALL_TOOLS` lists `{ name, description }` for the callable set (extension
  tools plus active built-ins). `searchTools(query, { limit?, namespace? })`
  returns ranked matches (default 8) and `describeTool(name)` returns
  `{ name, description, parameters, outputSchema?, namespace? }` (parsed JSON
  Schema objects) or `undefined`.
- `text(value)` adds a text item; `console.log/info/warn/error/debug(...)` adds
  lines to `<console_output>`; `image(dataUrlOrBlock)` accepts a base64 data
  URL, `{ image_url }`, or `{ type: "image", data, mimeType }` for PNG, JPEG,
  GIF or WebP bytes and puts each image in the tool result's `images`;
  `exit()` ends the script successfully; a top-level `return` adds the value as
  text (objects as JSON). Result framing is `Script completed`/`Script failed`,
  wall time, numbered text items, `<console_output>`, a bounded
  `<nested_calls>` summary and `Script error:` on failure.
- `store(key, value)` / `load(key)` keep small JSON values across calls in the
  extension's own `state` bag, keyed by the active session id. One value may
  hold at most 256 KiB of JSON and all values together at most 1 MiB; over-quota
  writes name the key and are refused. Writes commit only when the script
  succeeds, so a failed or interrupted script leaves the prior values untouched;
  `store(key, undefined)` deletes on success.
- Limits: at most 64 nested calls per script (the 65th is refused by name);
  16 Mi characters / 100,000 output items; model-facing text is truncated
  head-and-tail to `max_output_tokens * 4` characters with a marker (no temp
  spill); source is capped at 256 KiB. A runaway loop is interrupted inside the
  VM (1,000-poll CPU budget or `timeout_ms`) with a structured timed-out error
  result, never a guest trap that disables the extension.

### Dynamic `.js` extensions (ADR-0060 P3)

The same `js-host` install also loads single-file JavaScript extensions from
two places:

- **Project** scripts: `<cwd>/.lca/extensions/js-host/*.js`. They load **only
  while the folder is trusted** - checked live on every load and `/reload`, so
  an untrusted project's files are never opened, `/trust` loads them without a
  restart, and revoking trust unloads their tools/hooks/commands.
- **Global** scripts: `~/.lca/private/js-host/*.js` (the extension's own
  `private` scope). These are user-owned and load regardless of folder trust.

`/reload` re-reads the files; there is no hot watcher. Each file is one module
with a default factory and no module loader - `import` and `require` are refused
by name, and there are no Node or npm APIs. The timeout budget is per script and
per hook handler: a looping factory or hook disables only that one script with
one notice naming it, the other scripts and handlers still run, and an
interrupted `pre-tool-use` hook blocks the call rather than approving it:

```js
export default function (lca) {
  lca.registerTool({
    name: "greet",
    description: "Greet someone",
    parameters: { type: "object", properties: { who: { type: "string" } } },
    async execute(toolCallId, params, signal, onUpdate, ctx) {
      return "hello " + (params.who || "world");
    },
  });

  lca.registerCommand("hello", {
    description: "say hello",
    handler(args, ctx) { return "hello " + (args || "world"); },
  });

  lca.on("pre-tool-use", async (event, ctx) => {
    if (event.toolName === "shell" && event.input.command.includes("rm -rf")) {
      return { block: true, reason: "not from a JS extension" };
    }
  });
}
```

- **Tools** are namespaced as `js.<file>.<name>` (the file name without `.js`)
  and callable through the real tool pipeline (declaration, callable gate,
  permissions, hooks). They cannot shadow a built-in or another extension;
  invalid names and duplicate registrations/scripts are refused and reported by
  name. `parameters` is JSON Schema (object or JSON text); `execute` returns a
  string, or a pi-style `{ content: [...] }`. The handler error becomes a tool
  error result, never a guest trap.
- **Hooks** use the frozen hook points (`pre-tool-use`, `post-tool-use`,
  `pre-turn`, `post-turn-end`, `attention-required`, `session-close`, with
  pi-style aliases `tool_call`, `tool_result`, `turn_start`, `turn_end`,
  `session_shutdown`). Only `pre-tool-use` has a verdict: return
  `{ block: true, reason }` to deny, or `{ replace: { name, arguments } }` to
  replace the tool and argument string; the replacement still passes through the
  permission layer and is not re-hooked.
- **Commands** are one `/js` leaf: `/js` or `/js list` lists the registered
  `<file>.<command>` entries and `/js <file>.<command> [args]` invokes one
  through the command world (the handler's returned string is shown as a
  widget). The command declares the `dialogs` extra so it runs off the loop
  thread and may ask host dialogs. First-class `/name` commands are not in this
  phase.
- **`ctx.ui`** maps only to the host's `ui-dialogs` (`confirm`, `select`,
  `input`, `editor`, `notify`; `await`-compatible, headless answers the denied
  values). There is no custom modal surface. Tools and hooks are off-loop;
  command handlers work because `/js` declares the dialogs extra. `lca.fs`
  (`read`/`write`/`delete`/`list`/`stat`) and `lca.net.get(url, headers?)`
  inherit `js-host`'s manifest grants: workspace read and private read-write
  work; an ungranted scope or `net` is refused by name.
- **Containment and limits**: at most 64 script files; each source is capped at
  256 KiB; each script's factory and handlers run in the same 256 MiB QuickJS
  heap, 1,000-poll CPU budget/timeout, and output limits as `codemode`. A
  syntax/runtime error in a factory disables only that script for the session
  with one notice and a log line; a handler error returns a tool error and
  disables only its script; other scripts and the session continue. `/reload`
  re-reads the files.

Not in this phase (ADR-0060 P4 owner decisions): first-class `/name` commands
(`command-catalog`), runtime `registerTool` after load (`specs_version`
re-plan), branch-scoped `store`, true parallel nested calls, model/classifier/
image-model access, and snapshots.

## Delegate a task to a worker

`delegate` is an opt-in built-in: it is not declared to the model until you
name it in the run's tool selection. Enable it for a run with
`--tools delegate` (or include it in a list such as `--tools read,delegate`);
`--exclude-tools delegate` and `--no-builtin-tools` switch it off through the
same selection rules as every other built-in.

When the model calls it, LCA starts child `lca --mode json` processes in the
workspace, each with a fresh session id. Every child gets its own isolated
context: its task text is its only prompt, nothing of your current transcript
is forwarded, and it uses the same configuration, credentials, and saved trust
decisions as the parent. The parent receives a compact, bounded summary per
worker (with turns/tokens/cost and its session id), so the workers' bulk stays
out of the main context window.

A worker also inherits the parent's effective **run-scoped policy** as explicit
child flags: `--yolo`, `-a`/`--approve` or `--no-approve`, `--offline`,
`--no-mcp`, `--no-extensions`, repeated `-e`/`--extension`, repeated `--skill`,
`--no-skills`, repeated `--theme`, `--no-themes`, `-n`/`--no-context-files`,
repeated `--allow-host`, `--system-prompt`/`--append-system-prompt`, `--models`,
and the config's effective `permissions.mode`. Only identifiers and paths cross;
no secrets go into argv. Role presets still win: a `scout`/`planner` worker
cannot write under a `--yolo` parent, and a `reviewer`'s shell still refuses
non-read-only commands. Under `--no-session`, `delegate` refuses by name and
says to run without `--no-session`: a worker's resumable session cannot survive
a volatile parent, so no worker is spawned and nothing is persisted.

The tool accepts exactly one of three modes:

- **Single** — `task` (plus optional `name` and `role`): one worker, the
  original shape.
- **Parallel** — `tasks: [{ task, name?, role? }, ...]` (or task strings): up to
  **4** workers start at once, each with its own row and session id. The cap is
  checked before anything starts; each worker is a full child `lca` process
  with its own runtimes, so four keeps an 8 GB box responsive with the parent
  and editor alongside it. Split larger batches into multiple calls.
- **Chain** — `chain: [{ task, name?, role? }, ...]`: up to **8** steps run in
  order. Each step after the first receives the previous worker's bounded
  summary as input — put `{previous}` where it should be inserted, or it is
  appended under `Previous step summary:`. A failed (or aborted) step stops the
  chain and the parent result names the failed step and the steps that did not
  start; there is no automatic retry, and the failed worker's session id is in
  the result for `lca --resume`. The parent sees each started step's compact
  summary plus the rollup.

**Roles — a named contract.** `role` (top-level, or per task/step to mix roles
in one fleet) picks one of four built-in presets; absent means `worker`, so
existing calls are unchanged. The prompt and tool scope live together in
`crates/lca-tools/src/delegate/roles.rs`; a caller cannot replace the role's
instructions per call:

| role | scope | tools | enforced how |
|---|---|---|---|
| `scout` | read-only exploration: inspect the workspace and return facts with file/line evidence | `read`, `list`, `glob`, `grep`, `skill` | child `--tools` allowlist (gh #622 predicate), no `shell` |
| `planner` | read-only exploration plus the plan surface: answers with a `Plan:` line and numbered steps | `read`, `list`, `glob`, `grep`, `skill` | child `--tools` allowlist, no `shell` |
| `reviewer` | read-only code review plus read-only git inspection (`git diff`, `git log`, `git show`, `git status`, `git rev-parse`, `git blame`, `git ls-files`, `git describe`, `git diff-tree`) | `read`, `list`, `glob`, `grep`, `skill`, `shell` (git inspection only) | child `--tools` allowlist plus the child-side read-only shell guard (`LCA_READ_ONLY_SHELL=1`); a non-git or redirecting shell command is refused |
| `worker` | full default tool set, complete the task autonomously | the child's default built-ins (`read`, `write`, `edit`, `list`, `glob`, `grep`, `shell`, `skill`) | no role args (the default) |

The role instruction is prepended to the child's task (`Role` contract first,
then `Task:`), and the fleet row and the `Ctrl+O` report name the role
(`scout [scout]`, `- role: reviewer`). `delegate` stays opt-in and is not
inherited by a worker child. Not included in this slice: a per-role `model`
override (pi's agent frontmatter has one) — model ids are provider-profile
specific in LCA, so a child keeps the parent session's model.

While workers run, their rows are live in the footer above the editor:

```
fleet 2 workers · 3 turns · ↑320 ↓80 · $0.03
⏳ scout [scout] · 1 turn · ↑120 ↓30 · $0.01 · inspect the project ▸ shell sleep 2
✓ reviewer [worker] · 2 turns · ↑200 ↓50 · $0.02 · check the tests
```

The row shows the status icon (`⏳` running, `✓` done, `✗` failed, `⏹` aborted),
the name you gave the task, the role preset in brackets (`[scout]`), the
child's own turns, `↑` input / `↓` output tokens and cost (from its JSONL
`usage` events, not an estimate), the task, a recent-tools ring, and
`▸ <current tool>` while a call is in flight. The ring
shows the last three tools the worker called (`✓`/`✗`/`…`, coloured by the
transcript's ok/error/running roles), drops older ones first when the row is
narrow and counts them in `+N more`; the live `▸` line names the running ring
entry. The `fleet` line is the rollup of every worker in the current turn (the
footer keeps the rollup and the first two worker rows under its three-row cap;
every worker is in the reports). While a delegate fleet runs, the separator row
shows its own caption (`delegating: <task>` or `delegating N workers`, with the
interrupt key) and restores `Working` when the delegate call ends.

Press `Ctrl+O` to expand the fleet into a Markdown report per worker — task,
status, usage/cost, final summary, and the worker's own top-level tool history
(name + one-line args + status, from the same JSONL records) — and `Ctrl+O`
again to collapse them. The chord is additive: it still toggles the transcript
tool cards and startup details as before.

Press `Esc` while workers run to abort the whole fleet: every child process
group is killed and reaped (no zombies), every row flips to `⏹`, and the parent
gets one `aborted by the user` result naming which workers are resumable. Each
child's session id is recorded in the result and the row, so abandoned work is
never lost — resume it with `lca --resume <child-session-id>`. Each child's
usage is its own (`↑`/`↓` and cost on its row and summary); the parent
session's own counters stay the parent's.

## Plan with the model

`/plan` (or `Ctrl+Alt+P`) enters plan mode: the model is told to explore and
read only, mutating tools are withheld, and a stale write is refused with the
reminder that `/plan` leaves the mode. This is for the *planning* half of a
task; execution is a normal turn after you leave.

While the mode is on, the model's `Plan:` block paints as a HUD above the
editor: `✓` done, `•` the current step, `○` waiting (up to three rows, with the
window following the current step on a longer plan). The badge in the status
row counts the same steps as `[plan: n/m]`; before a plan it reads `⏸ plan`.
`[DONE:n]` is the marker the model emits to flip step `n` (1-based), and it is
stripped from the transcript you read — the HUD and badge are what you see
instead. An out-of-range marker is said out loud, not ignored, and the plan is
part of the session log, so resuming the session brings the HUD back where it
was. The same restore follows a tab switch or a close-tab landing on a compacted
session: the badge, HUD rows, phase and execute-choice are re-read from the
session's audit view, with no new record written.

When a planning turn ends with a plan on screen, LCA asks what next. The four
answers do different things:

| answer | what happens |
|---|---|
| **Track progress as it executes** | leaves plan mode, keeps the plan and the HUD, and starts the execution turn. The badge keeps counting `[plan: n/m]` and `[DONE:n]` keeps flipping rows. |
| **Clear context first, then execute** | the same, but the conversation is compacted first (`/compact`'s own path). The plan is not part of what the summary replaces: the HUD, the badge and the remaining steps are still there, and the execution turn starts when the compaction finishes. If the compaction is vetoed or fails, nothing is compacted, the plan stays in planning mode, and the reason is shown. |
| **Stay in plan mode** | nothing runs. The next turn is still read-only, and the question is asked again when that turn ends with a plan. |
| **Refine the plan** | nothing runs, and the editor is yours again with the plan above it — LCA never submits a refinement for you. |

Closing the dialog with `Esc` is **Stay**: the safe answer is the one that does
nothing. Whatever you choose is written to the session log, so a resumed
session knows the plan was being executed (or still planned) and which answer
you gave. `/plan` while a plan is executing stops the tracking and clears the
plan.

## Answer a model's question

An extension can ask you something mid-turn (the bundled `question` tool is the one
that does), and the model then continues with your answer. One question is a single
picker. **Several questions open one modal with a tab per question and one submit**,
so three clarifications cost one visit rather than three:

    ←  ■ Scope   □ Priority   □ Retries   ✓ Submit  →

`Tab`/`Shift+Tab` and `←`/`→` move between tabs and `↑`/`↓` pick inside one; the
`■`/`□` marks show which are answered. The last row of every list is
`Type your own answer...`, which opens a one-line field (`Enter` submits it, `Esc`
goes back to the list without closing anything). `Enter` on the `✓ Submit` tab shows
a review of every answer, marks the ones you typed `(wrote)`, and lists what is still
missing — pressing `Enter` there goes to the first unanswered question instead of
submitting, so the refusal is somewhere to go. A second `Esc` (from the list) or
`Esc` on the review abandons the whole ask, and the model is told you declined.
A question with several choices takes `Space` to tick a row and `Enter` to finish.

## Steer a running turn

You can type while the model works. `Enter` steers the current task
once the turn's tool calls finish; `Alt+Enter` queues a follow-up
that runs after the task. `Esc` stops the turn. `Esc Esc` with an
empty editor opens the branch tree (or fork picker, or nothing —

**A click while a question is open belongs to the question.** A modal - a permission
prompt, a masked secret field, a confirm - swallows the pointer: a right click never
pastes into the field behind it, and a click never toggles a card or moves the caret
underneath. Its own buttons still answer. A picker is hit-tested instead, so a click on
a row chooses it and a click outside closes the picker deliberately; the five
panel-shaped ones (`/mcp` sign-in, the extension hub and manager, the `/config`
resource manager, the install-consent step, a settings wizard) take the click
rather than treating it as a cancel.
`/settings` decides under `ui.double_escape_action`).

Queued messages sit above the editor as `Steering:` and `Follow-up:`
lines. One turn runs at a time. When it ends, its own tab's queue goes
first, then the oldest message that waits in any tab. Stopping the turn
with `Esc` puts the whole queue back in the editor, ahead of anything
you typed meanwhile, so nothing is lost and nothing is sent without you.
`Alt+Up` does the same on demand while the turn keeps running. Typing
during `/compact` queues the message in that tab for the moment
compaction finishes instead of being refused; other tabs go on as usual.

## Stream guards (TTSR)

The optional `stream-guard` extension watches text as the model streams it.
Rules live in `rules.toml`: project rules at
`.lca/extensions/stream-guard/rules.toml` (active only after you trust the
folder) and your global rules under the extension's private data directory.
Each `[[rule]]` names an `id`, a regex `pattern`, and the `reminder` to inject.

When a rule matches the accumulated tail of the stream (including a pattern
split across deltas), LCA stops the provider stream before the rest of the
answer arrives, keeps the partial text already on screen, and shows a notice
naming the rule id and its reminder — never the matched text. The reminder is
queued as a follow-up, so the next turn asks the model with the correction in
context; the status line carries the last rule id until the next turn. A clean
stream changes nothing. A guard that fails, traps or is slow is skipped for the
rest of that stream and the answer continues normally; an extension cannot
do any of this without the `stream-guard` capability granted at install.

## Cross-session query (experimental)

The optional `session-query` extension lets the model consult earlier session
logs without dumping raw `log.jsonl` files into its context. It holds **no
fixed filesystem scope**: you attach one exact directory to it under the scope
name `sessions`:

```sh
lca ext install session-query
lca ext grant-path session-query sessions ~/.lca/sessions   # read-only
```

Until that grant exists the tool refuses with the attach instruction and reads
nothing. Attach a single project directory (`~/.lca/sessions/<project-key>`)
instead if you want the tool limited to that project. The extension calls only
`list-entries`, `stat` and `read` on the attached root; a read grant refuses
writes/deletes and the host confines every path to the attached root. Revoke
with `lca ext revoke-path session-query sessions` (or in `/grants`).

The tool is `session_query`, with three actions:

- `list` - sessions found under the attached directory, newest first, as
  compact one-line rows (`id | updated time | message count | title`), up to
  50 rows with an 80-character single-line preview. Empty sessions are hidden.
- `read` - one session's stripped dialogue by `session_id`: `[user] ...` and
  `[assistant] ...` text blocks in log order, the most recent turns kept (up to
  200), with the same 4 KiB per-message and 256 KiB per-answer ceilings as the
  turn feed. Reasoning, tool calls, tool results, usage and record metadata are
  never included.
- `search` - a case-insensitive substring search across prior sessions'
  user/assistant text, returning up to 20 hits as `id turn N [role]: snippet`.
  It scans at most 32 sessions and examines at most 128 KiB of message text per
  session from the newest turn backwards, and caps snippets at 160 characters.

The guest parses the session JSONL itself, so the projection is deliberately
simple and honest about its limits: it does not follow fork ancestry (a fork's
inherited history lives in the parent log), does not apply compaction summaries,
context edits, or `/tree` branch navigation, and cannot identify the current
session - if the attached directory holds it, it appears as just another
session. Session ids are validated and matched against discovered directory
names, never used as paths; an unknown or malformed id is refused by name, and
over-cap requests are refused naming the cap. A log over 8 MiB is skipped by
list/search and refused by read.

## Time-aware (experimental)

The optional `time-aware` extension injects wall-clock awareness into the
model's context by appending notices at the **end** of content, so the text
before them stays an unchanged prefix for prompt caching:

- user inputs and assistant replies end with
  `Time is 2026-12-20 16:40:00 UTC (2m 5s since session started, 45s since previous message)`;
- tool results end with
  `Tool took 5s to run, finished at 2026-12-20 16:40:00 UTC`, or
  `Tool duration was not measured, finished at ...` when the pre-tool start was
  not recorded (for example after a state write failed). A tool result never
  carries the standard time notice as well.

Timestamps are UTC only and elapsed durations are humanized (`45s`, `2m 5s`,
`1h 3m`, `2d 4h`). The session-start and previous-message timestamps and the
in-flight tool starts live in the extension's own state bag, keyed per session
(a host with no session uses one fallback key), so resuming a session keeps its
elapsed clock. The extension needs no capabilities at all - the host clock,
state bag and session id are always granted - and is experimental: these are
notices in the conversation the model reads, not a clock in the interface.

## Run a shell command with `!`

`!<command>` runs it and streams the output into a card in the transcript; `!!`
does the same but keeps the command and its output out of the model's context.
Both are cancellable with `Esc` while they run.

Some commands need a real terminal rather than a pipe: an editor, a pager, an
interactive `git` subcommand, a REPL, anything fullscreen. Those would either
refuse (`vim: output is not to a terminal`) or stop and wait for keys that never
arrive - a hang that looks like the agent is still working. `!` recognises them
and **hands the terminal over**: the interface steps aside, the command runs with
its own stdio (stdin, stdout and stderr all the real terminal, which is what a
fullscreen program checks before it will draw), and the interface comes back with
a card. That card holds the command, its status, and **how long it held the
terminal** - and no output rows, because the output went to the screen you were
watching; a second copy would be a transcript of something you already read.

```
!vim notes.txt        # the editor opens; :q returns you here
!git add -p           # hunk-by-hunk, as in a shell
!lazygit              # fullscreen
!git log | less       # a pager tail counts, so this opens `less`
```

**Detection is a short, explicit list, and it errs towards staying piped.** A
false positive - running `git log` fullscreen when you wanted its output in the
transcript - breaks the feature, so only programs whose *primary* mode is the
terminal are matched, and only as the program word: `grep vim notes.md` is a
search and stays piped.

When the list does not know your program, or a wrapper hides it, `!i` forces the
handoff:

```
!i ./my-curses-tool    # runs with the terminal handed over
```

**When the list gets it wrong, the card says what the evidence showed.** A
program it does not know can still want a terminal, and then it either refuses the
pipe (`my-repl: not a terminal`) or sits waiting for keys until you cancel it. Both
leave the same shape - a run that wrote **nothing** and did not exit zero - so after
one of those the card adds a line naming both ways forward:

```
`my-repl --serve` wrote nothing and did not succeed; if it needed the terminal,
rerun it as `!i my-repl --serve` - plain `!` streams the output into the card
```

That is a hint after the fact, never a guess before it: a warning on every unlisted
command would fire on `!ls`, and running unlisted commands fullscreen would break
the streaming `!` exists for. Nothing is said when the command printed something -
including an error - because then you already have the message in front of you.

**A shell running a command is not a prompt.** `bash`/`sh`/`zsh` are on the list
because a bare one is an interactive shell; `!sh -c 'ls'` runs and exits, so it
streams like any other command. `bash -ic '…'` keeps the terminal: an interactive
shell with a command still owns the keyboard.

Inside a handed-over command `Ctrl+C` reaches the command, not the agent - it
owns the terminal while it runs. If it ignores signals, kill it from another
shell (`kill -9 -<pgid>` for a whole process group); the agent cannot offer a key
of its own while the child holds the terminal.

**A `!` line needs the interface.** It is the composer's syntax, so there is
nothing for it to do in `-p`/`--mode json`/RPC runs: `lca -p "!vim notes.md"` sends
that text to the **model** as a prompt, and no shell is started and no terminal is
handed over, because there is no interface holding one.

## Work in more than one tab

`Ctrl+T` opens another conversation in the same folder, and each tab
keeps its own session, its own draft, and its own place in the scroll.
`Alt+1`..`Alt+9` jump straight to a tab, `Ctrl+Tab`/`Shift+Ctrl+Tab`
cycle, and `Ctrl+W` closes one (the session stays on disk; only the
unsent draft goes). You return to the tab you looked at before. A tab whose turn, compaction, branch summary or `!`
command is running does not close.

**An open panel or dialog belongs to the tab you opened it in.** Switching
away closes it — `/extensions`, the install prompt, `/mcp`, `/settings`, `/model`,
a permission question — so the tab you arrive at shows its own transcript
rather than the previous tab's dialog floating over it. Your draft and your
scroll position come back when you return; the dialog does not, because it was
answered by leaving. `/reload` is not a switch and closes nothing.

Renaming the active session with `/rename` or `/name` refreshes that tab's
title on the next frame (the other tabs keep their own titles), the same source
`/resume`'s inline `Ctrl+R` rename uses.

**A tab switch does not stop a running turn.** Start a long
`cargo test`, switch to another tab, and keep working: the first tab
keeps streaming, its item in the tab bar pulses `◌`, and when it
settles it shows an unread `•` until you look at it again. Switching
back finds the turn exactly where it was.

**Turn-owned state follows the turn's tab, not the visible tab.** A
background turn's extension hooks, revert checkpoints, `ui-state`
writes and `session-control.get-session-info` stay pinned to the
session that started the turn. Slash commands, `!` shell runs, the
model cycle (`Ctrl+P`/`Ctrl+Shift+P`), picker commits, login switches
and confirms act on the visible tab's session and then restore the
background turn's binding. Each tab also owns its delegate fleet, so a
`delegate` fleet keeps its live rows, child events and completed
result while you look at another tab; returning shows that tab's rows
and `Ctrl+O` report again. `/resume` or a `/tree` branch clears only
the visible idle tab's fleet.

Three things follow from that, and they are deliberate:

- `Ctrl+C` cancels the turn of the tab you are **looking at**. A turn
  running in a background tab is not cancelled by a keystroke you
  cannot see the effect of — switch to that tab first, then `Ctrl+C`.
- An **idle** visible tab stays operable while another tab's turn
  runs: `/fork`, `/clone`, `/jump` and `/resume` create and switch only
  that tab (created artifacts are always announced with their title/id
  and how to reach them), `/tree` branches in place, and `Ctrl+W`
  closes the idle tab. Closing a tab whose **own** turn is running
  still refuses and says so: its stream is landing in the row about to
  disappear. Cancel it with `Ctrl+C` or switch away first.
- Opening a new tab (`Ctrl+T`) also waits for the turn to finish.
  Creating a session makes it the host's current one, and there is no
  existing session id to defer that binding to. Switch tabs to work
  elsewhere in the meantime.

## Change the model or settings

Type `/` to search every command; `/help` lists them, one line each. The
everyday set:

- `/model`, `/thinking` — model and reasoning level.
- `/login`, `/logout`, `/usage` — provider access and spend.
- `/compact [what to keep]` — shrink the history the model sees; the optional text (e.g. `/compact focus on the API design`) is passed to the summarizer as what to keep in particular.
- `/tree`, `/fork`, `/clone` — explore without losing the thread.
- `/resume`, `/name`, `/session` — find and title sessions.
- `/trust`, `/grants`, `/permissions` — what the project may do (see
  [below](#permission-rules) for how a rule is written and what it matches).
- `/reload` — re-read settings, extensions, prompts, themes, keys, and the
  run's tool selection, and rebuild the provider/model wiring, commands and
  skill loadout from the fresh registry/config without restarting (a shell
  backend or markdown-transformer change still needs a restart; see
  [Configuration](configuration.md#key-bindings)). MCP servers are stopped and
  started again; a tool call that is running on one ends.
- `/settings`, `/config`, `/theme`, `/fullscreen` — the interface itself.
- `/attach`, `/paste` — stage an image for the next message. `/paste` follows pi's
  ladder: a clipboard holding **copied files** pastes their paths (one per line,
  shell-quoted in `!` mode), then an image is staged, then plain text is inserted.
- `/copy [N]` — copy the last assistant turn, or the last N turns, through both
  the native clipboard and `OSC 52` (so SSH/tmux sessions fill the local clipboard
  through the tunnel). The flash is `Copied!` only when the native write verified;
  an OSC-52-only result states that the terminal may have ignored it.
- `/mcp`, `/ext`, `/skill` — servers, extensions, and skills.

`/reload` composes the same run wiring startup does: it reads `grants.json` again first, so an extension that `lca ext disable` switched off in another terminal goes off here too. It re-applies
`--tools`/`--exclude-tools`/`--no-builtin-tools`/`--no-tools`, keeps the
provider and model of the session unless you changed them in the
configuration since it last read them, or the provider is gone (reporting
the zero-model state with recovery hints if the provider is missing or no
longer offers the current model), and refreshes `/help`, `/` completion,
dialog-capable dispatch, and the next turn's skill loadout. An install from
`/extensions` keeps them too. MCP servers are stopped and started again; a tool
call that is running on one ends, and the old process has exited before the new
one starts. `/config` toggling a packaged skill changes the next turn
immediately; no manual reload is needed.

**`/ext` toggles the project setting, and `s` cycles a session override** (gh #3).
Enter or Space switches an extension on or off for the project, writing
`grants.json` as before. `s` cycles just this session: on, off, then back to the
project setting; an off row reads `off (this session)`. The override lives in
the session's `meta.json`, leaves the grant store untouched, takes effect live
through the same registry-change path as a project toggle, and follows the
session through `/resume`, `--continue` and forks; `/new` starts without one.
`--no-extensions` still wins over both.

**`/extensions` offers only what the running version can install** (gh #745).
A release reads its catalog at its own tag and hides rows whose `min_host` is
newer, so a later commit cannot change what a released version shows; the
unstable channel reads `main` and publishes every row of its list. The hub
refuses an image whose manifest reaches past the capabilities its row names,
and accepts an image newer than its row when no capability widens.

**An untrusted project's `.lca` readers stay unread** (gh #677). `/config`'s
Project scope shows the untrusted banner, ignores `.lca/extensions.toml`
overrides (the global `~/.lca/extensions.toml` rules still apply), and refuses
Project-scope toggles with a `/trust` hint; Global-scope toggles keep working.
`.lca/prompts` templates are not read either, so `/` completion and `/help`
show only `~/.lca/prompts` until the folder is trusted. A `/trust` answer
(remembered or session) takes effect on the next turn, and revoking it reverts
to the global selection and user templates. `lca ext config <name>` still
edits the project file explicitly, and that file applies only while the project
is trusted.

Skills and extensions add their own `/`-commands to the same menu. A skill is a
`SKILL.md` directory with an optional four-field header and its instructions below
it; [Skills](skills.md) describes both ways to write the header.

**In any of these lists, the keyboard picks and the pointer clicks** (gh #386 gap
2). Moving the mouse over a row does nothing - it does not move the highlight - so
a list you are reading stays still under a resting pointer. Pressing a row previews
it, releasing on that same row confirms it, and releasing anywhere else puts the
selection back where you left it. Scrolling moves one row per notch, so a trackpad
flick does not run away with the list.

**In `/settings`, `Space` changes the highlighted setting** - the same thing `Enter`
does - as long as you have not started typing a search. Once the filter has text, a
space is part of your search and lands in it instead (gh #386 gap 3). A key that
works and is named nowhere is a key nobody presses, so the list's own hint says so.

The highlighted setting's description is shown **in full** below the list, wrapped
across as many lines as it needs - the row itself only has room for a column. It
follows the cursor. On a terminal too short for those extra rows the description goes
back to a single truncated line on the hint, so the list never loses a row to it.

### Bookmarks and book copies

- `/label [message-index] <name>` — bookmark a message; with no index,
  the latest one.
- `/labels` — list every bookmark, oldest name first.
- `/jump <name>` — branch at a bookmark and switch to the copy.

### Rotate the model quickly

- `/scoped-models` — choose which models `Ctrl+P` cycles through.
  In its checklist: `↑`/`↓` move, typing searches the ranked list, `Space`
  toggles the highlighted row, `Ctrl+A` toggles every matching row, `Alt+↑`/
  `Alt+↓` reorder the highlighted entry when the query is empty, `Enter` saves
  the rotation, and `Esc` discards. The title reads `scoped-models (unsaved)`
  until `Enter` saves, and a row whose model is in no offered list is struck
  through and marked `[unavailable]`.
- `/model` — in its picker: `↑`/`↓` move, typing filters by model identity,
  `Tab` switches between `scope: all` and `scope: chosen (n)`, `Enter` picks,
  `Ctrl+S` saves the highlighted model as the new-session default, and `Esc`
  cancels. The scope row sits under the search field and the last row names
  the highlighted model's provider, id, context size, and price; both always
  occupy their space. A stored list older than ten minutes opens at once and
  refreshes in the background (`refreshing…`, then `updated` or
  `could not refresh: <provider>`), keeping the highlighted model by id.
- `Shift+Tab` (`app.thinking.cycle`) steps through the thinking levels the
  current model supports, updating the footer and the editor border. It is
  unbound when another action claims `Shift+Tab`, and it does not cycle in
  plan mode.

### The full command surface

This table is every command the interface dispatches, and `/help` lists
the same set with the same one-line text — the two cannot drift apart
(gh #443 added the guard that proves it). Skills and extensions add
their own `/`-commands to the same menu.

| Command | What it does |
| --- | --- |
| `/attach <path>` | attach an image file to the next message |
| `/bug` | answer what happened/expected, then review a scrubbed bundle or write a summary instead |
| `/changelog` | show the latest released changes |
| `/claude-plugins` | ingest Claude Code plugins: add/list/install/remove (skills + MCP servers) |
| `/clone [name]` | duplicate this session at its tip and switch |
| `/compact [what to keep]` | summarize the session to free context, optionally focusing the summary on what to keep |
| `/config` | list resources by owner and scope; toggle packaged files with filters |
| `/copy [N]` | copy the last assistant turn, or the last N turns, to the clipboard (native + OSC 52) |
| `/exit` | leave the interface (`/quit` is the same) |
| `/export` | write the session out (add html for the transcript page) |
| `/diff` | show the unified diff of workspace changes since the session-start snapshot (revert extension) |
| `/ext` | manage extensions (enable/disable, compaction strategy) |
| `/extensions` | open the extension hub |
| `/fork [n]` | fork a branch at a message (picker, or the nth) |
| `/fullscreen` | toggle terminal scrollback and app-owned screen |
| `/grants` | review and remove this project's grants and rules |
| `/help` | list commands and keys |
| `/hotkeys` | list every key binding |
| `/import` | import JSONL lines as a new session |
| `/jump <name>` | branch at a bookmark and switch |
| `/label [n] <name>` | bookmark a message |
| `/labels` | list every bookmark |
| `/login` | sign in to a provider |
| `/logout` | clear the provider's stored key |
| `/marketplace` | the extension hub, pi's spelling (`/extensions` is the same) |
| `/mcp` | manage MCP servers (status, reconnect, enable, exposure, login) |
| `/model` | list or switch the session's model |
| `/name <name>` | rename this session (`/rename` is the same) |
| `/paste` | paste the clipboard to the prompt: copied files first, then an image, then text (gh #403) |
| `/quit` | leave the interface (`/exit` is the same) |
| `/permissions` | add, list and remove allow/deny rules (session, project, global) |
| `/persona` | apply a named bundle of model, thinking, tools, and instructions |
| `/plan` | toggle plan mode: read-only exploration, no write tools (`Ctrl+Alt+P`) |
| `/reload` | re-run discovery without restarting |
| `/rename <name>` | rename this session (`/name` is pi's spelling) |
| `/resume` | search and reopen a session |
| `/revert [latest [--force]\|start\|to-turn <N>\|to-turn-record <ID>\|undo [--force]]` | restore workspace changes from a snapshot; `latest` checks hand edits and `--force` skips the check; `undo` reverts the last restore; `to-turn N` restores the code state before branch-local turn N (and `to-turn-record <ID>` takes a session-log record id); no argument opens the selection modal (revert extension) |
| `/scoped-models` | choose the quick-cycle rotation (`Ctrl+P`) |
| `/session` | show this session's tokens, cache, and cost |
| `/settings` | show the merged configuration and where each value came from |
| `/skill [name]` | list or load a skill |
| `/stats` | show session statistics (a native extension fills this slot) |
| `/theme` | pick a theme with live preview; `m` switches a light/dark pair in place |
| `/thinking` | set the reasoning level |
| `/tree` | browse the session's entry tree and branch in place |
| `/trust` | trust the project folder |
| `/usage` | show the provider's usage, when it has one |

### A truncated answer

When the model hits its output-token limit mid-answer, the turn says so — a red line
naming what happened and what to do about it:

```
✗ the response was truncated at the model's output limit before it finished;
  raise `max_tokens` or run /compact to leave room for the rest
```

It appears **whatever else the turn produced**, including when the cut landed in the
middle of a tool call: that is the case where the previewed work may never have run.
A response cut mid-call does not run that call, is not recorded in the session, and is
not retried — a half-streamed argument string is not a value the model finished
writing. The status line reads `done: truncated`, and in headless mode the envelope's
`stop_reason` is `length` with exit code 0, because a partial answer is a partial
answer, not a failed run.

### Auto-format after a write

The bundled `formatter` extension runs your project's formatter over a file that
`write`, `edit` or `hash_edit` just changed: `rustfmt`, `gofmt`, `zig fmt`,
`ruff`/`black`, `biome`/`prettier`, picked by extension and by the config files
present. `/formatter off` stops it, `/formatter on` starts it again, and
`/formatter run <path>` formats one file on demand (a path under `target/`,
`.git/`, or `node_modules/` is refused with the reason, never rewritten).

**A formatter never fails a turn, and it never holds one.** If the binary is
missing, refuses, exits non-zero, or is turned off, the result the model sees is
exactly what the tool wrote — formatting is a side effect on the file, never a
rewrite of the answer. And the whole attempt has **one ten-second budget**: a
formatter that stops reading its input, or simply never exits, is killed and
reaped at ten seconds, the file is left as the tool wrote it, and the turn carries
on. Before this, a wedged formatter hung the turn for as long as it lived, because
the bounded part was the stderr read and the unbounded part was the wait after it.

The switch is one piece of state the whole extension shares: in the WASM build the
command world and the hook world are separate instances, so "is the formatter on"
lives in the extension's own state bag rather than in a variable one instance
holds and the other cannot see.

### Attach a path to an extension

For an extension that declares `[capabilities.fs]` with no fixed scopes (the
`session-query` extension is the first one), you grant it access by attaching
one exact file or directory under a scope name the extension documents:

```sh
lca ext grant-path session-query sessions ~/.lca/sessions      # read-only (default)
lca ext grant-path session-query out ./generated --read-write  # read and write
lca ext paths session-query                                    # list this project's path grants
lca ext revoke-path session-query sessions                     # remove it
```

The attach line names the exact path, scope and mode ("This lets session-query
read `/home/u/.lca/sessions` through fs scope `sessions`."). Grants are saved in
the same user grant store as the other ad hoc grants, **per project and per
extension** - repeat the attach in another project if you want it there too.
The four fixed scopes (`workspace`, `private`, `home-config`, `temp`) are
unchanged. An attached directory is the whole boundary: traversal and symlinks
out of it are refused, a read grant refuses writes/deletes, and an unattached
scope name is refused by name. Attaching `$HOME` or `/` is just a directory
attach. A path inside the agent's own state directory (such as
`~/.lca/sessions`) is reachable only when you attach that exact path. `/grants`
lists each attached path as a revocable "ad hoc fs path" entry; revoking takes
effect on the next call.

### Permission rules

`/permissions deny read muffin-recipe.txt` refuses any read of that file, and
`/permissions allow write out/*.txt` allows writes under `out/`. The shape is:

```text
/permissions                            list the rules
/permissions [session|project|global] allow|deny <rule>
/permissions [session|project|global] remove allow|deny <rule>
/permissions clear                      drop this session's rules

lca permissions list                    list the rules for this folder
lca permissions remove [--scope project|global] allow|deny <rule>
```

The scope defaults to **project**; `global` is your default across every
project, `session` vanishes when the interface exits. A saved rule can be
removed in three ways: `/permissions ... remove`, Enter on its row in `/grants`,
or `lca permissions remove` (quote the rule for your shell so `*` is not
expanded; a name that matches nothing removes nothing and lists what exists).
The command line opens the store itself, so its change applies to the next
session; a running interface keeps its own copy until it saves something.

Network host prompts use the same answers: `o` allows once for this session,
`a` persists the host for this project, `t` trusts the folder and grants that
host for this session, the 30-second countdown approves that one request (for
the provider's endpoint, that one turn), and `d`/`Esc` refuses. Removing a host
in `/grants` makes the next request ask again (gh #717).

When the question is about an extension's request to a **public website**, two
more answers are offered: `p` allows all public sites in this project and `e`
allows all public sites everywhere. The transcript names the choice and says
to undo it in `/grants`, where it appears as a removable `public sites
[project]` or `[global]` row. Local names and addresses (`localhost`, `.local`,
private ranges) still ask, a deny rule still wins, a public name that resolves
locally is still refused, and the provider's endpoint and `/login` still ask as
before. The same choice is available as `/permissions [session|project|global]
allow public-sites` (with `remove allow public-sites`; `deny public-sites`
answers with the right form), `lca permissions list` / `remove [--scope
project|global] allow public-sites`, and `--allow-host public-sites` for one
run. A project's `.lca/config.toml` has no key for it (gh #777).

A rule is either **verb-qualified** — `read <path>`, `write <path>` or
`shell <glob>` — or a **bare glob**. The verb is the bound: `read` never approves
a write or a command, `write` never approves a read, and `shell` never approves a
file. An **allowance has to name one**: `/permissions allow git push*` is refused
with the three kinds named, because an allowance with no verb is a read at most
and would silently never match a command. A **refusal** may stay bare —
`/permissions deny git push*` still refuses every kind whose value matches, and
narrowing a refusal would be a security regression. See
[Security](../docs/security.md#a-rules-verb-bounds-its-action-kind-gh-630) for
why, and for what happens to a rule stored before the verbs existed. The
confirmation line always states the pattern that will actually be compared, plus
what you typed when the two differ:

```text
deny rule `*muffin-recipe.txt` for read actions (from `read muffin-recipe.txt`)
deny rule `git push*` for shell actions (from `shell git push*`)
```

A relative path compiles to a pattern that spans directories (`*` + the path you
gave), because actions carry absolute paths. That means a rule written as
`read muffin-recipe.txt` keeps working from a subdirectory and after the checkout
moves; it also means it matches that same path tail anywhere on disk, so prefer an
absolute path when you mean exactly one file. A bare glob is stored exactly as
typed, so `*muffin-recipe.txt` keeps its meaning if you already learned it.

What a path rule covers (gh #762):

| You write | It covers |
|---|---|
| `secrets.txt`, `out/*.txt` | that path in any folder |
| `secrets/` | everything in a folder of that name |
| `./*`, `./` | everything in this project |
| `../other/*` | that folder beside this project |
| `~/.ssh/*` | that folder in your home folder |
| `/etc/*`, `C:\work\*` | exactly there; links are followed first |

On Windows, `/` and `\` are the same and capitals do not count. On macOS, capitals do not count.

Two things are refused rather than stored, because a rule that cannot match
anything is worse than no rule — the whole reason this is documented:

- a word one keystroke from a verb (`raed secrets.txt` — did you mean `read`?),
  rather than silently becoming a bare glob that matches no read;
- a path of only wildcards (`read *`), which would be every file on the machine.

Deny beats allow at any scope, and a deny never prompts. This holds inside the project too, and for files that extension tools write.

**"Always" approves exactly the command or path you saw.** The text is stored literally and compared for equality, never as a glob: a `*` in an approved command is a `*`. A typed `/permissions allow shell <glob>` rule is still a pattern and matches commands as usual. `--yolo` answers prompts for this run only and saves nothing; each approval is recorded in the session log as `auto_once` with no pattern. Old approvals containing `*` stay, each limited to its exact text; `/grants` lists and removes them.

**In a trusted folder, the shell analyzer refuses what it does not understand.** It reads a command with the chosen shell's own rules, sees through known wrappers (`timeout`, `nice`, `ionice`, `stdbuf`, `busybox`, `!`, `time`), and approves only the listed variables, git subcommands and package runners. Glued paths, a bare name that links outside, `if`/`for` lines, `npx`/`pipx`/`watch`/`strace`, an unlisted variable or an unlisted git subcommand ask instead. See [Security](../docs/security.md#what-runs-without-a-question-in-a-trusted-folder-gh-756) for the full lists.

`/bug`, `/export`, and `/import` do the same work as their CLI
spellings (`lca bug`, `lca export`, `lca import`), so either surface
works. `/bug` is the interactive spelling — it asks what happened and what
you expected, offers the transcript or a summary instead, and shows the
inspection screen before writing; `lca bug` writes the same scrubbed transcript
bundle in one step for scripts, with no questions or review gate:

```
/bug                     # ask, review, then write a diagnostic bundle for this project
/export                  # write this session out (/export html for the page)
/import <file.jsonl>     # import JSONL lines as a new session
```

In a `--no-session` run, `/export` and `/export html` write `export.json` /
`export.html` into the current working directory instead of the volatile session
directory, and the notice names those durable paths; the files survive the run.
`lca session gc <id>` deletes unreferenced attachment files in that session's
fork tree: it lists the removed hashes on stdout and a `removed N file(s), N
bytes` summary on stderr. `--dry-run` prints the same list plus `would remove N
file(s), N bytes; nothing was deleted` on stderr and changes nothing. The sweep
refuses, deleting nothing, when a member's log is damaged, holds records from a
newer version, a fork's parent session is missing, or a session's `meta.json`
cannot be read; the error names the session and what to repair.
`/import` is refused there by name (a `--no-session` run keeps no session after
exit) and creates nothing — run without `--no-session` to import. Session copies
(`/fork`, `/clone`, `/jump`) still work on the volatile session, and their
notices say the new copy is run-only; `/bug` already writes to the project
directory. Persistent runs keep exporting beside the session log and importing
into the session store exactly as before.

`/persona <name>` applies a bundle defined under `[personas.<name>]` in your
config: a model, a reasoning level, a tool loadout, and optional instructions, in
one step. `/persona` with no argument lists them with what each carries. The whole
bundle is checked against the running session first — if any field does not fit
(the model is not offered, that model does not take that thinking level, a tool is
not registered) **nothing is applied**, because a half-applied persona is a persona
you are not in. See [Personas](configuration.md#personas) for the fields.

The persona's `tools` loadout is an exact allowlist through the same active-tool
gate `--tools` uses: built-ins are filtered individually (pi-name aliases such
as `ls`/`bash`/`find` resolve to their canonical names), an extension's tools are
filtered per tool without disabling the extension or its command/hook/provider
worlds, `[]` leaves **no** tool callable, and `/reload` keeps the loadout. The
next turn's system prompt is rebuilt from the same active set, so the declaration
and the prompt cannot drift; a refused persona leaves the previous active set
untouched.

`/bug`'s bundle contains the transcript — or, with `summarize instead`, a
model-generated summary in its place. It is written next to your project, not
uploaded, and sharing it is a deliberate act.

### After a crash: the suspect, and the build that tells you to stop

An abnormal exit leaves two files under `~/.lca`: `crash-<pid>-<time>.log`, the
human report (version, loaded extensions, suspects, location, message, frames) that
`lca doctor` counts and you paste into an issue, and `crashes.json`, the machine
record the **next launch** reads. The newest one is shown once, at the top of the
transcript head, so it cannot be missed and cannot be repeated:

```
lca crashed 1 minute ago (2026-12-10 00:18 UTC): index out of bounds
run /bug to report it
the crash names `hooks-example` - a suspect, not a verdict. To test it: lca ext disable hooks-example, then rerun
```

**Suspects are suspects, not verdicts.** A crash names an extension when its text
does one of two things: a backtrace frame is **rooted in a crate named after the
extension** (its name with `-` written `_`), or the location or message carries a
path under `~/.lca/extensions/<name>/`. Both say the extension was *on the stack* or
*in the text* — not that it raised the panic, since host code it called can be the
culprit — which is why the line says so and offers the one command that tests the
hypothesis instead of a claim. A host frame that merely shares a word with an
extension's name is **not** a match: `lca_tools::skills::collect` is not an
extension called `skills`, because the rule matches the crate root and not a
substring. The one command is `lca ext disable <name>`; `lca --no-extensions` skips
them all for a run.

**A notice about a build that is gone refuses the `/bug` invitation.** The record
keeps the crashing process's whole `--version` text, and the next launch compares it
with its own. If they differ — a new release, an unstable build's new commit, an ABI
line move, or a binary for another target — the old backtrace describes code that is
no longer running, so a bundle built from it would be evidence about the wrong code.
The notice says so and asks for a reproduction on this build before `/bug`:

```
lca exited abnormally 2 hours ago (2026-12-10 00:18 UTC): index out of bounds
the build has changed since that exit (0.7.0 then, 0.7.1 now), so the old backtrace describes code that is gone
reproduce it on this build, then run /bug: resume that session with: lca --resume 1796830839991-cd78415a
```

That comparison is **enough** in this architecture, and the reason is structural: a
sandboxed extension cannot appear in a host backtrace at all (a guest trap arrives as
an error, is classified, and disables the extension), so no extension update can
change the meaning of those frames — and the one native extension is linked into the
binary, which makes its change a version change too. Five records are kept, seven
days are enough to announce one, and the "resume that session" command comes from the
same formatter the exit hint uses, so it names a session that is still on disk or it
says nothing.

### What `/bug` asks, what it scrubs, and what it cannot

`/bug` asks two plain questions — **What happened?** and **What did you
expect?** — and puts the answers in `report.txt`'s header. It then offers two
ways to bundle the session:

- **Include the transcript** — a scrubbed copy of the session, staged in a
  private directory;
- **Summarize instead** — when the transcript is proprietary, one model call
  through the session's own completion backend writes a summary in its place.
  The transcript is sent to the active model provider for that call; only the
  generated summary enters the bundle. With no model configured or available
  the choice is refused by name with the remedy (`/login`, `/model`, or include
  the transcript instead) — it never silently sends the transcript.

The **inspection screen** shows the staged path, the destination zip, each
file's size, the session record count, and how many secret-shaped strings were
scrubbed. Nothing is written before the confirm: `[y]` (or Enter) writes the
zip, `[n]` or `Escape` discards it and removes the staged copy. **`Escape` at
any step** aborts the whole flow cleanly and leaves nothing on disk. Nothing is
ever uploaded.

A transcript bundle is `report.txt` + `session.jsonl` + `meta.json`, named
`lca-bug-<session-id>.zip`. A summary bundle replaces `session.jsonl` with
`summary.md`, is named `lca-bug-<session-id>-summary.zip`, and labels itself a
summary — **not a transcript** — in the report header, `meta.json`, and the
summary file; it contains no transcript record rows.

The scrub replaces **secret-shaped strings** in the staged copy: API keys
(`sk-…`, `sk-ant-…`), GitHub tokens (`ghp_…`, `github_pat_…`), Slack tokens
(`xox…`), AWS key ids (`AKIA…`), Google keys (`AIza…`), bearer tokens, JWTs,
OAuth `code=` / `access_token=` / `refresh_token=` / `id_token=` values, JSON
token fields, and any long opaque value that sits next to a word like
`api_key`, `secret`, `token`, `password`, `authorization`, or `x-api-key`.
Description answers and a model-generated summary are scrubbed by the same
pass. Each match becomes `<redacted>`; the surrounding sentence, the roles, the
timestamps and the tool names are untouched, so the bundle still debugs.

The inspection screen tells you **how many** and **of what kind** were scrubbed —
never the values, not even shortened. That is deliberate: you cannot judge whether
it caught the thing you are worried about if it stays quiet, and a summary that
repeated the secret would be a new leak.

Three honest limits:

- The **scrub is a pattern match, not a proof.** A secret with no recognisable
  shape and no label around it (a bare password inside a sentence) is out of
  reach.
- It **errs toward scrubbing.** A long opaque value beside `token` is replaced
  even if it was an innocent hash. A false redaction costs a maintainer one
  round-trip; a missed one leaks a credential.
- **`/bug` never rewrites your session log.** The bundle is a copy. New
  `tool-result` records are masked at write time (gh #159), while older logs and
  your own user/assistant text keep what they held — rotate anything sensitive
  echoed there.

## Inspect and revert workspace changes

Install the `revert` extension (`lca ext install revert`, or a project-local
`.lca/extensions/revert/`) and it snapshots the physical workspace at every turn
boundary, so it captures changes from built-in `edit`/`write`, `hash-edit`,
`patch`, and `shell` commands alike. The store lives in the extension's own
`~/.lca/private/revert` scope, never in `.git`: taking snapshots, reading
`/diff`, and running `/revert` never touch the developer's `.git/index`, `HEAD`
or refs.

- **Lifecycle.** One turn runs from the `pre-turn` hook to the
  `post-turn-end` hook: one prompt, with all its tool calls and all messages
  steered into it. A queued follow-up is a turn of its own; cancelled and
  failed turns count. The first pre-turn of a session records the session-start
  baseline. Every pre-turn records the pre-turn snapshot and stamps the turn's
  stable identity: the session-log record id of the turn's non-steer user
  record (`turn_record_id`, from the shared active-branch `session-turns`
  resolver) and its branch-local `turn` number; a legacy/no-source host keeps
  the old state-bag counter and `seq`/`turn` behavior. `post-turn-end` compares
  the physical tree and records a checkpoint **only when the tree changed**, so
  a turn that changed nothing records nothing. When no pre-turn snapshot exists
  (the workspace tracks more than 2,000 files, the scan failed, or the hook was
  skipped or interrupted), the turn is recorded as a **refused checkpoint**
  carrying the reason instead of reusing an earlier turn's snapshot; `/revert
  latest` then says there is no checkpoint for that turn and changes nothing
  (the user is told once per cause). Each checkpoint JSON carries
  `turn_record_id`, `turn` and, when refused, `refused` (a pre-existing
  checkpoint with none of them reads at `seq` order and remains valid). Each
  session's store is keyed by session id; the last 8 checkpoints (refused ones
  included) and the session-start baseline are kept, and unreferenced
  snapshots/blobs are pruned on every checkpoint, except the blobs the undo
  record names. Pruning writes one fixed-size `retention.json` counter
  (`pruned_count`) so retention has a bounded record of eviction without
  keeping old snapshots or bloating the store.
- **`/diff`.** Compare the current workspace against the **session-start**
  baseline: per-file `--- a/path` / `+++ b/path` headers, `@@` hunks with three
  lines of context, `+`/`-` lines, added and deleted files against `/dev/null`,
  unchanged files omitted. Binary files report `Binary files ... differ`.
  Output is cut honestly at a 128 KiB cap with a note saying how many changed
  files were not fully shown.
- **`/revert`.** With no argument it opens the host selection modal offering
  `Revert the latest turn` (the files that turn changed go back to their
  pre-turn bytes; files it added are removed), `Revert everything since the
  session start`, or `Select specific files…` (a multi-select questionnaire
  restoring the picked files to the session-start snapshot). Files the turn did
  not change are left alone. If you changed one of its files afterwards,
  `/revert latest` stops and lists it; `--force` goes ahead. Every restore can
  be undone once with `/revert undo`. `/revert latest [--force]`,
  `/revert start`, `/revert to-turn <N>`, `/revert to-turn-record <ID>`, and
  `/revert undo [--force]` (and the registered CLI verb
  `lca revert.revert ...`) run the same restores without a dialog. `to-turn N`
  resolves `N` through the **active-branch**
  turn resolver `/tree` uses (the N-th non-steer user record along the current
  branch, never an abandoned branch's count); `to-turn-record <ID>` names the
  selected row's record id directly (the same active-branch resolver maps an
  assistant/tool row to the turn containing it). The turn identity on the
  checkpoint (`turn_record_id`) is matched exactly; when the target turn
  recorded no checkpoint, the nearest earlier **same-branch** surviving
  checkpoint's end is used, and the session-start baseline is used only when
  the target is the branch's first turn or the store proves no changes
  occurred before it. Retention keeps the last **8** checkpoints: once a
  checkpoint has been pruned, a target with no exact/earlier surviving
  checkpoint refuses by name (`checkpoint for turn N is no longer retained
  (keeps the last 8 turns)`) and leaves the workspace untouched, rather than
  falling back to session start. A store with no baseline or checkpoint still
  refuses by name. The extensions' one `command`-world leaf is
  `revert.revert`; the interface offers `/diff` and `/revert` as aliases for
  it.
- **Conflicts and undo.** Before restoring, `/revert latest` compares the files
  as they are now with the state the turn's end snapshot recorded (whole-file
  SHA-256, never times or sizes). A conflict stops everything and lists the
  files with the command that skips the check:

  | At the end of the turn | Now | Result |
  |---|---|---|
  | file | same bytes | restored |
  | file, text or binary | other bytes | conflict: `edited` |
  | file | gone, also after a rename | conflict: `deleted or moved` |
  | deleted by the turn | a file is there again | conflict: `created again` |
  | anything | already as before the turn | left alone, no conflict |
  | any | over 1 MiB | conflict: `too large to compare` |
  | any | a folder | conflict: `is a folder now` |

  A file the turn created and you renamed has nothing at its old path, which
  is how it was before the turn: no conflict, and the renamed copy stays.
  `--force` replaces conflicting files too, but still refuses a folder or a
  file over 1 MiB at the path it would replace. Every restore writes
  `undo.json` (with the bytes it replaced stored as blobs) before touching the
  workspace, so `/revert undo` brings back the state before the last revert
  (and a second `/revert undo` does the revert again); it refuses with the
  same conflict list when you edited a file since the revert, unless
  `--force` is given. `/revert start`, `to-turn`, `to-turn-record` and the
  file picker promise the state of an earlier moment for everything, so they
  do not check for later edits and can still be undone.
- **Branching back in `/tree`.** Selecting an older row (anything older than
  the live leaf) opens a two-option choice before the branch happens:
  `Restore code to that turn's checkpoint` sends
  `revert.revert to-turn-record <selected-row-id>` through the normal command
  dispatch and announces the outcome, while `Keep the files as they are`
  leaves the workspace untouched and announces that choice. Before opening the
  dialog the interface asks the revert extension's read-only
  `checkpoint-status to-turn-record <id>` query (never reading its private
  store): when retention has evicted the target, the Restore row is marked
  **unavailable** with the retention reason (`keeps the last 8 turns`) and
  Keep files is the default highlight; choosing the unavailable Restore
  refuses by name without branching, and Escape cancels the whole branch-back
  with disk untouched. Browsing a row without the revert extension installed
  still offers Keep files; choosing Restore refuses by name (`no checkpoint
  extension installed — install revert to restore code`) and does not branch.
  Cancelling the choice cancels the whole branch-back.
- **Limits, stated honestly.** `.git/`, `target/` and `node_modules/` are
  skipped by the walk. A file over the 1 MiB per-file cap (or a tree over 2,000
  files / 16 MiB) is not snapshotted: `/diff` lists it as omitted with the size
  and reason, and a revert that would need it refuses naming the path (never
  truncates or guesses). Everything runs inside the sandboxed WASM component
  through its granted `workspace` and `private` fs scopes and the host's
  `ui-dialogs`; no `process` capability is declared, because the issue's shadow
  git design cannot be addressed from a guest (`process.spawn` carries no
  environment and a guest cannot learn the absolute path of its `private`
  scope), so the snapshot store and unified diff are implemented in the guest.

## Track work on a Kanban board

Install the `webkanban` extension (`lca ext install webkanban`, or a
project-local `.lca/extensions/webkanban/`) to give the model one compact
`kanban` tool and a browser board over the host's loopback gateway. The board
persists as human-readable JSON at `.lca/kanban/board.json` in the workspace,
so it is git-trackable and shared by every session in that folder.

- **The tool.** `kanban` takes one `action` per call: `create` (`title`, plus
  optional `column`, `priority`, `description`, `tags`; returns the generated
  `TASK-n` id), `update` (`item_id` plus the fields to change), `move`
  (`item_id`, `column`), `delete` (`item_id`), `list` (compact `id | title |
  column | priority` rows, without descriptions), and `search` (`query`
  matches ids, titles, descriptions, columns, priorities, and tags). Columns
  default to `todo`, `in_progress`, and `done`; naming a new column adds it.
  An unknown id or an empty title refuses by name. Missing board files start
  empty and are created on the first mutation; a corrupt or unreadable board
  is refused by name and never overwritten.
- **The web board.** When the extension is enabled in an interactive session
  (including installing it from `/extensions` or enabling it through `/ext`
  mid-session, with no restart or manual `/reload`), the session notice prints
  the gateway URL, for example
  `http://127.0.0.1:8080/<session-id>/webkanban/?token=…`. Open it in a browser
  on the same machine. The page renders the columns and cards, supports
  drag-and-drop between columns, and opens a card detail view with its
  Markdown description, tags, and priority; create, edit, move, and delete all
  POST to the same board file the tool uses. The host strips the
  `/<session-id>/webkanban` prefix before the extension sees the request, so
  the page uses relative paths and works under any mount. The namespace follows
  the session of an **open tab**: every open tab's session is mounted at once,
  so switching tabs keeps existing mirror URLs routable (their frame follows the
  visible screen), and closing a tab retires only its namespace (`404`); a
  `/resume` or in-place `/fork` replaces the tab's session and therefore its
  route. The host keeps one loopback listener per session: it starts when the
  first `serve-http` extension becomes active, keeps its port and token across
  later enable/disable/install changes, and stops when the session closes.
  Disabling every `serve-http` extension leaves the listener bound but inert
  (every route `404`) and re-enabling restores the routes without a new URL or
  token; a bind failure prints an unavailable notice and no stale URL.
- **Synchronisation is polling, not push.** The serve-http world answers one
  request with one response and refuses WebSocket upgrades (`501`), so the page
  polls `GET api/board` every 2 seconds (and immediately after its own writes).
  An agent mutation therefore appears on the next poll, and a browser mutation
  is visible to the next `kanban(action: "list")`. The page is embedded in the
  component with inline CSS and JavaScript and makes no external requests.
- **Local only, and the honest limits.** The host owns the single loopback
  listener and its token (see
  [capabilities](capabilities.md#serve-http)); the guest binds no socket and
  declares no `net` capability. The tool and HTTP worlds run as separate guest
  instances sharing the same file with no cross-instance lock, so two
  mutations that overlap exactly can leave one overwritten (last writer wins);
  normal use is sequential and the write is a single `fs.write` of the whole
  document. Multiple boards, streaming updates (SSE/WebSocket), and auth beyond
  the host gateway are not in this slice.

## Read a web page

Install the `webfetch` extension once:

```
lca ext install webfetch
```

Then ask: "Read https://docs.rs/tokio and tell me how to start a runtime." The model gets the page as Markdown, without scripts, menus and footers.

**LCA asks before it contacts a new site.** In a run without an interface, approve sites with `--allow-host`. In that question you can also allow all public sites. Public sites are always reached over HTTPS. A redirect to another site asks again.

**Limits.** It reads up to 1 MiB of a page and returns up to 50 KiB, and says so when something was cut. It returns text only, no images or PDFs. It does not run JavaScript, so a page that is built by scripts comes back almost empty. It has no cookies and no logins.

## Load web pages in an extension (`browse`)

An extension that declares the `browse` capability can open a web page you
approve and load the files that page needs from other public sites. The
install screen prints the author's reason and then says what it gives up: "It
opens web pages you approve. A page you approve can load files from any other
public website. HTTPS only, except on your own computer and network."

- **One question per page.** The first visit to a host asks with the same
  question and saved answers `webfetch` uses; `--allow-host HOST` and "allow
  all public sites" work there too. A host already approved in the project
  asks nothing. The page's files from other public hosts load over HTTPS
  without more questions; a redirect is a new request, and a page on a local
  host can reach the same host on any port and another name of this computer
  (`localhost`, `127.0.0.0/8`, `::1`).
- **The local network stays closed to public pages.** A public page's request
  to a local address is refused and recorded; a public name resolving to a
  local address is refused as rebinding, a `.local` or `localhost` name that
  resolves public is refused, and a deny rule for a host always wins.
- **Sealing.** A browser extension seals a visit after the page has loaded its
  own files and before it runs page script, so a script the page did not bring
  asks before contacting a new host.
- **Limits and control.** 32 requests run at once, 256 may be unfinished,
  128 MiB of finished bodies may wait untaken, and 64 visits may be open; a
  body is capped at 32 MiB (`max-body-bytes`) and a request timeout is 1 to
  60000 ms. `Esc` ends a `wait` with `cancelled`, closing a visit stops its
  requests, and a crash or disable stops them all. Headers cross byte-exact;
  redirects are not followed; content encoding is left as received.

The browser extension itself is a separate piece (#768/#772); this capability
is what it uses. The full rule table and import interface are in
[capabilities](capabilities.md#browse) and
[ADR-0062](adr/0062-browse-capability.md).

## Mirror the session in a browser

Install the `webcontrol` extension (`lca ext install webcontrol`, or a
project-local `.lca/extensions/webcontrol/`) to mirror the live session screen
in a browser tab and drive it through a Termux-style extra-keys bar. The
manifest declares `serve-http`, `command`, `screen` and `credentials` (its own
`webcontrol` namespace); no `fs`, `net`, `process` or `pty`. Non-secret settings
live in the extension's `state` bag under one `settings` JSON key; the
phone-side password is stored only as a salted SHA-256 record in its
credentials namespace.

- **Open the mounted URL.** When the extension is enabled in an interactive
  session - at launch, by `/ext` enable, or by installing it from the
  `/extensions` hub mid-session - the session notice prints the gateway URL,
  for example `http://127.0.0.1:8080/<session-id>/webcontrol/?token=…`. Open it
  in a browser on the same machine. The host owns the loopback listener, token
  and `lca_token` cookie (see [capabilities](capabilities.md#serve-http)); the
  extension binds no socket and never sees the host token. Installing or
  enabling it mid-session makes it live immediately: the listener binds on the
  first free port (or joins the running one without a second port/token), the
  URL notice prints once, and the `/extensions` hub row flips to installed. The
  namespace belongs to the open tab's session rather than to whichever tab is
  currently visible, so every open tab stays mounted across a switch and a
  closed tab's URL returns `404`.
- **What the page shows.** It polls `GET frame` every 200 ms and paints the
  rows the interface last rendered, keeping ANSI SGR colours through a small
  inline renderer (bold, dim, italic, underline, reverse, 16-colour, 256-colour
  and 24-bit foreground/background). The frame is the visible terminal window
  (`cols`, `rows`, `lines`), padded to the terminal height; an empty frame
  means no live interface is attached. The screen and key endpoints are
  session-agnostic: switching to another tab keeps an open page on the previous
  tab's URL answering `200`, its frame shows the newly visible tab's rows, and
  keys posted to any open tab's page reach the live input path. Nothing is
  streamed - `serve-http` answers one request per response and still refuses
  WebSocket upgrades (`501`).
- **The toolbar.** The page header shows the view-only toggle, an Auth settings
  form (username, password with `autocomplete="new-password"`, checkboxes
  `require sign-in` and `view-only visitors must sign in`, Save), and, when
  `auth_enabled` is on, the configured username with sign-in/sign-out controls.
  `GET settings` returns `{view_only, auth_enabled, username,
  view_only_requires_password}` (never the password or hash); the toggle and
  the settings form persist through `POST settings` (`{view_only}` plus
  optional `username`, `password`, `auth_enabled`,
  `view_only_requires_password`), leaving an empty password out; turning
  `require sign-in` on navigates to the login page. The choice survives a
  `/reload` or restart.
- **The key bar.** `ESC`, `TAB`, latching `CTRL`, latching `ALT`, the four
  arrows, and `| / ~ -` sit at the bottom. Pressing a key composes any latched
  modifier the way a terminal sends it (`Ctrl+C` = `0x03`, Alt = ESC prefix;
  modified arrows, Home and End use `CSI 1;<mod>` with 5 for Ctrl, 3 for Alt
  and 7 for both), and posts `{"data": "..."}` to `POST key`; requests are one
  promise chain, so keys arriving during a POST are sent together once it
  finishes and the host queues the bytes into the same input path physical
  keys take. Tapping the screen focuses a hidden `#typing` textarea so mobile
  browsers open their keyboard (its `input` sends the text with any latched
  modifier and clears it), while `keydown` stays for the named keys. Typing on
  a desktop keyboard works too. Keys reach permission and trust prompts, so the
  screen capability consent names both reading the screen and sending keys.
- **In-TUI settings (`/webcontrol.settings`).** The extension also exports the
  `command` world, so the slash command `/webcontrol.settings` opens a
  host-dialog picker showing the current summary: view-only on/off, auth on/off, the configured username and
  whether a password is stored. The picker toggles `view_only` through the same
  state/credentials path as the web toolbar, so the page and the next guest
  instance agree and the server-side view-only gate follows immediately. When
  auth is enabled it also offers turning auth off for the local user and
  discards the browser session token; enabling auth, changing the username or
  setting the password stays on the web page. The TUI never asks for a password
  because dialog input echoes; every dialog here is a plain `select` and the
  summary says so when no password is stored.
- **Server-side view only.** Turning view-only on makes `POST key` answer
  `403` JSON with an error naming `view_only`; the page checkbox merely asks the
  server to flip the persisted setting, so a stale tab or crafted POST cannot
  inject keys. `GET frame` keeps working while view-only is on.
- **Optional password auth.** With `auth_enabled` off (the default) the mirror
  is loopback-only behind the gateway token, like the rest of the local surface.
  Turning it on requires a non-empty `username` and a stored password (a named
  `400` refusal otherwise). Then `GET /` redirects to the login page
  (`GET login`, form `POST login`), and every other route (`frame`, `key`,
  `settings`, `logout`) requires a signed-in session: wrong credentials answer
  `401` with no cookie, a good login sets `lca_webcontrol_session` with
  `HttpOnly; SameSite=Strict` beside the gateway's own cookie, and signing out
  (`POST logout`) clears it. `POST settings {view_only}` is auth-gated while
  auth is on; turning auth off or changing the password requires being signed
  in and invalidates the current session token. When `view_only` is on and
  `view_only_requires_password` is false (default true), an unauthenticated
  viewer may read the page/frame/settings but still cannot inject keys or
  change settings.
- **Password and session-token limits (threat model).** The password is stored
  as `sha256$<salt>$<sha256(salt:password)>` using the existing pure-Rust
  `sha2` dependency; the salt and a 256-bit-looking session token are derived
  from the host clock, a persisted state counter, the credential hash and the
  mount URL because the sandbox has no RNG import. SHA-256 is deliberately not
  a memory-hard KDF, and the salt/token entropy is not CSPRNG-grade. This is a
  second lock for a browser on a loopback listener that is already behind the
  gateway's per-process CSPRNG token, `Host` check, and `SameSite` cookie - it
  is not claimed to resist an offline attacker who copies the owner-only
  credential file, and there is still no TLS or remote exposure. The hash and
  token never enter the state bag, session logs, exports or response bodies;
  plaintext passwords are never stored or echoed.
- **Honest states.** `GET /frame` answers `{cols, rows, lines}` (empty when no
  interface is attached); `POST /key` answers 403/400/503 for a missing grant,
  view-only, bad key data or no live interface, never silently; auth refusals
  are 401 (or 302 to `login` for `/`). Unknown routes are `404` and wrong
  methods on known routes are `405`.
- **Not this slice.** WebSocket/SSE streaming, bundling wterm, port/bind
  settings (the host gateway owns loopback and the 8080-8089 fallback), TUI
  output tee and remote/TLS exposure.

## Ingest Claude Code plugins

Install the `claude-plugins` extension (`lca ext install claude-plugins`, or a
project-local `.lca/extensions/claude-plugins/`) to bring Claude Code marketplace
plugins into LCA. It runs as one `command`-world leaf — the registered verb is
`claude-plugins.claude-plugins` (`lca claude-plugins.claude-plugins ...` for
scripts), and `/claude-plugins` is the host alias for it. The manifest grants
`workspace`/`private` `fs` and `net` only (`api.github.com`,
`raw.githubusercontent.com`; no process, shell or credential access).

- **`/claude-plugins add <github-url>`** fetches
  `https://github.com/<owner>/<repo>` (a trailing `/` or `.git` is tolerated),
  reads the repository's default branch from `api.github.com`, fetches
  `.claude-plugin/marketplace.json` from `raw.githubusercontent.com`, and
  stores the catalog's plugin list in the extension's own `private` scope
  (`~/.lca/private/claude-plugins/installed_plugins.json`). Only GitHub HTTPS
  URLs (and the loopback mirror form used by the extension's tests) are
  accepted; other hosts, git URLs, missing/rate-limited responses and bad JSON
  are refused by name without writing anything.
- **`/claude-plugins list`** shows every registered catalog's plugins with
  `[installed]` or `[available]`, then the installed plugins, their skill names
  and their namespaced MCP server names. With no catalog it says how to add
  one.
- **`/claude-plugins install <plugin>`** resolves the plugin from the
  registered catalogs and first shows a host yes/no confirmation naming the
  plugin, every skill it would write, and every MCP server with its command
  line or URL. Declining or a headless run writes nothing. On confirmation it
  writes each `skills/<name>/SKILL.md` to
  `.lca/skills/<plugin>-<name>/SKILL.md` (only `SKILL.md`; companion files are
  not fetched) and merges the plugin's `.mcp.json` `mcpServers` into
  `.lca/mcp.json` under `<plugin>-<server>`, preserving existing entries and
  unrelated keys byte-wise. A failed fetch/parse or an existing file/server
  collision refuses before any write; a later write failure rolls back the
  earlier writes.
- **`/claude-plugins remove <plugin>`** deletes only the skill files and MCP
  entries recorded for that plugin (leaving unrelated files, servers, and
  keys untouched) and clears its record from the manifest. Removing a plugin
  that is not installed is refused by name.

The project files it writes are LCA's native project skill source and project
MCP configuration, so LCA loads them only when the folder is **trusted** (the
install summary says so). The manifest lives under `~/.lca/private/claude-plugins/`
rather than the issue's `~/.lca/extensions/claude-plugins/` because the state
directory is outside every fs scope; hooks, commands and agents of Claude
plugins, git-clone/non-GitHub sources and user-global installs are named not
this slice. Bounds are stated in every refusal: 1 MiB per fetched response,
256 KiB per `SKILL.md`, 512 KiB manifest, 16 catalogs, 256 plugins per catalog,
64 skills and 32 MCP servers per plugin, and 64-character names.

## Sessions, branches, and starting over

Every session persists as an append-only log; `/resume` reopens any
of them, `/name` titles the current one, `/session` shows its file,
id, message count, tokens, and cost. `/fork` clones the tip into a
new session; `/tree` walks the branch history; `/compact` replaces
old history with a summary so a long session stays affordable.

A compaction's summary and a branch's summary come back as the same folded cards after
`/resume`, and a skill invocation is a card there too - a resume rebuilds the view it
left, never a different one. An extension's message that this build cannot render says
so in its own band and still shows the text; one that says nothing paints nothing at all.

`/resume` opens immediately, even on a large library: the list fills in as LCA
reads your sessions, and the header says `Loading 42/180` until it has. Moving the
cursor before it finishes **keeps** you on that session - the rows arriving behind
you never move the highlight, and if the session you were on disappears (deleted
from another window) you land on the row next to it rather than back at the top.

`Tab` widens the list from **this folder** to **all projects**: the header says
which scope is up, and in the wide scope each row names the project it belongs to,
so two sessions with the same name are distinguishable. Your search and your place
survive the switch - and if the session you were on is not in the new scope, the
picker says so and shows the newest one. A session from another project opens
where it lives, not here: choosing it prints the `lca --session <dir>` command that
opens it, because this run's workspace root, trust decision and shell are this
folder's. A session in *this* project opens in place, as always.

`Ctrl+R` renames the highlighted session in place: the row becomes a field seeded
with its current title, `Enter` saves and `Escape` leaves the row exactly as it was.
A name is trimmed, cannot be empty, and stops at 120 characters; two sessions may
share one, because a session's id is what identifies it. `/name` writes the same
rule through the same store call, so the command and the picker cannot disagree.

Search looks **inside the conversations too**, not just at titles: type a phrase you
remember and the picker matches the messages themselves. A row that was found that
way shows the line that matched, with your words in context, instead of a title that
says nothing - so you can see why it is in the list. The conversations are read in
the background *after* the list appears (`Indexing 42/180` counts them), and typing
never waits for them: matches appear as their sessions are read. A session whose
messages changed since it was indexed is read again the next time you search, and one
whose log cannot be read is simply skipped rather than failing the search.

`/resume` shows a **tree** when a project has forks (gh #395). A session that was
forked heads its own block and its descendants hang under it, indented with
`├─` / `└─` connectors and a `│` column wherever an earlier sibling continues - so
a fork family reads as one thing instead of as unrelated rows. A block sorts by
its **subtree's** most recent activity, not the parent's own last write, because
after a couple of forks the work you are looking for is usually a child. Typing a
query flattens the list to the matches, and clearing it brings the tree back.

Two cases that would otherwise be worse than the list it replaced: a session whose
parent has been deleted is shown as a **root** (it is still resumable, so it is
never hidden), and a malformed linkage — a session naming itself as its parent, or
two naming each other — is broken into roots rather than followed, so the picker
cannot hang. When two blocks are equally fresh the session id breaks the tie, so
the list does not reshuffle between opens.

Clearing the search puts you back on the **session** you were on, not on whatever
row happens to sit at that position in the restored tree. On a narrow pane a deep
fork's indent gives way first (to a `… ` marker) and the title is what truncates:
the message count and the age are always readable.

In `/tree`, a session with no forks reads as a flat list - rows indent
only where the history actually forks, so a hundred-turn conversation
still fits a narrow pane. The branch you are on sorts first, `f` cycles
which kinds of row show, `←`/`→` fold and unfold, `Alt+←`/`Alt+→` fold a
branch or jump to the next one, and `s` summarizes the branch you are
leaving before the fork (one provider call, yours to ask for - see
[compaction](compaction.md#branch-summaries-gh-601)). Selecting an older
row opens the restore-code-or-keep-files choice described in
[Inspect and revert workspace changes](#inspect-and-revert-workspace-changes);
`Esc` cancels the branch-back. From
outside, `lca resume` lists the project's sessions, and
`lca -c -p "continue"` appends a headless turn to the latest one
(see [CLI integration](cli-integration.md)).

**Every exit that persisted a session prints the way back.** Quitting the
interface prints `resume with: lca --resume <id>` once the session has been
written — whichever way you leave: `/exit`, the `Ctrl+C` chord, or a crash-free
close after switching tabs (gh #403 gap 2). It is printed only when the command
will work: not for a piped or headless run, and not for a session that never
recorded anything — a hint whose command failed would teach you the tool lies. A
session kept outside `~/.lca` is named by path (`lca --session <dir>`) and
shell-quoted, so the line pastes cleanly. When the run ended in a tab you had not
typed into yet (`Ctrl+T` mints a session only on its first record), the hint names
the newest tab that *was* written, because naming nothing while your work sits on
disk would be the same lie in the other direction. A volatile `--no-session` run
prints no hint at all — neither this exit line nor the fullscreen `resume-hint`
notice — because its temporary session store is deleted when the run exits, so
there is nothing to resume.

## Run an extension command from the shell

An installed extension that exports the `command` world adds a CLI verb under
its registered name, `<extension>.<command>` — the same namespaced name the
slash command carries without the `/` (gh #171). A `cli`-only extension (no
`command` world) gets its verb the same way from the optional `cli-spec`
export: its leaf names `<extension>.<leaf>`. One verb per extension is the
shape, so the words after the verb are its argument text:

```sh
lca conformance.probe chain      # runs the registered command `conformance.probe`
lca conformance.probe echo:hi there   # its argument is "echo:hi there"
lca cli-only-probe.probe echo hi # cli-spec names `cli-only-probe.probe`
```

- **The reserved shape is `<extension>.<command>`.** The extension half must
  match the manifest-name grammar (lowercase letters, digits, single hyphens)
  and the command half starts with a letter or digit, so `Cargo.toml` or a
  sentence starting with `fix` stays a positional message (`lca fix it` still
  opens the interface with that message, #109). A lowercase dotted first word
  is looked up as a verb and refused if no command has that name; to send one
  as a message, pass it with `-p` or after `--` (`lca -- foo.rs`).
- **The rest of the line is the command's argument.** A slice-1 `command`
  guest's `run` takes one string, not an argv list, so the words after the verb
  are joined with single spaces — including flags: `--help` after the verb is
  not a generated help page, it is part of the argument string. Flags *before*
  the verb stay LCA's own (`lca --offline conformance.probe chain`; an
  `--allow-host` before it is the per-run endpoint grant for a command whose
  world calls `completion`).
- **An argv-capable command receives the real words (gh #171 slice 6).** A
  `command` guest may also export the optional `lca:ext/command-argv` interface
  (`invoke-argv(args: list<string>) -> list<effect>`); no manifest change or
  new capability is needed. On `lca <verb> <words...>` the guest gets `args` =
  the words after the verb with boundaries kept (empty and space-bearing words
  survive), instead of the joined string; the ordered effects and `command-spec`
  naming are unchanged. On the TUI slash path the argument string
  is split with the existing POSIX shell-word rule (`shell_words`, same as
  prompt templates): whitespace separates, quotes/backslashes group, `""` is an
  empty word, and an unbalanced quote falls back to one raw argument. A guest
  that exports only `invoke` still receives the raw slash argument string and
  the joined CLI string.
- **An extension with a `cli` world runs a real command.** If the manifest
  also declares `worlds = [..., "cli"]` and grants `[capabilities.cli]`, the
  `cli` world wins for `lca <verb>`: it receives `argv[0]` = the verb and every
  word after it with its boundaries kept, inherits your terminal's
  stdin/stdout/stderr (so pipes and redirection work as a CLI expects), and its
  exit status becomes `lca`'s exit code (`wasi:cli/exit`'s code as-is; a clean
  `run` result maps `ok` to 0 and `err` to 1). A guest trap exits non-zero with
  an error naming the extension and the remedy, never a host panic. The slash
  command `/<verb>` in the interface still runs the `command` world, and a
  `cli`-only verb is not advertised as a slash command. A manifest that
  declares `cli` without the capability is refused at load, naming the
  capability, and nothing runs.
- **A `cli`-only extension names its verb with `cli-spec` (gh #171 slice 3).**
  A manifest may declare `worlds = ["cli"]` alone. When the component also
  exports the optional `lca:ext/cli-spec` interface (a verb leaf, an argument
  hint, and an optional one-line description), the host registers
  `<extension>.<leaf>` as a CLI verb; without the export a `cli`-only manifest
  still registers no verb, exactly as before. When both `command` and `cli` are
  declared, the `command` spec still names the verb (`cli` only supplies the
  help text when its leaf matches), and `cli` still wins execution. A slice-2
  `cli` guest that exports only `wasi:cli/run` keeps loading and running
  unchanged.
- **A compiled-in extension gets the same verb (gh #171 slice 5).** A
  first-party native handle declaring `World::Cli` + `cli_spec()` registers
  `<extension>.<leaf>` through the same command table, receives the raw argv
  tail with boundaries kept, returns the exit code, and answers `--help` from
  its spec without running. It is compiled into the binary, so no WASM is
  loaded and there is no manifest `[capabilities.cli]` link gate (native
  delivery is unsandboxed first-party code). The built-in reference is
  `native-cli-example`: `lca native-cli-example.probe echo hi`, `lca
  native-cli-example.probe --help`, `lca native-cli-example.probe exit 7`.
  Bare built-in-slot names stay slash commands (`stats` is still a message,
  not a CLI verb); the native CLI verb is always dotted.
- **Per-verb `--help` (gh #171 slice 3).** For a `cli` verb whose extension
  exports `cli-spec`, `lca <verb> --help` (and `-h`) as the **only** word after
  the verb prints a short usage — `Usage: lca <verb> <hint>` plus the
  description when present — without running the guest. With any other word
  after it (`lca <verb> --help extra`), or when the guest exports no `cli-spec`,
  `--help` stays an ordinary argv word (a `cli` guest sees it as `argv[1]`; a
  `command`-world verb keeps slice 1's joined argument string). A bare
  `lca <verb> --help` on a `command`-world-only verb is also unchanged.
- **One lookup, the slash route's own.** The verb is resolved against the
  registry's command table — the names `/help` lists after the slash plus
  `cli`-only verbs from `cli-spec` (WASM or compiled-in; a provider's
  `<extension>.login|logout|usage` identity commands resolve too).
  An unknown verb exits 2 with the verb and every command that does exist:
  `error: no such command `nobody.here`; installed extension commands: ...; run
  `lca --help` for built-in commands`. A command whose extension is disabled
  names the extension and `lca ext enable <name>`. A bare built-in-slot name
  (`stats` is a native first-party slot) is not a CLI verb: bare words are
  messages.
- **No generated shell completions for extension verbs.** `lca --help` and any
  static shell-completion script stay independent of what is installed
  (ADR-0044): neither lists extension verbs, and `lca <verb> --help` is the
  only per-verb help page. The runtime completion query below is the opt-in
  route: a shell function calls it at completion time instead of embedding
  installed names.
- **Only what a shell can run.** A CLI call has no editor or session, so a
  `show-widget` effect prints to stdout (control characters neutralised) and
  `none` does nothing; `insert-text`, `submit-prompt`, `send-message`,
  `switch-session`, `set-model`, and `confirm` are refused by name with exit 2,
  telling you to run `/<name>` in the interface instead.
- **Built-ins pay nothing.** A built-in subcommand (`lca config`, `lca ext
  list`, …) never assembles the extension registry; only the external-verb
  path and the hidden completion query do. How an extension declares the
  command in the first place is in
  [extension authoring](extension-authoring.md#other-worlds).

### Shell completions via `lca __complete`

`lca __complete` is a **hidden** runtime query (it never appears in
`lca --help`) that answers shell completions from the same registry table on
demand; no generated completion files or installed-verb lists are baked into
the shell. The contract:

- The words after `__complete` are the words typed after `lca`. The **last**
  word is the current partial token; earlier words are the resolved context.
  A trailing empty word (`lca __complete cli-probe.probe ""`) means "start of
  the next argument"; no words means an empty first word.
- **Stdout:** one candidate per line, sorted and deduplicated. Exit 0 even
  when there are none; stderr is diagnostics only.
- **First word (verb completion):** registered extension verbs starting with
  the partial — `command`-world verbs, `cli`-only `cli-spec` verbs (WASM or
  compiled-in native handles), and provider identity exports. Static built-in subcommand names are not emitted
  by the query (the shell completes its static built-in surface; built-in
  flags/options are out of scope), and native bare built-in-slot names are
  excluded because bare words are messages.
- **Known verb (argument completion):** `command-spec.completion` decides:
  `candidates(list)` prints matching candidates (prefix-filtered);
  `file` prints nothing so the shell falls back to filenames; `none` and a
  `cli`-only verb (which carries a hint only) print nothing. An unknown verb
  or a non-verb context prints nothing. The query never runs a guest command
  — it reads metadata fetched at registration.

Bash example (install beside your existing completion setup; it completes
extension verbs and their candidates, and falls back to filenames when the
query returns nothing):

```bash
_lca_complete() {
  local cur="${COMP_WORDS[COMP_CWORD]}"
  local words=("${COMP_WORDS[@]:1:COMP_CWORD}")
  mapfile -t COMPREPLY < <(command lca __complete "${words[@]}" 2>/dev/null)
  if [ "${#COMPREPLY[@]}" -eq 0 ]; then
    COMPREPLY=($(compgen -f -- "$cur"))
  fi
}
complete -F _lca_complete lca
```

Zsh equivalent:

```zsh
#compdef lca
_lca() {
  local -a args reply
  args=("${words[2,CURRENT]}")
  reply=("${(@f)$(command lca __complete "${args[@]}" 2>/dev/null)}")
  if (( ${#reply} )); then compadd -- "${reply[@]}"; else _files; fi
}
compdef _lca lca
```

The filename fallback in these snippets also applies to a `none` verb when
the query returns nothing; drop the fallback if you want `none` to offer only
explicit candidates. Built-in options and generated completion files are
deliberately not provided (ADR-0044 annotation, 2026-12-21).

## Connect an editor with `lca acp`

Editors that speak the Agent Client Protocol (for example Zed) can launch LCA
as their agent subprocess:

```sh
lca acp
```

LCA then speaks newline-delimited JSON-RPC 2.0 on stdin/stdout: the editor
calls `session/new` with the project directory, sends prompts on
`session/prompt`, cancels with `session/cancel`, and can list or resume prior
LCA sessions with `session/list`/`session/resume`. Streamed updates carry
assistant text, reasoning, tool-call rows and a terminal idle status; approval
prompts arrive as `session/request_permission` with allow/deny options instead
of a terminal modal. Stdout is protocol-only; logs stay on stderr. See
[Agent Client Protocol](acp.md) for the full method surface and current limits.

## Adjust the interface

`/settings` edits the user-facing keys with the winning source
shown per row; a display tunable (`ui.autocomplete_max_visible`,
`ui.output_pad`, `markdown.codeblock_border`, the terminal progress/title/
notification keys, and the rest of the live display rows) takes effect on
the next tick without `/reload`, and a successful write updates both the
row and the merged config the session reads. `ui.color` and `shell.tool`
are startup-resolved and say so (next session). `/config`'s packaged
resource toggles refresh the next turn's loadout immediately, and
`/fullscreen` flips between the scrollback renderer
(the default: the terminal owns scroll and selection) and the
alt-screen renderer (the app owns them). The switch keeps the editor
draft/history, pending queue, and live toasts, maps the scroll position
across the two renderers, clears an active selection with a notice, and
never re-submits what was typed. `/theme` picks the palette.
`~/.lca/keybindings.toml` remaps keys; `/hotkeys` shows the
effective map.

**Exiting is a chord, not a habit.** One `Ctrl+C` on an *idle, empty* prompt
arms it; a second press within **five seconds** exits. Anything else stands it
down: any other key (a character, `Enter`, `Escape`, a paste), a submission, and
the window itself. So a `Ctrl+C` you pressed a minute ago cannot be completed by
a single press you make now - which used to be possible, and turned a glance
away from the prompt into an exit. `Ctrl+C` with text in the editor still clears
it (and stands the chord down), and `Ctrl+C` during a turn still cancels that
turn; only an empty idle prompt can start the exit chord. `Ctrl+D` (`app.exit`)
exits immediately only when the editor is empty; with text in it, it deletes the
character forward. `Ctrl+Z` suspends LCA to the background where the platform has job
control, and says so instead of doing nothing where it does not (Windows) - see
[Platform notes](platform-notes.md#suspend-ctrlz-exists-on-unix-and-says-so-on-windows-gh-403-gap-4).
When the terminal misbehaves, see [Terminal setup](terminal-setup.md).
