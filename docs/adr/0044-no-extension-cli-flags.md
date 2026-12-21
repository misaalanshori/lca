# ADR-0044: No dynamic CLI flags or shortcuts in the extension ABI

Status: accepted.

Date: 2026-10-09.

## Context

Pi extensions shape the command line and the keyboard at runtime:
`registerFlag` adds a long-form option (`pi --plan` from a plan-mode
extension, boolean or string with a default), and `registerShortcut`
binds a key to a handler with a description (gh #79, PG-027/PG-054).
LCA's CLI is static clap parsed before anything loads
(`crates/lca-cli/src/cli_args.rs`), and its keymap is a static table
with user overrides (`lca-config/src/keys.rs`). The 0.6 freeze holds:
no `wit/` or `schemas/` change on this line. The question is whether
an extension should be able to add flags and shortcuts anyway — and
if not, where those needs go.

## Decision

**Extensions get neither dynamic flags nor dynamic shortcuts.**
Per-extension knobs are typed config keys; per-extension actions are
slash commands (the `command` world, shipped) and, when it lands,
`lca <ext>` delegation (gh #171, deferred to 0.7). Keybindings stay
a user-owned static map: extensions cannot add keys.

## Alternatives considered

Manifest-declared flags parsed before clap. Rejected: every
installed extension would change `--help`, shell completions, and
error text, so the CLI surface stops being deterministic; and the
manifest schema is frozen, so the declaration has nowhere to live
until 0.7 — at which point the objections below still hold.

Full dynamic registration (pi's shape). Rejected twice over. Flags:
registration must run before parsing, which inverts startup order
(load extensions, then parse, then run) and buys a whole failure
class (an extension that fails to load breaks flag parsing for
unrelated commands). Shortcuts: two extensions claiming one key
needs arbitration UI that does not exist; silent last-wins or
first-wins both lie to the user.

Deferring the call to 0.7. Rejected: the objections are structural,
not scheduling. A new ABI line does not make `--help`
deterministic.

## Consequences

PG-027/PG-054 close as a settled divergence, recorded in
`docs/pi-parity.md`: a parity case demanding an extension flag is a
wrong case. `docs/extension-authoring.md` points flag-shaped needs
at config keys (typed, documented, `/settings`-visible, file > env >
flag precedence through the settings ladder). Nothing is
implemented beyond those two doc rows: no WIT, no schema, no clap
change. An extension that needs flag-shaped input today asks for a
config key through the normal settings process.

## Revisit conditions

Two pieces of evidence together overturn this: `lca <ext>`
delegation ships (gh #171), AND a concrete extension demonstrates a
need that config keys plus delegation cannot express (a flag that
changes startup behavior before config loads, with the extension
named). Either alone does not. A revisit is a new ADR; this one is
never edited.

## Annotated 2026-12-21: the completions decision (gh #171 slice 3)

This ADR's promise stands: `lca --help`, shell completions, and startup order
never depend on what is installed. The `lca <extension>.<command>` delegation
that landed in 0.7 is a pre-clap split of an **already typed** namespaced verb,
not a flag or a help-table addition, so it did not reopen the decision.

The completions question is now settled the same way:

- **No generated static shell completions for extension verbs.** A completion
  script is installed once and must not be regenerated whenever an extension
  is added or removed; embedding installed verb names in it would make the
  script depend on installed state, which is the thing this ADR forbids.
- **`lca --help` stays static.** It never lists extension verbs. Per-verb
  help exists (gh #171 slice 3) only for a `cli` verb whose guest exports the
  optional `lca:ext/cli-spec` interface: `lca <verb> --help`/`-h` as the sole
  word after the verb prints that spec's usage/hint/description without
  running the guest. It is a runtime lookup reached only after the user has
  already typed the verb, so the static help output is untouched.
- **A runtime completion query is the named future route.** A hidden
  `lca __complete <line>`-style subcommand that reads the same registry table
  (and the `command-spec` completion metadata already used by the TUI editor)
  could answer both verb and argument completion. It would need: an opt-in
  shell snippet that calls it instead of embedding names; a host entry point
  that assembles the registry only when the shell asks (keeping built-ins at
  zero registry cost); and a stable, cheap output contract for verb/hint rows.
  It is not implemented in this slice.

Nothing here permits dynamic flags or shortcuts: the revisit conditions above
are unchanged.

## Annotated 2026-12-21: the runtime completion query implemented (gh #171 slice 4)

The named route above is now implemented as the hidden subcommand
`lca __complete <words...>`. The ADR's promise is unchanged: `lca --help` and
`lca --version` stay static and list no extension verbs, and no generated
completion file embeds installed names. The shell snippet opt-in calls the
hidden query at completion time instead.

**Contract.** The words after `__complete` are the words typed after `lca`
(the last is the current partial token; an earlier word is the resolved verb
context; a trailing empty word means "start of the next argument"). Output is
one candidate per line on stdout, sorted and deduplicated, with exit 0 even
when there are none; diagnostics are stderr-only. A partial first word yields
registered extension verbs (command-world, `cli`-only from `cli-spec`, and
provider identity exports; native bare built-in-slot names are excluded
because they are not CLI verbs). Built-in subcommand names are static clap
data and are not emitted by the query; built-in flags/options are out of this
slice. For a known verb, the second word onward uses its
`command-spec.completion`: `candidates(list)` filters by prefix, `file` prints
nothing (the shell falls back to filenames), and `none` or a `cli`-only verb
prints nothing. The query reads the same registry table the shell verb route
uses, assembles the registry only in this path, and never runs a guest
command (`invoke_command`/`run_cli` are not called).

Static generated completion files remain declined for the reason above.
