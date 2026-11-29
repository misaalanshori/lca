# ADR-0051: typed command completions and ordered command effects

- **Status:** Accepted (2026-11-29, inside the open 0.7 line)
- **Supersedes:** the stringly `completion` field and single-shot `run -> effect` of
  `wit/world-command.wit`
- **Issue:** gh #123

## Context

The `command` world let an extension register a slash command with three things
declared as strings or a single return value:

```wit
record spec { name: string, hint: string, completion: string, extras: list<extra-pair> }
variant effect { insert-text(string), submit-prompt(string), show-widget(string), none }
run: func(argument: string) -> effect;
```

Four defects, all structural rather than stylistic:

1. **A typo in `completion` was silently "no completion".** The vocabulary lived in a
   string, and nothing validated it. Worse, the field had **no consumer at all**: the
   editor's argument completions came from a hard-coded list of built-in names, so an
   extension could declare `"file"` and get nothing on every build this tree ever
   shipped. A field nobody reads cannot be wrong loudly.
2. **`list` had nowhere to keep its items.** The natural third value of the string - "complete these
   candidates" - would have had to smuggle the candidates through `extras`, the
   stringly side channel this repo has been removing.
3. **A command could do exactly one thing.** `/deploy` wants to confirm, then send;
   a command that wants to insert a prefix and submit, or switch a session and say
   what happened, cannot say so.
4. **A command could not act on the session at all** - no session switch, no model
   selection - only paint text into a notice.

## Decision

`wit/world-command.wit`, on the open 0.7 line:

```wit
variant completion { none, file, candidates(list<string>) }
record spec { name: string, hint: string, completion: completion, extras: list<extra-pair> }

variant effect {
  insert-text(string),
  submit-prompt(string),
  send-message(string),
  switch-session(string),
  set-model(string),
  show-widget(string),
  confirm(string),
  none,
}
run: func(argument: string) -> list<effect>;
```

and the host runs the returned list **in order**, stopping at the first effect that
cannot proceed.

### The three departures from the issue's sketch, and why

The issue sketched `list` as a completion case, `confirm { prompt, confirmed,
cancelled }` as a recursive effect, and `list<effect>` with no `none`. Each had to
change, and each change makes the interface say the thing more directly:

1. **`candidates`, not `list`.** `list` is a WIT keyword and cannot be a case name
   (the parser rejects it: "expected an identifier or string, found keyword
   `list`"). The case is named for what it carries.
2. **`confirm(string)` as a gate in the plan, not a nested list.** WIT has **no
   recursive types**, not even through `list` ("type `effect` depends on itself").
   The flat form turns out to be better than the sketch: the returned list *is* the
   plan, a confirm is a point the plan stops until it is answered, and "declined →
   stop" is the same rule every other stop uses. It also removes the question of
   which list a nested continuation belongs to, and a confirm inside a confirm is a
   question nobody wants to answer.
3. **`none` stays a member of the list.** As the issue says: a no-op is then "a list
   holding `none`", which states itself, while an empty list is indistinguishable
   from a command that returned nothing by mistake.

Two more decisions the shape forced:

- **`show-tree` is not in this change.** The `ui` world's regions are filled by the
  guest's own `render` export (ADR-0003's pull model), and a command's one-shot
  widget tree has no producer-agnostic slot in that model: displaying it would mean a
  second, push-mode path into a region the design makes pull-only. It is a new case
  on a variant that is already open, so it can land when that path exists; nothing
  here forecloses it.
- **`submit-prompt` submits the editor's buffer; `send-message` delivers its own
  text.** That is the only observable difference the two can have, and it is the one
  the host can honour: `submit-prompt` puts the text in the editor and takes it (the
  composer ends empty), `send-message` never touches the editor, so a draft the user
  was typing is still there.

## Alternatives rejected

- **Keep the string and validate it in the host.** A typo still ships: validation
  turns a silent no-op into a runtime error string the user reads, and the case with
  items still needs a side channel. A variant makes the wrong spelling a build
  failure in the guest's own crate.
- **A second `command-effects` world.** Two worlds for one verb splits the
  registration table, the completion wiring, and the guest's own `wit_bindgen`
  block, and every caller would have to know which world a command came from.
- **Validate `list` items at registration and keep the string for the rest.** Half a
  type: the guest still cannot ask a question or switch a session.

## Consequences

- **Every command guest gains an arm.** Four in-tree guests export the world
  (`conformance`, `formatter`, `handoff`, `llama`), and each rebuilt its bridge and
  its `run` signature; `tests/regressions/123-typed-command-effects.rs` walks every
  bridge source and requires each new case to be mapped, because those modules are
  `wasm32`-only and no host build compiles them.
- **`list<effect>` is a new exhaustiveness obligation** for any third-party guest
  that matches on `effect`: an added case is now a break the compiler reports, which
  is the point of putting it on an open line.
- **The executor has a stop rule and a ceiling.** `submit-prompt`, `send-message` and
  `switch-session` end the plan (a turn is starting, or the session the plan was
  written for is gone); `confirm` parks the rest until answered; a plan longer than
  32 effects stops with a notice, because the plan is guest-authored data and one
  keypress must not paint a thousand lines.
- **`switch-session` and `set-model` reuse the seams that exist** (`SwitchSession`,
  and the `/model` command through the same invoker) rather than opening parallel
  paths to the session and model cells.
- **The completion field finally has a consumer.** The registry's table keeps each
  command's typed completion beside its route (a guest call per keystroke would be a
  round-trip per key), `UiOptions.command_completions` carries it to the interface,
  and the editor builds an argument completion from it: `file` walks the workspace
  through the same file walk the `@` trigger uses, `candidates` filters the spec's
  own list, `none` completes nothing.
- **The committed conformance component was rebuilt** (`wasm-check.sh` proves the
  interface; the behavioural probe in `crates/lca-ext-host/tests/fixture_current.rs`
  ran before and after, and its pins were unchanged - the probe's canonical call is a
  tool call, so the command world's change does not move its digest or fuel).
- **A latent main-screen defect was found and fixed on the way.** `has_overlay` - the
  predicate that decides whether the scrollback renderer anchors an overlay at the
  bottom of the visible area - kept its own list and omitted every modal that
  `compose_modals` paints but `world.modal_active()` does not know about
  (`bug_review`, `switch_confirm`, and now a command's confirm). Those modals owned
  the keyboard and painted nowhere in main-screen mode. It now asks
  `modal_raised_by_fields()`, the same union the painter uses, so a new modal cannot
  miss the anchor again.
