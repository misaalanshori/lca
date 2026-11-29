# ADR-0054: the closed vocabularies that cross the ABI are enums

- **Status:** Accepted (2026-11-30, inside the open 0.7 line)
- **Issue:** gh #149 (the umbrella item of the 0.7 train)
- **Relates to:** ADR-0003 (the widget vocabulary), ADR-0004 (one case per fact on
  the wire), ADR-0050 (typed reasoning block), ADR-0051 (typed command effects),
  ADR-0053 (declared output schemas)

## Context

Six facts crossed the ABI as `string` even though the set of values was closed:

| where | values | what a wrong value did |
|---|---|---|
| `tool-result.status` | ok, error, denied, timeout | **fell through to `Error`** |
| `message.role` | system, user, assistant, tool | fell through to `tool` |
| `render(region)` / `handle(region)` | status-line, footer, panel, modal | the guest's `match` had no arm; the host's manifest check was the only guard |
| `on-post-turn-end(status)`, `settle-summary.status` | ok, error | nothing: the guest compared strings |
| `session-record.kind` | the log's twenty `t` tags | nothing: the guest compared strings |
| `tool-call` (nested calls) | — | the parent existed only as the `<parent>/<n>` id prefix |

The first row is the defect that named the issue. `tool_hooks.rs` matched three
spellings and ended with `_ => ToolResultStatus::Error`, twice - once per result
crossing, in two generated copies of the same record. A guest that wrote `"Ok"` or
`"success"` produced a result indistinguishable from a real failure, and the model
was told the tool failed.

The rest were quieter but the same shape: a typo became a `None`, a `tool`, or a
branch that never runs. None of them was detected anywhere, because a string has no
compile time.

## Decision

**One enum per vocabulary, and the case names are the wire strings.**

```wit
enum tool-status { ok, error, denied, timeout }
enum message-role { system, user, assistant, tool }
enum ui-region { status-line, footer, panel, modal }
enum turn-status { ok, error }
enum session-kind { session-start, user, assistant, /* … twenty in all */ }
```

WIT variants and enums serialise as their case names, so the bytes do not move: a
session log, a headless envelope and a transcript read exactly what they read
before. What moves is where the vocabulary is *checked* - from a comment and a
`_ =>` arm to the guest's compiler and the canonical ABI.

`lca:host/types` mirrors `message-role` and carries `tool-call.parent`, because
`lca:host` cannot `use` `lca:ext/types` (lca:ext imports lca:host, so the reverse
edge is a dependency cycle). The mirror is not a second vocabulary: a structural row
compares it to the guest package's cases, and it was already mirrored record for
record.

### The host maps the enum in, and never falls back

Every crossing converts with an exhaustive `match`:

- two result crossings (`to_result_status`, `from_catalog_status`);
- host → guest for the hook worlds and hooks-tool-result (`to_wit_status`,
  `to_hooks_tool_result_status`);
- a role in one place (`to_message_role`), replacing `role_str` plus a second match;
- `to_wit_region`, `to_wit_turn_status`, `to_settle_turn_status`,
  `to_wit_session_kind`.

A `match` that cannot be exhaustive was the bug; a `match` the compiler proves
exhaustive is the fix. The **refusal** rule (NFR-19) now belongs to the two places a
value still arrives as text from outside the code that owns it:

- a manifest's `capabilities.ui.regions`, parsed into `lca_protocol::UiRegion` at
  load, refused naming the value and the four that exist;
- the interface layer's `render(region)` seam, whose `&str` is internal plumbing
  (the same string keys the scroll state) and which refuses an unknown name with a
  sentence rather than the `Ok(None)` that means "this region is empty". That
  distinction is the item: before it, an unknown region and an empty one were the
  same answer.

### The session-record kind is enumerated from the document

`RecordKind` (`lca_protocol::record::kind`) is the twenty `t` tags, and it is the arm
list now: `Record::kind()` returns it and `Record::type_tag()` is
`self.kind().as_str()`, so the spelling lives once instead of in two 20-arm matches
(gh #339's rule, applied rather than restated). A row parses
`docs/session-log-format.md`'s own list of record-type paragraphs and requires it to
equal the enum, so adding a kind to the doc without the enum reddens, and the other
way round too.

`body` stays JSON text. Typing every field of every record is a migration with its
own version story; this change types the one field a guest branches on.

### A nested call keeps its link

`tool-call` gains `parent: option<string>`, filled from the protocol's
`parent_call_id` at every crossing that hands a call over - both result crossings,
the three hook worlds, the provider request, the context transform, the session-turn
feed - and read back on the returning direction. Absent means "the model asked for
this directly", which is why it is an option and not an empty string.

## What this cost, and what it did not

- **The wire did not move**, proved rather than asserted: a committed pre-change log
  (`tests/data/session-log-pre-149/`) reads, assembles into the conversation it
  describes, and re-serialises **line for line** to the same bytes.
- **The guests were the volume**: fourteen crates, plus the `lca-subscription` macro
  that eight subscription providers expand. Every conversion is a four-arm exhaustive
  match (roles), a four-arm one (statuses) or a twenty-arm one (record kinds, in the
  host only - the one guest that needs a record's *tag* reads it from the document it
  already parses, and names the six kinds it decodes from the enum). The compiler is
  the checklist and `scripts/wasm-check.sh` proved nothing was left behind: a guest
  edited on the native target only fails there.
- **Two probes changed digest**: the conformance and tool-legacy pins, both because
  the fixture grew the levers the rows need (a `status` mode, a `parent` mode) - not
  because the crossings behave differently. Everything else is byte-identical, which
  is the receipt that a mapping arm is not a behaviour change.
- **Nothing here needs a compatibility read.** The earlier 0.7 changes kept a shim
  because a *new case* had a typed alternative; a record field cannot be read from
  the older shape at all, so the break is at the link, inside the open line, with no
  window change (`docs/abi-versioning.md`'s table, "record field: breaking").

## Alternatives rejected

- **`#[serde(alias = "…")]`-style shims that keep accepting the old spellings.**
  They defeat the point: the compiler check happens at the *typed* edge, and a string
  that silently converts is a string that never had one. Where a compat read exists
  in this tree (gh #581, #352, #353) it is for a *case*, never for a spelling.
- **One mega-enum for all six vocabularies.** They are four different closed sets with
  different owners and different lifetimes; merging them is how `denied` became
  `error` in the first place. Four vocabularies, five enums, one per vocabulary.
- **Typing `exposure` too** (`tool-spec.exposure`: direct/model-only/codemode/
  deferred/visible/hidden). It refuses an unknown value today
  (`ToolExposure::parse`) and it is deliberately *additive* by design - a new
  exposure is a new string a newer host accepts and an older host refuses, which the
  abi-versioning table's string-vocabulary row exists for. Typing it is a separate
  decision with its own compatibility story.
- **Typing `trust-decision.trusted`** (the issue's comment ranks it "medium"). Not in
  the brief's six, and its unknown value already fails *safe* (undecided), so it is a
  named non-goal rather than an oversight.
- **Typing every field of `session-record`.** The issue scopes `body` out explicitly,
  and full record typing needs a version story of its own.
- **Typing the internal Rust seams (`render(&str)`, `ext_scroll`'s keys).** The
  boundary is what an untrusted party writes; an interface-internal string that the
  same crate produced is not a vocabulary crossing, and widening the change to every
  map key would have made a 40-file diff that proved nothing new.

## Consequences

- A guest that writes a status or a role by hand no longer compiles, and one built
  against the previous record shape no longer links - inside the open line, which is
  what the line is for.
- The `hooks` world's `post-turn-end` has no export to report through, so its mapping
  is pinned by unit rows; the settle world's is observable through a marker-gated
  echo in the fixture and is pinned behaviourally in both delivery modes. The
  asymmetry is stated in the module doc rather than left implied.
- `Record::type_tag` now delegates, so the twenty strings exist once. A new record
  type is a compile error in `RecordKind`'s two matches, which is the point.
- `duration-ms` left the tool probe's render (fix in the same cycle): it is a clock
  reading the host stamps on a single-tool result, so pinning it made the pin measure
  the runner. The gh #616 within-run row is what found it, on a loaded macOS runner.
