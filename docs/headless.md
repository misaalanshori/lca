# Headless mode and the scripting contract

Version 0.1, 2026-09-20.

`lca -p "prompt"` runs headless turns without an interactive interface and writes the result to standard output (FR-CORE-3, pi's `-p`/`--print` shape per #109). The invocation contract:

- `-p [<text>]` / `--print [<text>]`: print mode. A bare `-p` runs the positional messages; `-p <text>` prepends one message (an empty `-p ""` behaves like bare `-p`: the empty string is the documented missing-value edge and contributes no message).
- `--prompt <text>`: the legacy spelling, still headless, still one value.
- Positional `messages...`: with print mode they run as successive turns in one session, in order; without it the TUI opens with the first submitted (#109). A positional starting with `@` inlines a file instead (gh #71): text arrives as `<file name="ABS">…</file>` (1 MiB bound, empties skip), images stage like `--attach`; missing paths, directories, and non-UTF-8 refuse with exit 2. The 1 MiB cut falls on a character boundary, so a multi-byte character straddling it is dropped whole rather than splitting the UTF-8 sequence, and the truncation marker still appends (gh #263). `--` stops option parsing so a prompt can begin with `-`.
- Piped stdin prepends the first prompt (gh #71, trimmed, same 1 MiB bound); `git diff | lca -p "review"` works. A redirected stdin or stdout without JSON/RPC mode means print mode; RPC mode owns stdin and refuses `@file`.
- `-a`/`--approve` trusts the project for the run (session-scoped, project files load - `config.toml`, `AGENTS.md`, skills, prompts, themes, `mcp.json` and project extensions - nothing persists); `--no-approve`/`--na` treats it as untrusted for the run, ignoring stored trust and project files; without either, stored trust decides, else `trust.default_project` from the user file (gh #80). The two refuse each other with exit 2.
- `--offline` (or `LCA_OFFLINE=1`) silences automatic network for the run - update checks, catalog refreshes, remote installs - while model traffic still flows (gh #71).
- `--model <pattern>`: the turn runs on that model, resolved the way the interface resolves it, and the model lands on the `assistant` records and `meta.json` (#111).
- `-c` continues the project's most recent session, `-r <id>` resumes that session; both append to the existing `log.jsonl` (#111). `-c` with no session yet exits 6; `-c` with `-r`, or messages with a subcommand, exits 2 with the rule named.
- `--session <path|id>` resumes directly; `--session-id <id>` opens the exact id or creates it (letters, numbers, `.`, `_`, `-`); `--fork <id>` runs a tip clone titled `Fork of <parent>` (`--session-id` chooses its id); `--no-session` runs volatile - sessions live in a temp dir dropped at exit, while grant decisions still persist; `--name` titles fresh sessions and renames opened ones (gh #69). Pi's exclusivity (`--fork` stands alone, `--session-id` combines only with `--fork`/`--name`) refuses up front with exit 2.
- `-t/--tools` (allowlist or `+`/`-` deltas, `*` globs), `--exclude-tools`, `--no-builtin-tools`, `--no-tools` scope the model-visible tools for the run; unknown names warn (gh #67).
- `-e <file.wasm>` registers a one-run extension (same consent as installed ones); `-e` directories contribute their skill packs; `--skill`/`--theme` load files or directories per-run with CLI precedence; `--no-extensions` (providers still resolve), `--no-skills`, `--no-themes` skip discovery; bad paths refuse with exit 2 (gh #70).
- `--no-mcp` (gh #418 Phase E) skips MCP for this run: no server process starts and no remote endpoint is contacted. It is a per-run flag like `--no-tools`, never a persisted setting — `/mcp disable` is what writes the enablement record. A persisted `mcp` disablement (from `/mcp disable` or `lca ext disable mcp`) has the same effect on every run, and both are consulted *before* anything connects, so a disabled MCP spawns nothing at all.
- Print mode with no message at all exits 2. The first failed turn stops a multi-message run; its outcome maps the exit code.

`--attach <path>` adds an image to that turn (repeat for several): the file is content-addressed into the session's attachment store, the message text gains a stub naming it, and a provider that carries vision receives the bytes (ADR-0029). A file that is not a recognized image is refused with exit code 2. Everything a script depends on is stable within a major version: the `--json` envelope may gain fields, but fields are never removed or retyped, and exit codes never change meaning (release policy).

`lca --list-models [search]` is the other half of a script's model workflow (gh #8): it prints `id  provider  context` per offered model and exits 0, with the optional pattern filtering through the same matcher `models.enabled` uses (an empty match says so and still exits 0). The endpoint's consent rule holds for a listing as it does for a turn: an env-configured host no grant covers is refused before anything is reached for - the same message, exit 4, and `--allow-host <host>` allows it for this run. That grant attaches to the process's session set only, because a listing creates no session to record a `permission` answer in.

Headless mode makes no network request a script did not ask for: the update check is off unless enabled (FR-CFG-6), and there is no telemetry (FR-CFG-3). The provider call itself is, of course, the request the script asked for. Two flags a script reaches for when the endpoint is a custom one: `--allow-host <host>` (repeat for several) grants an endpoint host for this run only - the pattern is validated at parse time (a bad one is exit 2), attached to the process rather than to the grant store, and recorded as a `permission` answer with `decision: once`; a later run asks - or exits 4 - again. The same flag accepts `public-sites`, which lets every public website an extension reaches by consent through for this run only (local network hosts still ask, nothing is written to the grant store, and delegated workers inherit it with the other flags; gh #777). The interactive alternative is to run `lca` once without `-p` and approve the prompt.

## Output modes (`--mode`)

`--mode text` (default) prints the final reply. `--mode json` prints
the event stream below. `--mode rpc` starts the stdin/stdout command
loop. `--json` stays working as a deprecated alias for `--mode json`
(flags are stable within a major); combining `--json` with a non-json
`--mode` is a usage error, and so is `--mode rpc` with prompt
arguments or a subcommand (drive the session from stdin instead).

**Which surface runs is a function of the mode, the prompt and the streams**
(gh #626) - pi's rule, made total so no combination falls through:

| `--mode` | `-p`/`--prompt` | stdin / stdout | surface |
|---|---|---|---|
| `json` | either | either | headless, JSON events |
| `rpc` | either | either | headless, RPC loop |
| `text` / none | given | either | headless, final text |
| `text` / none | none | either one redirected | headless, final text |
| `text` / none | none | both terminals | the interface |

`--mode json` names the **output**, so it is headless JSON wherever it runs -
including on a terminal, where the prompt comes from `-p`, a positional, or the
pipe, and where having none of those is print mode's own "no prompt given" usage
error (exit 2). The defect this replaces: a piped `--mode json` was treated as
"structured, so not print mode", which routed it to the interface and exited 2
without a terminal - the one combination a script is most likely to use.

## The event stream (`--mode json`, `--mode rpc`)

One JSON object per line, each with a `type` field. Stdout carries
records only; diagnostics go to stderr. The stream is additive: kinds
and fields may be added, never removed or retyped (release policy).

`lca_protocol::envelope` produces these rows. `--mode json`, RPC mode and
the web SDK deliver the same ones.

| `type` | Fields | Meaning |
|---|---|---|
| `session-start` | `id` | The session these events belong to. |
| `turn-start` | | One turn started. |
| `message-start` | `role` | A `user` or `assistant` message started. |
| `message-end` | `role` | That message completed. |
| `text-delta` | `delta` | An assistant text chunk; concatenate to rebuild. |
| `thinking-delta` | `delta` | A reasoning chunk. |
| `text` | `content` | Assistant text, streamed as it completes or emitted whole. |
| `tool-call` | `id`, `call_id`, `name`, `arguments`, `parent_call_id` | The model requested a tool call. `parent_call_id` is the calling tool's id for nested calls (gh #77), null for model-issued calls. It comes before the permission question for that call, if there is one. |
| `tool-update` | `call_id`, `chunk` | Live output from a running tool call, with credentials masked. A chunk normally ends at a line end. |
| `tool-result` | `id`, `call_id`, `status`, `content`, `truncated`, `exit_code`, `full_output_path`, `nested` | A tool call finished. `status` is `ok`, `error`, `denied`, or `timeout`; the last two fields ride only shell results that spilled (gh #40). |
| `usage` | `input`, `output`, `cache_read`, `cache_write`, `cache_write_1h`, `cost` | One provider call's usage, also for a failed call that was billed. Add the rows up for the turn. Cache counts are present when the provider reports them. |
| `extension-event` | `extension`, `event`, `detail` | A load, disable, trap, capability denial, or cache divergence. |
| `queue-queued` | `mode` | A `steer`/`follow_up` message was accepted into the queue (gh #426). Emitted the moment the queue takes it, so `queue-queued` always precedes the `queue-flushed` that drains it; `mode` is the ADR-0038 submit mode the message was submitted under, never a default. A message that is abandoned rather than drained (a dropped connection, a failed submit) emits this accept with no flush — so a script can tell "accepted, never entered the turn" from "never arrived". |
| `queue-flushed` | `mode`, `text` | A queued message entered the turn. |
| `compaction-start` | `reason` | Compaction began (`threshold`, `manual`, or `overflow` after the provider refused the request as too long). |
| `compaction-end` | `reason`, `success` | Compaction finished; the record holds the summary. |
| `retry-scheduled` | `attempt`, `max_attempts`, `delay_ms`, `error` | A provider retry was scheduled. |
| `retry-end` | `success` | The retry round finished. |
| `error` | `message`, `class`, `retryable` | An error that did not necessarily end the run. A scheduled retry also emits this row for compatibility; prefer `retry-scheduled`. |
| `turn-end` | `status`, `stop_reason`, `truncated_session` | The turn finished. `status` is `ok` or `error`. |

RPC mode adds three kinds of its own - `extension_ui_request` on the way out,
`extension_ui_response` on the way in, and `extension_ui_cancelled` when the host
closes a request itself. They are the extension-UI sub-protocol, documented
below; print mode never emits them.

### Framing guarantees (gh #621)

The table above is a **pairing** contract, and every pair holds on every exit —
a turn that fails to start, fails mid-round, is refused by a transform, is
cancelled, or hits the iteration limit:

- `turn-start` closes with exactly one `turn-end`, and it is the last record of
  the turn. A turn that cannot record the user's message never starts: no
  `turn-start`, no `turn-end`.
- every `message-start` closes with a `message-end` for the same role before the
  next `message-start` or the `turn-end`. An **assistant message is opened once
  per provider call**, so the deltas of a retried attempt never land in a second
  message; and a call that fails after its first delta still closes its message
  (with the partial text already delivered as `text-delta`s) before `turn-end`.
- every `tool-call` closes with a `tool-result`. A call whose card was emitted
  and whose turn then failed closes with `status: "error"` and the reason "the
  turn ended before this tool call finished" — a settled card, never a call that
  looks like it is still running. A **nested** call whose own failure is what
  ended the turn is closed where the failure happened, with that failure's reason
  ("the turn failed while serving the nested call"), and the turn does end: a
  nested store failure is not a tool result to answer and carry on from
  (gh #622).
- every `retry-scheduled` closes with a `retry-end` before the turn's own
  `turn-end` — including a retry cancelled during its backoff (`success: false`).
- a **stream that has committed is not retried.** Once an attempt has emitted a
  `text-delta`, `thinking-delta` or tool-call row, the consumer has painted it;
  a retry would emit a second answer over the first. The failure is terminal for
  the turn (the partial text stays) and `error.message` says so. A failure
  *before* the first delta still retries per FR-CORE-6.
- `usage` is reported for what a **failed or cancelled** call already billed,
  before the `turn-end`, and the turn's own cost counters carry it (FR-CORE-8) —
  a failure is not a refund.

### Pi-shape mapping

Documented mapping, not byte-clone: pi names on the left, ours on the
right. A pi consumer ports by renaming.

| pi (`docs/json.md`) | ours | Notes |
|---|---|---|
| `session` (header) | `session-start` | Ours carries the id only, not the file shape. Emitted in both json and rpc modes (pi omits it in rpc; our clients need the id and have no `get_state`). |
| `agent_start` / `agent_end` / `agent_settled` | — (absent) | One turn is one run here; `turn-end` closes it. No multi-run settling exists to report. |
| `turn_start` / `turn_end` | `turn-start` / `turn-end` | Ours adds `truncated_session` on `turn-end`. |
| `message_start` / `message_update` (`text_delta`) / `message_end` | `message-start` / `text-delta` (+`thinking-delta`) / `text` + `message-end` | Ours carries roles and deltas, not full message objects; `text` is the authoritative whole. No `contentIndex`: one text stream per message. |
| `tool_execution_start` / `tool_execution_end` | `tool-call` / `tool-result` | Same granularity; ours adds `exit_code`/`full_output_path` on shell results. |
| `tool_execution_update` | `tool-update` | Live tool output chunks (`call_id`, `chunk`). |
| `queue_update` | `queue-queued` / `queue-flushed` | Ours splits accept and drain into two kinds with the ADR-0038 mode. |
| `entry_appended`, `session_info_changed`, `thinking_level_changed` | — (absent) | No `pi.appendEntry` / display-name / level events cross this stream today. |
| `compaction_start` / `compaction_end` | `compaction-start` / `compaction-end` | Ours names `threshold`/`manual` reasons and a bare success. |
| `auto_retry_start` / `auto_retry_end` | `retry-scheduled` / `retry-end` | Same fields, our names. |
| `summarization_retry_*` | — (absent) | Compaction runs once here; no retry taxonomy around it. |
| `bash_execution_update` | — (absent) | No direct-bash RPC command (see below); shell output streams as `tool-update`. |
| `extension_error` | `extension-event` | Different semantics: pi reports a throwing handler, ours reports lifecycle (load/disable/trap/denial). |
| `response` | `response` | Same shape (`command`, `success`, `data`/`error`, echoed `id`); ours adds a `parse` command for malformed lines. |

## The RPC loop (`--mode rpc`)

`lca --mode rpc` (session flags like `--model`, `-c`/`-r` select the
session; `--yolo` and `--allow-host` behave as in `-p`) reads one JSON
object per line on stdin and writes records on stdout: one `response`
per command plus the event stream above. Multi-turn state lives in the
one session across commands. `shutdown` — or closing stdin — persists
the session (`session-end` record, close hooks) and exits 0. Startup
failures exit with the codes below before any record.

Commands (`id` optional, echoed on the response):

| `type` | Fields | Response `data` |
|---|---|---|
| `prompt` | `message`, `streamingBehavior` (`steer`/`followUp`, when streaming), no `images` in v1 | `{"disposition": "started"}` (a run began) or `"queued"` (accepted mid-run) |
| `steer` | `message` | `{"disposition": "started"}` when idle (there is no turn to steer, so the message starts one) or `"queued"` when streaming (drains at the next model-call boundary, ADR-0038) |
| `follow_up` | `message` | `{"disposition": "started"}` when idle (the accept executes) or `"queued"` when streaming (submits after the run ends, even a cancelled one) |
| `cancel` | | `{}` (fires the turn's cancellation; a no-op when idle) |
| `shutdown` | | `{}` (refuses new work, drains queued follow-ups, then exits 0) |

**The lifecycle is a state, and a command's disposition is a function of it**
(gh #643). The server is in exactly one of these states at a time; a command
that is not accepted answers `success: false` with the reason below.

| state | what it means | accepted | refused |
|---|---|---|---|
| `Idle` | no run in flight; the queue is empty | `prompt` (starts a run); `steer`/`follow_up` (start a run with that message); `cancel` (no-op); `shutdown` (exits 0) | `images` |
| `Streaming` | a turn is running; the queue feeds it | `prompt` with `streamingBehavior` (`queued`); `steer`/`follow_up` (`queued`); `cancel`; `shutdown` (moves to `Draining`) | a `prompt` without `streamingBehavior` (`the agent is streaming; pass streamingBehavior "steer" or "followUp"`); `images` |
| `Draining` | `shutdown` or stdin EOF arrived | `cancel`; `shutdown` (idempotent) | `prompt`, `steer`, `follow_up` (`the session is shutting down`); `images` (the state reason wins) |
| `Closed` | the loop has ended | nothing (the process is exiting) | everything |

`images` on any work command (`prompt`, `steer`, `follow_up`) is refused in
`Idle` and `Streaming` with `images are not supported in rpc v1`; v1 does not
carry images. The check is at command ingress, not per branch, so the states
cannot diverge.

**A `Draining` session exits 0 only after the queue it inherited is empty.**
Follow-ups accepted before `shutdown` still run, one per turn end (or joined,
per the mode below), and a cancelled turn drops the turn, never the queue. A
steer that the finished turn never drained is **not** carried into a later
prompt: it was accepted for that turn, and no `queue-flushed` was emitted for
it - "accepted, never injected" stays a distinct fact from "never arrived".

**Queued follow-ups drain per `queue.follow_up_mode`** (gh #268), the same rule the
terminal interface follows: `one-at-a-time` (the default) submits one per turn end, and
`all` hands every message still queued at a turn end over as **one joined submission**
(joined with a blank line, exactly as `/settings`' row describes it). The setting is read
once at startup from the user or project config, so an embedder sees the same ordering a
user of the same session would, rather than a mode of RPC's own.

A drained message is announced on the event stream as `queue-flushed` with the mode it
was accepted under and the text the turn was submitted with (`all` joins them, so one
drain carries the joined text). The accept (`queue-queued`) precedes its drain, both go
through the same sink, and a message that never drained never claims one (gh #426,
gh #643).

Rejections (`success: false`): unknown commands, missing `message`,
a `prompt` with no `streamingBehavior` while streaming, `images` in
v1 (every state), any work command while `Draining`, and a line that is not
valid JSON or not UTF-8 (`command: "parse"`, no id). A failure after acceptance
surfaces as events, not as a second response.

**Commands may arrive at any time, including mid-turn** (gh #489). A line
written while a turn is streaming is handled without disturbing it: `steer` and
`follow_up` queue, `cancel` fires the flag, `shutdown` moves to `Draining` and
waits for the turn, and `prompt` is refused as "streaming" with the
`streamingBehavior` hint rather than replacing the run. A client that writes a
command per turn-completion boundary, and one that writes the whole script up
front, see the same behaviour — the loop polls the turn in place rather than
handing it to a branch that a competing stdin line could discard.

`shutdown` and stdin EOF are the same event: the state becomes `Draining`, new
work is refused from that point, and the run plus the queue it inherited finish
before the process exits 0. A second `shutdown` is idempotent.

### The extension-UI sub-protocol (gh #407 §4.8)

An extension that asks the host a question (`lca:host/ui-dialogs`) gets the
host's own chrome in the interface. RPC mode has no chrome to draw it on, so the
intent crosses the wire instead: **one `extension_ui_request` record** on the
event stream, and the answer arrives as an **`extension_ui_response`** line on
stdin, matched by `id`. An IDE plugin, a custom TUI or a desktop client answers
with its own widgets and the extension never learns the difference.

| request `method` | fields | answer |
|---|---|---|
| `confirm` | `title`, `message` | `"confirmed"`: a boolean |
| `select` | `title`, `options` | `"value"`: one of `options`, or `null` |
| `input` | `title`, `placeholder` (when the ABI declared one) | `"value"`: the typed text, or `null` |
| `editor` | `title`, `prefill` (optional) | `"value"`: the edited text - newlines kept - or `null` |
| `questionnaire` | `title`, `questions`: `[{header, prompt, options, multiple}]` | `"answers"`: `[{header, picks: [{text, custom}]}]`, or `null` |
| `notify` | `message`, `notifyType` (`info`/`warning`/`error`) | none - fire and forget |

Every request carries `id` and, except `notify`, `timeout` in milliseconds. The
ABI's `label` for `input` crosses as pi's `title`, and `notify`'s ABI `level`
crosses as pi's `notifyType`, so a client written against pi's schema renders
them without a mapping of its own.

```json
{"type":"extension_ui_request","id":"ui-1","method":"select","title":"Pick a target","options":["staging","production"],"timeout":300000}
{"type":"extension_ui_response","id":"ui-1","value":"production"}
```

`editor` is the one answer that can hold a line break, so a client must send it
as a JSON string with escaped `\n` and must not re-split the record it travels
in (see the framing rule below).

Any dialog method may be dismissed with `{"id":"…","cancelled":true}`; the
extension receives the same denied value a dismissal has everywhere else
(`false` for `confirm`, `null` for the rest).

**The id rule.** The id is the whole correlation, and it is matched by equality:
ids are unique for the session (`ui-1`, `ui-2`, …) and opaque.

- An unknown, **duplicate** or late id resolves nothing and is answered
  `{"type":"response","command":"extension_ui_response","success":false,"error":"…"}`,
  whose error names the id and the fact. An answer is claimable once, so a second
  answer to the same request cannot overwrite the first.
- A response whose payload does not match the method that asked (a `confirmed`
  where a `value` was asked for) is refused, not guessed at, and the request
  **stays pending** so the client can answer it properly. Guessing is the
  wrong-answer bug: it would answer a question nobody answered.

**What ends a wait that is not an answer.** The intention is never to hang the
turn, so every request closes one of these ways, and each says which:

| the fact | the intent gets | the client sees |
|---|---|---|
| no answer before the deadline (300 s) | the denied value | `extension_ui_cancelled` with `no answer arrived within 300000ms; the question answered its default` |
| the turn was cancelled | the denied value | `extension_ui_cancelled` with `the turn was cancelled` |
| `shutdown`, or stdin EOF | the denied value | `extension_ui_cancelled` with `the session is shutting down` |
| the turn ended underneath it | the denied value | `extension_ui_cancelled` with `the turn ended before the question was answered` |

`extension_ui_cancelled` carries the same `id` and a `reason`, and it is how a
client learns to dismiss a widget it is still showing. Exactly one record closes
a request, whatever race produced it. A question asked *after* its turn was
abandoned answers the denied value at once and emits nothing at all - a record
nobody would answer is a modal for a turn that is already over.

**Framing is LF (`0x0A`) and nothing else.** A record may contain `U+2028`
(LINE SEPARATOR) or `U+2029` (PARAGRAPH SEPARATOR) inside a JSON string, and
both are valid JSON. A generic line reader splits on those too - Node's
`readline` is the documented case - and corrupts a perfectly good record at the
first one an LLM wrote into a title. Split on `\n` alone; a trailing `\r` should
be stripped (a CRLF client is tolerated). `lca` reads its own stdin through the
one LF-only reader, and a row pins it.

**The fence.** Only `--mode rpc` installs the request-emitting prompter. Print
mode (`-p`, `--mode json`) has no channel a response could arrive on - its stdin
may be the prompt - so every question answers its denied value immediately and
**no record is emitted**; the interface installs its own prompter and answers on
its chrome, also emitting no record. A client that wants to answer drives RPC.

**Not in this contract yet.** `setTitle`, `setEditorText`, `setStatus`/
`setWidget`-shaped ambient calls and `requestRedraw` have no extension surface to
serialize: the `ui` world is a pull-model region vocabulary (`render` is asked
per frame, and an RPC client has no region surface to answer into). They land
with the dialog/ambient ladder (gh #407 §4.4), as additions to this same
record family - the `method` field is where they go, so no client rework is
needed when they do.

## The `auth` commands

`lca auth ...` manages provider credentials without opening the
interface (gh #72, pi's credential commands). `check` probes state
and prints `ready`, `not_ready`, or `invalid` — pi's words, pi's exit
table: 0, 1, or 2. `--json` writes pi's shape
(`{"status","provider","reason?","authType?"}`); `--provider` names
an extension, `--model` resolves through the first provider listing
it, and neither flag is pi's usage error (exit 2, like an
unresolvable model). A `--credentials` flag that emitted the secret
is refused outright, like the printers below.

`auth login --provider <name>` signs in: an API key resolves from
the environment inside the extension, while an OAuth flow prints its
authorization URL and reads the pasted callback from stdin (pi's
remote/headless shape; `docs/flows.md`). The IdP hosts need the same
`--allow-host` this run's turns would. `auth logout --provider <name>`
signs out through the provider's own logout.

`lca` never prints credentials: `auth print-api-key` and `auth
print-bearer-token` fail with the reason instead of the secret, because
tokens in scrollback or history would outlive the command. The
secrets law outranks parity; `--no-refresh` is likewise absent (a
check refreshes like pi's default, and the extension owns the
refresh).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | The turn completed. A session that loaded with a truncation warning still exits 0 and reports it on stderr and as a `turn-end` flag. |
| 1 | Unexpected internal error. |
| 2 | Usage error: bad flags or arguments. |
| 3 | Provider error after the retry limit (FR-CORE-6, FR-CORE-7). |
| 4 | Permission denied: an action needed approval and headless mode cannot prompt (FR-TOOL-3). For an endpoint host the environment configured and no grant covers, the message names that host and both fixes - run interactively once, or `--allow-host <host>` for this run (gh #29). |
| 5 | Turn aborted: tool timeout, iteration limit (FR-CORE-9), or a rejection from a hook or `context-transform` extension (FR-CTX-3). |
| 6 | Session error: the named session is missing, malformed, or belongs to another project. |
| 129 | The terminal went away: its pty hung up, or the process received `SIGHUP` (gh #403 gap 4). `128 + SIGHUP`, the shell's own convention for a signal death, but here it is a real exit - the session is flushed and a `session-end` is written, because the whole point is that a closed terminal is not a crash. Both directions earn the same number: they are one event. |

The class behind codes 1, 3, and 5 is taken from the **failing turn's own outcome** (gh #626): a multi-message run reports the class of the prompt that failed, never one a successful earlier prompt happened to surface (a retried request, a skipped compaction).

A run that ends non-zero still writes its session records; whatever completed before the failure is durable (FR-CONC-3). 129 is the one non-zero code that is **not** a failure: the terminal left, nothing went wrong, and the records and the clean-exit `session-end` are written exactly as on a quit. A script that treats every non-zero code as an error should treat 129 as "the terminal closed", not "the run failed".

For `auth check` the codes are pi's credential table — 0/1/2 is
ready/not_ready/invalid — not the turn rows above.
