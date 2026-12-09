# ADR-0058: An MCP server can run behind the extension host

Status: accepted. Annotates ADR-0047; does not reopen it.

Date: 2026-12-09.

## Context

ADR-0047 made MCP a first-class internal subsystem: the `lca-mcp` bridge owns
the client, the child lifecycle, the `/mcp` surface, and the capability grants a
server runs under. That remains the right shape for a server the **user**
configures in `mcp.toml`.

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
