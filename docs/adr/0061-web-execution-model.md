# ADR-0061: the web build runs one agent thread that waits in one place

Status: accepted.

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

Measured 2026-12-30 on an AMD EPYC Processor (4 vCPU) with rustc 1.98.1,
component commit `366db13c` on branch `spike/683-one-wait`, jco 1.44.0,
`@bytecodealliance/preview2-shim` 0.32.4, `@playwright/test` 1.66.1 and Node
v24.21.0. Engines: Chromium 161.0.8219.4 (headless shell), Firefox 162.0.1,
WebKit 27.2. Each mode ran three times per engine and the table shows the
worst; WebKit is recorded only. Idle CPU is the browser process tree's
utime+stime over 60 s, with the no-component baseline taken in the same
browser process. The 5 ms sleep wait was shortened to its own deadline (under
the 50 ms cap), so the `late_ms` spikes are host scheduling on a shared box,
not the wait cap.

| Check | Chromium | Firefox | WebKit (recorded) |
|---|---|---|---|
| Idle CPU, 50 ms tick (under 1% of one core) | worst 1.25% raw / 1.12% net; fails 1% | worst 2.85% raw / 1.08% net; fails 1% | 1.47% net; fails 1% |
| Idle CPU, 1,000 ms tick (under 1% of one core) | worst 0.27% raw / 0.22% net | worst 0.33% raw / net within baseline noise | 0.07% net |
| Input to handler while a response streams, 95th percentile (under 16 ms) | 11.22 ms (max 107.6 ms) | 5.28 ms (max 134.9 ms) | 8.68 ms (max 67.5 ms) |
| Events lost out of 10,000 mixed (7,000 chunks, 2,500 inputs, 500 controls) | 0 missing, 0 repeated, 0 out of order | 0 missing, 0 repeated, 0 out of order | 0 missing, 0 repeated, 0 out of order |
| Waits outside `io.wait` (trap wire active in every mode) | 0 | 0 | 0 |
| 5 ms sleep worst lateness (`late_ms`) | 52.25 ms | 57.94 ms | 22.38 ms |

The 50 ms tick fails the 1% line on both required engines; the issue's remedy
("Accept if the 1,000 ms tick passes") applies, and the 1,000 ms tick passes
on both with headroom. WebKit also passes the 1,000 ms tick.

## Revisit conditions

**Revisit when** a component target with threads is supported by both jco and
wasmtime, or when JSPI ships in Chromium and Firefox without a flag.
