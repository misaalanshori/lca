# ADR-0060: A sandboxed JavaScript runtime as an extension (`js-host`)

Status: proposed. Needs owner sign-off on the engine build prerequisite and the
dynamic-loader paths (see Revisit conditions and Owner questions).

Date: 2026-12-24.

## Context

gh #192 asks for a JavaScript runtime inside LCA: model-written `codemode`
scripts that call session tools, and on-the-fly `.js` extensions. gh #54 shipped
option (b), the deterministic `batch` tool over `lca:host/tools`; option (a), the
JS runtime, is the remaining subsystem. This is design only: no crate, dependency,
or ABI change is merged by this record.

Pi's implementation is the reference. `packages/coding-agent/docs/codemode.md`
defines the script API: an async function body, `tools.<name>(args)`,
`text()/image()/console/exit/store/load`, `// @options:` with
`max_output_tokens`/`timeout_ms`, and a bounded result. `packages/codemode/src/runtime/vm.ts`
runs one QuickJS VM per execution over `quickjs-wasi`; `protocol.ts` crosses tool
calls, results and output as JSON strings; `execute.ts` runs `tools.*` through
the agent's real `ctx.executeTool` pipeline and enforces a 256 MiB heap (line 65),
10000-token default output budget (line 348), and per-script output/times limits
(`prelude-source.ts:42-51`). `packages/coding-agent/src/core/extensions/loader.ts:619-795`
loads TypeScript extensions with jiti at full OS privilege, discovers
`.pi/extensions/*.ts|js` (`loader.ts:841-935`), and `project-trust.ts:48-98`
keeps project extensions behind folder trust.

LCA's boundary is stricter. A guest is a `wasm32-wasip2` component with a
manifest; every host interface is linked in a denied state until granted
(ADR-0026), fuel/memory limits are enforced per store (`crates/lca-ext-host/src/lib.rs`,
`manifest.rs:766-800`), and there is no raw socket, process, or dynamic-module
import in the guest. The existing orchestration surface is `lca:host/tools`
(`wit/deps/lca-host/tools.wit`): nested calls go through the turn's
`serve_nested` (`crates/lca-core/src/turn/execute.rs:270-355`), so the callable
predicate (`crates/lca-core/src/registry/callable.rs:205-280`), hooks,
permissions, redaction, `<parent>/<n>` ids, depth 8 and the 20-record nested cap
apply. `nested-result` currently carries only `call-id`, `is-error`, and
`content`; tool-result WIT images are host-side only (`wit/types.wit:143-160`).

## Engine probe (measured on this box, 2026-12-24)

All candidates were built in throwaway `/tmp` crates against the repo's
`wit/` world `tool`; a WIT closure called `lca:host/state.write` and was proven
under the real `ExtHost` (load + `execute_tool`). No probe is committed.

| Candidate | Build result | Component size | ExtHost receipt |
|---|---|---:|---|
| Boa `0.22.0`, pure Rust, default features | clean, `wasm32-wasip2`, 4m07s | 4,090,020 B bare; 4,096,610 B with tool WIT + closure | load 3899 ms, call 7 ms, fuel 3,201,145; wrote state |
| Boa `0.22.0`, `default-features = false` | clean, 2m25s | 3,369,037 B bare | not re-run |
| `rquickjs 0.15.0`, bundled QuickJS-NG C, via rquickjs-sys | clean, first build 58s (bare); 40.7s with cached deps | 705,777 B bare; 746,225 B with tool WIT + closure | load 1693 ms, call 4 ms, fuel 2,695,863; wrote state |
| `quickjs-wasi` 3.6.2 npm / Javy-style | not built as a guest | `quickjs.wasm` 637,405 B (wasip1 core module) | no Javy binary on box; a component cannot instantiate a nested core module (no wasm host API) |

The rquickjs build succeeded because `rquickjs-sys/build.rs:10-86` downloads the
WASI SDK 24 tarball (114 MB, 489 MB extracted) with `curl` into `OUT_DIR` when
`target_os = wasi`, unless `WASI_SDK` points at an SDK or
`RQUICKJS_SYS_NO_WASI_SDK=1` is set. This box has Debian `wasi-libc` headers/libs
under `/usr/{include,lib}/wasm32-wasip2` and clang 19.1.7 (which compiles a C
file to a wasm32-wasip2 object), but no `javy`, `wasi-sdk`, `wkg`,
`cargo-component`, or `wasmtime` CLI, and rquickjs-sys expects the wasi-sdk
layout (`bin/clang`, `bin/ar`, `share/wasi-sysroot`). A reproducible repo build
therefore needs the SDK pinned and supplied through `WASI_SDK` (or a committed
vendor/cache hook); the crate's `curl` path must not run in CI.

## Decision

1. **Engine: QuickJS embedded in the guest through `rquickjs 0.15`, pinned.**
   QuickJS matches pi's engine family, is ~5.5x smaller than Boa (746 KB vs
   4.1 MB with the same WIT surface), and measured lower cold-load and fuel for
   the same trivial script. **Prerequisite:** pin/vendor WASI SDK 24 (checksum
   and license recorded), set `WASI_SDK` in `scripts/wasm-check.sh` and CI, and
   prove an offline build; if the owner rejects a C toolchain in the extension
   build, the fallback is Boa with `default-features = false` (3.37 MB) and a
   measured fuel budget, not an unmeasured switch. `quickjs-wasi`/Javy is not an
   embedded-guest engine without a new host runner or a process grant.

2. **Double sandbox: `extensions/js-host` is itself a normal WASM extension.**
   JS is data executed inside the guest; it has no host API except functions the
   guest explicitly exposes. P2 manifest: `worlds = ["tool"]` and
   `[capabilities.tools]` with a reason; no `fs`, `net`, `process`, `pty`,
   `completion`, `credentials`, `session-control`, or `ui` grant. The guest
   imports always-granted `state`, `log`, `clock`, and (for store keying) the
   additive `session-turns` import on `tool`; the host's `tools` import is the
   only authority to reach other tools. JS sees:
   - `tools.<name>(args)` -> `lca:host/tools` nested dispatch; callable gate and
     permissions are the real ones. Hidden/model-only tools, disabled
     extensions, inactive direct tools and recursive `codemode` calls are
     refused by name; host depth 8 and `<parent>/<n>` ids stay authoritative.
   - `searchTools`/`describeTool`/`ALL_TOOLS` over the callable set, backed by
     additive `lca:host/tools` reads (`describe-tool` returning description,
     parameters, output schema, namespace; `list-tools` stays). No direct
     extension-to-extension call.
   - `store`/`load` in the extension `state` bag under a session-keyed JSON
     document (per key 256 KiB, total 1 MiB; writes committed only on script
     success). `state` is always granted; branch-scoped replay is a later
     question.
   - `text()`, `console.*`, `image()`, top-level `return`, `exit()`; model
     output carries the `Script completed|failed`, wall time, output framing, and
     the nested-call summary. `image()` accepts base64 data URLs/objects and an
     allowlisted PNG/JPEG/GIF/WebP MIME; nested images arrive through a rich
     nested result. Images need the additive `images` field on
     `lca:ext/types.tool-result` (and the rich nested result), a record-field
     change that rebuilds in-tree tool-world guests/fixtures on the open 0.7
     line and is annotated in `docs/abi-versioning.md`.

3. **Script -> tool ABI: async JS surface over synchronous WIT calls.**
   The `codemode` tool is a `tool`-world tool registered by `js-host`
   (`name = "codemode"`, raw JS `{ code: string }`, optional first-line
   `// @options: {"max_output_tokens": <n>, "timeout_ms": <n>}`). The script is
   the body of an `async` function (top-level `await`/`return`). Every
   `tools.<name>(args)` returns a Promise but the host call is synchronous:
   `lca:host/tools` blocks the single guest thread while the turn serves the
   nested request on its own task, so calls serialize; `Promise.all` /
   `allSettled` keep result order but do not run in parallel (the same honest
   limit `extensions/batch` documents). Parallel nested calls need an async host
   seam or host-side scheduler and are not faked. Arguments cross as JSON text;
   results resolve to `structured_content` JSON when the tool declares an output
   schema and the host returns one, otherwise to text (image results to an image
   block object); an error rejects with the text. Failures are error results
   with partial output and a call summary, never a guest trap.

4. **Bounds and failure behaviour.** One VM per script; QuickJS heap 256 MiB
   and stack guard inside the manifest's `memory_mb = 512`; manifest
   `fuel_per_call = 1_000_000_000` (host max) with P1 measuring the real minimum.
   A QuickJS interrupt handler polls a counter and the host clock (every N polls)
   to enforce `timeout_ms` (default 300 s, bounded `@options`), plus the host's
   epoch/cancel trap. Output collection stops at 16 Mi chars / 100,000 items
   (pi's named limits); model-facing text truncates head+tail to
   `max_output_tokens` (default 10,000, 4 chars/token) with a marker, no guest
   temp spill. Max 64 nested calls per script and max source 256 KiB, both
   refused by name. A script error/interrupt/timeout returns an error result and
   leaves `js-host` loaded; a host fuel/memory trap still follows FR-EXT-4/5
   and disables the extension for the session, so P1 must prove the in-VM
   interrupts fire first.

5. **Dynamic JS loader (P3) is data, not another extension install.** One
   `js-host` component hosts files from project `<cwd>/.lca/extensions/js-host/*.js`
   (workspace read) and global `~/.lca/private/js-host/*.js` (extension private
   scope). The brief's `~/.lca/extensions/js-host/*.js` is inside the agent
   state directory that `fs` refuses wholesale (ADR-0005); reading it would
   need a new host-owned loader and is an owner question, not a silent widening.
   P3 adds workspace-read/private-read-write fs grants and the additive
   `lca:host/trust` import on `tool`: project files load only when the live
   `project-trusted()` answer is true (the gh #677 gate), re-checked on every
   load/reload, never cached across revocation; global private files are
   user-owned. JS files inherit `js-host`'s manifest grants (there is no
   per-file manifest); installed `js-host` consent names `tools`, fs scopes and
   the reason once. A project `.js` is never read before `/trust`; trust
   revocation unloads its tools/hooks. API mirrors pi's factory shape:
   `export default function (lca) { lca.registerTool({name, description,
   parameters, execute}); lca.on(event, handler); ... }` with
   `lca.registerCommand` behind one `/js <file>.<command>` leaf initially;
   first-class `/name` commands need an additive `command-catalog` world
   (owner question). `ctx.ui` maps only to host `ui-dialogs` (no custom modal;
   headless returns denied values). Tools register at load/`/reload` via
   `tool-catalog`; mid-session runtime `registerTool` needs a WASM
   `specs_version`/replan seam (currently only native handles return one), so
   it is deferred. Each script has its own context; parse/runtime failure
   disables only that script for the session with one notice and a log line;
   `/reload` re-reads files; no hot watcher.

6. **Risk register (with the phase that guards it).** Engine/build
   reproducibility (P0); size/fuel/load and infinite-loop interruption without
   trapping the extension (P1); permission bypass via `tools` or recursion
   (P2); output/memory/state/image DoS (P1/P2); deadlock when JS asks dialogs
   from the loop thread (P3: commands use the dialogs-extra off-loop path,
   tools/hooks are off-loop; reuse `without_dialogs`); project script loaded
   before trust or surviving revocation (P3, #677); third-party JS dependencies
   and Node/browser APIs (named refusal; no module loader in P2/P3).

7. **Phased plan (each phase ships and tests its guard rows).**
   - **P0 — engine fixture and pinned build.** Add `extensions/js-host` with the
     pinned `rquickjs` build, pinned/vendored WASI SDK path, no network in
     `build.rs`, wasm-check fixture/probe, license/deny entries. Guards:
     `the_wasm_build_uses_the_pinned_wasi_sdk_and_never_downloads`,
     `the_js_host_component_builds_for_wasm32_wasip2_and_links_the_tool_world`
     (fixture/interface test), `the_js_host_fixture_answers_its_canonical_call`
     (`fixture_current` pin).
   - **P1 — pure VM, no host powers.** Eval async body, output/console/return,
     deterministic errors, interrupt/timeout, memory cap, output cap, source
     cap; no `[capabilities.tools]` yet. Guards:
     `a_codemode_script_runs_an_async_body_and_frames_its_output`,
     `an_infinite_loop_is_interrupted_and_leaves_js_host_loaded`,
     `the_vm_memory_limit_fails_inside_the_script_as_an_error`,
     `the_output_and_source_caps_refuse_by_name`.
   - **P2 — `codemode` tool with real nested dispatch and budgets.** Add
     `[capabilities.tools]`, `execute-tool-rich`/`describe-tool`, `tool-result`
     images, `store`/`load` state, 64-call cap, structured/images/text mapping,
     serialized Promise ordering. Guards:
     `a_script_calls_tools_through_the_real_nested_permission_path`,
     `a_script_cannot_call_hidden_model_only_disabled_or_recursive_codemode_tools`,
     `a_tool_result_structured_content_and_image_reach_the_script`,
     `a_script_store_persists_only_on_success_and_respects_quotas`,
     `the_nested_call_cap_and_output_budget_refuse_by_name`.
   - **P3 — dynamic loader, trust/consent, commands and hooks.** fs/trust
     imports, discovery of project/private `.js`, `registerTool`/`on`/
     `registerCommand` via `/js`, `ctx.ui` over host dialogs, per-script error
     containment, trust revocation. Guards:
     `an_untrusted_project_never_reads_or_loads_js_files`,
     `trusting_a_project_loads_its_js_and_revoking_trust_hides_it`,
     `one_broken_js_file_disables_only_that_script`,
     `a_js_extension_tool_cannot_reach_fs_or_net_without_the_manifest_grant`,
     `a_js_tool_registration_is_namespaced_and_collisions_are_reported`,
     `a_js_slash_command_lists_and_invokes_through_the_command_world`,
     `a_js_hook_can_block_or_replace_a_tool_call_through_the_real_pipeline`,
     `js_ctx_ui_uses_host_dialogs_and_never_refuses_on_the_loop_thread`.
   - **P4 — optional parity remainder.** Additive `command-catalog`,
     WASM `specs_version`/runtime re-plan, branch-scoped store, parallel nested
     calls, completion/image/classifier model access, snapshots/determinism.
     Each gets its own guards only after the owner decides the item.

## Alternatives considered

**Boa as the primary engine.** Builds cleanly with only the Rust toolchain and
its WIT closure works, but 4.1 MB / 3.2 M fuel for a trivial call is 5.5x the
component size and heavier in CI/repo fixtures; kept as the fallback if the
owner rejects the pinned WASI SDK.

**QuickJS via `quickjs-wasi`/Javy prebuilt.** Pi's `quickjs.wasm` is a 637 KB
wasip1 core module loaded by the host's WebAssembly runtime; a LCA guest cannot
instantiate nested wasm modules, and no Javy/wasi-sdk CLI is installed here.
Moving the VM to the host or a subprocess would add a host capability or weaken
the guest boundary. Rejected for the embedded extension.

**Load TypeScript extensions the pi way (jiti/full Node).** Pi extensions run
with full OS permissions (`docs/extensions.md:7,125`); LCA's promise is a
capability-gated WASM guest, so only `.js` inside the sandbox with manifest
grants, and project files behind the trust gate.

**A new host `js` capability or `ui` modal.** Unnecessary for scripts:
`[capabilities.tools]` and the existing `ui-dialogs`/`state`/`tools` surfaces
cover the powers; a host JS capability would put an interpreter in the core and
inflate the single binary (NFR-1) instead of an installable extension.

## Consequences

- `extensions/js-host` becomes one installable extension with QuickJS embedded;
  its component (~0.75 MB) is separate from the host binary, so NFR-1 is
  untouched. Building it requires a pinned WASI SDK on every CI OS until the
  build prerequisite is settled; `scripts/wasm-check.sh` and `fixture_current`
  gain a heavier fixture (built once, committed).
- P2 adds additive `lca:host/tools` functions and an image field on
  `tool-result` (record-field change on the open 0.7 line; all tool-world
  fixtures rebuild and `docs/abi-versioning.md`/`wit/CHANGELOG.md` carry the
  annotation). P3 adds additive `fs`/`trust` imports on `tool`, no new
  manifest capability kind.
- Scripts are sequential at the tool boundary (`Promise.all` preserves order,
  not concurrency); output spills are not available without fs; images require
  the ABI field. These are stated limits, not hidden divergences.
- Dynamic JS files are data under `js-host`'s consent, with project trust as
  the trust gate; there is no per-file capability widening and no Node/npm
  import surface.

*Addendum (2026-12-24, gh #192 P0):* **P0 landed.** `extensions/js-host` embeds
pinned `rquickjs = "=0.15.0"` and compiles QuickJS-NG C in the guest build; the
WASI SDK prerequisite is settled as a repo script, `scripts/wasi-sdk.sh`, which
downloads the pinned wasi-sdk-24.0 tarball per host platform, verifies its
recorded SHA-256 (all five upstream assets, Apache-2.0 recorded beside the
hashes), extracts to the gitignored `.cache/wasi-sdk-24/<platform>`, and accepts
an external `WASI_SDK`. `scripts/wasm-check.sh` and every workflow that runs a
`wasm32-wasip2` cargo build resolve and export `WASI_SDK` before building, and
cache that directory in CI; an offline rebuild from the cache was verified with
`CARGO_NET_OFFLINE=true` and dead proxies, with `rquickjs-sys` compiling against
the cached SDK and no curl. The Debian `wasi-libc` + clang shim was not adopted:
CI hosts do not all ship that layout, and the pinned tarball is the same
toolchain on every OS. The committed P0 fixture is **733,948 bytes**, loads
through the real `ExtHost`, answers its canonical `js_probe` call
(`quickjs result 42`, fuel **2,665,396** on this 4-core x86_64 box; the probe's
closure measured 746,225 B / 2,695,863 fuel), and imports no `lca:host/*`
interface. The design's owner questions remain open; P1-P3 are still unbuilt.

*Addendum (2026-12-24, gh #192 P1):* **P1 landed.** `extensions/js-host` now
runs one fresh QuickJS runtime/context per script as the body of an async
function, with `text()`/`console.*`/`exit()`/top-level `return`, pi-style
`Script completed|failed` + wall-time framing, deterministic syntax/throw/
rejection/non-serialisable/stalled errors, and no new grant or WIT change.
The timeout clock uses `std::time::Instant` (the WASI preview2 monotonic-clock
import already linked in P0), so the P0 interface row still sees no
`lca:host/*` import. Measured on this box: a `while (true) {}` loop burns
~570k host fuel per QuickJS interrupt poll (50 ms = 352 polls / 203M fuel;
100 ms = 544 polls / 311M; 200 ms = 1,376 polls / 777M), so a wall timeout
alone cannot protect the manifest's 1e9 fuel cap. The interrupt handler
therefore enforces the requested `timeout_ms` **and** a deterministic
**1,000-poll (~570M fuel) CPU budget** before the host's fuel trap (~1,750
polls); hitting the budget returns the same structured timed-out error result
and leaves `js-host` loaded. The 256 MiB QuickJS heap limit fails an
allocation-heavy script (`'x'.repeat(300 MiB)`) inside the script as
`InternalError: out of memory`, not a guest trap. The committed fixture is
848,593 bytes, imports no `lca:host/*` interface, and its P0 canonical
`js_probe` call still returns `quickjs result 42` at 2,668,313 fuel. P2-P3
remain unbuilt.

*Addendum (2026-12-24, gh #192 P2):* **P2 landed.** The WIT additions on the
open 0.7 line are `lca:host/tools.execute-tool-rich` (structured content + images
alongside text) and `describe-tool` (description, parameters, output schema,
namespace over the callable set, including the session's active built-ins),
`lca:ext/types.tool-result.images` with the `image-content { media-type, bytes }`
record, and the tool world's always-granted `lca:host/session-turns` import.
Existing `execute-tool`/`list-tools` shapes are unchanged; all in-tree tool-world
guests map the new import and `images: Vec::new()`, and all 24 committed fixtures
are rebuilt (only `skills` fuel moved, digest identical). `extensions/js-host`
now registers the `codemode` tool (`TOOL_NAME = "codemode"`; the P1 `js_probe`
probe is folded in — omitting `code` still answers the deterministic
`quickjs result 42`, so the canonical fixture call is unchanged) with only
`[capabilities.tools]` granted: no fs/net/process/pty/ui-dialogs/ui. Scripts get
`await tools.<name>(args)` over the real `serve_nested` path (callable gate,
validation, hooks, permissions, approvals, redaction, `<parent>/<n>` ids, depth
8), `searchTools`/`describeTool`/`ALL_TOOLS` over `list-tools`/`describe-tool`,
`store`/`load` in `state` keyed by `session-turns.session-id()` (one JSON
document per session; 256 KiB/key and 1 MiB total checked in the prelude, writes
committed only on success), structured results (only when the tool declares an
output schema and returns `structured_content`) versus text/image-block
resolution, `image()` validation against the shared PNG/JPEG/GIF/WebP allowlist
with emitted images in `tool-result.images`, and errors/failures as error
results with partial output and a bounded `<nested_calls>` summary. Bounds:
64 nested calls (65th refused by name before the host), P1 output/source/heap
caps and the 1,000-poll CPU budget + `timeout_ms` interrupt handler. Measured on
this box: committed fixture **955,326 B**, canonical no-code probe still
`quickjs result 42` at **2,664,999 fuel**, and a representative script with three
nested calls (`read`, permission-denied `shell`, redaction probe `leak`) at **20,358,470 fuel** vs the
manifest's 1e9 `fuel_per_call` (~2%); the P1 rows remain green with `tools` in
play. P2 guard rows: `a_script_calls_tools_through_the_real_nested_permission_path`
(including nested redaction), `a_script_cannot_call_hidden_model_only_disabled_or_recursive_codemode_tools`,
`a_tool_result_structured_content_and_image_reach_the_script`,
`a_script_store_persists_only_on_success_and_respects_quotas`,
`the_nested_call_cap_and_output_budget_refuse_by_name`. P3 (dynamic `.js`
loader, trust gate, `registerTool`/`on`/`registerCommand`, `ctx.ui`) remains
unbuilt; the owner question on first-class commands (`command-catalog`) and
parallel nested calls stay open for P4.

*Addendum (2026-12-25, gh #192 P3):* **P3 landed.** The dynamic loader is
data under `js-host`'s own consent: project `<cwd>/.lca/extensions/js-host/*.js`
and global `~/.lca/private/js-host/*.js` (the extension's private scope), no new
manifest capability kind and no per-file manifest. The adopted owner defaults
are the ADR's recommendations: global scripts live in `~/.lca/private/js-host/`
(not the fs-refused state dir); `js-host` grants `[capabilities.fs] workspace =
"read"` + `private = "read-write"` and keeps `[capabilities.tools]` (no net,
process, pty, credentials or ui grant); project `.js` files are trust-only
(inherit the install consent, no per-file dialog); and first-class commands stay
deferred to P4 in favour of one `/js <file>.<command>` leaf. The additive WIT on
the open 0.7 line is the always-granted `lca:host/trust@0.7.0` import on the
`tool`, `tool-catalog`, `command` and `hooks` worlds and the always-granted
`lca:host/log@0.7.0` import on `command` (annotated in `docs/abi-versioning.md`
and `wit/CHANGELOG.md`); all 24 fixtures were rebuilt and the canonical
`fixture_current` pin is unchanged (component **1,098,642 B**). `js-host` now
declares `worlds = ["tool", "tool-catalog", "command", "hooks"]`: the `tool`
world keeps `codemode`, the `tool-catalog` world serves `codemode` plus the
registered JS tools, `command` serves the `/js` leaf (canonical `js-host.js`,
root alias `/js`; `extras["dialogs"] = "true"` so it runs off-loop), and `hooks`
serves the six frozen hook points. The factory API is `export default function
(lca) { lca.registerTool({...}); lca.on(event, handler); lca.registerCommand(name,
{description, handler}); }` with `ctx.ui` mapped only to host `ui-dialogs`
(sync returns, `await`-compatible; no custom modal, no `ui` grant),
`lca.fs`/`lca.net.get` inheriting the manifest grants (an ungranted scope or
`net` is refused by name), and tools namespaced `js.<file>.<name>` so a project
script cannot shadow a built-in or another extension (duplicate file stems,
duplicate registrations and invalid names are reported by name). `import`,
`require` and non-default `export` are refused by name. Discovery checks the live
`project-trusted()` answer on every load: an untrusted project's `.js` files are
never opened, a mid-session `/trust` loads them (the host rebuilds the registry
so the catalog re-plans its tools), and revocation unloads their
tools/hooks/commands without a restart; `/reload` re-reads files and there is no
hot watcher. Each guest world keeps one persistent QuickJS runtime per instance
(rebuilt when the trust answer changes) with the P1 256 MiB heap, 1,000-poll CPU
budget/300 s timeout, 256 KiB source cap, 64-script cap and output limits; a
parse/factory error disables only that script with one notice and one log line,
and a handler error returns a tool error and disables only that script. P3 guard
rows (all in `extensions/js-host/tests/p3.rs` except the real-pane receipt):
`an_untrusted_project_never_reads_or_loads_js_files`,
`trusting_a_project_loads_its_js_and_revoking_trust_hides_it`,
`one_broken_js_file_disables_only_that_script`,
`a_js_extension_tool_cannot_reach_fs_or_net_without_the_manifest_grant`,
`a_js_tool_registration_is_namespaced_and_collisions_are_reported`,
`a_js_slash_command_lists_and_invokes_through_the_command_world`,
`a_js_hook_can_block_or_replace_a_tool_call_through_the_real_pipeline`,
`js_ctx_ui_uses_host_dialogs_and_never_refuses_on_the_loop_thread`; real pane
`a_real_pane_trusts_and_runs_a_js_extension_and_its_slash_command`
(`crates/lca-cli/tests/e2e_192_p3_js.rs`). **P4 remains** owner-decision only:
first-class `/name` commands (`command-catalog`), WASM runtime `registerTool`
after load (`specs_version` re-plan), branch-scoped store, true parallel nested
calls, model/classifier/image-model access and snapshots.

## Revisit conditions

This design fails and must be revisited if: P0 cannot make the rquickjs/WASI
SDK build reproducible and offline across the three CI OSes without weakening
the release gates (then switch to Boa and re-measure size/fuel); P1 cannot
interrupt a pure JS loop without trapping/disable the extension (then a new
async host seam is required); P2 measures a trivial script above a practical
fraction of the manifest fuel or tool calls serialize into a permission
deadlock; or P3 cannot keep project `.js` unread before `/trust` and unread
after revocation.

## Owner questions

1. Accept a pinned WASI SDK 24 in the extension build/CI (recommended, keeps
   QuickJS at ~0.75 MB), or prefer pure-Rust Boa at ~3.4–4.1 MB / higher fuel?
2. Global script location: `~/.lca/private/js-host/*.js` (existing scope) or
   the brief's `~/.lca/extensions/js-host/*.js` (needs a new host loader)?
3. P3 manifest grants: workspace read + private read-write for scripts, or keep
   scripts as data supplied only by the installed package/user config?
4. Consent copy for project `.js`: trust-only (inherit js-host's install
   consent) or an explicit per-file confirmation on first load?
5. Approve the additive image field on `tool-result` (rebuilds tool-world
   fixtures now) or defer `image()` until a later ABI window?
6. Keep nested tool calls sequential, or invest in an async host seam for true
   `Promise.all` parallelism?
7. First-class JS slash commands via a new additive `command-catalog` world, or
   one `/js <file>.<command>` wrapper first?
