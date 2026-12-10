# The interface: the contracts the code pins

The design record is ADR-0036 (the engine port), ADR-0037 (why the interface is
ours) and ADR-0038 (steering); the keys a reader presses are in
[`terminal-setup.md`](terminal-setup.md). This page is the third thing: the
*behavioural* rules the interface guarantees, each of which is enforced by a
function and pinned by rows. When one of them changes, this page changes with it.

## One overlay order, and one stack

Every overlay is named once, bottom first, in `crates/lca-ui/src/overlays.rs`
(`OVERLAYS`), and everything derives from it: which surface is on top
(`Chat::top_overlay`), which `Layer` rung it belongs to (`OverlayKind::layer`),
and what a tab switch dismisses (`overlay_registry::close_tab_overlays`, which
runs each surface's own canceller rather than clearing a field).

**The storage is one stack.** `crates/lca-ui/src/overlay_stack.rs` holds
`OverlayStack` - a `BTreeMap<OverlayKind, Overlay>` on `UiState` - whose entries
are one enum carrying each surface's own state, keyed by the table's kind. Three
consequences are properties of the type rather than of a convention:

- **a surface exists at most once.** A kind occupies one slot; `push`ing a
  second of the same kind replaces the first and hands the displaced payload
  back (so a caller holding a responder can answer it instead of dropping it);
- **the order is the table's, by construction.** `OverlayKind`'s `Ord` reads
  `OVERLAYS`' positions, so `top()` is the highest occupied kind and no consumer
  re-derives a comparison; a `BTreeMap` of it is ordered the moment it exists;
- **"anything open" is `!is_empty()`, and the surface below is a question.**
  `permission` over `secret` closes back to `secret`, not to a stale answer.

`Search` (a readout over the transcript with its own match corpus) and `Panel` (a
composited layer that owns no keyboard) are kinds in the table but **not** stack
entries: a readout is not a question and a panel is not a surface. The close
cleanup stays in `overlays::dismiss`, which takes the payload out of the stack and
runs that surface's handler - the stack itself knows nothing about cancelling an
OAuth listener or answering a permission worker.

Two consequences are worth stating because they used to be false:

- **The permission question is the top surface.** It is the only one that can
  *run* something (`Decision::Once`), so nothing - not a picker, not a login
  step, not the masked secret prompt - may hide it or take its keys. Paint and
  keys both reach it first.
- **Paint and keys agree.** A surface that is painted is the surface that
  receives the next key. A picker with a modal above it paints nothing and takes
  nothing.

A modal **consumes the pointer**: a click, a right-click (a paste) or a wheel
event lands on the question or is dropped. A picker is hit-tested instead - a
click on an item row acts on that row (it selects before it confirms), a click on
the box's chrome is swallowed, and a click outside the box is a deliberate
dismiss. The five panel-shaped surfaces (`/ext`, the `/extensions` hub, the
stepped wizard, install consent, the `/mcp` manager) follow the same rule; two of
them are forms, so their whole box is chrome and the keys are the interface.

## Startup: trust is answered before anything opens

A folder that needs a trust decision gets one question, and the launch waits for
it. `Chat` carries a `StartupGate`: `AwaitingTrust { then }` holds the question
and everything the launch asked for, and `Ready` is the ordinary case. While the
gate is waiting:

- **nothing else can open.** `-r`'s session picker, a `/resume`, and a positional
  prompt are queued behind the answer rather than raised or run; a deferred resume
  opens when the answer is "yes";
- **`Enter` authorises nothing.** The startup prompt opens on *do not trust (this
  session only)*, because it appears unbidden and the key a reader presses to get
  past a prompt must not make a security decision. `/trust`, typed on purpose,
  still opens on the trusting row;
- **`Escape` is an answer**, not a dismissal - the same non-trusting row. A
  question that could be closed unanswered would leave the launch holding it,
  with every key behind it dead.

Answering "do not trust" leaves a deferred resume **closed**, and says why: the
session list belongs to the folder the answer just refused. `/trust` and `-r`
again are the two ways forward, and the notice names both. A positional prompt is
not held to the same rule - it is the user's own words, and an untrusted folder
is a normal way to work.

## The auto-approve countdown (FR-UI-18)

A permission prompt carries a 30-second countdown so a wedged prompt cannot
strand a turn. Its rules:

- **It runs only while the question is the visible top surface.** The countdown
  is a *remaining duration*, not a wall-clock deadline, and a tick charges time
  only when the prompt is on top. A prompt that is not on screen spends nothing
  and resumes where it stopped; this is why it is safe to have one open while
  something else is happening.
- **A handoff pauses it.** `$EDITOR`, an interactive `!cmd` and a suspend hand the
  terminal away and block the loop; the first tick after they return charges a
  single loop step rather than the time the child owned the terminal, so the
  countdown does not expire the moment a reader comes back.
- **Any key cancels it.** The question stays, and so does the worker waiting for
  an answer.
- **Expiry approves once, and says so.** The answer is `Decision::AutoOnce`, which
  the worker records as `auto_once` in the session log - never as a human `once` -
  and the transcript prints *"no answer in 30s - this action was auto-approved
  once; nothing was clicked, and the session log records it as an automatic
  approval, not a decision you made"*. An approval nobody gave must never read
  like one somebody gave.

## Handing the terminal to a child

`$EDITOR` (`Ctrl+X Ctrl+E`), an interactive `!cmd` and `Ctrl+Z` all give the
terminal to another process. The handoff is a **state on the renderer**
(`TerminalOwnership::{Ours, HandedOff}`), and the function that performs it hands
back a guard whose `Drop` is the restore - so a child that exits zero, one that
exits non-zero or fails to spawn, and a panic inside the child's wait all come
back to a working terminal, because unwinding runs `Drop` too.

- **Away:** the caret is shown (`?7h?25h` - the frame parks it hidden, and a child
  that draws its own caret is unusable otherwise), mouse and focus reports are
  released, and the main screen **parks below its last painted row** so the child
  starts past the frame rather than on the caret's row inside it. The alt screen
  leaves with its own sequence and restores the scrollback.
- **The bookkeeping is invalidated, not restored.** Row indices measured against
  our last frame mean nothing after a child has written to that screen, so the
  next frame is a fresh append instead of a relative cursor move. Restoring them
  is the bug - it paints over the child's output.
- **Back:** the main screen repaints from scratch below whatever the child left;
  the alt screen re-enters and recaptures the mouse. An in-flight pointer gesture
  (a scrollbar drag, a hover, a tooltip) is dropped: the release event that would
  have ended it is never coming.
- **The transcript says so**: "handed the terminal to `$EDITOR`; restored", and for
  an interactive `!cmd` "handed the terminal to an interactive command; restored".
  A user whose screen came back mangled needs the name of the program that did it,
  and this is the only place that knows it.

**The second caller is `!cmd` (gh #407).** `HandoffKind::InteractiveCommand` runs a
program the detector names (`!vim`, `!git add -p`, `!… | less`) or the user forces
with `!i`, and it uses *this* guard rather than a second implementation. Two things
are its own: the card opened before the spawn (`bash <cmd>`, collapsed, finished with
the child's exit code and the time it held the terminal - its output went to the
screen, so the card has no output rows), and the fact that a streamed run which wrote
nothing and failed gets a one-line hint naming `!i` (the uncertain case, decided by
evidence after the run rather than by a guess before it). The away/back bytes are
shared with `$EDITOR` and are pinned once, by the rows in this section.

## Login: one generation, one surface (gh #637)

A `/login` step may finish long after the user moved on - an OAuth submit waits
out a browser callback, a provider's identity `login` polls, a discovery asks
every installed provider. Two rules keep a finished step from answering a live
one.

- **Every writer carries a generation.** `/login` discovery, a `Step::Submit`'s
  blocking half, a provider's identity `login`, `/usage` and `/logout`, and
  `/model`'s endpoint consent all run through `PendingStep`: they claim a ticket,
  and the answer lands only if that ticket is still the newest. A cancel (Escape)
  supersedes the ticket **and** clears a step that already landed but was not
  polled yet, so a cancelled attempt can neither pop its modal nor its error over
  what the user opened since. There is no `login_cancelled` latch to reset: the
  interface already says "login cancelled" itself when Escape is pressed, and a
  latch could only misreport a later attempt's result. A work closure's own side
  effect (the endpoint consent's discovered model rows) is gated by the same
  ticket.
- **A step applies to the surface that owns it.** `apply_login_next` closes every
  login surface (`login_waiting`, `secret`, `picker`, `grant`,
  `switch_confirm`) before the new step opens its own, so a step can neither land
  on a picker from another attempt nor stack a grant over the flow that asked for
  it. A step that **ends** the flow (`Message`) also drops the copy target and
  spills the trail to the transcript; a step that **continues** it keeps the
  trail (the multi-field journey and the manual-callback field are continuations,
  not endings). A continuation closes surfaces at the state level rather than
  through `overlays::dismiss`, because the host flow is not being cancelled - the
  manual-callback field supersedes the waiting screen while the OAuth wait is
  still live. A user-driven end (Escape, a tab switch) goes through the
  dispatcher, which runs `cancel_login` and `end_login`.

One consequence of the generation rule: two login-family commands cannot both
answer. `/usage` issued before `/login` is dropped when the picker opens, and
`/login`'s wait is never answered by an earlier attempt's command.

## `/reload`: the value every consumer reads (gh #637)

**A reload before the session's first record is a reload of a *pending* session**
(gh #122): the session has an id from the moment the interface opens and no log
until the first record, and `/reload` binds its id - it never reads or writes that
log, so there is nothing to "not exist yet". It reports success, and it creates no
session: a reload that materialized one would hand the reader an empty entry in
their resume list. `a_reload_before_the_first_record_writes_no_session` is the row.

`/reload` re-runs discovery without restarting (gh #130). It rebuilds the
registry, the agent config, the compaction backend, the keybindings and the theme
list - and the compaction backend has **one owner**,
`lca_core::ext_provider::BackendSlot`. The engine's `completion` import reads the
slot at call time, the turn's nested-completion backend is the same slot, and
every consumer that moves the backend (`/model`, a provider switch, a login's
model refresh, `/reload`'s own budget derivation) reads it through that owner.
A reload **replaces the value**, so it reaches an engine a running turn still
holds; it never leaves a second `Arc` for a consumer to keep moving. Before this,
a reload wired the fresh backend into the reloaded `CompactionDefault` while the
interface kept the startup one, and every later `/model` moved the dead copy -
the summary stayed on the pre-reload model and token budget forever. The
receipt is `crates/lca-cli/tests/e2e_reload_backend_637.rs`: `/reload`, then
`/model`, then `/compact`, asserting the summarization request carries the new
model.

## Tabs: what a tab owns (gh #635)

A tab owns its conversation. `SessionTab` carries the tab's identity and what
must survive a park - its session id and title, the unsent composer **draft**,
the scroll restore point, and its running/unread markers - and, while a turn is
writing into it, one `TabState`: the transcript, the steering queue, the
separator, the turn-status line, the context-use figure, the generation meter,
both usage totals, and the "error already painted" flag. `Chat` owns the tab
list, the active index, and the chrome that is genuinely global (theme,
keybindings, the one editor widget, the footer's static fields, the overlay
stack, the startup gate); the visible tab's `TabState` is `Chat`'s own live
state, reached as `chat.transcript` / `self.pending` through `Deref`.

**Why `with_tab_state` exists, and what it is now.** One editor and one key
vocabulary mean three hundred call sites reach for the live tab's fields
directly; that is the property the swap exists for. A background operation (a
drain, a routed turn event, a command that names its tab) runs `f` with the
*owner's* `TabState` swapped in and `live_tab` naming it, so the operation
attributes itself without a parameter to forget - and the reader's screen is
byte-identical afterwards. Since the decomposition the swap is one `mem::swap`
of one value in each direction: adding a per-tab field is an edit to `TabState`
and its `Default`, and reaches every site that reads it with no second
declaration on `Chat` and no swap list to extend. What stays off the tab is
deliberate: a parked `TabState` is dropped when its turn settles (the
transcript is the log's, and a switch replays it), the draft may not be, and
the scroll restore is a one-shot *request* to the next frame rather than state
that should travel.

## Pasting: three tiers, and the thresholds (gh #403 gap 3)

A paste is classified by **size**, and the tier decides what the composer holds.
The numbers are pi's (`packages/tui/src/components/editor.ts:1276-1301`): a paste
past **10 lines or 1000 characters** is a chip; anything smaller is text.

| Tier | What counts | The composer shows | What a submit sends |
|---|---|---|---|
| short | up to 10 lines **and** up to 1000 characters | the text itself, on its own lines | the text, byte for byte |
| large | **more than** 10 lines, **or** more than 1000 characters | `[paste #1 +12 lines]` (or `[paste #1 1234 chars]` for one long line) | the payload, expanded |

**Why two counts and not one byte threshold.** The two shapes are different
problems: 200 short lines is a *block* the reader cannot see all of, and one 40 KB
line is a *width* the buffer must not carry. A byte count alone either chips a
1,200-character paragraph that would have been fine to edit in place, or lets 200
lines in because they are short. 10 lines is pi's number and it matches what fits a
10-row viewport; 1000 characters is roughly where a single line stops being
editable in a composer of normal width. Both are `>`, not `>=`: exactly ten lines
and exactly 1000 characters are still text.

**The chip is a display, not a truncation.** The payload waits in the editor's
registry and is expanded on submit, so what the model receives is the bytes that
were pasted — the buffer is short, the message is not. Editing the buffer past a
chip drops it (the text wins; a payload the user edited past would ship bytes they
never saw), and undo/recall carry the payload with the marker, so a recalled prompt
expands to the same bytes.

**Every route to the composer is classified the same way**: a terminal bracketed
paste, the paste key / right-click (`lca-ui`'s clipboard read), and a command that
inserts text. A route with its own size rule is how one of them came to put a 5 MB
clipboard read into the buffer while the same bytes arriving as a paste became a
chip.

**`!` mode is read from the line, not a flag.** A composer line starting with `!`
(or `!!`) is a shell command, so the **file** tier formats for the shell there:
each pasted path is shell-quoted and the paths are space-joined (`!cat 'a b' c`),
while the prompt joins them with newlines. A slash command such as `/paste` cannot
be in `!` mode — the composer holds `/paste` when it runs — so its file tier is
always the prompt shape.
