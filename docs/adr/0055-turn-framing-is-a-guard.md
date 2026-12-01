# 0055. The turn's framing is a guard, and a committed stream is not retried

Status: accepted (2026-12-02). Gh #621.

## Context

`docs/headless.md` promises every host a set of **pairs**: `turn-start`/
`turn-end`, `message-start`/`message-end`, `tool-call`/`tool-result`,
`retry-scheduled`/`retry-end`. The loop did not keep that promise, because the
pairs were emitted from whichever line happened to run next:

- fourteen `fail()` exits (a store write, an image store, a permission-store
  error) emitted `turn-start` and no `turn-end`, and returned
  `usage: Usage::default()` — so the tokens the provider had already billed
  vanished with the error;
- `MessageStarted` was emitted per *stream attempt*, so a retry after a
  mid-stream failure opened a second message and every consumer that appends
  deltas concatenated two answers' text;
- a retry cancelled during its backoff emitted `retry-scheduled` and no
  `retry-end`;
- `accumulate_usage` summed `cost` but not `cost_input`/`cost_cache_read`/
  `cost_cache_write`, so a turn's cost breakdown was always zero (ADR-0017's
  cache-waste attribution divided by zero);
- `SteerQueue` was drained only at the top of a round, so a steer that arrived
  during a **tool-less** round was delivered to the *next* user turn, after that
  turn's own prompt record (ADR-0038's INV-3).

## Decision

**1. Pairs are owned by a guard, not by call sites.** `turn::frames::TurnFrame`
is a `TurnSink` decorator: it emits `TurnStarted` when the turn opens, forwards
every event while remembering what it opened, and closes whatever is still open
(`retry-end`, `tool-result` with an error, `message-end`) before the one
`TurnEnded`. The loop's own code sees only `&mut dyn TurnSink`, so it cannot
bypass the frame, and "emit the matching end" is not a thing a future exit can
forget. `Drop` is the safety net for a caller that returns without finishing:
the turn still pairs, as `error`/`error`, rather than going silent.

The one pair the guard cannot own *at a single instant* is the turn's own: the
end carries the turn's status, stop reason and error, which only exist when the
loop returns. So `turn_body` = user record + `TurnFrame::start` + the loop
(`turn_rounds`) + `finish`.

**2. The loop's exits carry no usage.** They return a `TurnEnd` (status, stop
reason, error) instead of a whole `TurnOutcome`; the wrapper attaches the usage
it accumulated from one place. "A failure path zeroed the billed usage" is not
expressible any more, which is a stronger guarantee than testing fourteen exits.

**3. A committed stream is not retried.** An attempt is *committed* once it has
emitted an event the consumer paints (a text or reasoning delta, or any part of
a tool call). After that a retry cannot be honest: the consumer holds text from
this attempt and a second one would be painted over it. The failure is terminal
for the turn — the partial text stays, the message closes, and the error text
says it was not retried. A failure before the first delta still retries
(FR-CORE-6 unchanged). No resume protocol is invented: a provider that could
resume mid-stream without re-emitting is a new interface, not a retry.

**4. A failed or cancelled call still reports what it billed.** The attempt's
usage rides the failure (`CallFail`'s `billed`), is summed into the turn, and is
emitted as a `usage` row before the turn's end. A cancel is not a refund.

**5. The settle point is a boundary.** Before ending a tool-less round, the loop
asks whether a steer is waiting; if one is, it continues, and the loop's one
drain site delivers it inside the same turn. Steers that arrive *after* a turn
ended stay queued with their ADR-0038 marker and belong to the next turn —
which is what the interface's restore-to-editor path already assumes.

## Consequences

- A consumer that pairs events can rely on the pairs for every exit, so a hung
  `--mode json` client is a bug in this contract, not in the client.
- A mid-stream failure is now a failed turn with partial text rather than a
  silently concatenated answer. Users see one answer and an error, not two.
- A retried attempt reports one assistant message; its deltas are the union of
  the attempts that produced any (pre-commit attempts produce none).
- The turn's own `TurnEnded` is emitted from one place, so `docs/headless.md`
  gains a guarantee that can be tested by inspection as well as by row.
- `TurnOutcome.usage` on a failed turn is no longer empty; a host that summed
  `usage` rows over a failed run now gets what was billed.
- The four money fields of a turn are the sum of its calls', which is what
  ADR-0017's per-bucket attribution assumes.

## Alternatives rejected

- **Fourteen edits that each emit their pair.** The next `fail()` site would
  forget one, which is exactly how this happened; the guard makes the omission
  a compile-time impossibility for the pairs it owns.
- **A separate `MessageFrame`/`ToolFrame`/`RetryFrame` guard per pair.** One
  decorator already sees every event and can close every pair; four guards would
  need four ways to be threaded through the same call chain and would race each
  other for the ordering of the closers, which one object decides in one place.
- **Retrying a committed stream with a reset event.** It would need a new
  consumer-visible event and a way to un-paint text in a terminal; the honest
  failure is cheaper and tells the user what happened.
- **Draining steers at the settle point instead of continuing the loop.** A
  second drain site is a second place to keep in step with the records, the
  `UserInjected` events and the store-failure exit; `continue` reuses the one.
