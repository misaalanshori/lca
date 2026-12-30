# Architecture decision records

Version 0.1, 2026-09-20.

This directory holds the decisions that shape LCA. The software requirements and design document states what the system does. These records state why it does it that way, and what was rejected.

## Why these exist separately

A requirements document ages badly when it carries its own reasoning. Someone reads a design choice two years later, disagrees, and has no way to tell whether the alternative was considered and rejected or never considered at all. An ADR answers that question in one page.

A record is never edited to change its decision. When a decision changes, a new record supersedes the old one, and the old one gets a status line pointing at its replacement. The history stays readable.

## Format

Each record has a number, a title, a status, a date, and five sections: context, decision, alternatives considered, consequences, and revisit conditions. The revisit section matters more than it looks. It names the evidence that would overturn the decision, so a future reader knows whether new information counts as new information.

Status is one of: proposed, accepted, superseded by ADR-NNNN, or deprecated.

## Index

| Number | Title | Status | Phase that owns it |
|---|---|---|---|
| 0001 | WebAssembly runtime selection | Proposed | Phase 0 |
| 0002 | Crate decomposition | Accepted | Phase 1 |
| 0003 | Declarative widget tree for extension rendering | Accepted | Phase 6 |
| 0004 | Typed event stream for the provider world | Accepted | Phase 3 |
| 0005 | Named filesystem scopes | Accepted | Phase 2 |
| 0006 | Split permission store | Accepted | Phase 1 |
| 0007 | No out-of-process extension runner | Accepted | Phase 3 |
| 0008 | Build-time composition for extension dependencies | Accepted | After 1.0 |
| 0009 | Extension update path across ABI versions | Accepted | Phase 5 |
| 0010 | Distribution beyond OCI registries | Accepted | Phase 5 |
| 0011 | Local network access as a separate capability | Accepted | Phase 3 |
| 0012 | Provider world gains login, logout, and usage | Accepted | Phase 3 |
| 0013 | Three kinds of pluggability | Accepted | Phase 1 |
| 0014 | Async execution model | Accepted | Phase 1 |
| 0015 | Compaction and context transform as separate worlds | Accepted | Phase 4 |
| 0016 | A pty capability for interactive terminal sessions | Accepted | Phase 2 |
| 0017 | Prompt cache preservation and measurement | Accepted | Phase 3 |
| 0018 | Web-embedded extension hosting through sibling instantiation | Accepted | Phase 7 |
| 0019 | One dispatch trait for both delivery modes | Accepted | Phase 2 |
| 0021 | The credential backend for 1.0 is a file, not a keychain | Accepted | Phase 3 |
| 0022 | Ad hoc `net` grants live in the user grant store | Accepted | Phase 3 |
| 0023 | The OpenAI-compatible provider sends `x-opencode-session` | Accepted | Phase 3 |
| 0024 | The `/model` and `/compact` slots are host-side | Accepted | Phase 4 |
| 0025 | Pin the checked address for `net` connections | Accepted | Phase 3 |
| 0026 | Capability interfaces link in a denied state | Accepted | Post-release review |
| 0027 | Unsigned release artifacts, provenance-attested | Accepted | Post-release review |
| 0028 | The ABI development window — unfrozen now, frozen for good later | Accepted | Post-release review |
| 0029 | Typed image content for provider messages | Accepted | Cycle 2 |
| 0030 | Three bags — extension `resources`, `state`, and `credentials` | Accepted | Cycle 4 planning |
| 0031 | The `provider` world gains a login surface; presets are extension data | Accepted | Cycle 4 planning |
| 0032 | Embedded extensions serve their resources from the binary | Accepted | Cycle 4 planning |
| 0033 | The provider world's login surface | Accepted | Cycle 4 |
| 0034 | Skills handling is a host-side merge | Accepted | Cycle 6 |
| 0035 | `list-models` takes the settings `complete` does | Accepted | Cycle 6 |
| 0036 | Dependencies for the pi TUI port (`lca-tui`) | Accepted | TUI port |
| 0037 | The TUI is ours: two crates and the line-string engine | Accepted | TUI renovation |
| 0038 | Steering: prompts submitted while a turn runs | Accepted | TUI renovation |
| 0039 | Folder trust, rules, and session grants | Accepted | Permission UX |
| 0040 | Install and update through root-hosted one-liner scripts | Accepted | Install cycle |
| 0041 | The `shell` tool's interpreter selection and command transport | Accepted | Real-world driving |
| 0042 | Yolo mode, and the read-only fatigue cut | Accepted | Real-world driving |
| 0043 | The unstable release line | Accepted | Unstable line |
| 0044 | No dynamic CLI flags or shortcuts in the extension ABI | Accepted | Phase-4B |
| 0045 | MCP arrives as an extension bridge, not a host service | Superseded by 0047 | gh #53 phase 1 |
| 0046 | Sessions grow a tree on top of forks, not instead of them | Accepted | gh #37 phase 1 |
| 0047 | MCP is a first-class internal subsystem | Accepted | gh #418 |
| 0048 | A capability-gated environment grant | Accepted | Extensions (gh #170) |
| 0049 | An inbound HTTP capability that the host owns, Mode A only | Accepted | Extensions (gh #363) |
| 0050 | A reasoning block crosses the boundary typed, with its replay signature | Accepted | ABI 0.7 (gh #352) |
| 0051 | Commands declare typed completions and answer with an ordered plan of effects | Accepted | ABI 0.7 (gh #123) |
| 0052 | A command guest reads the session's own turns through the display view | Accepted | ABI 0.7 (gh #354) |
| 0053 | Tools declare their output schema, and the host refuses a payload that disagrees | Accepted | ABI 0.7 (gh #353) |
| 0054 | The closed vocabularies that cross the ABI are enums | Accepted | ABI 0.7 (gh #149) |
| 0055 | The turn's framing is a guard, and a committed stream is not retried | Accepted | gh #621 |
| 0056 | The transcript partitions into indivisible units | Accepted | gh #623 |
| 0057 | The pre-turn hook answers one turn's reasoning effort | Accepted | ABI 0.7 (gh #198, gh #634) |
| 0058 | An MCP server can run behind the extension host | Accepted | ABI 0.7 (gh #645 phase 1) |
| 0059 | Deleting a file uses the fs read-write scope | Accepted | ABI 0.7 (gh #223) |
| 0060 | A sandboxed JavaScript runtime as an extension (`js-host`) | Proposed | Extensions (gh #192) |
| 0061 | The web build runs one agent thread that waits in one place | Proposed | Web target (gh #681) |
| 0062 | A `browse` capability: approve a page, not each of its files | Accepted | Permissions (gh #771) |
| 0063 | Allow all public sites with one answer | Accepted | Permissions (gh #777) |

ADR-0001 is proposed rather than accepted because Phase 0 measures the numbers that justify it. Every other record can be accepted on reasoning alone.

## Writing a new record

Copy the structure from any existing record. Keep it to one page. A record that needs more than a page is usually two decisions.

A pull request that changes an interface, a dependency with weight, a storage format, or a trust boundary needs a record. A pull request that implements an existing decision does not.
