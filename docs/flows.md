# Runtime flows

Version 0.1, 2026-09-20.

Six flows are hard to hold in your head from prose alone. Each one below has a diagram and the notes that the diagram cannot carry.

Diagrams use Mermaid. They render in most Markdown viewers and in the published document.

## From stored history to an outbound request

Before the main turn loop can call a provider, the host has to decide what messages actually go out. This is where compaction's cached view and the context-transform chain sit, both upstream of the "a turn with a tool call" flow below, which assumes this step has already happened.

```mermaid
sequenceDiagram
    participant Core as lca-core
    participant Session as lca-session
    participant Compact as Extension (compaction)
    participant Xform1 as Extension (context-transform)
    participant Xform2 as Extension (context-transform)
    participant Prov as Extension (provider)

    Core->>Session: read log for this session
    Session-->>Core: records, with any existing compaction markers applied
    Core->>Core: check token usage against configured threshold
    alt threshold crossed and a compaction extension is enabled
        Core->>Compact: compact(candidate range)
        Compact-->>Core: summary
        Core->>Session: append compaction record
        Note over Core,Session: durable. Future reads see this view<br/>without recomputing it.
    end
    Core->>Core: resolved message list, compaction already applied
    loop for each enabled context-transform extension, in order
        Core->>Xform1: transform(messages)
        alt rejected
            Xform1-->>Core: rejection(reason)
            Core->>Core: end the turn, surface the reason
        else transformed
            Xform1-->>Core: messages'
            Core->>Xform2: transform(messages')
            Xform2-->>Core: messages''
        end
    end
    Note over Core,Xform2: ephemeral. Nothing a transform returns<br/>is written back to the session log.
    Core->>Prov: stream-completion(messages'', tools)
```

Notes.

Compaction is threshold-triggered and rare by design; its result is written once and reused by every later read until usage crosses the threshold again. A context-transform extension runs on every single turn and touches nothing durable, which is why the two are separate worlds rather than one. See ADR-0015 for the full reasoning, including why a generic transform world, not a special hook power, is where something like skills injection or pre-send redaction belongs.

A rejection from any transform in the chain ends the turn before a provider is ever called, the same shape a hook denial already uses elsewhere in the design.

A compaction extension that summarizes well typically holds the `completion` capability to ask the host for a model response; a purely mechanical strategy, dropping the oldest turns or keeping only errored tool results, needs no such capability.

The message-count boundary between the compacted prefix and the dynamic suffix, computed at the top of this flow, travels with the request as the cache-boundary hint on the provider call. If a transform in the chain changes content inside that boundary relative to the previous turn's request, the host narrows what it reports for this turn rather than failing it, and records the divergence; see ADR-0017 and the cache behavior section of `docs/testing-plan.md`.

## A turn with a tool call

This is the main loop. Everything else in the agent exists to support it. It picks up after the context-assembly flow above has already produced the resolved message list.

```mermaid
sequenceDiagram
    actor User
    participant TUI as lca-ui
    participant Core as lca-core
    participant Hooks as Extension (hooks)
    participant Perm as lca-permissions
    participant Tools as lca-tools
    participant Prov as Extension (provider)
    participant API as Model API

    User->>TUI: types a prompt, presses Enter
    TUI->>Core: submit(input)
    Core->>Core: append user record to session log
    Core->>Hooks: pre-turn(context)
    Hooks-->>Core: continue
    Core->>Prov: stream-completion(messages, tools)
    Prov->>API: HTTPS request via net capability
    API-->>Prov: streamed response
    loop until end of stream
        Core->>Prov: next()
        Prov-->>Core: event
        alt text delta
            Core->>TUI: render partial text
        else tool call start / delta / end
            Core->>Core: accumulate arguments by call id
        end
    end
    Core->>Core: parse accumulated arguments
    Core->>Hooks: pre-tool-use(call)
    alt hook denies
        Hooks-->>Core: deny(reason)
        Core->>Core: append tool-result record, status denied
    else hook allows
        Hooks-->>Core: allow
        Core->>Perm: check(action)
        alt not covered by a grant
            Perm->>TUI: prompt
            TUI->>User: show action, ask
            User-->>TUI: allow once / allow always / deny
            TUI-->>Perm: decision
            Perm->>Perm: write to user grant store if always
        end
        alt approved
            Perm-->>Core: allowed
            Core->>Tools: execute(call)
            Tools-->>Core: result
        else denied
            Perm-->>Core: denied
        end
        Core->>Core: append tool-result record
    end
    Core->>Hooks: post-tool-use(result)
    Core->>Prov: stream-completion(messages including result)
    Note over Core,Prov: loop continues until the model stops<br/>without requesting a tool
    Core->>Hooks: post-turn-end(summary)
    Core->>TUI: turn complete
```

Notes the diagram cannot carry.

Argument accumulation belongs to the core, not the provider. The provider emits fragments with a call identifier and the core joins them. A fragment arriving with no open start event is discarded and recorded as a protocol error.

The permission check runs after the hook, not before. A hook that denies a call stops it without ever prompting the user, which is what makes a policy extension useful. A hook cannot approve something the permission layer would deny.

Cancellation can arrive at any point. The core aborts the in-flight provider call, writes whatever records are complete, and returns to the prompt. A tool already running is stopped through its own cancellation path, and a shell child process is killed. A running MCP call is released and its server is sent `notifications/cancelled`; the server process and its session keep running for the next call (gh #730).

The loop between tool result and the next completion is where a turn spends most of its wall clock time in practice, and it is bounded by a configured maximum iteration count to stop a model from looping on a failing tool (FR-CORE-9).

## Steering while a turn runs

The input stays editable during a turn. A message submitted then is queued, never injected mid-stream (ADR-0038):

```mermaid
sequenceDiagram
    actor User
    participant TUI as lca-ui (Chat)
    participant Core as lca-core
    participant Prov as Extension (provider)

    User->>TUI: types a prompt, presses Enter (turn running)
    TUI->>TUI: push to the pending band
    TUI->>Core: push to the steer queue (steer mode)
    Note over Core: ... current tool/model step finishes ...
    Core->>Core: drain the queue at the model-call boundary
    Core->>Core: append user record with queue:"steer"
    Core-->>TUI: UserInjected event
    TUI->>TUI: move it from the band to the transcript
    Core->>Prov: next completion carries the steered message
```

`Steer` joins the next model call; the settle point counts as a boundary, so a
steer that arrives during a round with no tool calls is delivered by that turn
instead of waiting for the next user prompt (gh #621). `FollowUp` (Alt+Enter)
waits and auto-runs at turn end, in submission order. An aborted turn returns the whole queue to the editor. The marker travels on the session record's `queue` field and in the message's `extras["queue"]`, so a `context-transform` extension can tell a steer from a follow-up. A steer never rewrites an in-flight stream; the ceiling is that it lands at the next boundary, not mid-step. A live stream guard that trips queues its corrective reminder as a `follow-up` here, so the next turn carries it (gh #194).

## Extension instantiation and capability resolution

This runs at startup for every enabled extension, before the first user input.

```mermaid
sequenceDiagram
    participant Core as lca-core
    participant Reg as Extension registry (on disk)
    participant Perm as lca-permissions
    participant Host as lca-ext-host
    participant WT as Wasmtime
    participant Ext as Extension component

    Core->>Reg: list enabled extensions for this project
    Reg-->>Core: entries with digest and manifest
    loop for each extension
        Core->>Host: load(entry)
        Host->>Host: read component bytes by digest
        Host->>Host: verify digest matches the lockfile
        alt digest mismatch
            Host-->>Core: refuse, report tampering
        end
        Host->>Host: load the compiled copy, or compile and save it
        Host->>Host: parse manifest, validate against schema
        Host->>Host: check declared abi against supported window
        alt abi unsupported
            Host-->>Core: refuse, report whether an update exists
        end
        Host->>Perm: resolve(manifest capabilities, project)
        Perm->>Perm: intersect declared with user-approved grants
        Perm-->>Host: granted set
        Host->>Host: build import table from granted set only
        Host->>WT: instantiate(component, imports, limits)
        alt an import the component needs is absent
            WT-->>Host: link error
            Host-->>Core: refuse, report the missing capability
        else linked
            WT-->>Host: instance
            Host->>Ext: initialize()
            Ext-->>Host: ready
            Host-->>Core: handle
        end
    end
    Core->>Core: register handles in the dispatch table
```

Notes.

The granted set, not the declared set, governs every call: the host links each capability interface the world carries in a denied state and raises it to the granted state, so an extension whose manifest declares more than the user approved gets the intersection and an ungranted call is refused with a recorded permission error (FR-PERM-3). An interface the world does not import at all is absent from the link, so it fails at load rather than at an unlucky moment later.

Native-linked extensions skip everything from the digest check through instantiation. They register directly and carry an unsandboxed label. This is the only path where the capability resolution does not run, and it is reserved for code that ships in the binary.

Resource limits are applied to the store at instantiation: a memory ceiling and a fuel budget per call. Both come from the manifest clamped to host maximums (512 MiB and 1,000,000,000,000 fuel; gh #769). The production default is 25M fuel per call (gh #236, measured 2026-10-10: a 12 KiB / 32-model Antigravity catalog lists for ~1.5M, a 49 KiB / 128-model one for ~6M, so the default covers ~150 KiB catalogs while every guest call stays bounded). A fuel trap answers the caller with an error, never silently: model listing warns loudly and falls back, and the margin probe pins half the budget against 4x today's catalog. A refused memory growth is reported with its MiB ceiling, not as a plain trap; `on_crash = "restart"` discards the instance and restarts up to three crashes in ten minutes instead of disabling on the first; `cancel_grace_ms` lets a cancelled call finish and keep its instance for up to two seconds; and `exclusive` serialises tool calls on one instance.

A trap during `initialize` disables the extension for the session and does not stop the agent from starting.

## The OAuth loopback flow

This is the flow that would need raw socket access if the host did not provide it. The extension never binds a port.

```mermaid
sequenceDiagram
    actor User
    participant Ext as Extension (provider)
    participant Host as lca-ext-host
    participant Listener as Host loopback listener
    participant Browser
    participant IdP as Authorization server

    Ext->>Ext: generate code verifier and challenge
    Ext->>Host: oauth.begin(redirect_path)
    Host->>Listener: bind on loopback, pick a free port
    Listener-->>Host: port
    Host-->>Ext: redirect_url, flow handle
    Ext->>Ext: build authorization URL with challenge and redirect_url
    Ext->>Host: oauth.open(authorization_url)
    Host->>Browser: open
    Browser->>IdP: authorization request
    User->>IdP: signs in and approves
    IdP->>Browser: redirect to loopback with code
    Browser->>Listener: GET /callback?code=...&state=...
    Listener->>Listener: parse query, serve a minimal done page
    Listener-->>Host: parameters
    Ext->>Host: oauth.await(handle)
    Host-->>Ext: parameters
    Ext->>Ext: verify state matches
    Ext->>Host: net.request(token endpoint, code, verifier)
    Host->>Host: check host against granted net patterns
    Host->>IdP: HTTPS token exchange
    IdP-->>Host: access and refresh tokens
    Host-->>Ext: response
    Ext->>Host: credentials.set(own namespace, tokens)
    Host->>Host: write to platform keychain or owner-only file
    Host-->>Ext: ok
```

Notes.

The host picks the port, not the extension. An extension cannot request a specific port, which removes a class of conflict and a class of abuse.

The listener binds on the loopback interface only and stops when the flow completes or times out, by default after 300 seconds. A timeout returns an error the extension handles.

The token exchange goes through the `net` capability and is checked against the granted host patterns like any other request. An extension that declares `oauth` without `net` fails manifest validation, because this step would always be refused.

State verification is the extension's job. The host returns the parsed parameters without interpreting them.

Tokens land in the credential store under the extension's own namespace. No other extension can read them, and they never enter the session log.

## The headless OAuth shape

On a remote or headless machine the browser cannot reach the loopback
listener, so `lca auth login --provider <name>` runs pi's paste shape
instead of the browser shape: the host prints the authorization URL the
extension asked to open, reads the pasted callback URL (or bare
`code=…&state=…`) from stdin, parses it with the one callback parser
(`login::parse_callback`, shared with the interface's manual fallback),
and delivers the parameters through `oauth_manual_callback` — the same
wakeup `oauth_await` gets from the listener, so the exchange and store
code is identical. The interface keeps the browser flow; when the
browser stays quiet for 8 seconds it offers the same paste prompt
(R4(c)), and a paste there delivers through the same seam. One parser,
one delivery, two prompts.

## The streaming pipeline

From a byte arriving on a socket to a character on screen.

```mermaid
sequenceDiagram
    participant API as Model API
    participant HostNet as Host net capability
    participant Ext as Extension (provider)
    participant Stream as Stream resource
    participant Core as lca-core
    participant Acc as Argument accumulator
    participant TUI as lca-ui

    API-->>HostNet: response chunk
    HostNet-->>Ext: body bytes
    Ext->>Ext: parse vendor stream format
    Ext->>Stream: queue typed events
    loop host drives the pull
        Core->>Stream: next()
        Stream-->>Core: event
        alt text-delta
            Core->>TUI: append to active area
            TUI->>TUI: render frame
        else reasoning-delta
            Core->>TUI: append to reasoning area if shown
        else tool-call-start
            Core->>Acc: open(call_id, name)
        else tool-call-arg-delta
            Core->>Acc: append(call_id, chunk)
            Core->>TUI: show progress for this call
        else tool-call-end
            Core->>Acc: close(call_id)
            Acc-->>Core: complete argument string
            Core->>Core: validate against tool schema
        else usage
            Core->>Core: record tokens and cost
            Core->>TUI: update status line
        else truncated
            Core->>Core: mark the turn truncated (stop reason `length`)
            Core->>TUI: banner: the answer was cut at the output limit
        else vendor-event
            Core->>Core: record, ignore if unknown kind
        else error
            Core->>Core: end stream, surface the error
        end
    end
    Stream-->>Core: end of stream
    Core->>Core: append assistant record to session log
```

Two rules hold at the byte level, and both are the same class: a stream must never
lose bytes and must never lie about what it received.

- **One parser, and it is incremental** (gh #624 §2). `lca_protocol::sse` is the only
  SSE reader in the tree: the chat-completions decoder, the Responses driver, the
  Anthropic one-shot decoder and the MCP envelope all drive it. Three copies existed and
  each was right about something the others were wrong about - the OpenAI pair split on
  `b"\n\n"` (so a CRLF stream buffered to EOF and a multi-line `data:` payload was
  parsed line by line), and the MCP copy worked only on complete bodies. The parser
  recognises `\r\n`, `\n` and `\r` line endings in any mix, joins several `data:`
  lines into one payload with `\n`, skips `:` comments, keeps `event:` out of the
  payload, and reassembles a boundary split across two reads.
- **Frames are split on bytes, never on decoded text** (gh #337). HTTP byte streams do
  not align with UTF-8 character boundaries, so the parser keeps bytes until a line ends;
  only a complete line is decoded. A codepoint may straddle two network chunks inside the
  buffer, which is harmless - decoding per chunk instead corrupts it into replacement
  characters.
- **End of stream flushes and reports** (gh #359). At EOF the trailing buffer is parsed:
  a tail carrying a `data:` line is a frame that lost its terminator, and anything else
  is surfaced as a transport error rather than dropped. A response whose body carried no
  frame at all is an explicit transport failure, never an empty assistant message - those
  two are indistinguishable downstream, and only one of them means "the model said
  nothing".

Notes.

The host pulls. The extension does not push. This keeps back pressure on the side that knows whether the interface can keep up, and it maps onto a native async stream later without changing the event variant.

Rendering is not one frame per event. The renderer coalesces on a frame interval, so a fast stream does not cost one redraw per token.

That interval is **16 ms (~60 FPS)** and it governs **background** work only (gh #370 flaw 3). There are two tiers, and the split is the whole design: a stream delta is *paced*, so a hundred deltas inside one window coalesce into the frame already queued rather than each costing a redraw — and a dropped tier-1 frame loses nothing, because the paint that eventually happens shows the latest state. Input is *not* paced: a keystroke, a paste, a mouse event or a resize **preempts** the interval and paints on the next pass, and it also cancels the stream frame that was queued behind it, so a keystroke never costs two repaints. Neither tier can starve the other — a stream is capped, and input is never queued behind it. The interval is one constant with one owner, and it never shortens the loop's idle wait: waking to check a deadline that cannot exist would be a spin, so an idle interface still paints nothing.

The same holds for **input** (gh #370 flaw 2). The loop takes every event that has already arrived before it paints once, so a fullscreen drag or a fast burst costs one frame rather than one per cell or per key. The drain is bounded: it never waits for more events, so it adds no latency to the first keystroke of a burst, and a producer that never stops cannot starve the frame — the loop paints with what it has and drains again next iteration. **Every drained event is still handled, in order**: nothing is coalesced away. A mouse burst is not collapsed to its last position, because the intermediate positions are observable to the gesture that builds a selection, and a per-kind rule ("mouse may collapse, keys may not") is a second contract for the next event kind to get wrong.

An unknown `vendor-event` kind is recorded and ignored. This is the case that exists so a new vendor concept does not force an ABI break. A `truncated` event is not an error and does not stop the turn early by itself: the partial answer stands, the turn reports `length` as its stop reason, and the interface appends the banner - which is why the case earned a type in 0.7 instead of riding the vendor event (gh #390, gh #581).

An `error` event ends the stream. The core decides whether the error is retryable and either retries with backoff (or after the delay the server asked for, up to `provider.retry_max_delay_ms`) or surfaces it, keeping the session open either way. Capacity names retry even when the provider flagged the failure non-retryable (gh #202): the shared `is_capacity_error` predicate (transient overload wording, HTTP 529) drives both the wire kits' mid-stream classification and the turn loop's retry override.

A stream that ends with a tool call still open is a **cut**, not a finished call (gh #624 §1). The decoders do not invent the missing `tool-call-end` - only the provider's own framing states that a call is complete (`finish_reason: "tool_calls"`, `content_block_stop`, `function_call_arguments.done`) - so the accumulator reports the call as **incomplete**, nothing of that batch runs, and the turn says so. The partial text is still persisted: it is the user's. The turn's reason is `error` with a message that names the cut, not `length` with the output-limit banner: a dropped connection and an exhausted budget need different words, because only one of them is fixed by raising `max_tokens`. For Chat Completions there is one more: a stream whose last `finish_reason` is `stop` has ended its calls, if their arguments are complete JSON (gh #735). That is judged when the stream ends, because one proxy sends `stop` after every chunk.

**A tool call id is a slot, not a list membership** (gh #624 §1). Each id keeps a state for the whole response - `open`, `closed`, or `discarded` - so a reused id cannot re-open a call that already ended, and a second start while open poisons the call (gh #305). Any recorded protocol violation refuses the whole batch: running the sibling calls of a batch whose other member was assembled across a reset boundary invokes a tool the model may never have asked for.

## Cancellation reaching a running extension call

The user can cancel at any point, including mid-call inside a WASM extension. This is what epoch interruption is for, distinct from the fuel budget used for resource limiting; see ADR-0014 for why the two are kept separate.

```mermaid
sequenceDiagram
    actor User
    participant TUI as lca-ui
    participant Core as lca-core
    participant WT as Wasmtime
    participant Ext as Extension instance (any world)

    User->>TUI: presses cancel
    TUI->>Core: cancel(turn)
    Core->>Core: mark turn cancelled
    par in-flight provider stream
        Core->>Core: abort the stream-consuming task
    and in-flight extension call, if any
        Core->>WT: increment epoch
        WT->>Ext: next yield point traps
        Ext-->>WT: unwound
        WT-->>Core: call result: cancelled
    and in-flight shell command, if any
        Core->>Core: kill child process
    end
    Core->>Core: append whatever records are complete
    Core->>TUI: turn cancelled, ready for input
```

Notes.

Epoch interruption does not wait for the extension's fuel budget to run out and does not depend on how generous that budget was. It traps at the instance's next yield point regardless, which is what makes cancellation latency a property of how often Wasmtime checks the epoch, not of an unrelated resource setting.

An extension whose call gets cancelled mid-write through the `fs` capability can be left with a partial write. The design does not guarantee atomicity across a cancellation; an extension author should treat this as a real possibility for anything it writes, not an edge case.

The three branches run concurrently, not in sequence: a cancelled turn does not wait for the provider stream to notice cancellation before also killing a shell command that was running alongside it.


## The login flow

`/login` with no argument opens a list picker (ADR-0033). The host asks
every *enabled* provider extension for its `login-options` and renders what
comes back - display name and host, nothing else - plus the user's named
custom endpoints from `<config>/provider-presets.toml` (D1's override
layer). With no options at all the host answers with the way out
(`lca ext install` / `lca ext enable`) instead of a phantom entry
(gh #188). The list is longer than the box for a provider with many
presets, so it scrolls and shows `[n/total]`; the extension-declared
"Custom endpoint…" stays reachable at the end.

Choosing a row runs that option's own field list. A preset declares its
fields (`api-key` for a bearer endpoint, nothing at all for a local
`auth = "none"` one, which signs in on selection); a custom endpoint
declares base URL, key, and model. One prompt at a time, and the masking is
per-field: a **key is asterisks and never renders**; a base URL or a model
id renders as typed, because typing those blind is worse than any leak of a
value that is not secret.

A subscription provider signs in by identity rather than by key. Such an
extension marks itself with `[login] identity = true` in its manifest, and
the host then synthesizes one `Sign in with <name>` row for it (gh #297);
the row's id is `sign-in` and it is the same id an extension may declare
itself. Selecting it runs the extension's `identity-login` flow instead of
opening a field list. Every provider with subscription auth therefore
appears in the picker even though it declares no options - before gh #297
the picker was empty for exactly the providers a new user most likely has.

Submit goes to the extension's `login-submit`, which stores the key in its
own credentials namespace and returns opaque `setting: value` pairs. The
host persists those without interpreting them, then offers the ad hoc `net`
grant naming the exact host when it falls outside the extension's manifest
vocabulary (FR-PERM-16). The extension may query `GET /models` during
submit; when the endpoint answers, `/model` offers its live list, and when
it cannot (a wrong key, or - on a first login - no `net` grant yet) the
preset's curated short list is the fallback (D2).

`/login <provider>` scopes the picker to one extension. `/login <option-id>`
skips the picker entirely and is the same journey, drivable from a script.

`lca auth ...` is the same surface without the interface (gh #72):
`auth check [--provider|--model] [--json]` probes credential state with
pi's exit table (0/1/2 = ready/not_ready/invalid), `auth login
--provider <name>` signs in (an API key resolves from the environment;
an OAuth flow prints its URL and reads the pasted callback from stdin —
the headless shape above), and `auth logout --provider <name>` signs
out. A check that cannot reach a self-probe resolves an API key like a
login would, including storing an environment key on first sight; it
never launches a browser or a paste prompt.

## `/attach` and its notice

`/attach <path>` stages an image for the **next** message and reports
"attached <hash8> - it goes with your next message" as a transient notice
(the hash prefix, not the path: it is the handle the stub and the store
share): it clears on the next redraw. The staging itself is durable - the
bytes are in the session's attachment store immediately, and
`lca session gc <id>` only reclaims a hash no resolved record references -
so a notice that has scrolled away is not evidence the attachment was lost.
The message that carries it shows the
`[image attachment <hash8>, <media>, <n> bytes]` stub, which is the
confirmation that it travelled.
