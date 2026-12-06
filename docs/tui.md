# The interface: the contracts the code pins

The design record is ADR-0036 (the engine port), ADR-0037 (why the interface is
ours) and ADR-0038 (steering); the keys a reader presses are in
[`terminal-setup.md`](terminal-setup.md). This page is the third thing: the
*behavioural* rules the interface guarantees, each of which is enforced by a
function and pinned by rows. When one of them changes, this page changes with it.

## One overlay order

Every overlay is named once, bottom first, in `crates/lca-ui/src/overlays.rs`
(`OVERLAYS`), and everything derives from it: which surface is on top
(`Chat::top_overlay`), which `Layer` rung it belongs to (`OverlayKind::layer`),
and what a tab switch dismisses (`overlay_registry::close_tab_overlays`, which
runs each surface's own canceller rather than clearing a field).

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
