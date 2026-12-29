# MCP servers

LCA speaks the Model Context Protocol as a client: an external server offers
tools, resources, or both, and they appear in the session as if they were
built-in — through the same permission checks, the same hooks, and the same
transcript.

This guide covers configuration, the transports, OAuth, how the model reaches a
server's tools, the `/mcp` manager, and the `lca mcp` shell verbs. Every command,
default, and path below is taken from the code, not from a design document; where
behavior is surprising it says why.

MCP is a first-class subsystem (`crates/lca-mcp`), not an extension: it sits below
the agent loop and depends on neither `lca-core` nor `lca-cli`. See
[ADR-0047](adr/0047-mcp-first-class-subsystem.md) for why it stopped being one, and
[ADR-0045](adr/0045-mcp-extension-bridge.md) for the superseded design.

---

## Two ways to mount a server

A server reaches the model in one of two ways, and they have different owners:

- **The bridge** (the rest of this guide): `mcp.json` names the server, the host
  owns the child, and `/mcp` manages it. This is the right choice for a server
  **you** configure - a local stdio command, a remote endpoint, an OAuth login.
- **An extension** (gh #645): a first-party or third-party extension wraps one
  server and serves its tools through the extension host. The server sits behind
  the extension sandbox: the manifest declares what it may reach - `process` (the
  child) and the workspace scope for stdio, `net`/`net-local` for an endpoint -
  the install consent names the exact command or the hosts, and every reach still
  passes the ordinary permission prompt. The tools appear as that extension's
  tools in `/ext`; they are not a `/mcp` row, because the bridge does not own the
  child. Choose this when you want to **ship** a server as an installable
  artifact, or when it should run under the extension's fuel, memory and denial
  record rather than the bridge's own lifecycle.

Both transports work in both routes. An extension-mounted server speaks **stdio**
when its manifest's `programs` allowlist names a command, and **streamable HTTP**
when the user points it at an endpoint:

```sh
LCA_MCP_SERVER_URL=https://mcp.example.com/mcp \
LCA_MCP_SERVER_TOKEN=$(cat ~/.config/lca/example-token) lca
```

Those two variables are the extension's declared `env` grant, so the install
screen names them; unset means stdio, which is why an installation that sets
nothing behaves exactly as it did before. The host/endpoint grant is the
capability's, unchanged: a loopback server needs `net-local`, and a remote host is
either declared in the manifest or an ad hoc grant asked for at the call. The
refusal is the honest one, not a silent empty catalog.

**What the extension route does not do is OAuth.** That is the one place the two
routes are not symmetric: a server that answers `401` to the guest stops with
*"requires sign-in"* and two fixes (a static token, or configure it in `mcp.json`
so `/mcp` can sign in). The OAuth flow's security policy - discovery order, the
wildcard and loopback refusals, the eight-host cap, step-up scopes, the refresh
lock - lives once, in this bridge, and a guest re-deriving it would be a second
and weaker copy. Statement of the limit, not an accident: it is #645's remaining
half.

## Where the configuration lives

Two files, merged:

| File | Scope | Read when |
|---|---|---|
| `~/.lca/mcp.json` | user, every project | always |
| `<project>/.lca/mcp.json` | one project | the project is **trusted** |

The user file is the one to reach for first. The project file is read only in a
trusted folder (the same rule as every other project-level file —
[ADR-0039](adr/0039-folder-trust-and-rules.md)), because a cloned repository that
could configure a command server would be a repository that runs code on open.

In a trusted project, a **user-level** entry that the project file also names is
overridden, not replaced: the project file writes *knobs only* — `enabled`,
`exposure`, `toolExposure`, `description` — while the command, URL, and
credentials stay where the user put them. So a project can say "`github` is
`hidden` here" without a copy of your token appearing in the repository.

```json
{
  "mcpServers": {
    "github": { "enabled": false }
  }
}
```

Server names hold letters, digits, `_`, and `-`. Two names that normalize to the
same namespace (`my-server` and `my_server` both become `mcp__my_server`) are a
conflict: the first loads, the second is skipped with a warning naming both. A
skipped entry never blocks the rest.

---

## stdio servers

A server that runs as a child process. LCA speaks JSON-RPC over its stdin and
stdout.

```json
{
  "mcpServers": {
    "echo": {
      "command": "python3",
      "args": ["/path/to/echo-mcp-server.py"],
      "env": { "API_KEY": "${GITHUB_TOKEN}", "LOG_LEVEL": "warn" },
      "cwd": "~/projects/thing",
      "description": "Echoes text back"
    }
  }
}
```

| Key | Meaning |
|---|---|
| `command` | One executable. Never a shell string — there is no shell in the path. |
| `args` | Arguments, `{NAME}` expansion applied. |
| `env` | Variables overlaid on the inherited environment. `${NAME}` expands; a name that is not set is an error naming that variable. |
| `cwd` | A directory. A leading `~` expands to your home; anything else resolves against the session's working directory. Omitted means the session's working directory. |
| `description` | One line for the system prompt, so the model knows what the server is for without a tool call. |
| `timeout` | HTTP only; ignored here. A stdio handshake is bounded by `lca mcp list`'s own window instead — 60 s, matching the HTTP default — because a slow-to-start interpreter is healthy, not dead (gh #582). |

`env` and `args` both expand `${NAME}` against **LCA's own environment**, which is
what makes a server's credential a variable rather than a literal in a file. Two
consequences worth knowing:

- A value that begins with `!` is **refused**, not executed. Pi runs `!command` in
  a config value; LCA does not, because executing configuration content is a trust
  hole — anyone who can write `mcp.json` would gain command execution. The entry is
  skipped with a message saying so. Use an environment variable instead.
- Nothing is expanded at install or edit time; it is expanded when the entry is
  loaded, so changing a variable takes effect on the next session.

**Every spawn is a permission prompt.** A stdio server is a program on your
machine, so LCA asks before running it, showing the executable, its arguments, and
the resolved working directory. It respects folder trust, your allow/deny rules,
pre-approvals in the grant store, and `--yolo`, and it records the decision like
any other command. Holding `mcp` in a config file is not itself permission to run
anything.

**One slow call costs one call, never the server** (gh #632). A session keeps one
reader per server and a table of the requests waiting for a reply, matched by id
and nothing else. A server may interleave notifications with replies, answer two
requests out of order, or send a reply nobody is waiting for — the answer to a
call that already gave up; each reply reaches its own caller, and a stray one is
dropped. A request that is never answered fails with its method, its id, and the
time it waited (60 s; `timeout` is HTTP-only and does not change it), and the
**next** call on that server works. The old behaviour held the session for the
whole exchange, so one unanswered call wedged every later one for the rest of the
session. A line that is not JSON-RPC at all — a server printing a banner on
stdout — is skipped rather than read as a reply.

If the child dies during the handshake, the failure carries **the tail of its
stderr** — the last 2,000 bytes, on one line. That is usually where the server
explains itself: a Python traceback, a missing token, a bad config. It shows up in
`/mcp`'s detail screen and in `lca mcp list`.

Shutdown closes stdin, then sends `SIGTERM` to the process group, then `SIGKILL`
if the child has not exited. The whole group goes, so a server that spawned
children of its own does not leak them.

---

## HTTP servers

A remote server reached over streamable HTTP.

```json
{
  "mcpServers": {
    "sentry": {
      "url": "https://mcp.sentry.dev/mcp",
      "headers": { "X-Client": "lca" },
      "timeout": 30,
      "oauth": { "scope": "org:read" }
    }
  }
}
```

| Key | Meaning |
|---|---|
| `url` | The endpoint. |
| `headers` | Extra headers. Setting an `Authorization` header **disables OAuth** for that server — a static credential is an explicit choice. |
| `timeout` | Per-request seconds, default 60, capped at 600. |
| `oauth` | See below. Omit for a server that needs no sign-in. |

`type` may be `stdio`, `http`, or `streamable-http`. The legacy `sse` transport is
refused by name rather than silently mis-parsed.

Retries are deliberately narrow. A transient failure — `408`, `429`, or a `5xx`
other than `501` — is retried at 250 ms and then 1 s, giving three attempts in
total, on **idempotent reads only**: `initialize`, `server/discover`, `tools/list`,
`resources/list`, `resources/templates/list`, and `resources/read`. A `tools/call` gets exactly one
attempt, because the server may already have performed the side effect and a retry
would perform it twice.

A `401` is not a retry: the token is refreshed once and the request re-sent; a
second `401` is reported with its step-up scopes, which is what moves the server to
`needs-auth`.

A `404` on a request that carried a session id means the server forgot the
session (it expired, or the server restarted). LCA drops the dead id, runs the
handshake once, and replays the request; a **second** `404` in the same call is
reported as an error instead of retried again, so a server that keeps refusing
does not spin. The rule covers the handshake's own `notifications/initialized`
post too, and a notification is never sent into a session the server has already
forgotten.

**A stream that stays open does not stall the call** (gh #632). A
streamable-HTTP server may answer in one `text/event-stream` frame and then hold
the stream open for further events. LCA reads the stream incrementally and stops
at the frame carrying its own request id, so the answer arrives when it was sent
rather than when the connection closes, and a frame split across reads is
reassembled by the same parser the provider kits use. A `401` answering a
notification refreshes the grant once — like a request's — and replays it, instead
of failing the handshake.

---

## OAuth

Most remote servers authenticate with OAuth 2.1. LCA handles the discovery and the
flow; you handle the browser.

```json
{
  "mcpServers": {
    "sentry": {
      "url": "https://mcp.sentry.dev/mcp",
      "oauth": {
        "client_name": "lca",
        "scope": "org:read project:read",
        "client_id": "pre-registered-id",
        "client_secret": "${SENTRY_OAUTH_SECRET}",
        "authServerMetadataUrl": "https://sentry.io/.well-known/oauth-authorization-server"
      }
    }
  }
}
```

Every key is optional:

| Key | Meaning |
|---|---|
| `client_name` | Name sent when registering dynamically. Default `lca`. |
| `scope` | Space-separated scopes to request. A 401's own `scope` merges in (step-up adds, never drops). |
| `auth_server_metadata_url` (also `authServerMetadataUrl`) | Reads this metadata document first, ahead of the challenge pointer and the origin fallback. |
| `client_id` / `client_secret` | A pre-registered client; skips dynamic registration. |

### The flow

1. LCA requests the server. A `401` is a state, not an error: it marks the server
   `needs-auth` and captures the `WWW-Authenticate` challenge — including
   `resource_metadata`, `scope`, and `error`. The challenge is what points at an
   authorization server that is **not** the MCP server's own host.
2. On sign-in, LCA discovers the authorization server, in this order:
   1. the configured `authServerMetadataUrl`, when you set one;
   2. the challenge's `resource_metadata` pointer (RFC 9728), when the server
      supplied one;
   3. otherwise the MCP server's **own origin** as its own issuer, asking it for
      `/.well-known/oauth-authorization-server` (RFC 8414).

   The third step is the last resort, and it is what a server with no RFC 9728
   document and no configuration falls back to. It then registers a client
   (RFC 7591) unless one is configured, and opens the authorization URL in your
   browser.
3. It waits on a loopback listener for the redirect. **On a remote machine the
   loopback can never fire**, so `/mcp`'s sign-in screen shows the authorization URL
   and a field for the redirect the browser you actually used lands on: paste it and
   press `Enter` to finish — the SSH case. The pasted URL carries a one-time code and
   is never echoed into the transcript or written to a log. `lca mcp login` prints the
   same URL and waits on the loopback, so it wants a browser on the same machine; on a
   headless box, sign in through `/mcp` (or forward the port).
4. The code is exchanged (PKCE S256), the tokens are stored in the `mcp` credential
   namespace (`~/.lca/credentials/`, owner-only), and the server reconnects.

### An authorization server on another host

This is the common corporate case — Auth0, Okta, Sentry, an internal IdP — and it
is the one place MCP reaches a host you did not configure. The rule:

- Three sources may name a host: the MCP server's own base URL, a host you
  **configured** (`authServerMetadataUrl` — configuration *is* the consent), and
  hosts **discovered** from the metadata.
- A discovered host is admitted **for the sign-in flow only**: it is dropped when
  the flow ends, never written to `grants.json`, and never visible to ordinary tool
  traffic. A `tools/call`-time request to that host is denied exactly as before.
- Discovered endpoints are validated before anything is sent: `https://`
  anywhere, or plain `http://` on loopback only (RFC 8252, and how a local
  developer IdP is reached). A discovered `http://` endpoint on any other host is
  refused with the URL and the rule in the message.
- The metadata document is treated as **untrusted input**, because it is the word
  of the server you are signing into. Three refusals follow from that, each
  reported rather than silently narrowed:
  - a **wildcard** authorization server (`https://*.example.com`) is refused — a
    sign-in goes to a host the document states exactly (gh #290);
  - a **loopback** authorization server is refused *when the MCP server is not
    itself loopback*. That is the machine talking to itself on a remote server's
    instruction, which is `net-local`'s business and needs its own consent. A
    local MCP server naming a local IdP is the ordinary development case and is
    allowed;
  - one sign-in may reach at most **8** distinct hosts. A document listing more
    is refused outright rather than truncated, so a listing spree shows up as an
    error instead of a mysteriously failing request later.

The sign-in screen names the outside host — `via <server>: authorization host
<host>` — so you see where the credential is about to go before it goes there.

### The challenge is consumed, not kept

A `resource_metadata` pointer is the server telling you *now* where its
authorization server is, so LCA reads it once. The persisted challenge — the
pointer, the `scope`, the whole `WWW-Authenticate` — is deleted when the sign-in
attempt finishes, **whether it succeeded or failed**. A pointer left behind after a
refusal would steer the next attempt without the server having said anything, and
the pointer is attacker-influenced by construction, so remembering it forever is a
standing instruction from whoever sent the first `401`. A step-up `scope` rides the
same lifecycle.

### Tokens expire

Two LCA processes that share a login renew it once: the one that renews leaves
a claim beside the token, and the other waits for the result. A stored token set is refreshed proactively and reactively. A refresh token is
kept when the server does not send a new one. If the token server cannot be
reached, the current token is used while it is valid (one early attempt is tried
per token); an expired token that cannot be renewed fails with what to do and
keeps the login. A refresh that the server rejects outright (`400
invalid_grant`, `401`, `403`) clears the login, unless another LCA process has
renewed it meanwhile, which sends the server back to `needs-auth` rather than
looping. Error messages carry the parsed error code and description only, never
the raw reply body.

---

## How the model reaches a server's tools

Every tool is namespaced `mcp__<server>__<tool>`, with any character outside
`[A-Za-z0-9_]` replaced by `_`. A server's tool list is read to the end, at most
50 pages, and `/mcp` says when one was cut (a repeated page marker or the page
cap). Two tools on one server that sanitize to the same
name (`do.thing` and `do_thing`), or a name over 64 characters, get a deterministic
8-character hash suffix derived from the server and tool names — so both stay
callable and the suffix is stable across restarts.

**Exposure** decides how much of the model's context a server costs:

| Exposure | What happens | When to use it |
|---|---|---|
| `codemode` | **Default.** The tools are not declared to the model. The server appears in the prompt as one line, and the model reaches its tools through the codemode tool surface. | Most servers. It is the cheapest option that still works. |
| `deferred` | Not declared. The model finds them with `tool_search`, then calls them directly for the rest of the session. | A large server you use occasionally. |
| `direct` | Declared to the model exactly like a built-in tool. | A server you use constantly, whose tool list is small. |
| `hidden` | Registered but unreachable — no declaration, no call path. | Temporarily silencing a server without deleting its config. |

`toolExposure` overrides exposure per tool, with exact names first and then
patterns in order:

```json
{
  "mcpServers": {
    "big": {
      "exposure": "codemode",
      "toolExposure": { "search_*": "direct", "dangerous_delete": "hidden" }
    }
  }
}
```

`*` matches any run of characters. An exact name always wins over a pattern.

`enabled: false` is stronger than any exposure: the server is not connected at
all, so nothing spawns and nothing waits.

**A call never holds the server table, and never blocks the runtime** (gh #554).
The table is read to resolve a call — which server owns the tool, and a handle to
that server's session — and released before anything is sent. The per-server
session is what serialises one JSON-RPC exchange at a time, so two calls to *one*
server still queue behind each other (that is the protocol's own rule: response
ids are matched to requests), while a call to another server does not wait at all.
The work itself runs on the blocking pool rather than on the thread that awaits
it, so a 60-second `tools/call` costs one blocking thread and nothing else: the
`/mcp` screen, the status line, a settings change and a cancel all stay
responsive. A retry backoff is slept in short slices, so a cancel is observed
within the cancellation budget instead of after the delay.

**Esc stops a running call** (gh #730). A cancel tells LCA's bridge to release
the waiting call at once; on stdio and on a legacy HTTP server the transport also
sends the server a `notifications/cancelled` notice naming the request id (except
for `initialize`), carrying the same session id and token headers. On HTTP in the
2026-07-28 era there is no notice: closing the connection **is** the cancel. The server
process keeps running, other calls stay usable, a late answer is dropped, and
the tool result the model sees is `cancelled by the user` rather than an
extension error. A server that ignores the notice may still finish its work;
the protocol allows that, and the documentation says so rather than claiming
the work is undone.

### The prompt section

Enabled servers whose exposure is not `direct` (and not `hidden`) get one line each
in the system prompt saying how to reach them, plus their `description` when one is
set. That is the whole surface: `direct` servers do not need a line because their
tools are already declared, and `hidden` and disabled servers have nothing to say.

---

## Resources

A server that offers resources gets three tools, registered whenever a connected
server offers any:

| Tool | What it does |
|---|---|
| `list_mcp_resources` | Lists resources as JSON. With a `server`, one page; without, the first page of every server. `cursor` continues a page. |
| `list_mcp_resource_templates` | Lists URI templates. With a `server`, one server's; without, every server's. |
| `read_mcp_resource` | Reads one resource by URI. |

They register at the **widest** exposure among the servers offering resources, so a
single `direct` server's presence is not lost because a `codemode` server also
offers resources. A server exposed as `hidden` contributes no resources.

Binary resources are staged into the per-session owner-only temp directory and
handed to the model as an attachment, the same path an image from a built-in tool
takes.

MCP App UI resources (`ui://` URIs and anything with `profile=mcp-app`) and icons
are filtered out: they are for a host that renders MCP apps, which this one is not.

---

## Protocol versions

LCA speaks two MCP revision eras (gh #767): **legacy** is 2025-11-25 and older
(the `initialize` handshake) and **modern** is 2026-07-28 (no session, no
handshake). The bridge checks the handshake first on both transports and only
probes with `server/discover` when the server refuses it:

| Answer to `initialize` | Next |
|---|---|
| a result | legacy, as today |
| a JSON-RPC error, or HTTP 400, 404 or 405 | send `server/discover` |
| 401 | needs sign-in, as today (the connection restarts from the top after sign-in) |
| 408, 429, 5xx, another status, no answer, a closed pipe, a permission refusal | today's error; no `server/discover` |

A modern server gets the three `_meta` keys on every request
(`io.modelcontextprotocol/protocolVersion`, `clientInfo` and
`clientCapabilities`), matching `MCP-Protocol-Version` and `Mcp-Method` HTTP
headers, `Mcp-Name` on `tools/call` and `resources/read`, and no
`Mcp-Session-Id`. A tool argument the server marks with `x-mcp-header` is
repeated in an `Mcp-Param-*` header (encoded as the specification says), which
proxies can read. A modern `resultType` of `input_required` with an empty
`inputRequests` repeats the call with the server's `requestState`; a question
with methods LCA cannot answer ends the call with an error naming them; an
unknown result type is an error too. A header/body mismatch (`-32020`) reads the
tool schemas once more and retries the call once.

**What is remembered.** The era lives in the session object: for the life of the
process on stdio, until reconnect on HTTP. Nothing is written to disk or to
`mcp.json`, and there is no setting. `/mcp reconnect` and a restart detect again.
A hosted server that changes era while LCA runs is opened again on the next
request, which is replayed once in the new era. A modern stdio server can be
started twice while connecting (once more when it refuses `initialize` and
exits). The `/mcp` detail screen and `lca mcp list` name the connected version.
Sign-in checks the callback's `iss` against the metadata issuer before using the
code, and registers as a native application.

## The `/mcp` manager

Type `/mcp` in the interactive interface and the manager opens. Three screens.

### The server list

Sorted by what needs your attention, not by config order:

`needs-auth` → `failed` → `disconnected` → `connecting` → `connected` → `disabled`

Alphabetical within each group, so the order is stable between opens. Each row is
`<name> — <state> · <exposure> · <scope>`, where scope is `user`, `project`, or
`user, project override`. Configuration errors appear above the list, because a
warning is usually the reason a server you configured is missing from it.

`Enter` opens one server. `Esc` closes.

### A server's detail

The state, the command line or URL, the file that defines it, the project override
path when one exists, the effective exposure (with the configured one beside it
when they differ), and — the reason this screen exists — **the failure and the
tail of the server's stderr**. A traceback is split back into readable lines and
bounded to 12 rows with a marker saying how many earlier lines were omitted, so a
server in a retry loop cannot scroll the actions away.

The actions depend on the server's state, and an action that would do nothing is
absent rather than greyed:

| Action | When |
|---|---|
| `Sign in` | the server needs a sign-in |
| `Tools (N)` | the server is connected |
| `Reconnect` | always — the safe way to pick up a config change or a crashed child |
| `Sign out` | connected, with OAuth configured |
| `Exposure: <level>` | always — opens the picker |
| `Enable` / `Disable` | always |
| `Enable in this project` | a user-level server in a trusted project |
| `Back` | always |

`Enter` runs the highlighted action, `Esc` goes back to the list with the cursor
still on this server.

### The tool inspector

`Tools` lists every tool the server offers, its **effective** exposure (after the
server default and any per-tool override), and its description wrapped beneath.
This is the only place a per-tool override is visible.

### The exposure picker

Four levels, `●` on the one currently effective. `Enter` applies and persists:
writing to the file that defines the entry, or, for a user-level server in a
trusted project, writing a project override. The picker opens on the effective
value, and the header refreshes so you see the new one rather than the one the
screen opened with.

### The sign-in screen

The authorization URL, unwrapped, ready to read or copy — because you may be about
to open it in a browser on another machine. Below it, a field for the redirect URL
that browser lands on: paste it and press `Enter` to finish a flow whose loopback
callback could not fire. `Esc` cancels, which stops the listener immediately rather
than abandoning it to its timeout.

While the manager is open, background connections keep landing: a server that
finishes connecting updates its row, and the cursor stays on the server it was on —
by name, not by position, so a rename in the sort order does not move your
selection.

---

## The direct verbs

The manager is an addition, not a replacement. These keep working, from the prompt
or a script:

```
/mcp                                               the manager
/mcp list                                          the manager
/mcp reconnect [server]                            reconnect one server, or all
/mcp enable <server>                               switch on
/mcp disable <server>                              switch off
/mcp exposure <server> [direct|codemode|deferred|hidden]
                                                   set exposure; omit the level to cycle
/mcp login <server>                                start a browser sign-in
/mcp logout <server>                               forget stored tokens
```

Each answers with a one-line notice and nothing else, which is what makes them
usable from a recorded session or a scripted pane.

---

## The `lca mcp` shell verbs

For configuration and CI, without opening the interface.

```sh
lca mcp add <server> [options] -- <command> [args...]
lca mcp add <server> [options] --url <url>
lca mcp remove <server> [-l|--local]
lca mcp list [--json]
lca mcp login <server> [--timeout <seconds>]
lca mcp logout <server>
```

### `add`

Writes to the user file, or the project file with `-l`. Adding a **user-level**
server from an untrusted project prints a note that the project file is ignored
until the folder is trusted.

| Flag | Applies to |
|---|---|
| `-l`, `--local` | both — write `<project>/.lca/mcp.json` |
| `--url <url>` | HTTP. Mutually exclusive with `-- <command>`. |
| `--env KEY=VALUE` (repeatable) | stdio |
| `--cwd <dir>` | stdio |
| `--header KEY=VALUE` (repeatable) | HTTP |
| `--bearer-token-env-var NAME` | HTTP — sets `Authorization: Bearer ${NAME}` |
| `--oauth-client-id`, `--oauth-client-secret`, `--oauth-client-name` | HTTP |
| `--oauth-callback-port <port>` | HTTP |
| `--exposure <mode>` | both |
| `--description <text>` | both |

A secret given with `--oauth-client-secret` is stored in the credential namespace,
**not** in `mcp.json`, because the credential store is where a secret belongs and
`mcp.json` is a configuration file you are expected to edit and diff. Note that
`mcp.json` does hold secrets when you put them there yourself — a server's `env`
and `headers` carry tokens — so it is written **owner-only (`0600`)** and
**atomically**: a temp file beside it, restricted before it is published, then
renamed over the target. An interrupted write leaves the previous file intact
rather than truncating your server configs and credentials. On Windows the file
gets the same owner-only ACL the credential store applies.

### `list`

Connects every enabled server and reports its state, tool count, and any error. A server
that is still handshaking when the window closes is reported `connecting` with the window
named, and the command exits 1 — a *turn* would have answered by then, so a script should
know.

That window is **60 seconds**, not the 10-second first-turn startup budget it used to
borrow (gh #582). Measured on the failure that opened the issue: a child that answers at
11 s was reported `connecting`, exited 1, and never connected on any later run, because
the budget expired before the handshake it was waiting for could finish. 60 s is the
handshake's own default — the same number the HTTP transport uses and pi's
`DEFAULT_TIMEOUT_SECONDS` — so a cold Windows interpreter start is no longer mistaken for
a dead server.

### `remove`

Removes the server from the target file. If it is not in the requested scope but
*is* in the other one, the message says so and the exit code is `1`, so a typo in
`--local` does not look like success.

### `list`

Connects to every enabled server **in parallel**, collects state, tool names,
per-tool overrides, resource availability, and errors (with the stderr tail), then
closes the connections. Those connections live for exactly one invocation.

Exits `0` when every enabled server connected, `1` when any config error exists or
any enabled server did not. `--json` prints the same report as JSON.

The columns mean different things, and each is read from the side that knows it (gh #586):

- **The tool count is the server's listing**, `hidden` included. A server whose
  exposure is `hidden` still has its tools; they are simply not offered to the model.
  Counting only the registered ones made such a server read `connected, 0 tools` while
  the server had one, and the same word ("tools") then meant two different numbers in
  two surfaces.
- **The `[exposure]` annotation is the tool's effective exposure**, printed only when it
  differs from the server's own exposure — an inheriting tool prints nothing, which is
  `pi`'s rule (only an override is worth a word). It comes from the connection, never from
  the config rule map: a rule is keyed by the server's spelling, the row prints the
  qualified name, and looking one up in the other is how the annotation went missing
  entirely.
- **`--json`'s `tool_exposure` is the overrides** that differ from the server default,
  keyed by the **server's** own tool name (`{"probe": "deferred"}`), because that is the
  shape `pi`'s JSON carries and what a script consuming it expects. It is not the
  annotation's lookup table; the two answer different questions.

`resources` (the `  offers resources` line in the text form) is the **server's own
answer in its handshake** — the capability that also gates the `list_mcp_resources`
trio for a server whose exposure lets resources through — not something inferred from
the entry. `false` on a server that is not connected therefore means *it was never
asked*, not *it said no*: only a connected row can report `false` as a denial (gh #585).

### `login` / `logout`

`login` performs the same flow the `/mcp` screen does, from the shell: it captures
the 401 challenge, discovers, prints the authorization URL as soon as the flow
publishes it, opens the browser, waits for the loopback redirect, exchanges, and
prints the tool count. It has no paste field — that is `/mcp`'s screen — so it wants a
browser on the same machine. `--timeout` bounds the whole flow.

`logout` deletes the stored credentials for one server.

None of these verbs are gated by `--no-mcp` or the enablement record: a user
debugging a disabled setup needs `list` and `login` to work.

---

## Disabling MCP

Three ways, in increasing persistence:

| How | Scope |
|---|---|
| `--no-mcp` on the command line | one run. Nothing is written. |
| `enabled: false` on a server | that server, until you change it |
| `/ext` or the grant store's `mcp` enablement | the subsystem, this project |

All three are checked **before** any connection is attempted, so a disabled server
does not spawn, does not connect, and does not hold up the turn.

That ordering is the whole contract, and it is enforced at two levels (gh #266).
The decision is read once, early, and **the entries are marked disabled before the
manager is constructed** — so a disabled server cannot reach the code that spawns
it, rather than being filtered afterwards. `/mcp` still lists it (as `disabled`),
because knowing what is configured and switched off is the point of the list.

Anything registered into a **live** registry after startup — the compaction
strategy, on every `/reload` — goes through `registry::register_gated`, which
registers and then applies the enablement decision to that one name. The order
matters because there is no later sweep to rely on: registering first and sweeping
later is exactly how a disabled extension came back to life after a reload. A
disabled extension is inert, not deleted, so re-enabling it takes effect on the
next launch without re-installing anything.

## Startup and the first turn

Server connections run on background workers. `registry::assemble` returns
immediately, so a slow or unreachable server cannot delay the interface (NFR-3's
150 ms cold-start budget). On the **first turn**, LCA waits up to 10 seconds for
enabled servers whose tools are `direct`, because those tools are declared to the
model and a missing declaration would change the answer. `codemode`, `deferred`,
and resource tools are waited for on demand instead. After the first turn, nothing
waits.

While a server is still connecting, `/mcp` says `connecting` rather than guessing:
reporting "failed" for a server that simply has not answered yet would be a lie
that costs a debugging session.

**`/reload` stops and starts every MCP server** (gh #736): the old servers are
shut down and their processes exit before the new ones start, and a tool call
running on an old server ends (cancelled if the turn cancel reaches it). A
failed reload restarts the old set, and an HTTP server reconnects with its
stored token without signing in again.

**A row's state carries its session, and a reconnect has a generation** (gh #632).
The state is one value - `disabled`, `connecting`, `connected`, `failed`,
`needs-auth` - and "connected" holds the live session *inside* it, so a row cannot
be connected and session-less at the same time. A `reconnect` mints a generation;
each background worker carries the one it started under, and a landing is installed
only when its generation is the row's current one. A worker from before a `/mcp
logout` or an exposure change is therefore dropped - with its child process killed -
instead of resurrecting the session it was built for, and the correct worker arriving
second is not mistaken for a duplicate. The old row set's sessions are shut down and
the new placeholders installed under one lock, so a reader sees either the old row or
the new `connecting` one, never a row whose session is gone. A handshake that fails
at any step (`initialize`, `tools/list`, the qualification pass) kills the child it
spawned, so a server that refuses the handshake leaves no process behind.

**A session that stops answering moves its row out of `connected`** (gh #632). A
child that crashes mid-call, or an HTTP endpoint that answers `401` to a call,
changes what the row *is*: it becomes `failed` (with the session's own terminal
text) or `needs-auth` (with the scopes the challenge named), and the tools it
offered stop being declared. Before this, the row kept saying `connected` until
the next restart, and every call against it failed. A **timeout** is deliberately
different - it costs only the call that timed out, and the row stays `connected`,
because a slow server is not a broken one. And a server you disable while a call
is already resolved no longer receives it: the call fails with *"the MCP server
was disabled; the call was not sent"* rather than reaching a server you just
switched off. A reconnect settles **on its own**: the table's version moves when a
row lands or fails, and the interface re-reads `/mcp` and repaints on that change,
so a landing is never left showing `connecting` until you happen to press a key.

**A server that lands after the first request is still declared** (gh #584). The
bridge is registered before any connection exists, and a server may connect long
after that — on a slow machine, or after a `/mcp` reconnect or exposure change. The
registry keeps the tool list it planned from the bridge's own **version** and
re-plans that handle when the version moves, so the next request declares the new
tools and a call reaches its server. Two rules make this safe: a re-plan runs the
same name checks registration does (a late tool never takes a built-in's name or an
earlier extension's, and the loss is reported as a collision), and a settled set is
never re-read, so the request's tools stay byte-identical from turn to turn and the
prompt cache is not busted. A late **removal** — a server that goes away, a
reconnect that drops tools, a shutdown — un-declares them the same way.

A re-plan is a **transition, not an append** (gh #622): the plan replaces that
handle's own previous collision reports instead of adding a second copy of them, so
a server that loses a name reports it once rather than once per reconnect; the
watermark is written at registration, so a handle that was just planned is not
re-planned by the first read; and a re-plan that changes which tools can run bumps
the active-set revision, which is what makes the turn write a `tool-set-change`
record before its next request. Enabling or disabling an extension that owns tools
is the same kind of change, and records the same way.

---

## Where things are

| Path | What |
|---|---|
| `~/.lca/mcp.json` | user configuration — written **owner-only (`0600`)** and **atomically**; see below |
| `<project>/.lca/mcp.json` | project configuration and overrides (trusted folders only) |
| `~/.lca/credentials/` | OAuth tokens, owner-only, `mcp` namespace |
| `~/.lca/logs/lca.log` | the agent's own diagnostics (not per-server) |

**Both `mcp.json` files are written atomically and owner-only.** They carry a
server's `env` and `headers` by design, so the process umask must not decide who
can read them: the write goes to a temp file beside the target, is restricted
(`0600` on Unix, an owner-only ACL on Windows — the same call the credential store
uses), and is then renamed over the target. An interrupted write therefore leaves
the **previous file intact** rather than truncating your server configs and
tokens, and there is no moment at which the file is world-readable.

## What is not here

Worth stating, because a guide that only lists what works is a guide that makes
you debug the rest:

- **Servers can call back only for `ping`.** LCA answers a ping with an empty
  result, and every other server request (`sampling/createMessage`, `roots/list`,
  `elicitation/create`) is refused with JSON-RPC `-32601` method not found.
  `roots` and `sampling` are not advertised, so a conforming server will not ask;
  a server that requires them will not work.
- **`notifications/tools/list_changed` does not re-list automatically.**
  The notification is tolerated (it does not desync the stream) but the tool list
  is read at connect time, so a server that changes its tools mid-session needs a
  `Reconnect`. LCA opens no `subscriptions/listen` stream either; a modern server
  only sends list changes there.
- **`notifications/message` is tolerated, not surfaced.** A server's log
  notifications are read past so they cannot desync the stream, but they are
  neither displayed nor written to a file. A server that reports its problems only
  through `notifications/message` will look silent; its stderr tail is the better
  diagnostic.
- **Version negotiation is described under [Protocol versions](#protocol-versions).**
  A modern server's question (`input_required` with `inputRequests`) ends the
  call with an error naming the methods, because LCA announces no elicitation,
  sampling or roots capability.
- **The legacy `sse` transport** is refused by name.
- **`!command` values** are refused by design (see above).

### Prompts are not surfaced, on purpose

An MCP prompt is a server-authored message template a client can list and fetch,
separately from the server's tools. LCA does not list or invoke them, and the
client does not advertise a `prompts` capability, so a conforming server will not
offer them; a server that sends `notifications/prompts/list_changed` anyway is
ignored. This is pi's shape - its client never calls `prompts/list` or
`prompts/get` - and the omission is deliberate, not a missing feature.

- Use the server's **tools**: they carry a schema, a result and the permission
  path. If you want a prompt's text, copy it into a skill or a command, which the
  agent already loads and the model already sees.
- Revisit this only for a real user request whose shape fits (a prompt that maps
  onto a command, say), not because the specification contains the capability.

## See also

- [`docs/capabilities.md`](capabilities.md) — the capability model an extension
  holds; MCP servers are a built-in backend rather than an extension.
- [`docs/extension-authoring.md`](extension-authoring.md) — the extension path.
- [`docs/flows.md`](flows.md) — installed-extension lifecycle and consent.
- [`docs/threat-model.md`](threat-model.md) — what the permission model stops.
