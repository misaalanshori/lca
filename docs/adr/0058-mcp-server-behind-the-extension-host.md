# ADR-0058: An MCP server can run behind the extension host

Status: accepted. Annotates ADR-0047; does not reopen it.

Date: 2026-12-09.

## Context

ADR-0047 made MCP a first-class internal subsystem: the `lca-mcp` bridge owns
the client, the child lifecycle, the `/mcp` surface, and the capability grants a
server runs under. That remains the right shape for a server the **user**
configures in `mcp.json`.

gh #645 names the other case: an extension that wants to **ship** an MCP server
- as an installable artifact, with the server behind the extension sandbox
rather than behind the bridge. There the extension host already provides the
machinery the bridge would have to grow again: a manifest that declares
`process`/`net`, an import boundary that enforces it, recorded denials, fuel and
memory limits, and the `/ext` install/enable/consent surface that names the
grant. The trigger is real (a first-party or third-party extension shipping a
server), so building it is a feature rather than a second bridge.

## Decision

Phase 1 ships `extensions/mcp-server`, a first-party guest that wraps one
external MCP server over **stdio** and serves its tools through the
`tool-catalog` world.

- **Guest-side, not host-side.** The guest speaks newline-delimited JSON-RPC over
  the host's `process` pipes (`initialize`, `tools/list`, `tools/call`), using
  the bridge's own client rules: replies are matched by id, a notification or an
  unknown id is dropped, a never-answered request ends with a named timeout, and
  EOF is a failure. The server is a child the guest spawns; nothing about it is
  visible to the bridge or to `/mcp`.
- **The capability boundary is the manifest's.** The extension declares
  `process` (the child), the workspace scope its command runs in, and - when it
  needs one - `net`. The host provides every import in a denied state and raises
  only the declared ones; a refused spawn is recorded exactly like any other
  extension denial. The manifest's `[capabilities.process] programs` allowlist
  names the command the install consent shows, and the host refuses a spawn of
  any other program at the import boundary.
- **The ABI gains a bounded read.** `lca:host/process` gains
  `read-stdout-until(handle, max, timeout-ms)`: an added host-import function is
  additive for old artifacts, and a client of a server that may never answer
  needs a wait that ends with a name instead of hanging the turn. `read-stdout`
  keeps its blocking contract.
- **The single-tool world is the wrong shape.** An MCP server has a suite, so the
  guest exports `tool-catalog` (`get-tools`/`run-tool`), the same world the
  bridge's suites and `conformance` already use. The brief's "tool world" is
  this world in the shape the ABI actually has.
- **HTTP, OAuth, and `/mcp` visibility are phase 2.** A server mounted this way
  appears as the extension's tools in `/ext`, not as a `/mcp` row. Whether an
  extension-mounted server should also appear in `/mcp` is a later decision, and
  phase 1 deliberately proves the architecture over the transport that needs no
  network capability and whose consent is the most legible: it runs this
  command.

## Alternatives considered

**Reuse `McpBridge` inside the guest.** The bridge is native `lca-mcp` code; a
WASM guest cannot link it, and handing a guest the bridge's host-side lifecycle
would give it a second, un-audited path around the import boundary. Rejected.

**Let the extension host spawn the server for the guest** (a host-side `mcp`
capability). That is the bridge with a different name: the host would own the
child, the prompts and the tools, and the extension would only be a manifest.
Rejected; the point of the extension route is that the guest's declared
capabilities are the boundary.

**Start with streamable HTTP.** It needs `net`/`net-local` consents, OAuth, and
session-id expiry on day one; the stdio transport needs no network at all and
proves the tool-catalog mapping, the process boundary, and the consent screen.
Rejected for phase 1, not for the product.

**Put the server in `/mcp` as well.** A server the bridge does not own cannot be
reconnected, signed in, or toggled by `/mcp` without a second ownership path.
Phase 2 can add a read-only projection if a user request needs it; phase 1 keeps
one owner per server, and here the owner is the extension.

## Consequences

- An extension can ship an MCP server as an artifact; its tools are the
  extension's tools, and disabling the extension disables them.
- The install consent names the exact command (`programs`) and the workspace
  scope; the per-spawn prompt remains for every command, as `process` always
  has.
- `read-stdout-until` is an additive ABI member on the open 0.7 line; committed
  components keep loading unchanged, and the in-tree `mcp-server` guest calls
  it.
- Phase 2 must carry streamable HTTP (with the capability mapping and
  `Mcp-Session-Id` expiry), the shared OAuth kit, and the `/mcp`-versus-`/ext`
  visibility decision. It must not grow a second host-side ownership path.

---

## Addendum 2026-12-09: the streamable-HTTP mount, and who owns a server

Phase 2 landed. The status stays accepted: this annotates the decision, it does
not reopen it.

### The transport

The `mcp-server` guest now speaks **streamable HTTP** as well as stdio, chosen by
its declared environment rather than by two code paths:

- `LCA_MCP_SERVER_URL` present → HTTP. `LCA_MCP_SERVER_TOKEN` (optional) rides as
  `Authorization: Bearer`. Absent → stdio, exactly as phase 1, so an installation
  that sets nothing is unchanged.
- The endpoint is the user's knob because `env` is the only user-settable value a
  guest can read (`[capabilities.env]`), and the install consent names both
  variables. It is also why the manifest declares `net` with an **empty host
  list**: the mount is generic, so the host is consented to when the call needs
  it (gh #302's shape) instead of being pinned in a file the author writes.
- `lca:host/net`'s pull model was already able to drive an SSE stream — `read-body`
  returns as soon as a data frame arrives. That was proven **before** anything was
  built: `a_streaming_body_read_returns_the_first_frame_before_the_second_is_sent`
  (in `crates/lca-tools/tests/network/body.rs`) serves two frames 400 ms apart
  over a held-open chunked body and asserts the first read returns the first
  frame before the second is written. So the ABI gained no "give me what is
  available" function; the guest decides when to stop reading.
- **The ABI change the transport needed** was one world line: `tool-catalog`
  imports `lca:host/net@0.7.0`. The interface is the one the `tool` world already
  carries, so the host's single registration satisfies it, in the denied state
  until the manifest declares a grant. Additive for existing guests (imports are
  host-satisfied), which is why the line stays 0.7.
- **Framing is shared, not re-derived.** The JSON-RPC id rule, the envelope
  selector and the SSE parser now live in `lca-protocol` (`mcp`, `sse`); the
  bridge's `crates/lca-mcp/src/wire.rs` is a re-export, so `lca_mcp::wire::<name>`
  and every row that names it are unchanged. A guest cannot link `lca-mcp`, and a
  guest copy that re-derives the framing is exactly the drift gh #633's scan row
  forbids in providers.
- The session rules are the bridge's: `Mcp-Session-Id` from `initialize`'s
  response and on every later message; a `404` carrying a session id means the
  server forgot it → drop the id, re-`initialize` **once**, replay; a second `404`
  is a named failure, not a loop; the reply is selected by id, so a notification
  or another conversation's reply is dropped; a server that answers and holds the
  stream open does not stall the call.
- **A `net` request from a `tool-catalog` guest is now a user-initiated tool call**
  for the ad hoc grant, exactly like the `tool` world's. Without it, `hosts = []`
  was inert for a suite: nothing could ever ask, so a generic mount could only
  work against a host pinned in the manifest. The prompt may therefore appear
  during a listing (that is when a server is first reached), the same place a
  stdio mount's spawn prompt already appears.

### OAuth: stated out of scope, not half-built

A `401` is named — *"the MCP server requires sign-in (401); this mount does not run
OAuth - set `LCA_MCP_SERVER_TOKEN` for a static credential, or configure the server
in `mcp.json` so `/mcp` can sign in"* — and the guest stops. It does not retry and
does not loop.

`lca:host/oauth` gives an extension a loopback listener and a callback, not a
flow: discovery, dynamic registration, PKCE exchange, the wildcard-authorization-server
refusal, the loopback refusal for a non-local server, the eight-host flow cap, the
step-up scope merge and the cross-process refresh lock are all `lca-mcp`'s. A guest
re-deriving that policy would be a second, weaker one — and the weaker half would
be the half that decides which host a credential is sent to. So the boundary is:
**static credential or the bridge; no OAuth in the extension route until the flow
kit is shared as a library rather than re-implemented.** That is a stated limit,
filed on #645, not a silent gap.

### The visibility decision: `/ext` only

A server mounted this way appears under **`/ext`** and nowhere else.

- It is an extension's child. It is installed, enabled, consented and disabled as
  an extension, under the extension's fuel, memory and denial record. Its tools are
  the extension's tools.
- A `/mcp` row would be a second place to disable the same thing, and the second
  place would not own the child: `/mcp`'s actions (`Reconnect`, `Sign in`,
  `Exposure`) are the bridge's, and none of them can act on a server the bridge did
  not spawn. That is the dual-surface problem gh #636 spent a cycle removing,
  arriving from the other direction.
- The rule that makes both surfaces legible is **one owner per server**. The user's
  `mcp.json` server is the bridge's (full `/mcp` management); a server an extension
  ships is the extension's (`/ext`). If a user wants `/mcp`'s lifecycle for a
  server, they configure it there; the extension route exists for shipping one.
- The failure text is shared so the two surfaces do not disagree: a `401` from
  either names the sign-in and points at the other route.

A future phase may add a **read-only projection** of extension-mounted servers to
`/mcp` (name, state, "owned by extension X") if a user request needs it. That is a
display, not a second control path, and it is not built because nobody has asked.

**Annotated 2026-12-21 (gh #648):** the configuration filename in this record is `mcp.json`; the earlier filename prose was a typo, and no other filename is read.


## Addendum 2026-12-28: the shared kit owns version, server requests, and paging (gh #734)

The bridge in `lca-mcp` and the `mcp-server` guest now speak the same rules from
`lca_protocol::mcp`: the `MCP-Protocol-Version` header carries the version the
server negotiated in `initialize` on every later HTTP message (a configured
header of that name wins), a server request with a method is classified as a
request rather than a reply (a `ping` is answered with an empty result and
anything else with `-32601` method not found, over stdio and HTTP), and tool and
resource-template lists follow `nextCursor` to the end, at most 50 pages, with a
visibly named cut when a cursor repeats or a later page fails. No world or
export changed; the guest's manifest version moves to 0.2.1.


## Addendum 2026-12-29: the 2026-07-28 MCP revision is the bridge's only (gh #767)

The `lca-mcp` bridge now also speaks MCP revision 2026-07-28: it probes with
`server/discover` only after `initialize` is refused, sends the three `_meta`
keys and per-request HTTP headers on every modern request, repeats an
`input_required` call with `requestState`, and treats closing the HTTP
connection as cancel. The `mcp-server` guest client keeps the `initialize`
handshake (the revision is out of scope for it); a modern-only server shows that
client its own refusal. No WIT or export changed.
