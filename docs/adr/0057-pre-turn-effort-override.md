# 0057. The pre-turn hook answers one turn's reasoning effort

Status: accepted (2026-12-05). Gh #198 (the feature), gh #634 (the lie it exposed).

## Context

`hook-pre-turn` was `on-pre-turn: func()`: no payload in, nothing out. Six hook
points existed and only the pre-tool one carried a verdict, which the docs stated
plainly — and then `extensions/ultrathink` declared `worlds = ["hooks"]` and shipped
a hook body that did nothing, because the seam it needed did not exist. Its own
comment called it a `SEAM (gh #198, needs #45)`; the manifest called it a feature.

Two things were wrong at once. The extension was a registered no-op — a lie a user
cannot see, and one the owner's #634 matrix names outright. And the reason it could
not work was structural: a hook that cannot see the turn cannot decide anything
about it, so "observe-only" was not a conservative choice, it was the only possible
one.

The related decision that matters here is ADR-0013/0038's: the *session's* thinking
level is front-end state (`/thinking`, `[thinking.budgets]`, the model's allowed
set), and changing it busts prompt-cache affinity on several providers. So the
feature is a **per-turn** override, never a write to the session.

## Decision

**`on-pre-turn(prompt) -> option<string>`.** The prompt is the turn's own text
(empty for a turn with no prose). The return is the reasoning effort that turn runs
at, named with the `thinking` vocabulary (`minimal`…`max`, `off`); `none` keeps the
session's level, which is what every observer returns and what the trait's default
body answers.

The host applies it in one place — the request builder — and nowhere else:

- the override rides `reasoning-effort` on **that turn's** request and is never
  written to `AgentConfig` or the session log, so the next turn asks for exactly
  what it asked for before;
- its token budget is re-derived from the same `[thinking.budgets]` map the front
  end resolved, because carrying the session level's budget would cap the boosted
  level at the one it replaced (`lca-core` does not depend on `lca-config`, so the
  map arrives as a resolver closure — the shape `completion_backend` already uses);
- an unrecognised name is **dropped and reported** as an `ignored-override`
  extension event, never forwarded to a provider as a nonsense value;
- first answering extension wins, in registration order, the way the pre-tool
  chain's first verdict does.

## Rejected alternatives

- **A `/ultrathink` command that sets the session level.** No command effect can
  express it, and it contradicts the feature: the session default must not move.
- **A `context-transform` that appends "think harder".** It changes the model's
  words, not its effort, and it would be a per-turn cache-visible tail injection
  pretending to be a configuration change.
- **A typed `reasoning-effort` enum in WIT.** The vocabulary already crosses as a
  string in `thinking-level-change` and the manifest, and a new enum would be a new
  closed vocabulary to version (ADR-0054's list) for one field the host validates
  anyway.
- **Removing `ultrathink`.** Sanctioned by the brief and cheaper, but it deletes a
  documented, pinned feature because its seam was missing rather than because it was
  wrong; the seam is small, and the feature is exactly what the hook point is for.

## What changes

`wit/world-hooks.wit` (the record above), `lca_ext_abi::ExtensionDispatch`
(defaulted, so an observer needs no body), the host's pre-turn path (its own
`pre_turn_work` rather than another arm of the observer), `lca-core`'s registry and
request builder, and `extensions/ultrathink`. `extensions/ultrathink`'s manifest
drops the `status-line` region it claimed and never drew: the boosted turn has no
visual cue, which is stated in its crate doc rather than promised — a `ui` render
half is a separate change.

Rows: `the_pre_turn_hook_answers_the_level_this_turn_runs_at` (the extension's own
answer), `a_pre_turn_override_reaches_only_that_turns_request` (the request's extras
and the per-turn budget), `an_unknown_override_is_dropped_and_reported`, and the
conformance diff's cross-mode agreement on the observer's `none`.

## Addendum (2026-12-26)

Every extension's `pre-turn` hook now runs; the first non-empty answer still
wins and an empty answer means "no override" (gh #728). The loop used to return
at the first extension that answered a level, which skipped the rest - for some
extensions (the `revert` snapshot) the hook is the only sign that a turn began.
