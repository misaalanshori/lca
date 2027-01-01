# Extension authoring guide

Version 0.1, 2026-09-20. Targets the current ABI line (0.x development window per ADR-0028; examples below show the line current at writing).

This guide builds an extension from nothing to a published artifact. It uses Rust for the examples because the tooling is furthest along there. The ABI is language-neutral, and the section on other languages covers what changes.

## What an extension is

An extension is a WebAssembly component plus a manifest. The component implements one or more WIT worlds. The manifest says which worlds it implements and which capabilities it needs.

The host loads the component, checks the manifest against what the user approved, builds an import table from the approved capabilities, and instantiates. Anything the manifest did not declare is not in the import table, so the extension cannot call it.

An extension is not a script and not a dynamic library. It cannot see the agent's memory, cannot call agent functions that are not in its import table, and cannot reach the operating system except through host imports.

## Before starting

Install a Rust toolchain, add the component target, and install the component tooling.

```
rustup target add wasm32-wasip2
cargo install cargo-component
cargo install wkg
```

`wkg` fetches WIT packages from a registry and publishes artifacts. `cargo-component` builds a Rust crate into a component.

Get the ABI package. It holds the WIT definitions for every world, and you
vendor it into your crate rather than fetching it from a registry — see
[Getting `wit/`](#getting-wit) below for why, and for the one command.

## Getting `wit/`

`wit/` is **the whole contract**. Worlds, interfaces, records, and the host
imports they reference all live there; nothing else from this repository is
needed to build an extension. You do not install it and you do not generate it —
you copy it next to your crate and point `wit_bindgen::generate!` at the path.

Two facts decide which copy to take.

**The package line names the ABI line, not the release.** Every `wit/*.wit` starts
`package lca:ext@0.7.0;`, and the host's line is `0.7` (`ABI_VERSION` in
`crates/lca-ext-abi`). Manifest `abi = "0.7"`. A patch release does not move
this: `docs/abi-versioning.md` moves the label only for a real interface change,
and a **released line is frozen**, so the next interface change opens the next
line. The 0.7 line opened exactly that way (the `ui-dialogs` questionnaire), and
`v0.6.0`'s snapshot is 0.6 and stays 0.6 — vendoring that tag gives you a 0.6
contract, which a 0.7 host accepts by manifest but cannot link without a rebuild.

`wit/` also vendors the wasi 0.2.12 WIT packages under `deps/wasi-*` so the
`cli` world's `wasi:cli/run` resolves offline; copying `wit/` copies them.

**A release tag is a snapshot, so its `wit/` can lag the line.** Publishing a
release does not rewrite `wit/`, and the extras imported since the last tag are
not in it. `v0.6.0`'s `wit/world-tool.wit` has no `lca:host/net` import, which the
current line does. That is why the command below checks out the tag and then tells
you to confirm the world you need is actually there.

### The path that works

Vendor from a checkout at the tag you are targeting. From your crate's parent
directory:

```
git clone --depth 1 --branch v0.7.0 --filter=blob:none --sparse \
    https://github.com/misaalanshori/lca.git lca-wit
cd lca-wit && git sparse-checkout set wit && cd ..
cp -r lca-wit/wit ./wit
rm -rf lca-wit
```

That leaves a `wit/` containing `types.wit`, the `world-*.wit` files, and
`deps/lca-host/` — the host import interfaces the worlds reference. `deps/` is
part of the contract and must be copied with the rest; a `wit/` without it does
not resolve.

Confirm it before you write code against it:

```
wasm-tools component wit wit/ | head -1
# package lca:ext@0.7.0;
```

If you are targeting the moving line rather than a release, clone the default branch
instead of a tag — the `--branch v0.7.0` above becomes no branch flag at all, and
you get whatever `main` holds today. Prefer a tag when you want a fixed contract
and the default branch when you need an import that landed after the last release;
the `grep` above tells you which you have. Do not reach for the repository's
`unstable` tag: it is a release-channel marker, not a branch that tracks `main`.

### Why not `wkg get`

Earlier revisions of this guide told you to run
`wkg get lca:ext@0.7.0 --format wit --output wit/`. **Nothing serves that
package.** No registry is named anywhere in this repository, and the release
pipeline publishes built *components* to `ghcr.io/misaalanshori/lca/<name>` —
never the WIT package itself. The command resolves against the default registry
(`ghcr.io`) at `lca/ext`, a namespace this project does not own, so it fails.
The vendoring path above is the supported route; if a registry is published later,
this section will name it.

Two things are worth knowing if you try anyway, because they explain the error
rather than leaving you to guess at it. `lca:ext` depends on `lca:host`, and
`wkg` refuses to build a package whose dependencies do not resolve — you would
have to publish `lca:host` first. And the package namespace would have to match
an account that owns it on the registry, because `wkg` maps `lca:ext` to the
repository `lca/ext`; the real push is blocked on that, not on the tooling.

## A first extension: a tool

The smallest useful extension implements the `tool` world. It adds one callable tool to the agent.

Create the crate. Either tool works, and the rest of this guide does not care
which you picked.

```
cargo component new --lib word-count
cd word-count
```

`cargo component new` writes the `[package.metadata.component]` table for you. If
you do not have `cargo-component` installed, plain cargo is enough — add that
table yourself in the next step:

```
cargo new --lib word-count
cd word-count
```

Point the manifest at the world and declare the two crates the code below
needs. In `Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
wit-bindgen = "0.41"
serde_json = "1"

[package.metadata.component]
package = "example:word-count"

[package.metadata.component.target]
path = "wit"
world = "tool"
```

The `[package.metadata.component]` table is `cargo-component`'s; `cargo component
build` reads it and is the shortest route. If you would rather not depend on
`cargo-component`, the same crate builds with plain `cargo build --target
wasm32-wasip2 --release` — `wit_bindgen::generate!` reads `path` and `world`
directly and ignores the metadata table. Every command in this guide was run the
plain-`cargo` way, so both work.

Implement the two exports. `tool-schema`'s `get-schema` describes the tool to the
model; `execute`'s `run` does the work. Both are exported *interfaces*, so the
`Guest` traits live under `exports::lca::ext::`.

Two details will stop you if you do not know them. The `lca:host/*` imports must
be mapped to `generate` in the `with:` block — without it the macro refuses with
`missing 'with' mapping for the key lca:host/log@0.7.0`, because it will not
guess whether you want the generated bindings or your own. **Map exactly the
imports your `wit/` declares, no more and no fewer**: an extra entry is refused
with `unused remappings provided via 'with'`, which is what happens if you copy
this block against an older tag whose world has fewer imports. List them:

```
grep -h 'import lca:host' wit/world-tool.wit
```

And `ToolResult` is a plain record (`call-id`, `status`, `content`,
`truncated`, `extras`), not a constructor: there is no `ToolResult::text`. `status`
is the `tool-status` enum since the 0.7 line's gh #149 change - `ToolStatus::Ok`,
not `"ok"` (see "The closed vocabularies" below).

The block below matches the imports on the **current line**, which is what cloning
the default branch gives you. If you vendored a release tag instead, compare it
against `grep -h 'import lca:host' wit/world-tool.wit`: a 0.6-era tag declares no
`lca:host/net` line and its keys read `@0.6.0`. The keys must match the version
your `wit/` advertises — a mapping spelled `@0.6.0` against a 0.7 `wit/` is
refused, and so is one for an interface that world does not import.

```rust
wit_bindgen::generate!({
    path: "wit",
    world: "tool",
    with: {
        "lca:host/log@0.7.0": generate,
        "lca:host/fs@0.7.0": generate,
        "lca:host/process@0.7.0": generate,
        "lca:host/pty@0.7.0": generate,
        "lca:host/ui-dialogs@0.7.0": generate,
        "lca:host/tools@0.7.0": generate,
        "lca:host/resources@0.7.0": generate,
        "lca:host/state@0.7.0": generate,
        "lca:host/net@0.7.0": generate,
    },
});

use exports::lca::ext::execute::{Guest as ExecuteGuest, ToolResult};
use exports::lca::ext::tool_schema::{Guest as SchemaGuest, Schema};
use lca::ext::types::{ToolCall, ToolStatus};

struct Component;

impl SchemaGuest for Component {
    fn get_schema() -> Schema {
        Schema {
            name: "word_count".to_string(),
            description: "Count words in a file in the workspace.".to_string(),
            parameters: r#"{
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Path relative to the workspace root." }
                },
                "required": ["path"]
            }"#
            .to_string(),
            extras: Vec::new(),
        }
    }
}

impl ExecuteGuest for Component {
    fn run(call: ToolCall) -> ToolResult {
        let reply = |status: ToolStatus, content: String| ToolResult {
            call_id: call.call_id.clone(),
            status,
            content: Some(content),
            truncated: false,
            extras: Vec::new(),
        };

        let args: serde_json::Value = match serde_json::from_str(&call.arguments) {
            Ok(v) => v,
            Err(e) => return reply(ToolStatus::Error, format!("bad arguments: {e}")),
        };

        let path = match args["path"].as_str() {
            Some(p) => p,
            None => return reply(ToolStatus::Error, "path is required".to_string()),
        };

        match lca::host::fs::read("workspace", path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                reply(
                    ToolStatus::Ok,
                    format!("{} words", text.split_whitespace().count()),
                )
            }
            Err(e) => reply(ToolStatus::Error, format!("cannot read {path}: {e}")),
        }
    }
}

export!(Component with_types_in self);
```

That block is not illustrative — it is extracted from a crate that builds for
`wasm32-wasip2` against a vendored `wit/` and registers as `word_count` in a real
host.


### The `worlds` list

`worlds` must name worlds that exist. An unknown name is refused at parse,
before anything is installed, and the error names what you wrote, lists the
vocabulary, and suggests the nearest match:

```
unknown world `contxt-transform` - did you mean `context-transform`?
Known worlds: `tool`, `tool-catalog`, `command`, `hooks`, `hooks-message`, ...
```

This is deliberate and load-bearing. A typo that is accepted silently installs an
extension that matches no world: the install succeeds, nothing errors, and the
extension does nothing — which costs far more to diagnose than a refusal costs to
fix. The vocabulary is:

| World | What it does |
|---|---|
| `tool` | one callable tool (`get-schema`, `run-tool`) |
| `tool-catalog` | a suite of tools with exposure and namespaces (gh #77) |
| `command` | one slash command |
| `cli` | run the registered CLI verb as a WASI command with argv, stdio and exit status (gh #171); an optional `cli-spec` export names the verb for a `cli`-only extension |
| `session-control` | opt into the capability-gated session-control interface (gh #135) |
| `hooks` | the six frozen hook points |
| `hooks-message` | observe and replace finalized messages |
| `hooks-tool-call` | mutate or block tool calls compositionally |
| `hooks-tool-result` | mutate tool results compositionally |
| `hooks-stream` | observe normalized provider stream events |
| `hooks-stream-guard` | live mid-stream rule interception (gh #194) |
| `hooks-settle` | append entries and continue once before settling |
| `hooks-compaction` | veto compaction, observe its failure |
| `hooks-cache` | reserved for a vote on refreshing an idle prompt cache; **not called yet** |
| `hooks-trust` | vote on project trust |
| `provider` | models, streamed completions, account identity |
| `compaction` | replace a record range with a summary |
| `context-transform` | reshape or reject the outgoing message list |
| `ui` | render a widget tree into the four regions |
| `tool-renderer` | draw the transcript cards for named tools (gh #407 §4.4) |
| `serve-http` | answer HTTP requests on the host's own loopback listener (gh #363) |
| `editor-component` | draw the composer's body rows, keeping every host key (gh #407 §4.4) |
| `autocomplete-trigger` | own trigger prefixes and answer completion queries in the prompt editor (gh #408) |
| `browse` | opt into the capability-gated page-visit interface (gh #771) |

The `hooks-*` names are a **fixed set**, not a `hooks-` prefix: `hooks-tpyo` is
refused exactly like any other typo, because a prefix rule would accept it.

Each world may appear once; `worlds = ["tool", "tool"]` is refused rather than
silently deduplicated. `worlds = []` is legal only alongside `resources`, and
means a data-only extension (ADR-0030). The same vocabulary is published as an
`enum` in [`schemas/extension-manifest.schema.json`](../schemas/extension-manifest.schema.json)
for editor autocompletion, and a test keeps the two in step.

Write the manifest as `extension.toml` next to `Cargo.toml`.

```toml
name = "word-count"
version = "0.1.0"
abi = "0.7"
worlds = ["tool"]
description = "Counts words in a workspace file."
license = "MIT"

[capabilities.fs]
workspace = "read"
```

Build it.

```
cargo component build --release --target wasm32-wasip2
```

Install it from the local path and try it.

```
lca ext install ./target/wasm32-wasip2/release/word_count.wasm --manifest ./extension.toml
```

The agent shows the capability prompt before it writes anything. It says the extension wants to read files in the project. Approve, start a session, and ask the model to count the words in a file.

## The schema and the model

The `parameters` field is a JSON Schema and the model reads it. A vague description produces wrong calls. Two rules matter more than the rest.

Describe when to use the tool and when not to. Models pick tools by description, not by name. A description that says what the tool does and nothing about when to reach for it gets called at the wrong times.

Constrain the parameters. An enum with three values produces better calls than a string with three values named in prose.

The host validates arguments against this schema before it calls `execute`. An argument that fails validation never reaches the extension. The vocabulary it enforces is `type` (a name or a union of names, so `["string", "null"]` makes a field nullable and both arms are accepted), `enum` (checked whether or not `type` is present, which is what makes `{"enum": ["project", "global"]}` meaningful on its own), `required`, `properties`, and `items`. Validation recurses on the *value*: an object admitted through a union still has its `required` and `properties` checked, and a schema with no `type` at all still validates the `properties` it declares. A type keyword the host does not model is not a rejection.

### The closed vocabularies

Six facts cross the ABI as **enums**, not strings (gh #149, ADR-0054). The case names
are the wire strings, so nothing you read in a log changed - but the compiler now
checks what used to be a comment, and a spelling the vocabulary does not contain no
longer compiles.

| Where | Enum | Cases |
|---|---|---|
| a tool result's `status` | `tool-status` | `ok`, `error`, `denied`, `timeout` |
| a message's `role` | `message-role` | `system`, `user`, `assistant`, `tool` |
| a UI region (`render`/`handle`'s argument) | `ui-region` | `status-line`, `footer`, `panel`, `modal` |
| `on-post-turn-end(status)`, a settle summary's `status` | `turn-status` | `ok`, `error` |
| a session record's `kind` | `session-kind` | the log's twenty `t` tags |
| a nested call's parent | `tool-call.parent` | an `option<string>`: the call that made this one |

Two rules follow from the change, and both are load-bearing:

- **Do not write a `_ =>` arm over one of these.** A catch-all is what the change
  removed: `tool-result.status` used to fall through to `error`, so a guest that wrote
  `"Ok"` reported a failure the model then acted on. If a case needs handling, handle
  it; if it does not, let the compiler make you say so.
- **A nested call's parent is `call.parent`, not a split of `call.call-id`.** The id
  is still `<parent id>/<n>` - that is the log's linkage - but the record carries the
  parent as its own field, and reading it out of the id is guesswork the ABI no longer
  asks for.

The two closed sets that stay strings are `tool-spec.exposure` (additive by design: a
new exposure is a new value a newer host accepts, and an unknown one is already
refused) and `trust-decision.trusted` (an unknown vote already fails safe as
undecided). Everything else in a record `body` is still JSON text: the kind is typed,
the body is not.

### Structured results

A tool may return structured data beside its text, and may **declare** the shape
of that data. The declaration is a field (gh #353, ADR-0053); the payload is a
result key, because a payload is arbitrary JSON by definition and a WIT variant
cannot carry "whatever shape this tool declares":

```rust
// the declaration, in get-schema() (or in each get-tools() entry)
Schema {
    name, description, parameters,
    output_schema: Some(r#"{"type":"object","properties":{"answer":{"type":"integer"}},"required":["answer"]}"#.to_string()),
    extras: Vec::new(),
}
```

and in the result's `extras`, the matching document under `structured_content`:

```rust
result.extras.insert("structured_content".to_string(), r#"{"answer":42}"#.to_string());
```

The model reads `content` as text; programmatic callers read `structured_content`
verbatim, including on error results, which keep their data.

**The host validates the payload against the declaration** at the boundary, and a
payload that disagrees is **refused as an error** - the whole result, naming the
failing path:

```
tool `report` returned a structured result that does not match its declared output schema:
  at $.answer: expected integer, found string
  the extension's schema and its payload disagree; rebuild the extension against this
  host's `wit/` (docs/extension-authoring.md, "Structured results") or fix the payload
```

It is not quietly degraded to the text version: if the payload disagrees with the
declaration, the tool has already failed, and the reader who could fix it is you.
**Absent means unvalidated**, which is exactly the behaviour before the field
existed - a tool with no structured result should declare nothing. A declaration
the host cannot parse refuses the registration rather than acting like no
declaration at all.

**The vocabulary is the same one the argument path enforces** - `type` (a name or a
union of names), `enum`, `required`, `properties`, `items` - and a keyword the host
does not model **matches everything**. A schema written with `oneOf`, `$ref`,
`patternProperties` or a numeric bound is therefore weaker than it looks: it checks
what the host understands and passes the rest. Model what you mean with the
vocabulary above, or expect the check to be partial.

Single-tool guests declare hints the same way they always have: a JSON object under
the `annotations` extras key lands on the registered spec, where the permission
prompt can show it. **The keys are MCP's camelCase** —
`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint` —
which is the spelling every MCP server and every real payload uses. The
older snake_case spelling (`read_only_hint`, …) is still accepted, so a guest
written against the previous documentation keeps working, but camelCase is what
to write and the only spelling emitted. An unknown key is ignored rather than
fatal: a hint is display metadata the permission layer never decides on, so a
hint MCP adds later cannot break your guest. Suite (`tool-catalog`) guests
declare both structurally.

### Result images and rich nested results (gh #192 P2)

`lca:ext/types.tool-result` carries an additive `images: list<image-content>`
field (`image-content { media-type, bytes }`), mapped by the host onto the
protocol `ToolResult.images` for both tool worlds. Adding a record field is
breaking, so every tool-world guest rebuilds against the open 0.7 line; a
guest that returns no images constructs `images: Vec::new()`. An orchestrator
reads a nested tool's text, declared structured payload and images through the
additive `lca:host/tools` functions `execute-tool-rich(name, arguments) ->
nested-rich-result { call-id, is-error, content, structured-content,
images }` and `describe-tool(name) -> option<tool-description>` (name,
description, JSON Schema parameters, optional output schema, optional
namespace). `execute-tool` and `list-tools` keep their existing shapes;
`describe-tool` answers over the same callable set as `list-tools` (active
direct tools, codemode and deferred tools, plus the active built-ins — never
hidden, model-only, disabled, inactive or unknown tools). The `tool` world
also imports the always-granted `lca:host/session-turns` interface so a guest
can key its own `state` documents by `session-id()`.

## Tool suites, exposure, and namespaces

One component may register a whole suite: declare the `tool-catalog`
world and return every spec from `get-tools`, each dispatched by name
through `run-tool`. A guest declaring both worlds serves everything
through the catalog; a guest exporting only `get-schema`/`run` keeps
loading exactly as before, wrapped as one `direct` tool with no
namespace.

`exposure` controls how the model reaches a tool. Only `direct`
tools are declared to the model. `model-only` tools never are and
never run nested either: host-side tools the model neither sees nor
calls. `codemode` tools are callable whenever registered and listed
for codemode-style callers. `deferred` tools are found through
discovery instead: the model calls the built-in `tool_search` with a
keyword, the hits activate, and the next request declares the newly
active `direct` tools and the newly discovered `deferred` ones. `hidden` tools are registered but unreachable:
not declared, not callable, not searchable. Re-register `hidden` to
withdraw a tool. An unknown exposure refuses the whole registration,
naming the value.

`namespace` (`name`, `description`, `instructions`) groups related
tools the way MCP servers do: discovery lists a namespace under one
heading with its description, and `instructions` holds the longer
guidance discovery surfaces but declarations never carry.
`annotations` (the four MCP hints) travel on the spec for the model;
the host's permission layer never decides on them — a hint is not a
bypass.

The active set is dynamic: `setActiveTools`-style replacement takes
only registered names (unknown names are ignored and reported), and
the host records the change in the transcript before the next model
request. Orchestrator tools call other tools through the `tools`
import (`execute-tool`, `execute-tool-rich`, `list-tools`,
`describe-tool`), declared via `[capabilities.tools]` with a reason.
The host assigns `<parent id>/<n>` call ids, so events carry the linkage
without the guest threading it; the parent's result keeps a bounded record of
the nested calls (the first entries win). Nested calls run the same
validation, hooks, and permission checks as model-issued calls, at most eight
levels deep, and never reject: unknown tools, blocks, and failures all arrive
as error results. `list-tools` and `describe-tool` cover the callable set:
active direct tools, codemode/deferred tools, and the session's active
built-ins, never hidden, model-only, disabled or inactive tools.

## Bridging an MCP server

> **MCP is not an extension any more** (gh #418, ADR-0047). It lives in
> `crates/lca-mcp` as a first-class internal subsystem, its WASM guest is gone,
> and it is no longer published as `mcp.wasm`. This section stays because the
> *shape* is still the best worked example of what a tool-catalog guest can
> express - but read it as a design precedent, not as a recipe for wrapping a
> third-party service. The `tool-catalog` world exports no `net`, `oauth`, or
> `credentials`, which is why every transport past stdio had to be native and
> why the extension boundary eventually had to go.
>
> If you want to **use** MCP rather than understand why it stopped being an
> extension, the guide is [`docs/mcp.md`](mcp.md): `mcp.json`, both transports,
> OAuth, exposures, the `/mcp` manager, and the `lca mcp` verbs.

The shape, as it was built: spawn the server through `process`, speak
newline-delimited JSON-RPC over its pipes (`initialize`, the
`notifications/initialized` handshake, `tools/list`, `tools/call`),
and serve each tool under pi's `mcp__<server>__<tool>` name with
the server's annotations carried across. One long-lived child per
server; killing the bridge kills the tree. The spawn passes the
same permission prompt as a model-requested command, so a declined
server never starts and the denial is recorded - per-call arguments
flow to an already-approved server, and every call runs through the
turn's hooks like any other tool.

## Speaking a protocol over `process`

An extension can wrap an external program that speaks a line protocol (the
`mcp-server` extension is the worked example, gh #645). Declare `process` with a
`programs` allowlist so the install consent names the command, spawn it through
the import, and write/read newline-delimited frames on its pipes. Two rules make
it survive a real server: match replies by their request id only (a notification
or an unknown id is dropped), and read with `read-stdout-until` so a server that
never answers ends in a named timeout instead of blocking the turn. The working
directory is a scope name from the `fs` vocabulary, so declare that scope as well
as `process`. Your guest's tool names become the extension's tools; there is no
second `/mcp` surface for a server you own.

If you are writing your own extension against an MCP-like backend, the parts
that generalize are the naming scheme, the exposure vocabulary, and the
per-spawn prompt; the transport and credential layers cannot live in a guest
and belong in the host.

A remote server rides streamable HTTP over `net`: JSON or SSE
envelopes, the `Mcp-Session-Id` round-trip, pi's transient retry on
the idempotent reads (calls never retry), and the configured
per-request timeout bounding the whole exchange. OAuth is the
provider pattern: dynamic registration (or a configured client),
the PKCE loopback flow through the `oauth` capability, tokens in
the `credentials` namespace keyed by name and URL, proactive
refresh near expiry, one reactive refresh on 401, purge on
`invalid_grant`, and step-up scopes remembered into the next
sign-in. A static `Authorization` header disables OAuth, exactly
like pi.

### Configuration

`mcp.json` lives beside the config: user-level next to the data
dir, project-level at `<cwd>/.lca/mcp.json` (read only when the
project is trusted, the config file's own rule). A project entry
with a transport adds or replaces the server; one without only
overrides `enabled`, `exposure`, `toolExposure`, and `description`
of a user-level server. Invalid entries are reported at startup
and skipped, never blocking the rest.

```json
{
  "mcpServers": {
    "echo": {
      "command": "python3",
      "args": ["echo-server.py"],
      "env": { "API_TOKEN": "${ECHO_TOKEN}" },
      "cwd": "./servers",
      "exposure": "direct",
      "description": "Echo."
    },
    "docs": {
      "url": "https://example.com/mcp",
      "headers": { "Authorization": "Bearer ${DOCS_TOKEN}" },
      "timeout": 30
    }
  }
}
```

`${NAME}` expands from the process environment in commands, args,
`env` values, headers, and secrets. `!command` values are refused
(executing config content is a trust hole) and the legacy SSE
transport is rejected.

A stdio server's `env` **overlays** the inherited environment: the
child keeps `PATH`, `HOME`, and everything else, and the listed
variables are added on top (pi's rule). A server whose `env`
replaced the environment could not run anything, so "set these"
always means "in addition to".

`cwd` is a **directory path**, not a scope name: a leading `~`
expands to your home, and a relative path resolves against the
session working directory. It is resolved through the `workspace`
scope, so `..` and absolute paths cannot aim a server outside it;
no `cwd` means the session working directory. A server that dies
during the handshake reports the last 2 KB of its own stderr, so
`/mcp` can say why it exited.

### Managing servers

`/mcp` prints every server with state, tools, and source; its
verbs act: `reconnect`, `enable`/`disable`, `exposure` (set or
cycle direct → codemode → deferred → hidden), `login` (background
OAuth; the browser opens where one exists), `logout`. Enable and
exposure edits persist to the defining file - a user-level server
edited under a trusted project writes a knob-only project
override, and later edits stay there. `/reload` re-reads the files.
Shell management (`lca mcp ...`) waits for the CLI-delegation
mechanism (#171, 0.7); until then the files stay hand-editable.

### Exposure and resources

The server default is `codemode`; `toolExposure` overrides per
tool (exact names win, then `*` patterns). Deferred tools surface
through `tool_search` and declare on activation; hidden tools never
register. Servers offering resources add `list_mcp_resources`,
`list_mcp_resource_templates`, and `read_mcp_resource` at the
widest such server's exposure. Text reads as text, images ride the
image lane, other bytes stage to a file whose path the model
receives. Reachable non-direct servers list under `## MCP servers`
in the system prompt with one line on how their tools are reached.

The sandboxed twin serves server tools over stdio; remote servers
and the resource trio stay native until server URLs have a managed
path to the guest (a `net` import on the `tool-catalog` world is a
WIT change, deferred under the freeze).

On the stdio transport, the reader takes the first message that carries the request's own `id`; JSON-RPC notifications (`method` with no `id` — `notifications/message`, `notifications/progress`, `notifications/tools/list_changed`) are ordinary MCP traffic and are discarded rather than mistaken for the reply. A response carrying a *different* `id` is a desync, not noise: it fails loudly and names the id, because a single-outstanding-request pipe cannot legitimately see one.

## Other worlds

The `command` world adds a slash command. It imports the two capabilities a command
needs to *do* something with the session - `lca:host/completion` (one-shot model calls)
and `lca:host/fs` (scoped files) - plus `lca:host/session-turns` (see below),
`lca:host/state`, `lca:host/net`, `lca:host/session-control`, `lca:host/credentials`
(additively, since gh #168 slice 3) and `lca:host/ui-dialogs`. All are imports: the
host satisfies them, and the manifest's grants are what raise `completion`/`fs`,
`net` and `credentials` from their denied default; `state`/`session-turns` are always
granted and an ungranted `credentials` call is a recorded `not-granted` refusal.

The spec function returns a name, an
argument hint, and a **typed** completion - `none`, `file`, or `candidates(list<string>)`
from which the editor completes the argument - and the invoke function takes the
argument string and returns an **ordered plan** of effects (gh #123, ADR-0051):

```wit
variant effect {
  insert-text(string),      // an editor edit; the plan continues
  submit-prompt(string),    // puts the text in the editor and submits it (the plan stops)
  send-message(string),     // submits its own text; the editor is untouched (the plan stops)
  switch-session(string),   // through the session switch /resume uses (the plan stops)
  set-model(string),        // through /model itself
  show-widget(string),      // a notice line; the plan continues
  confirm(string),          // ask yes/no; on yes the plan continues after it
  none,                     // a no-op member, so "nothing" is stated rather than omitted
}

run: func(argument: string) -> list<effect>;
```

The host runs the list in order and stops at the first effect that cannot proceed -
that is the whole contract, and it is why `confirm` is a *gate in the plan* rather
than a list of its own (WIT has no recursive types; a decline is simply where the
plan stopped). A plan longer than 32 effects stops with a notice, because the plan is
your data and one keypress must not paint a thousand lines.

A worked example - confirm, then send, then note it:

```rust
impl InvokeGuest for Deploy {
    fn run(argument: String) -> Vec<Effect> {
        vec![
            Effect::ShowWidget(format!("deploying {argument}")),
            Effect::Confirm(format!("deploy {argument} to production?")),
            Effect::SendMessage(format!("deploy {argument}")),
            Effect::ShowWidget("queued".to_string()),
        ]
    }
}
```

Declaring a completion is worth doing: unlike before gh #123, the field now reaches
the editor **and** shell completion (`lca __complete`, gh #171 slice 4).
`candidates` filters its own list by the typed prefix and names your extension as
the row's provenance; for shell completion `candidates(list)` prints matching
items one per line, `file` prints nothing (the shell falls back to filenames), and
`none` prints nothing. `file` walks the workspace through the same walk the `@`
trigger uses in the editor; an empty candidate list is legal and completes
nothing.

**The same command is also an `lca` subcommand (gh #171, slice 1).** Installing
the extension registers the command under `<extension>.<name>` — the name the slash
route knows it by — and the shell can run it:

```sh
lca <extension>.<name> [text...]
```

There is nothing extra to declare: the `command` world's `get-spec` name and
`run` export are the whole surface. By default the CLI joins the words after the
verb with single spaces and passes that one string as `run`'s `argument` (shell
quoting is flattened); flags after the verb are part of the argument, and
`lca <verb> --help` is not a generated help page. A guest that wants the real
words can opt into the optional `command-argv` export described directly below;
a guest that does not keeps this slice-1 behavior. The verb is
resolved through the same registry command table the slash route uses, so the
name must be a pure lowercase extension name, a dot, and a command name (letters,
digits, `_`, `-`, `.`) to be reachable from the CLI, and an unknown verb is
refused by name with the registered commands listed. A `command`-only verb
still treats `--help` as an argument word; per-verb help exists only for a verb
whose extension also exports `cli-spec` (below). A CLI call has no editor or
session: `show-widget` prints to stdout, `none` is silent, and every other effect
(`insert-text`, `submit-prompt`, `send-message`, `switch-session`, `set-model`,
`confirm`) is refused by name with exit 2 — run the slash form in the interface
for those. Built-in subcommands parse statically and never assemble the registry.

**Real argv: the optional `command-argv` export (gh #171 slice 6).** A
`command`-world guest can opt into receiving a real argv list instead of the one
space-joined string. `wit/world-command.wit` defines the optional companion
interface and bindgen world (the same optional-export shape as `cli-spec`):

```wit
interface command-argv {
  use invoke.{effect};
  invoke-argv: func(args: list<string>) -> list<effect>;
}

world command-argv-verb {
  export command-argv;
}
```

The `command` world itself is unchanged, so a guest that exports only
`command-spec` and `invoke` keeps loading and receiving the joined string. The
host probes the component for `lca:ext/command-argv@0.7.0` at load and builds the
companion pre only when it is present. The manifest still declares only
`worlds = ["command"]`; `command-argv-verb` is not a manifest `worlds` entry and
no new capability is required. Generate the companion world alongside `world
command`:

```rust
// alongside the `command` world's generate! block
wit_bindgen::generate!({
    path: "../../wit",
    world: "command-argv-verb",
    export_macro_name: "export_my_command_argv",
});

use exports::lca::ext::command_argv::{Effect, Guest as ArgvGuest};

struct Argv;
impl ArgvGuest for Argv {
    fn invoke_argv(args: Vec<String>) -> Vec<Effect> {
        // args are the words the CLI or slash line delivered; return the same
        // ordered `effect` plan `invoke` returns.
        let _ = args;
        vec![Effect::None]
    }
}

export_my_command_argv!(Argv);
```

**CLI path.** `lca <extension>.<verb> <words...>` passes `args` as the words
*after* the verb with their boundaries kept — an empty word and a word with an
embedded space both survive, in order. This is the same word list slice 1 used to
join; a guest without the export still receives that joined single string.
Flags after the verb remain argument words, and `command-spec` still names the
verb/metadata.

**TUI slash path.** The slash grammar stays one argument string (`/verb a b c`);
there is no new slash syntax. For an argv-exporting guest the host builds `args`
with the existing POSIX shell-word splitter (`shell_words`, the rule prompt
templates already use): whitespace separates words, single/double quotes and
backslashes group them, `""` yields an empty word, and an unbalanced quote falls
back to one argument carrying the raw string. A guest that exports only `invoke`
still receives the raw slash argument string untouched (multiple spaces and
literal quotes included) — the host does not normalise it through the splitter.
The same `command-spec` completion, dialog metadata (`extras["dialogs"]`),
effects, and `lca __complete` rules are unchanged; `invoke` remains for old
guests. For a native handle, the trait's default `invoke_command_argv` forwards
its `argument` to `invoke_command`, so native command-world handles keep slice-1
behavior unless they override it.

**The `cli` world: a real command entry point (gh #171, slice 2).** By default the
`command` world's `run(argument: string)` is the whole CLI surface. A manifest that
also wants the real argv, the process's streams and its own exit status declares the
`cli` world alongside `command` and grants `[capabilities.cli]`:

```toml
worlds = ["command", "cli"]

[capabilities.cli]
reason = "Runs the CLI probe's argv, stdin/stdout and exit-status checks."
```

The `cli` world (`wit/world-cli.wit`) exports `wasi:cli/run@0.2.12` and imports
`wasi:cli/environment` (argv + the manifest-granted `env` names only),
`stdin`/`stdout`/`stderr`, `wasi:cli/exit`, the `wasi:io` stream types it needs,
and the always-granted `log`/`resources`/`state` host imports. No new export or
declaration is needed beyond building the world:

```rust
// in the wasm32-wasip2 half of the crate (a second wit_bindgen::generate! for "cli")
use exports::wasi::cli::run::Guest as RunGuest;

struct Cli;
impl RunGuest for Cli {
    fn run() -> Result<(), ()> {
        let argv = wasi::cli::environment::get_arguments();
        // argv[0] is the registered verb (`<extension>.<command>`), then the words.
        // read `wasi::cli::stdin::get_stdin()`, write `wasi::cli::stdout::get_stdout()`,
        // or call `wasi::cli::exit::exit_with_code(7)`, then return ok / err.
        let _ = argv;
        Ok(())
    }
}
```

The `command` world still names the verb (its `get-spec` name is the registered
`<extension>.<command>` that `lca` resolves) and still serves the slash command in
the interface. When an extension declares both worlds, **`cli` wins for the CLI
verb** (`lca <verb> ...`): the host supplies `argv[0]` = the verb followed by every
word after it with its boundaries intact (an empty word and a space inside a word
both survive), inherits the host process's stdin/stdout/stderr so output streams and
pipes behave as a CLI expects, and propagates the exit status: `wasi:cli/exit`'s
code is carried as-is, a clean `run` result maps `ok` to 0 and `err` to 1, and a
guest trap is an error with a non-zero exit (name + remedy on stderr), never a host
panic. The `[capabilities.cli]` grant is checked **at link time**: a manifest that
declares the `cli` world without it is refused at load, naming the capability,
before the component is instantiated. The `env` capability is still the only source
of environment variables inside the guest. Per-verb `--help` and a `cli`-only
verb come from the optional `cli-spec` export below; shell completion for
extension verbs and their arguments comes from the runtime `lca __complete`
query (see [usage](usage.md#shell-completions-via-lca-__complete)).

**The optional `cli-spec` export: a verb for a `cli`-only extension (gh #171
slice 3).** A component may also export `lca:ext/cli-spec` (the companion world
`cli-verb` in `wit/world-cli.wit`; `world cli` itself is unchanged):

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

The host probes the component for that export at load, so it is optional: a
slice-2 `cli` guest that exports only `wasi:cli/run` still loads and runs. A
manifest may declare `worlds = ["cli"]` alone — the export's `name` leaf is
registered as `<extension>.<name>`, the `hint` and `description` feed
`lca <verb> --help`/`-h` (printed without running the guest when it is the only
word after the verb). When the manifest also declares `command`, the `command`
spec still names the verb and only a matching leaf's `cli-spec` supplies help.
Generate both worlds in the guest's wasm module:

```rust
// alongside the `cli` world's generate! block
wit_bindgen::generate!({
    path: "../../wit",
    world: "cli-verb",
});

use exports::lca::ext::cli_spec::{Guest as SpecGuest, Spec};

struct CliSpec;
impl SpecGuest for CliSpec {
    fn get_spec() -> Spec {
        Spec {
            name: "probe".to_string(),
            hint: "[words...]".to_string(),
            description: Some("One-line description shown in --help.".to_string()),
        }
    }
}
```

The manifest still declares only `cli` (with `[capabilities.cli]`); `cli-verb`
is not a manifest `worlds` vocabulary entry. A `cli`-only manifest without the
export registers no verb — the export is what names it.

**A compiled-in (native) extension provides the same CLI surface (gh #171 slice 5).**
Native delivery compiles the handle into the binary instead of loading a component,
so it answers the Rust trait directly: `worlds()` returns `World::Cli`, `cli_spec()`
returns `Ok(Some(CliSpec { name, hint, description }))`, and `run_cli(argv)` runs the
verb and returns its exit code. The registry plans `<extension>.<spec.name>` through
the same command table and the same `ext_cli` dispatch as a WASM `cli` guest, so no
second table exists:

```rust
use lca_ext_abi::{DeliveryMode, DispatchFuture, ExtensionDispatch, World};
use lca_protocol::{CliSpec, CommandEffect, CommandSpec, DispatchError, ToolCall, ToolResult, ToolSpec};

struct NativeProbe;

impl ExtensionDispatch for NativeProbe {
    fn name(&self) -> &str { "native-probe" }
    fn delivery(&self) -> DeliveryMode { DeliveryMode::Native }
    fn worlds(&self) -> Vec<World> { vec![World::Cli] }
    fn cli_spec(&self) -> Result<Option<CliSpec>, DispatchError> {
        Ok(Some(CliSpec {
            name: "probe".to_string(),
            hint: "[words...]".to_string(),
            description: Some("One-line description shown in --help.".to_string()),
        }))
    }
    fn run_cli(&self, argv: &[String]) -> Result<i32, DispatchError> {
        let _ = argv; // argv[0] is `native-probe.probe`, the rest is the raw tail
        Ok(0)
    }
    // The remaining required methods (tool_specs, execute_tool, command_specs,
    // invoke_command) answer MissingWorld, as for any handle without those worlds.
    fn tool_specs(&self) -> Result<Vec<ToolSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "tool",
        })
    }
    fn execute_tool<'a>(
        &'a self,
        _call: &'a ToolCall,
    ) -> DispatchFuture<'a, Result<ToolResult, DispatchError>> {
        Box::pin(std::future::ready(Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "tool",
        })))
    }
    fn command_specs(&self) -> Result<Vec<CommandSpec>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "command",
        })
    }
    fn invoke_command(
        &self,
        _name: &str,
        _argument: &str,
    ) -> Result<Vec<CommandEffect>, DispatchError> {
        Err(DispatchError::MissingWorld {
            extension: self.name().to_string(),
            world: "command",
        })
    }
}
```

`lca native-probe.probe ...` calls `run_cli` with `argv[0]` set to the registered
verb and every word after it with boundaries kept; the returned code becomes `lca`'s
exit code (an `Err` prints an error and exits non-zero, never panics). `lca
native-probe.probe --help`/`-h` as the sole word after the verb prints the spec's
usage and description without calling `run_cli`, exactly as for a WASM `cli-spec`
export. `lca __complete` picks the verb up automatically because it reads the same
`command_names` table. A bare built-in slot stays a slash command, not a bare CLI
word: `hooks-example`'s `/stats` is still `stats` in the table but `lca stats` is a
message; a native CLI verb is always the dotted `<extension>.<leaf>`.

A native handle does not pass through `ExtHost::load`, so the WASM manifest's
link-time `[capabilities.cli]` check does not apply to it; native delivery is
first-party code compiled into the binary and runs unsandboxed by design (the
extension list labels it so). The reference is `extensions/native-cli-example`,
registered in `lca_ext_native::default_native_extensions` beside `hooks-example`.

**The `session-control` world: drive the active session (gh #135).** A manifest
that wants to submit prompts, abort the running turn, read the live session
record or switch sessions declares the `session-control` world alongside the
world it is invoked through (usually `command`) and grants the capability with a
required reason:

```toml
worlds = ["command", "session-control"]

[capabilities.session-control]
reason = "Drives the session from a browser mirror."
```

The host import is `lca:host/session-control` (imported by `command` and the
opt-in world; additive for old command guests because the host satisfies an
import whether or not the guest calls it). It has four calls:
`submit-prompt(text) -> result<_, error>` (queues a prompt; a follow-up while a
turn runs, a turn when idle), `abort-turn() -> result<_, error>`, `get-session-info()
-> session-info` (`session-id`, `provider`, `model`, `context-used`,
`context-limit`, `turn-running`; optional fields are `none` where the host has
no honest value), and `switch-session(session-id) -> result<_, error>` (the
same switch the picker and `/resume` perform; unknown ids and a running turn
are refused by name). The error variant is `not-granted`, `invalid`, `io`.

```rust
// in the command world's wit_bindgen::generate! block, map the import:
// "lca:host/session-control@0.7.0": generate,
// "lca:host/net@0.7.0": generate,

let info = lca::host::session_control::get_session_info();
let _ = info.turn_running;
lca::host::session_control::submit_prompt("continue from the browser")?;
```

The manifest gate is at link time, like `cli`: declaring the `session-control`
world without `[capabilities.session-control]` fails to load naming the
capability and the grant, before any instantiation. A guest that calls the
import without the grant at runtime gets a recorded `not-granted` refusal, not
a trap. Actions are queued and applied on the next interface iteration, so a
command-world guest (which runs while the interface waits for its plan) never
deadlocks on the loop; `get-session-info` reads the snapshot the loop publishes
each iteration. Scoped sub-grants (`submit`/`abort`/`inspect`/`navigate`),
a separate steer/fork call, and a guest-side session-event subscription are not
part of this slice.

**The `browse` world: load approved pages and their files (gh #771,
ADR-0062).** A browser or page-loading extension declares the opt-in `browse`
world alongside the world it is invoked through and grants the capability with
a required reason:

```toml
worlds = ["tool-catalog", "browse"]

[capabilities.browse]
reason = "Loads documentation pages and their files in the built-in browser."
```

A manifest that declares the `browse` world without `[capabilities.browse]` is
refused at link time naming the capability and the grant; an ungranted call at
runtime returns a recorded `not-granted`. Generate the bindings with the world
the guest is invoked through plus the `browse` world (or map
`"lca:host/browse@0.7.0": generate` in a `wit_bindgen::generate!` block for the
`browse` world). The import is `lca:host/browse`:

```rust
let visit = lca::host::browse::open_visit("https://react.dev/", 5_000)?;
let request = lca::host::browse::Request {
    method: "GET".to_string(),
    url: "https://react.dev/app.js".to_string(),
    headers: vec![("accept".to_string(), "text/javascript".to_string())],
    body: None,
    timeout_ms: 5_000,
    max_body_bytes: 4 * 1024 * 1024,
};
let id = lca::host::browse::start(visit, &request)?;
// wait() returns finished request ids; take() returns the response once.
```

`open-visit` asks once for the page's host (or reuses a host already approved
in this project, `--allow-host`, or "all public sites") and returns a visit id;
after that the page may load its files from any public host over HTTPS without
more questions. Plain HTTP is allowed only for local hosts. A visit to a local
host may reach the same host on any port, and another name of this computer
(`localhost`, `127.0.0.0/8`, `::1`) only when the visited host is also this
computer; every other local address is refused, a public name resolving to a
local address is refused as rebinding, `.local`/`localhost` resolving public is
refused, and a host with a deny rule is always refused. Call `seal-visit`
before the page runs code the page itself did not bring: from then on a host
the visit has not contacted asks before its first request. `close-visit` ends
the visit and stops its requests. `wait`/`take`/`cancel` are the async pump:
`start` returns at once, requests run concurrently (32 at a time, 256 total,
128 MiB of untaken bodies, 64 visits; 32 MiB body cap, timeouts 1..=60000 ms),
headers cross byte-exact, redirects are not followed, and every refusal is
recorded under `browse`. All limits and the full rule table are in
[capabilities.md](capabilities.md#browse).

The `hooks` world observes and intercepts the agent loop, one function per hook point: `pre-turn`, `pre-tool-use`, `post-tool-use`, `post-turn-end`, `attention-required`, and `session-close`. It imports `ui-dialogs` and, since gh #224 (additively), `log`, `fs` and `session-turns` - so a hook can snapshot the workspace into its own `private` scope and read the active session id (`session-turns.session-id()`) without a separate consent; the `revert` extension's snapshot lifecycle is the worked example. Since gh #4 it also imports the always-granted `clock` and `state` bag - `hooks` needs both to record a tool call's start timestamp where its separate `hooks-tool-result` instance can read it back. Two of them have power. The pre-tool hook returns allow, deny with a reason, or replace the call; a replaced call passes through the permission layer like any other call and is not fed back through the hooks, and a denial's reason is what the model sees, which is how a policy extension teaches a model what not to do. **A replacement may change the tool's name and its argument string and nothing else** (`tool-replacement { name, arguments }`, gh #622): the call id and the parent id belong to the model's request, and the host stamps them onto whatever runs. That is a shape, not a rule - a guest that tries to set a call id does not compile - because a replacement carrying its own id orphaned the call it replaced, and the next turn's read of that session log turned into a permanent provider `400`. Naming a *different* tool is allowed: the host re-checks the replacement's name through the same callability predicate the model's call went through, so a hook cannot reach a disabled or hidden tool, and the replacement is still subject to the permission prompt. The pre-turn hook receives the turn's text and may answer the reasoning effort **that turn** runs at (`on-pre-turn(prompt: string) -> option<string>`, ADR-0057): return a level (`minimal`…`max`, `off`) to override it for that turn, or `none` to keep the session's, which is what an observer does and what the trait's default body already answers. The session's own level never moves, the override reaches no log, and an unrecognised name is dropped and reported rather than forwarded to a provider. Changing effort busts prompt-cache affinity on several providers, so a boost is a deliberate decision, not a default. These six points are frozen: they keep their shapes.

Eight more worlds opt in per point, each declared in the manifest:
`hooks-message` observes finalized user, assistant and tool-result messages
and may replace their text (the host writes an append-only edit, so
a redaction hook's whole job is returning the rewritten text; the user
message is finalized before the first request is assembled from the log, so a
replacement reaches that request). Since gh #4 `hooks-message` imports `log`,
`clock`, `state` and `session-turns`, and `hooks-tool-result` imports `log`,
`state`, `clock` and `session-turns` (both always granted); `hooks-tool-call`
mutates calls compositionally in registration order
(each handler sees the previous arguments; a block vetoes with its
reason) before the `pre-tool-use` verdict runs; `hooks-tool-result`
composes results the same way before the log keeps them;
`hooks-stream` observes normalized provider events in order after the
stream closes (observation never steers a live stream);
`hooks-settle` (`turn_end`, then `agent_before_settle`) may append
context entries and continue exactly one more provider request per
turn; `hooks-compaction` vetoes a compaction (automatic or manual) with its
reason and observes failures; `hooks-cache` is reserved and is not called yet (gh #752):
declaring it changes nothing; `hooks-trust` votes yes/no/undecided on
project trust before the operator is asked. A broken hook is skipped
with a warning, never a silent veto — except `pre-tool-use`, whose
deny is the verdict. The `context` and `context_with_system` points
are the `context-transform` world, which already sees the full
transcript including the system prompt: no second surface.

`hooks-tool-result` is how an extension makes its own arguments obtainable.
The useful shape, worked by `hash-edit` (gh #285): a tool that resolves its
edits by *content hash* has no way to show the model those hashes, because
`read` is a built-in that answers with decimal line numbers. So the
extension also exports `hooks-tool-result` and rewrites a successful `read`
of a text file into an annotated listing — a hashed gutter in front of each
line — which the model then copies into the tool's arguments. One read, one
tool, no second read path and no new capability. Two rules make such a hook
safe: rewrite **only** the results you own (`call.name == "read"`, status
`ok`, text), and leave anything you cannot parse **byte-identical** — an
annotation hook that mangles a result is worse than one that does nothing.
A hook that mutates a result the model is reasoning about is the one place
`hooks-tool-result` can do real harm, so its default must be the identity
patch.

The `ui` world renders. It returns a widget tree for a named region: text spans, styled text (independent foreground/background as a role or `#RRGGBB`, plus bold/dim/italic/underline), markdown (the host's own engine, highlighted fences included), buttons (an id plus a label), tables (headers plus rows, auto-aligned), scroll containers (a viewport height over child nodes, with a scrollbar thumb), images with a media type and bytes, boxes (an optional title plus a border role and background tint), rows, columns, a spinner, a progress bar, and a key-value list. See the capability catalog for the regions and the rendering model. An extension cannot write terminal escape sequences; text spans carry data only.

**Plan mode's read-only gate (gh #409 §4.1).** The host has a plan mode that withholds mutating calls. An extension tool is offered and run in that mode only when its spec declares `read_only_hint: true` **and** the extension's grants cannot write (`fs` read-write, `process`, `pty`, or `tools`). The hint alone is not enough: it is model-visible advice, and an extension that can write must not be able to claim its way into a read-only surface. A tool that does not declare the hint is mutating by default, which is the safe direction. This is separate from the permission prompt; a hint never decides a permission.

**A badge, a HUD, and the redraw rule (gh #407 §4.4).** `status-line` is one segment in the footer's reserved status row (below the editor, beside the native figures); `footer` is at most three rows in total, in the fixed part of the dock above the editor. Both are display-only, so the key that changes them belongs to `panel` or `modal`. Keep the state in the extension, answer `render(region)` from it, and let the host's **per-frame pull** do the rest: a key that flips a mode needs no notification at all, because the next frame asks again. The one case that needs `lca:host/ui.request-redraw()` is async work that lands *between* frames (a fetch, a child process, a watcher); it asks for a frame, the interface coalesces it, and ten calls in one tick are one frame. Never call it from `render`, and never call it per frame - the pull already happened. Return `none` rather than empty text when there is nothing to say: the status row is native chrome and stays reserved (gh #388), while the `footer` slots return to the transcript. The host caps and elides both regions itself, so a guest that returns five rows or a 200-column line loses the excess rather than growing the dock.

**Async UI work, widget state and the session lease (gh #407 §4.7).** Three rules keep an extension's UI from outliving the session it was drawn for.

*The generation guard.* `lca:host/ui.session-generation()` is a counter the host bumps whenever what your UI is *of* changes: a session switch (`/resume`, a tab switch, `/fork`), a `/tree` branch jump, `/reload`, or the interface exiting. Read it once when you start a long call or an async fetch, and compare before you act on the result: if it moved, drop the result silently - the reader is somewhere else. The host enforces the same rule on the two push imports: `request-redraw()` and `close-modal()` are **stamped with the generation your call began in**, so a call that started before a switch has its delivery dropped. A late `close-modal` therefore never closes the modal the *new* session has open, and you need no code for that half.

*The widget record (branch-scoped state).* State that belongs to *this conversation* - a todo list, a chosen mode, a badge's count - does not go in `lca:host/state` (that bag is per extension and per machine, and survives a restart). Persist it with `lca:host/ui.write-state(key, value)`: one `ui-state` `custom` record is appended to the session log on the branch you are on, and `read-state(key)` returns the newest value **on the active branch** - the ancestry from the session tip with forks and `/tree` jumps followed, and *not* suppressed by compaction (a widget's state is not conversation, so a compaction must not forget it). That makes the widget time-travel with the branch: write `"alpha"` on one branch, jump to another, and `read-state` there is `none` until you write again; jump back and `"alpha"` is what you read. `write-state(key, none)` appends a tombstone that clears the key. A widget with no record reads `none`: start empty, never fail. Keys are identifiers (1-200 ASCII letters, digits, `.`, `_`, `-`, not starting with `.`, the `state` bag's rule) and values are capped at 64 KiB, because the log is append-only.

*A lease, for anything that polls.* There is no separate lease object to create: the generation **is** the lease. A poll, a watcher or a subscription that ticks repeatedly keeps the `session-generation()` it was started in and checks it at the top of every tick:

```rust
let lease = lca::host::ui::session_generation();
loop {
    if lca::host::ui::session_generation() != lease {
        break; // the session moved on: stop the timer and let the thread end
    }
    // ... do the work, then:
    lca::host::ui::request_redraw();
    sleep(interval);
}
```

One switch, one `/reload` or one exit bumps the counter, so **every** lease taken before it is dead at once - the host walks no list, because the counter is the whole registry. A tick that runs anyway has its `request-redraw` dropped (see the guard above); stopping on the generation is what releases the timer or the thread so nothing is left ticking behind the reader.

Interaction arrives through the `interaction` export of the same `ui` world (it is not a world of its own): keys, submissions, and dismissals as before, plus mouse - `click-widget(id)` for a declared button, `click(col, row)` relative to the region's content origin, and `scroll(+1/-1)` for the wheel. Clicks map on the modal and panel regions; the footer and status-line regions stay display-only (their rows pack native and extension statuses together, so a cell cannot name one owner). Input of every kind goes to the first extension registered for the region.

For questions, do not build a modal: call `lca:host/ui-dialogs` (`confirm`, `select`, `input`, `editor` for several lines of text, `notify`, and `questionnaire` for several questions at once) from a tool or a hook and the host asks on its native chrome. A **command** that needs a dialog declares it in its spec's extras (`extras = [("dialogs", "true")]`, read from `command-spec.spec.extras`): the interface then invokes that command on a worker thread (so the loop can answer the modal) and applies the returned plan when it lands. A command without the flag stays on the interface thread, where `ui-dialogs` is refused by design. No capability grant is needed - each question is its own consent, answered on host chrome the extension cannot forge. `render`, `interaction`, and command `invoke` run on the interface thread, so a dialog there is refused with a message instead of deadlocking; ask from tools and hooks. Dialog input echoes, so a command must not ask for a password; `/webcontrol.settings` uses a plain `select` and points password changes at the web page. Headless answers the denied values (`false`/`None`, notify dropped) without asking
- except in `--mode rpc`, where a question crosses as an `extension_ui_request`
record and the client's answer comes back on stdin, so an editor plugin can
answer with its own pickers (the contract is in
[headless](headless.md#the-extension-ui-sub-protocol-gh-407-48)).

`questionnaire` is the one call to reach for when an ask has more than one question: it takes a title and a list of `question` records (header, prompt, options, `multiple`) and returns one `answer` per question, **in the order asked** - position is the identity, so two questions may share a `header`. The host paints a tab per question with a review-and-submit end-cap, so N questions cost the user one modal and one submit rather than N pickers; a dismissal is `ok(none)`, exactly like `select`. Keep the one-question shape for a single question - a tab and a review step for one answer is chrome nobody asked for.

An `answer` carries `picks: list<pick>`, and a `pick` is `text` plus `custom` (gh #634). One piece for a single-choice answer; one per toggled or typed piece, in the order the user gave them, for a `multiple` one. Report each piece as it arrives: `custom: true` means that piece came from the inline editor and is what the user wrote, not a choice, and a piece's text is an option string exactly as you offered it. There is no joined string to split - the old shape joined with `", "`, which meant a typed answer containing a comma could not be told apart from two picks.

**Tool-card overrides (`tool-renderer`, gh #407 §4.4).** A tool that knows what its own output means - a search hit list, a diff, a table - can draw that card instead of the host's generic name/args/preview. Declare the world and the exact tool names in the manifest:

```toml
worlds = ["tool-renderer"]

[capabilities.tool-renderer]
tools = ["search"]
reason = "Draws search hits as a ranked table."
```

Export the `tool-card` interface's `render(card) -> result<list<widget>, string>`. The `card` record carries `tool-name`, `arguments` (JSON text, possibly a partial prefix while the call streams), `content: option<string>` (the result so far, `none` before any arrives), and the two booleans `expanded` and `is-partial`. Return rows in the same widget arena the `ui` world uses (node0 is the root; an empty list, out-of-range child index or cycle is an invalid row), or return `err(reason)` to refuse that card. The host lays the rows out inside the card's state-tinted band and still owns the collapse/expand state, the state colour and the click-to-toggle; the guest cannot pin a card open.

The pull is per card draw. While a call runs the host asks with `is-partial: true` and the content that exists, then asks again with `false` on the settle - a preview that grows, not a card that blanks until the tool finishes. A refusal, a trap or an invalid row degrades that one card to the generic card: the transcript stays usable, the failure is journaled once per tool and one notice names the tool. If the guest is not loaded when the card is painted (disabled, removed, or no interface mounted) the generic card is used silently. `/export html` snapshots both the collapsed and expanded override rows with the view state, so the page carries the overridden card too. The `conformance` extension is the reference guest; `docs/capabilities.md` carries the grant's consent rule.

**Composer-row overrides (`editor-component`, gh #407 §4.4).** An extension can replace how the composer's body rows are drawn without replacing the app editor. Declare the world and the capability:

```toml
worlds = ["editor-component"]

[capabilities.editor-component]
reason = "Draws a mode badge and summary alongside the prompt draft."
```

Export the `editor` interface's `render(composer) -> result<list<widget>, string>`. The `composer` record carries the host editor's current `text` (paste chips stay their markers; the guest sees the draft while you type), `cursor-row`/`cursor-col` inside the visible window, the inner `width`, the visible `max-rows` budget, and `focused` (whether the composer owns the keyboard this frame). Return rows in the same widget arena the `ui` world uses (node0 is the root; an empty list, out-of-range child index or cycle is an invalid row), or `err(reason)` to refuse that frame.

**What the host keeps.** The guest is a renderer, not an input handler: *every* key stays the host's - typing and editing, Enter submit, the Escape ladder, `app.clear`, autocomplete and its popup, paste tiers (a large paste still chips and expands on submit), tab and session shortcuts, the focus baton and overlay precedence, and the IME caret marker. The host places the marker at row `cursor-row` (clamped to the rows returned) and cell `cursor-col` of the guest's rows, and emits none when an overlay owns the keyboard; draw the draft's caret line at `cursor-row` so the hardware cursor sits on it. Hit-testing and overlay anchoring follow the height the returned rows actually painted, so a taller or shorter override still keeps the composer, popup and pickers aligned. The app `Editor` instance is never swapped, so the draft, undo stack, kill ring and history survive an override appearing, disappearing or being replaced by `/reload`; a refresh re-asks the next frame.

The pull is per frame. A refusal, a trap or an invalid row falls back to the app editor for that frame only (the next good frame overrides again; one broken answer never disables the extension), and the host journals the first failure per extension as an `editor-component` denial. When the guest is not loaded at paint - absent, disabled, removed by `/reload`, or a headless/print/JSON run where no interface mounts - the app editor draws the composer silently. `conformance` is the reference guest and exercises the seam in both delivery modes.

**Inline completion triggers (`autocomplete-trigger`, gh #408).** An extension can own one or more trigger prefixes in the prompt editor and answer completion queries whose rows render in the same popup `/`, `@` and command arguments use. Declare the world and the capability:

```toml
worlds = ["autocomplete-trigger"]

[capabilities."autocomplete.trigger"]
reason = "Completes issue numbers and titles as you type after #."
```

Export the `autocomplete` interface:

```wit
record row { value: string, label: string, description: option<string> }
get-triggers: func() -> list<string>;
query: func(prefix: string, token: string) -> result<list<row>, string>;
```

`get-triggers` returns the prefixes you own (for example `#` or a namespaced word like `issue:`). Each prefix is one or more non-whitespace characters; `/`, `@` and any prefix starting with either are reserved for command and attachment completion and are refused by name at discovery. Arbitration between legal prefixes is longest-prefix-first (`#` and `##` both registered: `##12` goes to `##`). The host reads the prefixes once when it builds the editor's completion chain, then calls `query` with the matched `prefix` and the text after it (`token`) whenever the user types inside that token. The chain's per-token cache answers an unchanged token with no second query; `Tab` forces a fresh one.

The query runs off the UI thread and is superseded by the next keystroke: a result from an older query (rows, a refusal, or a timeout) is dropped by a generation check and never painted over newer text. The host gives a query a hard budget (3 seconds) and caps the rows at 20; an answer over the cap is refused as one dim `(unavailable)` row naming the count, and a slow query becomes the same one row saying the query took too long. Your own `err(reason)` is rendered verbatim as that one dim row, never a modal. Rows map to the popup's structured item (`value`, `label`, `description`) with the origin tag `[extension: <your extension name>]` supplied by the host; accepting a row inserts `value` verbatim and closes the popup (a trigger row is not a file, so no trailing space is appended), and `Escape` dismisses without editing. The guest never sees raw keystrokes and never draws the popup: the window cap (`ui.autocomplete_max_visible`), column truncation, provenance tag and key choreography stay the host's. A manifest that declares the world without `[capabilities."autocomplete.trigger"]` is refused at link time naming the capability and how to grant it; the consent line says the extension can complete suggestions when you type one of its trigger prefixes and read the text after that prefix. `conformance` is the reference guest in both delivery modes.

If an extension claims a prefix a first-party trigger already owns (for example `#`, whose built-in provider completes `gh` issue numbers), the extension's registration replaces it because it is registered after the built-in provider; `/` and `@` can never be replaced.

**Live stream guards (`hooks-stream-guard`, gh #194).** The `hooks-stream` world stays observe-only and post-close. A guard that needs to stop a stream mid-token instead declares the opt-in `hooks-stream-guard` world and grants `[capabilities.stream-guard]` with a required `reason`:

```toml
worlds = ["tool", "hooks-stream-guard"]

[capabilities.stream-guard]
reason = "Inspects streaming replies and cancels a rule violation with a corrective reminder."
```

The world imports `lca:host/log`, `lca:host/fs` and `lca:host/trust`, and exports `hook-stream-guard.check-text`:

```wit
record trigger { rule-id: string, reminder: string }
variant verdict { continue, trip(trigger) }
check-text: func(tail: string, window-dropped: bool) -> verdict;
```

The host calls `check-text` **only for text deltas** when at least one enabled extension declares the world, passing a bounded tail of the stream ending with the newest delta (`window-dropped` is true once older text was trimmed, so `^`/`\A` know the tail no longer starts at the stream's start). `continue` leaves the stream running; `trip` cancels the provider stream before the turn completes, emits a visible notice naming `rule-id` (and the rule's reminder, never the matched text), and queues `reminder` as a **follow-up** in the existing steer/follow-up queue so the next turn's request carries it. The trip returns the same terminal shape as a user cancel (`cancelled` stop reason, partial text already emitted kept), and the notice/telemetry is recorded as an extension event plus a session record. A failing, trapped, slow or invalid guard is skipped for the rest of that stream with one notice and the stream continues; the host bounds each consult at 200 ms and the attempt at 1 s total (under the extension's own per-call fuel budget and turn-scoped cancellation), and stops consulting a guard after its first failure. With no guard registered, the loop pays one registry scan per attempt and no per-delta await. A manifest that declares the world without `[capabilities.stream-guard]` is refused at link time naming the world, capability and how to grant it; a project's `rules.toml` is loaded only when `lca:host/trust` says the folder is trusted.

**Cross-session query (`session-query`, gh #5).** There is no session-specific host interface: the `session-query` extension is a worked example of the ad hoc path grant described above. Its manifest declares only an empty `[capabilities.fs]` table (no fixed scopes), and it reads logs through the ordinary `lca:host/fs` functions under the scope name `sessions` (the user attaches one directory with `lca ext grant-path session-query sessions <sessions-dir>`; until then every call refuses with that instruction and reads nothing). The guest walks the attached tree, parses `meta.json` and `log.jsonl` itself per `docs/session-log-format.md`, keeps only `user` text and `assistant` text blocks, and returns compact `[role] text` dialogue instead of raw JSONL. Because it has no host session identity or store reader it does not replay fork ancestry, compaction summaries, context edits or branch navigation, and the current session (if present in the attached directory) appears as just another session - attach a single project directory to limit the view to that project. Its caps are guest-side and named in errors: 50 list rows (80-character preview), 20 search hits, 32 sessions scanned, 128 KiB of message text per searched session, 160-character snippets, a 512-character query, and reads of 200 turns / 4 KiB per message / 256 KiB per answer; a log over 8 MiB is skipped by list/search and refused by read. No tool-world guest needs a new binding or `with:` key: the fs import is the existing one.

The `compaction` world replaces an old range of session records with a summary when the host decides usage has crossed a threshold, or when the user runs a manual compact command. It exports a single `compact` function taking the candidate record range and returning a summary; the host writes the result as a durable record, and every later read of the session uses it without recomputing anything. The candidate may carry in-band `custom` records the host never writes to the log: `previous-summary` (the earlier checkpoint to refine) and `compact-instructions` (the trimmed `/compact <what to keep>` text). A strategy that does not know one of these records ignores it, as with any unknown `custom` record. A mechanical strategy, dropping the oldest turns or keeping only errored tool results, needs no capability beyond what it already reads through `fs` or the session state the host passes in. A strategy that summarizes with a model needs `completion`. An extension implementing `compaction` typically also implements `command`, for the manual trigger. See ADR-0015.

The `context-transform` world reshapes the message list on its way out to the model, on every turn, touching nothing durable. **Append only `User`- or `Assistant`-role messages** (gh #299): every provider builder joins `System` messages into the vendor's root `system` / `systemInstruction`, so a "trailing" system message is really a mutation of the root prompt — it grows the prompt on the turn you inject and shrinks it again on the next turn, busting the KV cache twice. A `System` message is only ever the root; injected context belongs in a `User` message with a wrapper naming it as such. It exports one function taking the resolved messages and returning either a transformed list or a rejection. This is where something like pre-send redaction or skills-handling's implicit instruction injection belongs, not a special power added to hooks. The host chains every enabled transform extension in order; a rejection from any of them ends the turn with that reason surfaced. See ADR-0015 for why this is a separate world from `compaction` rather than the same mechanism doing two jobs.

**Why the Rust contract has two `Result` layers (gh #551).** The WIT export is `transform(messages) -> result<list<message>, string>` and every host import is itself reached through a `Result`, so `ExtensionDispatch::transform_messages` returns `Result<Result<Vec<ChatMessage>, String>, DispatchError>`. The outer error is a **host transport** fact — the component trapped, the extension is disabled, the world is missing — and it ends the turn as an internal failure. The inner is the **extension's own verdict**: `Ok(list)` continues the chain, `Err(reason)` is the FR-CTX-3 rejection the user reads. Callers must not collapse the two: a native host that reported a rejection as an outer error would hide the reason behind "internal error", and one that reported a transport failure as an inner rejection would tell the user their transform refused when in fact it never ran.

A transform that modifies content early in the message list, rather than only appending near the end, breaks the provider's prompt cache for the rest of the conversation. The host measures this cross-turn, per ADR-0017, by comparing what goes out against the previous turn's stable content: the first diverging turn is narrowed and recorded as an extension event rather than failing, and a transform whose output is byte-stable across turns settles and stops narrowing. A transform whose output drifts, a timestamp or a counter baked into an old message, keeps the cache broken and costs real money and latency every turn. Write a transform so it only touches the most recent messages unless there is a specific reason to reach further back; `docs/testing-plan.md` has the test scenarios that catch this if it happens anyway.

The `provider` world exports model listing, a completion call that returns a stream resource, and the authentication functions, plus `login`, `logout`, and `usage`, each always exported and each returning a defined "not supported" result when a provider doesn't have one. Promoting these three to world-level exports, rather than leaving them as ad hoc commands each author names differently, is what lets the host offer a generic `/login` picker across every installed provider and a `/usage` that follows whichever one is currently active, alongside the automatically namespaced per-provider form. See ADR-0012. It is the largest surface and the one with the most failure modes. Read the next section before attempting one.

The `serve-http` world lets an extension answer HTTP requests instead of making them. Declare the grant and export a single `handle` function:

```toml
[capabilities.serve-http]
reason = "Serves the browser mirror of this session."
```

The host owns the listener. It binds `127.0.0.1` (port `8080`, then up to `8089`), requires a per-process token, checks that the `Host` header names the listener, and mounts your extension at `http://127.0.0.1:<port>/<session-id>/<extension-name>/`. Only then does it call `handle`. The listener is a live lifecycle, not a launch-time one-shot: it starts when the first `serve-http` extension becomes active in a session (including a mid-session install or `/ext` enable), keeps its port and token while the session runs, mounts **every open tab's session id** so switching tabs does not revoke another tab's route, and lets removing a mount answer `404` on the next request. Disabling every serving extension leaves the bound listener inert until one is re-enabled; session close stops it, and a bind failure degrades to an unavailability notice with no stale URL.

The one thing to get right: **the path you receive is already stripped.** A request for `/<session>/<ext>/style.css` reaches you as `/style.css`, so your `index.html` can say `<link href="./style.css">` and work wherever it is mounted. Do not build URLs by prepending anything, and do not try to discover your own mount point from the request. `base-url` arrives as an argument — the full mount with its trailing slash — precisely so you never have to guess the port or read it from the environment.

Two rules on the response. The host owns `content-length`, `connection`, and any header value containing a newline, so setting them does nothing; return your body and let the host frame it. And a refusal is an ordinary response: return a `4xx`/`5xx` status rather than the WIT `error` variant, which is reserved for "the grant is gone" and "the handler itself failed" and produces a host-written error page.

Loopback is not private, and the consent line says so. Any program on the machine can reach the port, and a web page the user has open can `POST` to it. The token is what makes the drive-by case fail, and the host keeps it out of your sight: it is consumed before the request reaches you, so it is not in `headers` and you cannot log or forward it. Treat every request you receive as having been authenticated to the agent, not to the individual user — if your routes do something consequential, that decision is yours, not the listener's. See [ADR-0049](adr/0049-inbound-http-capability.md) for what is deferred (WebSocket bridging, a dedicated-port mode, a root dashboard).
The cookie the host sets for gateway auth (`lca_token`) is removed before the
guest sees the request; every other cookie pair is forwarded, so a `serve-http`
extension can run its own session cookie with its own name and attributes.
The `extensions/webkanban` guest is a worked multi-world example: it pairs
`serve-http` with `tool`, embeds its HTML/CSS/JS as inline constants, and
serves a small JSON API over the same `.lca/kanban/board.json` the tool edits
(the page polls because the world cannot stream). The `serve-http` world itself
imports `log`, `state`, `clock` and (additively, since gh #168) `screen` and
`credentials`; `state` and `clock` are always granted, while `screen` is
host-satisfied only when the manifest grants `[capabilities.screen]` and
`credentials` only when `[capabilities.credentials]` with `namespace` equal to
the extension name is declared, so a guest that never calls them keeps loading
and an ungranted call is a recorded `not-granted` refusal. A combined
component's handler can also reuse the capability imports another declared world
(here `tool`'s `fs`) brings into the component under the same manifest grant.

**Rendered screen and raw keys (`screen`, gh #168).** A `serve-http` guest
that wants to mirror the live interface declares the flag capability and maps
the import in its bindgen block:

```toml
[capabilities.screen]
reason = "Mirrors the session screen in a browser."
```

```rust
// in the serve-http world's wit_bindgen::generate! block:
// "lca:host/screen@0.7.0": generate,

let frame = lca::host::screen::snapshot()?; // Ok(None) without a live interface
if let Some(frame) = frame {
    // frame.cols, frame.rows, frame.lines (ANSI SGR kept: the rows as painted)
}
lca::host::screen::send_keys("\x03")?; // queues raw input; returns at once
```

`snapshot()` returns the last painted visible frame (padded to the terminal
rows, ANSI SGR preserved, bounded to 512 rows / 16 KiB per line / 512 KiB
total). `send-keys(data)` validates a non-empty, at-most-16 KiB string and
queues it into the same input ladder physical keystrokes take; the error
variant is `not-granted` (no `[capabilities.screen]`), `invalid` (empty or over
the bound) or `io` (no live interface or a full queue). The host installs the
same bridge at startup and `/reload`; a headless host has no source, so
`snapshot()` is `ok(none)` and `send-keys` is `io`, never a panic. Raw keys
reach prompts and modals (including permission and trust answers), which is why
the consent line names the power; a browser UI should enforce its own view-only
mode server-side (the reference `extensions/webcontrol` persists a `view_only`
setting and refuses key POSTs with `403`). The reference guest is
`extensions/webcontrol`.

## Resources and state

An extension package may carry a `resources/` folder: its own read-only data (presets, `SKILL.md` docs, templates, any bytes). The extension reads it through `lca:host/resources` - `list-resources(prefix)` and `read(path)` - and sees only its own tree, never the filesystem. This works identically in both delivery modes (gh #314: the WASM provider guest had omitted the delegation to that import, so a WASM provider could not read its own bag while the native twin could). Declare the kinds in the manifest:

```toml
resources = ["provider-presets", "skills"]
```

The installer refuses a kind the manifest does not declare and shows the counts at consent. A kind is the first segment of the resource's path inside the bag: a folder's name (`skills` for `resources/skills/<name>/SKILL.md`), and for a file sitting directly in `resources/` its whole file name — `resources/provider-presets.toml` declares `"provider-presets.toml"`. The host reads `resources/skills/<name>/SKILL.md` (standard Claude format) into the prompt with attribution; other kinds are the extension's own business.

Per project, `lca ext config <name>` or the `/config` resource manager narrows which resources load (gh #59, gh #397, pi's package resource narrowing): `+path` includes a file exactly or a directory subtree, `-path` excludes the same shapes, `!pattern` excludes glob matches (`*` stays in its segment). With no `+` rules everything loads unless a `-`/`!` rule hits; with `+` rules a path must sit under one. The selection persists in the project's `.lca/extensions.toml` (with a global `~/.lca/extensions.toml` that the project file overrides per package) and never exposes a path the package does not ship:

```
lca ext config word-count            # show the current selection
lca ext config word-count +skills -skills/private
```

For mutable, non-secret data, use `lca:host/state` - `read`/`write`/`delete`/`list-keys`, keyed by your own identity, size-capped, wiped on uninstall. Secrets go in `credentials`, never `state`.

A state key is 1-200 characters of ASCII letters, digits, `.`, `_`, or `-`, and does not begin with `.`, because the host stores one file per key under your own namespace and a path separator would be a path surface. The leading-dot refusal is what keeps the namespace able to hold the `.<key>.tmp` sibling a write renames from: a crash mid-write leaves that file behind, and it must never be reachable as a key. A key outside the set is refused with an `invalid` error naming the rule, not silently sanitized. A write is published atomically - the value is written to the temporary sibling and renamed into place - so a crash leaves the previous value intact rather than a truncated one, and a leftover temporary file is invisible to `state_list` and does not count toward the namespace cap. The value is opaque bytes: up to 4 MB per key, 16 MB per namespace.

```rust
let bytes = lca::host::resources::read("provider-presets.toml")?;
let preset_text = String::from_utf8_lossy(&bytes);
lca::host::state::write("last-model", b"gpt-4o")?;
```

A data-only extension declares `worlds = []` and ships only a manifest and a `resources/` bag; it installs through the same pipeline (a skill pack needs no component).

## Time awareness: the `clock` interface and `time-aware`

There is one guest-facing clock, `lca:host/clock` (`wit/deps/lca-host/clock.wit`), and it is **always granted** like `log` and `resources`: reading the host's clock is not a consent-gated act, so it takes no manifest capability and never shows at install time. It has one function:

```wit
interface clock {
  now-ms: func() -> u64; // milliseconds since 1970-01-01T00:00:00Z
}
```

The reading is wall time, not monotonic: it may jump backwards when the machine's clock is corrected. Subtract two readings for a duration and clamp a negative difference to zero; never use a reading as a cross-process ordering token. Three hook worlds import it, each with the imports its hook bodies need to keep elapsed state across separate world instances: `hooks-message` (`log`, `clock`, `state`, `session-turns`), `hooks-tool-result` (`log`, `state`, `clock`, `session-turns`) and `hooks` (`ui-dialogs`, `log`, `fs`, `session-turns`, `clock`, `state`), and `serve-http` also imports it (with `state` and `credentials`) so a server extension can mix the host clock into session material. Map those keys in every `wit_bindgen::generate!` block for those worlds - the `with:` block must match the world's import list exactly.

The worked example is the experimental `time-aware` extension (`extensions/time-aware`):

```toml
name = "time-aware"
version = "0.1.0"
abi = "0.7"
worlds = ["hooks", "hooks-message", "hooks-tool-result"]
# no capabilities: clock, state and session-turns are always granted
```

It injects time at the **end** of content only, so the text before a notice stays a byte-identical prefix for prompt caching:

* `hooks-message`'s `on-message-end(role, text)` appends
  `\n\nTime is <datetime> (<elapsed> since session started, <elapsed> since previous message)`
  to user and assistant messages. `on-tool-result`'s `hooks-tool-result` body appends
  `\n\nTool took <duration> to run, finished at <datetime>` (or
  `\n\nTool duration was not measured, finished at <datetime>` when no start is recorded - never an invented duration). A `tool-result` role is left to the tool-duration notice, so a tool result is not stamped twice.
* `<datetime>` is `YYYY-MM-DD HH:MM:SS UTC` (UTC only in this slice), formatted in-guest from `now-ms` by a civil-from-days conversion. Elapsed durations are humanized: `45s`, `2m 5s`, `1h 3m`, `2d 4h`.
* The state bag holds the per-session timestamps: `ta.session.<session>` (first sight), `ta.last.<session>` (previous message), and `ta.tool.<session>.<call>` (a `pre-tool-use` start, consumed by the tool-result hook, bounded to 64 entries with the oldest pruned). `<session>` is a 16-hex FNV-1a hash of `session-turns.session-id()` when a session is attached, or the literal `none` on a host with no session; the call token is the same hash of the call id, because provider call ids are not constrained to the state key charset. The bag is the only shared medium between the worlds: each world is its own instance with its own linear memory.
* A state read/write/delete failure skips the affected notice instead of breaking the turn. `clock::now_ms()` never fails.

```rust
// the hooks-message world's generate! block maps:
// "lca:host/log@0.7.0", "lca:host/clock@0.7.0", "lca:host/state@0.7.0",
// "lca:host/session-turns@0.7.0", "lca:host/types@0.7.0"
let now = lca::host::clock::now_ms();
let session = lca::host::session_turns::session_id();
lca::host::state::write("ta.last.none", now.to_string().as_bytes())?;
```

The full source, the notice formats and the rows live in `extensions/time-aware` (`docs/usage.md` describes what a user sees). Named not in this slice: local timezones, a configurable format, and model-behaviour experiments.

## Claude Code plugin catalogs (gh #193): `claude-plugins`

The `claude-plugins` extension is the worked example of a `command` guest that
uses the additive `net` import, `fs` scopes and off-loop dialogs together:

```toml
name = "claude-plugins"
worlds = ["command"]
[capabilities.fs]
workspace = "read-write"
private = "read-write"
[capabilities.net]
hosts = ["api.github.com", "raw.githubusercontent.com"]
```

Its `get-spec` returns `name = "claude-plugins"`, a candidate list
(`add`, `list`, `install`, `remove`) and `extras = [("dialogs", "true")]`, so
the interface invokes the leaf on a worker thread while the confirm modal is
answered. `run(argument)` routes `add <github-url>`, `list`, `install <plugin>`
and `remove <plugin>` over the same pure logic the unit rows drive. Fetching
uses `lca::host::net::request` — the manifest's `net` grant holds the GitHub
hosts; the loopback mirror form is exercised with a test manifest that adds
`[capabilities.net-local] addresses = ["127.0.0.1"]`, because `net` never
reaches loopback and a command-world request is denied rather than prompted
when unmatched. Installed files go through `lca::host::fs` (`workspace` for
`.lca/skills/<plugin>-<skill>/SKILL.md` and `.lca/mcp.json`; `private` for
`installed_plugins.json`), and the preview crosses `ui-dialogs.confirm`.

Everything fetched is validated in memory before any write: the marketplace
and `.mcp.json` must parse, plugin source paths must stay relative inside the
catalog repository, names are `[A-Za-z0-9_-]` up to 64 characters, existing
skill files and MCP server names collide by name, and a failed write rolls
back the earlier writes. The `.mcp.json` merge splices only the new member text
into the existing document so unrelated entries and keys keep their exact
bytes. Bounds (1 MiB per response, 256 KiB per skill, 512 KiB manifest,
16/256/64/32 counts) are named in refusals. Not this slice, stated plainly:
hooks/commands/agents of a Claude plugin, companion files under a skill
directory, git-URL or object plugin sources, non-GitHub forges, user-global
`~/.lca` installs, and catalog removal. The command's host alias
`/claude-plugins` is registered in `crates/lca-cli/src/tui/commands.rs` beside
`/revert` and `/diff`.

## Nested tool calls: the deterministic `batch` extension (gh #54)

The `batch` extension is the deterministic `tool`-world orchestrator (option
(b) of the codemode issue); the JavaScript runtime (option (a), #192) is the
sandboxed `codemode` tool described below
([ADR-0060](adr/0060-sandboxed-javascript-extension.md)):

```toml
name = "batch"
worlds = ["tool"]
[capabilities.tools]
reason = "Runs the listed tool calls through the host's tools orchestrator."
```

The manifest declares only `[capabilities.tools]`; without it the world still
links (the host serves `lca:host/tools` in its denied state) and every nested
call answers a recorded `not-granted` refusal. The guest maps every tool-world
import in its `wit_bindgen::generate!` `with:` block (including
`lca:host/tools@0.7.0`) and implements `get-schema`/`run`; its
`ToolRunner` implementation is a two-line call to
`lca::host::tools::execute_tool(name, arguments)`. The host stamps the child's
`<parent>/<n>` call id, runs the same validation, hooks, and permission checks
as a model-issued call, enforces the eight-level nesting cap, and returns
unknown tools, blocks, and failures as `is_error` results rather than host
errors. A `batch` call inside `batch` is refused by the guest at parse time
(recursion is not allowed) before the host depth cap would even matter.

The core is one shared pure module over a `ToolRunner` trait: the WASM guest
implements it over the import, the native twin over the turn's
`ToolsRegistryView` (plus `Capabilities::check_tools` for the same recorded
denial), and `batch_tool_spec()` builds the model-facing schema once for both
delivery modes (pinned by `the_batch_tool_schema_is_the_same_in_both_delivery_modes`).
The native `execute_tool_for_turn` runs the synchronous core on
`spawn_blocking`, because the batch blocks on each nested reply while the turn
serves those nested calls on its own polling task; blocking the polling thread
would deadlock the turn against itself.

`calls` is 1 to 32 entries, run sequentially in input order (a WASM guest is
single-threaded; pi's parallel `Promise.allSettled` is deliberately not faked).
Each call is `{tool, arguments?, max_chars?, lines_containing?}` and the batch
takes `total_chars` (default 16000, hard cap 32000). Filters compose in a fixed
order: `lines_containing` splits on `\n`, keeps matching lines, and reports
`omitted N of M lines`; `max_chars` keeps the first N characters of that kept
text and reports `truncated N chars`. The whole rendered summary is then capped
at `total_chars` by keeping a prefix and appending
`[batch budget: omitted N chars; K of M calls not fully shown]` such that the
returned text never exceeds the budget. Every malformed-input refusal starts
with `batch: ` and names the rule; the parser is property-fuzzed over arbitrary
strings (and the budget invariant over arbitrary unicode output) like the other
untrusted-input parsers. The committed component carries its
`fixture_current` probe pin and the catalog/CI/publish rows, and
`docs/usage.md` describes the model-facing shape.

## Codemode scripts: the sandboxed `js-host` extension (gh #192 P2)

`js-host` is an ordinary installable extension declaring the `tool`,
`tool-catalog`, `command` and `hooks` worlds. Its manifest grants
`[capabilities.tools]` and `[capabilities.fs]` with `workspace = "read"` and
`private = "read-write"` (P3 dynamic `.js` files; no `net`, `process`, `pty`, or
`ui` grant; `ui-dialogs`, `log`, `state`, `session-turns` and live `trust` are
always-granted imports). It embeds QuickJS (`rquickjs 0.15`, pinned; see
`docs/platform-notes.md` for the pinned WASI SDK build) and registers the
`codemode` tool. Its argument
is raw JavaScript source in `{ "code": "..." }` (omit `code` for the fixed
engine probe `6 * 7`); the source runs as the body of an `async` function, so
top-level `await` and `return` work, and an optional first line
`// @options: {"max_output_tokens": <n>, "timeout_ms": <n>}` bounds the model
output and wall deadline (defaults 10,000 tokens and 300 s; unknown option
keys and invalid values are refused by name).

The script API is:

- `await tools.<name>(args)` — run another callable tool through the real
  `serve_nested` path (callable gate, validation, hooks, permissions, approval,
  redaction, `<parent>/<n>` ids, depth 8). The host call is synchronous, so
  `Promise.all`/`Promise.allSettled` preserve result order but do not run in
  parallel. Each function returns a Promise that rejects with the tool's error
  text; a tool with a declared output schema and a `structured_content` payload
  resolves to the parsed value, an image result resolves to an image block
  `{ type: "image", data, mimeType }` (an array when there are several), and
  everything else resolves to its text. Hidden, model-only, disabled, inactive
  and recursive `codemode` calls are refused by name.
- `ALL_TOOLS` (`[{ name, description }]`), `searchTools(query, { limit?,
  namespace? })` and `describeTool(name)` — discovery over the callable set via
  the host's `list-tools`/`describe-tool` reads. `describeTool` returns
  `{ name, description, parameters, outputSchema?, namespace? }` with parsed
  JSON Schema objects, or `undefined` for an unreachable tool.
- `text(value)`, `console.log/info/warn/error/debug(...)`, `image(dataUrl |
  { image_url } | { type: "image", data, mimeType })`, `exit()` and a top-level
  `return` — framing is pi's (`Script completed|failed`, wall time, numbered
  text items, `<console_output>`, a bounded `<nested_calls>` summary, and
  `Script error:`). `image()` accepts base64 data URLs/objects and
  PNG/JPEG/GIF/WebP bytes (checked against the sniffed signature); emitted
  images land in `tool-result.images`. Output is capped at 16 Mi characters /
  100,000 items, model text is truncated head+tail to `max_output_tokens * 4`
  characters (no temp spill), and source is capped at 256 KiB.
- `store(key, value)` / `load(key)` — a small JSON document in the extension's
  own `state` bag, keyed by the active session id from `session-turns`
  (`codemode-store-<session-id>`). One value is capped at 256 KiB of JSON and
  all values together at 1 MiB; over-quota writes name the key and are refused.
  Writes commit only when the script succeeds (a failed/interrupted script
  leaves the prior document untouched); `store(key, undefined)` deletes on
  success.
- Limits: at most 64 nested tool calls per script (the 65th is refused by name
  before reaching the host), one fresh 256 MiB QuickJS heap per script inside
  the manifest's 512 MiB ceiling, and the P1 1,000-poll CPU budget/interrupt
  handler so a runaway loop returns a structured timed-out error without
  unloading `js-host`. Script errors, timeouts, memory exhaustion and invalid
  images return error results with partial output and the nested summary, never
  a guest trap.

## Dynamic `.js` extensions: the trust-gated factory loader (gh #192 P3)

The `tool-catalog`, `command` and `hooks` worlds share one dynamic loader over
two directories: project `<cwd>/.lca/extensions/js-host/*.js` (listed and read
only while the live `lca:host/trust.project-trusted()` answer is true;
re-checked on every load/`/reload`, never cached across revocation) and global
`~/.lca/private/js-host/*.js` (the extension's `private` scope, user-owned,
loaded regardless of folder trust). `fs` grants are the manifest's
`workspace = "read"` and `private = "read-write"`; the additive `trust` import
is always granted (`tool`, `tool-catalog`, `command` and `hooks` worlds) and
the additive `log` import on `command` exists for the one-notice/one-log-line
error path. JS files inherit `js-host`'s manifest grants; there is no per-file
manifest and no per-file consent dialog - project files inherit the trust
gate, global files are the user's own. No hot watcher: `/reload` re-reads.

Each file is one module with a default factory and no module loader:

```js
export default function (lca) {
  lca.registerTool({ name, description, parameters, exposure?, execute });
  lca.registerCommand(name, { description?, handler });
  lca.on(event, handler);
}
```

`import`, `require` and non-default `export` are refused by name; the factory
transform keeps line numbers and executes the body as an async function so an
`async` factory works. Tools are namespaced `js.<file>.<declared>` (file stem
and declared name validated: letters, digits, `_`, `-`); a declared `read` is
exposed as `js.<file>.read`, never the built-in name. Duplicate file stems
across project/private (project wins), duplicate tool/command names inside a
script, unknown exposures and non-JSON parameters are refused and reported by
name through the log/notify-once channel. `parameters` defaults to an empty
object schema and may be an object or JSON text; `exposure` defaults to
`direct` and accepts the four host exposures.

**Tool shape.** `execute(toolCallId, params, signal, onUpdate, ctx)` receives
the parsed argument object and a context with `ctx.ui`; it returns a string or
a pi-style `{ content: [...] }` (text blocks are joined). A thrown error is a
tool error result, never a guest trap.

**Hook shape.** `lca.on(event, handler)` accepts the frozen hook points
(`pre-tool-use`, `post-tool-use`, `pre-turn`, `post-turn-end`,
`attention-required`, `session-close`) plus pi aliases (`tool_call`,
`tool_result`, `turn_start`, `turn_end`, `session_shutdown`). Handlers receive
`(event, ctx)`. `pre-tool-use` receives `{ event, toolName, toolCallId,
arguments, parent, input }` and may return `{ block: true, reason }` or
`{ replace: { name, arguments } }`; the host's pre-tool pipeline maps the first
verdict and runs the replacement through the permission layer without
re-hooking. The other five events observe only. A handler throw is logged and
disables only its script.

**Command shape.** `handler(args, ctx)` returns a string (shown as a widget) or
nothing; `/js` lists the registered `<file>.<command>` entries,
`/js <file>.<command> [args]` invokes one through the `command` world, and the
command spec declares `extras = [("dialogs", "true")]` so the interface invokes
it on a worker thread. The root `/js` alias is a host alias onto the
`js-host.js` leaf alongside the canonical name.

**`ctx.ui`.** Maps only to host `ui-dialogs`: `confirm`, `select`, `input`,
`editor`, `notify` (sync returns, `await`-compatible; headless answers the
denied values). No custom modal, and no new `ui` grant. Tools and hooks are
off-loop; a command that asks a question relies on the dialogs extra.

**Capabilities.** `lca.fs.read/write/delete/list/stat(scope, path)` and
`lca.net.get(url, headers?)` cross the host imports; the manifest's fs scopes
are the grant (workspace read + private read-write), `net` is linked denied and
refused by name, and `lca.fs.write`/`delete` require a read-write scope.

**Containment and limits.** Up to 64 script files; 256 KiB source cap; one
persistent QuickJS runtime per guest world (built once at load and rebuilt when
the trust answer changes) with the same 256 MiB heap, 1,000-poll CPU budget,
300 s timeout and output caps as `codemode`. A parse/factory error disables only
that script with one notice and one log line; a handler throw returns a tool
error and disables only that script; `/reload` re-reads the files.

P4 (owner decisions, not built): first-class `/name` commands via a new
`command-catalog` world, runtime `registerTool` after load (`specs_version`
re-plan), branch-scoped `store`, parallel nested calls, model/classifier/image
model access and snapshots.

## Markdown transforms

The markdown pipeline takes an ordered list of pre-parse transforms (gh #12): pi's `registerMarkdownTransformer`. Each transform sees the raw source and a small context (whose markdown it is, whether the message is streaming, the available width) and returns the source the parser sees next. Transforms run in registration order; a transform that panics behaves as identity, so a hostile transform cannot break the render.

What it is not: this is not a WIT world and there is no WASM-facing export yet. A native (Rust) extension provides one by implementing the optional `ExtensionDispatch::markdown_transformer` method (the default is absent); the host collects native transforms into the transcript's pipeline in registration order. The WASM export ships with the first third-party-shaped consumer. Reasoning runs render as plain wrapped lines rather than parsed markdown, so transforms see user and assistant sources only.

## Writing a provider

A provider extension lists models, streams completions, and handles authentication.

**The guest half is one adapter, and your file is a declaration.** Every in-tree
provider - and every third-party one should - declares
`lca_subscription::wasm_provider_guest!` rather than writing the component guest
itself. The macro owns the parts that are the same for every provider: the
`wit_bindgen` binding for the `provider` world, the capability view over the host
imports (net, credentials, oauth, resources, log - **including**
`net_response_headers` and `resource_read`, the two the trait's defaults answer
wrongly), the WIT-to-protocol request conversion with `extras` copied on messages,
tools, the request and model rows, the `completion-stream` resource (with a failed
open delivered as the stream's own typed error, so `retryable` survives), the event
mapping table, and the identity/login/model shells. Seven copies of that shell is
what gh #633 removed, along with the drift they had grown.

What is left in your `wasm_mode.rs` is a declaration of **what is yours**:

```rust
lca_subscription::wasm_provider_guest! {
    struct AcmeWasm,
    driver: lca_subscription::ChatDriver<'static>,   // the stream type you speak
    open: |cap: &'static dyn ProviderCap, request: &CompletionRequest| {
        crate::open_stream(cap, request)             // the ONE function both modes call
    },
    models: |cap: &dyn ProviderCap, settings: &[(String, String)]| crate::list_models(cap),
    login: |cap: &dyn ProviderCap, oauth: &dyn OauthCap| crate::run_login(cap, oauth),
    logout: |cap: &dyn ProviderCap, _oauth: &dyn OauthCap| crate::run_logout(cap),
    usage: |cap: &dyn ProviderCap| {
        crate::run_usage(cap).map_err(|err| IdentityOutcome::Failed(err.0))
    },
    options: |_cap: &dyn ProviderCap| Vec::<LoginOption>::new(),
    submit: |_cap: &dyn ProviderCap, _oauth: &dyn OauthCap, _answer: &LoginAnswer| {
        Ok(Vec::new())
    },
}
```

The native handle is the same kind of declaration: `lca_subscription::native_provider!` with the same functions.

`open` must be **the function the native delivery calls** (`open_stream`, which
takes the capability and returns your driver). That is the point of the seam: a
guest path that differs from the native one is how the two modes drifted apart
before, and no provider in the tree has one. The one 401 rule
(`lca_subscription::with_401_retry`) lives in that function, not in the
declaration, because it needs the status the driver reports. Do not carry a
list of names as a fallback. Return an empty list; LCA explains it (gh #766).

**Do not write the shell yourself.** `tests/regressions/633-one-adapter.rs` fails on
a guest file that generates its own `wit_bindgen` bindings, implements
`ProviderCap`, owns an `SseDecoder`/`SseParser` or a `ResponseGuard`, calls
`with_401_retry`, maps protocol events to WIT itself, or grows past 70 lines. That
is not a style rule: each of those shapes was a bug that landed in one provider and
not the others (a lost `retry-after`, a hardcoded `retryable: false`, dropped
message `extras`, and one provider that never reported a truncation at all). If your
provider has logic, it belongs in `lib.rs` beside the native twin, where both modes
run it.

Streaming is a pull resource. The host calls a next function repeatedly and gets one typed event each time.

**A handle from a capability is a resource, and a driver built later does not own it.** When your guest calls `net.request`, the host hands back a handle that stays in its table until `net.close-response` (or the response's own end). Everything between the request and the object that will eventually "own" the handle is **fallible** — a status read, an error-body read — so a `?` there returns with the handle still open, once per failed request. Take ownership on the line after the request with the shared guard, then pass it into the driver:

```rust
let handle = cap.net_request("POST", url, headers, Some(body))?;
let guard = lca_protocol::ResponseGuard::new(cap, handle);   // ownership starts here
let status = cap.net_response_status(guard.handle())?;        // `?` is now safe
```

`ResponseGuard` lives in `lca-protocol` beside `ProviderCap`, because every provider has this shape and not every kit (the Anthropic one has no transport) depends on a wire kit. It closes on `Drop`, and `guard.close()` closes early for the caller about to return a failure — which is what the non-2xx path does, **after** it reads the headers it needs (gh #278: the host drops a handle from its table on close, so a `retry-after` read after a close is `NotFound`). For an answer outside 2xx call `guard.refuse(status, |body| …)` (gh #750): it reads the error body and `retry-after`, closes the handle, and returns the failure with the delay appended when the failure is retryable. Closing manually only on the success paths is how this leaks; the failure path is exactly where nobody is looking.

The events are text delta, reasoning delta, tool call start, tool call argument delta, tool call end, usage, error, `truncated`, and `vendor-event`. `truncated` is the fact the host turns into the "response was truncated at the model's output limit" banner, so report it when the vendor's finish reason says the output limit cut the answer - it is not an error, the partial answer is still delivered, and a retry would produce the same cut.

Three rules keep a provider correct.

Emit a tool call start before any argument delta for that call. A delta with no open start is discarded and recorded as a protocol error.

Do not accumulate argument fragments. Emit them as they arrive with the call identifier. The host joins and parses them, because the host is the side that knows the tool schema.

Use `vendor-event` for anything the typed cases do not cover. It carries a kind string and a JSON payload. Do not encode extra structure inside a text delta, because the host renders text deltas to the screen.

The completion call carries a cache-boundary hint alongside the message list: a count of leading messages the host considers the stable, cacheable prefix, per ADR-0017. If the vendor has an explicit cache-marking mechanism, place it at that boundary rather than guessing from the message shape. If the vendor has no such mechanism, or relies on automatic prefix caching with nothing to mark, ignore the hint; it is advisory, and a provider that doesn't use it is not doing anything wrong. Report `cache_read` and `cache_write` token counts on the `usage` event whenever the vendor's response includes them; this is what makes cache behavior testable at all, per `docs/testing-plan.md`.

For authentication with an API key, read it from the `credentials` capability, and fall back to an environment variable the user can set — declaring that variable under `[capabilities.env] keys = [...]` (gh #170). A sandboxed component starts with an empty environment, so `std::env::var` answers `NotPresent` for anything the manifest did not declare; declaring the names is what makes the fallback work in both delivery modes. Exact names only (a wildcard is refused: the names are what the user approves, and the install screen prints them), the value is absent rather than empty when unset, and a declared name the user did not approve is absent too. Treat the value as a secret: names may be shown, values must not be logged or put in a session record. For a subscription login, use the `oauth` capability. The extension builds the authorization URL and the code challenge, calls begin with **the redirect path and the CSRF `state` it is about to put in that URL** (RFC 6749 §10.12) to get a redirect URL, waits for the callback, and exchanges the code over the `net` capability. The extension never binds a port. The host answers a loopback request only when it arrives on the flow's own path and carries the registered state (gh #629), so a browser's `/favicon.ico`, a second tab, or another flow's callback is `404` and leaves the flow waiting - register a real random state, or, when the IdP echoes none, an unguessable path and an empty state.

Declare the environment override your endpoint reads (gh #157) so the host's ad hoc `net` grant path consults it without provider-specific code:

```toml
[login]
env_base_url = "OPENAI_BASE_URL"
```

With no `[login]` table the host skips the environment and reads stored credentials only. The key is optional and additive: old manifests parse on new hosts, and new manifests parse on old hosts, which ignore the table.

A provider may also export `provider-login` (ADR-0033): `login-options` returns the picker choices the host renders (load them from your own `resources/provider-presets.toml` through `lca:host/resources`), and `login-submit` consumes the chosen id and the field values, stores the secret in your `credentials` namespace, and returns opaque `setting: value` pairs for the host to persist. The host never parses provider-shaped data; it renders the picker, masks the secret, persists the settings, and runs the ad hoc `net` grant when the chosen host is outside the manifest's vocabulary. A provider whose login is self-contained (an OAuth flow) exports `provider-login` returning no options and keeps its flow in `login`.

To offer a custom endpoint of your own (gh #188), declare it as a preset with no `base_url` and explicit `fields`, `kind`, and `default_profile`:

```toml
[[preset]]
id = "custom"
name = "Custom endpoint…"
fields = ["base-url", "api-key", "model"]
kind = "custom"
default_profile = true
```

The host prompts for the declared fields in order and submits the answers to your `login-submit` like any preset. `kind = "custom"` keeps the host's preset-less treatment (no `preset` pair is stored; the extension name stands in), and `default_profile = true` stores bare default-profile keys, like a direct setup. Any field ids are allowed - the host prompts generically and masks `api-key`-shaped ids - and the option rides the same consent and discovery path as every preset.

Build on the shared wire kits (gh #189) instead of writing your own SSE parser. An OpenAI-family provider (`/v1/chat/completions` and/or `/v1/responses`) depends on `lca-wire-openai`: `chat_completions::{SseDecoder, parse_sse, to_wire, tools_wire, map_usage}` for the Completions shape, `responses::{build_responses_body, ResponsesStream, responses_usage, ResponseStreamDriver}` for the Responses shape, and the shared `StreamFailure` vocabulary for every failure. The drivers take no credential callback: they report a failure as an `AttemptFailure` carrying the HTTP status, and the credential lifecycle is one shared rule the caller invokes - `lca_subscription::with_401_retry` refreshes once through `lca_subscription::force_refresh` and retries once, keeps the login on a second 401, and never refreshes for a request that carried no refreshable bearer (`docs/providers/README.md#authentication-two-promises-every-provider-keeps-gh-633`). An Anthropic-family provider (`/v1/messages`) depends on `lca-wire-anthropic`: `build_messages_body` (with `cache_breakpoints` for pi's ephemeral markers) and `AnthropicStream` (thinking signatures emit as `thinking-signature` vendor events until #41). Both kits build for native targets and `wasm32-wasip2`; a second copy of any of these engines outside the kits fails `scripts/docs-consistency.sh`.

Refresh expired tokens before the next call, not on failure. Waiting for a 401 costs a round trip and produces a confusing error if the refresh also fails. The reactive path still exists and is not optional: a server may reject a token the clock still trusts, so `with_401_retry` handles the `401` a proactive refresh could not prevent. Store the triple as one record (`lca_subscription::Credentials`) and renew through `lca_subscription::refresh_once`, or two concurrent callers (and two processes) will replay one single-use refresh token and the loser will log the user out. After a refusal a provider must not delete the login by itself: call `lca_subscription::purge_if_unchanged`, which keeps a login another process renewed meanwhile and only clears a truly revoked one.

## Ad hoc path grants (`[capabilities.fs]` with no fixed scopes, gh #5)

There are two ways a guest reaches files through `lca:host/fs`. A manifest can request the four fixed vocabulary scopes (`workspace`, `private`, `home-config`, `temp`) as before, and the user approves them at install. Or a manifest can declare `[capabilities.fs]` with **no fixed scopes** and reach only paths the user explicitly attaches to that extension with `lca ext grant-path`:

```toml
worlds = ["tool"]

[capabilities.fs]
```

That empty declaration is the fs counterpart of `[capabilities.net] hosts = []`: it asks for the capability, holds no path, and its consent line reads "Files: no fixed scopes. It can only reach paths you attach to it yourself as ad hoc grants." The manifest can never name a path or widen this; the user attaches an exact file or directory under a scope name they choose:

```sh
lca ext grant-path my-extension sessions ~/.lca/sessions       # scope `sessions`, read-only
lca ext grant-path my-extension out ./generated --read-write   # read-write
lca ext revoke-path my-extension sessions
lca ext paths my-extension
```

A grant is persisted per project and per extension in the grant store, with the exact path canonicalized at attach time and its mode. The guest calls the existing `lca:host/fs` functions naming the attached scope and a path relative to it:

```rust
let entries = lca::host::fs::list_entries("sessions", ".")?;
let bytes = lca::host::fs::read("sessions", "project/session-id/log.jsonl")?;
```

The attached root is the confinement boundary exactly as a fixed scope is: parent traversal, absolute paths and symlinks out are refused, a `read` grant refuses `write`/`delete`, an unattached/unknown scope name is refused by name and recorded as an `fs` denial, and broad grants (`$HOME`, `/`) are just directory attaches. One deliberate difference from the fixed scopes: an attached path **inside the agent state directory** (for example `<data>/sessions`) is allowed - it is the user's explicit attachment - while any non-attached state-directory path stays refused under every fixed scope and under an attached root that does not contain it. The engine reads the grant store per call, so attach/revoke takes effect on the next `fs` call without a reload. The worked example is `extensions/session-query` (which asks only for `[capabilities.fs]` and documents its `sessions` scope); a per-call arbitrary-path prompt is not in this slice.

## Capabilities in practice

Ask for the smallest set that works. A user comparing two extensions that do the same thing picks the one asking for less, and a reviewer will say so publicly if the set looks wide.

Declare `net` with exact hostnames where possible. A wildcard is sometimes necessary for a content delivery network and it always reads as broader. A pattern without a port grants 443 only; pin one, `host:8443`, when the service really is on a non-standard port, and the consent text will show it. `net` never reaches a loopback or private-network address, even if a hostname happens to resolve there; if the extension genuinely needs a local address, such as a provider talking to a model server on the user's own machine or network, declare `net-local` instead, which has its own, honest consent text for that broader-than-this-machine reach. See the capability catalog and ADR-0011.

Do not ask for `home-config` unless reading an existing tool's login is the actual goal. It is the scope most likely to make someone stop and think.

**A shadow store cannot be driven through `git` from a guest (gh #224).** `process.spawn(program, args, cwd-scope)` carries no `env` and the guest cannot learn the absolute path of its `private` scope, so `--git-dir`/`--work-tree`/`GIT_INDEX_FILE` cannot be pointed at the extension's private store from inside the sandbox. The `revert` extension therefore keeps a content-addressed snapshot store in its own `private` scope (keyed by `session-turns.session-id()`) and renders unified diffs in-guest; it declares no `process` capability at all. Since gh #667 each new checkpoint also records `turn_record_id` from the shared active-branch `session-turns.current-turn()`/`turn-at`/`turn-of-record` resolver (the same resolver `/tree` numbers rows with), so restoring a branch-local turn or an assistant row never crosses into an abandoned branch; legacy checkpoints without ids keep reading by `seq`/`turn`, and a fixed-size `retention.json` counter proves eviction so a target older than the retained last 8 refuses by name (gh #676) instead of falling back to session start. The `command` world offers `/revert to-turn <N>` and `/revert to-turn-record <ID>` (the same leaf as `lca revert.revert ...`) to restore the state before a turn; `/tree`'s branch-back choice queries `checkpoint-status` and dispatches `to-turn-record <selected-row-id>`; the interface never reads the extension's private store. Anything with a similar "shell out against a private store" shape faces the same constraint.

`process` and `pty` capabilities both need a reason string that is shown verbatim at install time. Write it for a person who does not know what the extension does. Reach for `pty` specifically when the spawned program checks whether it has a real terminal and behaves differently without one; `process`'s plain pipe-backed streams are enough for anything that doesn't. On a build with no operating system (the web target), both refuse a granted spawn with the permission-shaped "this build cannot start programs" error before any prompt, and nothing runs (gh #687).

**A spawned process is yours to end, and `on_session_close` alone will not do it.** The host does reap a child eventually — the capability engine owns the handle table and its `drop` kills the whole tree — but that engine is shared by every extension in the session, so "eventually" means "when the registry goes": in between, your child keeps running with no one reading it. Hold nothing back, either: a handle your extension forgets is a process still alive, because the engine's own `drop` is the last resort, not the first.

**`on_session_close` is a `hooks`-world export, and it is not guaranteed to run.** Two separate reasons, and both matter:

- **The host dispatches it only to an extension that declares the `hooks` world.** `wit/world-hooks.wit` is the one definition exporting `hook-session-close`; the `ui` world exports `render` and `interaction` and nothing else. An `on_session_close` you write on a `ui`-only (or `tool`-only, or `provider`-only) extension is **dead code** — the host will never call it, and nothing used to warn you, because the trait's hook methods were required and the compiler asked for a body. They have defaults now, so a world that does not export them inherits an observation no-op instead of an obligation.
- **Even for a `hooks` extension it can be skipped entirely.** A crash, a `kill -9`, or a machine losing power never reaches a session close at all.

So the teardown that always runs is your own: put it in `Drop` on your handle, or in one idempotent teardown a `Drop` calls and `on_session_close` may also call. Take the handle out of its slot before acting on it, so a second call is a no-op rather than a second kill — a normal exit fires every net you have. The reference `ui` extension keeps exactly one: `Drop` → `end_panel_session`, which `take()`s the handle first.

**Do not implement a hook method you cannot receive.** If you want a hook, declare its world in the manifest (`worlds = ["hooks"]`, or `"ui", "hooks"` for both) *and* in the handle's `worlds()` — a native handle answers `worlds()` itself, and that answer is what the host dispatches on. A component that exports a world its manifest omits is a self-contradicting package: the host reports it at load rather than guessing which half you meant.

A panel that shows a live program's output is a **screen**, not a stream: keep the output you have read and re-render it every frame, because a frame where the program produced nothing is the normal case and drawing only the newest chunk means drawing a blank panel. Bound what you keep (both bytes and rows), trim on a line boundary, and strip escape sequences — the host's `sanitize_text` turns a control character into visible `\xNN` text, so raw SGR reaching a panel shows as `\x1b[31m` debris rather than colour.

If an extension needs a response from the current model as an input to its own logic, rather than only producing output the model reads, that is `completion`, not a call to another extension. There is no extension-to-extension calling in this design; see ADR-0008.

Test the denied path. A user can revoke a grant, and an extension that panics when a capability is missing fails badly at the worst moment. Every capability call returns a result. Handle it.

`fs` writes and deletes may answer `permission` because the user has a rule or declined, or because a workspace write touches a credential file or a project control file. Report the text; do not try another way.

Declare `license = "Apache-2.0"` in `extension.toml`. The licence check (`cargo deny --workspace --all-features check`) covers every crate of the workspace, extensions included, so a GPL dependency fails the gate before a component is published.

A `[limits]` table is optional and independent of `[capabilities]` — a limits-only package still gets it applied. `memory_mb` is **mebibytes** (1..512, default 64) and caps the instance's linear memory; `fuel_per_call` is the execution budget for a single call (1,000..1,000,000,000,000; the host's default when the key is absent is 25,000,000, `DEFAULT_FUEL_PER_CALL`, measured for a 32-model provider catalog). The host clamps each request to its own maximum, so asking for more is a hint, not an error. The whole table is a resource hint: it never grants anything and never widens what the manifest asked for.

The other three keys opt in to state-preserving behaviour:

- `cancel_grace_ms` (0..2000, default 0) lets a cancelled call finish for that long before it is interrupted. A blocking import still returns as soon as the turn is cancelled, so a guest that sets this key must treat that error as "stop now" and return; the instance is then kept. A guest that never returns is stopped when the grace ends, and a call that inherits a cancel at its start gets no grace. Zero keeps the 50 ms cancellation rule (NFR-29).
- `on_crash` is `"disable"` (the default) or `"restart"`. With `"restart"`, a trap or a memory-limit failure discards the instance and reports what happened (including the MiB ceiling for an out-of-memory failure) while keeping the extension enabled; the third such failure within ten minutes disables it. Fuel exhaustion and cancellation never count as crashes. State in the old instance is gone after a crash either way.
- `exclusive = true` (default false) runs at most one tool call of the extension at a time, so two sessions share one instance one after the other instead of each getting a fresh one. A waiting call still ends on Esc. While a call runs, the tool list is answered from the specs already declared, so the interface does not wait for a page load. One of its tools cannot call another of its own tools: a nested call is refused instead of waiting for itself.

## Testing

`lca-testkit` provides a fake host. It instantiates a component with a configured capability set and asserts on the calls it makes. For a provider extension specifically, script realistic usage numbers, including cache read and write counts, on every scripted turn; `docs/testing-plan.md` has the full cache-behavior test scenarios this makes possible, and they apply to a third-party provider the same way they apply to the first-party ones.

```rust
#[test]
fn counts_words_in_a_workspace_file() {
    let host = FakeHost::builder()
        .grant_fs("workspace", Mode::Read)
        .file("notes.md", "one two three")
        .build();

    let result = host.call_tool("word_count", r#"{"path":"notes.md"}"#);
    assert_eq!(result.text(), "3 words");
}

#[test]
fn reports_an_error_when_the_grant_is_missing() {
    let host = FakeHost::builder().build();
    let result = host.call_tool("word_count", r#"{"path":"notes.md"}"#);
    assert!(result.is_error());
}
```

The second test is the one authors skip and should not. It covers the revoked-grant path.

Tests run offline. The fake host refuses network calls unless a test opts in with a recorded response.

## What a user sees when your extension crashes

A guest that traps is disabled for the session (FR-EXT-3), and the message the user reads names the extension, says what class of failure it was, and gives them a command that runs:

```
`word-count` crashed while running. To keep working without it, run
`lca ext disable word-count` (or `lca --no-extensions` for one run); a fresh
install often fixes it: `lca ext install word-count`.
```

The crash is classified from `wasmtime::Trap`'s own variant, never by reading the message text, and the runtime's words are not shown: a trap payload can carry a memory address, a module path or one of your constants, and that is not something a user needs in their scrollback. The raw text is kept for `LCA_DEBUG` and the session record.

With `on_crash = "restart"`, the first two crashes in ten minutes discard the instance and answer that it was restarted (naming the MiB ceiling for an out-of-memory failure), leaving the extension enabled for the next call; the third disables it with the ordinary message. Fuel exhaustion and cancellation do not disable anything either way.

Two consequences for you as an author:

- **A `panic!` in the guest arrives as "crashed while running".** That is the truthful description of an `unreachable`, and it is what tells the user to disable your extension rather than the agent.
- **A host-side failure is not blamed on you.** If the agent's own glue breaks mid-call the message says so and asks for `/bug`, because telling someone to disable an innocent extension is worse than telling them nothing.

If you write a test that asserts your error text reaches the user, it will not: the message is the host's, built from the class. Assert your extension's *behaviour* (a `result` with an error, a `GuestReason`) rather than a trap, which carries no guest-authored text by design.

## Building both ways

The same source compiles two ways. The component build is what third parties publish. The native build is for extensions that ship inside the agent binary, where there is no marshaling and no sandbox.

The trait that `wit-bindgen` generates is an ordinary Rust trait. An implementation of it compiles for a native target as easily as for `wasm32-wasip2`. To make an extension work both ways, keep the implementation free of anything specific to the component build, and put host access behind the generated import functions rather than calling the operating system directly.

**Declare one schema.** The two modes register the same tool, so they must hand the model the same `parameters` document. Build it once in a function that needs neither host access nor a platform module — `lca-protocol` plus `serde_json` only — and call it from both sides: the native `tool_specs` and the WASM `get-schema` export, which receives the same document as JSON text. A second hand-written copy is the failure this rule exists to prevent, because a copy diverges silently in whichever direction its author forgot: the `question` extension's WASM `get-schema` carried a shortened schema with no `items`, so a WASM-mode model was told its array was untyped, answered with plain strings, and had every call rejected — by the host's validator (which grew `items` enforcement in gh #306) and by the guest's own argument parser (gh #298). `hash-edit`, `webfetch`, and `question` all build one spec and share it across the two modes; the parity is worth a test that compares the two outputs for exact equality rather than checking one field.

Native mode is for first-party code only. A third-party extension compiled into the binary has no capability boundary at all, and the agent labels it unsandboxed in the extension list.

**Project data is gated on folder trust, and a guest can ask.** `lca:host/trust` is always granted: `project-trusted()` answers whether this workspace is trusted (ADR-0039), **asked at the moment you build the text**, so a `/trust` decision mid-session reaches your next request instead of being frozen at instantiation. A guest that reads project data — `.lca/...` files, project rules, project-supplied configuration — must ask first and contribute **nothing** when the answer is false. Put the check in the one function every read goes through (the *load*, not after it: a check after the read still leaks through a cache), and say what you withheld with `notify-once(key, message)`, which the host deduplicates and caps. `hooks-trust` is a different thing and not a substitute: it is an operator-decision *input* (your extension votes, the operator decides), and the `state` bag is your own storage, never the host's trust store.

Two shipped extensions are the reference: `project-memory` and `rules-compat` gate their discovery this way (gh #634), and `skills` gates its `.lca/skills` read the same way. A permissive default reintroduces exactly the bypass this closes: `stream-guard`'s WASM guest read `.lca/extensions/stream-guard/rules.toml` unconditionally, so any repository it was opened in could inject stream rules the user never approved while the native twin refused them (gh #300).

Native delivery has no `notify-once` seam (no interface reaches a transform), so a native handle gates silently and the withholding is stated in its doc comment. The host-side skills merge goes further and surfaces the withheld line itself, because it owns the turn's event sink.

Two parity rules follow from the same class of omission (gh #566), and both are cheap to keep:

- **Never write `extras: Default::default()` on a record whose WIT twin carries `list<extra-pair>`.** The host copies those pairs across faithfully, so an empty map on the guest side silently drops the per-message `extras["queue"]` steering marker (ADR-0038), and the two delivery modes stop agreeing about the same message. Map every pair both ways; it is a one-line conversion, not an ABI question.
- **A reasoning block arrives as a `content-block` case, with its replay signature (gh #352).** `ContentBlock::Reasoning { reasoning, signature }` crosses the ABI as `reasoning(reasoning-block { text, signature })`, so a provider that has to resend a signature reads it from the block - never from a message extra. `signature` is optional because absent and empty are different facts: a vendor that issued none must send no field at all, and an empty one is what a gateway rejects. The pre-0.7 `thinking-signature` extra is still written by the host for guests built before the case; do not read it in new code, and do not treat its presence as the signature's source.
- **Never put a multi-second `std::thread::sleep` in kit or guest code.** A guest has no cancellation flag it can read: the epoch trap fires only at a guest code point, and a blocked sleep has none, so a device-code wait cannot be cancelled until its interval ends (gh #566 measured a five-second interval that could not be cancelled). Slice the wait into ~25 ms steps, make one real host call between them - that call is the boundary a guest's trap can fire at - **and read the capability view's `is_cancelled()` between slices as well**, because natively the host call alone is not guaranteed to consult the flag (a resource read answers the same thing before and after a cancel). Producing a `ProviderCap` view for a native extension means overriding that method with the real flag. A WASM guest keeps the trait's `false` default and relies on the trap. Report a cancel as a cancel rather than as a timeout. The host-side version of the rule is in [capabilities.md](capabilities.md#oauth).

Native code that can be cancelled must implement two dispatch methods as a pair. `interrupt` flags the capability engine (`cap.cancel()`) so a blocked host wait returns promptly, because no epoch bump can reach code sharing the caller's thread. `turn_started` clears that flag again (`cap.reset_cancellation()`); the host calls it once at every turn boundary. Implementing only `interrupt` latches the flag: after one cancelled turn, every later call in the session fails with "request cancelled by the user". The WASM host does both sides itself; a native implementation must do its own half. The conformance extension carries the pair, and `openai-compatible`'s `turn_started_clears_the_interrupt_left_behind` is the regression row. As a backstop (gh #97), the host also notes every native engine it builds (`ExtensionRegistry::note_engine`) and resets all noted engines at the same boundary, so an interrupt-only handle cannot latch the session even when its own `turn_started` is a no-op; keep the pair anyway, because a host that never noted the engine (a test-built native, a future construction path) still relies on it.

## Publishing

An extension is an OCI artifact. Any registry that implements the OCI distribution specification works, including a personal namespace on a public container registry.

```
wkg oci push ghcr.io/yourname/word-count:0.1.0 word_count.wasm
wkg oci push ghcr.io/yourname/word-count:abi-0.7 word_count.wasm
```

Push two tags. The version tag is immutable and identifies this exact release. The ABI line tag moves and is what the update resolver reads. The first-party publish script enforces this: it never writes a version tag that exists with other content.

Note what this publishes: the **component and its manifest**, which is what
`lca ext install` consumes. It does not publish the WIT package `lca:ext` —
that is vendored, not fetched (see [Getting `wit/`](#getting-wit)). A component
requires no registry entry for the interface it was built against; the host
links against its own copy.

`lca ext install` reads `extension.toml` from the artifact's OCI config blob, with the second layer as a fallback, and the component from layer0 (`application/wasm`). `scripts/publish-oci.sh` publishes exactly that layout, and the repository's release workflow runs it for the first-party extensions - a bare `wkg oci push` of the component alone produces an artifact with no manifest in it, so pack the manifest into the config blob the way the script does. A user's agent resolves the moving tag to a digest at update time and loads by digest afterward, so the moving tag never decides what runs on an already-installed machine.

Users install with the reference.

```
lca ext install ghcr.io/yourname/word-count:abi-0.7
```

First-party extensions take the shorthand (gh #252): a bare name
(`lca ext install antigravity`) or name-plus-tag
(`lca ext install antigravity:unstable`) expands to the official
repository (`ghcr.io/misaalanshori/lca/<name>[:tag]`). Anything with a
slash stays exact, and an explicit tag is always used as written.

**The default tag follows the channel of the binary you run** (gh #615,
gh #646, ADR-0043): a release build resolves a bare name to `abi-<line>`
only; an unstable build tries `unstable` first and falls back to its own
`abi-<line>` tag, because the unstable channel publishes a curated set
and the line tag publishes the rest from the same commit range. The
fallback is one-way and never `:latest` - the artifact must link against
this binary's ABI, and a release must install release artifacts or say it
cannot. The binary knows which it is from its own version
(`X.Y.Z.b<sha7>` iff the unstable workflow built it), so nothing is
configured. Same rule for the `/extensions` hub, whose catalog is
authored in the release form. A row may carry `min_host = "0.8.0"`;
releases older than that do not show it. v0.7.0 ignores the key. If a tag
is simply not published yet (a fresh ABI line, before the release that
publishes it), `lca ext install` says so and names the channel's tag as
the way through.

An OCI registry is not the only option. Any HTTPS host works: zip the component and `extension.toml` together with nothing else added, publish two URLs the same way, one for the fixed version and one that always points at the current release, and a user installs with `lca ext install https://yourhost.example/word-count-abi-0.7.zip`. The update mechanics are identical either way; see ADR-0010.

A git repository works too (gh #59): `lca ext install git+https://git.example.com/team/pack` clones the repo, checks out the default branch, and pins the commit in the lockfile like an OCI digest pins bytes. Append `#<rev>` for a branch, tag, or commit (`git+https://...#v1.2.0`); the lockfile keeps the typed ref (branches advance on `ext update`) and the resolved commit separately. The checkout reads like a local package directory: one top-level `extension.toml`, at most one top-level `*.wasm`, `resources/**` below it — anything else a repo carries (README, CI configs) is ignored. The `git` command must be on PATH. A clone that has not finished in 60 seconds is stopped **as a process group**, so the transport helper git spawned (and the connection and credential it was holding) goes with it, and the scratch checkout is removed on every path out, including the timeout (gh #631).

### An `@sha256:` pin is verified, never treated as a tag (gh #631)

`lca ext install ghcr.io/you/word-count@sha256:<64 hex>` pins content, and the
resolver treats it as a claim about bytes: it asks the registry for the manifest
**by that digest**, hashes what came back, and only then parses the document. A
mismatch refuses the install and nothing is unpacked. Only `sha256:` with 64
lowercase hex characters is accepted — that is the one form this build can check,
and an unchecked pin is not a pin. A pin names no tag, so the channel rule
leaves it alone, and a two-layer artifact (`extension.toml` in `layers[1]`, no
config blob) verifies each blob against **its own** descriptor.

To pin a first-party extension, use the full name:
`lca ext install ghcr.io/misaalanshori/lca/antigravity@sha256:<64 hex>`. The
short name does not take a digest. The publish log prints the digest of every
image after `published`. `lca ext update` leaves a pinned extension alone and
says so.

### The token endpoint must be the registry's own origin (gh #631)

Anonymous pulls still run the bearer-token dance, and the pull token goes only
to a realm on the registry's own origin — or to one pinned extra pair over
https, which today is Docker Hub's `registry-1.docker.io` → `auth.docker.io`
and nothing else. A challenge naming any other host is refused by name before a
request is made, so a hostile registry cannot name a host and collect the token
the real one issued. A cached token is scoped to the realm that issued it, and a
redirect to a different origin — including an `https` → `http` downgrade on the
same host — drops it.

Both fetches are bounded: 60 s for a response head (per redirect hop, and for
the token exchange) and 300 s for a body transfer, the numbers the `net`
capability uses. A registry that accepts the connection and then says nothing
fails the install with a sentence naming the phase instead of hanging it.

## Project-local extensions

A repo can ship its own tools without publishing (gh #138): drop one directory per extension into `.lca/extensions/`, each holding an `extension.toml` and a `component.wasm` — the same two files an install lays down, minus the digest (the repo is the record). They load when the project is trusted (persistent or session trust; an untrusted project ignores the directory, and its presence triggers the trust prompt like a `.lca/config.toml` does). Grants still prompt exactly as installed extensions do, and `lca ext disable <name>` applies. Most-specific scope wins: a project-local extension shadows a same-named installed one. `--no-extensions` skips them with everything else.

This directory is *only* read when it is genuinely project-local. Launching `lca` from your home directory makes `<cwd>/.lca/extensions` the same place as the installed set (`~/.lca/extensions`), and in that case the scan is skipped entirely: there is nothing project-local to find, and the installed set already covers it. The comparison is canonical, so a symlinked `$HOME` or macOS's `/var` → `/private/var` is recognised as the same place rather than silently colliding. A **genuine** `.lca/extensions/<name>/` in a real project that is missing its `component.wasm` still warns — that diagnostic is about a repository file, and it stays.

## What an update re-asks about

A new `extension.toml` or a new file in `resources/` is enough for an
update; the component may stay the same (gh #727).

The user's approval covers your manifest's **declared authority**, and it is
compared fact by fact after an update (gh #631). What counts as authority: a
grant in `[capabilities]`, a kind in `resources`, an entry in `worlds`. What
does not: `description`, `version`, `abi`, a `reason` string, `[limits]` (a
host-clamped hint), and `[login]` (its hosts are already `net` grants).

Two consequences worth designing around. Fixing a consent sentence or adding
a comment will not re-prompt anyone — but adding a `resources` kind will, even
if the bag is small, because a skill pack reaches the model's prompt. And
because the comparison is set inclusion, shipping a narrower grant than before
(`read-write` back to `read`, dropping a world) installs silently. That is the
intended direction: narrowing never asks.

`lca ext update --yes` and `lca update --extensions` answer the prompt for
you; both are explicit flags, and neither is ever the default.

## Versioning

The extension version is yours. The ABI version is not.

The `abi` field names the ABI line the component targets. The host loads the current ABI minor version and the one before it, so a new ABI minor version gives one cycle to rebuild and publish.

When the ABI moves, rebuild against the new WIT package, bump the extension version, and push both tags. Users run `lca ext update`. If a user's host stops supporting an old ABI before a rebuild lands, their agent disables the extension and tells them a rebuild is needed. It does not stop working.

Read the ABI versioning policy for what counts as a breaking change.

## Other languages

The ABI is WIT, so any language with Component Model tooling can implement it. The WIT package and the manifest are identical across languages. What changes is the bindings generator and the build command.

The practical constraint in 0.1 is that Rust has the most complete tooling. Go, C, and Python all have generators at varying maturity. An author using another language should expect to hit rough edges in the toolchain rather than in the ABI.

## Per-extension knobs are config keys, not CLI flags

An extension cannot add a `--flag` or a keybinding (ADR-0044, gh #79): the CLI surface and the keymap are static, so `--help`, completions, and startup order never depend on what is installed. A knob the extension needs is a typed config key through the normal settings process — documented in `docs/configuration.md`, visible in `/settings`, file over env over flag. An action it needs is a slash command (the `command` world), which is also an `lca <extension>.<command>` subcommand (`docs/extension-authoring.md#other-worlds`, gh #171), optionally with a `cli` world for real argv, stdio and exit status and the optional `cli-spec` export for per-verb `--help` or a `cli`-only verb. Static generated shell completions never include extension verbs; the opt-in runtime query is implemented as `lca __complete` (ADR-0044 annotation, 2026-12-21), using the same `command-spec` completion metadata as the in-prompt editor. Ask for the key, not the flag.

## Common mistakes

Asking for `read-write` on the workspace when the extension only reads. Reviewers notice.

Assuming a capability is present. Every host call returns a result, and a user can revoke a grant between sessions.

Accumulating tool call arguments inside a provider. The host does this, and doing it twice produces duplicated JSON.

Putting structure inside text deltas. Text deltas go to the screen.

Declaring `oauth` without `net`. The manifest schema rejects it, because a code exchange needs an outbound request.

Writing a `process` reason string like "runs commands". It is shown to a user who has no other information.

Forgetting the ABI line tag when publishing. Users can install the version tag, and the update path will not find anything.

Declaring `net` for an address that turns out to be local. It will be refused at connection time regardless of what pattern matched, since the host checks the resolved address, not just the pattern. Use `net-local`.

Treating `completion` as a way to call another extension. It asks the host for a response from the active provider; there is no path from one extension to another's instance.
