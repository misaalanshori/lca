# Capability catalog

Version 0.1, 2026-09-20. Targets the current ABI line (0.x development window per ADR-0028; since the 2026-10-05 owner annotation the line moves only on a real interface change).

This is the reference for every capability an extension can hold. It covers what each one grants, how a manifest declares it, what the host imports look like, what the user sees at install time, and what happens on denial.

## How capabilities work

A capability is a named grant attached to an extension instance. The manifest declares what the extension needs. The user approves at install time. The host resolves the approved set into an import table when it instantiates the component.

The declared set resolves once, at instantiation. An extension cannot declare new capabilities during a session. It can gain an ad hoc grant, one specific host (through a login flow, a per-call grant prompt, or `--allow-host`) or one exact path (through `lca ext grant-path` or the grants view, gh #5), and that grant is consulted for subsequent calls without re-instantiation (FR-PERM-18). It can lose a grant, because the user can revoke one (for an ad hoc path grant the shared store is read per call, so the next call refuses); calls already in flight finish.

The model is deny by default. A capability that is not granted is enforced at the import boundary: the host links every capability interface a world carries, in a denied state, and refuses an ungranted call with a recorded permission error (FR-PERM-3). An interface a world does not import at all is absent from the link, so reaching for it fails at load. This keeps a manifest/code mismatch loud without denying an extension the ability to handle a missing grant at runtime.

Two kinds of failure look different to an extension. An interface the world does not carry is a link failure. A capability that was never granted, or was granted but whose parameters do not cover a specific call, produces a runtime permission error the extension can handle. A network call to an unlisted host is the second kind.

Every denial is recorded. The record holds the extension identity, the capability, the attempted parameter, and the time. `lca ext info <name>` shows the denial count, which is how a user notices an extension trying things it never declared.

## When a change needs a new approval (gh #631)

The approval covers the extension's **declared authority**, and the lockfile
records a hash over it, not over the manifest text. Authority is the set of
atomic facts the manifest declares: one per `fs` scope and mode, per `net` /
`net-local` pattern, per `env` key, per `resources` kind, per `worlds` entry,
plus the flag capabilities themselves (`process`, `pty`, `ui`, `tools`,
`completion`, `cli`, `session-control`, `screen`, `browse`,
`editor-component`, `autocomplete.trigger`, `serve-http`, `stream-guard`).

Prose is not authority. Fixing a `reason` sentence, adding a comment, or
reordering the file keeps the approval it already earned. `[limits]` is not
authority either — it is a resource hint the host clamps, per its own section
below — and neither is `[login]`, because every host a preset can reach is
already a `net` fact and the credential namespace is fixed to the extension's
name.

`lca ext update` compares the new manifest against **the lockfile's recorded
approval**, never against the manifest on disk. The comparison is set
inclusion: if every fact the new version declares is already approved it
applies without asking, which is why removing a scope, narrowing
`read-write` to `read`, or re-wording a sentence never prompts. If it declares
anything new — a skill pack, a world, a host, a writable scope — the update
prints the consent lines and asks, and a "no" leaves the installed version and
the recorded approval untouched.

If the tree on disk no longer hashes to the recorded approval, the update
cannot tell what was approved, so it asks again and says that is why. Two
things produce that state: an update killed mid-write, and an
`extension.toml` edited by hand. The install path is a transaction — staged,
verified, published by rename, lockfile saved last — so it does not produce
it; a declined prompt never leaves a half-installed tree behind.

## The catalog

### log

Always granted. Never declared in a manifest and never shown at install time.

Import interface: `lca:host/log`. Functions for trace, debug, info, warn, and error, each taking a message string.

Messages go to the agent's diagnostic output under the extension's identity. They never appear in the session log and never reach the model.

The host truncates a message longer than the configured limit. There is no rate limit in 0.1, which is a known gap: a noisy extension can flood the diagnostic output. It cannot flood the interface, because log output is not rendered in the interactive view.

### clock

Always granted. Never declared in a manifest and never shown at install time, like `log` and `resources`: reading the host's clock is not a consent-gated act.

Import interface: `lca:host/clock`. One function, `now-ms() -> u64`: milliseconds since the Unix epoch (1970-01-01T00:00:00Z), read from the host's system clock.

The reading is wall time, not monotonic: it may move backwards when the machine's clock is corrected. Subtract two readings for an elapsed duration and clamp a negative difference to zero; do not use it as a cross-process ordering token. Imported by `hooks`, `hooks-message`, `hooks-tool-result` and (since gh #168 slice 2, additively) `serve-http`. There is no grant, no denial record, and no rate limit.

### net

Grants outbound HTTPS to a list of host patterns, each optionally pinning a port. The extension never touches a socket.

```toml
[capabilities.net]
hosts = ["api.example.com", "build.example.com:8443", "*.example-cdn.com"]
```

Import interface: `lca:host/net` (imported by the `tool`/`provider` worlds and, since gh #193, the `command` world). A request function taking a method, a URL, headers, and an optional body, returning a response resource with a streaming body reader, plus `request-with-timeout`, the same request with the caller's **consent budget** (gh #407 §4.4): the host starts the clock when the call arrives and hands the deadline to the permission question, so a call that has given up takes its question with it instead of leaving a modal whose asker is gone - and the frame prints the number. `webfetch` is the caller (`timeout` now bounds its consent question as well as its transfer); `0` means "already gone", and the function is additive, so a component built before it keeps loading.

Two clocks bound a request, and they are deliberately different numbers (gh #629). The **response head** has 60 seconds: a peer that accepted the connection and then says nothing is not going to answer, and the extension's thread is blocked on it, so the exchange fails with a timeout naming that clock. The **body** has 300 seconds per read, the same window as the OAuth callback: a body may legitimately stall between chunks (a model thinking, a long poll), but not for five minutes. Both are overridable by a caller with its own budget, and a cancellation ends either wait promptly (below).

A body read never leaves the handle busy. The body leaves the handle table while a frame wait is in flight, so a slow server cannot hold up the other handles, and a second concurrent reader of the same handle is refused; every exit from that read - a chunk, the end of the stream, a stream error, a timeout, a cancellation, a panic - puts a state back. A **timeout or a cancellation leaves the body readable**, so the next read continues where the last one stopped; a **stream error** is terminal and is reported again on the next read rather than re-polling a dead connection. A timeout therefore costs a retry, never the bytes already delivered (gh #629).

Pattern rules: an exact hostname matches only itself. A leading `*.` matches one or more labels in that position, so `*.example.com` matches `api.example.com` and `a.b.example.com` but not `example.com`. A bare `*` is rejected at manifest validation. A pattern may pin a port, written `host:port`; a pattern without one grants port 443 only, and HTTPS on any other port needs the pin. A wildcard pattern with a port is rejected at manifest validation, since a wildcard is already the broadest claim in the vocabulary and a port pin is only meaningful on a named host.

HTTPS only. Plain HTTP is refused, including on loopback. Certificate verification is done by the host and cannot be disabled by the extension.

Consent text names every pattern and any pinned port: "Connect to api.example.com and any subdomain of example-cdn.com." "Connect to build.example.com on port 8443."

Outbound requests honor the standard proxy variables (gh #145, pi's `HTTP_PROXY` row): `HTTP_PROXY`/`HTTPS_PROXY` (lowercase honored, uppercase wins), `ALL_PROXY` as the fallback, and `NO_PROXY` for the bypass list. Plain-http targets dial the proxy and send the absolute form; https targets tunnel `CONNECT` (pi's `proxyTunnel` shape, credentials from the proxy URL's userinfo). Read once per client build, so a proxy change needs a restart. The grant and rebinding checks still run first and still resolve the target through direct DNS — a network without direct DNS stays refused, and loopback targets need an explicit `NO_PROXY` entry (`localhost,127.0.0.1`) or they route into the proxy like everything else. A proxy variable set to a value LCA cannot use stops the request with the variable named and never falls back to a direct connection (gh #733); accepted forms and errors are in [environment variables](environment-variables.md#proxies-standard-names-no-prefix).

The host resolves every hostname before connecting and checks the resolved address, not just the pattern that matched, against the canonical local ranges listed under `net-local` below. A hostname that matches a granted pattern but resolves to one of those ranges is refused and recorded as a rebinding attempt specifically, distinct from an ordinary denial, because it can indicate DNS manipulation rather than a simple misconfiguration. An extension that legitimately needs a local address declares `net-local` instead; see ADR-0011 for the full reasoning. `net` never connects to an address in the canonical local ranges, regardless of what pattern was granted.

In the browser build this check is by name only, because a browser hides addresses (`docs/threat-model.md`).

**The checked address is pinned, with a five-minute TTL** (gh #629 §3). The HTTP client's resolver returns the addresses the grant and rebinding check just saw, not a fresh lookup, so a second resolution between the check and the connect cannot land on a different address. The pin is refreshed by every request (each capability call resolves, checks and pins again); after five minutes without one, the resolver **refuses** the stale pin rather than resolving on its own - a resolver-level lookup has no grant check attached to it, so falling through would be the exact TOCTOU the pin closes. The failure names the host, the expiry and the recovery: *"the checked address for `<host>` expired after 300s; the request was refused rather than re-resolved without its grant check - retry it"*. Retrying is a new capability request, which re-resolves, re-checks and pins - so a provider that moved behind its CDN recovers on the next request instead of needing a restart.

On denial: the request function returns a permission error naming the host that was refused. The extension can handle it. The denial is recorded.

An empty host list is a declaration, not an absence (gh #302). `hosts = []` is the shape an extension ships when every host it may reach arrives by consent — `webfetch` is the worked example — and the host distinguishes it from a manifest that never declared `net` at all. A manifest with no `net` table keeps the flat "not declared" refusal: the declaration gate never becomes a way to ask for a capability the sandbox does not carry.

Where the deny happens, a **user-initiated** call may ask instead of failing (gh #302). The tool path the model or the user deliberately invoked — `webfetch`'s own fetch — offers the ad hoc grant of [FR-PERM-16](#net): the same modal, grant store, deny-rule precedence and yolo answer every other approval uses, with Allow once or Trust this folder (this session), Allow always (persisted per project, so later turns and later processes skip the prompt), an automatic approval (this request), or Deny. Both tool worlds count as that path: `tool` since gh #302, and `tool-catalog` since gh #645 phase 2, because a suite that wraps a remote MCP server makes the same deliberate call as a single-tool guest — and without it `hosts = []` would be inert for a suite, with no path that could ever ask. The capability layer's own check still runs first and still refuses a call nobody approved: an approval is what lets a request out, never the absence of a prompt, so a grant-less call never goes out because no prompt was reachable.

The ask belongs to the call, not to the capability. A convenience request — a provider probing an endpoint for its model list, a login flow's discovery — keeps the plain deny and falls back, because it runs on a background thread with no user action behind it and the flow it belongs to has its own consent already. Prompting there would ask one question twice and leave the interface waiting behind a modal nobody triggered.

Headless runs are unchanged: with no prompt installed the ask answers denied, so the error copy names the host and the two fixes (`lca` interactively once, or `--allow-host <host>` for one run) exactly as before.

**Allow all public sites** (gh #777, ADR-0063). Alongside the per-host answers, a question about an extension's request to a public website offers `p` (all public sites, in this project) and `e` (all public sites, everywhere). While the choice is on, a `net` request to a public host the extension may reach by consent needs no prompt; local names and addresses (`localhost`, `.localhost`, `.local`, and the canonical local ranges) still ask, a deny rule still wins, the resolved-address rebinding check still refuses a public name that resolves locally, and a provider's own endpoint or `/login` is never covered (`public_site` is false for those questions). A deny rule for a host is checked before every allow path - saved host, session host, public sites, yolo - and refuses with `{host} is denied by a rule`, for the host and `host:port` alike; the exception is a provider's own sign-in flow, which keeps its hosts. `--allow-host public-sites` gives the session choice for one run, and `/permissions` and `/grants` add and remove it per scope. A project file cannot set it (FR-PERM-34).

#### The text `webfetch` returns, and what its bounds promise (gh #634)

The tool that consumes `net` bounds the text it hands the model, and every bound
says so **in the returned text** rather than leaving it to be inferred:

- **The body read stops at 1 MiB**, and a page that continued past that carries
  `…(page cut at the 1 MiB read bound; everything after it was not read)` at the
  end of the result. A page that ended *exactly* on the cap carries nothing: the
  cut is reported only when one read past it proved there was more (gh #351).
- **The cut lands on a character boundary and on a tag boundary.** A multi-byte
  character straddling the cut is dropped whole rather than split into a
  `U+FFFD` the model would read as page content, and the cut moves in front of a
  tag it landed inside, so half a tag is never emitted as text. A dropped block
  (`script`, `style`, `nav`, …) left **open** by the cut is dropped from its own
  open tag to EOF, so none of its body reaches the text — closing it at the cut
  instead would publish the block's first bytes.
- **The returned text stops at 50 KiB**, with `…(truncated to the 50 KiB fetch
  bound)`.

The two facts are independent on purpose: a page can be long in both senses,
and then both markers appear.

**A timeout resolves the consent it left open (gh #634).** An ungranted host asks
the user for an ad hoc grant, and that ask happens while the fetch runs under its
`timeout`. If the timeout fires first, the ask is **refused at the same instant**
and the modal is withdrawn: it is not left on screen for a question nobody will
answer, and the prompt is not left holding the lock every later approval in the
session would queue behind. A fetch whose deadline has already passed raises no
modal at all, so an abandoned worker cannot open one afterwards. Both halves are
pinned by rows (`a_timed_out_fetch_denies_its_pending_prompt`,
`a_consent_asked_after_its_deadline_is_refused_without_a_prompt`,
`a_modal_whose_asker_gave_up_is_withdrawn_unanswered`).

The `timeout` argument is enforced by the **native** handle, which owns the whole
fetch. A WASM component cannot set a timer across the ABI, so in that delivery
mode the transfer is bounded by the host's own per-read budgets (60 s for the
response head, 300 s for the next body frame) instead of by the argument - and
the orphaned-modal class cannot arise there at all, because the guest's ask runs
on its own dispatch thread and is released by the turn's cancellation (gh #635).

### OAuth sign-in reaches a second host — for the flow only (gh #418 Phase D)

An MCP server's authorization server is routinely not on the server's own host: the 401's `WWW-Authenticate: resource_metadata` (RFC 9728) or the RFC 8414 issuer names Auth0, Okta, Sentry, or an internal IdP. Those fetches and the token exchange go through the same `net` check as everything else, so what a sign-in may reach is stated here rather than assumed.

Three sources, and only these: the MCP server's own base-URL host; any host the user **configured** in `mcp.json` (`oauth.authServerMetadataUrl`) — configuration is the consent, the same rule the server URL already follows; and hosts **discovered** from the metadata, which are admitted as **session-scoped, OAuth-flow-only** grants. A discovered host is attachable while the flow runs and dropped when it ends, never written to the grant store, and never visible to ordinary tool traffic: the flow-scoped set is consulted only by the sign-in path's own requests, so a `tools/call`-time request to an IdP host is denied exactly as before. The flow-scoped set is **bounded at 8 hosts per flow** (gh #290): a metadata document is the word of the server being signed into, so a list longer than that is refused outright rather than truncated, and a wildcard or a loopback endpoint named by a *non-local* server is refused before any request leaves.

Discovered endpoints are validated before any request leaves: `https://` anywhere, or plain `http://` on loopback only (RFC 8252, and how a local IdP is reached on a developer machine). A discovered `http://` endpoint on any other host is refused with the URL and the rule in the message, and nothing is sent.

The sign-in screen names an outside host: `via <server>: authorization host <host>`. The user sees where the credential is about to go before it goes there. A server whose authorization server is its own host says nothing extra.

Scope: a 401's `scope` member still merges into the next sign-in's request (step-up adds scopes, never drops them), and `resource_metadata` is remembered alongside it so discovery has the hint the server just gave.

A manifest cannot declare a wildcard covering every host; a bare `*` is rejected at install time, and correctly so, since a consent screen that reads "connect anywhere" tells a user nothing they can evaluate. The real case this rejects is a provider extension whose actual host isn't known until the user configures it, such as an extension speaking to whatever OpenAI-compatible endpoint a user points it at. That case is handled the same way an out-of-vocabulary `fs` path is: the manifest declares whatever fixed hosts it has a sensible default for, if any, and the user adds the specific host they actually want as an ad hoc grant, at the point they configure it, usually the same login or setup flow that asks for the base URL in the first place. The consent shown at that moment names the exact host being added, not a pattern standing in for "anywhere."

### net-local

Grants HTTP or HTTPS, any port, to `localhost` or a loopback address, to a private-use, link-local, unique-local, or carrier-grade NAT range, or to an mDNS-style `.local` hostname. Separate from `net` because the risk shape, the pattern syntax, and the port and scheme rules all differ; see ADR-0011.

```toml
[capabilities.net-local]
addresses = ["127.0.0.1", "192.168.0.0/16", "100.64.0.0/10", "*.local"]
```

Import interface: the same `lca:host/net` request function `net` uses. Dispatch between the two grants is stated once here and applies everywhere: if the request's host matches a `net` pattern, `net` rules govern the call, and a local resolved address is refused as a rebinding case even when a `net-local` grant would also cover it (FR-PERM-13). `net-local` is consulted only when no `net` pattern matches the request's host, and a non-`.local` hostname is checked against a CIDR entry by resolved address.

Pattern rules: a literal address, a CIDR range, `localhost`, or a `.local` hostname. A hostname outside `.local` matches a CIDR entry by resolved address at request time. The host validates every entry against the canonical local ranges at manifest install time and refuses an entry that names an address outside them (FR-PERM-14); `net-local` cannot be used to smuggle general internet access.

The canonical local ranges, the one normative list for `net-local` grants and for `net`'s rebinding check: IPv4 this-network `0.0.0.0/8`; IPv4 loopback `127.0.0.0/8`; IPv6 unspecified `::/128`; IPv6 loopback `::1/128`; IPv4 private use `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`; IPv4 link-local `169.254.0.0/16`; IPv6 link-local `fe80::/10`; IPv6 unique-local `fc00::/7`; IPv4 carrier-grade NAT `100.64.0.0/10`, which is the tailnet case, a model server reached over WireGuard or Tailscale rather than over the local wire. IPv4-mapped IPv6 addresses, NAT64 (`64:ff9b::/96`) and 6to4 (`2002::/16`) addresses are normalized to IPv4 before any range check (FR-PERM-17). A `net-local` range is accepted only when it lies completely inside one canonical block.

This capability reaches further than the machine the agent runs on. A private network can include other people's devices, particularly on a shared or public network with local routing enabled, and the carrier-grade NAT range reaches a tailnet. Consent text says so rather than implying "this machine only": "Connect to a device on your local network, your own machine, or your private tailnet."

On denial: the request function returns a permission error. An address outside the canonical local ranges and not covered by a `.local` grant is refused the same way an unmatched `net` pattern is, since `net-local` is not a general escape from `net`'s host restrictions.

### fs

Grants access to named filesystem scopes. See ADR-0005 for why the vocabulary is fixed.

```toml
[capabilities.fs]
workspace = "read"
private = "read-write"
home-config = "read"
```

Import interface: `lca:host/fs`. Read, write, delete, list, and stat functions taking a scope name and a path relative to that scope. The `tool` world imports it, (gh #354) the `command` world does too, so a command can write the artefact it produces without going through a tool, and (gh #224, additive) the `hooks` world does too, so a hook can snapshot the workspace into the extension's `private` scope (the `revert` extension). `delete` (gh #223, gh #791, ADR-0059) is a write-shaped operation: it requires a `read-write` grant, removes one file or symbolic link inside the scope, refuses directories, and returns `not-found` for a missing path; a link is removed itself and its target is left unchanged (gh #791), and its consent is the scope's existing read/write line.

The host refuses a write that would replace a credential with `<redacted>` (`permission`).

| Scope | Resolves to | Typical use |
|---|---|---|
| `workspace` | The project root the agent was opened in | Reading source files, writing generated output |
| `private` | A per-extension directory under the user data directory | Caches, indexes, extension state |
| `home-config` | The platform configuration directory | Reading a login an existing command line tool already wrote |
| `temp` | A per-session temporary directory, removed when the session stops being current (a switch swaps it) and at exit (gh #626) | Large scratch files that should not appear in the source tree |

Modes are `read` or `read-write`. A scope absent from the manifest is absent from the grant. Each scope resolves to the per-platform path listed in `docs/platform-notes.md`.

`private` and `temp` both resolve *under* the user data directory (`<data>/private/<name>` and `<data>/tmp/<session>`), which the state-directory exclusion otherwise refuses wholesale. They are the two sanctioned exceptions, each confined to its own root: neither can reach `sessions/`, `credentials/`, or the extension tree, and a path that escapes its root is still refused (gh #344 fixed `temp`, which had never been given the exemption and was therefore unusable on a real installation).

A file staged for the model to read — an extension's large binary payload — goes through the `temp` scope rather than a shared location: `fs_write_new` creates it `create_new` (so an entry planted at the path is an error, never followed) with owner-only permissions on both the file and its directory, and the session's temp directory is removed when that session stops being the interface's write target - a session switch swaps the owner and deletes the previous directory - and at exit (gh #626). The directory is created owner-only and symlink-refusing as well: `ensure_session_temp` sets `0700` on both `<data>/tmp` and the session directory at creation, and refuses a path that already exists and is not a directory, so a link planted before the first stage fails loudly instead of silently becoming the session's temp root. (pi applies the same `0700` discipline to its extension temp folder but does not check for a planted link; LCA's guard is deliberately stricter, because the scope engine's own confinement only fires once something resolves a path.)

Resolution goes through preopened directory handles. The host never joins a guest string onto a base path. A path that leaves its scope through a parent traversal or a symbolic link is refused, including when the link is created after the grant. A write opens the resolved file without following a link in its place (gh #758). A path that enters the agent's own state directory, where sessions, the extension tree, and the credential store live, is refused the same way under every fixed scope - except `private` and `temp`, whose own roots sit inside it and whose confinement to those roots is what keeps the refusal meaningful everywhere else. **An ad hoc path grant is the one way a state-directory path becomes reachable**: the user explicitly attaches that exact path (for example `<data>/sessions`), so a resolution that stays inside the attached root is allowed even there, while any path outside it - including a symlink into another state-directory subtree - still fails the root confinement check. Attaching `/` or `$HOME` is just a directory attach; the attached root is the whole boundary.

The manifest may also declare `[capabilities.fs]` with **no fixed scopes** (an empty table, the fs counterpart of `[capabilities.net] hosts = []`): that is a real declaration of the capability with no fixed vocabulary entry, and the extension can reach only paths the user attaches as ad hoc grants. Its consent line says so: "Files: no fixed scopes. It can only reach paths you attach to it yourself as ad hoc grants."

Consent text names the scope in plain words: "Read files in this project. Read and write its own private data directory. Read your configuration directory."

`js-host` (gh #192 P3) is the dynamic-loader example of this section: it
declares `workspace = "read"` and `private = "read-write"` so its single-file
`.js` extensions can read project files and keep global scripts in
`~/.lca/private/js-host/`; the dynamic loader also imports the always-granted
`lca:host/trust` (imported by the `tool`, `tool-catalog`, `command` and `hooks`
worlds, additive on the open 0.7 line) and asks `project-trusted()` at the
moment it reads, so an untrusted project's `.js` directory is never opened and
revoking trust unloads its scripts. `lca.net` stays ungranted and is refused by
name.

Scope grants are unchanged by the sensitive-read escalation (gh #215):
that escalation lives in the model tool-call permission path, where
credential filenames (`.env`, private keys, tokens) prompt even
in-workspace. Extension scope reads carry the install-time grant as
before.

Extension **writes and deletions** are different (gh #764): in the workspace, a deny rule refuses them, and a credential file or one of LCA's own project files (`.lca/mcp.json`, `config.toml`, `extensions.toml`, a project extension) asks first.

On denial: the call returns a permission error. A path escape attempt is recorded separately from an ordinary denial, because it indicates either a defect or an attack.

Beyond the four scopes, a user can attach an **exact path** (a file or a directory) to one extension as an ad hoc path grant, outside the fixed vocabulary entirely (gh #5). The manifest cannot request, declare, or widen this - it is something the user adds deliberately, through the CLI or the grants view, when a specific extension needs a specific path the fixed vocabulary does not name:

```sh
lca ext grant-path session-query sessions ~/.lca/sessions      # read-only (default)
lca ext grant-path session-query out ./generated --read-write  # read and write
lca ext paths session-query                                    # list this project's path grants
lca ext revoke-path session-query sessions                     # revoke immediately
```

A grant is persisted **per project and per extension** in the same user grant store as ad hoc `net` grants (`grants.json`, keyed by the canonical project path, then extension name, then the user-chosen scope name) and carries the exact path canonicalized at attach time plus its mode (`read` or `read-write`). Per project matches every other ad hoc grant in the store: a path approved while working in one project does not silently apply in another. Attaching the same scope again replaces that grant. The guest names the **scope** the user chose (`sessions` in the example above) in `lca:host/fs` calls; it never passes a host absolute path, and a scope name that collides with one of the four fixed scope names is refused. A scope name is 1-32 letters, digits, `-`, or `_`, starting and ending alphanumeric.

Transfer of authority is live: the capability engine consults the shared grant store on each `fs` call, so an attach or revoke (from `/grants` in the interface, or the CLI before a run) takes effect on the next call without re-instantiating the extension. An attachment's approval text names the exact path, scope, and mode, never a pattern: `This lets session-query read `/home/u/.lca/sessions` through fs scope `sessions`. (or "read and write ..." for `--read-write`). The same grant appears in `/grants` as a revocable `ad hoc fs path` entry. A read grant refuses writes and deletes; confinement, traversal and symlink checks are the same as for the fixed scopes; an unattached or unknown scope name is refused by name and recorded as an `fs` denial. Broad grants such as `$HOME` or `/` are just directory attaches - the path the user names is the boundary. A per-call "ask for an arbitrary path" prompt is not part of this slice; the attach is explicit and out of band.

### env

Grants read access to **named** host environment variables. The manifest lists the names; the host copies the values that are present into the extension's sandbox at instantiation.

```toml
[capabilities.env]
keys = ["DEEPSEEK_API_KEY", "LCA_LOG_LEVEL"]
reason = "Reads the keys its own documentation tells users to export."
```

Import interface: none of its own. A component reads the variables through `wasi:cli/environment`, which WASI already provides and which answers `NotPresent` for anything the context does not hold. That is deliberate: the grant is enforced when the host builds the `WasiCtx`, so there is no capability call an extension could reach around, and no new interface for the sandbox to carry.

Exact names only. A wildcard (`FOO_*`, `*`) is refused at manifest validation, because the names *are* the consent: "Read `DEEPSEEK_API_KEY` from your environment" is a sentence a user can evaluate, while "read any variable" says nothing. This is the same rejection `net`'s bare `*` gets, for the same reason.

Never the ambient environment. The host forwards only what the manifest declared plus what the user approved; not even `PATH` is included. Forwarding the environment wholesale would be both an information leak and a behavioural difference between a compiled-in extension (which sees the real environment) and a sandboxed one.

**Absence is not emptiness.** A declared variable that is unset on the host is *absent* inside the extension, never an empty string. A set-but-empty variable is present and reads as empty. The distinction matters because an empty API key that looks present is how a provider sends a blank credential instead of failing honestly.

**Declared is not granted.** The manifest declares the names; the user approves them at install time, and a declared name outside the approved set is absent — exactly as with every other capability. Until the install flow collects per-key approval, the declared set is the granted set, the same phase-5 note that applies to `fs` and `net`.

Declared in the manifest with `keys = []` is a declaration that grants nothing, the shape an extension ships when every variable arrives by consent (the `net hosts = []` precedent, gh #302).

Consent text names every key: "Read DEEPSEEK_API_KEY from your environment."

On denial: the variable is simply absent. There is no error, because a component cannot distinguish "not granted" from "not set" — and should not need to.

Values never enter the session log, never appear in a session export, are never written to the diagnostic log, and are not shown by `ext info` beyond their names. A granted variable is a *granted disclosure*, the same rule `credentials` follows: the extension was given the secret, so the host must not also write it down.

This capability exists because a sandboxed component gets an empty environment while a native-linked extension reads the process directly (gh #170). Before it, the same provider worked compiled-in and broke as a `.wasm`, and `lca-cli` carried a hardcoded workaround for one provider's base-URL variable. See [ADR-0048](adr/0048-capability-gated-environment.md).

### serve-http

Grants the right to answer HTTP requests that arrive on the host's own loopback
listener. The extension never binds a socket, holds no port, and never sees a
connection.

```toml
[capabilities.serve-http]
reason = "Serves the browser mirror of this session."
```

Import interface: no capability of its own; the grant is on the **export**
`lca:ext/handler`. The direction of initiation is inverted — the host calls the
extension, so the socket and framing are not imports. The world itself imports
the always-granted `log`, `state` and `clock` interfaces plus `screen` (gated by
`[capabilities.screen]`) and `credentials` (gated by `[capabilities.credentials]`),
all linked unconditionally in a denied state so an ungranted call is a recorded
`not-granted` refusal. The `state` and `clock` imports arrived with gh #168 slice
2 so a server extension can persist its own settings and mix its own host clock
into a session token; `credentials` lets it keep its own password hash and
session token in its identity-scoped credential namespace.

The host binds a single listener per process on `127.0.0.1` (port `8080`, then
`8081`…`8089`), and mounts each granted extension under
`http://127.0.0.1:<port>/<session-id>/<extension-name>/`. A request's path is
**stripped** of that prefix before the extension sees it, so its own `index.html`
and `./style.css` work wherever it is mounted. The handler also receives the
mounted `base-url` so an absolute link can be built without guessing the port.

**Loopback only, and the token is mandatory.** There is no address field and no
`0.0.0.0` consent path: a capability that can be told to expose itself is a
different capability with a different threat story. Loopback alone is not enough,
for three separate reasons — any local process can reach the port; any web page
the user has open can `POST` to it without a CORS preflight; and an
attacker-controlled name resolving to `127.0.0.1` reaches it through DNS
rebinding. So every request must carry the per-process token (as `?token=` or an
`Authorization: Bearer` header), and the `Host` header must name the listener
itself. A request missing either is refused before the extension is called, and
the refusal does not reveal which namespaces exist.

The token is a secret: generated per process from the platform's CSPRNG,
compared in constant time, never logged, never written to the session record,
never shown by `ext info`. It is displayed once, in the session's notice line,
which is the only place it belongs.

**`/` is the host's own page, and the token travels in a cookie** (gh #626). The
notice's URL is `http://127.0.0.1:<port>/?token=…`, and `GET /` answers a small
host-written shell: what is mounted in this session, a link to each, and the
shell's own stylesheet and script. It is not a dashboard (ADR-0049 defers that);
it exists because `/` used to answer `404` - it has no session and extension
segment - so the URL the product prints opened nothing.

A page's own sub-resources (`link rel=stylesheet`, `script src`, a relative
`fetch`) are requested by the **browser**, and no one in the design can add
`?token=` to those URLs: the host does not emit the guest's HTML, and the guest
must never hold the token. So every authenticated response sets `lca_token`
(`HttpOnly`, so a page's script cannot read it; `SameSite=Strict`, so no other
site's page can make the browser send it; `Path=/`, so it reaches the
namespaces), and the gate accepts it beside `?token=` and the bearer header. The
gateway's own `lca_token` copy is stripped before a guest sees the request — a
guest that could read it would hold the secret that guards its own port. The
gateway removes its token from the `cookie` header (other pairs stay), from the
query (any other value under `token=` stays), from an `Authorization: Bearer`
header that matches, and from the query part of `Referer` (dropping a dangling
`?`); the shell page answers with `referrer-policy: no-referrer` (gh #761).
Every other cookie pair and the extension's own values under those names are
forwarded, so an extension can run its own session cookie (as `webcontrol` does)
behind the gateway's lock: a guest never receives the gateway token, and a guest
cookie is never mistaken for it.

Two bounds keep a hostile local client from pinning threads: the request line
plus headers are capped at 16 KiB, a connection is capped at 30 s of wall clock
(reads in 100 ms slices, so a stop is noticed), and at most 32 connections are
served at once — a request beyond that gets `503` without a thread being spawned.
`stop()` joins every connection thread, so nothing survives the session.

**The mount table is read live, never snapshotted** (gh #626). The listener asks
what is mounted on **every request**, from the interface's own registry and
current-session cells, so a `/resume`, `/new`, `/fork`, `/clone`, `/reload` or an
`/ext` enable/disable lands on the next request with no restart and no refresh
step anyone can forget. Two consequences a user can see: the session you switched
to answers immediately, and the session you left answers `404` — a stale tab must
not silently reach another session's extension (ADR-0049's `<session-id>` rule).
A disabled extension is **absent** from the table, so its route is a `404` rather
than a page served from a mount that a revocation should have retired; a handler
that reports itself gone (an unloaded extension) answers `404` too, not `500`.

**Bind failures degrade.** A port in use moves to the next one; no free port in
the range means the capability reports unavailable and the session continues. The
agent never fails to start because a web UI could not listen, and the notice names
the port actually bound rather than the one it asked for. On a build with no
operating system, `bind` refuses with "this build cannot open a port" and the
same degradation applies (gh #687).

WebSocket upgrades are refused cleanly (`501`) rather than bridged, and there is
no root dashboard: both are named deferrals in [ADR-0049](adr/0049-inbound-http-capability.md),
along with the dedicated-port mode (the issue's Mode B).

Consent text names the reach honestly, because "on this machine" is not "private
to LCA": "Serve a web interface on this machine, reachable by any program on it,
at http://127.0.0.1:<port>/."

On denial: the extension has no route at all — the host mounts only what it
granted — so a request naming an ungranted extension is a `404` with the same
body as any other unknown namespace.

**Multi-world use.** A component may declare `serve-http` alongside another
world, and the `webkanban` extension pairs it with `tool`: both worlds share the
component's grants, so the HTTP handler can read and write the workspace board
through the `tool` world's `fs` import while the host still owns the socket and
token. Because one request returns one response, a browser UI that wants live
updates polls a small JSON endpoint (the `webkanban` page polls every 2 s and
refreshes after its own writes); SSE and WebSocket streaming are not part of
this world.

### credentials

Grants read and write access to one namespace in the credential store. The namespace is the extension's own identity and cannot be another extension's.

```toml
[capabilities.credentials]
namespace = "example-provider"
```

Import interface: `lca:host/credentials`. Get, set, and delete functions taking a key within the namespace. Imported by the `provider` world, (additively, since gh #168 slice 2) the `serve-http` world, and (additively, since gh #168 slice 3) the `command` world; the manifest grant is what opens it in any world.

The store prefers the platform keychain where one exists and falls back to a file with owner-only permissions. The extension cannot tell which backend is in use and cannot choose.

Values never enter the session log, never appear in a session export, and are not readable through any other capability. The `fs` capability cannot reach the credential file even with `home-config` granted, because the store lives in the agent's own state directory, which the host excludes from every `fs` resolution.

Manifest validation rejects a namespace that does not match the extension name. There is no cross-namespace read at any privilege level.

**One write path, and it is atomic across processes** (gh #629). Set and delete take the namespace's **file** lock (a sidecar, so publishing the document never replaces the locked inode), read the document, change it, and publish through a **unique** temp file with a rename. Two writers in flight therefore cannot lose each other's keys — the lost credential that read as a silent sign-out — and a reader never sees a half-written document. A file lock rather than an in-process one because the document is shared across processes: `lca mcp login` in a shell while the interface signs in is the same race.

Consent text: "Store and read its own saved credentials."

On denial: get returns an empty result rather than an error, so an extension checking for an existing login does not need to distinguish denial from absence. Set and delete return a permission error.

### resources

Always granted. Never declared in a manifest and never shown at install time (like `log`). This is the extension's own read-only package data bag (ADR-0030), not an `fs` grant: the path resolves inside the calling extension's own `resources/` tree only.

Import interface: `lca:host/resources`. `list-resources(prefix)` returns `(path, size)` entries; `read(path)` returns the file's bytes.

Gating: no traversal (`..`, absolute, NUL), no symlink escape, no cross-extension read. A path that leaves the tree is a recorded permission error. A per-call read cap (1 MB) keeps a hostile package from pulling the host into memory games. Both delivery modes serve the same bytes from the same engine seam: an installed package reads its files, a compiled-in extension serves its embedded `include_bytes!` table (ADR-0032).

Conventions (ADR-0030): the host also reads some resource kinds for host-side features - `resources/skills/<name>/SKILL.md` is the standard Claude skill format, merged into the prompt with attribution. The manifest declares kinds (`resources = ["skills", "provider-presets"]`); the installer refuses an undeclared kind and shows the counts in consent.

On denial: a traversal, absolute path, or missing file returns a permission or not-found error; the attempt is recorded.

### state

Always granted. Never declared in a manifest and never shown at install time (like `log`). The extension's own mutable, non-secret data bag (ADR-0030) - caches, last-used values, counters.

Import interface: `lca:host/state`. `read(key)` returns `option<list<u8>>` (absence is `none`, like `credentials.get`); `write(key, value)`; `delete(key)`; `list-keys()`.

Gating: the namespace is the extension's own identity, never guest input, so a cross-extension read has no address to take (FR-PERM-6/7). Keys are restricted to a safe filename charset. A per-value cap (4 MB) and a per-namespace cap (16 MB) bound it; the unit is **bytes of the stored key files**, and both caps are checked and enforced **inside one namespace lock, per write** (gh #629). Two writers that each saw room before the other's bytes landed used to pass together and leave the namespace over its cap, which wedges every later write until the user clears it. State is wiped on uninstall, shown in `ext info`, and cleared with `lca ext state clear <name>`.

A skill tree the scan cannot read is reported with the operating system's reason rather than counted as empty: an unreadable directory and an empty one are different facts, and only one of them is the extension's fault.

State is **not secret-grade**: secrets go in `credentials`. It never enters a session log or an export.

On denial: a bad key or an over-cap write returns an invalid error; a read of an absent key returns `none`.

### session-turns

Always granted. Never declared in a manifest and never shown at install time (like `log`). The conversation the extension is running in, resolved through the **display view** the transcript itself reads (gh #354, ADR-0052), plus the active session's id (gh #224).

Import interface: `lca:host/session-turns`, imported by the `command` world and (gh #224, additive) the `hooks` world. `get-recent-turns(max-turns)` returns `list<message>` - the host package's own copy of the message record - oldest first, newest last. `session-id()` returns `option<string>`: the active session's identifier when a session is attached, `none` on a host with no session installed. It is always granted (asking which session one is already inside is not a consent-gated act) and lets two worlds of one extension - separate instances with separate memories - share one per-session key for their own store.

Gh #667 adds one active-branch turn identity to the same import: `record turn-identity { number: u32, record-id: string }` plus `current-turn() -> option<turn-identity>` (the last non-steer user record on the active branch, for a pre-turn checkpoint stamp), `turn-at(number) -> option<turn-identity>` (the same branch-local resolver `/tree`'s row numbering uses), and `turn-of-record(record-id) -> option<turn-identity>` (the turn containing a row; `none` for a record on an abandoned branch). `number` is 1-based along the active branch; `record-id` is the session log id of the turn's non-steer user record. All three are additive host-import functions, always granted like the feed and the session id, and never read an abandoned branch.

Gating: none on *who* may ask (reading the session one is already inside is not a consent-gated act) and three on *how much*: the request is clamped to 200 turns, each message's text is cut at 4 KiB head-and-tail with a marker, and the whole answer is kept under 256 KiB by spending that budget from the newest end on whole turns. All three numbers live in `lca-tools::capabilities` with the measurement that chose them beside the constant.

What is in it: the tip's ancestry (an abandoned branch is not "the conversation"), context edits applied, a compaction summary standing in for the range it replaced, and tool calls riding the assistant message that asked for them. What is not: the host's system prompt (it is instruction, not conversation, and it names the agent's runtime configuration), and **reasoning blocks with their replay signatures** (a document an extension writes is the conversation; a model's private reasoning is not addressed to the next agent).

What it cannot enforce: the untrusted-project rule bounds what a *document* an extension builds may quote, and the host enforces only the half the transcript already enforces. Keeping a project's own secrets out of an artefact the extension writes into the workspace is the extension's obligation, exactly as it is for anything else it writes.

On denial: there is nothing to deny - an empty or not-yet-started session answers an empty list, which is a fact rather than a failure. A host with no session installed answers the same.

### oauth

Grants the loopback authorization flow. The extension never binds a port.

```toml
[capabilities.oauth]
redirect_path = "/callback"
```

Import interface: `lca:host/oauth`. Three functions: `begin`, returning a redirect URL and a flow handle; `open`, which opens a URL in the user's browser; and `await`, taking a handle and returning the callback parameters or a timeout.

The host picks the port, binds on the loopback interface only, serves a minimal response page, and stops the listener when the flow completes or times out. The default timeout is 300 seconds. Each accepted connection is read and answered on its own thread (at most 32 at once, gh #629 §3), so a browser preconnect or any local process that connects and sends nothing cannot stall `accept()`: the idle socket keeps its 60-second patience without costing the real callback its turn, and a connection past the cap gets `503` without touching the flow.

`begin` takes the flow's `redirect_path` **and the CSRF `state`** the extension will put in the authorization URL (RFC 6749 §10.12, gh #629). A loopback request is answered only when its path is exactly that flow's path **and** its query carries that flow's state: a browser's `/favicon.ico?v=1`, a second tab, a stale flow's callback or a wrong state is `404` with a short body (never an echo of the request target), the flow keeps waiting, and only the flow it belongs to can be completed. The flow completes **once**: a replay on the same path is `409` and its code is never taken. A flow that registers an empty state - the IdP does not echo one, as with OpenRouter - is identified by its path alone, which is why that provider binds a random one.

The manual ("paste the redirect") fallback uses the same identity. A pasted `…/callback?code=…` URL is delivered to the flow that bound **that loopback port** (and, when the paste carries a path, that path), never to "whichever flow is newest": ending a second flow cannot disturb a first one that is still waiting, and an ended flow is dropped from the table rather than left to capture a later paste. The port is the routing key **even when two flows register the same path** — two sign-ins in one process both use `/callback`, so routing by path alone addressed whichever entry came first and then refused the paste for a state mismatch (gh #632).

**The flow is the unit** (gh #632). Everything a sign-in needs is keyed by that flow's own id, which `begin` hands back: its path and state, its listener, its pending paste, its **cancel**, and its **discovered hosts** — the authorization-server or token-endpoint host a 401's `resource_metadata` named, admitted for that flow alone and only for that flow's requests. Starting, ending or cancelling one flow therefore cannot disturb another: a second sign-in's cleanup never clears the first one's hosts, an ended flow's hosts are released with it, and a token refresh opens its own short-lived scope rather than attaching to a set shared with every login in the process.

**Ending a flow never clears a stored credential.** A flow that completes writes the token it earned; ending or cancelling a flow only stops that sign-in. If a credential should be invalidated — a `/logout`, a revoked grant — that is a separate, explicit call that says so, never a side effect of tidying up a flow. Two sign-ins in one process therefore cannot sign each other out.

`await` is a host wait, so it is cancellation-aware: the wait polls in short slices and is ended by a cancel that lands **while it waits** (the engine's cancel generation, the rule `drive_cancellable` already follows), so it returns promptly instead of sitting out the callback window — and a turn the user already stopped does not fail a sign-in that starts afterwards. A flow's own cancel is a second, narrower fact (`oauth_cancel(id)`): `Esc` in one sign-in screen stops that flow and nothing else, where the engine-wide interrupt also stops the running turn. Cancelling a flow **ends** it: its listener, its pending paste and its discovered hosts are released with it, whether or not anyone was awaiting it. This is the general rule for a host import that can wait longer than the cancellation budget (NFR-29's 50 milliseconds): poll the flag, never block for the whole window, because an epoch bump only fires at a guest code point and cannot reach host code that is already blocked. The `net` request paths follow the same rule: a request blocked waiting for a response head, and each streaming body read, return promptly on a cancel instead of sitting out their 300-second window.

The same rule binds **guest and kit code that sleeps between network polls**, not only host imports. A device-code login waits out an RFC 8628 interval of five seconds or more; a single `std::thread::sleep` of that length has no boundary for anything to reach it. In a guest the only interruption available is the epoch trap, which fires at a **guest code point** - so the sleep must be sliced in ~25 ms steps with a real host call between them, and that host call is what gives the trap a boundary at all (gh #566). A cancellation is then reported as a cancellation, never as the timeout the wait would otherwise have reached.

Native code takes the other half of the same rule, and it cannot be skipped: **the flag must be read, not assumed to be read for you.** A host call is not guaranteed to consult the cancellation flag - `lca:host/resources`'s read is served from the extension's own tree and answers the same thing before and after a cancel - so a sliced wait that relies on its probe call alone sleeps out the whole interval natively (measured: five seconds, gh #566). The provider capability view therefore exposes the flag as `is_cancelled()`, defaulted to `false` on the trait: a guest keeps the default (nothing could carry the value to it), and the native view overrides it with the engine's real flag.

The extension builds the authorization URL itself, including the code challenge, and opens it through `open`, which is why opening a browser needs no separate capability. It receives the parsed query parameters from the callback. Token exchange happens over the `net` capability, so an extension using `oauth` needs `net` as well.

Consent text: "Open a browser sign-in and receive the response on a local port."

On a build with no operating system, `begin` refuses after the grant and path checks with "this build cannot listen for a sign-in callback" and leaves no flow to await (gh #687).

On denial: begin returns a permission error.

### process

Grants the right to ask the host to run a command. The command passes through the same permission prompt as a command the model requests.

```toml
[capabilities.process]
reason = "Runs an external tool server over stdio."
programs = ["./mcp-fixture"]
```

`programs` is optional. When it is present it is an allowlist: the install consent names the commands (`It may run `./mcp-fixture`. Each command still asks for your approval.`) and the host **refuses a spawn of any other program at the import boundary**, recorded like any other denial. An empty or absent list keeps the pre-#645 shape, where the per-spawn prompt is the whole gate.

Import interface: `lca:host/process`. A spawn function taking a program, arguments, and a working directory scope, returning a handle with stdin, stdout, and stderr streams. `read-stdout`/`read-stderr` block until data or EOF (the contract a program the guest controls wants); `read-stdout-until(handle, max, timeout-ms)` is the bounded read for a client of a server that may never answer - it returns an `io` error naming the timeout and leaves the child running and killable (gh #645).

The extension cannot bypass the user prompt. Holding `process` means the extension may ask; it does not mean commands run without approval. A pre-approved pattern in the user grant store satisfies the prompt the same way it does for a model-requested command. On a build with no operating system (the web target), a granted spawn is refused with the permission-shaped "this build cannot start programs" error before the prompt, and nothing is asked (gh #687).

**A cancelled wait keeps the child** (gh #629). `process.wait` and `pty.wait` poll the host's cancellation instead of blocking in the OS, so stopping the turn ends the wait with a named error rather than waiting the child out — and the child **stays in the handle table**: `kill` still works, and a second `wait` still reports the exit. A wait that returns an exit code releases the handle and reaps the child, which is what keeps a long session from growing the table. One waiter at a time: a second concurrent wait on the same handle is refused by name rather than racing the first for the status. Handles also carry the **call** that created them (gh #629 §3): a guest that traps has its call's handles released instead of leaking them for the session, and an **administratively disabled** extension has every call-owned handle released on the enabled → disabled transition (`release_call_handles`), while the engine's own handles (`owner 0`) stay. Ids are allocated from the vacant side of the table with a wrapping counter, so a reused id never names another call's live child.

The working directory is a scope name from the `fs` vocabulary, so an extension cannot run a command in a directory it cannot otherwise see.

The `reason` field is required and shown verbatim at install time, because a bare "can run commands" prompt gives a user nothing to evaluate.

Consent text: the reason string, followed by "Each command still asks for your approval."

On denial: spawn returns a permission error. A user declining an individual command prompt also returns a permission error, and the extension cannot tell the two apart.

### pty

Grants allocation of a pseudo-terminal for an interactively spawned program, rather than the plain pipe-backed streams `process` provides. See ADR-0016.

```toml
[capabilities.pty]
reason = "Runs an interactive session inside a terminal panel."
```

Import interface: `lca:host/pty`. A spawn function taking a program, arguments, a working directory scope, and initial dimensions, returning a handle with a byte stream carrying the terminal's output and a function to forward keystrokes and resize events. `write` returns how many bytes the terminal accepted, after at most one second. It can be less than you sent, or 0: send the rest later. The PTY itself is allocated host-side; the extension's code never leaves the sandbox to get it.

This is the capability that makes something tmux-shaped buildable as a genuine WASM extension: combined with `ui`'s panel region, the extension relays keystrokes in, renders output through the widget tree, and only the spawned program itself runs unsandboxed, the same as any command run through `process` already does.

The `reason` field is required for the same reason it is on `process`: a bare "allocate a terminal" grant gives a user nothing to evaluate.

On a build with no operating system, `pty.spawn` is refused with the same permission-shaped error as `process.spawn`, before any prompt (gh #687).

Consent text: the reason string, followed by "This gives it an interactive terminal session."

On denial: spawn returns a permission error.

**Lifecycle: the host reaps, but not promptly, so the extension ends its own child.** The handle table belongs to the capability engine, and dropping any entry kills the whole process tree, so nothing survives the engine. The engine, though, is per extension and outlives that extension's own crash (the host keeps the handle so it can disable and report it) — a killed extension whose engine is still alive keeps its child running. An extension therefore kills its handle on the way out and treats a kill that has already happened as a no-op rather than an error. The net that always runs is the extension's own (`Drop`); `on_session_close` is a `hooks`-world export the host never dispatches to any other world, and even a `hooks` extension loses it to a crash. See [extension-authoring](extension-authoring.md).

### ui

Grants the right to render in named regions. See ADR-0003 for the rendering model.

```toml
[capabilities.ui]
regions = ["status-line", "panel"]
```

Import interface: `lca:host/ui`: `request-redraw` and `close-modal` (the two push imports, stamped with the session generation their call began in so a stale delivery is dropped), `session-generation` (the session UI generation: the refresh lease and the "re-read your state" signal), and `read-state`/`write-state` (the branch-scoped widget state, persisted as `ui-state` `custom` records in the session log and folded over the active branch). Rendering itself is an export on the extension, not an import; `docs/extension-authoring.md` carries the three lifecycle rules.

Host dialogs (`lca:host/ui-dialogs`: `confirm`, `select`, `input`, `editor`, `notify`, `questionnaire`) need no `ui` grant: every question is its own consent on host chrome. The widget vocabulary is `text`, `styled-text`, `markdown`, `button`, `table`, `scroll-container`, `image`, `boxed` (title, border role, background tint), `row`, `column`, `spinner`, `progress`, `keyvalue`. Clicks map on the modal and panel regions; footer and status-line stay display-only.

| Region | Constraint |
|---|---|
| `status-line` | One segment in the footer's one reserved status row, width-limited |
| `footer` | At most three lines **in total** above the input editor, width-limited |
| `panel` | A side column, shown when the user opens it |
| `modal` | Full-screen dialog, one at a time, user-dismissible |

An extension cannot open a modal during a running turn without the user having invoked it. This stops an extension from interrupting work.

**A status badge is the smallest useful pattern** (gh #409, `ui-example`'s plan-mode badge is the reference). The extension holds the state, and the host **pulls** `render("status-line")` once per frame, so a state change needs no notification at all - the next frame sees it. `request-redraw()` is the other ordering: async work that lands between frames asks for one, and the interface coalesces it (ten calls in one tick are one frame, never a repaint per call). Calling it per frame is the #389 bug in a new costume, so the badge shape does not. Three constraints come from the region table above: the badge is **one segment inside the row's width** (it shares the row with native and other extensions' statuses), its meaning must survive a plain theme - put the cue in the words (`plan 2/5`), not only in the role colour (NFR-28) - and the `footer` HUD it may sit beside is capped at three rows for **all** extensions together, because that is what the dock reserved.

Because `footer` and `status-line` are display-only, a badge cannot own a key. An extension that needs a toggle puts it in the `panel` or `modal` - regions it already receives input in - and the badge renders that state. `ui-example` does exactly that: `p` in the panel flips plan mode and `status-line` shows `plan`.

Text spans carry data. The host strips control characters before drawing, so an extension that returns escape sequences sees them rendered as literal text.

Consent text names the regions: "Show a segment in the status line and content in the side panel."

On denial: the extension's render export is never called.

### tool-renderer

Grants the right to draw the transcript cards for named tools (gh #407 §4.4, pi's `renderCall`/`renderResult` with first-class `{expanded, isPartial}`). The host still owns the card's state-tinted band and the reader's collapse/expand state; the extension supplies the rows.

```toml
[capabilities.tool-renderer]
tools = ["search", "my-tool"]
reason = "Draws search hits as a table instead of a raw output preview."
```

Import interface: none of its own. A `tool-renderer` component imports the same `lca:host/ui`, `lca:host/ui-dialogs`, `log`, `resources` and `state` interfaces as the `ui` world, and exports the `tool-card` interface's `render(card: card) -> result<list<widget>, string>`. The record is `{ tool-name: string, arguments: string, content: option<string>, expanded: bool, is-partial: bool }`; the rows reuse the widget vocabulary (`text`, `styled-text`, `markdown`, `table`, `keyvalue`, `column`, ...), with node0 as the root.

The host **pulls** `render` when it draws a card for one of the named tools. The manifest's `tools` list is exact names only (built-ins or the extension's own tools): a wildcard is refused at parse, the install consent names every tool, and an ungranted tool never reaches the guest (recorded as a denial). While a result is still arriving the host asks with `is-partial: true` and whatever content exists, then asks again with `false` on the settle so the preview grows rather than blanks. `expanded` is the reader's toggle (Ctrl+O or a click), never a guest-controlled state.

A guest that refuses (`err(reason)`), traps, or returns an invalid arena (empty, a dangling child index, or a cycle) falls back to the generic card for that card only; the transcript stays usable, the failure is journaled once per tool (`lca:host` denial journal), and the interface shows one notice naming the tool. When the guest is not loaded at paint - absent, disabled, or removed by `/reload` - the generic card is used with no notice. `/export html` snapshots the override's collapsed and expanded rows with the rest of the view state, so the exported page carries what the reader saw.

### editor-component

Grants the right to draw the composer's body rows in place of the app editor (gh #407 §4.4, pi's `setEditorComponent` with the host keeping every shortcut). The guest can read the prompt draft while you type; every key, autocomplete, paste tier, focus decision and the IME caret stay the host's.

```toml
[capabilities.editor-component]
reason = "Draws a mode badge and summary alongside the prompt draft."
```

Import interface: none of its own. An `editor-component` component imports the same `lca:host/ui`, `lca:host/ui-dialogs`, `log`, `resources` and `state` interfaces as the `ui` world, and exports the `editor` interface's `render(composer: composer) -> result<list<widget>, string>`. The record is `{ text: string, cursor-row: u32, cursor-col: u32, width: u32, max-rows: u32, focused: bool }`; the rows reuse the widget vocabulary with node0 as the root.

The host **pulls** `render` once per frame while it draws the composer, lays the returned rows out inside its own frame, and keeps the app `Editor` instance as the owner of the draft, undo/kill history, every key, autocomplete, paste tiers, focus baton and the IME caret marker. A guest that refuses (`err(reason)`), traps or returns an invalid arena (empty, dangling child index or cycle) falls back to the app editor for that frame only; the failure is journaled once per extension (`lca:host` denial journal), the extension stays enabled, and the next good frame overrides again. When no guest is loaded - absent, disabled, removed by `/reload`, or headless/print/JSON - the app editor draws the composer silently. The install consent says that it reads the prompt draft while you type.

### autocomplete.trigger

Grants the right for an extension to own trigger prefixes in the prompt editor and answer completion queries (gh #408). The world is opt-in (`worlds = ["autocomplete-trigger"]`); a manifest that declares the world without this grant is refused at link time, naming the capability and `[capabilities."autocomplete.trigger"]`, before any store or instantiation.

```toml
[capabilities."autocomplete.trigger"]
reason = "Completes issue numbers and titles as you type after #."
```

Import interface: none of its own. The world imports the always-granted `lca:host/log`, `lca:host/resources` and `lca:host/state`, and exports the `autocomplete` interface's `get-triggers() -> list<string>` and `query(prefix: string, token: string) -> result<list<row>, string>`, where `row` is the structured record `{ value: string, label: string, description: option<string> }`. The host reads the declared prefixes once when it builds the editor's completion chain, then asks `query` when the user types a token starting with one of them. Each prefix is one or more non-whitespace characters; `/`, `@` and any prefix starting with either are reserved for command and path completion, and the host refuses them by name. Arbitration between legal prefixes is longest-prefix-first.

The query runs off the UI thread, is superseded by the next keystroke (a stale generation is dropped, never painted), and is bounded by the host's time budget; the popup renders the rows through its one existing layout, origin tag (`[extension: <name>]`) and commit/dismiss choreography. A failed or timed-out query renders one dim `(unavailable)` row naming the reason, never a modal; an answer over the host's 20-row cap is refused by name. The guest sees the text typed after its prefix; it never sees raw keystrokes and never draws the popup.

The `reason` field is required. Consent text uses it directly: the reason string, followed by "This lets it complete suggestions in the prompt editor when you type one of its trigger prefixes, and read the text after that prefix."

On denial: the link gate refuses a declared world without the grant; the interface never calls an extension that was not granted the capability.

### cli

Grants the right to run the extension's `cli` world as a host command (gh #171): `lca <extension>.<command> [words...]` instantiates the WASI command entry point with the process's argv tail, inherits stdin/stdout/stderr, and propagates the guest's exit status.

```toml
[capabilities.cli]
reason = "Runs the CLI probe's argv, stdin/stdout and exit-status checks."
```

Import interface contract: the `cli` world exports `wasi:cli/run@0.2.12` and imports `wasi:cli/environment` (argv plus only the manifest-declared `[capabilities.env]` names, never the ambient environment), `wasi:cli/stdin`, `wasi:cli/stdout`, `wasi:cli/stderr`, `wasi:cli/exit`, the `wasi:io/error`, `wasi:io/streams` and `wasi:io/poll` types those streams use, and the always-granted `lca:host/log`, `lca:host/resources` and `lca:host/state` imports. `argv[0]` is the registered verb and the remaining words keep their boundaries; a clean `run` result maps `ok` to exit 0 and `err` to 1, `wasi:cli/exit`'s code is carried as-is, and a guest trap is an error with a non-zero exit rather than a panic. `lca <verb>` uses the `cli` world when both `cli` and `command` are declared; the slash command still uses `command`.

The `reason` field is required. Consent text uses it directly: the reason string, followed by "This lets it run as a command with your terminal's arguments, input and output."

On denial: the refusal is **at link time**, not a runtime "denied". A manifest that declares the `cli` world without `[capabilities.cli]` fails to load with `cannot link extension: the `cli` world's WASI command imports are refused: the manifest does not grant the `cli` capability`, before the component is instantiated, so a half-allowed command never runs. (wasmtime-wasi links the WASI CLI interfaces for every component because Rust's `wasm32-wasip2` standard library imports them; the host's load gate is what refuses the `cli` world by capability.) Nothing the `cli` capability grants covers filesystem, process, network or environment access - those remain their own capabilities.

### stream-guard

Grants the right to inspect the live model stream and cancel it with a corrective reminder when one of the extension's rules matches (gh #194). The world is opt-in (`worlds = ["hooks-stream-guard"]`); a manifest that declares the world without this grant is refused at link time, naming the capability and `[capabilities.stream-guard]`, before any store or instantiation.

```toml
[capabilities.stream-guard]
reason = "Inspects streaming replies and cancels a rule violation with a corrective reminder."
```

Import interface: `lca:host/fs`, `lca:host/log` and `lca:host/trust` (all already used by other worlds; the trust import is always granted and lets the guard keep untrusted project rules inactive). The world exports `hook-stream-guard.check-text(tail, window-dropped) -> verdict` where `verdict` is `continue` or `trip { rule-id, reminder }`. The host calls it for each text delta with a bounded tail of the stream ending at the newest delta; `trip` cancels the stream before the turn completes, emits a notice naming the rule id (and the reminder, never matched stream text), records an extension event, and queues the reminder as a follow-up for the next turn. The partial text already streamed stays in the transcript; the turn ends with the `cancelled` stop reason. A malformed answer, trap, error, timeout or slow guest is skipped for the remainder of that stream with one notice and the stream continues; the zero-guard case adds no per-delta await.

On denial: the world is refused at load by name, so an ungranted extension can never intercept or cancel a live stream. Consent line: the author's reason followed by "This lets it inspect the live model stream and cancel it with a corrective reminder when one of its rules matches."

### session-control

Grants the right to drive the active session (gh #135): queue a user prompt, abort the running turn, read the host's live session record, and switch sessions. The world is opt-in alongside the world the guest is invoked through (`worlds = ["command", "session-control"]`); a manifest that declares the `session-control` world without this grant is refused at link time, naming the capability and `[capabilities.session-control]`, before any store or instantiation.

```toml
[capabilities.session-control]
reason = "Drives the session from a browser mirror."
```

Import interface: `lca:host/session-control`, imported by the `command` world (additive: the host satisfies the import whether or not a guest calls it) and by the opt-in `session-control` world. Four calls:

- `submit-prompt(text)` - queue a user prompt into the active session. When no turn is running the next interface iteration starts a turn; while a turn runs the prompt queues as a follow-up for turn end. Returns once queued, never blocking on the interface loop.
- `abort-turn()` - cancel the in-flight turn and streaming completion; refused with `invalid` when no turn is running.
- `get-session-info()` - the record the host can answer honestly: `session-id`, `provider`, `model`, `context-used` (the footer's prompt-size figure: input plus cache read and cache write), `context-limit` (the model's published window), and `turn-running`. Every optional field is `none` where the host has no session or no honest value; a host with no session answers `none` fields and `turn-running = false`, never a panic.
- `switch-session(session-id)` - the same in-place switch the picker and `/resume` perform, refusing an unknown or missing id by name, and refusing while a turn is running.

The host answers from the live interface session, not a second copy: the `command` world runs on the extension driver while the interface waits for its plan, so the source validates against the snapshot the interface publishes each loop iteration, queues the action into a shared mailbox, and returns at once; the loop drains the mailbox on its next iteration and applies `submit-prompt` through the same submit ladder a typed prompt takes, `abort-turn` through the same cancel path as `Ctrl+C`, and `switch-session` through `switch_or_announce`. Every refusal is recorded in the extension's denial journal like any other capability denial.

The `reason` field is required. Consent text uses it directly: the reason string, followed by "This lets it submit prompts into your session, abort the running turn, switch sessions, and read the session's model and context usage."

On denial: the link gate refuses a declared world without the grant; a guest that calls the import without the grant at runtime (for example a command-world guest whose manifest never declared the world) gets a recorded `not-granted` refusal rather than a trap, and a host with no session source answers a named `io` error on the actions.

Scope: this slice is a flag capability. Scoped sub-grants (`["submit","abort","inspect","navigate"]`) are deliberately not part of it, nor is a separate `steer`/`fork` call, a guest-side session-event subscription, or SDK (non-WIT) bindings.

### screen

Grants the right to read the rendered session screen and send raw keys into the active interface (gh #168). The import lives on `lca:host/screen` and is imported by the `serve-http` world (additive: the host satisfies the import whether or not a guest calls it); the capability itself is a flag requiring a `reason`.

```toml
[capabilities.screen]
reason = "Mirrors the session screen in a browser."
```

Import interface: `lca:host/screen`. Two calls:

- `snapshot() -> result<option<frame>, error>` - the last painted frame: `{ cols, rows, lines }`, with the rows exactly as the renderer drew them (ANSI SGR kept so colour survives). Returns `ok(none)` when no live interface is attached (headless), never stale data. The host clamps rows, line length and total bytes (512 rows, 16 KiB per line, 512 KiB total) so a guest cannot pull an unbounded document.
- `send-keys(data: string) -> result<_, error>` - queue raw terminal key bytes into the live interface's input path, the same path physical keystrokes take. Returns once queued, never blocking on the interface loop; a full queue is refused with `io`, and empty/oversized data (16 KiB cap) with `invalid`.

The error variant is `not-granted`, `invalid`, or `io`.

Consent line: the author's reason, followed by "This lets it read the rendered session screen and send keys to the active session, including answers to permission and trust prompts."

On denial: the grant is checked on every call; an ungranted `snapshot` or `send-keys` is refused with `not-granted` and recorded in the extension's denial journal, and no screen data or key reaches the host source. A guest declaring the `serve-http` world keeps loading whether or not it maps the additive `screen` import; a rebuilt guest maps `"lca:host/screen@0.7.0": generate` in its `wit_bindgen::generate!` block.

Scope: this slice is a flag capability (no view-only or separate read/inject sub-grants); a guest's own view-only setting is enforced by the guest (as `extensions/webcontrol` does server-side on `POST /key`). The host snapshot is the visible frame the interface paints, not the raw scrollback log; the extension-facing browser mirror built on it (`extensions/webcontrol`) still uses polling because `serve-http` answers one request per response.

### browse

Grants the right to load web pages the user approves and the files those pages
need from other public sites (gh #771, ADR-0062). A **visit** is one approved
page; the host makes every connection and the guest never sees a socket.
Redirects are not followed: each hop is a request. The world is opt-in
(`worlds = ["tool-catalog", "browse"]`, or alongside whichever world invokes
the guest); a manifest that declares the `browse` world without this grant is
refused at link time naming the capability and `[capabilities.browse]`.

```toml
[capabilities.browse]
reason = "Loads documentation pages and their files in the built-in browser."
```

Import interface: `lca:host/browse` (`wit/deps/lca-host/browse.wit`). Visits:

- `open-visit(url, timeout-ms) -> result<u32, error>` - approve the page's host
  and return a visit id. Checks, in order: the manifest grant, the scheme
  (`http` or `https`), plain `http` refused for non-local hosts, deny rules,
  an already approved host (`live_adhoc_net`, with `www.HOST` and `HOST` one
  site; port 443 or a named port for public hosts, any port for local ones),
  and otherwise the same per-host question, saved answers, `--allow-host` and
  "all public sites" answer as `webfetch`. Local means `localhost`, a name
  under `.localhost` or `.local`, or an address in the canonical local ranges.
- `seal-visit(visit) -> result<_, error>` - from now on a host this visit has
  not contacted asks before its first contact. Call it before the page runs
  code the page itself did not bring.
- `close-visit(visit)` - end the visit and stop its requests.
- `start(visit, request) -> result<u32, error>` - start a request and return at
  once. `request` carries `method`, `url`, `headers` (one character per byte),
  optional `body`, `timeout-ms` (1 to 60000, resolve through last body byte)
  and `max-body-bytes` (at most 32 MiB). On a sealed visit a new host asks
  first, for at most the request's timeout.
- `wait(timeout-ms) -> result<list<u32>, error>` - finished request ids since
  the last wait; returns early when one is ready, empty after `timeout-ms` (at
  most 1000). With nothing running this is a sleep Esc can end, returning
  `cancelled`.
- `take(request) -> result<response, error>` - `{ status, headers, body }`
  once. Header values are byte-exact in both directions (one character per
  received/sent byte); `content-encoding` is not undone. The host drops
  `host`, `connection`, `content-length`, `transfer-encoding`, `keep-alive`,
  `upgrade`, `te`, `trailer`, `proxy-authorization` and `proxy-connection`
  from requests and adds LCA's `User-Agent` only when the guest sets none.
- `cancel(request)` - stop a request and forget it.

What a visit may reach:

| Target | Visit to a public site | Visit to a local host |
|---|---|---|
| visited host, another public host, HTTPS | allowed | allowed |
| public host, plain HTTP | refused | refused |
| same local host, any port, HTTP or HTTPS | - | allowed |
| another name of this computer (`localhost`, `127.0.0.0/8`, `::1`) | refused | allowed when the visited host is this computer too |
| any other local address | refused | refused |
| public name resolving to a local address | refused as rebinding | refused as rebinding |
| `.local` or `localhost` resolving to a public address | - | refused |
| host with a deny rule | refused | refused |
| uncontacted host after `seal-visit` | asks | asks |

Every refusal is recorded under `browse` in the extension's denial journal.
Local-target refusals use the text `a page on SITE may not reach HOST on your
network`; a public plain-http refusal says `plain http is refused for HOST;
use https`; an unapproved visit says `visiting HOST was not approved. Without
an interface, pass --allow-host HOST`. The host resolves and pins checked
addresses exactly as `net` does, and the debug log uses the same masked
`http.request`/`http.response` events.

Limits: 32 requests in flight, 256 unfinished or not-yet-taken requests,
128 MiB of finished bodies not yet taken, 64 open visits, 32 MiB per response
body (`limit`); timeouts must be 1..=60000 (`invalid`). Closing a visit stops
its requests, and the engine resets the table on a crash, disable or drop so no
page request outlives its guest. Ids are never reused.

Consent line: the author's reason, followed by "It opens web pages you approve.
A page you approve can load files from any other public website. HTTPS only,
except on your own computer and network." The host sees the guest's claims and
not the page; a dishonest extension with `browse` could reach any public site
after one approval, which is why the consent says so and why local addresses,
rebinding, `.local` and deny rules are still refused host-side.

### completion

Grants the right to ask the host for a response from whichever provider is currently active, rather than the extension making its own model call. Added in 1.0 by ADR-0015, having been deliberately deferred pending a real forcing case; the default compaction strategy's need to summarize well is that case.

```toml
[capabilities.completion]
reason = "Summarizes older parts of the conversation when compacting."
```

Import interface: `lca:host/completion`, imported by the `compaction` world and (gh #354) the `command` world. A request function taking a message list and returning a response, using the same typed shape the `provider` world's own streaming events resolve into. The host records the usage and cost of each request on the session record that caused it, a `compaction` record for a summarization call, so the spend shows up in session cost. Tool-driven completions attribute the same way: the turn installs its own backend into handles that carry none, stamps each call's spend onto its result (`extras.usage`), and folds it into the turn totals the stats sum (#49). Every request the host makes through this capability carries an explicit generation budget, riding the request's non-structural extras as `max-tokens`: `floor(0.8 × reserve)` derived from the same reserve the compaction trigger uses, so the budget scales with the model's published window (4096 only as the stopgap for an unknown reserve — `docs/compaction.md`'s rule). An endpoint's own default never decides when a summarization is cut; the strategy pairs the budget with a bounded, structured summary prompt, and a generation that still ends on the cap surfaces as a failure naming the number and, when it is our own budget that cut it, that it is ours (gh #169, gh #594).

This keeps the extension graph a star with the host at the center: an extension holding `completion` never calls another extension directly, it asks the host, and the host routes to the active provider. This is the reasoning already established in ADR-0008 for why extension-to-extension calls are not supported.

The `reason` field is required. Consent text uses it directly: the reason string, followed by "This lets it ask the current model for a response."

On denial: the request function returns a permission error.

### tools

Grants the right for one tool to call another through the host (gh
#77): orchestrator suites that coordinate other tools, the one case
that justified revisiting ADR-0008's no-extension-to-extension rule.
The star keeps the host at the center — the extension never calls
another extension directly, it asks the host, and the host runs the
nested call through the same validation, hooks, and permission
checks as a model-issued call.

```toml
[capabilities.tools]
reason = "Coordinates the suite's helper tools through nested calls."
```

Import interface: `lca:host/tools`. `execute-tool(name, arguments)`
runs one callable tool now (direct tools while active, codemode and
deferred tools whenever registered; never hidden or model-only
tools) and answers its result, never a rejection: unknown tools,
blocks, and failures all arrive as error results. The host assigns
`<parent id>/<n>` call ids, at most eight levels deep. `list-tools`
lists the callable tools (extension tools plus the session's active
built-ins); `set-active-tools` replaces the session's active set
(registered names apply, unknown names are ignored and reported);
`get-active-tools` reads it back. Gh #192 P2 adds two additive
members: `execute-tool-rich(name, arguments)` returns the same result
plus any `structured-content` (only when the tool declares an output
schema) and `images` (media type plus bytes), and `describe-tool(name)`
returns the callable tool's description, JSON Schema parameters,
optional output schema and namespace, or `none` for an unreachable
name. `lca:ext/types.tool-result` also gains an `images` field
(`image-content { media-type, bytes }`), so a guest tool can return
images alongside its text.

**Declaration and execution are one decision (gh #622).** A tool is
offered to the model and allowed to run by the *same* predicate, asked
with the same origin: the request's tool list and the executor's gate
both read `ExtensionRegistry::callable`, so a call for a tool the model
should not have been offered - a disabled extension's tool, a `hidden`
or `model-only` one, a `codemode` tool called directly instead of
through an orchestrator, a deactivated `active` entry, or a built-in
excluded with `--no-builtin-tools` - is refused with a named error
before it validates, prompts, or runs. Two predicates is how the
shipped asymmetry happened: declaration filtered on all of those and
execution filtered on none.

The `reason` field is required. Consent text uses it directly: the
reason string, followed by "This lets it list, activate, and call other
tools in the session."

On denial: every function answers the refusal. `execute-tool`
returns it as an error result (a guest cannot distinguish a denied
call from a failed one, by design); the refusal is recorded
(FR-EXT-9) either way.

The shipped `batch` extension (gh #54 slice 1) is the deterministic example:
it declares `[capabilities.tools]` with a reason, calls `execute-tool` for each
entry of a JSON list (1-32, sequentially), and returns a filtered, budgeted
summary instead of the raw nested outputs. It relies on the callable predicate
above and refuses a nested `batch` call by name. The shipped `js-host`
extension (gh #192 P2/P3) is the script example: its manifest declares
`[capabilities.tools]` and `[capabilities.fs]` (`workspace = "read"`,
`private = "read-write"` for dynamic `.js` extensions; no `net`, `process`,
`pty` or `ui` grant) plus the always-granted `log`, `state`, `session-turns`,
`ui-dialogs` and live `trust` imports. It registers `codemode`, which runs a
sandboxed QuickJS script whose `tools.<name>()` calls go through
`execute-tool-rich` and this same callable/permission/hook path; it refuses
recursive `codemode`, hidden/model-only/disabled/inactive tools by name, and
holds a 64-call cap. The P3 dynamic `.js` loader reads project
`<cwd>/.lca/extensions/js-host/*.js` only while `project-trusted()` is true and
global `~/.lca/private/js-host/*.js` from the extension's private scope, exposes
registered tools through `tool-catalog`, hooks through the `hooks` world, and
one `/js <file>.<command>` leaf through `command` (with `extras["dialogs"] =
"true"`), with `ctx.ui` mapped to `ui-dialogs`. A script's `lca.fs`/`lca.net`
calls inherit the manifest scopes, and an ungranted scope or `net` is refused
by name.

## A prompt is never asked on the interface's own thread

Some of what a guest runs is dispatched on the **TUI's thread**: a `ui` render, a
`ui` interaction, a command's `invoke`. A modal opened from there waits for the
loop to answer it, and the loop is the thread that is blocked — a deadlock the
guest cannot see and the user cannot break with `Esc`.

So the host marks those calls (`lca_tools::without_dialogs`, restored on every
exit including an unwind) and **both** interactive paths check the same
predicate:

| path | what it is |
|---|---|
| `ui-dialogs` | `confirm`, `select`, `input`, `editor`, `notify`, `questionnaire` — refused with "cannot ask a question while handling interface input; ask from a tool or hook instead" |
| the permission prompt | reached through `process.spawn`, `pty.spawn`, `net.request` — refused with the same sentence |

A refusal from either path is **recorded like any other** (it shows in
`lca ext info`'s denial count), never an allow and never a hang. Turning one into
an allow would be a privilege escalation dressed as a convenience; turning it into
a wait is the deadlock. A guest that needs an answer asks from a tool or a hook,
where no one is blocking the interface. The one command-shaped exception is
explicit: a command whose spec declares `extras["dialogs"] = "true"` (gh #224) is
invoked off the interface thread and its returned plan is polled, so the loop
stays free to answer its modal; a command without the declaration stays gated
exactly as above.


## Resource hints

A manifest may also carry a `[limits]` table, which is **not** a
capability and grants nothing: it hints at resource ceilings the host may
lower, up to the host maximums. `memory_mb` is mebibytes (1..512, default
64) and `fuel_per_call` is the execution budget for one call
(1,000..1,000,000,000,000; the host's default when the key is absent is
**25,000,000**, `DEFAULT_FUEL_PER_CALL`). `cancel_grace_ms` (0..2000, default
0) lets a cancelled call finish for that long and keep its instance.
`on_crash` is `"disable"` (default) or `"restart"`: restart discards the
instance and keeps the extension enabled up to three crashes in ten minutes.
`exclusive = true` (default false) runs at most one tool call of the
extension at a time so sessions share one instance. One of its tools cannot
call another of its own tools: a nested call is refused instead of waiting
for itself. The table applies whether
or not the manifest declares `[capabilities]`. See the authoring guide's
"Capabilities in practice" for the practical advice.

## Capabilities deliberately absent from 0.1

These come up in design discussion and are not in the first release. Each needs evidence from Phase 3 before it is added, following the pattern that already justified adding `net-local`, `pty`, and `completion` during design: a real, motivated case, not a speculative one.

Filesystem watching. Small and obvious in shape, and nothing in the 1.0 extension set needs it.

Outbound TCP to non-HTTPS endpoints on the public internet, with a host allow list. The main case is database and version control protocols. `net-local` covers the same transport gap for private-network addresses specifically; this entry covers the public-internet equivalent, which remains unadded because nothing in the 1.0 extension set needs it.

Clipboard access. Frequently requested in similar systems and rarely necessary, since a command can print text the user copies.

Long-lived background tasks that outlive a turn. This needs a lifecycle model that 0.1 does not have.

## Adding a capability

A new capability needs an ADR, an entry in this catalog, a section in the manifest schema, consent text, a denial behavior, an entry in the conformance extension, and a threat model update. The conformance entry has to cover the granted case, the denied case, and the parameter-mismatch case.

A capability that cannot be explained in one sentence of consent text is too broad. Split it or narrow it.
