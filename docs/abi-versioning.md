# ABI versioning and compatibility policy

Version 0.1, 2026-09-20.

This document defines what the extension ABI promises, what counts as a breaking change, how long an old version keeps working, and how a change gets made. It governs the `lca:ext` WIT package and the host imports under `lca:host`.

The policy exists because an extension is built once and run by hosts the author never sees. Without a written rule for what can change, every host release is a guess for every author.

## What the ABI covers

The ABI is the `lca:ext` WIT package: the worlds `provider`, `tool`, `command`, `hooks`, `ui`, `compaction`, and `context-transform`, and the host import interfaces they reference. It also covers the manifest schema, because a manifest the host cannot parse is a load failure like any other.

The ABI does not cover the internal crates. `lca-core` and `lca-session` change freely. It does not cover the terminal interface, the configuration file format, or the command line, which have their own compatibility rules in the release policy.

**Where the contract lives (gh #439).** The `lca:ext` package is **not published to a registry**. It is distributed as the `wit/` directory in this repository, and an author vendors it from a source checkout at the tag they target; the extension authoring guide's "Getting `wit/`" section carries the command. Two consequences an author has to know: `wit/` is the entire contract (`deps/lca-host/` included — a copy without it does not resolve), and a **release tag's `wit/` is a snapshot, so it can lag the line**: publishing a release does not rewrite `wit/`, and imports added later are absent from an older tag. Read the tag's `wit/world-*.wit` for the imports it actually declares rather than assuming the current line's set.

Nothing publishes the package today because `wkg`'s publish path wants a registry namespace that matches the package identity (`lca:ext` maps to the repository `lca/ext`), and this project's artifacts publish under `misaalanshori/lca/<name>`. Publishing is tracked, not implemented; if it lands, it lands as a workflow step and this section names the registry.

## Version numbers

The ABI uses semantic versioning, and the numbers mean specific things here.

A major version change breaks existing extensions. They stop loading and need a source change to work again.

A minor version change adds surface. Existing extensions keep working. New extensions built against the new minor version do not load on older hosts.

A patch version change fixes documentation, comments, or tooling. The interface bytes do not change.

The manifest declares a line as `major.minor`. An extension declaring `abi = "0.4"` targets any 0.4.x. During the ADR-0028 development window the host also loads the previous line (0.3) and the 1.0 freeze line, so an extension installed against the released host keeps loading across the window's first change. **Amended 2026-09-27 (ADR-0028's second annotation):** on the 0.x line the label now tracks the product minor — `lca 0.x.y` ships `abi 0.x` — so lines advance at release cadence and the manifest names the train the extension was built for.

During 0.x, the minor position is normally the breaking position. **Amended 2026-09-25 (ADR-0028):** the ABI sits in a *development window*, and the window's line, 0.2, is a single **in-place** line — breaking changes land inside it without a minor bump. The WIT package stays `@0.2.0`, every manifest stays `abi = "0.2"`, and the ABI changelog carries a running "0.2 development" section. The line moves (to 0.3) only if a checkpoint or an external extension needs the signal, never per change. The discipline is unchanged: a breaking change still updates the conformance extension in the same change, and a real interface decision still gets an ADR. The ABI freezes for good at 1.0, which is a snapshot-and-relabel of the final 0.2 — no interface bytes differ between them (ADR-0028's annotation). **Amended 2026-09-27 (ADR-0028's second annotation):** the line now tracks the product minor — every release train (`0.4.0`, `0.5.0`, …) bumps the ABI label with it — while everything this amendment keeps still holds: **in-place mutation inside a line** (a breaking change does not bump the number), the per-change discipline, and the freeze at 1.0. The superseded point is only the one-line-forever shape. Transition: `v0.3.0` shipped `abi 0.2` (the last mismatch); `v0.4.0` shipped `abi 0.4` and `v0.5.0` ships `abi 0.5`, each a relabel of the same in-place line with no interface bytes changed.

**Annotated 2026-10-05 (owner):** the label-tracks-minor rule above is superseded - the label now bumps only on a real breaking change. `lca 0.5.x` ships `abi 0.5` for the whole line: no `wit/`, manifest-schema, or `ABI_VERSION` change rides a patch, and `v0.5.4` verifies it (empty `wit/`+`schemas/` diff against `v0.5.3`, `ABI_VERSION` still `"0.5"`). A train that needs a new line says so in its own annotation.

**Annotated 2026-10-08 (0.6 train, cycle 4, final: #77 + #45):** the
train's last break, in place on the 0.6 line: the `tool-catalog` world
(multi-tool suites with exposure and namespaces), the `lca:host/tools`
import (nested calls, active-set control, callable listing; the `tool`
world newly imports it, which old single-tool guests survive because
imports are host-satisfied), and eight opt-in hooks worlds
(`hooks-message`, `hooks-tool-call`, `hooks-tool-result`,
`hooks-stream`, `hooks-settle`, `hooks-compaction`, `hooks-cache`,
`hooks-trust`). The `tool` world's exports and the six-point `hooks`
world are byte-identical: single-tool and old-hook guests rebuild with
no source change.

**Annotated 2026-11-23 (0.7 line, gh #407 — supersedes the annotation below):** the questionnaire **opens 0.7**. The annotation below reasoned from the additive-link row and concluded "no label bump"; that row is correct about *link* compatibility and is proven (`tests/regressions/407-questionnaire-abi.rs` loads a pre-import component and drives it), but it is not the test that applies. The 2026-10-08 paragraph above is: the 0.6 line is **frozen**, "the next interface change opens the 0.7 line with its own annotation", and `v0.6.0` (abi 0.6) is a released artifact, so a 0.6 patch may not move `wit/` under it. So: `ABI_VERSION` is `0.7`, `wit/` is `@0.7.0`, every first-party manifest declares `abi = "0.7"`, and the 8 committed components are rebuilt against it. **The window is unchanged in shape, and what it buys is narrower than it looks.** `abi_in_window` accepts the current line and the one before it, needs no edit for a line move, still reads correctly on the 1.0 amnesty arm, and refuses a 0.5 manifest with a message naming 0.7 and 0.6. But the window governs the **manifest**, and opening a line renames the WIT package: a component's type names the versions it imports *and* exports, so a 0.6-built component is admitted by the manifest check and then **fails to link** (`component imports instance lca:host/log@0.6.0, but a matching implementation was not found in the linker`, or `no exported instance named lca:ext/tool-schema@0.7.0` from the other side). `LoadError::link` turns both into the actionable sentence, and `tests/data/abi-0.6/` keeps one frozen 0.6 build as the witness. **This is the correction the additive argument above needs**: adding a member inside a line is additive for artifacts built against that line; a line move rebuilds every component, which is exactly why a released line is frozen. `schemas/extension-manifest.schema.json` is *not* byte-identical either - its `$id` and description name the line (`.../0.6.json`, "targets ABI 0.6"), and a gh #340 row pins them to the current line, so the 0.7 opener moved those two strings and nothing else in the schema. So the freeze gate this paragraph names reads: a `wit/` diff that carries its own annotation (this one), and a `schemas/` diff that is only the line-naming strings. `wit/CHANGELOG.md` carries the change as the line's opening entry. Nothing about the questionnaire itself changed; only which line owns it. **Annotated 2026-11-24 (0.7 line, gh #581):** the line's second change adds a payload-free `truncated` case to the provider world's exported `stream-event` variant, so a truncation stops crossing the boundary as `vendor-event("truncated", "")`. It is inside the open line, so no label moves and no window changes; what it does cost is a rebuild of every guest that emits the typed case - which is why it is here and not a quiet 0.6 patch. The vendor-event form keeps mapping to the same fact **for one minor version** (a component built against `@0.7.0` before the case, or a third-party guest copying the old shape, would otherwise lose its cut silently), with the removal condition and its source-scan row named in `wit/CHANGELOG.md` and in `host_imports/wit.rs`. **Annotated 2026-11-29 (0.7 line, gh #123):** the line's fourth change types the `command` world's `completion` field (a variant: `none`, `file`, `candidates(list<string>)`) and turns its `run` into an ordered `list<effect>` with three new cases (`send-message`, `switch-session`, `set-model`) and a `confirm` gate. Still inside the open line, so no label moves and no window changes; the cost is a rebuild of the four guests that export the world (`conformance`, `formatter`, `handoff`, `llama`) and a new exhaustiveness obligation for any guest that matches on `effect`. Two shapes are narrower than the issue's sketch, both because WIT cannot express them: `list` is a keyword (hence `candidates`), and the type system has no recursion, so `confirm` carries only its question and the executor continues with the effects *after* it. `show-tree` is deferred, not dropped: the `ui` world's regions are pull-only (ADR-0003) and a command's one-shot tree has no producer-agnostic slot in that model. ADR-0051 carries the decision and the rejected alternatives; `wit/CHANGELOG.md` carries what an author must do. **Annotated 2026-11-25 (0.7 line, gh #352):** the line's third change adds a payload-carrying `reasoning` case and a `reasoning-block` record (`text`, `signature: option<string>`) to the shared `content-block` variant, so a thinking run's replay signature crosses typed instead of through the reserved `THINKING_SIGNATURE_EXTRA` extras key that every signature-needing guest rebuilt a block from by convention. No label moves and no window changes - it is inside the open line - and the `context-transform` world shares the variant, so its guests gained the same arm. The extras key keeps its **compatibility write** for one minor version (a guest built against `@0.7.0` before the case would otherwise lose the signature and fail its provider's replay check), with the typed case as the path every converted guest takes; `tests/regressions/352-typed-reasoning-block.rs` is the scan that proves no in-tree guest names the key, and ADR-0050 carries the decision, the rejected alternatives, and the gateway-specific sibling-placement bet. **Annotated 2026-12-05 (0.7 line, gh #634 slice 2):** the line's sixth change gives `command` and `hooks-tool-result` the `lca:host/state` import, so a switch one world writes is readable by the other. It is inside the open line: no label moves and no window changes, and nothing a guest **exports** moved - the host satisfies an import whether or not the guest calls it, which is the same additive property gh #354's row established. What it costs is a rebuild of the four `command` guests (`conformance`, `formatter`, `handoff`, `llama`) and the three `hooks-tool-result` guests, plus a committed component that now exercises the switch (the formatter's canonical-call probe calls `/formatter off`), and the fidelity to it is pinned by `crates/lca-ext-host/tests/formatter_switch_634.rs`, which drives the command and the hook through **one** `ExtHost` so a per-instance `static` cannot pass. The reason the bag is the authority rather than a guest `static` is `InstanceCache`: each world is its own `Store` with its own linear memory. `wit/CHANGELOG.md` carries what an author must do.

**Annotated 2026-11-29 (0.7 line, gh #354):** the line's fifth change adds a host-package interface, `lca:host/session-turns` (`get-recent-turns: func(max-turns: u32) -> list<message>`), imports it from the `command` world, and gives that world the `completion` and `fs` imports it had always declared in `/handoff`'s manifest and could never call. All three are imports, so nothing a guest *exports* moved: a command component built before the line keeps loading and running, because the host satisfies an import whether or not the guest uses it (the argument `world-tool.wit` has made for `tools` and `net` since gh #77). No label moves and no window changes - it is inside the open line - and the cost is the four command guests' `wit_bindgen` maps plus the rebuilt conformance component. The interface is **always granted** (reading the session one is already in is not a consent-gated act) and the host bounds it in three dimensions (`MAX_TURNS` 200, `MAX_TURN_TEXT` 4 KiB, `MAX_FEED_TEXT` 256 KiB, all in `lca-tools::capabilities`), so the untrusted-project rule stays a guest obligation about what a *document* quotes rather than something the import can enforce. ADR-0052 carries the decision, the display-view reader, and the rejected alternatives; `wit/CHANGELOG.md` carries what an author must do.
 **Annotated 2026-11-29 (0.7 line, gh #353):** the line's sixth change adds `output-schema: option<string>` to **both** records that declare a tool - the single-tool world's `schema` and the catalog world's `tool-spec` - so a tool's structured result is validated against a declared schema at the boundary instead of shipping as gh #49's untyped `output-schema` extras key. The issue names `tool-spec`; the single-tool record is here too, because leaving it out would leave the common case (every `web*`/`hash-edit`/`question` guest) on the stringly path. A **record field** is a breaking change (see the table below), which is why it rides the open line: no label moves, no window changes, and every guest that exports `get-schema` or `get-tools` rebuilds (the compiler names each one; twelve in-tree extensions and both committed tool components). `lca_protocol::ToolSpec` carries the field as **parsed** JSON, so a malformed declaration is refused where the spec is read rather than silently ignored. ADR-0053 carries the decision, the validator's vocabulary limit, and the refuse-don't-degrade rule; the compat read it needs is listed in "Compatibility reads" below, the section that now collects all three instead of leaving each one inside its own annotation.
 **Annotated 2026-11-30 (0.7 line, gh #149):** the line's seventh change types the six closed vocabularies that crossed as `string` - `tool-result.status`, `message.role`, the UI region, both turn-end statuses, `session-record.kind` - and adds `tool-call.parent: option<string>`. The **wire is unchanged** (WIT cases serialise as their names), which is why this file needs no migration and why the receipt is a committed pre-change log that reads and re-serialises byte-identically (`tests/data/session-log-pre-149/`, `lca-core`'s `log_vocabulary_149`). What changes is that a record field is breaking: every guest that exports one of these records recompiles, and there is deliberately **no compatibility read this time** - a new case can have a typed alternative beside it, a record field cannot. No label moves, no window changes (`lca 0.6.x` still ships `abi 0.7` for this line), and the two vocabularies that stay strings on purpose (`tool-spec.exposure`, `trust-decision.trusted`) are named with their reasons in ADR-0054.

**Annotated 2026-12-05 (0.7 line, gh #634 slice 3):** the line's eighth change reshapes the questionnaire's `answer` record: `value: string` + `custom: bool` become `picks: list<pick>`, with `pick { text: string, custom: bool }`. A **record field** change is breaking (see the table below), which is why it rides the open line: no label moves, no window changes, and every guest that imports `lca:host/ui-dialogs` rebuilds (the `question` extension, the conformance guest in both modes, and the committed `tool-world.wasm` fixture; the `ui-example` component imports nothing else that moved). There is deliberately **no compatibility read**: a multi-pick used to cross as one string joined with `", "`, and no parser can tell a comma inside a typed answer from the host's own separator, so the encoding was the defect rather than the parser. The list also carries `custom` per piece, which the old shape could not represent for a mixed multi-pick (two toggles and one typed line reported one flag for the whole answer), and answers are matched by **position** - entry `n` is question `n` - so two questions sharing a `header` no longer collide. `wit/CHANGELOG.md` carries what an author must do; `docs/extension-authoring.md` states the shape in the author's words.

**Annotated 2026-12-05 (0.7 line, gh #198/gh #634):** the line's ninth change gives `hook-pre-turn` the turn's prompt and an answer: `on-pre-turn: func()` becomes `on-pre-turn: func(prompt: string) -> option<string>` (the reasoning effort that turn runs at, `none` keeping the session's). An exported **function signature** is breaking (the table below), which is why it rides the open line: no label moves, no window changes, and every guest that exports `hooks` rebuilds - `conformance` and `ultrathink` in this tree, plus the committed `tool-world.wasm` fixture. It is narrower than the pre-tool verdict on purpose: one turn's effort, nothing written to the session log, and an unknown level dropped host-side rather than sent to a provider. ADR-0057 carries the decision and the rejected alternatives; `wit/CHANGELOG.md` carries what an author must do.

**Annotated 2026-12-07 (0.7 line, gh #622 slice 2):** the line's tenth change narrows the pre-tool verdict's payload: `replace(tool-call)` becomes `replace(tool-replacement)`, a new record with `name` and `arguments` and **no call id and no parent**. A **variant payload** is a return type, and changing one is the table's `Change a parameter or return type` row - breaking - which is why it rides the open line: no label moves, no window changes, and every guest that exports `hooks` rebuilds - `conformance` in both modes plus the committed `tool-world.wasm` fixture; the other in-tree hooks guests answer allow/deny and are unaffected in source. The narrowing is the fix, not a side effect: a call id belongs to the model's request, and the four records that key on it (`ToolCall`, the `ToolStarted`/`ToolFinished` pair, and `ToolResult`) can only agree if a hook cannot choose it. A replacement that carried its own id orphaned the call it replaced, and the next turn's read turned that into a permanent provider `400` (gh #622's trace). There is deliberately **no compatibility read**: a guest that renames a call has no legitimate use for it and does not compile against the new record, which is the point - an unrepresentable mistake rather than a refusal at run time. `wit/CHANGELOG.md` carries what an author must do; `docs/extension-authoring.md` states the contract in the author's words.

**Annotated 2026-12-09 (0.7 line, gh #645 phase 2):** the line's fourteenth change adds the `net` import to the `tool-catalog` world, and it is **not** a break for the same reason #302's was not: an import is host-satisfied whether or not a guest names it, so every committed `tool-catalog` component keeps loading and its exports are untouched - the binary promise is the exports, and none moved. The host registered `lca:host/net@0.7.0` already (the `tool` world has imported it since #302), so this is a world line and a rebuild, not a new interface. The mount's own contract is stated in `docs/adr/0058-mcp-server-behind-the-extension-host.md`'s addendum; `wit/CHANGELOG.md` carries the snippet. `lca 0.7.x` still ships `abi 0.7`.

**Annotated 2026-12-09 (0.7 line, gh #645):** the line's thirteenth change adds `read-stdout-until` to `lca:host/process`, the bounded read an MCP client needs when the server may never answer. An added host-import function is **additive for old artifacts** - the host satisfies the interface whether or not the guest calls it, the same property #354 and #634 used - so no label moves and no window changes; a guest that wants the bounded wait rebuilds, and the committed components keep loading. The manifest schema also gains the optional `[capabilities.process] programs` allowlist (a manifest key, not WIT): the install consent names the command and the spawn refuses any other, which is what makes "this extension runs that server" a consent a user can evaluate.

**Annotated 2026-12-10 (0.7 line, gh #407 §4.8):** no label bump. `lca:host/ui-dialogs` gains `editor(title, prefill)`, the multi-line intent an alternate frontend needs to answer with fidelity. Same shape as the `questionnaire` annotation below: one host-import function, additive for every component built before it (the host satisfies the interface whether or not the guest calls it), and the in-tree `conformance` probe rebuilds to exercise it in both delivery modes. `wit/CHANGELOG.md` carries the snippet; the line stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

**Annotated 2026-12-12 (0.7 line, gh #407 §4.4):** no label bump, and no `wit/` signature change. The `ui` world's host imports `request-redraw` and `close-modal` were declared since the world existed but never registered in the linker, so a guest that called either failed to load - the interface was a promise with no implementation behind it. Registering an already-declared import is additive for every artifact: a component built against `@0.7.0` keeps loading whether or not it names the import, and one that names it now links. The `render` export's doc gains the region contract (row caps, elision, `none` semantics, per-extension composition, the pull/push ordering) with no bytes changed. The in-tree `conformance` probe exercises both imports so the linker is proven rather than assumed. The line stays 0.7.
**Annotated 2026-12-15 (0.7 line, gh #407 §4.7):** no label bump. `lca:host/ui` gains `session-generation() -> u64`, `read-state(key) -> option<string>` and `write-state(key, value: option<string>) -> result<_, error>` (its own three-case `error` variant, the same shape the `state` bag uses), and `request-redraw`/`close-modal` gain the contract that the host stamps them with the session generation their call began in. Three added host-import functions are **additive for old artifacts** - the host satisfies the interface whether or not the guest calls it, the property #354, #634 and #645 used - so no window changes and every committed component keeps loading; a guest that wants branch-scoped widget state or the lease rebuilds, and nothing a guest exports moved. The line stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`. `wit/CHANGELOG.md` carries the snippet and what an author must do.

**Annotated 2026-12-11 (0.7 line, gh #407 §4.4):** no label bump. `lca:host/net` gains `request-with-timeout(method, url, headers, body, timeout-ms)`, the same request with the caller's **consent budget**: the host starts the clock when the call arrives and hands the deadline to the permission question, so a question whose caller has given up is withdrawn and answered `permission` instead of staying on screen - which is gh #634's rule reaching the callers that were not built into the host. One host-import function, additive for every component built before it (the host satisfies the interface whether or not the guest calls it), and `0` means "already gone" rather than "no deadline". The in-tree `webfetch` is the caller: its abandoned-question orphan was measured on a pane before the change (the modal outlived the fetch by its whole countdown and would have auto-approved it) and is gone after it. `wit/CHANGELOG.md` carries the snippet and what an author must do; the line stays 0.7, so `lca 0.7.x` keeps shipping `abi 0.7`.

**Annotated 2026-11-23 (0.6 line, gh #407):** no label bump. `lca:host/ui-dialogs` gains `questionnaire(title, questions)` plus the `question` and `answer` records, so an extension can ask N questions in one modal instead of N sequential pickers. The interface is one every `tool` and `tool-catalog` guest already imports, so a component built before this line keeps linking and running - the function is a member the host satisfies whether or not it is called - and a guest that wants it rebuilds. Proven, not asserted: `tests/regressions/407-questionnaire-abi.rs` loads `extensions/tool-legacy`'s committed pre-import component and drives its tool. `wit/CHANGELOG.md` carries the snippet and the reasoning; `lca 0.6.x` ships `abi 0.6`.

**Frozen 2026-10-08 (0.6 line):** after cycle 4, `wit/` + `schemas/`
freeze for the 0.6 line. No WIT addition, removal, rename, or
shape change rides a 0.6 patch; no manifest-schema key is added or
redefined. The next interface change opens the 0.7 line with its own
annotation. The freeze gate is the empty `wit/`+`schemas/` diff
against this cycle's merge plus the per-change discipline this
document already requires (conformance in-commit, changelog entry,
ADR for interface decisions).
**Annotated 2026-10-07 (0.6 train, cycle 3: #172 + #124):** label bump to 0.6 - the train's first real interface break (`ui` world redesign + `ui-dialogs` import). `lca 0.6.x` ships `abi 0.6`; the window is `0.5..=0.6` plus the 1.0 freeze line.
**Annotated 2026-10-07 (0.6 train, cycle 1: #188 + #157):** no label bump.
**Annotated 2026-10-07 (0.6 train, cycle 2a: #189):** still no label bump.
**Annotated 2026-10-07 (0.6 train, cycle 2b: #177):** still no label bump. The unified catalog and provider switching are host behavior over existing shapes (`list-models`, `model-change` with its `provider` field, `login` + a host-side confirmation) - no `wit/`, manifest-schema, or `ABI_VERSION` change. The wire-kit extraction is Rust-internal: no `wit/` file changed, no manifest-schema key added, no `ABI_VERSION` change. Extensions rebuild against the kits (same-line rebuild, the named limitation above), but the interface bytes are untouched. Cycle 1 is WIT-compatible by construction: #188 travels over the existing `login-options`/`login-submit` shape (the custom preset is extension data, not interface), and #157's manifest `[login]` table is an optional additive key (old manifests parse on new hosts; new manifests parse on old hosts, which ignore it). The train takes a new line only if a later cycle breaks interface.

## Compatibility reads

Three shims exist so a guest built against an earlier `@0.7.0` keeps working after
the line grew a typed field. They are listed here rather than in three separate
annotations because their whole risk is that nobody remembers one of them: each is
a **read** the host keeps for one minor version, each has a typed field that wins
when both arrive, and each has a source-scan row that makes its removal
condition checkable rather than hopeful.

| Shim | Reads | Typed path that wins | Remove when | The scan |
|---|---|---|---|---|
| `vendor-event("truncated", "")` | a provider's cut, before `stream-event.truncated` existed | `stream-event.truncated` | no in-tree guest emits the kind | `tests/regressions/581-typed-truncated-event.rs` |
| `THINKING_SIGNATURE_EXTRA` | a thinking run's replay signature, before `content-block.reasoning` carried it | `content-block.reasoning(reasoning-block)` | no in-tree guest names the key | `tests/regressions/352-typed-reasoning-block.rs` |
| `output-schema` in a spec's extras | a tool's structured-result schema, before `schema.output-schema` existed | `schema.output-schema` / `tool-spec.output-schema` | no in-tree guest writes the key | `tests/regressions/353-declared-output-schema.rs` |

The first two also keep a **write** for the same window (the host still emits the
old shape beside the typed one); the third does not - the extras key is read-only
input, and nothing in the host ever wrote it, so a guest that never adopts the
typed field keeps the old behaviour exactly. A shim whose scan finds a user is a
shim that stays, and the annotation that added it says so.

## What breaks and what does not

The Component Model canonical ABI decides most of this, not taste. The following table is the working rule.

| Change | Effect |
|---|---|
| Add a new world to the package | Additive |
| Add a new function to an existing world | Breaking for that world (see the optional-export rule) |
| Remove or rename an exported function | Breaking |
| Add a case to an existing variant | Breaking |
| Add a field to an existing record | Breaking |
| Change a parameter or return type | Breaking |
| Add a new host import interface | Additive |
| Add a function to an existing host import interface | Additive |
| Remove a host import function | Breaking |
| Add a value to a string-typed vocabulary validated by the host | Additive |
| Add a value to a WIT enum | Breaking |
| Change documentation or comments | Patch |

Two rows deserve attention because they drive design.

Adding a case to a variant is breaking. This is why the provider event stream carries `vendor-event` and the widget tree reserves an extension point. Both exist so that new concepts travel through an existing case instead of forcing a major version. Any new variant in the ABI should include a similar case before the freeze.

Adding a value to a host-validated string vocabulary is additive. This is why filesystem scope names are strings rather than a WIT enum. New scopes ship in a patch release. This pattern is preferred for any vocabulary expected to grow.

Adding a function to a world is breaking because a component that does not export it fails to satisfy the world. Two shapes exist for growing a world's surface. A function every implementor exports unconditionally, returning a defined not-supported result where it does not apply, is the optional-export pattern that `login`, `logout`, and `usage` use on the `provider` world; such a function can only be added before the freeze, and after 1.0 adding one is an ordinary breaking change. A function a component may omit entirely must live in a separate world that an extension opts into by declaring it in the manifest.

Record growth has its own rule. Records that cross the ABI boundary, messages, usage, tool calls, and tool results, carry a reserved `extras` map of string pairs. New, non-structural data rides in `extras` in a minor or patch release; anything that changes a record's shape remains breaking. The freeze gate checks that every ABI-crossing record has `extras`.

## Support window

The host loads extensions built against the current ABI minor version and the one immediately before it.

**Named limitation during the 0.2 window (accepted 2026-09-25).** Because 0.2 is a single in-place line, the window cannot distinguish a 0.2 build from an earlier 0.2 build: both declare `abi = "0.2"` and both load. The current-plus-previous guarantee therefore protects cross-line moves (0.1 → 0.2), not same-line changes inside 0.2. NFR-19's test keeps running and still checks the cross-line window; for 0.2.x it guarantees less than it did across 0.1 → 0.2. This is accepted knowingly — there is no third-party ecosystem yet, so no installed extension can be whiplashed by a same-line change it cannot see. **Amended 2026-09-27:** with the label tracking the product minor (ADR-0028's second annotation), this limitation **shrinks to inside one train**. Across trains (0.3 → 0.4) the window distinguishes again and a stale extension fails legibly; inside a train, same-line builds stay indistinguishable, accepted as before.

**The `serve-http` world in the 0.6 window (recorded 2026-10-22, gh #363).** A new world, `serve-http`, with one export (`handler`) and one import already present in every world (`log`). This is the first world whose capability is a **grant on an export** rather than on an import: the host owns the listener and calls in, so there is nothing for a guest to reach around and no new host interface for the sandbox to carry. `wit/world-serve-http.wit` is new; no existing WIT file changed, so a component built against an earlier 0.6 world set keeps loading unchanged (verified by `tool-legacy`'s committed component, the same additivity proof #302 used). The manifest gained `[capabilities.serve-http]`; a manifest without it parses on a new host. In-place window change under ADR-0028, no label bump: `lca 0.6.x` still ships `abi 0.6`.

**The `env` capability in the 0.6 window (recorded 2026-10-22, gh #170).** The manifest schema gained `capabilities.env`, a list of exact environment-variable names the host forwards into a sandboxed component's `WasiCtx` at instantiation. **No `wit/` file changed and no import was added**: the grant is enforced when the store is built, and `wasi:cli/environment` already answers `NotPresent` for anything the context does not hold (ADR-0048 argues why a bespoke `lca:host/env` import would be strictly worse). Additive for old artifacts in both directions — a manifest without the key parses on a new host, and an extension that never reads the environment is unaffected — so no label bump: in-place window change, `lca 0.6.x` still ships `abi 0.6`. The 2026-10-08 "frozen" note above is superseded in practice by this line's own record: #302 (a `wit/` change), #289, and now #170 have all landed inside 0.6 under ADR-0028's in-place rule, each with its own annotation and its conformance in the same change.

**The `tool` world's `net` import in the 0.6 window (recorded 2026-10-22, gh #302).** `wit/world-tool.wit` gained `import lca:host/net@0.6.0`, so a tool-world guest can reach the network — which is what lets `webfetch` work in WASM mode instead of deferring to the native half. This is a breaking change *to the contract* (a component rebuilt against the new `wit/` must map the interface; thirteen tool-world crates gained the one `with:` line) and **additive for old artifacts**, because the host satisfies an import whether the guest calls it or not — the rule established for `tools` in gh #77. That is the claim "additive" makes, so it is proven rather than asserted: `tests/regressions/302-*.rs` loads `tool-legacy`'s committed component, built against a tool world with no network at all. No label bump: in-place window change, `lca 0.6.x` still ships `abi 0.6`. The registration rule the host already had for `provider` (`declares_provider`) now also decides consent: a `net` request from the `tool` world asks for an ungranted host, every other world keeps the plain deny.

**Reasoning-signature transport in the 0.6 window (recorded 2026-10-17, gh #289).** The `content-block` variant has no `reasoning` case, so a thinking run's replay signature crosses the ABI in a message's reserved `extras` map under `thinking-signature` (`lca_protocol::THINKING_SIGNATURE_EXTRA`), and the guest rebuilds the `Reasoning` block from it. That is the signature transport for the whole 0.6 line; the host writes the key alongside and 0.6 guests that reconstruct from it keep working for the length of this window. The typed `reasoning` case is a 0.7 breaking addition (#352 on the #123/#149/#354/#284/#302/#353 train) — until it lands, guests read the extras key, and after it lands the host keeps *writing* the key (0.6-guest compat) while converted guests stop *reading* it. The extras-key path is pinned in-tree rather than assumed: the host's write and verbatim-forwarding ends by `lca-ext-host`'s `reasoning_bridge_tests`, and the guest's reconstruction and its absent-signature rule by the antigravity extension's rows. Live-verified 2026-10-17: `gemini-3.8-flash` tool turns complete and follow-ups answer over this bridge.

This gives an author one minor cycle to rebuild and publish. It gives a user a host upgrade that does not silently disable half their extensions.

An extension targeting an older version than the window allows is refused at load time. The host disables it for the session, reports on a best-effort non-blocking check whether a compatible version exists in the registry, names the command that fixes it, and continues. A stale extension does not stop the agent from starting.

The window is tested, not assumed. The pipeline builds the conformance extension against the previous ABI minor version and asserts that the current host loads it and passes the suite.

## Deprecation

A function or type that will be removed in the next major version is marked deprecated in the WIT comments and in the ABI changelog when the decision is made, not when the removal happens.

A deprecated item keeps working for the whole of the current major version. It is removed only at a major boundary.

The changelog entry for a deprecation names the replacement. A deprecation with no replacement is a design problem, not a documentation task.

## The changelog

The ABI has its own changelog, separate from the agent's. It lives at `wit/CHANGELOG.md` and is written for extension authors.

Each entry names the version, the date, and every change grouped as added, deprecated, removed, or fixed. Each change says whether it is breaking and what an author has to do. An entry with no migration note for a breaking change is incomplete.

The changelog is updated in the same pull request as the WIT change. A separate documentation pass loses the reasoning.

## Making a change

A change to the ABI needs, in one pull request: the WIT edit, the regenerated bindings, a changelog entry, an update to the conformance extension covering the new or changed surface, an update to the manifest schema if the manifest is affected, and a version bump following the table above. **During the ADR-0028 window there is no version bump per change:** the live train is a single in-place line, and the changelog's running development section is the record. The rest of the list still applies to every change.

An ABI change also needs an ADR when it changes a design decision rather than filling in an agreed shape. Adding a capability is an ADR. Adding a field to a capability that an ADR already described is not.

The reviewer checks one thing above the rest: whether the change is breaking under the table, and — outside the window — whether the version bump matches. A breaking change with a minor bump is the failure mode that costs the most later. Inside the window the reviewer instead checks that the conformance update and the changelog entry landed in the same change.

## Host version reporting

`lca --version` prints the agent version, the ABI version, and the build target. An author debugging a load failure needs all three in one line.

The host exposes the same information to extensions through the always-granted log interface context, so an extension can record what it is running against.

## Freezing at 1.0

> **Amended 2026-09-25 (ADR-0028):** the freeze described in this section was
> executed on 2026-09-23 and **reopened** two days later for a development
> window. The manifest line moved to 0.2 with the first window change;
> the post-freeze rules below describe the *final* freeze, which happens when
> ADR-0028's criteria are met — the owner judging the ABI mature after the
> planned feature work. Everything in this section remains the target state;
> only its timing moved. When the freeze returns it is a snapshot-and-relabel
> of the final 0.2: 1.0 differs from 0.2 in no interface bytes, and 0.2 keeps
> loading on the 1.0 host as the boundary amnesty (as 0.1 did at the
> 2026-09-23 freeze). The post-freeze rules below need no re-labelling; they
> become true again as written.

Phase 8 freezes the ABI at 1.0 (executed 2026-09-23: the WIT package and the `lca:host` imports both carry `@1.0.0`, `lca-ext-abi::ABI_VERSION` reads `1.0`, every first-party manifest declares `abi = "1.0"`, and `wit/CHANGELOG.md` opens with the freeze entry). After the freeze, no breaking change ships without a 2.0, and a 2.0 is a serious undertaking that needs its own plan for dual-loading or migration.

One amnesty comes with the bump: the line that was current at the freeze, 0.1, keeps loading on a 1.0 host. The window accepts it alongside the current line and the previous minor, so an extension published the week before the freeze does not die to a version change that altered no bytes. Nothing older than that line loads, and nothing about it applies to a future major.

Everything that should be a variant case, an extension point, or a string vocabulary rather than an enum has to be settled before the freeze. The conformance extension has to cover every surface. These are the two gates on the freeze, and neither is a matter of judgment at the time: they are checked.

The known punch list going into Phase 8, each already decided and awaiting implementation rather than still open: the `provider` world gains `login`, `logout`, and `usage` as defined optional exports, per ADR-0012. Two new worlds, `compaction` and `context-transform`, join the five already specified, per ADR-0015. The `completion` capability, and the `net-local` and `pty` capabilities, join the catalog, per ADR-0015, ADR-0011, and ADR-0016 respectively. The `usage` event also gains `cost`, every ABI-crossing record gains `extras`, the widget vocabulary gains `image`, and the hook points are fixed at `pre-turn`, `pre-tool-use`, `post-tool-use`, `post-turn-end`, `attention-required`, and `session-close`. None of these are open questions; they are scoped work items the freeze gate checks for completeness, not decisions the freeze itself needs to make.

## Pre-1.0 reality

**This is the active regime during the ADR-0028 development window.**

Before 1.0, minor versions break. The support window still applies, so 0.5 loads 0.4 extensions, but an author should expect to rebuild each cycle.

During the ADR-0028 window, the live train (`0.7` at this release) is a single **in-place** line: breaking changes land inside it without a minor bump, and the changelog's running development section is the record of what changed. An author should expect to rebuild after a same-line change, but the host cannot tell an early train build from a late one (the named limitation above). The registry tag for this line is `abi-0.7`; a rebuild is a new push under the same tag until the line moves.

Authors publishing during 0.x should track the changelog and push a rebuilt artifact within one cycle of each minor release. The ABI line tag in the registry makes this mechanical: a rebuild is a new push under a new `abi-0.N` tag.

## The unstable line is not an ABI channel

An unstable build carries the ABI of the commit it was built from: `lca 0.7.0.b<sha7>` prints `abi 0.7` - the product version and the ABI line are separate numbers, and the `.b<sha7>` bake only decorates the first of them (ADR-0043). Installing the unstable line therefore moves a host to a *snapshot of the current train*, never to a new interface line: two unstable builds of the same train are as interchangeable to the extension host as two stable builds of that train, and just as indistinguishable inside it — the named limitation above applies to them the same way. An author testing against unstable is testing a moment on the same line they already target.
