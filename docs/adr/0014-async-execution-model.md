# ADR-0014: Async execution model

Status: accepted.

Date: 2026-09-20.

## Context

The agent has one process and needs to interleave several kinds of concurrent work on it: consuming a streaming provider response, running shell commands with streamed output, calling into WASM extensions that may themselves make network requests, and responding to cancellation immediately regardless of what else is in flight. The design needed to settle how WASM extension execution shares the process with everything else, and how cancellation reaches into a running extension call specifically.

## Decision

One Tokio runtime, multi-threaded, for the whole process. The provider stream is consumed by an async task pulling the WIT stream resource's next function repeatedly, as described in `docs/flows.md`. Shell and subprocess execution goes through `tokio::process`, with output streamed into the render pipeline as it arrives.

WASM extension calls share this runtime rather than each running on a dedicated blocking thread. Wasmtime's async host function support makes this possible: a host import such as a `net` request can genuinely await a real response without blocking an OS thread, and the guest's own execution yields back to the host at points Wasmtime controls, so several extension instances cooperate on the same runtime instead of each needing a thread of its own.

Two distinct Wasmtime mechanisms serve two distinct needs, and the design keeps them separate rather than overloading one for both jobs. Fuel is a resource budget: how much computation a single call is allowed before it is cut off, configured per extension from the manifest's `limits.fuel_per_call`, already specified in the manifest schema. Epoch interruption is a cancellation mechanism: a way to force-preempt a running instance from another thread on demand, independent of how much of its fuel budget remains. Cancellation, per FR-CORE-5, uses epoch interruption specifically: when the user cancels a turn, the host increments the epoch and every running instance traps at its next yield point, regardless of whether it was anywhere near its fuel limit. Using fuel exhaustion as the cancellation path would tie an unrelated concern, resource budgeting, to responsiveness, and would make cancellation latency depend on how generous an extension's budget happened to be rather than being immediate.

Tool call execution within a single turn is sequential for 1.0. A model response that requests several tool calls has them run one after another, not concurrently. This is a deliberate simplification, not a limitation the ABI forces: the provider stream already reports fully-formed tool calls in whatever order the model emitted them, and running them concurrently would require deciding an execution order for their results, interleaving their output in the terminal, and reasoning about two tool calls racing on the same file. None of that has a forcing case yet.

## Alternatives considered

A dedicated OS thread per active extension instance, with blocking calls inside it. Simpler to reason about in isolation and it does not scale the same way: thread count grows with extension count rather than staying bounded by the runtime's own worker pool, and cancellation becomes a matter of killing or signaling a thread rather than a cooperative yield, which is a cruder and less portable mechanism than epoch interruption.

Using fuel exhaustion as the sole cancellation mechanism, with no separate epoch interruption path. It would mean giving an extension call a very large fuel budget to leave room for legitimate work, in which case cancellation could take arbitrarily long to actually stop it, or a very small one to keep cancellation responsive, in which case legitimate long-running calls fail for an unrelated reason. Rejected because these are two different concerns wearing one mechanism.

Concurrent tool call execution by default, with an opt-out for tools that declare themselves unsafe to run in parallel. It is more work with no motivating case yet, and getting the interleaved terminal output right is a real design problem on its own that deserves to be solved when there is a concrete reason to, not speculatively.

## Consequences

Extension authors do not need to think about threads at all; the host's use of Wasmtime's async support is invisible from inside the component. What they do need to handle is that a call can be interrupted mid-execution through epoch interruption, so any state an extension mutates as a side effect of a call, most relevantly anything written through the `fs` capability, should be written in a way that a partial write is either harmless or detectable, since a cancellation can land between two writes the extension intended to be atomic.

Cancellation latency becomes a measurable, testable property rather than a qualitative one, since epoch interruption's granularity is bounded by how often Wasmtime checks the epoch during execution, which is itself a tunable the host configures.

Sequential tool execution is a decision the requirements section states explicitly, so that a future change to concurrent execution is a visible requirement change, not something that happens quietly as an optimization.

## Revisit conditions

A workload where sequential tool execution is the measured bottleneck, with data showing the tool calls in question are genuinely independent, would justify designing concurrent execution properly rather than defaulting away from it further out of caution alone.

## Annotation, 2026-10-11 (#103)

The fresh-instance-per-call rule this record's cancellation story leaned
on is lifted for statefulness: the host keeps one live guest per world
per extension (`lca-ext-host::instance_cache`), checked out with fuel
refilled and the epoch deadline re-armed, checked back in on success.
Trap isolation survives because eviction, not the guest, is now the
unit of freshness: `classify` drops the whole cache on every Wasmtime
failure (trap, fuel exhaustion, epoch interrupt), and `disable` drops
it with the extension, so the next call builds fresh exactly where the
old code did. Per-guest epoch accounting falls out of the re-arm:
each cached guest carries its own deadline against the engine's
current epoch, so a global bump traps only a guest executing at that
moment and never corrupts an idle cached one. Guest-answered
refusals (compaction, transform rejection, declined stream, failed
login) keep their instances: the guest is healthy, only its answer
was no. No interface changes: no new world, export, manifest key, or
`ABI_VERSION` move (the 0.6 freeze holds). The `session-shutdown`
lifecycle the issue names stays unbuilt for the same reason - cleanup
rides the existing `session-close` hook - and is the first thing to
revisit when the 0.7 line opens.

## Annotation, 2026-10-11 (#150)

The "global bump" above is gone: each loaded extension now owns its
engine (`ExtHost` builds one per `load`), so an epoch bump reaches
only that extension's running guests and never a sibling's -
mid-call or idle. The re-arm and eviction rules stand unchanged;
the per-extension engine is what makes them sufficient under
concurrent execution (turns plus the interface's background workers).
`WasmExtension::engine` exposes the scope for tests; the old
host-wide accessor is removed. Engine construction is load-time (the
component compile dominates it); per-engine memory overhead is
unmeasured and watched by the NFR-6 idle gate.

## Annotation, 2026-12-29 (gh #769)

Four manifest opt-ins extend the host rules without changing the separate
mechanisms above. A guest whose memory growth is refused is named as out of
memory through a store-limiter flag (`crash.rs`), not guessed from a trap
string. `on_crash = "restart"` discards the instance after the cache eviction
the trap already performs and keeps the extension enabled for two failures in
ten minutes; the third disables it, so a crash loop stays bounded (FR-EXT-12).
`cancel_grace_ms` records when the cancel landed on each scope: the epoch bump
still happens at once, but the store's deadline callback answers
`Continue(1)` until the grace ends, and one `lca-ext-grace` thread holding a
`Weak<Inner>` bumps again then; a blocking import still returns as soon as the
capability engine is cancelled, so a guest that treats that error as stop and
returns keeps its instance (FR-EXT-13). The default stays zero, so NFR-29's
50 ms holds for every extension without the key. `exclusive` adds a
one-permit gate around tool calls so two sessions share one instance instead
of each getting a fresh one; spec discovery tries the gate and answers from
the declared specs while a call holds it, and a waiting call ends on Esc
instead of waiting out the running call (FR-EXT-14). No WIT or ABI change.

## Annotation, 2026-12-30 (gh #683)

On the web target there is no blocking pool and no second thread. ADR-0061
replaces the blocking region with one completion wait. Nothing changes
natively.


## Annotation, 2026-12-31 (gh #688)

The native execution model above is unchanged: one multi-threaded Tokio
runtime, blocking regions for capability calls, and `block_in_place` on the
multi-threaded poll path. The one place that knows how to wait is now
`lca_tools::rt` (`rt/native.rs` natively). On `wasm32-wasip2` there is no
Tokio runtime, no block pool and no second thread, so `rt` re-exports
`rt/local.rs`: one single-thread executor with per-future wake flags, a task
map, `BTreeMap` timers, nested `block_on` and `rt::blocking` running inline.
`rt::sleep`, `rt::timeout`, `rt::checkpoint` and `rt::fs` replace Tokio's
waiters on the turn path (attachments, instructions, retry backoff, stream
guard, live-output tick, provider completion, search/tool execution and the
registry's three timers), and `rt::checkpoint` lets cancel land between tool
rounds. No std lock is held across a wait on that path: `ExtensionProvider`'s
settings lock is released before `provider_models`, and `Session::cancel`
releases its state lock before running listeners. A whole
`lca_sdk::Session::send` turn (assemble, stream, tools, compaction with a
nested synchronous completion, cancel, resume) is proven under wasmtime on
`wasm32-wasip2` by `crates/lca-sdk/tests/wasip2_turn.rs`; the executor's own
rows run natively in `rt/local.rs`. No ABI change.
