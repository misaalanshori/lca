# ADR-0061: the web build runs one agent thread that waits in one place

Status: proposed. Becomes accepted when every check in the browser spike's
Evidence table passes.

Date: 2026-12-30.

## Context

`wasm32-wasip2` has no threads. Natively a turn runs on its own thread and
blocks on answers the interface thread supplies, so on one thread it would wait
for itself. Measured on `71d88df1` with rustc 1.98.1 under wasmtime 50:

| Call | Result |
|---|---|
| `std::thread::spawn` | **traps** ("Not supported"); `Builder::spawn` returns `Unsupported` |
| `tokio::task::spawn_blocking` | **traps** ("OS can't spawn worker thread") |
| current-thread tokio runtime with nothing runnable | **traps** ("condvar wait not supported") |
| tokio timers and `join!` on a current-thread runtime | works |
| `mpsc::Receiver::recv_timeout` | returns on time, but spins for the whole wait |
| `std::process::id()`, `std::env::temp_dir()` | **trap** |
| `std::fs` append, rename, `set_len`, `canonicalize` | works |

## Decision

1. **Concurrency.** The agent is one thread with cooperative scheduling. One
   driver alternates between the interface's step and the turn's future. A turn
   that needs an answer awaits it. Work that must block runs in another worker.
   The executor is LCA's own and no tokio runtime is started, because tokio
   cannot be re-entered from inside a poll and its timers advance only in its
   own park.
2. **Waiting.** The agent has exactly one blocking import,
   `lca:embed/io.wait(timeout)`. It returns every event that has completed:
   network, permission answers, sibling messages, terminal input, control and
   cancel. Timers are its timeout. A caller that needs one answer still pumps
   the same call, so whoever waits also serves.
3. **How the wait blocks.** `Atomics.wait` on a `SharedArrayBuffer`, in workers
   only. The page must be cross-origin isolated, and boot refuses by name when
   it is not.
4. **Components.** There are two. The headless agent is `crates/lca-web` over
   `lca-sdk`. The interface is built from `lca-cli`, because its wiring lives
   there and nothing may depend on the binary. Headless ships first.
5. **Embedding interface.** `lca:embed` is its own WIT package with its own
   version. It is not part of `lca:ext`, so changing it never moves the
   extension ABI.
6. **Extension boundary.** Extensions run as sibling modules in their own
   workers and speak a byte codec owned by Rust.
7. **Providers.** On web a provider is always a sibling module, never linked
   in, because `bridge_stream` needs the blocking pool.

## Alternatives considered

- **1 — `wasm32-wasip1-threads`:** not the target NFR-11 names and has no
  component toolchain. **1 — two agent instances:** every interface hook is a
  closure over shared state and would need a protocol.
- **2 — one blocking import per capability:** two waits can deadlock each
  other. **2 — `wasi:io/poll` over many pollables:** each pollable costs a
  shared-memory cell and a cancel path, and the list form gives the same result
  with one doorbell.
- **3 — jco's `--async-mode jspi`:** upstream marks it experimental.
- **5 — a world inside `wit/`.**
- **6 — typed imports in the agent:** WIT cannot say "this interface, from any
  number of instances".

## Consequences

A synchronous call that waits for a human is refused on web instead of hanging.
The interface can no longer rely on a turn making progress while a step runs,
so a step has a time budget. Native keeps its threads; both hosts share one
loop.

## Evidence

Pending the browser spike on `spike/683-one-wait`; the table is filled from its
runs (engine versions, commit and date recorded with them).

## Revisit conditions

**Revisit when** a component target with threads is supported by both jco and
wasmtime, or when JSPI ships in Chromium and Firefox without a flag.
