# ADR-0053: a declared output schema for structured tool payloads

- **Status:** Accepted (2026-11-29, inside the open 0.7 line)
- **Issue:** gh #353 (follow-up of gh #49)
- **Relates to:** ADR-0004 (one case per fact on the wire), ADR-0012 (namespacing),
  ADR-0028 (the development window), ADR-0042 (the refusal-copy policy)

## Context

gh #49 gave a tool three ways to carry structured data across the ABI, all as
**extras conventions**: `output-schema` (JSON Schema text) on the spec,
`structured_content` (the payload) on the result, and `annotations` (hints). They
work, and that is the problem: a guest and a host that disagree about a payload
shape find out at **model-read time** - a confused model, or a downstream parse
that fails somewhere else entirely - and never at the boundary, and never with the
field named.

The authoring guide said so plainly: "a declared schema for the wire format
itself is a later ABI train's job". This is that train. The validator already
exists (`lca_provider::validate_against_schema`, gh #306): it guards tool
*arguments* before a call runs, so the machinery this needs is a second call site,
not a new dependency.

Two things shape the answer beyond the issue's sketch:

- **There are two declaration records, not one.** The issue's file list names
  `tool-spec` (the `tool-catalog` world). The `tool` world declares through
  `schema`, and that is the record every single-tool guest in the tree uses
  (`webfetch`, `hash-edit`, `question`, `project-memory`, `tool-legacy`, the
  conformance probe). A field on `tool-spec` alone would leave the common case on
  the stringly path - and, worse, would make "declared" mean two different things
  depending on which world an extension chose.
- **The reference implementation's payload travels in extras, and stays there.**
  `structured_content` is arbitrary JSON by definition; a WIT variant cannot carry
  "whatever shape this tool declares". The *declaration* becomes typed; the
  document stays text. That is the whole point: the declaration is what can be
  checked against, and the document is what it is checked *against*.

## Decision

Both declaration records gain one field:

```wit
record schema {                       // the single-tool world
  name: string,
  description: string,
  parameters: string,
  /// JSON Schema for this tool's structured result, as JSON text, when it
  /// declares one (gh #353, ADR-0053).
  output-schema: option<string>,
  extras: list<extra-pair>,
}

record tool-spec {                    // the catalog world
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

and the host validates the payload under `structured_content` against it **at both
ABI crossings**: the single-tool world's `run` (`lca-ext-host`'s `execute_work`)
and the catalog world's `run-tool` (`execute_catalog_work`). Both call one helper,
`validate_structured_result`, which calls the same validator the argument path
uses - so the two directions of a tool call speak one vocabulary.

**The declaration the host validates against is the one the model was shown.**
`ExtensionDispatch::tool_specs()` records its answer in the handle
(`Inner::declare_specs`), and a result crossing reads that table. A guest is not
re-asked at execute time: a second `get-schema` call per tool call would be a
per-call guest round-trip, and it would validate against something the model may
never have seen. A re-plan (the registry's `refresh()`) refills the table, so the
two cannot drift apart.

### Refuse, never degrade

A payload that disagrees with its declaration becomes an **error result**, not a
silent text fallback:

```
tool `conformance` returned a structured result that does not match its declared
output schema:
  at $.answer: expected integer, found string
  the extension's schema and its payload disagree; rebuild the extension against
  this host's `wit/` (docs/extension-authoring.md, "Structured results") or fix the
  payload
```

The reason is that a tool whose structured payload disagrees with its declaration
has **already failed**. Handing the model the text version hides that, and every
programmatic caller would then get something different from what the tool
promised - the failure would be discovered later, by whoever parsed the payload,
with no way back to the extension that produced it.

The invalid payload is dropped with the refusal: the refusal *is* the result.

### A malformed declaration is a refused registration

Schema text the host cannot parse - typed or in the compat extras key - refuses
the spec (`CallError::BadDeclaration`) with copy that names the tool, the field,
and what to do. The alternative, a silent "no schema", is indistinguishable from
no declaration at all: the author would believe their payload was checked while it
was not, which is worse than a tool that never registered.

### The vocabulary is this host's, not JSON Schema's

The validator models `type` (a name or a union of names), `enum`, `required`,
`properties` and `items`. **A keyword it does not model matches everything**, so a
schema built on `oneOf`, `patternProperties`, `$ref` or a numeric bound is weaker
than it looks - it validates what the host understands and passes the rest. That
is stated in the WIT field's doc, in `docs/extension-authoring.md`, and here,
because a future author otherwise trusts the declaration further than it goes.
Extending the vocabulary is a separate change to one function and its rows; this
ADR does not foreclose it.

### The compatibility read, and who it is for

gh #49's extras key stays readable when the typed field is absent, so a guest
built against `@0.7.0` before this field still gets its result validated. The
typed field **wins** when both are present (they state the same fact; the typed
one is the promise). Removal condition and its source scan live with the other two
shims in `docs/abi-versioning.md`'s "Compatibility reads" section:
`tests/regressions/353-declared-output-schema.rs` fails if any in-tree guest goes
back to the key.

## Alternatives rejected

- **A `structured_result` variant instead of a schema string.** Tempting: it would
  make the payload typed too. It cannot work - a variant's cases are fixed at
  compile time and this payload is *per tool* - so it would become a
  `vendor-event`-shaped escape hatch with extra steps, and the declaration would
  still have to be text. Type the thing that can be checked; leave the document
  alone.
- **A new validator dependency** (a real JSON Schema crate). It would buy the full
  vocabulary at the cost of a dependency tree this project has deliberately kept
  small, and it would silently change what the *argument* path accepts - every
  existing tool's schema would start being enforced against keywords that used to
  pass. The in-tree validator already exists, its limits are documented, and
  widening it is a visible one-file change.
- **Validate in the guest.** A guest validates nothing: it is the untrusted side.
  The host is the trust boundary, and the point of the change is that the check
  happens where the two sides meet.
- **Validate only in the catalog world** (the issue's literal file list). Rejected
  above: it would leave the single-tool world - the common case - unvalidated.
- **A warning instead of a refusal.** A warning lands in a log nobody reads during
  a session, and the model still gets the payload. The refusal is the only
  outcome that reaches the party who can act on it.
- **Reading the schema fresh from the guest on every call.** A per-call round-trip,
  and a race: the model saw spec A, the tool returns, the guest reports spec B.
  The declaration table keeps "what was declared" and "what was validated against"
  the same object.

## Consequences

- **A new record field is breaking** (the versioning table), which is why it rides
  the open 0.7 line. Every guest that exports `get-schema` or `get-tools`
  rebuilds: twelve in-tree extensions and both committed tool components
  (`conformance`, `tool-legacy`), plus the native twins that build a
  `lca_protocol::ToolSpec` literal. The compiler names each site; nothing here
  changed a world, a name, or a window.
- **`SchemaError::Type` carries `found` now**, and its copy reads
  `{path}: expected {expected}, found {found}`. That was forced by the refusal
  copy above (a refusal that names only what was wanted leaves the author guessing
  whether they sent a string where a number goes), and it applies to argument
  refusals too: one error shape, one sentence, both directions. The gh #306 rows
  moved with it, which is the honest kind of change - they pinned copy, and the
  copy improved deliberately.
- **`lca-ext-host` now depends on `lca-provider`** (it was already a
  dev-dependency, so no package joins the graph) to reach the validator. The
  provider crate holds it because gh #306 put it there; moving it to
  `lca-protocol` would be the cleaner home and is not this change.
- **A native handle is not a crossing.** Native extensions compile inside the
  host, so they can opt into the same check by calling
  `lca_ext_host::check_structured_result` - the conformance twin does, so the
  cross-mode comparison covers the refusal as well as the payload. A native handle
  that skips it is unvalidated, and that asymmetry is real and stated: there is no
  boundary between the host and code the host compiled.
- **The MCP bridge is untouched.** An MCP server's `outputSchema` is untrusted
  input from a third party, sometimes wrong, and the bridge never fed the typed
  field. Validating it would turn "this server's schema is inaccurate" into "the
  user's tool call fails", which is a product question rather than this ABI's; it
  is named here so the gap is a decision rather than an oversight.
- **The behavioural probe's canonical conformance call became a structured one**
  (`mode=structured-ok`) and its render now includes the result's extras, so the
  pin covers the surface this line adds - a `content`-only render could not see a
  structured payload at all. Both digests moved for that reason, deliberately, and
  were re-measured; the fuel band held.
