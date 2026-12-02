# 0056. The transcript partitions into indivisible units

Status: accepted (2026-12-02). Gh #623.

## Context

One assistant tool-calling step is persisted as consecutive records:

```text
Assistant(a) → ToolCall(c₁..cₙ) → (Permission? → ToolResult(r))⁺
```

Every provider requires a `role: tool` message to be preceded by the assistant
that declared its `call_id`. Because the session log is append-only, a request
that violates this is rejected with HTTP 400 **forever** — the session is
bricked, not merely a turn.

Three consumers walked those records with their own rules:

- `plan_cut` scanned individual records; its retreat loops knew only
  `ToolCall`/`ToolResult` and stopped at an `Assistant`, so a cut could summarize
  the assistant while keeping its calls and results;
- `assemble_with` attached a `ToolCall` to "the most recent assistant message
  anywhere", which grafted a call onto an unrelated earlier turn whenever its
  own assistant was summarized or omitted;
- the `ContextEdit` omission path skipped one record at a time, with the same
  grafting.

The rule was stated in `docs/compaction.md` and enforced nowhere.

## Decision

**One partition, consulted by everyone.** `assemble::units` builds
`TranscriptUnit`s from a `&[Record]`:

- a **tool span** — an assistant record plus every following record that does
  not speak to the model (its tool calls, their results, and the `Permission`,
  `Usage`, `Custom`, `ExtensionEvent` and `ModelChange` records that ride
  between them);
- a **standalone** record otherwise.

`transcript_units` is the only membership function. `plan_cut` snaps a kept head
to the nearest unit boundary (a tie keeps the unit), `assemble_with` walks units
so a call attaches to *its own* assistant, and a context-edit omission therefore
hides a step whole.

**The assembly refuses rather than emits.** A `ToolResult` whose own unit
declared no such `call_id` is dropped and counted
(`Assembled::orphaned_tool_results`) instead of being sent. That is the guard
that holds after *any* future cut: a bricked log still produces a valid request,
and the count is visible to the caller. Silence would be worse than either
alternative, and erroring would turn an old corruption into a dead session.

**A duplicated block is dropped at assembly, not at persistence.** The
assistant record also carries `ContentBlock::ToolCall`s (historically, and by
`persist_response`'s current shape); the separate records are the source of
truth, so the assembly filters the content's copies and re-adds from the records.
Old logs and new logs then assemble identically.

## Consequences

- A cut, a context edit and the assembly can no longer disagree about what a
  tool step is; a new consumer that needs the question answered reads the
  partition rather than re-deriving it.
- The cut may keep more than the keep-recent budget asked for (up to one step)
  or summarize up to one step more than it wanted; the budget is a target, the
  boundary is a rule.
- `docs/compaction.md`'s "split spans" paragraph said a span head summarizes
  while its tail stays. That was the defect, and the document now says what the
  partition enforces.
- A corrupt or pre-#623 log still assembles; the orphan count is how a caller
  learns it was corrupt.

## Alternatives rejected

- **A retreat loop in `plan_cut` that also knows `Permission` and `Assistant`.**
  It fixes today's two known shapes and leaves the next record type - a new
  metadata record, a nested-call summary - to reopen the same hole. The defect is
  "each consumer decides the boundary", so the fix is one decider.
- **Making the assembly an error on an orphan.** A provider rejection is already
  an error; turning a historical corruption into a refused session removes the
  user's only route to recovery (the next compaction can still be reached
  through a healed request).
- **Refusing the cut instead of snapping.** A compaction that refuses to run
  when the window lands inside a step would never compact a tool-heavy session -
  the case that most needs it.
