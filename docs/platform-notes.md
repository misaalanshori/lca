# Platform notes

Version 0.1, 2026-09-20.

This is the collection of per-platform behavior a contributor needs and would otherwise learn by hitting it in CI. The requirements and design document states what must work on each platform; this document states the specific reason it doesn't work by default and what makes it work. Read this before touching path handling, process spawning, or the loopback listener on any platform other than the one in front of you.

**Where the agent's data lives: `~/.lca`, on every platform (R7, 2026-10-01).** Sessions, extensions, credentials, `grants.json`, state, temp, themes, `ui.json`, and `config.toml` all sit under one home dot-directory, pi's `~/.pi` shape. `HOME` decides it; `USERPROFILE` is the Windows fallback when `HOME` is unset. **This moved** from the platform conventions this document used to describe - `~/.local/share/lca` and `~/.config/lca/config.toml` on Linux, `~/Library/Application Support/lca` on macOS, `%APPDATA%\lca` on Windows - because "where is my data" should not need a platform table to answer, and the owner's own agent could not find its state on Windows. **There is no migration code:** the old directories are left exactly as they are, and a user who wants the old sessions copies them across by hand (`cp -a ~/.local/share/lca/sessions ~/.lca/` and so on; on Windows, `xcopy /E /I "%APPDATA%\lca" "%USERPROFILE%\.lca"`). The old paths are also named in `CHANGELOG.md`. `docs/configuration.md` carries the path reference for each key.

## Linux

The release targets are `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, not the `-gnu` targets, per NFR-8. musl gives a genuinely static binary with no dynamic dependency at all; glibc's static linking has real, known gaps, most notably around NSS-based name resolution, that make it the wrong default for a binary meant to run unmodified across arbitrary distributions.

Session and extension state, the user configuration, and every other agent-owned file live under **`~/.lca`** (R7). The `fs` capability's `home-config` scope still resolves to `$XDG_CONFIG_HOME` or `~/.config`, the directory an extension reads *another tool's* login from; the agent's own tree is not under it on Linux, and the state-directory exclusion in the capability catalog refuses every resolution that would enter `~/.lca`, with one bounded exception: the active session's `temp` scope resolves to `~/.lca/tmp/<session>` and nowhere else in the state directory, confined by the same root check that contains every other scope.

The loopback OAuth listener binds `127.0.0.1` specifically, not `0.0.0.0` or `::`, and this is worth stating explicitly because it's an easy default to get wrong when a framework's "bind a local server" helper defaults to all interfaces. Binding all interfaces on a machine with no firewall would expose the callback endpoint, briefly, to the local network, which is exactly the class of mistake `net-local`'s own design in ADR-0011 is trying to keep separate from ordinary network access.

Over SSH there is no browser to open and often no URL to click (OSC 8 does not survive every multiplexer), so the OAuth waiting screen names its way out: `ctrl+x` copies the sign-in URL through the copy ladder - an in-process write through `arboard` (gh #406: the same backend the clipboard *image* read uses, which handles Win32 contention, the macOS pasteboard and X11 `INCR` itself; the helper-per-copy ladder that shelled out to `wl-copy`/`xclip`/`xsel`/`pbcopy`/`clip` is gone), else an OSC 52 write that works over remote SSH and tmux but is reported unverified, because the terminal may silently block it (testing plan §14). A headless box - SSH, a container, `DISPLAY` unset - is the case the ladder was built for: the in-process write fails, OSC 52 takes over, and the notice says which step ran rather than claiming a copy that did not happen. Both halves of this ladder have been driven in a real tmux pane with `DISPLAY` unset; the OSC 52 payload in the raw stream decoded to the copied text. Paste the callback URL back when the quiet period offers the manual field, and the flow completes without the loopback listener ever seeing the browser.

Process cancellation, per ADR-0014, kills a shell command's process group, not just the immediate child, since a shell command frequently forks its own children and killing only the parent leaves orphans running. This needs `setsid` or an equivalent at spawn time so the spawned process has its own process group to kill. The kill itself must pass the group as `kill -9 -- -PGID` with the `--` separator: procps `/bin/kill` before 4.0.5 (Ubuntu 24.04 ships 4.0.2) truncates `-<pgid>` to its first digit (upstream issue #354, fixed in 4.0.5), so a pgid starting with `1` becomes `kill(-1, SIGKILL)` - every process of our uid, which on CI includes the test runner and the agent and reads as a silent 30-minute hang (2026-10-15). All group kills go through one helper (`lca-tools` `kill_process_group`) with a `pgid > 1` guard so `-0`/`-1` stay unreachable.

### Termux (Android): the soft keyboard resizes the terminal (gh #372 bug 3)

Termux is Linux, but its soft keyboard changes the terminal height by 10-15 rows every
time it shows or hides. The scrollback renderer used to run a full re-render on every
height change (`\x1b[2J\x1b[H\x1b[3J`) to re-align the visible viewport, so on Termux
that wiped the screen **and the scrollback** repeatedly - the transcript the reader was
looking at disappeared every time they touched the prompt.

So a **height-only** change is exempt on Termux: a height change does not invalidate
wrapping, so the visible viewport can re-anchor without a rebuild. The exemption is
narrow by construction - `width_changed` is decided first and still rebuilds, because a
rotation or a genuine resize really does change wrapping, and there is a row that fails
if a width change on Termux stops rendering.

The detection is `TERMUX_VERSION`, which is Termux's own variable. Deliberately **not** a
`TERM=screen` heuristic: tmux and GNU screen also report `screen`, and neither has a soft
keyboard resizing the pane under the application.

### A resize during a tty handoff (gh #522)

The three tty handoffs - `$EDITOR` (Ctrl+X Ctrl+E), an interactive `!` command, and
`Ctrl+Z` suspend - are the same sequence: leave the screen, `terminal.stop()`, run the
child with the tty, `terminal.start()`, enter the screen. While the child owns the
terminal nobody reads, and on **Unix** the resize signal (`SIGWINCH`) is not delivered to
a process that has no reader waiting for it - so a resize in that window is not merely
late, it is unobserved.

`stop()` joins the reader thread and `start()` spawns a fresh one, and that reader seeds
its own `last_size` baseline from `sys::terminal_size()` on its first pass. So the size it
finds is not a *change* from anything it remembers, no resize fires, and the interface
keeps composing frames at the width it recorded before the handoff. Measured in a real
140-column pane with an `$EDITOR` that sleeps 2 s, resized to 60 columns while the child
ran: three trials of three left the resumed frame with a 140-cell editor cap wrapped by
tmux into `╭───` plus a continuation row. The same resize with **no** handoff was clean
5 of 5, so the window is the cause, not the resize path.

**The rule that follows: a resume re-derives the frame's size from the tty.** `start`
calls `ProcessTerminal::adopt_current_size`, which re-reads `TIOCGWINSZ` and fires the
resize handler only when the size actually moved - after installing the handlers, so the
notification reaches the loop rather than the previous frame's no-op. The size is one
fact with one owner (`shared.cols`/`rows`); the reader mirrors it, which is what makes
re-seeding it at resume correct instead of a second source. A resume that finds the same
size stays quiet, so exiting `$EDITOR` does not repaint for nothing.

Windows is unaffected: a console reports the change as a `WINDOW_BUFFER_SIZE_EVENT`
record, which the reader sees on its next wait after `start` (`WaitOutcome::Resize`).

**Two measurement lessons, both paid for here.** (1) Count display cells, never bytes: a
`─` is 3 bytes in UTF-8, and counting bytes once made a correct 60-column dock read as
180. (2) A max-width check cannot see this defect at all: tmux wraps an over-wide frame, so
every physical row *fits* the pane while the layout is 140. The signature that cannot be
fooled is a box cap whose corner went missing - `╭` with no `╮`, or `╰` with no `╯` - which
is what `wait_for_layout_width`'s `logical_width` now joins and reports.

`shortcut:` the exemption covers the height change itself, not the deleted-lines arm
further down - if a soft-keyboard toggle coincides with content shrinking below the new
viewport top, that arm still calls the full render. pi has the identical hole, so closing
it means changing the scroll arithmetic and the exemption together; upgrade when a Termux
report shows it rather than widening the exemption blind.

## macOS

Release targets are `x86_64-apple-darwin` and `aarch64-apple-darwin`. Apple does not support a fully static binary for anyone, on any platform; the agent, like every other native macOS binary, dynamically links `libSystem`. This is not a gap relative to the Linux musl build, it is a platform constraint every macOS binary shares, and it costs nothing in practice since `libSystem` is present on every Mac the binary will ever run on.

Distribution requires code signing and notarization, per the release policy, and this needs an entitlements file granting outbound network access and, if the binary is sandboxed under App Sandbox rather than only signed, file access entitlements matching what the `fs` capability's scopes actually need. A binary downloaded from outside the App Store that isn't notarized triggers Gatekeeper's quarantine warning on first launch; notarization is what removes that friction, not signing alone.

The agent's own data lives under **`~/.lca`** (R7), like every other platform. The `home-config` scope still resolves to `~/Library/Application Support/`, which is a broader directory than the Linux equivalent and contains the agent's tree as a child on macOS; the host's state-directory exclusion keeps credential isolation true anyway, refusing every `fs` resolution that would enter `~/.lca` through `home-config` and through ad hoc grants alike, with one bounded exception: the active session's `temp` scope resolves to `~/.lca/tmp/<session>` and nowhere else in the state directory, confined by the same root check that contains every other scope. On Linux the same exclusion is structural (`~/.lca` is not under `~/.config`), and the rule is identical on both platforms with one shared test.

The loopback listener binds `127.0.0.1` for the same reason as Linux. Process group cancellation uses the same `setsid`-equivalent approach as Linux, since macOS shares the POSIX process model there.

**`/proc` does not exist here, and a harness that assumed it did was silently idle (gh #589).** `crates/lca-cli/tests/common/mod.rs`'s wait budget is scaled by a load factor, and that factor was read from `/proc/loadavg` with `.unwrap_or(0.0)` — so on macOS (and Windows) every real-terminal wait got **1x**, the same as an idle box, while the Linux dev machine got the scaling the rule was written for. The family of consequences is in `docs/testing-plan.md` §14; the platform lesson is this file's: **a Linux-only file read is a silent default on the other two platforms, and "silent default" is what turns a designed allowance into a placebo.** macOS publishes no load average at all (no `/proc`, and `getloadavg(3)` exists but returns a decaying 1/5/15-minute figure rather than instantaneous pressure). The harness now measures **scheduling overshoot** instead — three 20 ms sleeps, minimum overrun — because that is the quantity a slow runner actually inflicts on a thread waiting to repaint, and it needs no platform API. Measured here, four cores: idle median 0.2 ms / p90 3-4 ms, and the **minimum** of three samples stayed within a fraction of a millisecond (factor 1). Under 16 and then 32 spinners the median rose to 4 ms and p90 to 12 ms, but the minimum-of-three **still classified as 1x at load 37** - Linux's CFS hands a sleeping task its slice as soon as one is free, so systematic lateness is not what this box exhibits (gh #589's own correction of an earlier claim in this paragraph). That weakness is harmless because Linux never takes this branch `/proc/loadavg` answers first; the branch exists for platforms where the delay is systematic, which is what a hosted macOS runner exhibits with one 60-80 ms quantum. Windows is in the same position for the same reason: no `/proc`, and the same sleep-based probe answers.

**Screenshot paths resolve by shape, not by one template** (gh #405). macOS has named screenshot files at least four ways, and a user pastes whichever one Finder shows them:

| shape | notes |
|---|---|
| `Screen Shot 2024-01-01 at 10.00.00.png` | classic: a space in the stem, ` at ` before the time |
| `Screenshot 2024-01-01 at 10.00.00.png` | newer macOS drops the space |
| `Screenshot 2024-01-01 10.00.00.png` | and sometimes the ` at ` too |
| `Screen Recording …` / `ScreenRecording …` | same four shapes with a `.mov` extension |
| `Capture d'écran …` | the French stem, accents in NFC or NFD |

The folder is localised while the *display* name is not: `~/Desktop` is on disk `Bureau`, `Schreibtisch`, or `Escritorio`. All spellings are searched, and `~/Pictures` is a **fallback** after every Desktop spelling — so turning the fallback on never changes which of two real files a user gets. A path whose name matches no screenshot shape is never reinterpreted (an existing file resolves to itself; a missing one stays not-found rather than becoming a guess). A miss reports every location tried rather than suggesting a file that is not there.

These rows are unit tests over a scratch home (`crates/lca-tools/src/paths/screenshot_tests.rs`); the resolver is driven directly rather than through a real macOS Desktop, so what is proven is the variant set and the precedence, not that a specific macOS release writes one of these names.

## Windows

Release targets are `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`, the MSVC ABI rather than the GNU one, since MSVC is the target the platform's own toolchain and most native dependencies assume, and is what `cargo-xwin` is built to cross-compile against from the release pipeline's Linux runners per the release policy.

This is the platform where fx has no support at all, and it's worth stating why that gap is real rather than incidental: terminal handling, process termination, and path semantics all differ from the POSIX model the rest of this document assumes, each in a way that's easy to get subtly wrong rather than obviously wrong.

**Terminal handling.** A legacy Windows console does not interpret ANSI escape sequences by default; Virtual Terminal Processing has to be explicitly enabled via `SetConsoleMode` before the renderer can rely on the same escape sequences it uses everywhere else. `crossterm`, the dependency originally chosen for terminal handling, does this automatically, but it's worth knowing why the call exists rather than treating it as boilerplate, since a future change to the rendering layer that bypasses `crossterm`'s setup would silently break Windows only.

*That change has since happened, and the warning applies to its replacement.* The interactive TUI's terminal layer is now the project's own (`crates/lca-tui/src/engine/`, ADR-0037): it enables Virtual Terminal Processing itself in `engine/sys.rs` under the module's documented `unsafe` exemption, and it enables VT input handling for the Windows console path as well. Any future change to that module inherits this paragraph's warning. `crossterm` has since left the dependency graph entirely (gh #24 made the consent prompt read a line instead of a raw keypress, its last use), so nothing outside that module touches console modes.

**A local Mac's trackpad is already accelerated, so the wheel curve must not run there** (gh #375 gap 1). macOS terminals receive wheel and trackpad deltas the OS has already accelerated and emit roughly one event per line; every other platform, and any SSH session (where the client's platform is unknown), sends one event per notch. pi's rule is the conjunction - `darwin && !SSH_CONNECTION && !SSH_CLIENT && !SSH_TTY` - and LCA adopts it by construction: `engine::keys::wheel_accelerates(on_macos, local)` is a pure function of the two facts, `is_local_session()` was already there for the Shift+Enter question (gh #367) and is now shared rather than re-read, and the alt-screen renderer carries the answer as a field set once at construction. `auto` on a local Mac is therefore one line per event; the **fixed** setting is untouched everywhere, because a user who asked for five lines gets five on every platform - a guard that also clamped the number would be a second bug. `LCA_WHEEL_ACCEL=1|0` forces the answer, in `LCA_SHIFT_ENTER`'s shape, which is also how the local-Mac branch is exercised on a machine that is not a Mac.

**Terminal protocol.** The engine's input layer absorbs the terminal-quirk surface so the rest of the UI does not have to: Kitty keyboard protocol negotiation (flags pushed before the capability query, with a device-attributes sentinel), xterm `modifyOtherKeys` as the fallback dialect, legacy escape sequences, bracketed paste, and sequence reassembly against partial reads (including the `\x1b` split rule that WezTerm's input reader imposes). It also speaks the output protocols the interface uses: OSC 52 for clipboard copy (a native clipboard command is preferred and verified; OSC 52 is the honest `CopyOutcome::Unverified` fallback), OSC 8 hyperlinks, and the OSC 11/DSR color-scheme parsers. Dark/light autodetection reads `COLORFGBG` at startup and also queries OSC 11/DSR; either reply sets the auto theme. Images render through the kitty/iterm2 graphics ladder (detected from the environment; tmux and screen fall back to the placeholder, as pi's ladder does). **The cell size every reservation is computed from is an estimate until the terminal is asked.** **The cell size is probed, and 9×18 is the stated fallback.** LCA sends `CSI 16 t` in the startup query, ahead of the `DA1` sentinel, and consumes the `CSI 6;h;w t` reply; the answer installs the real cell in pixels and the transcript re-renders, because an image's kitty id hashes its cell scale — a new scale is a new upload rather than a silent re-stretch. The query has to precede the sentinel: terminals answer in order, so `DA1` is what proves the cell reply is in, and a query sent after it would land in the same window that exists to reject strays. Before the reply arrives, `DEFAULT_CELL_PIXELS` (9×18, pi's default) is used and is documented as an **estimate**: a retina panel or a 10×22 font reflows the picture slightly taller or shorter than the rows it claims. A terminal that never answers keeps the estimate and still renders — the probe improves the picture, it does not gate it.

**A differential repaint is widened so it never cuts through an image block**, and a texture nothing points at any more is deleted. The renderer repaints an interval of document rows, and the terminal cannot redraw part of a kitty texture — so an interval starting or ending mid-image leaves the untouched half showing the old drawing (a ghost) and the repainted half showing the new frame. The interval is therefore expanded, in both the previous and the new frame, to a union of whole blocks, and each block's span is the run of *blank* rows it actually owns (`r=` capped by the next row holding text or the end of the document) rather than the claimed height. Ordering inside the frame matters: the orphaned ids are deleted **inside** the synchronized block, before the repaint, so the old image never vanishes for a frame. That ordering is **generic, not a WezTerm special case** (a byte-order row drives a terminal with no WezTerm identity and finds the delete first), and it applies on the **full-clear** path too: a width change or a shrink takes `full_render`, which emits a delete for **every id the previous frame held** immediately before `2J/H/3J`, because the clear orphans all of them. That is what bounds the terminal's texture count: an id hashes the cell scale, so **every distinct rendered width is a distinct texture** - one 800×600 image across a 30-column resize drag mints 30 of them, and without the full-clear sweep nothing would ever free them.

Deletion is an **id diff**, not a range scan. A replaced image's old texture needs `a=d,d=I,i=<old>` or the terminal accumulates one per replacement for the session; a *cropped* image (gh #324 gap 3) keeps its id and changes only its placement, so deleting it would remove the texture about to be re-placed. The accepted cost: an image spanning most of the viewport makes almost any range a near-full repaint. That is the right trade — a full repaint is correct, a sliced texture is not — and it is bounded to one pass per frame, so it cannot loop or double-emit.

**The kitty encoder refuses a format it cannot send** (gh #598). The protocol's `f=` selects the payload format and the spec names exactly three - `f=24` RGB, `f=32` RGBA (default), `f=100` PNG - so **there is no JPEG code**, and a client holding a JPEG must decode it or refuse. The encoder used to send `f=100` for whatever it was handed, which meant a JPEG (the shape `lca-tools`' resize produces for a vision model) was labelled PNG and the terminal drew nothing. It now maps `image/png` to `f=100` and **takes the placeholder for anything else**, naming the media type it could not send; webp and gif are refused for the same reason. The asymmetry that makes this a kitty-only bug: `encode_iterm2` carries no format field at all, so the terminal sniffs the payload and a JPEG has always displayed there.

**A resized image displays again, through a render-time PNG** (gh #599). The refusal above is correct about the protocol and left a hole: a vision model's resize is re-encoded **JPEG q80** by `lca_tools::image::downscale_image`, so the common case painted the placeholder while iTerm2 drew the picture. The kitty lane now derives a **display-size PNG** from the stored wire bytes at draw time (`lca_tools::display_png`, cached per entry by `(entry, cell width)` and validated against the bytes' own `Arc`), and transmits it with the `f=100` the payload really is. Nothing about the stored record changes: the bytes, their hash, `assemble`'s model payload and the export all still name the JPEG, so there is no second attachment, no version bump and no migration - and a display copy could not have been persisted anyway, because its correct pixel size is the pane's (measured: 2.06x the wire JPEG at 60 cells, 0.85x at 40), which the session cannot know when it writes the record. The derived payload's **own** pixel height feeds the window crop's band arithmetic, because a cropped band is pixels of the texture the terminal holds, not of the wire bytes.

**A partly visible image is placed as the band the window shows.** Fullscreen slices the transcript by whole rows, so a block that straddles the viewport edge arrives as a fragment — its header may be scrolled off the top, or its tail cut off the bottom — and neither is recoverable downstream. The window therefore crops it where the whole block is still addressable, emitting a **placement** with a pixel sub-rectangle (`y`/`h`) rather than re-encoding: the image id is unchanged (it hashes payload and cell scale, deliberately not the crop) and no base64 is re-sent, which is what makes scrolling past an image cheap. The band is `floor` on the near edge and `ceil` on the far one, so consecutive bands tile instead of leaving gaps; a top-clipped block's sequence moves onto its first *visible* row, because leaving it on the scrolled-away header makes the image vanish instead of showing its band. iTerm2 has no `y`/`h`/`r`, so it cannot be cropped at all — a straddling iTerm2 image is the case this does not cover.

The grid is chosen by **least distortion**, not by rounding up: `ceil` can make a picture 9% taller than it asks to be, so the count is compared against `ceil - 1` by `max(count/ideal, ideal/count)`, which weighs a grid twice too tall the same as one twice too wide. **The ladder has exactly three answers**: kitty, iTerm2, and none - so a terminal is either given a protocol this build can encode or given the placeholder, never a protocol it detects and cannot draw (gh #326). Sixel is deliberately absent, not forgotten: `foot`/`mlterm`/`yaft` report it and LCA does not speak it, so detecting it would promise an image and deliver a sentence, which is worse than not detecting it. pi is the same shape (`ImageProtocol = "kitty" | "iterm2" | null`), and neither project carries a Sixel encoder; adding one means palette quantisation and band encoding for terminals almost nobody runs. The placeholder is text on purpose and says so (it names the media type, dimensions and size, and adds `terminal graphics unavailable` when the header could not be read) - it does not pretend to be an image. `tests/regressions/326-*` fails if a fourth variant appears without an encoder, so a future Sixel arm has to bring one. Prompt navigation uses the transcript's own user-message offsets, not OSC 133 zones. The quirks and their test anchors live next to the code in `crates/lca-tui/src/engine/`; the port reasoning is preserved there in comments.

**Process termination.** Killing a spawned process on Windows by its handle alone does not kill children it spawned, the way a process group kill does on POSIX; a shell command that forks its own children, exactly the case ADR-0014's cancellation flow needs to handle cleanly, leaves orphaned processes behind unless the spawned process is placed in a Job Object at creation time and the whole job is terminated on cancellation. This is precisely the class of bug pi's own `taskkill-enoent.test.ts` and `bash-close-hang-windows.test.ts` exist to catch, and it recurs because the failure is silent: the visible process exits, the orphan keeps running, and nothing in an ordinary functional test notices.

**Path semantics.** Windows paths are case-insensitive by default and use backslash as the primary separator, though most APIs accept forward slash too. Paths from `canonicalize` carry the prefix `\\?\`. It is removed before a path is shown to the model or the user (`lca_permissions::plain_path`, gh #763). The `fs` capability's scope-escape check, which refuses a path resolution that leaves its granted scope, has to canonicalize before comparing on Windows specifically, because a case-differing path or a mixed-separator path that would obviously fail a naive string-prefix check on Linux can still resolve to a location inside, or outside, the intended scope on Windows. This is exactly the kind of platform difference a security-relevant check needs a dedicated test for, not an assumption that the same code path behaves identically everywhere; see the fuzz and property-based test coverage in `docs/testing-plan.md`.

Permission rules follow the same fact (gh #762): a path rule and an action compare without the Windows `\\?\` prefix, with `\` as the separator and in lower case on Windows, and in lower case on macOS; a shell rule is compared as typed.

**Shell.** The `process` and `shell` tool behavior on Windows targets the platform's own shell rather than assuming `bash` exists, per FR-TOOL-6. A command string that's valid `bash` syntax is not generally valid for `cmd.exe` or PowerShell, so an extension or a built-in tool constructing a shell command string, rather than an argument list, needs to be aware it's building a platform-specific string, not a portable one; preferring an argument list over a constructed command string avoids this class of problem entirely and should be the default choice wherever the underlying operation allows it.

**The `shell` tool's ladder and transport (ADR-0041, 2026-10-01).** The owner's v0.5.2 session log produced two defects and one piece of friction that together define this platform's shell contract, so all three are recorded here.

*Which interpreter.* `shell.path` names an exact interpreter and wins outright. Otherwise `shell.tool` picks `auto`, `bash`, `pwsh`, `powershell`, or `cmd`. Auto on Windows walks, in order: Git Bash at `%ProgramFiles%\Git\bin\bash.exe`, `%ProgramFiles(x86)%\Git\bin\bash.exe`, `%LOCALAPPDATA%\Programs\Git\bin\bash.exe`; then `pwsh.exe` (PATH, then `%ProgramFiles%\PowerShell\7\pwsh.exe`); then `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`; then `%ComSpec%` (or `%SystemRoot%\System32\cmd.exe`). On Unix, unchanged: `sh`, with `bash` or `pwsh` available through `shell.tool`. A configured interpreter that cannot be found fails every call with the list of locations searched. Nothing falls back silently: the agent's own log shows what silent resolution costs.

*Why not `where bash`.* On a stock Windows box `where bash` resolves to `C:\Windows\System32\bash.exe`, the WSL launcher stub. It is a real bash, and it runs inside a different filesystem namespace where `C:\Users\me` is `/mnt/c/Users/me`. Every path the model writes would mean something else. Auto mode skips that exact path; `shell.path` may still select it deliberately.

*Transport.* `cmd.exe` is not the only shell that reparses a command line, but it is the one where it bites: a command sent as one argv element arrives with `"` backslash-escaped and a second line gone, because `CreateProcess` quotes the string and the shell parses the result a second time. On Windows the command therefore travels in a **file**: `.sh` for bash (`bash <file>`), `.ps1` for pwsh and PowerShell 5.1 (`pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File <file>`), `.cmd` for cmd (`cmd /D /C call <file>`, CRLF line endings). The file lives in the system temp directory and is deleted when the call ends, including timeout and cancellation. It is **owner-only and freshly created** (gh #629 §3): a predictable, world-readable script in a shared temp directory is a command another local user can read or pre-create, and the agent is about to execute it. On Unix the file is opened `0o600` (the mode is part of the `open`, so there is no readable window); on Windows `%TEMP%` is per-user but that is an inherited ACL, so the host applies the same owner-only DACL it uses for credential files **before** writing the command, and `create_new` refuses a planted path instead of following it. The name carries 96 random bits, so guessing it is not the mitigation - refusing an existing path is. POSIX keeps `sh -c` with the command as one argv element, which `execve` carries byte for byte; that path is proven and unchanged.

*What the model is told.* The `shell` tool's description is built at startup from the resolved interpreter: its name, path, dialect (`%VAR%` versus `$VAR`, `&` versus `;` separators, path shape), and the guarantee that the command reaches the shell exactly as written. The owner's log shows an agent spending about ten calls working out which shell it was in; that is a description defect, and the description now answers it.

*One platform fact that is not a defect.* `cmd.exe`'s `echo` writes non-ASCII text in the console's OEM codepage (437 or 850), not UTF-8. A command that must emit exact Unicode bytes should run under bash or PowerShell on this platform; the fidelity corpus asserts exact bytes for those two and asserts cmd's own behavior (which is byte-exact for ASCII, including quotes and CRLF) rather than pretending the codepage does not exist.

**Edited files.** The `edit` tool matches against LF-normalized text, so a CRLF file matches LF `oldText` and keeps CRLF on write, and a UTF-8 BOM is stripped for matching and restored on write (gh #114/#115, pi's pipeline order). A file that mixes endings keeps the style of its first newline; the tool never converts a file wholesale.

**Credentials.** A credential or private state file is owner-only **from the moment it exists** (gh #761): `lca_permissions::create_private` / `replace_private` / `open_private_append` open Unix files with `0o600` (and create new ones exclusively), while new folders are `0700`. On Windows a new private file is opened with share mode 0 while its handle is held and gets an explicit owner-only DACL before any byte is written: `SetEntriesInAclW` for the current user's SID and `SetNamedSecurityInfoW` with `PROTECTED_DACL_SECURITY_INFORMATION`; a new private folder uses `SUB_CONTAINERS_AND_OBJECTS_INHERIT`, so files created inside inherit only the owner. The one helper lives in `crates/lca-permissions/src/private_file.rs` and is shared by credentials, extension state, spills, `grants.json`, `mcp.json`, session files, and the staged installer. The Win32 call stays in the one `#[cfg(windows)]` module with a documented `unsafe` exemption (the pty module is the other), and Windows-only tests assert the protected DACL, exclusive open, and inherited-only-owner child. Existing session logs and folders are tightened when listed or resumed; exports to a folder the user names keep the user's umask. This closes the documented 1.0 position (ADR-0021); before it, files relied on the directory's default ACL.

**Launching a URL must never go through a shell (cycle 7, R3).** This is the "subtly wrong, not obviously wrong" class the section above opens with, so it is recorded in full. Opening a URL used to be `Command::new("cmd").args(["/C", "start", "", url])`. `std::process::Command` quotes only arguments containing spaces, so the argument arrives unquoted and `cmd.exe`'s *own* parser handles it — and `cmd` splits a command line at the first unquoted `&`. An OAuth authorize URL is exactly a `&`-separated query string (`…auth?client_id=…&response_type=code&…`), so the browser opened with only the part before the first `&`, and Google answered `Required parameter is missing: response_type`. The URL itself was correct; the launcher ate it. The fix is structural rather than a quoting table: `lca_tools::open_url` is the one implementation both callers share (the `oauth.open` host import and the interface's OSC-8 link opener), and no candidate on any platform invokes a shell — Windows goes through `rundll32 url.dll,FileProtocolHandler <url>`, whose command line is parsed by `CommandLineToArgvW`, where `&` is not special; macOS `open` and Linux `xdg-open` were already direct execs. The unit test asserts the Windows plan on *every* host, precisely because it is not otherwise executable where it matters. **It is not Windows-only in principle:** any launcher that puts a shell between the caller and the browser has this bug whenever the URL carries a shell metacharacter (`&`, `;`, `|`, backticks in a query, an unbalanced quote), and a new platform that "helpfully" wraps URLs in `sh -c` reintroduces it. The rule is the one above: prefer an argument list over a constructed string, always.

**The external editor follows the same rule (#121).** `external_editor` used to run `sh -c "{editor} {path}"`: no `sh` on a stock Windows box, and any space in the buffer path broke the command line. It now splits the editor command on shell words and spawns it directly with the buffer path as its own argv element (a uniquely-named `tempfile`, closed before spawning so the editor can open it on Windows too); only an unsplittable editor string falls back to the platform shell. One quoting rule survives, and it belongs to the user, not the code: quote a path with spaces inside `EDITOR`/`VISUAL` itself (`EDITOR="code --wait"`), the way a shell would.

The loopback OAuth listener works the same as on POSIX platforms; Windows has no unusual restriction on binding `127.0.0.1` locally.

**Scrollback, and why the main-screen renderer is the default (S1, 2026-10-02).** S1 ported pi's bottom-anchored incremental append contract (`tui-main-screen.ts`), so the main-screen renderer appends to the console's real scrollback rather than truncating history. The terminal's native selection, scrollbar, right-click paste, and Ctrl+V work everywhere by construction. The fullscreen (alt-screen) renderer remains the opt-in (`ui.fullscreen = true` or `/fullscreen`) for users who want app-owned selection and mouse capture. The per-mode mouse rules from TUI cycle 7 still hold (main-screen never enables mouse tracking; alt-screen emits exactly pi's set), and since 2026-10-04 (gh #35) the fullscreen renderer's viewport is a pinned dock over a scrolling transcript window with a virtual scrollbar and a jump-to-bottom indicator - the main-screen contract above is untouched by it. ADR-0037 carries the dated annotation.

**The pty capability on Windows (resolved 2026-09-29).** Windows pseudo-terminal support went through eight CI rounds, and those rounds were not wasted: verbatim `\\?\` working directories (cmd.exe reads them as UNC and refuses them), the console-close reader deadlock (now the documented end-of-stream flush), the pump busy-spin (now yields), and the `PtyChild::spawn` environment block all landed there. But the round that set out to fix the pseudoconsole attribute went the wrong way: it passed `UpdateProcThreadAttribute` the *address* of an `HPCON` instead of the HPCON value itself. `UpdateProcThreadAttribute` returns success either way, so the child was silently born on a fresh default console - `mode con` inside it reported 120x30 while the pty had been created 24x80 - and the output pipe received zero bytes. Microsoft's own sample and wezterm's `procthreadattr::set_pty` both pass the value, with `cbSize = sizeof(HPCON)`; that is what this code now does. The child's std handles are also explicitly invalidated (`STARTF_USESTDHANDLES` with `INVALID_HANDLE_VALUE`), because a parent with redirected stdio - a test harness, a daemon, an editor - otherwise leaks its own handles into the child and the output never reaches the pseudoconsole. A second, independent defect surfaced the moment the TUI rendered on ConPTY: `/exit` hung the process, because `sys::wait_stdin` reported readable unconditionally and the reader's blocking `ReadFile` could not be interrupted, so `ProcessTerminal::stop` hung joining the reader thread; `wait_stdin` now reports readable only when a key event is actually pending (it peeks the console records and consumes non-key ones, so `ReadFile` returns promptly), and `stop` retries `CancelSynchronousIo` before joining as a net. **A consumed non-key record is no longer discarded** (gh #323): the wait reports what it found, so a `WINDOW_BUFFER_SIZE_EVENT` - the console saying the user resized - reaches the reader loop's size check in the same iteration instead of waiting for its next tick. Only buffer-size records count; mouse and focus records are still ignored, because treating every non-key record as a resize would repaint on every mouse move. The unix side has no equivalent channel (a resize arrives as `SIGWINCH`), so `WaitOutcome::Resize` is constructed only by this backend. Relatedly, the two `SetConsoleMode` calls in `enable_raw_mode` now have their returns checked: a refusal used to vanish, leaving the app believing it was in raw mode while the console stayed cooked, and it now surfaces through `Terminal::raw_mode_error` with the handle name and the OS code rather than being swallowed by `.ok()`. All five previously-quarantined tests are green on a real console *and* on the hosted `windows-latest` runner, so the "hosted runner has no console" hypothesis was wrong - the fault was in this code all along, and no self-hosted runner is needed. The three pty tests keep their macOS `ENOTTY` ignore (tracked below); nothing else is ignored on Windows.

**Windows: `a_cancel_interrupts_the_extension_before_cancel_returns` — three firings, and the
row now proves the edge (2026-11-16, fixed by gh #604).** The row has fired on hosted
**windows-latest** three times across three different heads, every one green solo here:

| run | date | head | what failed |
|---|---|---|---|
| `36881146884` | 2026-10-01 | — | the 30 s **hang guard** |
| `36943299928` | 2026-10-02 | — | the 30 s **hang guard** |
| `43774970823` | 2026-11-16 | `3f25c83e` | the **assertion** at `turn_boundary.rs:379`: ``interrupt()` had already run when `cancel()` returned (gh #547); a 1 ms poll thread could only reach it on a later tick` |

The third firing is the informative one: the turn returned promptly (so the hang guard was
not the failure) and the **ordering claim** was what failed. Its diagnosis, written down here
because the message could not say it: the row's canceller waited for the turn's first delta
(a real event, not a duration - good), then called `flag.cancel()` and read
`cap.is_cancelled()` **on the next line**. That read is a load of an atomic a *listener* wrote,
on a **different object**, with no happens-before edge between "`cancel()` returned" and
"the listener has run" — the listener runs on the cancelling thread by construction, but under
a ~60-80 ms scheduling quantum the canceller can be descheduled between the return and the read
(or the load can be observed stale), which is exactly what a stretched Windows runner did. Both
sides being `SeqCst` does not help: they are different atomics, so there is no edge to be
sequenced. And the message named a poll thread gh #547 had **removed**, which is why a reader
could not tell whether the firing was a regression.

**Fixed, by moving the observation to where the edge is made (gh #604):** the row now registers
**its own** `on_cancel` callback after the turn's listener is in place (so it is later in
registration order), and `CancelFlag::cancel` runs the drained list front to back on the
cancelling thread before returning. What that callback records is the double's own facts - the
`interrupt()` call count and the guest engine's state read **inside** `interrupt()` itself
immediately after `cap.cancel()` - so the assertions are `interrupts >= 1` and
`latched_on_interrupt`, i.e. the turn's fan-out had already run when the row's own registration
ran. No wait, no yield, no sleep: the claim is ordering **at the moment of return**, and the
mutant that defers the fan-out to a spawned thread (the pre-#547 poller shape) reddens both it
and `the_canceller_runs_after_the_turns_own_listener` (`crates/lca-tools/src/cancel.rs`'s own
rows, where the contract lives). Measured this cycle: **10/10 green** at `-j 8` with 16 spinners
on this 4-core box (loadavg 3.96 → 15.30). `cancel()`'s fan-out needed **no** code change (it
was always synchronous); only a doc sentence stating that registration order *is* the ordering
contract, and the row, moved.

One measured correction to the issue's own option 2: that option proposed asserting the guest's
`stream_completion` cancelled arm fired. **It does not fire in a turn row**, and not by
accident - `stream_once`'s `select!` is `biased` with `cancel.wait_cancelled()` first, so the
host returns `CallFail::Cancelled` and drops the guest's dispatch future before it can observe
anything (probe: `interrupts=1 guest_saw_cancel=false TurnOutcome.error=None` in 3/3 runs).
A guest observes a cancellation from inside a **blocked host call** (the `net`/`complete`
waits poll the same engine), so the assertion was replaced by the same fact at the same instant,
taken on the fan-out's own thread.

**The `a_cancel_interrupts_the_extension_before_cancel_returns` firing was a real race in
`cancel()`, not a platform quirk (gh #610, 2026-11-25).** Hosted Windows fired it once
(`interrupts == 0`, the row's own callback having run) and the rerun passed, so the issue carried two
candidates: the turn registered no callback because `handles` was empty at its first line, or the
row's ordering premise was wrong. **Neither was it.** Instrumenting `on_cancel` (registration key and
list), `cancel()` (the keys it drained, in order) and `run_turn` (the outcome it returned) produced
the deciding sequence:

```
on_cancel key=0                       (the turn's fan-out)
on_cancel key=1                       (the row's)
turn returning status=Ok stop=Cancelled listeners=2
cancel draining keys=[1]              ← the turn's callback is gone
```

The turn's listener was registered, and it was **removed between the row's read of the count (2) and
the drain's take (1)** - by the turn itself: `cancel()` used to publish the flag *before* it took the
listener list, so a task woken by that flag (the turn, returning `Cancelled` the instant the cancel
lands) ran its `CancelListener::drop`, whose `retain` removed the fan-out callback before the drain
reached it. The cancel then interrupted **nothing**, with no error anywhere. On Linux the window is a
few instructions and the drain usually wins (~1 in 30-45 runs on a loaded four-core box, reproduced
here 2/40, 1/45 and 1/16 under twelve hogs); a hosted Windows runner's scheduling quantum loses it
more often, which is the CI firing.

**Fixed in the artefact that owns the contract:** `cancel()` now takes the list and publishes the
flag **under one lock**, the same lock `CancelListener::drop` takes. The outcome is two-sided and
both sides are right: a guard that drops first means the work it guarded was already over and owes no
interrupt; a cancel that takes the callback first runs it whatever the work does next. Post-fix:
**100/100** loaded runs of the row (`loadavg` 18 → 31), 20/20 idle; the reverted ordering fails
5/60 loaded.

Two things this also settled. The issue's first candidate is **not** reachable in this row - the
registry enables a handle at registration, so `handles` is non-empty - but the class it described is
real in principle, so the guard now resolves the registry **when it fires** rather than capturing a
snapshot, and `a_cancel_reaches_an_extension_enabled_after_the_turn_started` pins it deterministically
(the late-enabled handle is interrupted; the snapshot shape reds). And the row now asserts the
**precondition** of its ordering claim (`CancelFlag::listener_count`: one listener before it registers
its own, two at the cancel), so a future red says "the turn registered nothing" instead of blaming the
ordering for a missing registration.

**A fourth `pty_spawn_delivers_terminal_output` firing (2026-11-16, gh #535's row).** CI
`43796693310` (head `08c22855`) failed `test (macos-latest, engines)` on this row with exactly
the shape gh #535 fixed for - `content: "exit 0 "` with an empty payload, `duration_ms 1129`,
i.e. the **host declared the session drained** before the child's tail was readable. That is
the third *class* recurrence (runs `42069077201`, `42166657159`, now `43796693310`), all on
macOS, all at a few seconds into a run whose typed id starts with `candidate-share`.

Measured here before touching anything: **3/3 green solo** on Linux (5.7-6.9 s each), and a
probe raising `DRAIN_ATTEMPTS` from 20 to 60 (a 300 ms ceiling) also passed 3/3 — so this box
cannot distinguish the two, which is the honest state of the evidence. **Not quarantined**,
nothing loosened, and the 100 ms ceiling is **not** widened blind: the row's own comment already
separates the two worlds (an empty result with `exit 0` is the host calling the session drained;
anything else is the program), and the next step, for a cycle that owns `crates/lca-tools`, is
one of two measured shapes rather than a bigger number — (a) make the drain phase's **exit
signal** carry the slave-side EOF (macOS's `POLLHUP` on the master arrives with the child's exit
status, so a read that answers zero bytes *after* a confirmed exit could be treated as
conclusive once the slave side is provably closed), or (b) start the drain window when the
**slave** closes rather than when `try_wait` first answers, which is the arm the current loop
never separates. A 300 ms ceiling would only be the answer if a measurement showed a late tail
arriving between 100 and 300 ms; the probe above could not show that on this box.

**`pty_spawn_delivers_terminal_output` fired twice in one session (2026-11-16, gh #535's row).**
Two CI runs on consecutive heads gave the same macOS engines shape:
`43804606795` (head `330180a6`) and then the next run — each `content: "exit 0 "` with an empty
payload, i.e. the host declaring the session drained before the tail was readable. Measured here
each time first: **3/3 green solo** (5.7 s), and a probe raising `DRAIN_ATTEMPTS` 20 → 60 (a 300 ms
ceiling) also 3/3, so this box cannot tell the two bounds apart.

That makes **five** firings of one row across two months (`42069077201`, `42166657159`,
`43796693310`, `43804606795`, and the second of the pair), all macOS, all the same shape. **The
ledger's conclusion changed**: this is no longer a "name the next step" observation. The next
`lca-tools` cycle that owns `pty.rs` should treat it as a **product defect with a bounded
remainder**, in this order: (a) separate `try_wait`'s answer from the **slave-side** EOF, because
the drain phase currently starts on the former and macOS's `POLLHUP` arrives with the latter —
that is the arm the loop never distinguishes; (b) if that does not explain it, print the drain
attempt count and the byte count at the moment `Ok(None)` is returned, so the next firing says
exactly how far the window got instead of only `exit 0 `. Do **not** widen the ceiling again
without that number: the 300 ms probe changed nothing measurable here, and a bound raised without
a measurement is the same guess with a bigger number.

**Seventh through ninth firings, and the fix (2026-12-05, gh #634 slice 2's cycle).** Three
consecutive macOS failures on one head (`9221e64a` / `c2a7ea39`, CI `47490554557`), each with
the diagnostic the last entry asked for: `attempts=1 windows=1 bytes=0 slave_closed=true
exhausted=false` - **the window never ran**, because `POLLHUP` concluded on the first attempt.
That falsified this branch's premise ("HUP + zero bytes = nothing more is coming"): on macOS
the kernel can name the hang-up *before* the child's last write is readable, so the immediate
return is what lost the tail. Arm (a) of the plan above, measured in two steps: **one step
first** (`if hung_up && inner.drain_attempts < 2`) produced `attempts=2 windows=1 bytes=0` on
the next run - the tail needs longer - which is the second half of the measurement. So the fix
is what the first paragraph of this entry already implied: **a named end spends the same
bounded window a readable end does**, and the existing ceiling concludes it. The rejected
"widen the bound" answer is still rejected - the ceiling is untouched at 20 x 5 ms - and
`drain_concluded` keeps every later call free, so the cost is one 100 ms window per session at
shutdown, on every platform. `DrainDiagnostic::describe` now names both facts when both hold
("the kernel had named the end, and the tail still did not arrive"), which is the message the
next firing needs. The #535 source guard was retargeted twice with the reasons and is now
`a_named_end_spends_the_bounded_window`; the gh #606 row's `!exhausted` assertion became
`exhausted` for the same reason.

**A sixth firing, and the first with the next step's number (2026-12-04, gh #632's cycle).** CI
`47406901035` (head `1bd9d14b`, an MCP-only change) failed `test (macos-latest, engines)` on the
same row, same shape, and this time the row printed the conclusion the last entry asked for:
`drain conclusion: attempts=1 windows=1 bytes=0 slave_closed=true exhausted=false - slave closed
(the kernel named the end)`. So the kernel named the slave-side end after **one** attempt and
zero bytes, which is arm (a) of the plan above: the drain phase starts on `try_wait`'s answer and
then treats the slave's EOF as conclusive, while macOS's `POLLHUP` arrives with the child's exit
status rather than after its tail is readable. That is evidence for (a) and against a wider
ceiling (the window was never the limit: `exhausted=false`, one attempt). The change here is
MCP-only (`crates/lca-mcp`), so this is the standing defect and not a regression; the run was
re-run rather than quarantined, as the ledger requires, and nothing was loosened.

**Quarantine ledger (open 2026-10-02).** `cancelling_a_turn_interrupts_a_running_extension_call` (`lca-core/tests/hooks_dispatch.rs`, gh #548 phase 4's split of `hooks.rs`) is `#[ignore]`d on Windows under testing-plan section 13's rule: its *second* turn - a fresh cancel flag, the scripted provider, one completed conformance call - exceeded the 30-second hang guard twice on hosted runners (CI `36881146884` on 2026-10-01 and CI `36943299928` on 2026-10-02), while the first turn's cancellation assertions passed both times, the local suite stayed green on every run, and Linux/macOS never reproduced it. What is known so far: the fake provider releases its script lock at statement scope, the epoch trap does end the spinning call (turn one is prompt, which is why no spinner leaks), the blocking pool is not exhausted by one call, and the elapsed diagnostic the guard prints is the number the next observation will carry. No mechanism is named yet, so the fix is open - runner contention is the shape of the evidence, not a proven cause. The assertions themselves are untouched; un-quarantining is removing the `cfg_attr` on the test, and section 13's stale-quarantine clock starts at this date.

*Update (2026-10-06, #89):* the test is split in two. Turn one's cancellation assertions now run un-quarantined on every platform (`cancelling_a_turn_interrupts_a_running_extension_call` — they passed on Windows both times the hang fired, so the FR-CONC-1 contract is covered where the full test cannot run).
*Update (2026-10-07, gh #190):* turn one joined the quarantine (full `#[ignore]`, all platforms). The 2026-10-06 split assumed turn one was solid; a local full-suite run then showed the same late-trap shape in turn one itself (27s, non-cancelled return — the assertion, not the timeout). Four hits total, mechanism still open (epoch-bump absorption race under load is the hypothesis; the eliminated list is on #190). FR-CONC-1 has no running pin until #190 lands — that is what the tracking issue is for. The second turn keeps the quarantine (`a_fresh_turn_starts_clean_after_cancellation`) and its guard now prints an elapsed breakdown - provider calls served, sink events by shape, records durable - so the next firing names the stalled phase instead of just the total. No timing thresholds were added; the existing ones are unchanged.
*Update (2026-10-17, gh #276):* the second turn fired again on the hosted **Linux** runner for the first time (CI `39044027340`), and this firing is diagnostic where the earlier ones were not. The printed breakdown read `turn2_elapsed=30.000617101s provider_calls=1 sink_text=0 sink_tool_started=1 sink_tool_finished=0 sink_errors=0 sink_other=6 store_records=5`: turn two's provider answered once, the extension call *started*, and it never finished the `conformance` `ok` call. The healthy state for the same test is `provider_calls=3 sink_text=1 sink_tool_finished=1 store_records=11`, and it was reproduced green at both ends of the load scale — 16–20 s solo (`turn2_elapsed` 24–132 ms) and 72–83 s with three suites sharing four cores, SLOW but green. The absorb change that cycle shipped (#276) is not a candidate: `Usage::absorb` is `&mut` arithmetic on a per-call local (`usage` in `turn/stream.rs`, `turn_usage` in `turn/mod.rs`), it performs no I/O, takes no lock, and cannot await, and both accumulators are initialized fresh per turn and per call (`Usage::default()` at `turn/mod.rs:125` and `turn/stream.rs:164`), with the cancel path returning before `accumulate_usage` ever runs. The guards are therefore hang guards, and they were the second half of the problem: at 30 s they fired *after* nextest's 120 s `terminate-after` in CI (the job logged `SLOW [> 60s]`, then `TERMINATING [> 120s]`, then `TIMEOUT`), so the breakdown never got printed at the moment it mattered, and the panic could not end the process either — the spinning guest's thread, spawned by `ExtHost::blocking`, is never joined, so nextest's kill is what stored the failure. Both guards now sit at 110 s, just under the terminate, which buys a named failure and the breakdown line; nothing asserts on elapsed time, so no assertion was touched, and turn one's 3-second promptness bound (the real NFR-29-shaped claim) is unchanged. The test remains `#[ignore]`d on Windows; Linux and macOS run it. See gh #190 for the still-unnamed epoch-absorption race in the quarantined sibling.

*Update (2026-11-30, gh #190):* **turn one is un-quarantined; the mechanism is named, and the row
now asserts it.** The investigation found that the row could not test what it claimed. A cancel
produces the same `Cancelled` stop reason two ways: the guest traps on the epoch, or the cancel
arrives before the guest starts and `arm`'s re-arm carries the flag into the next call. The row
asserted the stop reason plus a 3-second promptness bound, so neither half proved a trap, and the
bound measured the harness rather than the guest. Three changes follow. (1) **The receipt:** the
host now counts epoch traps - `WasmExtension::interrupt_traps`, incremented in `classify`'s
`Trap::Interrupt` arm, the one place a trap's kind is known - so "the guest trapped" is an
observable rather than an inference. (2) **The handshake:** the canceller waits for
`WasmExtension::in_flight() > 0` and records that it saw it, so the cancel is sent to a *running*
guest (the issue's own exit criterion) instead of after a 150 ms sleep that under load can land
before the guest exists. (3) **The claim:** the row asserts in-flight-at-cancel, the trap receipt,
and the cancelled stop reason; the 3-second bound is gone and the 30-second hang guard is the only
clock, because its job is to fail a hang (it prints a breakdown when it fires).
**Measured, not asserted:** a cancel traps a running guest in every interleaving tried on this
4-core box - warm and cold stores, immediate, in-flight and delayed cancels, 300+ trials including
240 under twelve hogs - so the historical late-trap is not reproducible here by brute force, and the
new row ran **20/20 green under twelve hogs** (the exit criterion). Mutants: removing `interrupt()`'s
epoch bump leaves the row red with `traps=0 in_flight=1` at the 30 s guard; replacing the handshake
with the old sleep reddens `the cancel was sent while a call was in flight`, deterministically.
`tests/regressions/190-cancel-asserts-the-trap.rs` pins all four properties so a later edit cannot
quietly take them back. **Still open, and not this row:** the sibling
`a_fresh_turn_starts_clean_after_cancellation` remains quarantined on Windows for its own symptom
(turn two's call never finishing under load), with its own breakdown; its turn-one canceller was
deliberately left as it was, because it passed on Windows every time and its failure mode is a
different one.

**Non-quarantined load-only observation (2026-11-15, gh #598).** `the_picker_moves_to_a_local_preset_that_needs_no_key` (`lca-cli::e2e_terminal`, real tmux pane) failed **once** on `test (macos-latest, shell)` (CI `43587423453`, head `0d3bd053`): its assertion read `the picker closed:` and the captured pane was still the startup screen, so the `Down`-walk to the local preset had not landed when `Enter` went in. It is a **load-only** shape - the row drives a real terminal, its walk polls a fixed 4 x 100 ms per step, and the failure is a redraw the capture missed rather than a wrong screen. Receipts: **green three times on the same machine** immediately afterwards (solo 9.8 s, solo 9.4 s, and the whole 18-row `e2e_terminal` target 18/18 in 15.1 s), and the firing commit touched only `crates/lca-tui/src/widgets/image*`, which cannot reach a login picker. **Not quarantined**: one observation is not a pattern, and the house rule is that quarantining needs a tracking issue and a named mechanism. Nothing was loosened - the assertion, the settle and the poll windows are as the gh #447 row left them. If it fires a second time, the next step is the `wait_for_input_ready`/`wait_settled_for` primitives (a captured frame that has *settled* on the preset, not a fixed sleep per step), which is what `docs/testing-plan.md` section 14 already prescribes for this class.

**Non-quarantined load-only observation (2026-11-16, gh #600's CI run).** Three rows have now
fired on the **macOS shell leg** across three consecutive runs of *different* heads, and they
share one shape: a wall-clock or absence assertion finer than a loaded runner's scheduling
quantum. `lca-ui::run_wake::producer_tests::an_idle_loop_does_no_work_for_200_ms` (CI
`43750910373`, head `a4261b38`) panicked with `and the tick still fires: 1` — the 200 ms
window held **one** 50 ms tick where the row wants ≥2, i.e. the runner was ~150 ms late to
schedule the loop; the producer-wake and spin halves of the same row passed. Receipts:
**5/5 green solo on this box** (0.21-0.22 s each), and 5/5 green again with 24 spinners
packed onto its four cores. The other two rows of the same family, both **already
non-quarantined** and both green solo 3/3 here, are
`lca-cli::e2e_split_reply_366::a_split_terminal_reply_is_never_typed_into_the_composer`
(`43701559681`, head `5c7ef3c6`: `ordinary typing still reaches the composer after a split
reply:` with a pane that had not echoed yet) and
`lca-tui::widgets::autocomplete::trigger::trigger_tests::an_unchanged_token_is_answered_from_the_cache_with_no_second_query`
(same run: `that query started` from a poisoned `Mutex`, i.e. the answering thread did not
reach it inside the row's `yield_now` spin).

**Fixed, by row (2026-11-16, gh #603).** All three took the treatment named above — no
number was widened, and every claim each row made is still made:

| row | the shape that fired | the shape now |
|---|---|---|
| `lca-ui::run_wake::producer_tests` | `an_idle_loop_does_no_work_for_200_ms`: `and the tick still fires: 1` — a hard-coded 200 ms window could not be filled with two 50 ms ticks on a runner ~150 ms late | renamed `an_idle_loop_does_no_work_for_its_own_window`, driven by a pure `idle_loop_bounds(tick)` helper: window = `2 * tick + 150 ms` (**250 ms** at the shipped tick), iteration ceiling = `window / tick * 3 + 2` (**17**). The three clauses are unchanged (no producer wake, no spin, ≥2 ticks), and `idle_loop_bounds_scale_with_the_tick` pinning the arithmetic across ticks 10–200 ms means a future tick change moves both bounds with it instead of leaving a constant behind to flake against |
| `lca-cli::e2e_split_reply_366` | `ordinary typing still reaches the composer after a split reply:` — the paste's `wait_until_painted` (a **settle**, which knows only that the screen stopped changing) returned a frame from before the paste arrived | **positive half first, absence second, on one frame**: `paste_text("hello")` → `wait_for("hello", 10 s)` (the bounded, load-scaled wait, whose echo can only happen through a live input path) → `wait_until_painted` → both `hello` **and** "no reply fragment" asserted against *that* capture. The absence is stronger, not weaker: it is now read from a frame that demonstrably carries typing, where a leaked fragment would appear as `[?62;1;2chello` |
| `lca-tui::…::trigger_tests` | `that query started` from a **poisoned** `Mutex` — the answering thread never got scheduled inside the row's `while … yield_now()`, so `answer`'s `expect` panicked while holding the handle mutex and the next thread's `expect("lock")` panicked on the poison | the fake owns a `mpsc::Sender<()>` signalled **from `start`**, and rows `recv_timeout` on it (`wait_until_started`) instead of spinning. A timeout is a **named harness** message ("this is the harness, not the cache"), `answer` returns `Err` naming what to do instead of panicking, and every lock in the fake tolerates a poisoned neighbour. `a_query_that_never_starts_is_named_rather_than_poisoning_the_mutex` pins all three clauses |

Measured on this box (4 cores, load 6.7) with `-j 8`, i.e. deliberately oversubscribed, three
rounds: **7/7 green each round** (the e2e row 1.6–1.8 s, the tick row 0.31–0.34 s). A fourth
firing of any of these on a hosted runner is now a **product** question, not a fixture one —
the rows no longer wait on a schedule of their own, they wait on the event or window they
assert about.

**Non-quarantined load-only observation (2026-11-15, gh #376 fix-up).**
`e2e_polish::ctrl_c_clears_text_then_exits` (`lca-cli`, real tmux pane) failed **once** on
`test (macos-latest, shell)` (CI `43682728063` attempt 1, head `90478b03`): the assertion
that prints `the first tap clears:` carried a pane still showing `scratch-text`, i.e. the
`C-c` had not reached the composer when the frame was read. It is the **`wait_until_painted`
shape #447 documents**: "the tap cleared it" is an absence assertion, and a settle can
land on a frame *before* the tap arrives (two identical frames is a heuristic, not a
guarantee). Receipts: **green 3/3 on this box** in 1.7-1.9 s each immediately afterwards,
and CI **attempt 2 on the same head was fully green (18/18)**, so the tree is not the
cause. **Not quarantined**: one observation plus one green re-run on the identical commit.
Nothing was loosened. If it fires again the fix is the positive half
`wait_settled_for`/`retry_once` already provides, not a longer sleep.

**Quarantine ledger (closed 2026-09-29).** The Windows quarantine set opened on 2026-09-25 - the three pty tests plus the ConPTY real-terminal pair - is **closed**. All five are green on Windows, both on a console-attached machine and on the hosted `windows-latest` CI leg, after the pseudoconsole-attribute and reader-exit fixes above. No test is `#[ignore]`d on Windows any more, and no new quarantine was needed to get there. The stale-quarantine clock that started on 2026-09-25 stops here; the remaining ignores in the tree are macOS-only (`ENOTTY` on the pty allocation path) and are recorded in the macOS section below.

Two performance numbers do not meet their requirements on Windows, and the measurements are recorded here rather than hidden in a relaxed assertion on the other platforms. NFR-4 bounds instantiation of a precompiled extension at20 ms; the Windows CI measurements are a44.7 ms median on the first recorded run and a101.4 ms median after warmups, the spread itself pointing at endpoint scanning of freshly-created executable pages rather than at instantiation work. The test therefore asserts20 ms on Linux and macOS, where both pass continuously, and150 ms on Windows, with these measurements as its justification. NFR-29's cancellation bound of50 ms does hold on Windows now that the test's clock starts on a genuinely running call rather than during instantiation (the host's in-flight counter exists for exactly that), and it is allowed three fresh-engine attempts because the first observation on a loaded runner lands at56-60 ms when the spinning thread is unrunnable at the moment the epoch moves. On macOS it does not hold on hosted runners: three consecutive readings of74-84 ms, after earlier ones of56-60, the shape of a machine timesharing a compute loop on a sixty-to-eighty millisecond quantum - so the macOS bound in the test is120 ms against those recordings, and the requirement's50 stands unchanged on Linux and Windows. None of these relaxations leak into any other platform.

*Update (2026-11-07, gh #547):* one contributor to that 56-60 ms variance is gone, and
the history above is left as written. The turn used to spawn an OS thread that slept
1 ms and polled the cancel flag, then called `interrupt()` on its own tick - so the
observation waited for a poll period, and on Windows `sleep(1ms)` rounds **up** to the
~15.6 ms system timer quantum, i.e. a third of the 50 ms budget was spent before
Wasmtime saw the epoch move. Cancellation is now a callback registered on the
`CancelFlag` and invoked **inside `cancel()`, synchronously, on the cancelling
thread, before it returns** (`crates/lca-tools/src/cancel.rs`): 0 us, no poller, and
nothing left for the timer to quantise. The per-turn 1,000 Hz wakeup stream and the
`join()` that blocked an async runtime thread at every turn end are both gone; the
turn holds one RAII guard, which unregisters on drop so a hundred-turn session
accumulates nothing. The recorded thresholds above are unchanged - they were
measurements, and the point of this note is that they now measure less. Two honest
limits of the callback rule: a panic in a listener is caught so the remaining
listeners still run, which cannot act in this workspace's `panic = "abort"` release
profile, and the panic hook still prints before the catch fires.

What that is worth in the product, measured through a real tmux pane on this box
(headless cannot see a wakeup, so the pane is the only honest instrument): a turn
streaming deltas, counted by the process's own voluntary context switches over an
eight-second window. The 1 ms poller cost **4,579-6,525 switches on one thread**
across three runs; the callback costs **159-161**, and the extra thread the poller
needed is gone (`threads=8` while a turn runs, `9` before; zero at rest once the
turn ends). The remaining ~160 are the mock provider's half-second ticks and the
renderer's own waits, not cancellation. Escape-to-`cancelled` on the pane measures
159-205 ms over eight trials, against a 12-79 ms floor for a keystroke reaching the
screen through the same capture loop - so the observable latency is the harness's
sampling and repaint, not the cancel, and it is not comparable across machines.

**The second family of macOS elapsed-time bounds (2026-11-10, gh #588).** Three paragraphs up, the NFR-29 recording is a *requirement* bound — NFR-29's 50 ms, relaxed to 120 ms on macOS because the platform cannot reach it — and its per-platform shape lives in `crates/lca-ext-host/tests/nfr.rs`. This is a different family: three **ordinary test rows** whose wall-clock assertion was finer than the platform's scheduler quantum, so they were red on every hosted macOS run while the code they check was correct. Measured on CI run `42701900918` (the first run since the billing lock lifted), and identical on the same cycle's first commit, so the code was not the cause:

| row | macOS observation | bound before | bound now |
|---|---:|---:|---:|
| `lca-subscription::kit::a_cancelled_device_flow_returns_inside_the_cancellation_budget` (fake host) | **280.301 ms** | 150 ms | **500 ms** |
| `regressions …::a_native_cancel_lands_inside_the_device_code_wait` (real `Capabilities` engine) | **298.199 / 366.4 ms** | 250 ms | **500 ms** |
| `lca-ui::run_wake::tests::a_producer_wake_returns_immediately` | **55.227 ms** | `WAIT_TICK` 50 ms | **250 ms against a 1 s deadline** |

The rule, and it is the durable half: **a bound finer than the platform's scheduling quantum is not a bound on that platform.** The first two rows slice their wait 25 ms at a time and then observe the cancel, so 50–100 ms of real work plus one 60–80 ms quantum *is* the number; no bound between 150 and 400 ms can separate a working cancel from a broken one there, because the defect costs 5 s (5.02 s measured with the flag read removed) and one quantum is a sixth of the current slack. Both bounds therefore come from the **defect interval** rather than from the observation: 500 ms proves "did not wait out a 5 s interval" ten to thirty times over, on any scheduler, and it leaves room for a loaded runner to insert three quanta before drifting toward the interval it rules out. The Linux bounds (150 ms measured at 50.7/50.7/54.0, and 250 ms measured at 100.9/101.5/106.0) are untouched.

The third row is the one that needed a different fix, because widening the bound could not work: the fix's reading and the defect's overlap once a quantum is the size of the tick (the fix is 5 ms of sleep plus a quantum, the defect is 50 ms plus a quantum). So the row stops asking "did this beat the tick" and starts asking "did this beat the deadline it was given" — a **1 s** deadline, so a wake-less wait sits out 1000 ms while a producer's wake lands at 5 ms plus at most one quantum, and a 250 ms bound separates the two on every platform. Its own comment records the two mutants: dropping `waker.wake()` reddens the ordering assertion (`Tick` instead of `Producer`) rather than the timing one, and a 300 ms producer sleep reddens the timing assertion at 300.8 ms, so the two assertions keep the two halves of the proof. The general lesson, beside gh #489's: a fixture's own phases are the test's to choose, and a row that compares itself to a *shared* production constant inherits that constant's platform-specific jitter.

### The shell analyzer's Windows vocabulary, and what it does not model (gh #630)

`workspace_scoped` decides *for a platform*: `workspace_scoped_on(command, cwd, workspace,
windows)` takes the flag, `workspace_scoped` is the `cfg!(windows)` form of it, and
`workspace_scoped_for` adds the resolved shell (gh #756). The lexer has three readings
(`Reading::Posix`, `Reading::Cmd`, `Reading::PowerShell`); a command is approved only when
every applicable reading approves:

| chosen shell | platform | readings applied |
|---|---|---|
| PowerShell | any | `PowerShell` |
| cmd | any | `Cmd` |
| POSIX (or none) | Unix | `Posix` |
| POSIX (extension process call) | Windows | `Posix`, `PowerShell` |
| none | Windows | `Posix`, `Cmd`, `PowerShell` |

| shape | POSIX | Cmd | PowerShell |
|---|---|---|---|
| backslash in a token | escape / line join | literal | literal |
| `^` | literal | escape / line join | literal |
| single quote | to next `'` | literal | to next `'`, `''` is one |
| double quote | to next `"` with escapes | to next `"` or end of line | doubled `""`, curly quotes refused |
| `%NAME%`, `%1`, `%*`, `%~dp0` | literal | expansion → review | literal |
| `-enc`, `-enco`, `-encoded`, `-co` | PowerShell prefix rule applies when pwsh is named | same | review |
| `cmd`, `wsl`, `rundll32`, `mshta`, `regsvr32`, `certutil`, `bitsadmin` | execution sinks → review | review | review |

The Windows rows were **false allows**, not false reviews: dropping the backslash deleted the
separator out of every Windows path (`type ..\..\secret` became `type ....secret`, which is not
path-shaped, so no containment check ran), `cmd` had its own escapes and `@` prefix, and a `cmd`
expansion was invisible to a lexical reader. They are now refused where the platform performs
them, and a Windows backslash path is resolved with `\` as a separator even from a POSIX test
job. The cost is one prompt for a harmless Windows format string (`date +%Y%m%d` carries a `%`
pair); a false review is the direction this analyzer prefers.

What is **not** modelled, and will not be by a lexical analyzer:

- **PowerShell's grammar.** `$(...)` is caught by the existing `$` guard, but
  `Invoke-Expression` on a string built from parts, splatting (`@args`), and `& $cmd`
  indirection are not names in any table. Inline code is refused (`-c`, `-command`, their
  abbreviations, `-EncodedCommand`, and the short `-e`/`-ec`); since gh #790 PowerShell is
  approved only when it runs a workspace script with `-File` (or a prefix of it), and
  `-Version` alone stays allowed. A script *file* in the workspace is trusted the way
  `python3 script.py` is, because folder trust is trust in the folder's own code.
- **`cmd`'s own parsing.** `for /f` over command output, `call :label`, and substring forms
  (`%VAR:~0,3%`) are covered only in that they carry a `%`.
- **Indirection a program performs on its own.** The analyzer polices the shell's substitutions,
  not a program that reads `$env:SECRET` itself.
- **The containment check resolves host paths.** On a Linux host a `C:\...` token is a relative
  file name, so "is this inside the workspace" cannot be asked about a Windows path from a POSIX
  job. `tests/regressions/630-trust-and-platform-gates.rs` pins every platform-independent half
  everywhere (the token survives, the path reaches the check, the sinks and prefixes review) and
  the drive-absolute verdict in a `cfg(windows)` row that is skipped by name elsewhere;
  `shell::tests::a_backslash_is_literal_where_an_escape_is_not` pins the lexical half on every
  platform.


## The installers: per-platform behavior

`install.sh` and `install.ps1` (repository root; `docs/installation.md`) have three platform-specific behaviors worth knowing before editing either.

**Linux.** The asset is the musl target, so the binary has no dynamic dependency and runs on any distribution without a compatibility problem; the installer's own job is smaller here than elsewhere because `sha256sum` ships in coreutils on every target distribution — but a container without it is a hard failure by design (FR-INSTALL-2 refuses rather than skipping), not a skip. `$HOME/.local/bin` is *not* on `PATH` by default on many distributions (it is on most modern ones via `~/.profile`), which is exactly why the installer writes the marked block rather than assuming the directory works. The XDG split documented above is unrelated to this: the installer only ever touches the install directory and the user's own rc files.

**macOS.** Gatekeeper quarantines anything downloaded by a browser or by `curl`-based installers that inherit the quarantine attribute, so the installer strips it (`xattr -d com.apple.quarantine`, best effort, after checksum verification) — the honest position is in `docs/installation.md`'s security stance: binaries are unsigned in 0.7.x, the digest is checked first, and the attestation is the provenance path. `shasum -a 256` is the platform's hash tool (`sha256sum` does not exist by default on macOS), and the installer picks by capability rather than by `uname`, so a macOS box with coreutils installed still works. The rc target is `~/.zshrc` because zsh is the default shell since Catalina, but the installer still dispatches on `$SHELL`, not on the OS, since a Linux user running zsh deserves the same behavior.

**Windows.** Three separate things, each of which has bitten an installer before:

- *TLS.* Windows PowerShell 5.1 runs on .NET Framework, whose `ServicePointManager` default protocol list predates TLS 1.2 and is set by the machine's Schannel policy; the installer sets `[Net.ServicePointManager]::SecurityProtocol` to include `Tls12` **before** the first download, because afterwards the failure is an opaque `Unable to connect to the remote server` on a machine whose browser works fine.
- *Execution policy.* `irm ... | iex` needs **no** policy change and no `RemoteSigned` exemption: the execution policy governs *files on disk*, and nothing here is executed from a file — the text arrives in memory. The documentation says so explicitly because the reflexive advice (`Set-ExecutionPolicy RemoteSigned -Scope CurrentUser`) is a real, unnecessary change to a machine's security configuration, and telling a user to make one in order to install a tool is worse than the tool.
- *PATH.* The user `Path` is a registry value under `HKCU:\Environment`, not a file, and it is frequently `REG_EXPAND_SZ` containing `%SystemRoot%` entries contributed by installers that ran years apart. The installer reads it with `[RegistryValueOptions]::DoNotExpandEnvironmentNames`, remembers the value kind, appends its own directory only if neither the user nor the machine `Path` already contains it, writes back with the original kind, and broadcasts `WM_SETTINGCHANGE` — so a `REG_EXPAND_SZ` value is not silently downgraded to `REG_SZ`, an existing entry is not duplicated, and a terminal opened *after* the install actually sees the new directory. The rc-file discipline on POSIX and the registry discipline here are the same rule wearing different clothes: append one owned thing, never rebuild what you did not write.

## The web target

*Annotation (2026-12-30, gh #681):* the web target is in active development. This section predates its execution model; gh #683 and gh #687 revise it.

**Target-gated dependencies and the web check (gh #684).** The workspace `tokio` base carries only the feature set `wasm32-wasip2` accepts (`sync`, `macros`, `io-util`, `rt`, `time`); a native crate that needs more adds it in `[target.'cfg(not(target_arch = "wasm32"))'.dependencies]`, never as a Cargo feature (gate 1 runs `--all-features`, so excluding features cannot express a target). Native-only dependencies (`hyper`, `hyper-util`, `tower-service`, `http-body-util`, `hyper-rustls`, `rustls`, `webpki-roots`, `tokio-rustls`, `lca-ext-host`, `arboard`) live in the same target table, and dev-dependencies that pull unsupported features follow the rule. `proptest` disables its default `fork`/`timeout` features because `wait-timeout` has no wasm build. The architecture test reads both plain and target tables, and reports renamed dependencies by their real package name, so a gated edge stays an edge. The `web-check` push job runs `scripts/web-check.sh` over `scripts/web-crates.txt` for the portable crates (fifteen after gh #690); the list only grows as crates are ported.

**The outbound transport trait (gh #686).** All outbound HTTP runs through one public `HttpTransport`/`BodySource` seam in `crates/lca-tools/src/transport/`. The native backend (`transport/native/`) owns hyper, rustls, the proxy connector and the pinned resolver; the capability gate, consent, denial records, OAuth flow hosts, the rebinding check and redirect rules stay above the trait in `Capabilities`. The native build pins the checked addresses inside that backend; the web build's installed transport reports `AddressPolicy::HostnameOnly`, so the engine decides from the host spelling alone and never calls the system resolver. `net_request_async` and `net_read_body_async` use the same admission and exchange and are `Send`; the blocking forms drive the same futures. On wasm, `transport::install` supplies the page's transport once per instance, and a stub with `HostnameOnly` refuses with `Unavailable` when none was installed. `lca-registry` uses the same trait and has no hyper, rustls, tower-service or proxy copy of its own.

**The single-thread turn runtime (gh #688).** `lca_tools::rt` is the one place that knows how to wait. Natively it re-exports `rt/native.rs` (Tokio, unchanged behaviour: `block_on` keeps the three caller shapes, `blocking` is `spawn_blocking`, `sleep` and `timeout` wrap Tokio, `checkpoint` is a no-op, and `rt::fs` wraps `tokio::fs`). On `wasm32-wasip2` it re-exports `rt/local.rs`, which is compiled on every target with no wasm-only code so its unit tests run natively: a thread-local task map, per-future wake flags, a `BTreeMap` of timers, `MAX_IDLE` 50 ms waits through an installable `IdleWait`, nested `block_on` that never re-polls a future on the stack, and `spawn_local`/`LocalTask` (drop detaches). `rt::blocking` runs inline at the first poll on wasm; `rt::fs` uses `std::fs`; `rt::checkpoint` performs one zero wait so cancel events and local tasks run between tool rounds; a pending future with no task, timer or event source panics by name (`nothing can wake this future`) instead of hanging. There is no Tokio runtime on wasm: `tokio::sync` and `select!` stay because they need none, and `ci/web/clippy.toml` refuses every timer, spawn, blocking and `blocking_recv` call that would compile and then trap, plus `block_in_place`, `Runtime::new`, `Handle::block_on` and `interval_at`. No std lock is held across anything that can wait: `ExtensionProvider::list_models` clones the settings first and `Session::cancel` releases its state lock before running listeners. `lca-tools`, `lca-registry`, `lca-core` and `lca-sdk` join `scripts/web-crates.txt` (fifteen crates after gh #690), and `scripts/web-test.sh` runs `lca-tools`'s `web_backend` and `lca-sdk`'s `wasip2_turn` (a whole turn on wasmtime, including nested compaction completion, retry backoff, guard deadline, gitignore search, cancel, saved grants and resume).

**The `lca:embed` world and the headless component (gh #690).** The embedding contract lives in `crates/lca-web-io/wit/lca-embed.wit` as package `lca:embed@0.1.0`, deliberately outside `wit/` so it never moves the `lca:ext` ABI. Its `io`, `siblings` and `output` interfaces are the imports every embedding component shares; `world agent` exports `session`. `lca-web-io` generates the `imports` world once (its `bindings` module is the only `unsafe`, with `#![deny(unsafe_code)]` on the crate) and `lca-web` generates `agent` against the same WIT with a `with:` map pointing every import at that one generated copy. Its event reactor keeps state thread-local and routes `io.wait` events in two steps so no handler runs under the borrow: completions wake their waiter, `exec-output` buffers and wakes the command future, `cancel(n)` only fires the current numbered turn (its `TurnGuard` drop ends the turn), terminal events go to the optional handler (#701), and sibling frames to their handler (#695). `IdleWait::idle(max)` rounds up to whole milliseconds before `io.wait(Some(ms))` so a sub-millisecond wait cannot spin, `has_sources()` is true, `Completion` is `Send` (it holds only the request id and aborts on drop), and a synchronous `wait_for` inside a polled `service_task` fails a debug assertion (rule 2: service tasks await completions instead of blocking). `lca-web-io`'s permission adapter maps `once`/`always`/`deny` to the permission layer (cancelled or failed is denied), `http.rs` is the wasm `HttpTransport`/`BodySource` backend, and `exec.rs` implements `HostExecutor` with an `rt::timeout` two seconds past the command's own limit. `lca-sdk::setup` grew `HostState::load`/`open` and `agent_config` so the SDK builds the same merged config, trust, prompt, skills, tool executor, compaction and nested-completion wiring as headless `wire` without `lca-cli`; `Session` gained `with_event_observer` (called before the 256-event broadcast so a long reply loses nothing), `close` and `loaded_truncated`. `lca-web` exposes `version`, `open` (options or resume), numbered `send` (`turn_outcome_json`), and `close`; the `scripted-provider` feature (off by default, so `scripted.json` never reaches the release component) adds provider name `scripted` reading `<data-dir>/scripted.json`. `scripts/web-check.sh` builds the release component, prints its byte size, checks the release lacks `scripted.json`, builds the debug scripted component, and runs the wasmtime host suite (`crates/lca-web/tests/component.rs`, skipped by name without `LCA_REQUIRE_WASM=1`). `scripts/wasm-check.sh` treats only `/extensions/` cdylibs as extensions, so the component is not mistaken for one.

**Calls that compile and then trap (gh #685).** `std::process::id()` and `std::env::temp_dir()` compile on `wasm32-wasip2` and trap at run time, and `File::try_lock` answers `Unsupported`. Production code uses `lca_protocol::instance_id()` (the process id natively, one random fixed value on wasm) and `lca_protocol::temp_root()` (`$TMPDIR`, then `$HOME/.lca/tmp`, then `/tmp`, empty counts as unset). `GrantStore` saves without the lock when the file system returns `Unsupported`, so stores on a network mount without locks lose an update at worst instead of failing every save. `scripts/web-test.sh` runs the portable crates' own tests under wasmtime, and `ci/web/clippy.toml` refuses new calls that compile and then trap.

The `wasm32-wasip2` build, per FR-WEB-1, has no real filesystem, no real process table, and no raw sockets, because it's running inside whatever sandbox the browser or Node's WASM engine provides, not on an operating system of its own. Three capabilities behave differently here as a direct consequence, not as an oversight:

`fs` and `net` are entirely host-delegated, per FR-WEB-3: the embedding JavaScript application supplies the actual filesystem and network implementations, and the agent's own I/O backend trait, per ADR-0013, calls through to whatever the embedder wired up rather than making a real syscall. What an extension sees as `fs.read` or `net.request` in the web build is only as capable as the embedding application chose to make it.

`process` and `pty` have no meaningful implementation at all in this build; there is no process to spawn. A provider or tool extension declaring either capability in its manifest can still be installed, since the manifest and consent model don't need to know which build they're running under, but an attempt to actually call `process.spawn` or `pty.spawn` in the web build returns a permission error identical in shape to a denied grant, not a crash, and an extension author who wants their component to work in both native and web deployments should treat these two capabilities as potentially unavailable rather than always present. The refusal comes before the permission question, so nobody approves a program that cannot run. `shell` is offered to the model only when the page supplies a command runner, and `delegate` never is. A page served through `serve-http`, the loopback listener of a sign-in and opening a link are refused by name in the same way (gh #687).

`net-local`'s premise, reaching another device on the user's own network, runs into the browser's own Private Network Access restrictions: a web page generally cannot reach a private IP address from JavaScript without the browser's own separate permission flow, independent of anything this project's capability model grants. A local-provider extension such as LM Studio or Ollama's, which assumes `net-local` reaches a real local server, is not expected to function inside a browser-embedded build for this reason, and this is a browser platform constraint, not a gap in this project's own design.

The extension hosting mechanism itself, sibling instantiation through `jco` rather than a nested WASM runtime, is specified in ADR-0018 and is the reason none of the above needed a second, WASM-specific capability-enforcement implementation: the same capability grants and the same host imports apply, only the transport connecting an extension's calls to the host's implementation of them differs between the native and web builds.

The page must be served with `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp`, over HTTPS or localhost, and without them the SDK refuses to boot and names the missing header.

## Suspend: `Ctrl+Z` exists on unix and says so on Windows (gh #403 gap 4)

`SIGTSTP` is a unix job-control signal with no Windows equivalent, so `Ctrl+Z` cannot suspend LCA there. **What pi does there, and LCA mirrors** (`core/keybindings.ts:30-33` @ `c63b40f4a`): `app.suspend` is **unbound by default** on native Windows (`defaultKeys: process.platform === "win32" ? [] : "ctrl+z"`) and `Ctrl+Z` goes to **undo**, which a native console delivers and which is what a reader there expects. The key is therefore never silent - it undoes - and the notice ("Suspend to background is not supported on Windows", pi's `handleCtrlZ` at `interactive-mode.ts:4762`) fires for a **remapped** `app.suspend`, which is the only way to reach it on that platform. LCA keeps the action reachable for exactly that reason, and the refusal is a status rather than an error because nothing failed. Nothing is torn down on the refusal: the alternate screen is only left once a suspend is certain, so a platform that cannot suspend keeps its frame. (Before this note, this paragraph claimed the notice fired on `Ctrl+Z` itself; the default map made that false, and rows now pin the mapping and the reachable notice.)

On unix the sequence is `leave` (restore the tty) → `stop` (drop the reader) → `SIGTSTP` to the **process group** (so a shell child stops with us) → `start` → `enter`. `TSTP` rather than `STOP` because it is catchable and a parent `strace`/job-control layer can see it; and the group rather than the pid because a suspend that leaves a child in the foreground is worse than no suspend.

Two guards pi carries are **not** ported, and the reason is structural rather than an omission:

- pi keeps a Node timer alive across the stop (`setInterval(…, 2**30)`) so the event loop has a ref'ed handle while suspended. Rust threads are not tied to an event loop, so the suspend is a process stop and holds by construction.
- pi shields `SIGINT` while suspended so `Ctrl+C` in the shell does not kill the backgrounded process. LCA does not, and the reason is a measurement rather than an omission: a `Ctrl+C` typed at the terminal **cannot reach a suspended job at all** (a stopped job is not the foreground process group, so the tty's `ISIG` path delivers the signal to the shell), while an explicit `kill -INT <pid>` reaches it and kills it on resume with status 130. Only a deliberate `kill` can get there, and silently discarding it while stopped would make LCA the one program that ignores it. The table and the three deliveries are in `crates/lca-tui/src/engine/signals.rs`'s `suspend()` doc, and the receipt row is `a_suspend_round_trips_and_a_later_ctrl_c_still_cancels_a_turn`.

## A command must not outlive a killed LCA (gh #617)

Every spawn that runs a command gives it **its own process group** - `crates/lca-tools/src/process.rs:323` and `:387` (`spawn_direct*`), `crates/lca-tools/src/pty.rs:388` (the pty session), `crates/lca-tools/src/ops.rs:372` (the shell tool's piped transport), and `crates/lca-tools/src/process.rs:460` (`spawn_inherited`, the interactive `!`/`!i` handoff). The group is what makes teardown one call: `TreeChild::kill_tree`, `PtyChild::kill` and the exec future's timeout/cancel arms all signal `-PGID`, and `TreeChild`/`PtyChild` also do it from `Drop`.

**None of that runs when the process is killed.** `SIGINT`, `SIGTERM`, `SIGHUP` and `SIGKILL` end the process without unwinding, so no `Drop` runs; and an ordinary `/exit` with a command still running ends the runtime without dropping the futures that own the spawn. The command therefore survived, with `ppid 1`, holding its pty, its CPU, and a place in the user's process table. Measured on real panes before the fix:

| signal | piped `!cmd` (shell tool) | `pty` capability session | interactive `!i` handoff |
|---|---|---|---|
| `SIGINT` | orphaned | orphaned | orphaned |
| `SIGTERM` | orphaned | orphaned | orphaned |
| `SIGHUP` (tmux `kill-server`) | orphaned | same mechanism | same mechanism |
| `SIGKILL` | orphaned | orphaned | orphaned |
| plain `/exit` mid-command | orphaned | - | - |

Zero survivors after, in the same panes (`crates/lca-tools/tests/death_watch.rs` is that measurement as a row, with a helper process it `SIGKILL`s).

### The floor is a pipe, not a handler

A signal handler can only see the signals it is installed for, has to be async-signal-safe, and cannot see `SIGKILL` at all. What the kernel does for **every** death is close the process's file descriptors, so that is the signal LCA actually uses: each command's tree is watched by a small `sh` helper that blocks on the read end of a pipe whose write end only LCA holds. LCA dying closes the write end, the helper's `read` returns EOF, and the helper kills the group. Nothing is written to the pipe, ever, and both ends are `O_CLOEXEC` - which is load-bearing: a child that inherited the write end would keep the helper from ever seeing EOF.

| platform | mechanism | who provides it |
|---|---|---|
| Linux, macOS, every unix | `DeathWatch`: a `sh` helper holding the pipe's read end, killed the moment the owner's write end closes | this tree (`lca-tools/src/process.rs`) |
| Windows | a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; process death closes the handle and the kernel kills the job | the kernel (`crates/lca-tools/src/ops.rs`, `windows_job`) |

Three things about the unix helper are deliberate and each has a failure behind it:

- **`kill -9 -- "-PGID" 2>/dev/null || kill -9 "-PGID"`.** The `--` is what procps needs (without it `/bin/kill` before 4.0.5 truncates `-1234` to `-1` and kills every process of the uid - see the `kill_process_group` note), and `--` is exactly what **dash's builtin `kill` rejects** (`kill: Illegal number: -`). The first version of this line was the single `--` form and silently killed nothing under `/bin/sh` on Debian; the behavioural row caught it, and `tests/regressions/617-*` pins both spellings.
- **The helper is a sibling, not a wrapper.** The command's `ppid` is still LCA and its argv in `ps` is exactly what the caller asked for; the helper is one extra `sh` process per live tree, with null stdio, in a group of its own. Its own group matters: a `kill -INT -PGID` aimed at LCA (the #403 delivery) must not kill the watcher before it fires.
- **It is disarmed with its tree.** `kill_tree`/`PtyChild::kill` take the watch before killing the group, so the ordinary exit kills the helper rather than letting it fire at a group that is already gone.

**What the user sees:** one extra `sh -c read -r _; kill -9 -- ...` line in `ps` per running command. It is a supervisor, it has no output, and it exits with the tree. Nothing else about the command changes - same argv, same process group, same exit status, same pipes (`the_watchdog_does_not_change_the_childs_argv_group_pipes_or_exit_status`).

**What it does not cover:** the window between the command's `spawn` and the helper's (one `sh` fork, about a millisecond), and a machine that kills everything of the user's (`kill -9 -1`) - nothing survives that. Windows' floor has no such window: the job exists before the command can outlive anything. The `$EDITOR` composer handoff is **not** on this floor yet: it spawns through `lca-cli`'s `editor.rs` in LCA's **own** process group (an interactive editor must receive the terminal's `Ctrl+C`, which goes to the foreground group), so it dies with a group signal but not with a pid-targeted kill. Arming it means either giving it its own group and making it the tty's foreground group, or watching our own group - both a larger change than this cycle's, and recorded in the gh #617 report as the remaining path of the same class.

**A hostile command gains nothing.** The helper observes one bit - whether its owner is alive - and holds no descriptor of the command's. The write end is the only descriptor LCA keeps, and it is never written.

## A dead terminal

A closed pty (`POLLHUP`, or a read that returns 0) and a `SIGHUP` are the **same event from two directions**, and both exit 129 after flushing. `poll` reports `POLLHUP|POLLERR|POLLNVAL`, which outranks `POLLIN` - a hung-up pty is also "readable", so a classification ordered the other way sees a permanent key and the reader spins. Windows has no `SIGHUP`: a closed console surfaces as a failed `ReadFile`, which the reader's end-of-file arm classifies the same way.

## Input reassembly: what times out into a keystroke, and what drops (#368)

`StdinBuffer` accumulates until a sequence is provably complete, and the 50 ms timeout is what decides the ambiguous cases. Three rules, and they are deliberately different:

**An introducer with no terminator is not a sequence.** A legacy terminal sends `Alt+]` as `ESC ]`, `Alt+P` as `ESC P`, `Alt+_` as `ESC _` - the OSC/DCS/APC introducers with nothing after them. Waiting for a terminator that is never coming means the key and **every keystroke after it** glue into one unreadable event, and the session looks frozen. So on expiry the two introducer bytes are delivered as the meta pair and the remainder is **reparsed** as input (so a `Ctrl+M` in what was typed is still Enter, not two literal characters). `ESC [` is deliberately **not** in this set: a bare `ESC [` is `ctrl+alt+[` *and* the first two bytes of a half-arrived arrow key, so splitting it would trade one ambiguity for another.

**A reply head we asked for is dropped, with its tail.** `OSC 11`/`OSC 7501`/`DA1`/Kitty-flags heads that have *committed* (`ESC ] 11 ;`, `ESC [ ?`) are discarded rather than typed, and a bounded content window keeps the tail from being typed either (#366). `DCS > |` (XTVersion) and `APC G i=1` (Kitty graphics) join that table here - they were the gap.

**The terminator table.** `BEL` and `ST` (`ESC \`) end an `OSC`; **`ST` only** ends `DCS` and `APC`, because `BEL` is an ordinary body byte inside those strings. A `CSI ?` reply ends on its own final byte - and since a head that has not reached one could still become any of `u`/`c`/`n`, any of the three closes the tail window.

**Two ambiguous heads are the accepted cost**, pinned as rows rather than implied: a reply split at the *bare* `OSC`/`DCS` introducer is indistinguishable from the corresponding Alt key plus typing, and is therefore recovered as keystrokes. pi draws the line in the same place. The reported splits - mid-body, or one byte past the introducer - are closed.

## Streamed text: a read boundary is a byte boundary, not a character one (gh #405 gap 4)

A pipe read ends wherever the kernel's buffer ends, so a UTF-8 codepoint can straddle
two reads. Every `String::from_utf8_lossy(&chunk)` therefore invents a `U+FFFD` for a
character that is not invalid, merely late — and once the bytes are decoded that way the
information needed to fix it is gone, because the leading bytes were replaced rather than
kept.

Measured on this box, before the fix, on the three paths that read bytes:

| path | input | before |
|---|---|---|
| tool output (`lca-core`) | `"日本語の日本語の日本語の日本語"` in 8-byte reads | **10** × `U+FFFD`, painted in the bash card |
| keyboard (`stdin_buffer`) | `"日本語"` split after byte 2 | `"��本語"` |
| `!` command output (`lca-cli` `tui/hooks.rs` `read_into`) | `"日"` split after one byte | **3** × `U+FFFD` in the card |

All three now decode through `lca_protocol::Utf8Stream`, which holds a partial codepoint until
the next read completes it. Three states, deliberately distinguishable:

- **incomplete** — a valid prefix of a codepoint. Held, silent, and `has_pending()` says so
  (a UI that shows a spinner cares). Never replaced: this is the case the bug got wrong.
- **invalid** — a byte that cannot begin any UTF-8 sequence, or a continuation that
  contradicts its lead. Replaced **once, visibly**, and decoding continues after it, so
  one bad byte cannot swallow the rest. Silently dropping it would hide a real fault.
- **incomplete at end of stream** — a transfer cut mid-codepoint. Reported **once** by
  `finish()`, because nothing can ever complete it and losing it invisibly is worse.

`str::from_utf8`'s own `valid_up_to` / `error_len` are the authority for which state a
buffer is in, so there is no hand-rolled byte-class table to drift from the standard.

**The text accumulator was never the problem.** `lca-ui`'s transcript appends `&str`
deltas to a `String` and renders the whole accumulated text, so a document with a
true-colour SGR, an OSC 8 link, CJK and an emoji renders byte-identically in 1 chunk and
in 200. A guard aimed at the accumulator would have passed while the card painted
replacement characters, which is why `tests/regressions/405-stream-chunk-boundaries.rs`
pins the decoder and the equality rather than the string building.

**And an incomplete *escape* is a different case from a split one.** A sequence split
across reads reassembles in the accumulator; what needed handling is a sequence that is
incomplete **in the final text** (a truncated `\x1b[38;5` at end of stream), which is why
`sanitize_incomplete_escapes` drops a trailing tail rather than the renderer tolerating a
broken one — a truncated escape can never be repaired once its bytes are gone, so the
buffer is the only place the information still exists. Two defects in that sanitizer
were found by measuring it, not by reading it: a **backward** scan mistook an OSC's `ST`
terminator (`ESC \`) for an unterminated opener and dropped every character after it
(`"a\x1b]0;title\x1b\\b"` lost the `b`; a bare `ST` ate the rest of the row), and past
its 4 KiB bound it returned the text **unchanged**, letting a raw `ESC` reach the terminal
— the control-byte injection the function exists to prevent. It is a forward scan now,
and past the bound it drops the one control byte and keeps the payload.

## A pty's end-of-stream is a platform-specific claim (gh #535)

`pty.read` answering `None` means "the session ended" — and the hard part is that a pty's
master reports its end on terms of its own. The child exiting does **not** mean the bytes it
wrote have been drained, and the platform that keeps proving it is macOS: there a
*drained* master stays **permanently readable** (a read answers zero bytes), so `poll`
reporting `POLLIN` cannot distinguish a late tail from the end of the stream.

That combination produced the same failure twice, in `pty_spawn_delivers_terminal_output` on
macOS CI, as `exit 0` with an empty result — the host having declared the session drained
while `echo pty-ok`'s output was still in flight. gh #477 met the shape first and answered it
with **one** 4 ms grace window after a confirmed child exit; that is a guess, and 4 ms is
what the guess was. The phase is now:

| aspect | value | why |
|---|---|---|
| attempts | `DRAIN_ATTEMPTS = 20` | a bound you can multiply, unlike a single sample |
| step | `DRAIN_STEP = 5 ms` | a real window per attempt |
| ceiling | 100 ms | spent **once** per session, at shutdown, never in steady state |
| who pays it | only a platform whose drained master still claims readability | macOS |
| who does not | a platform whose kernel answers "nothing more is coming" | Linux sets `POLLHUP` and never `POLLIN`, so the zero-timeout probe answers `false` and the loop returns at once |

The sleep is **unconditional in that branch on purpose**, which is the exact opposite of
gh #477's bug: that one re-read with no wait at all and ran at a measured 614,104 calls per
second. A branch that only slept when a read returned no data would spin on macOS, because
"readable and empty" is precisely the state there; a branch that sleeps whenever the master
claims readability costs at most 100 ms where the kernel cannot be trusted and nothing where
it can. `tests/regressions/535-pty-drain-window.rs` pins all three properties structurally —
attempts, the wait, and the immediate exit — so a future simplification cannot quietly restore
either the one-shot window or the spin.

**Gh #606: instrumented, and the bound deliberately not widened.** The five firings:

| run | head | shape |
|---|---|---|
| `42069077201` | — | `exit 0`, empty payload |
| `42166657159` | — | `exit 0`, empty payload |
| `43796693310` | `08c22855` | `exit 0`, empty payload |
| `43804606795` | `330180a6` | `exit 0`, empty payload |
| (fifth, same family) | — | `exit 0`, empty payload |

Nothing recorded how far the drain window got, so all five produced the same line. The answer
this cycle is a **diagnostic**, because a bigger number cannot be justified without one:
`PtyChild::drain_diagnostic` carries `attempts` (this session, not per call), `windows` (how
many drain phases concluded — the field that catches a per-call reset, which `attempts` cannot
where a platform concludes at its first attempt), `bytes` (the session's total), and
`slave_closed`/`exhausted`. It surfaces in two places and **never in `pty.read`'s answer** (the
ABI return stays `option<list<u8>>`): a `pty.drain` event on the host's internal debug file, and
— the one that matters for CI — the conformance row's own failure message, so a sixth firing reads
e.g. `attempts=20 windows=1 bytes=0 slave_closed=false exhausted=true`, i.e. "the 100 ms window
was spent and the kernel never named the end", instead of `exit 0`.

Two production facts changed with it, both cheap and both asserted:

* the probe now reports `POLLHUP`/`POLLERR` as well as `POLLIN`. `POLLIN` alone cannot separate
  a live tail from a macOS master that is drained yet readable; where the kernel *does* name the
  end the window stops instead of sleeping out its ceiling, and `slave_closed` records it.
* a concluded drain is **sticky per session**. Without that, a caller polling a finished session
  re-entered the window on every call — measured on Linux, where it concluded at attempt 1, so
  the symptom was invisible until the `windows` field existed: 20 further reads drove `windows`
  from 1 to 21 and `attempts` from 1 to 20. On macOS the same shape is 20 x 5 ms per call, a
  shutdown cost nobody would have seen except as slowness.

The rows that pin this live beside the engine (`crates/lca-tools/tests/pty.rs`):
`the_drain_reports_how_far_it_got`, `a_tail_after_the_child_exits_is_still_read`,
`a_drained_master_does_not_spin`. **What they cannot prove is stated in their own doc comment**:
Linux names the end, so its drain concludes at the first attempt and the rows are green before
and after the change. A macOS-shaped master (drained yet permanently readable) cannot be
constructed here — which is exactly why the diagnostic is the deliverable and the bound waits for
a number from it.

## A ConPTY close waits on its own reader (gh #629 §4)

`ClosePseudoConsole` is not a handle close. It **flushes** whatever the console's
conversion pipeline still holds into the host-owned output pipe, and it returns only
once that write has been taken. The pipe holds 64 KiB, and the host's reader is
`pty.read` — which a caller reaches *after* it has waited, if it waits at all. So a
child that writes more than 64 KiB and exits before anyone reads leaves the pipe
full, and the close blocks forever inside a synchronous Win32 call on the same
thread whose caller is waiting for the session to end. `pty_wait`, `pty_kill` and
`pty.read`'s end-of-stream branch all call it, so all three could hang, and there is
no timeout to give a synchronous Win32 call.

The order is therefore **drain, then close, with the drain running during the
close**: `close_console_drained` starts a scoped thread that reads the output pipe
until EOF and hands what it reads to the session's `pending` buffer, calls the close
on the calling thread, and joins. The console's last frames come out (that is what
the close is waiting for), and `pty.read` serves `pending` before the pipe, so a
caller that waited first still gets the tail. The buffer is capped at 4 MiB: a child
that produced more than its reader ever asked for must not grow the session's memory
without limit, and past that the tail is dropped rather than the session killed.

The same family, fixed beside it: `Console::new` closed no pipes when the second
`CreatePipe` or the `CreatePseudoConsole` call failed (two kernel objects per failed
spawn), and `spawn_with_console` leaked its `PROC_THREAD_ATTRIBUTE_LIST` when
`UpdateProcThreadAttribute` returned zero. Both are closed/freed on every path now,
the attribute list by a guard so a future early return cannot forget it.

The row is Windows-only, `crates/lca-tools/tests/pty_windows_629.rs`: a `cmd.exe`
loop writes ~480 KiB and exits immediately, and `pty_wait` must return inside a
bounded receive (on another thread, because the regression is an infinite block, not
a slow answer). **It cannot run on a Linux box** — the `windows-latest` leg is its
only evidence, and that is what the matrix is for.

## Cancellation is per call, not per extension (gh #627)

A WASM extension hosts up to seventeen **worlds** — a turn's provider, tool,
compaction and hook calls, plus everything that is *not* a turn: the interface's
`render` (polled at 60 Hz), slash commands, `/model`'s model listing, the login
flow, `on_post_turn_end`, `on_session_close`, and inbound `serve-http` requests.
Until gh #627 they all shared one cancellation latch.

The latch was extension-global: `interrupt()` set a flag, every `arm()` (i.e.
every checkout, from every world) bumped the engine epoch while the flag stood,
and only `turn_started()` — called by the *next* LLM turn — cleared it. So
pressing `Esc` to cancel a turn made every non-turn world trap on its first
instruction:

* a UI panel stopped painting (its `render` trapped every frame, so the panel
  froze or blanked until the user typed another message);
* slash commands, `/model`, `/login`, `on_post_turn_end` and `on_session_close`
  failed with `CallError::Cancelled`;
* an inbound `serve-http` request answered **HTTP 500**, and the refusal was
  written to the denial journal as if the extension had done something wrong.

The fix is a **`CallScope` per call**: a checkout takes its own generation (the
extension's monotonic call counter), records the engine epoch it armed against,
declares its `CallKind` (`Turn` or `OutOfTurn`), and carries its own `cancelled`
bit.

* `interrupt()` marks **the turn-scoped scopes that are live at that instant**
  and bumps the epoch once. Nothing is marked for a later call to inherit.
* Each store's `epoch_deadline_callback` answers the bump for **its own scope**:
  `Interrupt` when that call is cancelled, `Continue(1)` otherwise. That is also
  what stops a bump from assassinating a sibling call on the same extension —
  previously any bump trapped every store of that extension whose deadline was
  armed.
* A scope **finishes** when its call returns (success, error or trap), so the
  next call starts clean.
* A **turn-scoped** call that starts while the turn is already cancelled still
  inherits the cancel at checkout — which keeps the 2026-10-01 Windows hang fixed
  (a cancel that races call setup is not absorbed). An **out-of-turn** call in
  the same window starts clean, because the cancel is a statement about the turn.

What the host no longer has: an `engine()` accessor that tests used to drive
cancellation with. A bare epoch bump is not a cancel any more (the callback asks
the call), so the rows that need a cancel call `interrupt()` — the product path.

The **capability engine** had the same latch one layer down, and a live pane found
it after the host half was fixed: `interrupt()` also sets
`Capabilities::cancelled`, which every host `net`/OAuth wait consults, and only
`turn_started()` cleared it. So a slash command whose guest asked for a
completion — `/handoff.handoff` with the handoff extension installed locally —
answered

    the handoff could not be completed: Error::Io("completion failed:
    extension call failed: openai-compatible: i/o error: request cancelled by the user")

for the rest of the session. A wait is now cancelled by a cancel that lands
**while it waits**: `Capabilities::cancel` bumps a generation, `drive_cancellable`
captures the generation before it starts and returns early only when it moves.
The latched flag stays for the native callers that poll `is_cancelled` and own
their own reset (the MCP retry backoff).

The kind is declared at the **call site**, not derived from the world: the
`provider` world serves both a turn's `stream_completion` (`Turn`) and `/model`'s
`list_models`, the identity operations and the login flow (`OutOfTurn`). The same
holds for the `tool` world (`execute` is a turn call; `schema`/`specs` are
registration) and for `command` (a slash command is out-of-turn).

### Building `js-host`: the pinned WASI SDK (gh #192, ADR-0060 P0)

`extensions/js-host` is the one extension component that compiles C (QuickJS-NG)
inside its `wasm32-wasip2` guest build. `rquickjs-sys` falls back to a `curl`
download of wasi-sdk-24 into `OUT_DIR` when `WASI_SDK` is unset, so the repo
never lets that path run: `scripts/wasi-sdk.sh` pins wasi-sdk **24.0** with a
recorded SHA-256 for each upstream host asset (x86_64/arm64 Linux, x86_64/arm64
macOS, x86_64 Windows; Apache-2.0, see the script header for the hashes), unpacks
to `.cache/wasi-sdk-24/<platform>` and prints the path. `scripts/wasm-check.sh`
exports it before every component build; `build.rs` compiles QuickJS against
that SDK and touches no network once the cache is warm. CI caches
`.cache/wasi-sdk-24` keyed on the script hash in the `extension components
build` job and in the `publish`, `publish-extensions` and `unstable` wasm build
steps. That wasm job runs on **ubuntu**; the macOS and Windows test/clippy jobs
build the workspace natively only, and because `rquickjs` is a
`cfg(target_arch = "wasm32")` dependency they need no C toolchain or SDK. An
external `WASI_SDK` is accepted (validated for `bin/clang`, `bin/ar` and
`share/wasi-sysroot`); Windows arm64 has no upstream wasi-sdk 24.0 archive, so
that host needs an external SDK. Debian's system `wasi-libc` plus clang was
tried as a shim and rejected: the pinned tarball is the same toolchain on every
OS and is what CI can cache reproducibly. A cache-cold local rebuild with `WASI_SDK` set from the cache, `CARGO_NET_OFFLINE=true` and dead proxies proved the offline path (no download line; `rquickjs-sys` reports the cached `CC`/`CFLAGS`/`AR`).

## Cross-cutting: what "works everywhere" actually means here

A requirement stated as applying to all platforms, in the requirements and design document, means the behavior is identical from the perspective of the agent's own logic and the extension ABI; it does not mean the underlying mechanism is identical. The `fs` scope-escape check is one function with one contract everywhere and two different, platform-specific canonicalization implementations underneath it. The cancellation flow is one behavior, kill everything a turn started, with a process-group kill on POSIX and a Job Object kill on Windows underneath it. Extension authors and first-party contributors alike should write to the contract, not to a mechanism, and platform-specific tests, not just platform-specific code, are what keeps the two from drifting apart silently; the Windows CI job being non-optional, per the testing plan, is the concrete enforcement of that principle rather than a formality.

## Real-terminal tests: platform gating

The real-terminal tests (testing plan section 14) drive the TUI in an actual terminal, so a leaked secret, a stale resize row, or a hostile escape sequence is visible where a virtual-buffer test cannot see it. The harness is platform-native: Unix runs under `tmux` and asserts through `capture-pane`; Windows will run under a pseudo-console (ConPTY), the same mechanism the `pty` capability uses, and assert through the console buffer.

The gating is part of the contract, not an afterthought. `tmux` has no Windows build, so the Unix tests carry `#[cfg(unix)]` and probe `tmux -V` at runtime: a machine without `tmux` skips them with a named reason and never reports a failure for the tooling's absence. Windows builds simply do not contain the Unix tests, and the ConPTY tests, when they land, are `#[cfg(windows)]` in the same way. The Linux CI job carries `tmux` preinstalled and runs the Unix set; the macOS job installs it via Homebrew and every CI leg exports `LCA_REQUIRE_TMUX=1`, which fails a test outright instead of skipping it when the harness is absent (#104). Pane driving may still be quarantined if it proves flaky (testing-plan section 13), so an absent run is always a documented state rather than a silent gap. One macOS-only trap for tests that read the grant store: scratch directories hang under symlinked `/var` while the store keys the canonical `/private/var` path, so assertions must canonicalize exactly like `canonical_key` does (#104).

## Known macOS failure (tracked)

Five pty tests fail on macOS CI with `ENOTTY` ("Inappropriate ioctl
for device") or the panel session never coming up behind that same
allocation path: `pty_spawn_delivers_terminal_output`,
`pty_spawn_delivers_program_output_and_exit_code`,
`pty_forwards_keystrokes_both_ways`, and the two ui-example panel
tests (`all_four_regions_render_and_the_panel_session_starts_on_demand`,
`typing_into_the_panel_reaches_the_program_and_comes_back_as_data`).
They are `#[ignore]`d on macOS alone - green on Linux and Windows,
and the rest of the macOS suite runs green: the panel tests joined the
list only after the e2e data-directory fix left them as the sole
macOS failures. Under the project's stated platform priority (Linux,
then Windows, then macOS) the likely shape is a macOS-specific ioctl
on the allocation path, which needs a machine with a terminal attached
to diagnose; until then the ignore is visible at each test site rather
than the tests being deleted, and this entry is their tracking record.

*Attempt (2026-10-06, #88):* the ignores are lifted and the allocation
order changes - `TIOCSWINSZ` now runs after the slave is opened, not
before. No reference implementation sizes a master with no open slave,
and a not-yet-attached master is the one shape macOS may refuse with
`ENOTTY`; the reorder is harmless on Linux and Windows either way.
macOS CI judges: green closes this entry, red reverts the un-ignore
(never a red main) and the failure log lands here as new evidence.

*Closed (2026-10-06, #88):* all five tests green on the macOS leg
with the ignores lifted, four consecutive CI runs (`37350432151`
through `37360085042`). The differing order is the only change on
that path, so it stands as the mechanism: size an attached pair.
The stale-quarantine clock that started on 2026-09-25 stops here.
