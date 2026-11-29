# ADR-0052: a session-turn feed for command guests

- **Status:** Accepted (2026-11-29, inside the open 0.7 line)
- **Issue:** gh #354 (follow-up of gh #196)
- **Relates to:** ADR-0003 (the `ui` world's pull model), ADR-0012 (namespacing),
  ADR-0024 (host-model compact slots, rejected here), ADR-0030/0032 (the always-granted
  bags), ADR-0051 (the command world's typed plan)

## Context

`extensions/handoff` implements #196's pipeline: snapshot the session, summarize it
through the host's `completion` capability, write the document under
`.lca/extensions/handoff/`, and hand it back as the session's next checkpoint. Steps
2 and 3 had host calls; **step 1 had no channel**. `command.run(argument)` carries the
inline argument and nothing else, so the guest shipped a static notice where the
document should have been - two `SEAM (gh #196)` markers and a one-line apology in the
transcript.

Two workarounds had already been rejected in the issue, and both rejections hold:

- **Serialise the turns into `argument`.** Unbounded (a long session is megabytes, and
  it would cross the ABI on every keystroke's worth of command dispatch), and it
  breaks the contract that `run` receives what the user typed.
- **Re-read `log.jsonl` through `fs`.** The log is not the conversation: it holds
  abandoned branches, records a context edit removed, compaction-replaced ranges, and
  the session directory the `fs` scope deliberately excludes. A guest that read it
  would produce a document that is *quietly* wrong - the worst failure mode for an
  artefact a next session trusts.

While implementing this, a second hole surfaced: the `command` world imported neither
`completion` nor `fs`. The extension's manifest had declared `[capabilities.completion]`
and `[capabilities.fs]` since #196, and **no command guest could ever call either** -
only the tool and compaction worlds imported them. Half of why the notice existed was
that the world had no way to summarize or write.

## Decision

Add an always-granted, read-only session interface to the host package, imported by the
`command` world:

```wit
// wit/deps/lca-host/session.wit
interface session-turns {
  use types.{message};

  get-recent-turns: func(max-turns: u32) -> list<message>;
}
```

and give the command world the two imports it always should have had
(`lca:host/completion`, `lca:host/fs`, both denied by default like every capability).

### The reader is the display view

The host answers from `SessionStore::read_with(.., ViewMode::Display)` - the read the
transcript itself performs - and hands those records to
`lca_core::recent_turns`, which reuses `assemble_with` for everything that belongs to
assembly: context edits (latest wins, `None` removes), tool calls grouped onto the
assistant message that asked for them, and the healing pass that gives a dangling call
its synthetic result. So the feed inherits, rather than re-implements:

- **tip ancestry** (FR-SESS-11): an abandoned branch is not part of "the conversation";
- **context-edit omissions**, including a message a transform replaced;
- **compaction substitution**: the summary stands in for the range it replaced, which
  is what a reader who was compacted means by "the conversation";
- **the state-dir exclusion**, because the reader never touches it.

A second reader would be a second set of rules, and the day the two disagreed the
document would describe a conversation the agent never had. `recent_turns` is a pure
function of `&[Record]` so the rules are testable without a store; `StoreTurns` is the
three-line source that reads the store.

### Three decisions inside the interface

1. **Reasoning blocks are filtered out.** A handoff document is the conversation; a
   model's private reasoning is neither addressed to the next agent nor safe to paste
   into an artefact on disk. The flatten keeps `text` blocks only, so the replay
   signature cannot travel with it either. Pinned positively - the turn is present, its
   reasoning is not - and a mutant that lets reasoning through reddens it.
2. **The host caps the request, in three dimensions.** `MAX_TURNS = 200` (a request,
   not a promise: `u32::MAX` gets 200), `MAX_TURN_TEXT = 4 KiB` per message (head and
   tail, with a marker, because a tool result's conclusion is on the opposite end from
   its opening), and `MAX_FEED_TEXT = 256 KiB` for the whole answer, spent from the
   newest end and keeping **whole turns** so a feed never opens with a tool result
   whose question was cut away. The clamps live in `Capabilities`, at the trust
   boundary, so neither an in-tree bug nor a future host's source can widen them.
   **How 200 was chosen, measured rather than guessed**: on a synthetic 2,000-turn
   session (one user message, one assistant reply and a 4 KiB tool result per turn;
   9.9 MB, 8,002 records) the *read* dominates - 1.6 s in a release build, and it is
   the session reader's cost, paid by the turn loop anyway - while the feed build for
   200 turns is 13 ms and for all 2,000 turns 10.5 ms. So the number is **not** a
   clock; it is the size of the document a handoff should be. 200 turns is past the
   point where a summary stops learning anything (the in-tree guest's own transcript
   budget is 12,000 characters), and it is the largest count whose answer still reads
   as a conversation rather than a dump.
3. **Always granted, no manifest capability, no consent text.** Reading the session
   one is already inside is not a grant-gated act; it is the thing the extension was
   asked to read. What the *document* may quote is still bounded by the
   untrusted-project rule, and that is the guest's obligation to honour: the host
   enforces what the display view already omits (a project's secrets are not in the
   feed the way they are not in the transcript) and cannot enforce what a guest writes
   into its own artefact afterwards. `docs/extension-authoring.md` says so where an
   author reads it, and the interface's own doc says it where a reader of the WIT sees
   it.

## Alternatives rejected

- **A host-owned `/handoff` slot (ADR-0024's pattern).** It would move #196's whole
  point - an opt-in extension with no core code - into the core, and the core would
  grow a summarization pipeline it has otherwise refused (FR-SESS-5 keeps compaction
  strategies out of core for the same reason).
- **A `session.read` function on the existing `fs`/`log` surfaces.** `fs` is
  scope-based and the session directory is excluded on purpose; `log` writes
  diagnostics. Neither is a read of the conversation, and bolting one on would give
  the excluded scope a back door.
- **Passing turns through `argument` as JSON.** Unbounded, and it makes every command
  invocation pay for a serialization it may not want; the ABI's `message` record
  already exists, so the channel is a function call, not a string.
- **Returning `reasoning` for a redacted-signature replay.** No in-tree guest needs
  it; the provider world is where signatures are replayed, and a document a user can
  read is the wrong place for them.
- **A guest-side cap only.** The guest's `u32::MAX` is exactly the case the host must
  answer, and a bound a guest can decline to apply is not a bound.

## Consequences

- **Four command guests gained `with:` mappings** in their `wit_bindgen::generate!`
  blocks (`conformance`, `formatter`, `handoff`, `llama`) and two admin guests their
  first `command`-world imports; the compiler names each one. A command guest built
  before this change keeps loading, because imports are host-satisfied whether or not
  a guest uses them - the same argument `world-tool.wit` makes for `tools` and `net`.
- **`/handoff`'s document is now real.** Its plan is
  `show-widget("handoff written to <path>")` then `send-message(document)`: #196's
  "inject the document as the session's fresh starting checkpoint", through the
  effect gh #123 added for exactly this. `submit-prompt` would have replaced whatever
  the reader was typing.
- **The feed is installed at one seam.** `lca-cli`'s `dispatch_command_plan` builds a
  `SharedTurns` carrier over the live session cell and fans it out to every handle
  before dispatch - the one place every guest command passes, and the reason a
  `/resume`, `/tabs` or fork needs no reinstall: the source reads the current handle at
  call time. `tests/regressions/354-session-turn-feed.rs` pins that it stays one site.
- **A committed `handoff` component joins the probe table**, so the ninth component is
  guarded against staleness the way the eight were after gh #616. Its canonical call -
  `run("probe")` with no feed installed - answers the empty-session notice, which is
  the one command path that needs neither a model nor a clock.
- **`/handoff` mid-turn is not refused.** #196's §1 says the command is "blocked while
  a turn is actively streaming"; nothing host-side enforces that today, and the
  injected checkpoint simply queues as a follow-up. Refusing would change every
  extension command's behaviour, not this one's, so it is recorded here as a named
  non-goal rather than done quietly. (The concurrent completion call is the risk to
  weigh when someone takes it on.)
- **The installed guest's command is `/handoff.handoff`**, not `/handoff`: ADR-0012
  namespaces an installed extension's commands as `<extension>.<command>`, and this
  extension is named `handoff`. Typing `/handoff` reaches it through the editor's
  completion, which is what #196's "tab-completes" acceptance observed. Making the
  short form work for a self-named extension is a naming question for the registry,
  not for the feed, and is deliberately not touched here.
