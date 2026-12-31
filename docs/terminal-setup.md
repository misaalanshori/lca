# Terminal setup

Most terminals work with LCA with no setup. Use this page when links,
images, colors, keys, or scrolling misbehave. LCA's terminal claims
are pinned by tmux-driven tests (the testing plan's terminal
sections), so a symptom here that survives the fixes below is a bug
worth reporting, not a configuration you missed.

## Pick a renderer first

Two renderers, one toggle. The scrollback renderer (the default)
appends to the real terminal scrollback: native selection,
scrollbar, right-click paste, and `Ctrl+V` work by construction. The
alt-screen renderer (`/fullscreen`) pins a dock — separator, notice,
queue, editor, footer — over a scrolling transcript with its own
scrollbar; `End` jumps back to the live bottom. If mouse or scroll
acts strangely, say which renderer you are in; they own different
halves of the input stack.

**A finished selection survives leaving the window** (gh #374 gap 2).
Drag-select a command in fullscreen, release the mouse, then `Alt+Tab`
to a browser to paste: the highlight is still there when you come back,
because the terminal reports the focus change *after* your release and
LCA keeps a selection that a finished gesture produced. An interrupted
drag is different — a press you never released while the window lost
focus keeps nothing, because a half-dragged highlight has no coherent
range to restore. Returning to the window resumes nothing: no scroll
drag, no auto-scroll, no press. A copy works the same either way, so
`Alt+Tab` → paste still gets the bytes.

**A double- or triple-click is an anchor, whichever way you drag** (gh #374
gap 3). Double-click a word and drag left, or up to a previous line: the word
you clicked stays selected and the range grows from its far edge, so the copy
runs from the word you dragged to and ends with the word you grabbed. Dragging
back past it again restores exactly what dragging straight there would have
given. A triple-click behaves the same way by whole lines. Double-clicking and
then dragging *towards* the far side is unchanged.

**Switching renderers keeps your place** (gh #374). `/fullscreen` preserves the
editor draft and history snapshot, the pending queue, and live toasts; an active
selection clears with a notice because the two renderers use different
coordinates, and the scroll position maps across (fullscreen's top document row
becomes the scrollback anchor, and returning pins to the live bottom unless you
were scrolled up).

**A copy says what actually happened** (gh #374 gap 4). There are three
confirmations, and only one of them claims success:

| what happened | what it says | how long |
|---|---|---|
| a clipboard write verifiably succeeded | `Copied!` | ~1000 ms |
| only `OSC 52` could run, and the terminal may ignore it | `? copy sent as OSC 52 - the terminal may have ignored it` | ~5000 ms |
| no clipboard was reachable at all | `✗ could not copy: no clipboard here (try /fullscreen)` | ~5000 ms |

In fullscreen the confirmation is a reverse-video pill composited at the top-right
of row 0, above the selection highlight. The middle row is the one that matters:
`OSC 52` is a request to the terminal, and some terminals (`macOS`
`Terminal.app`, `tmux` with `set-clipboard off`) accept it silently and do
nothing. A finished copy and a silently dropped one used to look the same; they
no longer do. The two caveat-and-failure notices stay on screen longer than the
success, because they are what you have to read. Nothing here depends on colour
alone - each row carries its own mark and its own words.

**`/copy [N]` sends both paths at once** (gh #374). `/copy` copies the last
assistant turn; `/copy N` copies the last N turns, oldest first, separated by a
blank line. Unlike the copy ladder's fallback order, `/copy` **always** writes
`OSC 52` to stdout as well as trying the verified native clipboard, so an
SSH/tmux session populates the local laptop clipboard through the tunnel. The
flash is still honest: `Copied!` only when the native write succeeded; an
OSC-52-only send shows the unverified reason. If a terminal shadows the
clipboard (`tmux` with `set-clipboard off`, or a terminal that refuses OSC 52),
the native path is the only verified one; the reason line tells you the outcome
is unknown rather than claiming success.

**Right-click pastes in fullscreen on Windows** (gh #374 gap 4). Windows Terminal
and `conhost` users expect a right-click to paste, and in fullscreen LCA used to
ignore it (worse, it started a selection). It now pastes the clipboard into the
composer on an **unmodified** right-button press (Shift/Ctrl/Alt are not paste),
and says `✓ pasted from the clipboard` - or `✗ nothing to paste: the clipboard is
empty or unreadable` when there is nothing there. Two exclusions: it is Windows
only (macOS and Linux terminals give the right button other meanings), and it is
off inside VS Code's integrated terminal (`TERM_PROGRAM=vscode`), which has its
own right-click behaviour that LCA must not shadow.

**Exiting fullscreen hands the whole session back to the terminal**
(gh #374 gap 1). Quitting while in fullscreen (`/exit`, `Ctrl+D`)
writes every row the session has — not just the ones on screen, capped to
the newest 5,000 rows so a pathological session cannot stall exit — into
the real scrollback, with its colours, so the transcript you can scroll
through afterwards is the whole conversation and not a colourless
24-row tail. The editor's painted caret cell is cleared first, not left as
a stray reverse-video block. Two things are therefore absent from what you
get back, deliberately: the fullscreen chrome (the session tab bar, the
app-drawn scrollbar, any dialog or toast that happened to be open) and LCA's
own in-band markers (only `OSC 133` zone prefixes and the caret marker are
stripped; SGR colours and OSC-8 links remain). The terminal's own scrollback
and scrollbar take over from there.

### Scrollback toasts, height resizes and `terminal.clear_on_shrink` (gh #372)

In scrollback mode a toast floats over the **visible frame**, not the session
document: the painter takes the bottom `height` rows before splicing the
top-right confirmation, so the row index always addresses the screen. A toast
appearing or expiring repaints only its own row; it never triggers a full clear,
and `ESC[3J` never wipes the scrollback. A short transcript with no overlay open
is not padded up to the terminal height, so nothing leaves a block of trailing
blank rows behind. Padding is only for an overlay that needs the bottom edge.

On Termux (`TERMUX_VERSION` set), showing or hiding the soft keyboard changes
the height by 10–15 rows. A **height-only** resize there re-anchors the viewport
and takes the differential path without a full clear, so the screen and
scrollback survive; a width change still rebuilds because wrapping changed.
Other terminals keep the full height-change render.

`terminal.clear_on_shrink` is off by default. When on, a scrollback frame whose
document becomes shorter than the rendered high-water mark performs the full
clear-and-repaint so emptied rows do not linger (that path clears the screen and
scrollback before repainting the current document), then resets the high-water
mark to the new length. Growth or a frame merely equal to the mark never
triggers it. It is a scrollback-only setting; fullscreen repaints its viewport
anyway.

## Links, images, colors, progress

LCA detects these automatically. Override only when detection is
wrong (a proxy or multiplexer in the path), and only toward
something the whole path supports — forcing a capability the
terminal lacks corrupts rendering.

| Feature | Auto behavior | Override |
|---|---|---|
| Hyperlinks (OSC 8) | On in known-capable terminals, off under `screen`, follows the tmux client's own features | `LCA_HYPERLINKS=1` forces on, `=0` forces the `text (url)` fallback |
| Inline images | Kitty and iTerm2 protocols detected | `terminal.show_images=false` drops image rows; `terminal.image_width_cells` caps the width (default 60); `images.auto_resize=false` sends originals |
| Colour depth | Detected: 24-bit when `COLORTERM` says `truecolor`/`24bit`, palette indices for a `256color` `TERM`, the sixteen ANSI codes otherwise, nothing for `TERM=dumb` or a pipe (gh #600) | `LCA_COLOR_DEPTH=truecolor\|256\|16\|none` forces a rung; `ui.color=never` forces plain text |
| Taskbar progress (OSC 9;4) | On while the agent is busy — a turn, a background `/compact`, or a `!`/`!!` run — refreshed once a second (gh #369) | `terminal.show_progress=false` silences it |
| Tab status (OSC 7501, gh #213) | On after the terminal answers the support query; off under `screen` | `LCA_PROGRAM_STATUS=1` forces reports, `=0` silences them |
| Tab title spinner (gh #369) | Off by default; opt-in animates the title while the unified working condition holds | `terminal.title_spinner=true` enables it |
| Spinner frames (gh #388) | The editor border and title spinner use pi's ten braille frames on the 125 ms pulse | `ui.spinner_frames="●"` is static (no timer); `ui.spinner_frames=""` hides the glyph and mounts no timer |
| Completion notification (gh #369) | Off by default; opt-in emits OSC 777 / OSC 99 (Kitty) / OSC 9 (iTerm2), tmux-wrapped | `terminal.notify_on_complete=true` enables it |
| Theme light/dark (OSC 11 + `CSI ? 996 n`, gh #379) | Asked once at startup and closed with a `DA1` sentinel (`ESC [ c`), which every terminal answers whether or not it reports colours. The theme is chosen from `COLORFGBG`/defaults **immediately**; a colour answer refines it when it arrives, including one that arrives late over a slow link. Once the sentinel has closed the query, an `OSC 11` printed by another program cannot repaint the palette | No key: `ui.theme` pins a theme and stops the refresh |

The same capability decides whether an image **fallback** is clickable. On a terminal without inline graphics — tmux, most editors' terminals — an attached image renders as `[Image: ~/pics/chart.png [image/png] 320x240]`, and when hyperlinks are available that label is wrapped in an `OSC 8` link to `file:///…/chart.png`. Below it the ladder does not need a second answer: the visible text is identical either way, only the wrapper differs, and the URL is percent-encoded (`/` literal, a space as `%20`, non-ASCII as UTF-8 bytes) so a path with a space still opens. The link is offered only for a path that still exists: a pruned attachment falls back to the plain label, because a link that opens nothing is worse than the label it replaced.

`terminal.hyperlinks`, `terminal.images`, and `terminal.true_color`
exist as accepted-but-inert keys (pi's names, gh #82): detection
lives below config's reach, so they parse and do nothing. The
environment variable (hyperlinks) and the keys above are the real
controls.

### Sign-in URLs over SSH and tmux (gh #398)

A sign-in URL is 180-300 characters, so it wraps across three to five rows. On a
local desktop that is fine - the terminal opens it on click. Over SSH or in tmux
without hyperlink forwarding it is not: dragging the mouse across those rows
copies the hard newlines at the wrap seams plus the modal's padding, and the URL
you paste into the browser is broken. Before, you had to retype it.

Now both places a sign-in URL appears - `/login`'s waiting screen and `/mcp`'s
sign-in screen - offer:

- **one key to copy the exact URL**. The binding is `app.message.copy` (`Ctrl+X`
  by default, shown live - a rebind changes the hint). What lands on the
  clipboard is the URL and nothing else: no newline, no padding, no truncation
  marker. A 264-character URL copies as 264 bytes.
- **in-place confirmation.** The hint row becomes `Copied URL to clipboard` for a
  few seconds, where you were looking, and the URL stays on screen. If no
  clipboard is reachable the notice says so instead of claiming success.
- **`Ctrl+click to open`** - a short label that *is* the link - but only when the
  terminal forwards `OSC 8`. Where it does not, the label is not drawn: a hint
  you cannot follow is worse than no hint. The copy key works either way, which
  is why it is always offered.

In fullscreen (`/fullscreen`) a copy can also go out as `OSC 52` when no native
clipboard is reachable, which is the usual case on a remote box. That path is
unverified by nature, and the notice says so.

### Tab status (gh #213)

LCA reports its lifecycle over the [Program Status Protocol (OSC 7501)](https://www.superlogical.com/rex/docs/build/program-status) — `working` while the agent is busy, `blocked` while a modal waits for you, `done` / `error` when the turn settles, `idle` while the editor waits, `clear` on shutdown — so tab bars and dashboards can badge it. Reports carry only the state and `app=lca`, never prompt text or output. Unknown 7501 traffic arriving on stdin is swallowed, never typed.

`working` covers more than a turn (gh #369): a background `/compact` summarizing context and an inline `!`/`!!` shell run are both work you started and are waiting on, so they badge `working` too. `blocked` likewise covers every modal that waits on you — permission, secret, picker, grant, provider-switch confirm, dialog, background login, and the `/extensions` install-consent prompt; the list is one table in the source (`BLOCKED_MODALS`) rather than a hand-kept condition, so a new modal cannot be forgotten silently.

States are emitted on transition only, never per frame, and a repeated frame writes nothing. A suspend/resume (`$EDITOR` via `Ctrl+X Ctrl+E`), a `!` shell handoff, and a suspend (`Ctrl+Z`) clear the badge on `stop`; the interface forgets its cached badge state across the handoff and re-emits the live state on the next tick, so returning from the child does not leave the tab blank for the rest of the session.

### Ambient title and completion notifications (gh #369)

Two further ambient signals are **off by default** and enabled per key in `docs/configuration.md` (both appear in `/settings`):

- **`terminal.title_spinner=true`** — while the unified working condition holds (a turn, a background `/compact`, or a `!`/`!!` run), the terminal title changes to `⠋ lca — <workspace> — working…` and advances one braille frame per 125 ms. The pulse rides the existing gated animation timer (at most 8 changes a second; behind a modal/overlay the frame freezes, and headless/print/JSON runs never mount it — the same fail-closed rule the separator spinner follows). On settle the idle title returns as `lca — <workspace> — <short-session-id>`, which is also the idle title everywhere else so window managers and tab bars can tell concurrent sessions apart. Titles carry only the workspace and short id, never prompt or output text.
- **`ui.spinner_frames`** — comma-separated spinner glyphs for the editor border and the title spinner (default `⠋,⠙,⠹,⠸,⠼,⠴,⠦,⠧,⠇,⠏`). Two or more animate on the existing 125 ms pulse; one entry is static and empty draws no spinner and runs no animation timer, while the border still says `Working`/`Retrying`/`Compacting` in words and a retry countdown still ticks each second. Applies live and is offered in `/settings`. Motion silencing is separate from `terminal.show_progress`, which owns OSC 9;4.
- **`terminal.notify_on_complete=true`** — a finished or failed turn emits a desktop notification: OSC 777 (`\x1b]777;notify;…\x07`) by default, OSC 99 under Kitty (`KITTY_WINDOW_ID`), OSC 9 under iTerm2 (`TERM_PROGRAM=iTerm.app`). Under tmux (`TMUX` set) the sequence is wrapped in the DCS passthrough envelope (`\x1bPtmux;` + ESC-doubled payload + `\x1b\\`) so the multiplexer forwards it. The body is a fixed outcome line plus the short session id only (`Turn finished — session <id>`, `Turn failed: run /login — session <id>` for auth failures, `Turn failed: run /compact — session <id>` for context overflow) — provider error text, prompts, output, and file contents never enter it. Aborted turns notify nothing (the user was looking). Both keys apply live.

### Taskbar progress keepalive (gh #369)

`OSC 9;4;3` is re-emitted once a second while the indicator is active. Terminal emulators put a watchdog on the sequence (~10–15 s) so a crashed CLI does not spin a taskbar forever; a single write at turn start therefore lost the indicator on any turn longer than that, which is most of them. The refresh comes from the interface's existing 50 ms tick — no new thread — and stops with the turn: once the indicator is off nothing is written again, because an idle interface never repaints. `set_progress(false)` and `stop()` write the `OSC 9;4;0` clear immediately.

## The caret and IME input

The caret is painted into the row rather than left to the terminal (ADR-0037),
and a zero-width marker beside it tells the engine where the insertion point
is. That marker is what a CJK or emoji input method uses to place its candidate
window, and **exactly one is live per frame: it belongs to the field that owns
the keyboard.**

With a picker, search or modal open - `/model`, `/resume`, the `/extensions`
filter, `/settings` search and inline edit, `/tree` bookmark editing, the masked
`/login` field, `/mcp` sign-in, a host dialog's input or select, or the `Ctrl+R`
transcript search - the candidate window follows *that* field, not the
composer. A surface that takes keys but has no text field (a `[y/n]` confirm, a
permission prompt) leaves the composer's marker where it is: the renderer has no
markerless-frame contract yet, so a frame without one desynchronises the
main-screen cursor row rather than merely misplacing the window. On the plain
theme the marker is the hardware cursor's only anchor, because there no caret is
painted (FR-UI-5).

## `@` file completion

Typing `@` opens a fuzzy file list for the workspace; the text after it is the
query. It walks breadth-first with a bounded budget - 2,000 entries, 256
directories, and at most 200 entries from any one directory - so a nested file is
reached even when a wide directory sits beside it (gh #502). Each level is visited
in sorted order, so the same tree gives the same suggestions on every machine
rather than depending on how the filesystem happens to list a directory.

The walk is rooted at the **workspace**, so `~/.lca` only appears when it is
genuinely inside the project - what makes it show up in a scratch `HOME` whose
project sits at that `HOME`'s root.

`.git`, `target` and `node_modules` are skipped.

## Keys and pasting

LCA reads extended keys where the terminal sends them and degrades
where it does not: `Ctrl+J` is the newline alternative when
`Shift+Enter` never arrives, `Alt+P` cycles models back where
`Ctrl+Shift+P` is eaten.

**On Apple's Terminal.app, `Enter` inserts a newline instead of submitting**
(gh #367). It drops the Shift modifier from
`Shift+Enter`, so it arrives as a bare `\r` — byte-identical to `Enter` — and the
information is gone before LCA sees it. No byte pattern can tell the two apart, so
LCA decides what `\r` *means* there and prefers the recoverable outcome: an
accidental newline costs one keystroke, an accidental submit sends a half-written
prompt to a paid model and loses your place. To submit there, bind another key to
`tui.input.submit` in `~/.lca/keybindings.toml` — for example

```toml
tui.input.submit = ["enter", "ctrl+s"]
```

The Windows console reports Shift, so there `Enter` sends and `Shift+Enter` gives
a new line.

`/hotkeys` shows what the editor is actually accepting. To keep `Enter` submitting
and skip the policy entirely, set `LCA_SHIFT_ENTER=0`; `=1` forces the newline
behaviour on any terminal, which is how the fallback is demonstrated on a machine
that is not a Mac. The detection is scoped: on any other terminal `Enter` submits
exactly as it always has. Where the terminal *can* report Shift — Kitty keyboard
protocol or xterm `modifyOtherKeys` — `Shift+Enter` inserts a newline whatever this
policy says, and `\`+`Enter` keeps working everywhere. On Windows the console
knows Shift from the key record itself, and that answer belongs to **one
keystroke** (gh #638): a `Shift+Enter` cannot make the next `Ctrl+M` or a
fast-typed `ok`+`Enter` insert a newline instead of submitting. Bracketed pastes land intact (tmux's CSI-u
re-encoding of control bytes inside a paste is decoded, so a pasted
newline is a newline, not a submit). Remap anything in
`~/.lca/keybindings.toml` (`/hotkeys` shows the effective map,
`/reload` applies an edit without restarting — editor bindings
included; see [Configuration](configuration.md#key-bindings)).

Every single-line text field — the picker search boxes, the `/extensions` filter,
the masked secret field, the transcript search — takes **parsed text**, not raw
input bytes. That distinction matters when a terminal sends an escape sequence: a
key the field does not handle (`Left`, `PageUp`, `End`) is not text, so it does
nothing rather than typing a fragment. Before, `/extensions`' filter scanned the
raw payload for its first printable character, and since a sequence begins with
`ESC` and continues with `[`, an arrow key typed `[` — a few presses left `[[[`,
which matches nothing (gh #329).

A **typed** `[` is still text, so filtering for `[draft]` works; and a bracketed
paste fills the field with its payload whether the terminal delivers it whole or in
pieces.

### A paste whose end never arrives still expires (gh #638)

A bracketed paste starts with `\x1b[200~` and ends with `\x1b[201~`. If the end
marker is lost - an SSH hiccup, a tmux detach, a sender that writes one marker and
not the other - the parser used to stay inside the paste **for ever**: every later
byte, `Ctrl+C` included, was appended to a buffer nothing delivered, so the
interface looked frozen and the only way out was killing the process.

Two promises now hold, and both are about recovery rather than about pastes:

- **An open paste goes quiet for 500 ms and then is delivered.** The window is
  measured from the last byte that arrived, so a long paste still transferring is
  never cut short; only one that has stopped is ended. The text you pasted is
  delivered **as a paste** (the terminal already handed it over; throwing it away
  would lose it), and the composer takes it exactly as it takes a normal paste. A
  stray `\x1b[201~` that turns up afterwards is an unknown sequence and is ignored,
  so it cannot type into your prompt.
- **`Ctrl+C` inside a paste is an interrupt, not text.** `\x03` is the one byte
  where "we are pasting, so take it literally" is wrong - it is the keystroke you
  reach for when something looks stuck - so it ends the paste (everything before
  it is the paste) and then does what `Ctrl+C` always does. Outside a paste,
  nothing changes: a `\x03` in a file you paste through the terminal is still
  read as a paste's content only if it arrives **before** the marker pair closes,
  which is exactly the case this rule ends.

Nothing else about pasting changes: a paste with both markers is verbatim, tmux's
CSI-u re-encoding inside a paste is still decoded, and a multi-line paste never
submits.

The same rule protects the **prompt** from the terminal's own answers. Startup
queries (keyboard flags, device attributes, background colour) can be split across
two packets by a slow SSH link or by a multiplexer, and a half-arrived answer used
to be typed into the composer as literal `[?62;1;2c`. A fragment that could be the
start of a reply LCA asked for is now dropped instead, along with the tail of that
reply; anything not shaped like one of those replies - including a pasted escape
sequence - is still delivered as your input (gh #366).

### Completion triggers: `/`, `@`, and extension prefixes

Three things complete in the prompt editor, and they never compete:

- **`/` at the start of the line** completes commands (built-in, prompt
  templates, extension commands) and their arguments.
- **`@` after a space** completes workspace files, `Tab` drills into a
  directory and stays open, `Enter` commits a file and adds a space.
- **`#`** completes **issue numbers** from the `gh` CLI in the current
  repository: `#12` offers `#12`, `#123`; `#redact` searches titles. Rows
  read `#12  [open] the title  [issues]`, and accepting one inserts `#12`.
  An installed extension granted `autocomplete.trigger` can own `#` (or a
  namespaced word such as `issue:`) instead, rendering its rows in the same
  popup with `[extension: <name>]`; it may also add other prefixes.

The `#` provider is an in-process consumer of the trigger seam: an
autocomplete provider declares the prefix(es) it owns and handles those
tokens itself, delegating everything else to the built-in provider — so a
trigger can never shadow `/`, `@`, or paths. Collisions between triggers are
longest-prefix-first. `#` requires the GitHub CLI on `PATH`; without it (or
outside a GitHub repository) the popup shows one dim `(unavailable)` row
naming what to do instead of failing silently, and `Escape` dismisses it.
Every trigger's query has a hard deadline (3 seconds) and a 20-row cap: a slow
or oversized answer becomes one dim `(unavailable)` row naming the reason,
never a frozen editor. Typing inside one token reuses the previous answer, so
it costs no work and no repaint, and a newer keystroke supersedes an in-flight
query so stale rows never paint.

## tmux, multiplexers, and SSH

Running inside tmux is supported and tested: mouse clicks on tool
cards, bracketed paste, and the hyperlink ladder (which follows the
tmux client's own features) all work through it. Over SSH, prefer a
modern terminal on the local end; the capability detection runs
against the far end's report, so a dumb `TERM` export on the remote
side is the usual culprit when colors or keys degrade.

### Modified keys and `extended-keys`

tmux reports `Ctrl+Shift+<key>` and `Shift+Enter` only when
`extended-keys` is on, and it is **off by default**. That is a quiet
failure: the key never arrives, so the editor looks broken rather than
the terminal — `Shift+Enter` inserts nothing and `Ctrl+Shift+P` does
not cycle models.

lca checks this at launch and, when tmux is misconfigured, says so in
the header's detail section (`ctrl+o`) — with the command, the file and
the reason:

```
tmux extended-keys is off, so Ctrl+Shift chords and Shift+Enter never reach lca.
Add `set -g extended-keys on` to ~/.tmux.conf, then restart tmux - `source-file`
reloads only part of the config.
```

```
set -g extended-keys on
```

Then **restart tmux**, not just source the config: `tmux source-file`
reloads bindings but not this option, and a reader who only sourced it
would conclude the advice does not work.

The notice is **silent when tmux is fine**, silent when the check
cannot run (no `tmux` binary, a refused or slow query), and suppressed
by `quietStartup`. Outside tmux it costs nothing at all — no
subprocess is started. It never prints into the conversation: it lives
in the header, so it does not push your first message down or linger in
scrollback.

**`extended-keys-format` is not a defect here.** pi prefers `csi-u`;
lca reads both of tmux's encodings, which was checked against tmux's
own documented sequences (the `xterm` form `ESC[27;6;65~` and the
`csi-u` form `ESC[65;6u` for `Ctrl+Shift+A` both parse). The notice
mentions pinning `set -g extended-keys-format csi-u` as *stability*
advice — so the encoding you rely on does not move with a tmux
release — never as the thing that fixes a broken key.

## Windows and ConPTY

On Windows, shell commands reach the child through temp script
files, never argv (quoting corrupts `"` otherwise); Git Bash is
found by known install paths, then pwsh, powershell, cmd
([platform notes](platform-notes.md)). If your terminal is ConPTY,
read the platform notes' ConPTY section first — scrollback and path
quirks there are terminal bugs LCA works around, documented per
case.

## When it still misbehaves

Run with `--verbose` (tracing to stderr) or read
`~/.lca/logs/lca.log` (bounded, rotates at 1 MiB). The log level
follows `LCA_LOG`, then `RUST_LOG`, then `warn`. Include the
renderer, the terminal (and tmux/client versions), and the relevant
log lines in the report.

For a redraw bug, `LCA_DEBUG_REDRAW=1` appends each full-redraw branch
reason and any width-violation forensic record to
`~/.lca/logs/tui-redraw.log` (see [the interface contracts](tui.md#redraw-forensics-and-the-debug-chord-gh-372)).
The global `tui.onDebug` chord (`Shift+Ctrl+D` by default, rebindable in
`~/.lca/keybindings.toml`) writes a live state snapshot to
`~/.lca/logs/tui-state.json` from any screen, before the focused editor,
picker or modal sees the key.
