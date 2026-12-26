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
dismiss. The six panel-shaped surfaces (`/ext`, `/config`, the `/extensions` hub,
the stepped wizard, install consent, the `/mcp` manager) follow the same rule; two
of them are forms, so their whole box is chrome and the keys are the interface.

## One frame for every modal, and one `finish()` (gh #407 §4.6)

Every dialog - the permission question, a secret prompt, a host `confirm`, each
list picker, the wizard, the `/bug` flow (description fields, transcript-or-summary
choice, summary wait, inspection gate), the MCP manager, install consent, and the
modal editor - is drawn by **one painter**, and the parts are the frame's, not the
caller's. `Escape` cancels the `/bug` flow at any step and leaves nothing on disk.
A dialog that wants a body writes a body; it cannot choose different chrome. In the order a reader scans them:

1. **the top rule** - the box opens here;
2. **the title**, in the top rule's left tail;
3. **the caption**, in the top rule's right tail: a status pill or a counter
   (`3/12`, `1/2 answered`, `auto-approves in 27s`). It is dropped - never
   truncated into the title - when the box is too narrow for both;
4. **the filter row**, when the dialog filters: the query and its caret, between
   the title and the body, so every filtering dialog puts it in the same place;
5. **the body slot**, which gets the height left over (it is trimmed, and the
   bottom rule says `… n more` when it had to be);
6. **the action compass**, directly above the bottom rule: what each key does *in
   this dialog*, in the dim role. It wraps rather than truncating - a key that
   fell off the right edge is a key nobody presses - and it is the only hint row,
   so no dialog repeats its keys inside the body;
7. **the bottom rule**, which closes the frame and carries the modal editor's mode
   badge (gh #407 §4.2) in its tail.

Every row of the body is closed on **both** sides by the painter. That is not
cosmetic: the picker path used to hand over bare text, so picker rows painted
with no side rules at all while their top and bottom rules closed - a frame open
on two edges. `chat_shell_tests.rs` samples every overlay kind (`OVERLAYS` minus
the two non-dialogs, `Search` and `Panel`) and fails if a dialog is not sampled,
so a new dialog cannot be silently exempt from the frame.

### `finish()`: complete a surface once, disposing before resolving

Three triggers race to complete a dialog: the user's `Escape`, the permission
countdown, and a teardown (a tab switch, `/reload`, a handoff). `overlays::finish`
is the one completion for all three, and it holds two rules:

- **the claim is the `take`.** The first caller takes the payload out of the
  stack; every later caller finds nothing, returns `false`, and does nothing. That
  is what makes the race safe: an `Escape` and a countdown firing in the same tick
  produce one answer, and the answer is the user's (a denial is not upgraded to an
  auto-approval). A fetch that lands after the modal closed is a no-op, not a
  reopened surface;
- **dispose before resolve.** Whatever the surface owns - a previewed theme, an
  MCP sign-in listener, a login trail, an extension's own rendered tree (it is sent
  `cancel` first) - is torn down **before** the waiting worker is answered. The
  other order hands the answer to a worker that has already moved on while the
  child is still live for one more frame.

A dismissed host dialog **answers** its worker with the dialog's denied value
(`UiDialog::denied`) rather than letting the answer arrive as a dropped channel:
the same value by decision instead of by accident. The countdown passes
`Finish::AutoApproved`, and only a permission prompt can answer with it, so the
record still says nobody clicked (gh #636 §3).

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
  an answer. **One key is not "any key": the cancel chord (`Ctrl+C`).** That chord
  means *stop*, so it aborts - see below - rather than quieting a question the turn
  is still waiting on.
- **Expiry approves once, and says so.** The answer is `Decision::AutoOnce`, which
  the worker records as `auto_once` in the session log - never as a human `once` -
  and the transcript prints *"no answer in 30s - this action was auto-approved
  once; nothing was clicked, and the session log records it as an automatic
  approval, not a decision you made"*. An approval nobody gave must never read
  like one somebody gave. For a network host it covers that one request, and
  for the provider's endpoint that one turn. The next one asks again (gh #717).

**Two deadlines can be on screen, and both are printed.** The caption carries the
countdown ("auto-approves in 27s") and, when the caller set one, the moment the
tool stops waiting ("the call gives up in 9s"). The second is not decoration: at
that instant the question is withdrawn and the tool reports a timeout (gh #634),
so without the number the box would close for a reason nobody could see. The
budget crosses the ABI too (gh #407 §4.4): `net.request-with-timeout` carries it,
so a WASM caller's question is withdrawn with it - before that function existed
only callers built into the host could set the deadline, and `webfetch`'s question
outlived its fetch.

### An abort is not an expiry (gh #407 §4.4)

A question can end three ways, and only one of them is an approval:

| what happened | who completes it | the answer |
|---|---|---|
| the user answered (`d`, `Esc`, the picker's `Enter`) | the surface's own key path | their answer |
| the countdown reached zero | `finish(…, AutoApproved)` | `AutoOnce` - approved, and named as automatic |
| **nobody is waiting any more** | `overlays::abort` | `Denied` / the dialog's dismissed value |

The third row is the **abort**, and it exists because a countdown that outlived
its question is worse than no countdown at all: a cancelled turn's prompt would
still expire and record an approval for work the user had just stopped. An abort
is therefore the *unanswered* path by construction - it is `finish(Dismissed)`
for each kind in `overlays::ABORTS`, one function, so a new trigger cannot answer
one surface and forget another. Two things reach it:

- **the cancel chord while a question is up.** `Ctrl+C` on a permission prompt or
  on a host dialog answers it denied and cancels the turn; a chord whose whole
  meaning is "stop" must not leave the work running behind a question it just
dismissed. With no turn running (a command asking between turns) it simply
dismisses the question;
- **a turn cancelled by anything else**, and a **teardown** (a tab switch,
  `/reload`, a handoff, `/exit`). These are one call - `overlays::abort` - because
  a cancelled turn and a session going away are the same fact to the worker.

What "aborted" means, surface by surface: the **permission prompt** answers
`Decision::Denied` (never `AutoOnce`, so no approval is recorded); a **host
dialog** answers `UiDialog::denied` (the value its own `Escape` gives, so the
extension sees the dismissal it already knows); the **MCP sign-in screen** has no
countdown and no turn-owned worker - the user starts it from `/mcp` - so its abort
is its own `Escape`, which runs the sign-in canceller and the login teardown, and
a turn cancel deliberately leaves it alone.

An abort is idempotent, like every other completion: the claim is the `take`, so
the chord aborting and the cancel arm aborting in the same tick answer the worker
once.

### A notice is not a question

An extension's `notify` is fire-and-forget feedback: it never opens chrome, never
raises a surface, and never takes a key. It is drained only when
**nothing is asking** - while a permission prompt or a host dialog is up it stays
in the channel - so it cannot paint over a question, push it down the stack, or
leave it unanswered. When the question closes the notice lands in the transcript,
where the reader can find it again (pi's `showStatus`), which is also why it is a
notice rather than a four-second toast: it is the surface for a fact that has to
survive the frame.

## `/settings` navigation: a submenu remembers its row, and `Escape` climbs (gh #397 §4)

A settings list is two levels deep, and the reader expects to move between them
without losing their place. Three rules, and one rule about what the screen shows
while a change is in flight (below).

**A submenu remembers the row that opened it.** Closing one - by `Escape`, or by
finishing it - puts the list's cursor back on that row, so a reader who opens
"Theme", changes something and backs out is not dropped at the top of a list they
have to re-read. The memory is **per level**, and it is a row **key**:

- each surface owns its own cursor - the list keeps its `selected` row, a wizard
  keeps its step - so a second level cannot overwrite the first one's place. pi
  can use one `submenuItemIndex` because its submenus are nested components that
  render *inside* the list; LCA's are overlays stacked over it, so the list is
  still there with its own cursor and the close is what has to place it;
- the link between the levels is the opener's **key**, never an index. `/settings`
  re-reads its rows after every edit (`refresh_settings_rows`), and a re-read can
  reorder them or insert new ones - an index remembered across a submenu would
  point at a different setting, and the next `Enter` would change something the
  reader never looked at.

**An explicit jump wins over that memory.** `close_submenu` takes a
`SubmenuExit`: an opener, and optionally a row the submenu asks for instead (pi's
`done(value, {navigateTo})`). A jump selects the named row and opens its submenu -
it lands the reader *in* the target rather than merely on it - and the chain, not
the memory, decides where they end up. A name that is not one of the rows moves
nothing: guessing at the nearest row is a navigation nobody asked for. (No in-tree
submenu chains yet; pi has no product caller for its own `navigateTo` either, so
this is the contract a future chained submenu uses. The theme pair submenu uses
the plain close path above; `/config` is its own overlay, not a `/settings`
submenu.)

**`Escape` climbs one level, and the list has its own two stages.** From inside a
submenu, one `Escape` completes *the submenu* and returns to the list - it never
closes `/settings`, because the list was never closed and its context is what the
reader is working in. From the top-level list, `Escape` clears the filter if there
is one and only then closes the list (the filter stage is every picker's, gh #272),
so one press never does both:

| where the reader is | `Escape` does |
|---|---|
| a submenu (theme picker, wizard) | closes the submenu; the list stays open, cursor on the opener |
| the list with a query | clears the query |
| the list, no query | closes `/settings` |

The stage lives where the surface does: the submenu's own key handler completes it
through `close_submenu`, and the list's handler owns the query stage. Nothing
carries a "which level am I on" flag that could disagree with what is on screen.

### A change renders first, and writes behind the frame (gh #397 §4.3)

A settings change is **shown on the frame it happened in** and written after that
frame is out. The order is not a micro-optimisation: the rows are re-read from the
file after a write, so an implementation that writes before painting can only show
the file's answer - the reader's `Enter` appears to do nothing until the disk
replies, and a write that never returns freezes the interface with the old value
on screen. Measured on a pane with the config's temp path blocked: the row still
read `auto` and two `Escape`s did nothing.

So:

1. the choice applies to the session (`ui.theme`, `thinking`, `permissions.mode`,
   `ui.fullscreen` take effect at once - they are what the next frame paints);
2. the row is updated **in place**, so the value is on screen before anything is
   written, and `Chat::flush_pending_settings` queues one write per key (a burst of
   cycles is one write of the value the reader stopped on);
3. the loop calls the flush **after** the paint - never before it - and re-reads
   the rows once for the writes that landed, so the source column (`[user file]`)
   catches up with the file rather than with the keypress. A write that failed is
   not re-read at all: the file did not move, so neither does the row.

**A failed write is not hidden by the optimistic value.** The writer answers
`Result`; when it says no, the row goes back to what the file holds and the reader
is told why, in the two places that are visible from inside the settings box: a
toast for the moment (the transcript is behind the box) and a transcript notice
for afterwards. The sentence names the key, the value, the reason, and what is
true now - `could not save ui.color = never (permission denied) - nothing changed`
for a startup-resolved key, or `… - it is in effect for this session, not in the
file` for a live one. A live setting's failure is not "nothing happened": the
session is already using it, and saying otherwise would be a second lie.

The limit worth stating: the write itself is synchronous on the interface thread,
so a disk that *hangs* still stops the loop - after the choice is on screen, not
before it. Moving the writer to a worker is a change to the write path as a whole
(session appends share the same property), not to this screen.

### The `/theme` submenu previews a pair, and a saved theme file repaints (gh #397 slice 2)

**A pair is one name with two halves.** When both `<name>.light.toml` and
`<name>.dark.toml` exist in a theme directory, `/theme` lists the bare name
once, marked `(light/dark)`. Selecting it previews the half terminal detection
resolves; pressing `m` switches the previewed side **in place** - the submenu
stays open and the transcript repaints from the other file - and navigating to
another row resets the side to detection. Enter commits the bare name through
the existing setting path (detection still chooses the committed half); a
single `.toml` is unchanged.

**Leaving without choosing rolls back through the close dispatcher.** The
preview is not a choice, so `Escape` and the #636 completion path
(`overlays::finish` for the theme kind) both restore the theme the picker
remembered. There is no second backup field beside the close dispatcher's own
restore.

**A preview burst does not re-lex the transcript.** The transcript's per-entry
cache is keyed by **width** and the non-theme inputs; its rows are laid out
theme-free, with the palette encoded as reserved placeholder SGR parameters
(`Theme::marker_theme`) and decoded at paint time (`transcript::paint`). A
palette move - an arrow in `/theme`, a pair side switch, a `/theme` commit, a
detected scheme answer, a hot reload - substitutes those parameters per row,
costs no markdown parse or re-wrap, and still moves the render epoch a pinned
jump reads. A width or non-theme input change (`Ctrl+O`, a rebind, a streaming
delta, a display tuning) invalidates the cache as before.

**A saved custom theme file hot-reloads without a restart.** The loop polls the
active custom file's content once per tick. A watch carries a lease from a
private `SharedUiHost` (the gh #407 slice 8 generation shape); a theme switch,
a preview move, a session switch and exit bump that generation, so a stale
watch is dropped and cannot apply an old file's contents. A valid save re-parses
the file against the same scheme base and repaints through the late-paint cache
with no transcript re-parse. A file that is mid-write and invalid - or a file
that was deleted - **keeps the last valid palette** and shows a non-destructive
dock notice naming the file and the parse error (or removal); the notice is
not a transcript entry, and the next valid save clears it. `/reload` remains
the manual path for theme names added or removed from the directory.

## Copy: empty states name the next action, collections count (gh #397 slice 4)

Every picker and manager list's empty branch comes from one catalogue,
`crates/lca-ui/src/empty_states.rs`'s `EmptySurface`. An empty list never only
states the absence: it names the next key or command - `No matching settings -
esc clears the search`, `(no models available - /login signs in, /reload
re-reads)`, `(no extensions available - /reload retries the catalog)`, `(no
resources in this scope - tab switches scope, /reload re-reads)` - and the
`EmptySurface::ALL` table is generated from that same declaration. The
table-driven row `an_empty_picker_names_its_next_action` renders every surface;
a source guard also refuses a renderer that invents raw `(no matches)`-style copy
outside the catalogue.

A collection-valued setting renders as `none` or `N configured`, never a blank,
a raw join, or a one-off table spelling: `models.enabled`,
`models.thinking_levels`, `personas`, `permissions.proposals`,
`thinking.budgets`, and `extensions.catalogs` in `lca config` / the `/settings`
fallback, and the `/scoped-models` checklist header's `none` / `N configured`
summary (with the live cycle key, never a hardcoded chord).

Setting descriptions state their **cost** where it matters (`may flicker`,
`costs a summarization call`, `may spend tokens on idle refreshes`), their
**scope** (`scope: global only`, or `scope: global; Tab sets this project's
override` for an on/off row), and their **alternative** where one exists; key
names inside descriptions come from the live `KeybindingsManager`, so rebinding
`app.thinking.toggle` changes the text and unbinding it drops the clause rather
than naming a dead chord.

## `/config`: resources grouped by owner and scope (gh #397 slice 3)

`/config` is the one list of resources that live under `~/.lca` and the project's
`.lca`: themes, skills, prompts, extensions, and MCP servers. It is an overlay
over the shared dialog shell (`OverlayKind::ConfigManager`) with the picker's
`↑↓` / `enter` / `esc` keys; group headers are not selectable, so the cursor
steps from one resource row to the next.

Rows are grouped by owning package and scope:

- **Built-in** (first-party themes and bundled extensions), **User** (global
  top-level files), and **Project** (project top-level files);
- **installed bundles** nest under their package header, which carries the
  package name, its version, and its source (`demo-pack 1.2.3 · local:demo`),
  with one row per packaged skill (`skills/<name>/SKILL.md`, named by the folder);
- the scope marker says `scope: global` or `scope: project`; `Tab` toggles the
  scope and the cursor clamps to the row it can still land on. Project scope
  also lists installed bundles' rows filtered by the project's overrides, and a
  project that is not trusted carries the #634 safety banner ("... not loaded
  because this folder is not trusted") while its rows stay off.

**Toggling a packaged row synthesizes the filter, never a hand-written glob**
(gh #397 §2). `Enter` on a packaged resource writes `-<path>` into the owning
scope's selection file (`~/.lca/extensions.toml` in global scope,
`<project>/.lca/extensions.toml` in project scope; the existing `+`/`-`/`!`
vocabulary), or `+<path>` when enabling; an existing rule for the same target is
replaced rather than duplicated. The row flips on the frame the key landed on
(the `/settings` optimistic path), and the re-fetch after the write paints it
**dimmed with the pattern that hid it** (`off · -skills/demo/SKILL.md`), so a
disappeared resource always names its reason. A failed write puts the row back
and says why in the same toast plus transcript sentence `/settings` uses
(`could not save ... (reason) - nothing changed`). Top-level resources are listed
but not toggled by filters: their own files and pickers are their controls, so
`Enter` on one says only packaged resources carry filter rules.

## `/resume`: one destructive question, and two ways to ask it (gh #395)

Deleting a session from the picker is **recoverable**, so the picker's job is to put
the question in front of the right session rather than to be careful with it.

| key | what it does |
|---|---|
| `Ctrl+D`, or `Ctrl+Backspace` with an **empty** query | asks **on the highlighted row**, in the error role: `delete '<title>'? (enter/esc)` - the words say what it is, the colour says it is not an ordinary row |
| `enter` while that question is up | deletes - through the host's `delete_session` hook, which is `SessionStore::trash` (a move into `trash/`, recoverable) |
| `esc` while it is up | keeps the session, stays on the row, says nothing |
| any other key while it is up | **swallowed** - including `y`, `n`, a letter, a navigation key and a second `Ctrl+D`. A destructive question with a third meaning is a session lost for a reason nobody chose |
| `Ctrl+Backspace` with a query | a **word kill in the search field** (the composer's boundary, `word_start_before`), never a delete |

Two properties make the question safe rather than merely careful:

- **it names a session, not a row.** The pending confirm holds the id it was armed
  with, so a list rebuilt underneath it (a background refresh, or the scrolling the
  streaming list will add) cannot move the answer onto another session;
- **a refusal lands where the reader is looking.** The overlay covers the
  transcript, so the refusal is also the picker's one-line status under the search
  box (`… is open in a tab here …`) - a notice alone made the key look dead - and it
  is still recorded as a notice for after the picker closes;
- **the live session cannot be asked about.** Every tab is live - the visible one is
  being written to and a background tab's transcript is in memory - so the guard is
  the whole tab list, not the host's current-session cell. The refusal is a notice
  naming the session, why, and how long it holds (until that tab is switched away
  or closed). A **fork** of an open session is its own session and deletes normally.

## A widget's state belongs to the branch (gh #407 §4.7)

An extension's widget state (a todo list, a chosen mode, a badge's count) is persisted **in the session log**, not in the extension's own bag, so it follows the conversation rather than the machine. Jump branches in `/tree` and the widget time-travels: the state written on the branch you land on is the state you see, a branch that never wrote any starts empty, and jumping back shows what that branch had. `/resume` shows the session's own branch state, and a compaction does not forget it (a widget's state is not conversation, so suppressing the range must not hide it).

What the reader sees: an extension modal the *old* session opened is never closed by the old session's late work, and an extension whose async result lands after a session switch simply shows nothing new - the switch revoked its lease. The instance is one counter on the interface's UI host, bumped on every session switch, `/tree` jump, `/reload` and exit; the record shape is `ui-state` (`docs/session-log-format.md`), and the author-facing rules are in `docs/extension-authoring.md`.

## `/mcp`: a destructive action asks twice, and the safe answer is one key away (gh #404 slice 3)

`/mcp`'s detail screen runs a reversible action on one `Enter` (reconnect, exposure,
enable). Two actions destroy something the opposite key cannot bring back, so they
ask a **second time** on the same screen:

| action | why it asks | the question (painted in the error role) |
|---|---|---|
| **Disable** a server that is **running** (`connected` or `connecting`) | `disable` persists the knob and rebuilds the bridge, which kills the process and anything in flight in it | `stop '<server>'? it is running - disabling it kills its process (enter/esc)` |
| **Sign out** | forgets the stored OAuth tokens; signing in again is the only way back | `sign out '<server>'? its stored tokens are forgotten (enter/esc)` |

| key | what it does while the question is up |
|---|---|
| `enter` | runs the verb the question captured |
| `esc` | cancels: runs nothing, stays on the server's detail |
| any other key (`y`, `n`, a letter, an arrow, a second `enter` is the confirm) | **swallowed** - the same rule as `/resume`'s delete question |

Three properties make the question safe:

- **it names the server and the verb, not the row.** The armed confirm carries the
  server's name and the verb (`disable` / `logout`) captured when it was armed, so
  a background refresh that reorders the action list - or flips `enabled` so the row
  reads "Enable" - cannot turn "stop it" into "start it";
- **disabling a stopped server does not ask.** It is a config write the Enable row
  undoes; a second confirm on a reversible toggle is a confirm nobody reads;
- **there is no "remove from config" action to confirm.** `/mcp` offers no verb that
  deletes a server entry from `mcp.json` (the verbs are list, detail, reconnect,
  enable, disable, exposure, login, logout), so none was invented here.

The question is drawn **on the action row** in the error role with the hint
`enter confirm · esc cancel`: it is the one row the reader is looking at, and the
colour says at a glance that it is not an ordinary action (NFR-28: the words carry
it too).

## `/extensions`: one install consent at a time, and it is a snapshot (gh #404 slice 3)

The `/extensions` hub installs only through its consent modal (publisher, exact
origin, artifact ref, declared capabilities - FR-PERM-2). Three rules keep that gate
honest under a background refresh or a second request:

- **one consent at a time, never silently replaced.** The overlay stack holds one
  payload per kind, so a second `set(InstallConsent)` would displace the first
  without a word and an answer meant for one artifact would approve another. The
  hub's `Enter` arm refuses a request while a consent is already open (saying which
  prompt is waiting), whether the second request names the same row or a different
  one. Key routing already hands the open consent the keys first; the guard is the
  belt for any other path.
- **the consent is a snapshot.** `InstallConsent` copies the row's name, version,
  publisher, source, artifact ref and capabilities at the moment `Enter` opened it.
  A hub refresh landing under the prompt replaces the hub's rows, never the prompt,
  so the reader approves exactly what they were shown - and the host re-verifies the
  pulled manifest against that snapshot before writing anything
  (`verify_against_row`: a stale artifact aborts the install rather than installing
  a different version than the one consented to).
- **the gate is on every interface path.** No `/extensions` verb installs by id
  (`/extensions install <name>` opens the hub like bare `/extensions`), the host's
  `confirm_install` hook has exactly one call site - the consent answer, after the
  denial branch - and one constructor builds an `InstallConsent`
  (source guards in `chat_hub_tests.rs`). The command-line
  installer (`lca ext install <id>`) is a separate surface: without `--yes` it
  prompts, and `--yes` is the explicit non-interactive consent.

## `/resume`: the tree's sort, its orphans, and the row budget (gh #395 slice 2)

The list threads a fork under its parent (`│`/`├─`/`└─`) and sorts by **subtree**
activity, then by id:

- **key**: the maximum `modified_ms` over the session and every descendant, so a
  child that ran an hour ago lifts its whole branch rather than only itself.
  `modified_ms` is the store's own last-write time (`SessionSummary`), never the
  rendered age - "3h" cannot order two sessions an hour apart.
- **tie-break**: session id, ascending. Two sessions with the same timestamp keep
  one order between opens; the list must not reshuffle because a sort happened to
  be unstable.
- **orphans**: a session whose `parent` names one that is not in the list
  (deleted, or from another project) is a **root**, ordered by its own subtree. It
  is still resumable, so hiding it would lose work; and its own children keep the
  normal connectors below it, because the tree is built from the edges that exist,
  not from the ancestry the missing parent would have had.
- **malformed linkages** (a self-parent, a cycle) are broken into roots rather
  than followed: a shape degradation, never a hang.

**A query flattens** to the scored list. Connectors are chrome and never enter the
searchable text, so a query for `│` finds nothing while every child row paints
one. Clearing the query restores the tree with the selection **on the same
session**: the picker anchors by id across the rebuild, not by row index (the
gh #397 rule) - the tree's row 2 and the flat match's row 0 are the same session.
A session the new view excludes lands the selection on its first match, and the
painted window follows it.

**The list arrives while it loads (gh #395 slice 3).** `/resume` opens the picker
empty and fills it in: the host reads the store on its own thread (the project's
ids first - one `read_dir` - then one session at a time), sends a snapshot every
eight sessions, and the first snapshot names the count **before** any log is read.
So the first frame is the search box and `Loading …`, and the rows that are ready
paint while the rest are still being read.

The header counts **sessions read**, not rows shown: the listing hides empty
sessions, so `Loading 180/180` is a true statement even when 178 rows exist. It
disappears when the enumeration finishes. The batches are drained once per loop
iteration, so a burst of them is **one repaint**, not one per batch.

Two anchors decide where the cursor is while that happens:

- **before the first touch**, the top row is the anchor. A batch that lands a newer
  session above it brings its own selection with it - the reader has not chosen
  anything yet, so the newest session is what they are looking at;
- **after a touch** (any key that moves the cursor), the **session** is the anchor.
  A batch may reorder the view around it but never moves the cursor off it. A
  session a *partial* list has not delivered yet is remembered and jumped to when
  it arrives; a session that is gone (the stream finished without it) lands the
  cursor on the **nearest surviving neighbour** - the row now at the old index,
  clamped - never on the top row.

The same neighbour rule covers a deletion: the picker's own `remove` drops the row
and re-anchors, so deleting the highlighted session lands on its neighbour (it used
to jump to the top, because the id anchor could not find a deleted id). A pending
delete confirmation is **kept** across batches - it is armed by session id, so a
batch cannot retarget it, and clearing it would turn the reader's `Enter` into a
session switch.

**`Tab` widens the list to every project (gh #395 slice 4).** The two scopes are
`current folder` (the default, and the folder this interface was opened in) and
`all projects` (every project under the data home). The **header** names the scope
in words, right-aligned on the search row - `scope: all projects` - because the two
scopes list different sessions and the rows alone cannot say which is up; a plain
terminal loses a glyph but keeps the sentence. The key hint reads
`tab scope`. In the `all` scope every row carries its project on the right, before
the message count and the age (`~/projects/lca (12 messages, 3h)`), so two sessions
with the same title are distinguishable. The project column is capped at 24 cells
and shortened **from the left, on a path separator** (`…/projects/lca`): the row's
right-hand fields never truncate, and a whole path would leave the title nothing on
a narrow pane. Whole components only, because `…ome/debian/projects/lca` reads like
a typo.

A scope switch is a **rebuild**, not a filter: the list empties, `Loading n/m`
counts against the new scope, and the query **survives** (a scope is a widening of
the same question). The reader's session survives too, if the new scope has it: the
cursor waits at the top of the arriving list and jumps to the session the moment a
snapshot delivers it. If the enumeration finishes without it, the cursor stays at
the **top of the new list** and one line under the search box says so
(`'<title>' is not in all projects - showing the newest session`) - the top, not a
batch's nearest neighbour, because the reader asked for a different list. That line
is retired by the next cursor move, query change or scope switch. Moving the cursor
during the rebuild settles it: the row the reader picked wins over the session they
left behind. A pending delete confirmation does **not** survive a scope switch - the
question was about a row that is no longer on screen.

An empty list names the **widening key** rather than only the absence: in the
narrow scope `(no sessions in this folder - tab for all projects)`, and a query
that matches nothing says `(no matches here - tab to search all projects)`. The wide
scope, which has nowhere else to look, says so and names the way out
(`(no sessions in any project yet - esc closes)`; a query that matches nothing says
`(no matches in any project - esc clears the search)`).

A session from another project cannot be **opened** in place, so it is not: this
run's workspace root, trust decision, permission store and shell were resolved at
startup for one folder, and replaying another project's transcript here would point
its tools at the wrong tree. The picker keeps the row, and choosing it prints the
command that opens it where it lives (`lca --session <dir>`, shell-quoted) instead of
a row that does nothing. This is a documented divergence from pi, whose interface
follows a session's own folder.

**`Ctrl+R` renames the highlighted session in place (gh #395 slice 4).** The row
becomes a text field seeded with its current title, so the reader edits what they
see rather than retyping it; the caret rides the draft and the IME anchor follows it
(`Field::ResumeRename`, the gh #397 rule: one marker per frame, beside the field the
reader is typing into - the search row paints none while this is open). The field is
the search box's own model: **append**, `Backspace` deletes a character,
`Ctrl+Backspace` deletes a word (the composer's boundary, `word_start_before`), and
there is no left/right cursor movement yet - the picker's fields are append-only,
which is why the caret sits at the end of the draft.

| key | while the input is open |
|---|---|
| printable keys, a paste | append to the draft |
| `Backspace`, `Ctrl+Backspace` | delete a character, delete a word |
| `enter` | **commit**: validate, then write through the host's by-id `rename_session` |
| `esc` | **cancel**: the row is byte-identically what it was (the draft never touched `entries`) |
| anything else | swallowed - `Ctrl+D` does not arm a delete, the arrows do not move the cursor off the session, `Tab` does not swap the list |

The name rule is **one function** (`resume::session_name`), shared with `/rename`,
because two rules for one field is how the two drift apart: the name is **trimmed**,
**non-empty**, at most **120 characters**, and control characters are escaped
(`\x1b`) rather than stored raw - a name is painted in rows, tab titles, notices and
exported pages. Duplicate names are **allowed**: a session's id is its identity, two
sessions may honestly share a title, and refusing a duplicate would make a fork's
inherited title un-editable. A committed rename lands as the store's own
`session-info` record plus `meta.json` (`SessionStore::rename`), not a rewritten file.

Two failure paths, split by **who can fix it**: a draft that breaks the rule stays in
the input with the sentence on screen (the reader's text is the thing to change); a
host refusal (that session is not in this folder) closes the input and puts the row
back, because nothing the reader can type would change it. Either way the one-line
status under the search box says what happened.

**A rename outranks a batch produced before it.** The write is on disk when the hook
returns, but a snapshot already in flight carries the *old* title for that id and can
land after it. So the picker keeps the committed `(id, title)` until a snapshot
**agrees** with it, and forces it onto the row meanwhile - before the view is
rebuilt, so the tree, the filter and the row all read the same name. Once a snapshot
carries the new title the override retires and the store's word is the truth again.
The list is then re-enumerated (a rename is activity: `modified_ms` moved, so the
session's place in the tree may have too), and a rename of the visible tab's session
updates the tab title with it.

**A switch adopts the session in the visible tab (gh #635 x gh #395 slice 4).** The
tab's id is the turn's **write target**: `TurnState` binds it before every turn and
before every session-scoped command. Until 2026-12-14 a `/resume` switch moved only
the host's current-session cell, so the next binding put that cell back on the tab's
old id and the next prompt was written into the session the reader had just left
(found by the manual pane pass; `e2e_resume_switch_395d` reads the logs and fails
without the fix). A switch now sets the visible tab's id and title to the session it
entered - which is also what puts a resumed session under the live-tab delete guard.

**Search reaches the conversation (gh #395 slice 5).** A query matches a row's
metadata - title, id, labels, project - **and the session's messages** (user and
assistant text, in log order; reasoning, tool calls and tool results are the
transcript, not the conversation, and compaction summaries are not indexed either).
Each field is tested **separately**, so a term never matches across a field
boundary; a `re:` pattern is compiled **once per rebuild** rather than once per row
per keystroke.

**A row that matched only in its conversation shows the line that matched**, with
the hit in context, in the cells its title would have used:

    > …plan the migration of the session store… (12 messages, 3h)

That is the snippet choice, and the reason for it: a row that appears for a reason
the reader cannot see is what makes full-text search feel random, and a *count*
("3 matches") would say how many without saying where. The snippet stops at the message's own
boundaries - it never runs the previous message's tail into the match - collapses
its whitespace to one row, and marks a cut with `…` only on the side that was cut.
A row that matched a metadata field keeps its title: the term is already visible
in it, and the title is the better label.

**The index is lazy, batched, and never in the way.** Nothing is read when the
picker opens. When a query arrives, the sessions the query could match (every row
in scope) are handed to the host, which reads their logs on its own thread and
sends one session per chunk **through the same channel as the listing** - so the
poll drains both, the interface waits on neither, and a new start still replaces
the receiver. Rules that fall out of that:

- **the query is answered immediately** from metadata, and each chunk re-answers it
  as the text arrives: a text match appears when its session is indexed, and the set
  only grows (text only *adds* to a haystack). Nothing blocks on the store; the
  header explains the growth with `Indexing 42/180`, which counts the sessions this
  pass was asked for, exactly as `Loading n/m` counts the listing's;
- **one pass at a time**, started only once the listing is complete: a pass started
  from a half-arrived list would cover the rows that are in and be replaced by the
  next chunk's pass, stranding its ids. What a pass did not deliver is asked for
  again when the next one starts, so "still missing" is the only state and nothing
  stays pending forever;
- **a frame's work is bounded by bytes, not by the producer's speed**: an index
  chunk is a whole session, so the poll applies at most four of them per frame
  (versus 32 listing batches), and a burst of chunks is absorbed and re-filtered
  **once**, not once per chunk. That is what keeps a keystroke from queueing behind
  a large store;
- **the index remembers a version, not a time**: each session's text is stored with
  the listing's `modified_ms` for that row. The next listing snapshot carries the
  current stamp, so a session that grew since it was indexed is **re-read on the
  next query** - a cached index that outlived its session's file would be a search
  that lies. The limit is honest: a session that grows *while the picker is open*
  is noticed when the listing is refreshed (a delete, a rename, a scope switch) or
  the picker reopened, because the listing is the only thing carrying the stamp;
- **a session whose log cannot be read indexes as empty** and is skipped: one
  corrupt or moved log is a session the query cannot see into, not a failed search.
  It is not retried until its stamp changes;
- the text is **capped at its most recent 128 KiB**, on a character boundary: the
  index holds it twice (as written, and folded for matching) and every keystroke
  scans it, so a hundred-megabyte session would make the whole list lag. Older
  turns stay findable by title, id, labels and project. The text is dropped when a
  listing snapshot no longer carries the session, so a delete cannot keep a
  megabyte alive.

The grammar is unchanged, including its fallback: an **unclosed quote** is a term,
not an error, so `"migra` searches for `"migra` and finds `"migration"` in a
message rather than showing nothing.

**The row budget.** Rows are composed by the picker at the frame's own inner width
(`render::picker_inner_width`), and the budget gives way in exactly one order:

1. the right-hand fields (`N messages`, the age) never truncate - they are what a
   reader chooses by;
2. the indent may take at most **a third of the row**, and never more than leaves
   the title its 10-cell floor; a deeper tree collapses its leading ancestor
   columns into `… ` and keeps the branch glyph;
3. the title truncates with `…`, and at the floor it gives way entirely.

At 60 columns a six-deep chain paints `… └─ Level 5 wi… (1 messages, now)`; at 120
the whole title fits and there is no marker. Below the box's minimum width the
fields are all that fit, which is the box's limit, not the row's.

## The modal editor: the mode in the border, `Escape` in two stages (gh #407 §4.2)

An extension's `editor` dialog is the app's **own** editor
(`lca_tui::widgets::Editor` - the composer's type) with a mode on top, not a text
box that re-implements one. That is pi's steward rule (`examples/extensions/
modal-editor.ts` extends `CustomEditor` and only translates keys) in the form
Rust has: composition with delegation. The consequence a user feels is that the
kill ring, undo, word motions, bracketed paste, wrapping and the painted caret
inside the dialog are the composer's own behaviour, and a chord the mode does not
claim (`Ctrl+W`, `Ctrl+-`, `Ctrl+Y`, a paste) reaches the editor from either mode.

**The badge is in the bottom rule's tail**, in the accent role: `… ─── INSERT ╯`.
It takes no row - a mode name is not worth a line of the terminal - and it does
not overwrite the corner, because pi's editors have no right corner to lose and
this frame does (an open corner reads as a broken box). It is the mirror of the
title, which sits in the top rule's left tail. When the frame is also reporting
clipped content (`… 3 more`), the note keeps its tail and the badge takes the
other one; if there is no room for both, the note wins - it reports content, and
a mode name is never worth hiding that for.

**`Escape` is two-stage, and the stage is *state*, not a guess:**

| where the editor is | `Escape` does |
|---|---|
| `INSERT` (where it opens) | leaves the mode for `NORMAL`; **the draft is kept** |
| `NORMAL` | dismisses the dialog (the answer is `None`) |
| any other dialog (`confirm`, `select`, `input`, `questionnaire`) | dismisses it, one press |

The state is the mode itself, so there is no timer and no "did they mean it"
heuristic: `INSERT -> NORMAL -> INSERT -> NORMAL -> dismiss` is five presses with
each outcome decided by the mode the previous press left behind. The inverse case
matters as much as the forward one - a dialog with no mode has nothing to leave,
so it keeps its one-press dismissal.

In `INSERT` keys type, `Enter` starts a line, and `Ctrl+S` submits the whole
buffer. In `NORMAL`, pi's `NORMAL_KEYS` table is translated into the escape
sequences the editor already understands (`h`/`j`/`k`/`l` = arrows, `w`/`b` =
word motions, `0`/`$` = line ends, `x` = delete forward, `i`/`a` = insert), and an
unmapped printable key is **swallowed** rather than typed - otherwise `j` would
move the caret *and* insert a `j`. Everything else still reaches the editor.

A mode switch swaps nothing: the same `Editor` instance keeps the buffer, the
undo stack and the kill ring, which is why the steward rule's "transfer the draft
and the history on a swap" holds trivially - there is no swap to lose them in.

**The fence** is structural, and shared with the dialog contract: only
`lca-ui`'s dialog drain constructs a `ModalEditor`, and only the interface runs
that drain. `--print`/`--mode json` answer an `editor` intent with the denied
value and `--mode rpc` carries it over the wire
([headless](headless.md#the-extension-ui-sub-protocol-gh-407-48)); neither paints
a frame, so neither can show a badge or mount a modal editor.

## Completion: `@file`, slash commands and skills (gh #380)

**Triggers are asymmetric on purpose.** `@` is a reference marker and fires at a
token boundary: line start, ASCII whitespace, CJK punctuation, or after an
unclosed prose wrapper (`(`, `[`, `{`, `<`, `` ` ``). The wrapper is stripped only
while its closer is absent, so `(@src/m` completes `src/m` while
`(marketing)/pa` and `[slug]/pa` keep their route brackets. A CJK letter or
email character before `@` is part of the same word, so `a@b.com` and
`查看@src/m` open nothing. `/` is a command marker only at line start (leading
whitespace allowed: `"  /de"` opens the menu), so a URL or `src/index.ts` never
does.

**Quoted paths.** A still-open `"` (optionally `@"`) starts a quoted prefix that
crosses spaces and CJK punctuation; `find_unclosed_quote_start` tracks quote
parity so a closed quote is prose. Values that contain a separator are
auto-quoted (`@"My Docs/"`, `"src/my component/"`). Accepting a quoted directory
parks the caret **inside** its closing quote and dedups a quote that was already
after the cursor; accepting a file appends one trailing space, a directory none.
Directory accepts re-query in place so `Tab` drills deeper with the popup still
open; file accepts close it.

**Ranking.** Commands and skills are matched in two tiers: every command is
matched on its bare name first (`skill:` stripped), and a skill whose bare name
does not match is appended afterwards only when the full `skill:…` name matches.
So `/s` ranks `/settings` above `skill:*`, while `/skill:de` still reaches the
skill. Fuzzy scoring is the hand-rolled matcher (no new dependency): whitespace
tokens are ANDed with summed scores, and an alpha/digit transposition is retried
in the swapped shape with a +5 penalty.

**File search.** `@base/query` splits at the last `/` and scopes to that
directory only when it really exists; otherwise the whole workspace is searched.
The score ladder is exact filename 100, filename prefix 80, filename substring
50, path substring 30, +10 directory bonus, with a fuzzy fallback below every
ladder rung. Ties break by shallowest depth, then shortest path, then
alphabetical. The walk stays breadth-first and bounded (2,000 entries, 256
directories, 200 per directory, depth 6, 20 visible rows, sorted per level), and
honors `.gitignore` files from the workspace root and visited directories
(simple glob rules with `!` negation); `.git`, `target` and `node_modules` remain
the hardcoded floor when no ignore file exists.

**Key contract.** On a directory, `Tab` accepts with no trailing space and
re-queries with the popup open; on a file, `Tab`/`Enter` accepts with a trailing
space and closes. `Enter` on a slash-command **name** submits (falling through
after acceptance); an argument or path menu whose prefix starts with `/` does
not submit. An `Enter` whose acceptance changed nothing still falls through to
submit, never a dead key. `Escape` with the popup open dismisses only the popup
(`EditorEvent::Dismissed`), including during a streaming turn, so the turn is
not interrupted.

**Slash rows are self-describing.** A built-in command row carries the same
one-line description `/help` prints (`command_help_table`) and its documented
argument hint (`<id>` for `/model`, `<level>` for `/thinking`, `<provider>` for
`/login`); the popup renders them in the shared description column, so `/`
reads like pi's menu rather than a list of bare names. A dynamic command with
no help entry (an extension command without a known description) stays bare,
and templates keep their own description and argument hint.

## Extension autocomplete triggers (gh #408)

**One seam, one popup.** A trigger provider declares prefixes, answers an async query, and renders rows through the same popup, origin-tag column, window cap (`ui.autocomplete_max_visible`, 3..=20), column truncation and commit/dismiss choreography as `/` and `@`. The first-party `#` issue provider is an in-process instance of the seam; a granted extension can own the same prefixes through the `autocomplete-trigger` world. Built-in `/` at line start, `@` at a word boundary and plain path completion keep priority by construction; `/`, `@`, whitespace and the empty prefix are refused at registration by name, and the extension's registration can replace the built-in `#` (registered later, duplicate-prefix rule) but never `/` or `@`.

**Arbitration is longest-prefix-first.** Collisions resolve by prefix length, not registration order (`#` and `##` both registered sends `##12` to `##`, `#12` to `#`). Trigger rows carry `Origin::Extension(<name>)`, rendered as `[extension: <name>]` after the description.

**Abort-supersede by generation.** Every query takes a new generation; a result from an older generation is discarded before anything is built or painted - rows, a failure, a timeout or an over-cap refusal alike. The guest query runs off the UI thread through the extension driver; the chain waits on a channel with a hard budget (3 seconds), so a slow query becomes one dim `(unavailable)` row saying the query took too long rather than a frozen editor. A guest refusal (`err(reason)`) and an answer over the 20-row host cap become the same one dim row, named by the guest's reason or the count/cap; never a modal. An unchanged token is served from the `(prefix, token)` cache, and `Tab` (`force`) bypasses it.

**Accept verdict.** A trigger row has `file_completion: false`, so the standard trailing-space verdict inserts `value` verbatim and closes the popup; `Tab` and `Enter` both accept, `Escape` dismisses only the popup. `@` file rows keep their own verdict (files add a trailing space, directories drill).

## The composer viewport, cursor moves, wrapped clicks, and history (gh #382)

**The composer window is `max(5, floor(rows * 3 / 10))` editor rows.** At 24
terminal rows that is 7 rows: a 35-line prompt shows 7 rows between the border
caps while the transcript above and footer below stay on screen. `Editor::render`
itself stays total; the one cap lives in `lca-ui`'s `editor_view`, which follows
the row carrying `CURSOR_MARKER` with the least scroll that keeps it visible and
reports the hidden counts above and below. The counts live **inside** the
existing top/bottom rules (`↑ N more` / `↓ N more`, never extra rows), measure in
cells, and degrade as one width-exact row at every width: on the top rule with a
live status the ladder is full status plus count, spinner plus count, spinner
alone with its spaced head, then the bare glyph; idle caps drop to plain dashes
when the label cannot fit. A narrow bottom cap truncates its badge inside the
rule, never wrapping or overflowing.

**A caret move re-derives an open completion popup; it does not clear it.**
`Left`/`Right`/`Up`/`Down`, the history binding and click-to-place all ask the
provider again at the new caret position with `force = false`. If the caret is
still inside a `/` or `@` token the popup re-filters in place; if the new
position yields no suggestions (leaving the token on either side) the provider's
empty answer closes it. Accepting a suggestion only replaces the prefix that
still ends at the caret, so `Tab` cannot concatenate a stale argument row onto a
partial command name.

**Wrapped visual rows clamp to their own last grapheme.** A non-last visual
row's end is the next row's start, so clicking past its end or moving vertically
onto it clamps to `end - 1` and snaps to the start of the last grapheme cluster
(and out of a paste chip), never to column 0 of the next row. The last visual
row of a logical line still reaches the line's end, including past the final
character. Drag selection remains the screen layer's; the editor only handles a
true click-to-place.

**History recall keeps the cursor at the entry edge and the list bounded.** `Up`
(or `historyPrevious`) restores the marker form and paste registry of an older
prompt with the caret at its **start**, so repeated Up keeps walking history
instead of walking the recalled entry's lines; `Down` (or `historyNext`) restores
at the entry's **end**, and stepping past the newest entry resumes the draft.
The editor keeps at most 100 submitted prompts, evicting the oldest, and skips a
submission identical to the immediately previous entry.

## The editor border: status, overflow, colour, and key precedence (gh #388)

The composer's top rule is the separator row, and the bottom rule closes the frame.
Both are one row wide at every terminal width; neither ever wraps to a second row.

**Status and overflow share the rule.** While work runs the top cap embeds the state
inline: `Working` (or an owned caption), `Compacting (manual|threshold|overflow)`
with the compaction's own reason word, `Summarizing branch`, or `Retrying (n/m) in
Ns... <reason> (key to cancel)` with the HTTP/transport reason and the live bound
interrupt key. Hidden editor rows add a centered `↑ N more` on the top cap and
`↓ N more` on the bottom cap. The fit degrades in pi's order: full status plus the
count with a one-dash gap, then the spinner plus the count, then the spinner alone
with its spaced head, and finally the bare glyph - because the count is the only
place that information appears, it is the last thing to give up. Every measurement
is `visible_width` (cells), never byte length. Idle with nothing hidden is plain
dashes byte for byte; idle with hidden rows shows only the count.

**Colour is a live mode signal.** With a normal prompt the border takes the
thinking-level heat colour from the existing thinking ramp (`thinkingOff` when no
level is set). The instant the editor's text starts with `!` both rules switch to
`bashMode` green; `!!` uses the dim role (the same context boundary the transcript
card names), and deleting the marker restores the thinking heat on the next frame.
An embedded status owns the row while work runs - `Working` keeps pi's rendered
single border colour (owner ruling F3; pi passes the editor's border colour to the
embedded indicator), retry overrides with the warning spinner and muted text - and
the idle heat returns when the turn settles. Colour is never the only signal: every
state names itself in words, and the plain theme paints no escapes at all.

**Precedence.** One input ladder, top to bottom: extension modal/panel and the
host's modals/pickers (extension UI requests are dialogs/panels, not global key
shortcuts; LCA has no `app.clipboard.pasteImage` key - paste is `/paste` and the
right button), then `Escape` (the autocomplete popup closes first and only a second
press interrupts; a running `!`/`!!` shell cancels on Escape), the transcript
search, `Ctrl+D` (`app.exit` exits only when the editor is empty; with text it falls
through to the editor's delete-forward binding), an explicit user history binding
(`tui.editor.historyPrevious`/`historyNext`, so rebinding `Ctrl+P` to history beats
model cycling), the remaining app handlers, and finally the editor itself.

**Motion is configurable and never carries state.** `ui.spinner_frames` is a
comma-separated glyph list (default: pi's ten braille frames). Two or more frames
animate on the single gated 125 ms pulse; one entry is a static glyph and an empty
string (`""`) draws no spinner and mounts no animation timer at all. A retry
countdown still repaints on each second boundary with a static or empty spinner,
and the border text remains readable with all motion silenced. `terminal.show_progress`
still owns OSC 9;4 independently (`false` silences the taskbar spinner while the
border text keeps saying what is happening).

## The animation budget: gated timers, glint not strobe (gh #407 §4.2)

A pulsing widget cannot eat the frame. Every live effect a surface mounts is a
`lca_tui::engine::effect::EffectTimer`, one gated timer with one cleanup path:

- **The frame is the budget.** The renderer's background floor is 16 ms (60 Hz,
  `lca-ui::run_wake::MIN_RENDER_INTERVAL`); a pulse changes state at most
  `PULSE_INTERVAL` = **125 ms** apart, i.e. at most `MAX_PULSE_CHANGES_PER_SECOND`
  = **8** state changes a second. That is pi's pulse cadence (its pulse working
  indicator ticks at 120 ms) rounded to an exact divisor of a second and 7.8x
  the frame floor, so even the fastest live effect asks for a small fraction of
  the frames the loop is already allowed to paint - never one per repaint.
- **Gated timers.** A timer advances only when `EffectGate { mounted, visible }`
  is open. Headless/print/JSON mounts no interface (`SharedUiHost::is_mounted`
  is false and `Chat`/the loop never exist), so no timer is created there; a
  hidden or overlaid surface freezes its tick count instead of animating off
  screen (`Chat::tick` gates the separator on `top_layer().is_none()`). The
  separator's working spinner runs on this timer at the 125 ms cadence; idle
  never repaints.
- **Dropped frames, not a backlog.** A late tick advances **once** and restarts
  the interval from the frame that actually painted. A frame stall of three
  intervals moves the state by one and queues nothing; the next advance needs
  a fresh interval.
- **Glint, not strobe.** State changes are bounded by the same constant; a
  long-loop animation is a slow pulse (the braille spinner cycles one frame per
  125 ms), never a per-frame flash. A reader can feel a strobe in peripheral
  vision, which is why the number is a constant in the engine module rather
  than a magic sleep at each call site.
- **No timer outlives its surface.** `WorkingEffect::submit`, `mode_exit` and
  `close` all call the same idempotent `finish()` the dialogs' `finish()`
  (gh #407 §4.6) and the UI lease (gh #407 §4.7) use: the tick count freezes
  where it was and time passing moves it no further. The row asserts the count,
  not a boolean flag.

### Half-block canvas SGR dedup

`lca_tui::widgets::canvas::HalfBlockCanvas` packs two vertical pixels into one
`▀` cell (foreground = top pixel, background = bottom pixel, 24-bit RGB) and
encodes each scanline with run-length SGR dedup: `encode_styled_row` emits a
channel's `38;2;…`/`48;2;…` sequence only when that channel changes from the
previous cell, and closes only the channels it opened (`39`/`49`). Adjacent
cells with the same style therefore emit **one** SGR sequence, while the styled
cells remain byte-for-byte equivalent to a naive per-cell encoder - pinned by
the `proptest` fidelity corpus (`the_dedup_does_not_change_the_styled_cells`).
On a representative 80x24 animated half-block frame (8-cell colour bands with a
3-cell glint sweep) the pass measures **94,992 bytes naive -> 15,808 bytes
dedup (-84%)** (`the_sgr_dedup_measurement_is_reported`), keeping 24-bit canvas
frames inside the frame budget on a slow link.

## Focus batons: one keyboard owner, the rest still visible (gh #407 §4.5)

A composed input has more than one place the keyboard can be. The overlay stack
owns that fact as an explicit **baton** — one focused target at a time — rather
than inferring it from "this surface is closed" or a second local flag:

- `overlays::FocusTarget::Composer` — the main prompt editor below;
- `overlays::FocusTarget::Surface(kind)` — a mounted surface's list/body;
- `overlays::FocusTarget::Field(field)` — one inline field inside its owning
  surface (`FocusField`, the same `Field` enum the caret helpers use).

`OverlayStack::focus(target)` gives the baton to a mounted target and `unfocus(target)`
releases the focused surface to another target **without unmounting it** — the
surface stays on the stack, stays painted, and keeps its state while the keyboard
(and the caret) is elsewhere. `focused()` resolves the explicit baton (when its
surface or field is still mounted); otherwise it derives the highest surface's
body, and the composer when the stack is empty. A target naming an unmounted
surface or field is refused, and removing a surface clears a baton aimed at it.
A newly mounted surface takes the baton by the table's precedence; replacing the
same kind keeps its target so an inline field does not lose focus on each key.

**The field baton.** `Enter` (or typing on the custom row) in a composed list
hands the baton from the list into its inline editor via `FocusTarget::Field`;
the list stays on screen as reference while the field has the keyboard. The
stack's `focused()` is the authority the caret helpers read, so the frame has
one owner even when two inputs are painted at once (e.g. `/resume`'s search box
and inline rename). `Enter`/paste/Backspace edit the field; `Escape` returns the
baton to the list and **keeps the modal open**. The full `Escape` ladder for a
composed surface is therefore:

| where the baton is | `Escape` does |
|---|---|
| an inline field of a composed list (questionnaire "other", `/resume` rename, `/tree` label, `/settings` inline edit) | returns to that surface's list/body; the modal stays open (an optionless questionnaire has no list, so its first `Escape` closes) |
| a list/body (including a surface's search field) | dismisses/closes the surface (a non-empty `/settings` search clears its query first, then the next `Escape` closes the list) |
| the modal editor's mode (separate, gh #407 §4.2) | `INSERT` → `NORMAL` (draft kept), `NORMAL` → close |

The two-stage modal-editor Escape and the field→list→close composed ladder are
one stack rule: the stage is the current focus target, never a timer.

**Marker follows focus.** There is one `CURSOR_MARKER` constant in the tree
(`lca_tui::engine::core::CURSOR_MARKER`), and the engine takes the **last**
marker in the frame. `Chat::keyboard_owner()` reads the stack's explicit baton
first: `Composer` returns the composer's caret, a `Field` returns that field,
and a `Surface` falls back to that surface's default field (its search row or
single field). Every `caret_row`/`caret_field`/`caret_row_at` gates on that one
predicate, so two composed inputs (search + inline editor) never both emit:
the focused one emits, the other paints its text without a marker. Unfocusing
to `Composer` keeps a mounted surface visible while the composer emits the one
marker; fieldless surfaces keep the composer marker (the recorded gh #371
deviation). Key dispatch honours the same baton: while the explicit target is
`Composer`, the modal/picker handlers skip the key so the composer receives it.

## Fullscreen: exit, selection, copy, pointer precedence, and `/fullscreen` (gh #374)

**Exiting fullscreen hands the whole document back.** `AltScreenRenderer::leave`
with `preserve_screen = false` writes the whole session document (capped to its
newest 5,000 rows so a pathological session cannot stall exit) inside one
synchronized block (`CSI ?2026h` ... `CSI ?2026l`) with autowrap off
(`CSI ?7l` ... `CSI ?7h`). Each row is `\r\x1b[2K` + the row, separated by
`\r\n`; the painted caret cell is cleared and only LCA's own in-band markers
are stripped (`OSC 133;A|B|C` leading zone prefixes and `CURSOR_MARKER`), so
SGR colours and OSC 8 links survive. The final bytes are the gh #33 park
(`\r\n?7h?25h`) and nothing moves the cursor after it. The
`preserve_screen = true` handoff (`$EDITOR`, interactive `!`, `/fullscreen`
switch) writes only the mouse teardown and `?1049l`, never the dump.

**Focus loss is guarded to an active gesture.** `FOCUS_OUT` (`ESC [ O`) always
clears `drag_edge`, `scrollbar_drag`, `scrollbar_hover`, the press cell and the
click run; it clears the selection only while `Selection::press_active` is true
(a press not yet released). A finished highlight survives `Alt+Tab`.

**Word and line drags are anchored at press time.** `start()` remembers the
grabbed word/line range together with its row; `update()` compares the target's
own range lexicographically against that row/start, flipping the anchor to the
initial far edge for a before-drag and holding the initial start for an
after-drag, so dragging left or upward past a double-clicked word keeps the
anchor word selected and reversal reproduces the forward result exactly.
Character selection keeps point-to-point semantics and snaps endpoints to
wide-grapheme edges (a 2-cell CJK/emoji cluster is never split). Highlight
inverse video re-arms after nested SGR, and the gh #35 scrollbar clamp keeps the
adornment out of copied text and highlight.

**Copy feedback is a renderer flash pill.** The alt renderer owns a transient
flash queue composited top-right on row 0 above the selection highlight, with
an injectable clock. A verified native copy flashes `Copied!` for 1000 ms; an
OSC-52-only send or a failure flashes its honest reason for 5000 ms. Copy-on-release,
`Ctrl+X`, and `/copy [N]` all report through that outcome. `/copy` copies the
last assistant turn (or the last N, oldest first, blank-line separated) and
emits **both** paths at once - the native clipboard write and `OSC 52` - through
the one base64/OSC-52 owner, so SSH/tmux fills the local clipboard through the
tunnel; only a verified native write earns `Copied!`. In the scrollback renderer
there is no pill, so the same outcome is a toast.

**Right-click paste is Windows-only and unmodified.** An unmodified button-2
press in fullscreen on Windows records a paste intent (consumed once, no
selection started), except when `TERM_PROGRAM` is `vscode` (case-insensitive).
Shift/Ctrl/Alt right presses and a press during a drag are not paste. The host
reads the clipboard through the one bounded reader hook and reports all three
outcomes.

**Pointer routing is one precedence table over recorded geometry.** Each frame
records a `PointerFrame` (tab cells, scrollbar geometry, drawer, editor caret
rows, transcript toggle rows, popup rows, OSC 8 link spans, extension modal/panel
hit boxes). A click resolves in the order drag capture -> chrome (overlay/picker,
tab bar, drawer, scrollbar) -> editor caret rows -> extension cells -> transcript
toggles (including the jump indicator and popup offers) -> OSC 8 links ->
renderer selection, and every hit-test reads that table instead of re-rendering
sections or widget trees. A hover motion that changes no visual state returns
`Quiet` and the loop requests no frame.

**`/fullscreen` mid-session preserves state.** The switch keeps the editor text,
the history draft-fence snapshot and index, the pending steer/follow-up queue,
and live toasts; it clears an active selection with a notice and never
re-dispatches the editor buffer. Scroll maps across: alt -> main records the
viewport's top document row (and its offset from the bottom) as the main-screen
anchor; main -> alt pins to the live bottom unless the main anchor was scrolled
up, then restores the offset from the bottom.

## Redraw forensics and the debug chord (gh #372)

**Main-screen redraw forensics.** With `LCA_DEBUG_REDRAW=1`, every call to
`MainScreenRenderer`'s full-render path appends one record to
`~/.lca/logs/tui-redraw.log` naming the branch that fired: `first render`, a
terminal width or height change with old and new values, `clearOnShrink` with
the current high-water mark, the deleted-lines moves (`deleted lines moved
viewport up`, `extraLines > height`), or a changed range above the viewport
(`firstChanged < viewportTop`). Each record also carries the previous and new
line counts and the frame height. The sink is injectable
(`MainScreenRenderer::set_redraw_log`) and the default path is derived from
`HOME`/`USERPROFILE`; unset or non-`1` costs nothing.

A **width violation** is never silent corruption. Before the defensive
truncation that keeps the frame addressable, the renderer logs a record naming
the terminal width, every offending row's index, its visible width and its raw
bytes, plus the contract a component broke (fit cells with `truncate_to_width`
or `splice_segment` before painting). The frame is still truncated so the
terminal stays in sync.

**Huge writes are chunked.** Every frame write is split into chunks of at most
1 MiB (`MAX_RENDER_WRITE_BYTES`), cutting only on UTF-8 character boundaries,
so a very tall or wide document cannot form one enormous write or split a
multibyte character.

**The global debug chord.** `tui.onDebug` defaults to `shift+ctrl+d` (pi's
`Tui.onDebug`), is listed by `/hotkeys`, and can be rebound or unbound in
`~/.lca/keybindings.toml`. It fires before every other input path and before
any focused editor, picker or modal sees the key, from either renderer, and
writes `~/.lca/logs/tui-state.json` (overwritten each press; an unset home
falls back to the OS temp directory). The JSON snapshot records:

- `screen`: renderer mode, terminal size and scroll offset;
- `focus`: top layer, keyboard owner, effective surface/field and explicit
  focus baton;
- `overlays`: every raised surface in the table's bottom-to-top order, with
  its layer and whether it is focused/top;
- `donors`: which live host contributors are wired (ambient regions, tool
  cards, editor component, UI events, fleet), panel/search visibility, tab
  count/active tab, pending messages and toast count;
- `viewport` and `cursor`: frame/document line counts, previous viewport top,
  max lines rendered, renderer cursor and hardware-cursor rows (alt screen:
  caret row/col and selection state), plus editor line/character counts.

The snapshot carries kinds, counts and coordinates only — no prompt, output or
credential text.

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
- **`$EDITOR` reads back through the editor contract**: a leading UTF-8 BOM and
  **one** trailing terminator (`\r\n`, `\n`, or `\r`) are stripped, never
  `trim_end`, so vim/nano's EOF newline adds no phantom blank line while a
  deliberate trailing blank line survives; an empty file is an edit (`Some("")`)
  and a failed editor is `None` (prompt unchanged). The child inherits stdio
  explicitly after the interface's reader is stopped; Rust's `Command::status`
  waits on the child handle and does not leave a console-input reader racing the
  editor for keystrokes on Windows. Every handoff restores the terminal even on a
  non-zero exit, spawn failure, or panic.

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

## Login rows, inspect-during-confirm, and live dialog text (gh #398)

- **One-key exact sign-in URL copy.** On the `/login` waiting screen and the
  `/mcp` sign-in screen, `app.message.copy` (`Ctrl+X`, read from the live
  registry so a rebind renames the hint) copies the authorization URL **byte
  for byte** - never the wrapped display rows - through the existing clipboard
  ladder (native write, else `OSC 52`). The hint row turns into
  `Copied URL to clipboard` in place for the toast window while the URL stays
  on screen. A `Ctrl+click to open`/`Cmd+click to open` label exists only when
  the terminal forwards `OSC 8`, and the label itself carries the link.
- **Cumulative login steps.** A finished step becomes history above the live
  prompt instead of being cleared; an answered field freezes to `> value`, a
  secret step renders as asterisks and never stores its plaintext in the
  history entry, and the trail is windowed from its newest end so the live step
  is never trimmed. An ending step (`Message`, `Esc`, cancel) spills the whole
  trail into the transcript.
- **Inspect during a confirm.** While a modal question holds the keyboard (the
  permission prompt, a host dialog / questionnaire, an extension modal, a
  login confirm), `app.tools.expand` (`Ctrl+O`) still toggles the startup table
  and tool cards and `app.thinking.toggle` toggles reasoning runs. The modal,
  its worker and the keyboard focus stay where they were; on a permission
  prompt the key also stands the auto-approve countdown down, like any other
  key (FR-UI-18).
- **Credential provenance in `/login` rows.** Rows name their source:
  `✓ env: VAR` (success), `✓ configured` (success), `• not configured` (muted),
  `• stored key did not resolve` (error), and a cross-type warning such as
  `• API key configured` when another credential kind already covers that
  provider. A neutral auth-type badge (`[API key]`, `[subscription]`,
  `[custom]`) is drawn only when the picker list mixes types; a uniform list
  omits it. Extensions declare their own state in the option's free-form
  `extras` (`credential_state` = `configured` / `env` / `unresolved` /
  `not_configured` / `not_required`, and `credential_env` for the variable
  name); rows that do
  not declare it (synthesized identity rows and user preset overrides) read the
  shared credential store (`session` record kind, `api_key`, `access`).
- **Dialog text follows the live theme.** Dialog and static chrome strings are
  composed from the live `Theme` at paint time rather than baked with ANSI at
  first build, so `/theme` and a terminal palette settle (`OSC 11` background
  rebuild of the `system` palette) re-colour them without rebuilding state.
  The extension/dialog multi-line editor keeps the full app `Editor` (undo,
  kill ring, paste, modes) and opens the external editor through the live
  `app.editor.external` binding: the default `Ctrl+X` then `Ctrl+E` chord, or
  one key after a rebind (pi's `Ctrl+G`); its legend names that binding and the
  saved text returns to the dialog draft, not the composer.

## `/reload`: the value every consumer reads (gh #637)

**A reload before the session's first record is a reload of a *pending* session**
(gh #122): the session has an id from the moment the interface opens and no log
until the first record, and `/reload` binds its id - it never reads or writes that
log, so there is nothing to "not exist yet". It reports success, and it creates no
session: a reload that materialized one would hand the reader an empty entry in
their resume list. `a_reload_before_the_first_record_writes_no_session` is the row.

`/reload` re-runs discovery without restarting (gh #130). It rebuilds the
registry, re-applies the run's tool selection, re-resolves the configured
provider/model (or enters the zero-model state with recovery hints), refreshes
the Chat command/dialog/completion tables and skill loadout, the agent config,
the compaction backend, the keybindings and the theme list - and the compaction
backend has **one owner**,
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

## Plan mode: read-only exploration, the badge, and the live plan HUD (gh #409 §4.1/§4.1b)

Plan mode is a turn-level state with four readers that must agree: the
model's instruction, the tool gate, the badge, and the HUD. One cell feeds
all four, and the badge's count is computed from the HUD's own steps.

- **Enter and leave** with `/plan` or `Ctrl+Alt+P`. The toggle is refused while
  any tab has a turn running: the mode is snapshotted into the turn's config at
  start, and a badge that flipped mid-turn would describe a guard that turn is
  not using. The change shows on the next frame; the session's log records it
  first, and a failed write leaves the mode unchanged with the reason in the
  transcript.
- **The badge** is in the footer's status row: `⏸ plan` while the mode has no
  plan yet, `[plan: n/m]` once its steps exist (including `0/m` on the turn
  that parses it). Both forms are one projection
  (`PlanSnapshot::badge`), the planning form is the warning role and progress
  the accent role, and the words carry the mode so a plain theme still reads it
  (NFR-28).
- **The model is told** in the turn's system prompt: plan mode is ON, it means
  read-only exploration, and `/plan` (or `Ctrl+Alt+P`) leaves it. The effective
  prompt is what compaction checkpoints and change detection compare, so a
  mode switch is not silently invisible there.
- **The guard** is the one callability predicate (`ExtensionRegistry::callable`)
  that declaration and execution already share. In plan mode a call is refused
  unless it is a read-only built-in (`read`, `list`, `glob`, `grep`, `skill`,
  `tool_search`) or an extension tool whose spec declares
  `read_only_hint: true` **and** whose extension's grants cannot write (`fs`
  read-write, `process`, `pty`, or `tools`). Mutating tools are withheld from
  the request and a stale call is answered with a refusal naming `/plan`; no
  permission question is asked, because nothing ran. Everything not classified
  read-only is mutating, including `shell`, which the host cannot prove
  harmless without parsing it.
- **Persistence is a record plus the plan itself.** A toggle or a choice
  appends a `custom` entry (`plan-mode`, `data.enabled`, `data.phase`, and
  `data.choice` for an answer) to the active session; the latest entry wins, an
  `off` entry clears the plan, and an old entry without `phase` reads as
  planning when `enabled` is true. The plan's steps are
  **not** a second record: they are the model's last `Plan:` block in the
  assistant records, with `[DONE:n]` folded in order. A resume re-derives the
  HUD from the **audit** view (a compaction can suppress both the mode entry
  and the assistant message from the display records), and a new session or a
  fork before the toggle starts off.

### The execute-choice (gh #409 §4.1 slice 3)

When a **clean** turn ends while the mode is planning and a plan is stored, the
interface offers four answers in one picker-shaped dialog (`plan mode`; the
whole `PlanChoice` vocabulary lives in `lca-protocol`):

| answer | phase after it | effect |
|---|---|---|
| `track progress` | `Executing` | the execution prompt runs as a turn now |
| `clear context first` | `Executing` | `/compact`'s own path runs first; the same prompt is queued on the compaction queue (gh #401) and runs when it finishes |
| `stay` | `Planning` | nothing runs |
| `refine` | `Planning` | nothing runs; the editor is the user's (the #397 draft rule - never auto-submit) |

The question is only asked when it means something: the turn's own stop is
`Ok`/`Stop` (a cancelled or truncated turn leaves a half-written plan), the
phase is `Planning`, a plan is stored (the HUD's own parser decides it), and the
turn belonged to the tab the reader is looking at (a background tab's turn
ending must not take the keyboard - gh #462/#635). While planning it is asked
again at each clean turn end, because `stay` is a pause rather than a decision,
and it is the only route back to executing that does not clear the plan first.

The four answers have **one owner** (`Chat::apply_plan_choice`), and the record
comes before the phase moves: a session that cannot append the `plan-mode`
entry refuses the choice and says why, exactly as the toggle does. A dismissal
is `stay` and is recorded as one, so the log never has to guess whether the
user chose the pause or just pressed `Esc`.

The phase is what the turn's guard reads (`PlanSnapshot::enabled()` is
"planning", not "a plan exists"), so `Executing` is the mode in which writes are
allowed again while the badge and HUD keep tracking:

- `Off` - no badge, no HUD, no plan (any plan is dropped);
- `Planning` - the read-only phase;
- `Executing` - writes allowed, `[plan: n/m]` and the HUD alive, `[DONE:n]`
  still folding.

`/plan` and `Ctrl+Alt+P` toggle between `Off` and `Planning`; pressed while
executing they stop the tracking and clear the plan (the notice says so). A
toggle also closes an open choice dialog.

### The plan HUD

While the mode is on and a plan exists, its steps paint above the editor in
the `footer` region: `✓` done (dimmed and struck through), `•` current (the
first step not done, accented), `○` pending (muted). The region's three-row
cap is the host's and is shared with extension footer rows; the HUD goes
first. A plan longer than three rows shows a **window** around the current
step (one before it, clamped) rather than always the first three, and a
finished plan shows its last three - the badge still counts the hidden rows.

The grammar is the model's, written down so formatting drift is visible:

- the header is a line whose whole content is `Plan:` (case-insensitive,
  optionally bold); the **last** header in a message wins;
- steps are the numbered lines that follow (`1. …`, `2) …`), with blank lines
  allowed before the first; a blank line or a non-step line after a step ends
  the block;
- a header with no numbered step, or a non-blank line before the first step,
  is **malformed** and produces a transcript notice naming the line and
  quoting it. An empty HUD is never the answer to a formatting mistake;
- a step's text has its Markdown emphasis and backticks stripped; the parsed
  list's **order** is the identity, not the literal number the model wrote.

`[DONE:n]` is the only way a row flips: the model emits it in its message
(text **or** reasoning), the host parses it 1-based over the parsed list, flips
exactly that row, and strips the marker from the transcript's display (the log
keeps it - it is the history a resume re-derives from). An out-of-range `n` is
a notice naming the markers and the plan's size, not a clamp onto a neighbour;
flipping a row twice is idempotent. Prose such as "step 2 is done" is not a
marker.

The mode is **interface-wide** rather than per tab: an interface-wide "on"
blocks every tab's writes, which is the safe direction, and each turn snapshots
it at start. Per-turn/per-tab scoping is a later change, and it needs the mode
to travel on the turn rather than on the registry.

### The delegate fleet HUD (gh #409 §4.2)

When the `delegate` built-in is enabled (`--tools delegate`), a live fleet row
paints in the same fixed `footer` region, after the plan HUD and before any
extension footer rows. The rollup is the **first** row and each worker occupies
one row, so two workers plus their total fit the region's three-row cap exactly
and the total is what survives a narrow frame:

```
fleet 2 workers · 3 turns · ↑320 ↓80 · $0.03
⏳ scout [scout] · 1 turn · ↑120 ↓30 · $0.01 · inspect the auth path ▸ read src/auth.rs
✓ reviewer [worker] · 2 turns · ↑200 ↓50 · $0.02 · check the tests
```

Each worker row carries its status icon (`⏳` running, `✓` done, `✗` failed,
`⏹` aborted), display name, the **role preset** in brackets (`scout`,
`planner`, `reviewer`, `worker` — gh #409 §4.2), turns, input/output tokens,
cost, task, a **recent-tools ring**, and the live `▸ <current tool>` suffix
while a call is in flight. The `Ctrl+O` report carries `- role: <role>` beside
the task. The role is the contract that governed the worker's prompt and tool
allowlist (see `docs/usage.md`); the row and report state it so a reader can
see what a worker was allowed to do. The numbers are the child's own
`usage`/`turn-start` events read from its `--mode json` stream, never an
estimate; the rollup sums the same snapshot so the header and rows cannot
disagree. A new turn or session starts with an empty fleet, so the previous
turn's rows leave with it.

The **recent-tools ring** (gh #409 §4.2) is the one-line summary of the worker's
tool history, taken from the same child `tool-call`/`tool-result` records the
`Ctrl+O` report lists:

```
⏳ scout [scout] · 4 turns · ↑120 ↓30 · $0.01 · inspect the auth path · ✓ grep · ✗ shell · ✓ write · +1 more ▸ read src/auth.rs
```

- **Recent = the tail.** At most the last **3** calls (`RECENT_TOOLS_CAP`),
  oldest first, newest last right before the live `▸` line. The full history
  stays in the `Ctrl+O` per-worker report.
- **How many fit is the row's width.** The base row and the `▸` suffix are paid
  first; the ring spends what is left, dropping the oldest kept call first and
  moving it into the hidden count. When the newest call itself cannot fit, the
  ring is omitted rather than clipped mid-entry.
- **`+N more`** is every call not in the ring (older than the cap plus anything
  dropped for width), muted. Four calls at a wide row show three entries and
  `+1 more`.
- **Status colours it through the transcript's vocabulary.** Each entry is
  `{glyph} {name}`: `✓` success for `ok`, `✗` error for `error`/`denied`, `✗`
  warning for `timeout`, `…` dim for `running` (NFR-28: the glyph carries the
  state under a plain theme). The in-flight call is the ring's running entry
  and the `▸ <current tool>` line names the same call, so the two cannot
  disagree.

The same `Fleet` snapshot holds **parallel** and **chained** fleets. A parallel
`delegate` call (at most **4** tasks; the cap is enforced before any child
starts, because each child is a full `lca` process with its own runtimes and
the editor plus parent must stay responsive on an 8 GB box) starts every
worker at once, each with its own isolated context, fresh session id and row;
the rollup sums all of them. A chain call (at most **8** sequential steps) runs
one worker at a time and passes each completed step's bounded summary into the
next step's prompt (`{previous}` is replaced when present, otherwise the
summary is appended under `Previous step summary:`). A failed or aborted chain
step stops the chain — the next step has no summary to act on — and the parent
result names the failed step and the steps that did not start; there is no
automatic retry in this slice (the failed worker's session id is in the result
for `lca --resume`). The parent always receives each worker's compact summary
plus the rollup, never a child's bulk.

**`Ctrl+O` expands the fleet** into per-worker Markdown reports rendered as
transcript content (scrollable in fullscreen, absent when collapsed): each
report carries the worker's task, status, turns/tokens/cost, resumable session
id, final summary and its top-level **tool history** (`name + one-line args —
status`, read from the child's own `tool-call`/`tool-result` JSONL records).
The same chord collapses them. Composition rule: `app.tools.expand`
(`Ctrl+O`) is one "show me the detail" chord and toggles **all** of its
existing surfaces — startup resources, transcript tool cards — **and** the
fleet reports together, additively; it never shadows the transcript toggle, and
with no fleet the old behavior is unchanged. The compact fleet rows remain in
the footer whether the reports are expanded or collapsed.

### The working caption: an override with an owner (gh #409 §4.4)

A transient caption can replace the separator row's `Working` word while work
runs: `── ⠋ Auditing OAuth flow… (esc to interrupt) ─────…`.

- **Who may set it.** The host only, through `Chat::set_working_caption(owner,
  text)` (or `clear_working_caption`). Extensions do **not** push a caption -
  their `status-line` region is a footer segment, and ADR-0003 rejects push
  imports. The delegate fleet uses the surface: a `delegate` call installs a
  `CaptionOwner::Fleet` caption derived from its arguments (`delegating: <task>`
  for one worker, `delegating N workers` for a parallel or chained fleet) plus
  the live bound interrupt key, while its workers run.
- **What it replaces.** Only the `Working` row's label; the spinner, row width
  and degradation ladder are unchanged. A more specific separator state still
  wins in its own words (`Retrying (n/m) in Ns...`, `Compacting (reason)`,
  `Summarizing branch`), and an idle row stays plain dashes. The caption is
  collapsed to one line and control characters are escaped like any other
  status text.
- **Restore.** The override is owned: `CaptionOwner::Turn` and
  `CaptionOwner::Fleet` are cleared by owner-scoped boundaries. The turn's end
  (`Separator::idle`, the same seam `TurnEnded` and `reap` use to rest the
  working indicator and freeze `WorkingEffect`) drops any caption, so it can
  never leak into the next turn; the fleet's delegate call finishing
  (`ToolFinished` for that call id, or `TurnStarted` clearing the fleet) drops a
  fleet-owned caption while the turn continues; `clear_working_caption` drops it
  immediately. Restore is computed fresh from the current `SeparatorState` and
  theme on the next frame - there is no cached label to put back, so a theme or
  state change made under the override is respected. The override lives on the
  tab's `Separator`, so a background tab's caption never shows on the visible
  one.

## Ambient regions: where an extension's rows sit (gh #407 §4.4)

An extension that declares `ui` can contribute two ambient surfaces; the host
pulls both per frame and keeps no copy of either.

- **`status-line`** is one segment in the footer's reserved status row. It shares
  that row with the turn-status cue, the update notice, the queued count and every
  other extension's segment (`chat_footer.rs` joins them). `none` contributes
  nothing; the row itself is native chrome and never collapses, which is gh
  #388's anti-jitter rule, so an empty region costs no cell but also reclaims no
  row.
- **`footer`** is at most three rows in total, appended to the fixed part of the
  document above the dock (`chat_render.rs`). The cap belongs to the region: the
  host takes the first three rows across all producers and stops, and elides each
  row to the frame width rather than wrapping it. The host's own **plan HUD**
  goes first while a plan is active (gh #409 §4.1b), then the **delegate fleet**
  rows while a delegate has run (gh #409 §4.2); extension rows fill what is
  left, in registry order. Two extensions compose, and disabling one or
  replacing it on `/reload` removes its rows on the next pull.

The view over the registry reads the **live** cell, not the handles captured at
startup, so `/reload` moves both the rows and the keys to the fresh set. The
layout arithmetic reserves the three footer rows and the one status row, which is
why the caps are the host's: a guest cannot grow the dock by returning more.

Update path: the pull is the path. A state change on a key needs no notification;
`lca:host/ui.request-redraw()` is for async work that lands between frames, and
the loop coalesces it through one-bit latches (`run_wake::Latch`) so ten calls in
one tick wake the loop once and paint one frame. With no interface mounted the
slot is empty and both ambient imports (`request-redraw`, `close-modal`) are
no-ops - the headless/print/JSON fence.

## Tool cards: an override supplies the rows (gh #407 §4.4)

A tool whose extension declares `capabilities.tool-renderer.tools` can replace the content of its transcript card. The host asks the guest's `tool-card.render` when it draws the row, passing the tool name, the arguments, the result content that exists, `expanded` (the reader's effective collapse state: per-card click over the global Ctrl+O) and `is-partial` (the call is still running). It lays the returned widget arena out with the same vocabulary and theme roles the ambient regions use, at the card's inner width, and replaces the generic header/preview with those rows. The host still draws the card's state-tinted band (`toolPendingBg`/`toolSuccessBg`/`toolErrorBg`) and keeps the collapse/expand state, so the guest cannot trap the reader in an open card.

Streaming is part of the contract: while the call runs the host asks with `is-partial: true` and the content received so far, and asks again with `false` when the result settles, so the preview grows with the output instead of appearing blank. A refusal, a trap, or an invalid arena falls back to the generic card for that card only - the transcript stays usable, the notice names the tool once, and the extension's denial journal records the failure once per tool. A guest that is not loaded at paint (disabled, removed by `/reload`, or no interface mounted) leaves the generic card silently. `/export html` snapshots the override's collapsed and expanded rows in the same view-state cell as the open cards and theme colours, so the exported page carries the card the reader saw.

## The composer can be redrawn, never replaced (gh #407 §4.4)

An extension declaring the `editor-component` world draws the composer's body rows: the host pulls its `editor.render(composer)` export once per frame with the draft text, caret row/column, inner width, row budget and focus flag, lays the returned widget arena out inside the same composer frame, and falls back to the app editor when no guest answers or the answer is invalid. It is **render-only**: keys never leave the host, so autocomplete and its popup, Escape and the focus hand-back, paste tiers, tab shortcuts, the overlay stack and the IME caret marker behave identically with an override installed. The app `Editor` stays the one owner of the draft and its undo/kill history - an override appearing, disappearing or `/reload` swapping it never discards what was typed. A refusal, trap or invalid arena (empty, dangling child or cycle) costs only that frame; the next good frame draws the override again. Headless/print/JSON mount no override at all.

The host's geometry follows the rows the composer painted this frame: click-to-focus (`editor_rect`), popup hit-testing (`popup_rect`) and picker anchoring (`composer_height`) read the drawn body height, so an override that returns a different row count than the app editor still lands every hit and keeps overlays above it. The IME caret marker (when the composer owns the keyboard) is placed at row `cursor-row` (clamped to the returned rows) and cell `cursor-col` of the returned rows; while an overlay holds the keyboard the guest gets `focused: false` and no marker is emitted for it.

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
