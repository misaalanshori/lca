# Agent Client Protocol (`lca acp`)

`lca acp` runs LCA as an **Agent Client Protocol** agent subprocess for editors
(Zed, VS Code through ACP extensions): newline-delimited JSON-RPC 2.0 on
stdin/stdout, no TUI, all human-facing output through ACP messages. Diagnostics
go to stderr.

```sh
lca acp                         # serve ACP on stdio until stdin closes
lca --model zen-free acp        # CLI flags ride before the subcommand
```

This is the **Agent *Client* Protocol** (editors ↔ agents), not an
agent-to-agent protocol. The implementation lives in
`crates/lca-cli/src/acp/` as a transport over `lca-sdk`; it does not reuse the
`--mode json` or `--mode rpc` front-ends (those speak LCA's headless envelope
and `type`-keyed command loop).

## Trust flags

`--approve`, `--no-approve` and `--allow-host` apply to every session the
process opens: the editor session and the extension registry share one grant
store, so `--approve` loads the project's `AGENTS.md`, skills and `mcp.json`
without persisting anything, and `--no-approve` withholds a stored trust for
every session.

## Dependency decision (gh #1)

**Option 2: native stdio framing over newline-delimited JSON-RPC 2.0 using only
`serde_json` (already in-tree).** No third-party ACP runtime crate is added to
the closed dependency list: the transport has zero new external dependencies,
`deny.toml` is untouched, and the protocol loop keeps full control of framing,
backpressure and writer ordering. `lca-cli` gains only the internal path
dependency on `lca-sdk`; there is **no WIT/ABI change**. The upstream
`agent-client-protocol` repository was read for the v1 schema and docs; the
local Pi checkout (`~/gits/pi`) has no ACP mode or ACP documentation.

## Transport

- **Framing:** every message is one compact JSON-RPC 2.0 object followed by
  `\n` (LF only; a trailing `\r` is tolerated). A message may span several
  reads and one read may carry several messages; a JSON string containing `\n`
  is escaped, never split. Blank lines are ignored.
- **Stdout** carries protocol messages only — replies, notifications and
  agent→client requests — each flushed as one line. No logs, banners or warnings
  ever reach stdout.
- **Stderr** is free for diagnostics. A malformed line gets a JSON-RPC parse
  error (`-32700`) naming the failure; an unknown method gets `-32601`.
- **Sessions:** `session/new` creates an `lca_sdk::Session` rooted at the
  client-supplied absolute `cwd` and returns the LCA session id directly as
  the ACP session id (1:1, no translation table). `session/resume` reattaches
  an existing id via `Session::resume`; `session/list` reads the same
  `SessionStore` records `/resume` reads.

## Initialization

`initialize` negotiates `protocolVersion: 1` and echoes it. The response
advertises:

```json
{
  "protocolVersion": 1,
  "agentCapabilities": {
    "loadSession": false,
    "promptCapabilities": {"image": false, "audio": false, "embeddedContext": false},
    "mcpCapabilities": {"http": false, "sse": false},
    "sessionCapabilities": {"list": {}, "resume": {}},
    "auth": {}
  },
  "agentInfo": {"name": "lca", "title": "LCA", "version": "<crate version>"},
  "authMethods": []
}
```

An unknown major version is refused with `-32602` naming the requested and
supported versions. `authMethods` is empty: a locally spawned subprocess is
trusted like the CLI, so `auth/login`, `auth/logout`, `authenticate` and
`logout` are refused by name with `-32601`. Provider login remains in LCA's
existing login flows.

## Method surface

| ACP method | Support | Notes |
|---|---|---|
| `initialize` | yes | `protocolVersion: 1`; no auth methods. |
| `session/new` | yes | `cwd` must be an absolute directory. Empty/absent `mcpServers` accepted; non-empty `mcpServers` and `additionalDirectories` are refused by name (`lca mcp` configures MCP for the session registry). Returns `{"sessionId": "<lca id>"}`. |
| `session/prompt` | yes | `prompt` content blocks: `text` blocks are joined with a blank line; `resource_link` becomes `[name](uri)`; image/audio/resource blocks are refused by name. A prompt response resolves when the turn ends and carries the v1 `stopReason`. The first prompt waits up to 10 seconds for configured direct-exposure MCP servers; tools from servers still connecting are omitted then and appear on a later turn. |
| `session/cancel` | yes | Notification (or request). Cancels the in-flight turn through the same `CancelFlag` path as Ctrl+C, cancels pending permission requests, and the turn ends `cancelled`. A cancel while idle is a harmless no-op that emits no update. |
| `session/resume` | yes | `sessionId` + absolute `cwd`; attaches an existing LCA session without replaying history (the response is `{}`). Unknown ids are refused with `-32002` naming the id. |
| `session/list` | yes | Optional absolute `cwd` filter; when omitted lists sessions across projects. Returns `{"sessions": [{"sessionId", "cwd", "title"}]}`. Cursor pagination is refused by name. |
| `session/load` | no | `loadSession: false`; method-not-found. Use `session/resume` (no history replay). |
| `auth/login`, `auth/logout`, `authenticate`, `logout` | no | Refused by name; `authMethods` is empty. |
| `session/request_permission` | agent→client | See below. |
| `session/update` | agent→client | See the mapping table below. |
| client `fs/*`, `terminal/*` | not called | LCA uses its own built-in tools and advertises no client capability requirements. |

`session/new` and `session/resume` are refused while a turn is running; the
worker runs one turn at a time across the process (multiple sessions can be
open, prompts on a busy session are refused until cancelled/ended).

## Streamed updates (`session/update`)

| LCA `TurnEvent` | ACP `session/update` | Notes |
|---|---|---|
| accepted prompt | `user_message_chunk` | Echoed once with the joined prompt text. |
| `TextDelta` | `agent_message_chunk` | Streamed as arrives; `AssistantText` is used only if the message produced no delta, so text is never duplicated. |
| `ReasoningDelta` | `agent_thought_chunk` | Streamed as arrives. |
| `UserInjected` | `user_message_chunk` | A steer/follow-up injected at a boundary. |
| `ToolStarted` | `tool_call` | `toolCallId`, `title`, `name`, `kind`, `status: "pending"`, `rawInput`. |
| `ToolOutputChunk` | `tool_call_update` | `status: "in_progress"`, content replaced with the last 16 KiB of the output, at most every 250 ms. Earlier bytes are cut at a line boundary and a first line names how many bytes were left out; the final update carries the full result. |
| `ToolFinished` | `tool_call_update` | `status: "completed"` for `ok`, `"failed"` for error/denied/timeout; text content plus `rawOutput` when the shell result spilled or exited. |
| `Error` | omitted as an update | The error text rides `_meta.error` on the terminal idle update. |
| `TurnStarted` / `MessageStarted` / `MessageEnded` / `TurnEnded` | omitted | Turn framing; the prompt response and idle update carry the outcome. |
| `Usage` | omitted | No ACP v1 usage/cost update is emitted. |
| `RetryScheduled` / `RetryFinished` / `CompactionStarted` / `CompactionEnded` / `ExtensionEvent` | omitted | Internal lifecycle rows; no ACP v1 counterpart. |

### Stop reasons and the terminal idle update

The prompt response carries the ACP v1 `stopReason`:

| LCA `StopReason` | ACP stop reason |
|---|---|
| `Stop` | `end_turn` |
| `Length` | `max_tokens` |
| `IterationLimit` | `max_turn_requests` |
| `Cancelled` | `cancelled` |
| `Error` | `refusal` (ACP v1 has no `error` stop reason; `_meta.error` on the idle update names the failure) |

On every turn end the server also emits one terminal `session/update`:

```json
{"sessionUpdate":"state_update","state":"idle","stopReason":"end_turn"}
```

This is the issue's terminal idle update (the `state_update` shape from the ACP
v2 draft) alongside the v1 prompt response, so a client that waits on either
sees the outcome. No other v2-unstable feature is implemented.

## Permission flow

A permission question is written through the turn's one ordered stream, so it
cannot overtake the model's words or the tool call it is about (gh #738). For a
permission-gated tool call the client sees, in this order:

1. `agent_message_chunk` — the model's text before the call.
2. `tool_call`, `toolCallId: "call-1"`, `status: "pending"`.
3. `session/request_permission` with `toolCall.toolCallId: "call-1"`.
4. The client's answer.
5. `tool_call_update` with `status: "in_progress"` for an allow answer.
6. `tool_call_update` with the output, then `completed` (or `failed`).

An action that needs approval becomes an agent→client
`session/request_permission` request (never a stderr prompt):

```json
{
  "jsonrpc": "2.0",
  "id": "perm-1",
  "method": "session/request_permission",
  "params": {
    "sessionId": "…",
    "toolCall": {
      "toolCallId": "call_1",
      "title": "shell command (in /workspace)",
      "status": "pending"
    },
    "options": [
      {"optionId": "allow-once", "name": "Allow once", "kind": "allow_once"},
      {"optionId": "allow-always", "name": "Always allow this pattern", "kind": "allow_always"},
      {"optionId": "reject-once", "name": "Deny", "kind": "reject_once"}
    ]
  }
}
```

The request carries only the changed fields (`toolCallId`, `title`, `status`);
the tool call's `kind` and `rawInput` came with its `tool_call` update. A
question outside a tool call — an environment-configured provider endpoint host
that is not granted, or any capability question before a tool starts — brings
its own `tool_call` update first, with `toolCallId` equal to the permission id
(`perm-N`), `kind: "other"`, and `status: "pending"`; its answer settles that
call as `completed` or `failed`. The JSON-RPC request id stays `perm-N`.

The answer is a JSON-RPC response with
`{"result":{"outcome":{"outcome":"selected","optionId":"allow-once"}}}` or
`{"result":{"outcome":{"outcome":"cancelled"}}}`. `allow-once` maps to
`Decision::Once`, `allow-always` to `Decision::Always` (which persists the exact
action text a human "always exactly this" answer records), and `reject-once` to
`Decision::Denied` (the model sees the refusal). A JSON-RPC `error` answer or
`cancelled` outcome denies. An unknown option id or malformed outcome is
refused by name in a JSON-RPC error and the request stays pending so the client
can send a valid answer. `session/cancel` denies all pending requests; EOF
closes them too. `--yolo` / `permissions.mode = "yolo"` approves prompts
internally for this run only, recording each as `auto_once` and saving nothing,
without sending a request. Capability-engine prompts
(extension/provider calls) use the same bridge.

A question about an extension's request to a public website (gh #777) adds a
fourth option to `options`: `{"optionId":"allow_public_sites","name":"Allow
all public sites in this project","kind":"allow_always"}`. Selecting it maps
to `Decision::PublicSites(Project)`, stored for this project's `grants.json`;
there is no ACP option for "everywhere" — use `/permissions global allow
public-sites` for that. Other questions never carry the option.

## Limits / named omissions

- `session/new` accepts only an empty/absent `mcpServers` list; ACP-supplied
  servers are refused by name (configure LCA's own MCP with `lca mcp`).
- Client-side `fs/*` and `terminal/*` methods are never called.
- ACP rides the `lca-sdk` turn loop: the SDK has no compaction strategy or
  session-close hook, so compaction does not run in `lca acp` and the session
  `session-end` marker is not written on exit (append-only records are durable
  as written; `session/resume` opens the log normally).
- One turn runs at a time per process; `session/prompt` while busy and
  `session/new`/`session/resume` while a turn is active are refused, not
  queued.
- `--mode`/`--json` and `-c` are refused with `lca acp`; pass session/model
  flags before the subcommand like every other CLI subcommand.
