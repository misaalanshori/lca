# Session log format

Version 0.1, 2026-09-20. Format version 1.

This specifies how a session is stored on disk. The format is durability-critical. A session that cannot be read is work a user cannot get back, so the rules here are stricter than they look necessary.

## Layout on disk

Sessions live under the user data directory, grouped by project.

```
<data-dir>/sessions/
  <project-key>/
    index.json
    <session-id>/
      meta.json
      log.jsonl
      attachments/
        <hash>.bin
```

`<project-key>` is a hash of the canonical path of the working copy, prefixed with the directory name for human readability, as in `myproject-3f9a2c`. The prefix helps someone reading a directory listing. The hash does the work.

`<session-id>` is a sortable identifier with a timestamp prefix, so a directory listing is chronological without reading any file.

`index.json` holds a summary of each session in the project: identifier, title, creation time, last modification time, message count, and parent session for a fork. It is written by each listing, for a reader outside LCA. LCA itself reads the session folders and never this file. `index.json` is a cache; LCA works without it. A folder whose name is not a session id, or that holds no `meta.json`, is ignored.

`meta.json` holds session metadata: format version, creation time, the model and provider last used, the working directory, a title, the fork origin when there is one, and the session's extension overrides (`extensions`: name → `true`/`false`, gh #3; absent names follow the project setting, and `/new` starts with none). A fork also carries `truncated_session` (gh #626): `true` when the history it inherited was already truncated when the fork was taken, so the provenance outlives a parent that is later repaired, moved, or deleted. Old metas load with the field absent, which reads as `false`.

On Linux and macOS, new session folders are `0700` and their files (`log.jsonl`, `meta.json`, `index.json`) are `0600`; on Windows they are owner-only by explicit access list. An existing session is tightened when it is listed or resumed. An export to a folder the user names is the exception: it keeps the user's umask, because it is a copy made to hand on (gh #761).

A fresh session is lazy (gh #122): resolving one yields a handle plus creation intent, and no directory exists until the first record lands (an attachment stage counts as content). The pending title, rename, and model choice apply at materialize; reads over an unmaterialized session are empty, never errors; closing one writes nothing, so **a launch-and-quit leaves nothing behind**. Forks and clones always write records at creation, so they stay eager.

Materialization has one order and holds its claim while it runs (gh #625): `meta.json`, then the `session-start` record, then the pending entry is released, then everything else. The entry used to be released first, so a failure between the two writes left a session no retry could finish - the retry wrote its record at line 1 with no header. Two belts back that up: a session directory whose log is missing or empty gets its header written from the `meta.json` before any record lands, and a directory with **no** `meta.json` is not a session at all - readers skip it with a warning naming the path (an older build's `/attach` could leave one) and writing into it is refused.

A rename **is** content: the log carries it as an entry, so renaming a pending session materializes it. What must leave nothing is a session with nothing submitted.

`log.jsonl` is the record log. It is the authority for everything.

`attachments/` holds content too large for the log, stored by content hash. Images, large tool outputs, and pasted files go here. A record references an attachment by hash. The built-in tools truncate their display at `tool.result_limit_bytes` and spill the untruncated text here as `attachments/<sha256>`; the `tool-result` record's `attachment` field carries that hash. A user message's `attachments` list carries image hashes: `/attach` (or headless `--attach`) stages the file here, the message text gets a `[image attachment <hash8>, <media>, <n> bytes]` stub, and assembly sends the bytes as a typed image block to a provider that carries vision (ADR-0029).

## Record framing

The log is JSON Lines. One JSON object per line, terminated by a newline. No trailing commas, no arrays wrapping the file, no pretty printing.

JSON Lines is chosen for three reasons. Appending is a write with no seek. A truncated final line is detectable and discardable without losing anything before it. A person can read the file with ordinary tools during debugging.

Every line has three fields before anything type-specific: `v` for the record schema version, `t` for the record type, and `ts` for the timestamp in milliseconds since the epoch, in UTC.

```json
{"v":1,"t":"user","ts":1758326400123,"id":"01J...","content":"add a test for the parser"}
```

The `v` field is per record, not per file. A file written across a format upgrade holds records at two versions, and a reader handles each by its own version. This is the property that makes migration possible without rewriting old files.

## Record types

`session-start` is the first record. It holds the format version, the agent version, the ABI version, and the working directory. A log without it as the first record is malformed.

`user` holds one user message. Fields: `id`, `content`, and optional `attachments` as a list of hashes. An optional `queue` field marks a message submitted while a turn was running (ADR-0038): `"steer"` joins the turn's input at the next model-call boundary, `"follow-up"` runs when the turn ends. Its position in the log is its injection point; absent for an ordinary message. Assembly copies the marker into the message's `extras["queue"]`, which is how a context-transform extension sees it.

`assistant` holds one model message. Fields: `id`, `content`, optional `reasoning`, optional `reasoning_signature` (the thinking signature resent verbatim on replay, gh #41), optional `provider_thinking_level` (the level the provider ran at), `model`, `provider`, and `usage` with input tokens, output tokens, cache-read, cache-write, and extended-cache-write tokens, and cost. Reasoning content blocks may carry `signature` beside `reasoning`; old lines without the new fields load with absent values (unknown-fields rule). A response with **several thinking blocks** writes one `Reasoning` block per wire block, in order, each with its own signature (gh #641); the record's `reasoning` is those blocks' display text joined, and `reasoning_signature` keeps the last one for a reader written before the per-block shape. Replay resends the content blocks, not the joined field, so every signature travels with its own text.

In plan mode (gh #409 §4.1b) the latest assistant message containing a
`Plan:` block is the plan's source: the HUD's steps and the `[DONE:n]` state
are derived from these assistant records (and the mode's `custom` entry), so
no separate plan record exists. The markers stay in the record; the transcript
strips them for display.

`tool-call` holds one call the model requested. Fields: `id`, `call_id`, `name`, `arguments` as a JSON string, and `source` naming whether the tool is built in or comes from an extension.

`tool-result` holds the outcome. Fields: `id`, `call_id` matching the call (a nested call carries `<parent id>/<n>` with `parent_call_id` on the call), `status` of ok, error, denied, or timeout, `content` or an attachment hash, `truncated` as a boolean, `duration_ms` (gh #214) with the worker's active execution time in milliseconds — never the permission-prompt wait — absent on old lines and non-executed results, and (gh #40) `exit_code` plus `full_output_path` when the tool ran a command and spilled: the process exit code and the session-attachments path holding the untruncated output. Non-shell tools leave both absent. `nested` (gh #77) is the bounded
nested-call record: one entry per directly nested call (`name`,
`status`, `content_head` capped at 500 characters, and `duration_ms` - the
child's own measured execution time, gh #404 slice 3, absent on old lines and
on a child refused before it ran, so a resumed checklist shows `—` rather than a
`0.0s` nobody measured), the first twenty winning; calls that nested nothing
carry none. Nested calls never appear as their own records - the parent's result
is where they persist. The **parent's** `extras["usage"]` carries the nested
model completions the turn drained into it (gh #49) - the token and dollar total
of model work done *inside* the call, which is the one cost figure a nested call
has: nothing attributes usage to an individual child, so the card states the
parent's `Model calls: $…` and each child states its own duration. `truncated = true` with an `attachment` means the display shown to the model was cut and the full text is in that attachment; `truncated = true` with no attachment means the content was dropped (no session was attached, as in one-shot use). `images` (gh #113) carries image attachment hashes a tool returned: the bytes live content-addressed in `attachments/`, assembly resolves them to image blocks, and lines written before the field load with none (no version bump, same additive rule as `model-change` above). The **transcript's replay resolves them too** (gh #602): a resumed session draws the images a tool returned, in the same place the live turn put them (after the tool card), and a hash whose file is gone keeps the record's own text rather than inventing a placeholder — resolution is a display fact, so the store's shape and gc's walk are unchanged.

`permission` records a grant decision made during the session. Fields: `action`, `decision` of once, auto_once, always, or denied, and `pattern` when the decision was always (the exact approved text). `auto_once` (gh #636) is the interface's 30-second countdown answering with no human there, and also stands for yolo mode (gh #757): the same allowance as `once`, recorded apart so an approval nobody gave cannot be read as one somebody gave. This is a record of what happened, not the grant store itself.

`model-change` records a model switch (gh #8). Fields: `to` (the model now in use), `provider` (the provider extension that serves it), optional `from` (the model it left; absent when the session had no model yet), and optional `profile` when the model belongs to a named profile (gh #31: routing follows the model, so this record says which endpoint the next request bills). Every switch appends one - a `/model` pick, the picker, or a `Ctrl+P` cycle - and it rides alongside the `meta.model` write rather than replacing it. The type is additive: a reader that does not know `model-change` skips the line (see reading and error handling below), which is exactly why a new record type needs no version bump.

`extension-event` records a load, a disable, a trap, or a capability denial. Fields: `extension`, `event`, and `detail`.

`compaction` marks a compaction. Fields: `replaced_from` and `replaced_to` as record identifiers, `first_kept_id` naming the first record kept verbatim past the cut (gh #36 phase 1; empty on older records; the record's own id on a retain-none `/compact`, gh #36 phase 3, so the next plan starts after the entry), `summary` as the replacement content, `strategy` naming the extension that ran, optional `usage` with the input, output, and cost of the summarization call when the strategy asked the model for one, cumulative `read_files` / `modified_files` (gh #36 phase 3, each capped at 200 sorted entries), and optional `system_prompt` checkpointing the prompt at compaction time (gh #36 phase 3; a later move appends a `custom` record of type `system-prompt-change`, the detection, not a migration).

`fork-point` appears in a forked session and names the parent session and the record identifier the fork was taken at.

`branch-point` navigates within one log (gh #37): it names the record the branch continues from (`target_id`). Later records chain through it; the ancestry walk treats it as transparent (jumps to the target, never follows a parent of its own - it carries none). Skipped in display reads, carried in audit and exports.

`branch-summary` records what an abandoned path learned (gh #37, pi's `branch_summary` shape): `parent` names the navigation point explicitly, `from_id` the abandoned tip (`None` when the old path was empty), `summary` the lesson, and optional `usage` is the summarization call's own usage (gh #402), so its cost line restores on resume. Assembly injects the summary as context where the new branch continues, like a compaction summary. Carried in display reads, audit, and exports.

`session-end` is written on a clean exit. Its absence means the session ended without one, which is normal after a crash and is not an error.

`thinking-level-change` records a thinking-level switch (gh #47: pi's `thinking_level_change` semantics under this log's framing). Fields: `id`, `level` (the level the next request runs at, or `default` when the session runs the provider's choice - no level in the picker's set is named that). Writer: the `/thinking` picker's host seam (which the `/settings` thinking row shares), only when the effective level actually moved - re-picking the active level writes nothing, the same rule `model-change` follows. Readers: assembly ignores it - the request itself carries the level.

`usage` records model-attributed usage that is not an assistant message and does not enter model context (gh #47: pi's `usage` semantics - compaction calls, nested model work an extension reports). Fields: `id`, `kind` (an arbitrary string naming the operation, e.g. `cache_warm`), optional `provider` and `model` naming what did the work, and `usage` with the same input/output/cache/cost shape an `assistant` record carries. Unknown `kind` values are normal usage, never rejected. Writer: the host, on behalf of whatever did the work. Readers: assembly ignores it content-wise; turn totals stay live-measured (a future tree/compaction epic may sum them from the log - the records are there for it). Audit-only on export (see below).

`label` records a user bookmark on an entry (gh #47: pi's `label` semantics). Fields: `id`, `target_id` (the labeled record), `label` (absent clears the bookmark). Writer: the `/label` verb (gh #37: latest message by default, `[n]` for the nth), appending through the host; `/labels` lists, `/jump` branches at the mark. Readers: assembly ignores it; `/tree` marks the row, `/resume` lists the names.

The map is read from **one** function (`SessionStore::label_targets`, gh #625 §3) over the resolved chain - forks follow into their ancestors - and keeps a name and a record one-to-one: a later `label` on the same target replaces the name it carried, naming a second record moves the name off the first, and a clear drops every name pointing at its target. `labels()` (record -> name, for row marks) is its inverse and `resolve_label(name)` a lookup in it, so `/labels`, `/jump` and the marks cannot disagree. Reading it over the live path instead would drop a bookmark the moment the user navigated away, which is the `/label` then `/tree` flow; a name is metadata about a record, and `/tree` shows every branch.

`session-info` records the session display name (gh #47: pi's `session_info` semantics): the name the session selector shows instead of the first message. Fields: `id`, `name`. Writer: `store.rename`, shared by `/rename`, `lca rename`, `--name`, and clone titling (gh #37) - the entry trails before the `meta.json` write, so the log witnesses every rename. Readers: `/resume` keeps showing the meta title; `session_name` reads the latest entry back. Readers: assembly ignores it. Kept minimal (name + set) on purpose.

`custom` persists extension state (gh #47: pi's `custom` semantics). Fields: `id`, `custom_type` (which extension owns the entry - readers use it to find their own entries on reload), `data` (the extension's JSON). Writer: the host, appending on the extension's behalf under the capability model - an extension never touches the log file (guest-side imports for this are a minor-version decision for the tree/compaction epics; no `wit/` change in this cycle). Readers: assembly ignores it - it never enters model context. Audit-only on export (see below).

One `custom_type` is the host's own vocabulary and has a fixed shape (gh #407 §4.7): **`ui-state`** is an extension's branch-scoped widget state, written through `lca:host/ui.write-state`, with `data` = `{"extension": <name>, "key": <key>, "value": <string or null>}`. `null` is a tombstone that clears the key. The reader folds the records of the **active branch** (`SessionStore::branch_records`: the ancestry from the tip, forks and `/tree` jumps followed, compaction unsuppressed) latest-wins per `(extension, key)` (`lca_protocol::ui_state::branch_state`) - so a widget's state time-travels with the branch after a `/tree` jump and survives `/resume`, and a compaction never hides it. It never enters model context, the transcript does not render it, and it is stripped from a default export like every `custom` record.
The host's own `custom_type` values: `tool-set-change` (gh #77 -
the active tool set after a mid-turn change, `data.active` naming
every active tool and `data.discovered` naming tools `tool_search`
declared (#55); written before the next model request, so the log
shows what each request declared), `plan-mode` (gh #409 §4.1: the
session's plan mode, `data.enabled` plus `data.phase` - `off`,
`planning`, or `executing` - and, for an execute-choice answer,
`data.choice` naming `track`, `clear`, `stay`, or `refine`; the latest entry
wins on resume, and an entry without `phase` reads as planning when `enabled`
is true, so a slice-1/2 log keeps its meaning) and `previous-summary`
(gh #36).

`custom-message` is extension context injection (gh #47: pi's `custom_message` semantics). Fields: `id`, `custom_type`, `content` (the injected text - a string; content blocks ride a later record version if an extension needs them), `display` (whether the interface shows it with distinct styling), optional `details` (extension metadata, never sent to the model). Writer: the host, like `custom` - on an extension's behalf, or on
its own for `settle-append` (gh #45: a settle handler's appended
entries, injected for the continued request). Readers: assembly injects it as a user message carrying `custom-type` and `display` in its extras; `display = false` hides it from the transcript, never from the model.

`context-edit` appends an omission or replacement of one earlier context-producing entry (gh #47: pi's `context_edit` semantics). Fields: `id`, `target_id` (a `user`, `assistant`, `tool-result`, or `custom-message` record), `replacement` (absent omits the target from future model context; present swaps its text, keeping role and tool linkage - an assistant replacement keeps its tool calls, a tool-result keeps its `call_id`). Writer: the interface's context-surgery surfaces, and `message_end`
hooks (gh #45) - a replacement lands here, never as a rewrite. Readers: assembly applies the latest edit per target; the target record itself stays unchanged in raw history, display, exports, and accounting. Omission hides the **whole indivisible unit** (gh #623, ADR-0056; `docs/compaction.md` states the same rule): an assistant tool-calling step is one unit with its tool calls, their results, and the permission/usage/custom/extension-event/model-change records that ride between them, so omitting any member hides the step whole (`assemble::units::transcript_units` is the one partition). Assembly never sends a tool result whose declaring assistant is missing: a `tool-result` whose unit declared no such `call_id` is refused at assembly by being dropped and counted (the `Assembled` result records the count), so a pre-#623 or hand-edited log still produces a valid request instead of a provider rejection and the dropped count stays visible to the caller.

## Ordering and identity

Records are append-only. Nothing is rewritten in place. Nothing is deleted.

Record identifiers are unique within a session and sortable by creation order. A `tool-result` references its `tool-call` by `call_id`, which is the identifier the model used, not the record identifier.

Every record except `session-start`, `fork-point`, and `branch-point` carries an optional `parent`: the previous record's id, stamped by the store on append when the writer left it empty. Records written before linkage have none, and old logs load unchanged. The ancestry walk starts at the log tip, follows `parent` links newest-first, jumps through `branch-point` records to their targets, and contributes everything before a parentless record in log order (pre-linkage history is linear by construction). Display reads, the transcript, and model context see the resulting chain only; audit reads, label resolution, gc reachability, and exports see the whole file (gc additionally honors compaction suppression, so compacted-away bytes are still collected).

Tool calls of one response form a chain: the first links to the assistant record, or to its `context-edit` when a hook replaced the text, and each next one to the call before it. v0.7.0 linked them all to the assistant record, and in a large round linked a result past the ones before it. A reader therefore adds, for each link it follows, the records between the two in the file whose links lead back to the parent. It never follows a `branch-point` or a `branch-summary` for this. The file is not rewritten.

The log order is the authority for conversation order. Timestamps are for display and diagnostics. A reader that sorts by timestamp is wrong, because two records written in the same millisecond have no defined timestamp order.

## Compaction

Compaction does not remove records. It appends a `compaction` record naming the range it replaces and carrying the summary.

Reading a session for display walks the log and skips any record inside a replaced range, using the summary in its place. Reading a session for audit walks everything.

This costs disk space and buys two things. A compaction that produced a bad summary can be inspected and, in a future version, undone. A user who wants to know what was actually said can find out.

Nested compaction is allowed. A second compaction may replace a range that includes an earlier `compaction` record.

## Fork

A fork creates a new session directory. Its `meta.json` names the parent and the record identifier. Its log starts with a `session-start` and a `fork-point`, then continues with new records.

The parent's records are not copied. A reader follows the fork chain backward to assemble full history. This makes a fork cheap and makes the parent immutable from the child's side.

A record id is therefore resolvable **through the ancestry**, not from one file (gh #625 §3): a `fork-point` names a record in its parent's log, and a fork of a fork names one in a grandparent's. `SessionStore::record_in_chain` walks the same chain the resolver does (nearest first, bounded by its length) and reads each log only until the id is found, so `lca fork <session> <record>` accepts an inherited id. A miss is still `ForkPointMissing`, and its message names the chain it searched (`child <- parent <- root`), which is the difference between "this log is broken" and "the record lives in a parent that is gone". `meta.json` keeps naming the **immediate** parent, because that is the chain edge the walk follows.

Attachments follow the same rule. A forked session's records reference the content the home session wrote, so resolution walks the fork chain to find `attachments/<hash>`, and an export names the ancestor's path (`../<owner>/attachments/<hash>`) rather than copying the bytes. `lca session gc <id>` is the mark-and-sweep: it walks the session's whole fork tree, marks every hash any member can still show, and deletes the rest. The mark set comes from one shared walker (`lca_session::attachments::referenced_attachments`) that enumerates all three hash-bearing record shapes — `user` message `attachments`, a `tool-result`'s oversized-text `attachment`, and a `tool-result`'s `images` (gh #113) — and the export uses the same walker, so "gc keeps it" and "export resolves it" cannot drift apart (gh #311). Compaction only ever drops references, so an orphan is collected and a referenced attachment is never deleted; the tree-wide scope is what keeps a sibling branch's content safe when one member is swept.

A parent that is deleted leaves the child with a broken chain. The reader reports a truncated session and shows what it has, which is the same behavior as a corrupt record.

A fork of a session whose history was **truncated** records that on the child's own `meta.json` (`truncated_session`), and the resolved read reports it through the chain (gh #626). The marker is written from the parent's resolved history at fork time, so it survives a parent that is later repaired, moved, or deleted - the child still says what it was forked from.

A failed fork leaves nothing (gh #626). The requested `--session-id` is validated **before** any directory is created (a malformed or already-taken id is refused while the tree is untouched), and the fork's directory is owned by a guard until the clone - including its title write and its rename - is committed. A failure in that window removes the partial copy instead of leaving a directory no command can name or delete.

## Durability

Appends are written with **one** write call per record - the record and its terminating newline in the same buffer - then flushed. The file is opened in append mode, so concurrent appends from two processes do not interleave partially on the platforms LCA targets. (Gh #625: the line and the newline used to be two writes, and the window between them is exactly the half-record a crash can leave.)

`meta.json` and `index.json` are written atomically: write to a temporary file in the same directory, then rename over the target. Neither is ever appended to.

A crash mid-write leaves a partial final line. **The writer repairs it before the next append** (gh #625): if the file does not end on a newline, the tail is inspected - a complete record whose terminator was lost gets the newline it needs and stays, a partial one is dropped back to the last complete line, its bytes are kept in `<session>/backups/truncated-<ms>-<offset>.bin`, and the log gains one `extension-event` (`host` / `log-tail-repaired`) naming how many bytes went. A crash therefore costs the record in flight and nothing after it.

That repair is not cosmetic. Before it, the next record was written straight onto the torn line; the reader then stopped at that line, and because the log is append-only every later turn of the session was hidden behind it - permanently. The reader below is unchanged: it still stops at what it cannot parse, which is why the writer must never produce it.

The agent does not call fsync on every record. A crash can lose the last few records. The alternative is a synchronous write per token, which is not a reasonable cost for the failure it prevents.

## Reachability and the sweep (gh #625)

`lca session gc` deletes an attachment only when **no record that survives the
suppression references it**, from each member's own point of view. "Survives" is
the displayed path, not the file: `view::surviving_records` takes the session's
own records and the live ancestry (forks and branch jumps followed,
unsuppressed) and drops exactly the ranges a compaction **on that path**
replaced. A member's inherited history is included, so a parent's compaction
does not hide a record its fork still shows (gh #721).

Four consequences, each a rule:

- a compaction the user branched away from is no longer live, so the records it
  had replaced are reachable again through the branch point and their
  attachments stay (the old rule suppressed `start..=end` over raw file indices
  for every compaction, which deleted them);
- a compaction on one branch never suppresses another branch's records - ranges
  are resolved in path order by id, never by position in the file, where sibling
  branches interleave;
- a record that is simply off the live path (an abandoned branch) is *kept*: it
  is still in the log and branching back makes it live again;
- the sweep refuses, and deletes nothing, when a member's log is damaged, holds
  records from a newer version, or was forked from a session that is missing.

A session in the trash is not part of the tree. Restore it before a sweep, or
its attachments may be collected. Run the sweep while no session of the tree is
working: output is saved a moment before the record that names it.

**Staged content is never garbage.** An image staged for the next message is
written into `attachments/` before any record references it, so "nothing
references this" is true of it too; staging therefore leaves a marker in the
session's `.staged/` directory (beside `log.jsonl`, never inside `attachments/`,
which stays pure content). The sweep keeps a marked file whose hash no surviving
record mentions, removes the marker once one does, and deletes only unmarked,
unreferenced files.

## Trash

`SessionStore::trash` (gh #75) moves a session directory under a timestamped `<data>/trash/<id>-<timestamp>/` directory: recoverable by moving it back, never `rm`. Trashed sessions list no more. `lca delete <id>` does this from the shell; `/resume` `Ctrl+D` does it from the picker after an inline `enter`/`esc` confirm.

**The recovery is a move, and it is the whole promise** (gh #395). The listing is
rebuilt by scanning the project's directory, not from an index a delete would have
to update, so moving `trash/<id>-<ts>/` back to `sessions/<project>/<id>/` makes the
session resumable again with its records intact - no repair step, no metadata to
restore. That is pinned end to end by
`lca-session/tests/log/forks.rs::a_trashed_session_is_resumable_again_when_moved_back`,
which trashes, asserts the session is gone from the listing, moves the directory
back and re-opens it.

**The trash is the only removal.** No other production path removes a session
directory: the store's `trash` is a `rename`, and the one directory removal inside
the store is `ForkDirGuard`'s Drop, which cleans up a fork that failed *before* it
landed (a half-made copy that was never a resumable session). Everything else goes
through the store, and the interface has no removal at all -
`tests/regressions/395-session-delete-is-the-store-only.rs` is the scan that fails
when a second path appears.

**What "the live session" means** (gh #395): a session **open in any tab**, not just
the visible one. Every tab holds a live log - the visible tab is being written to,
and a background tab's transcript is in memory with its turn possibly running - so
deleting either would take the log out from under it. The guard therefore asks the
tab list, and the host's current-session cell only as a fallback for a host with no
tabs (that cell follows the *visible* tab, so asking it alone would let a background
session be trashed). A **fork** of an open session is a different session with its
own directory, so it is not live and deletes like any other. The refusal is a
transcript notice that names the session, the reason and the duration: it holds
until that tab is switched to another session or closed.

The confirm is **key-locked**: while a delete is pending only `enter` (delete) and
`esc` (keep) are accepted, and every other key is swallowed - including a second
`Ctrl+D` - so a stray keystroke cannot answer a destructive question twice. The
pending question holds the session's **id**, not a row position, so a list rebuilt
under it (a background refresh) cannot move the question to another session.

## Folds: what a compaction looks like in display order (gh #625)

A compaction record is **content**: the display view shows it where it sits, and
the records it replaced are hidden. A compaction that lands *while a turn is
running* therefore sits between the turn's own records, and the turn's next
record must link through it - its summary replaced records the model needs to see
summarized. A `/tree` navigation is different: `branch-point` + `branch-summary`
start their **own chain**, and the running turn must not link through them, or the
answer is grafted onto a summary it does not belong to and the user's message
loses its chain.

The turn keeps its own tail and links each record to it
(`SessionStore::continuing_tip`): the log's tip is used only when its chain
reaches that tail within a bounded number of links. That is what tells "a
compaction continued my chain" from "a summary navigated away".

## Reading and error handling

A reader loads records until it hits one it cannot parse. It keeps everything before the failure, stops, and reports a truncated session - **naming the line and the reason** (gh #625: "line 3: unparseable record: ...; the reader stops here"), because a position is what turns "something is wrong in this file" into something a user can act on. It does not attempt to skip the bad record and continue, because a corrupt record usually means corruption from that point on; a line the writer cannot have produced is a foreign file, not a torn tail, so the writer's repair does not apply to it either.

This matches the requirement already in the design: IF a session log contains a record that fails to parse, THEN the agent SHALL load the records before the failure and report a truncated session.

A record with an unknown `t` value is skipped rather than treated as corrupt. This lets a newer agent write record types an older one ignores, which is what makes format version 1 extensible without a version bump for every addition. A record with a known `t` but unknown fields is read with those fields ignored, so new data can join an existing record type without a version bump.

A record with a `v` higher than the reader understands is skipped with a warning.

## What never goes in the log

Credentials, tokens, and API keys. The credential store is separate and no record references it.

Environment variables. Tool results carry command output, and the agent redacts values matching known credential patterns before writing a `tool-result`. The **one shared pattern engine** (`lca-debug`'s `secret` module, also used by `/bug` and debug-log redaction) runs on the write path before the record is built and before the live events (`ToolOutputChunk` as chunks arrive and `ToolFinished`), so the persisted record, later replay, the in-flight model view, and the transcript are one masked truth. Only tool-result text, live output chunks, and the `edit` diff in live `extras` are rewritten: `content` and the bounded `nested[].content_head` heads, plus the full-output spill sidecar when the result is truncated. User and assistant messages, reasoning, tool-call arguments, and every other record kind stay verbatim.

A matched value becomes **`<redacted>`**; key names, separators, JSON/TOML structure, and surrounding text stay intact (for example `OPENAI_API_KEY=sk-proj-1234567890abcdef` becomes `OPENAI_API_KEY=<redacted>`; `Authorization: Bearer <token>` keeps the scheme). Tool text is scanned one line at a time by five strict rules: URL query values (`?`/`&`/`#` with a sensitive name), known provider tokens at a word boundary, `UPPER_CASE_NAME=value` env lines, credential-labelled assignments (JSON/YAML/TOML/source/header names), and PEM private-key blocks (with line-number or diff gutters). The scan is linear and allocation-light, with no regex backtracking, and **tool results have no size limit**; the 1 MiB **redaction budget** (`REDACTION_BUDGET_BYTES`) applies to the wide `/bug` and debug-log pass, which keeps its own key-name and provider-prefix modes. Redaction is **idempotent**: running the same pass on already-masked text changes nothing and reports no matches.

The strict rules deliberately leave code, paths, and references alone (`DB_PASSWORD=hunter2`, `${OPENAI_API_KEY}`, `let password = prompt_for_password();`, and `from './task-scheduler-service'` all pass through). Known gaps, on purpose: a secret with no known prefix and no credential name; a value under `key` alone, `*_code`, `*_session`, or `*_auth` outside a URL query or an env line; a password inside a URL (`https://user:pass@host`); and part of a private key without its `BEGIN` line. When a result hid one or more values, one line is appended after the text: `[1 value was hidden as <redacted>. Do not write it back: edit the other lines instead.]` (or `[N values were hidden as ...]`). `write` and extensions refuse to replace a hidden value with `<redacted>`, and a shell command is not checked.

Redaction is **write-time, not retroactive**. Logs written by older builds are not rewritten in place; the append-only rule wins. A secret already in an old log stays there, and a secret the user pasted into a user message or that the model echoed in assistant text/reasoning is not rewritten (those are outside the `tool-result` boundary) — rotate such credentials. Existing logs are also not modified by `/bug` or by export; export applies the same tool-result redaction defensively and is a no-op on already-redacted records (see [Export](#export)).

The content of a file read outside the workspace, unless the user's action put it there. A path is recorded; the content goes to an attachment only when it is part of the conversation.

## Querying another session (gh #5)

Another session's log is reachable to an extension only through a generic user
**ad hoc path grant** on `lca:host/fs` (the same mechanism as any attached file
or directory; the manifest cannot request a path). An extension that wants to
read prior sessions must declare `[capabilities.fs]` with no fixed scopes and
ask the user to attach the sessions directory under a scope name (the
`session-query` extension documents `sessions` and attaches
`<data>/sessions`). The host's grant check, root confinement and state-directory
rule apply exactly as for any attached path: an explicitly attached path inside
the state directory (for example `<data>/sessions`) is allowed, a path that
escapes the attached root is refused, and a non-attached state-dir path stays
refused.

Because the guest reads the raw `log.jsonl` files through `fs`, it parses the
JSONL itself. It must keep only conversation text it is meant to show (the
reference `session-query` extension keeps `user` content and `assistant` `text`
content blocks, never reasoning or tool-call schema), and it does not get the
store's display-view projection: fork ancestry is not followed (a fork's log
holds only its own records and a `fork-point`), compaction summaries are not
substituted, context edits and `/tree` branch navigation are not applied, and
the guest cannot identify the current session. It reads each log linearly and
stops at the first unparseable line, the same rule as the store's reader.

## Export

A session export produces a single file containing the metadata, the resolved record list with forks followed, and the attachments inline as base64 or as a sidecar directory. `lca export <id>` writes the JSON; `--html` adds the self-contained transcript page, `--output` relocates both. `/export` in the interface exports the current session the same way. `lca import <file.jsonl>` reads JSONL lines (one record per line, the log's own shape) into a new resumable session; `/import` does the same from the interface. A corrupt line aborts before any session exists.

The HTML page is a **reader's artifact**, so it carries the state the reader saw (gh #404 slice 1):

- **One card per tool call, both views.** A call and the `tool-result` that answers it (matched by `call_id`) are one `<details>`/`<summary>` element: the summary names the tool, its state (`ok`, `error`, `denied`, `timeout`, or `running` when the turn ended without writing a result) and an argument preview; the *collapsed* body is the result's first line plus a count of the rest, and the *expanded* body is the full arguments, the full text, the tool's images, and a meta line (exit code, duration, truncation). The element's `open` attribute is the state the interface had at export time - a card the reader had expanded opens expanded, and every card a reader never touched opens collapsed. `/export html` passes that state from the live transcript (by call id, so a **resumed** session exports what the reader has open too); `lca export --html` has no interface and opens every card collapsed. A `tool-result` whose call is not in the log keeps a card of its own, and a card whose call has no result says `running - no result was written` rather than pretending the tool produced nothing.
- **No script for the toggle.** `<details>` is the toggle, so a card needs no script and works offline. The page's one inline script is progressive enhancement for the four controls below, and never for the card toggle.
- **Four navigation controls, as progressive enhancement** (gh #404 slice 2). The page is a file a reader may open with scripting off, so every row, both card views and every branch marker are in the markup; the controls are `hidden` there and the script reveals them, and a `<noscript>` note says which four are unavailable without JavaScript. The script is one inline classic script - no module, no `eval`, no network primitive, no storage API.
  - **Role filter**: `all` / `user` / `assistant` / `tool` / `system`, by the transcript's own grouping. Every row carries `data-role`: a typed message, a model answer, a call and the result that answered it, and the shaping records the page prints (compaction summary, custom message, fork marker, branch summary). Rows hidden by the filter get the `hidden` attribute, so the hidden-message toggle stays a separate rule.
  - **In-page search** with a match count and prev/next. The search text is each row's own text, so a query matches inside a **collapsed** card (both views are in the DOM), and the match set is the rows the role filter leaves visible, so the two controls compose. Stepping to a hit **opens the card** if it is one and scrolls it into view: a match is made reachable, never merely counted.
  - **Expand/collapse all** writes `open` on the DOM and persists nothing, so reloading the file returns to the exported state and never to "all expanded".
  - **Branches**: the sidebar lists every `fork-point` in the page (the seam where this session's chain joined its parent's), every `label` bookmark on a record in the page (a bookmark whose record the branch left behind is listed as such, not linked nowhere), and every `branch-summary` (what `/tree` navigation leaves where a path was abandoned).

**What a single file can carry of a fork** (gh #404 slice 2). A fork's log does not copy its parent's records (`docs/session-log-format.md`'s fork section): a reader follows the fork chain, so an export of a forked session contains the **inherited history up to the fork point** spliced before the child's own records, and the `fork-point` becomes a system row at that seam. The page prints the boundary beside the markers: the parent's later records, its other branches, sibling sessions and any abandoned in-file path are **not** in the file, and no single file can show them. The JSON export carries the same records; only the page renders the markers.
- **The theme's colours.** The page defines its palette as CSS custom properties (`--pageBg`, `--cardBg`, `--infoBg`, `--text`, `--muted`, `--accent`, `--border`, `--userBg`, `--userText`, `--toolBg`, `--toolOkBg`, `--toolErrBg`, `--toolOkInk`, `--toolErrInk`) and every rule reads them through `var()` with a readable dark fallback, so an export of a dark session is a dark page. The three page surfaces are derived from `userMessageBg`'s relative luminance (light: page × 0.96, card = the band, info warmed and darkened; dark: page × 0.7, card × 0.85, info warmed), and a theme file may pin them (see [`configuration.md`](configuration.md#export-colours)). A theme that names no colours exports pi's dark surfaces (`#18181e` / `#1e1e24` / `#3c3728`) with ink chosen for the page's own lightness.
- **Self-contained and escaped.** No external request: no `<link>`, no `src` outside a `data:` URI, no stylesheet import - a URL in the transcript stays text. Every interpolated value is escaped, and text is escaped by character, so non-ASCII content (CJK, Cyrillic, emoji) exports as itself.

Export applies the same tool-result redaction as the log (the same `<redacted>` mask and idempotence; it is a no-op when the records were already masked at write time, and catches raw `tool-result` text from older logs), and additionally strips audit-only records unless an audit flag is passed, because an export is usually shared. Both the JSON export and the self-contained HTML page (including direct `render_html` callers) go through the pass; audit exports keep audit-only records but still redact tool-result payloads. Audit-only: `permission`, `extension-event` (who was allowed to do what), and the v2 vocabulary's `usage` (operational accounting) and `custom` (extension internals). Everything else survives a default export: the conversation (`user`, `assistant`, `tool-call`, `tool-result`, `custom-message`), its shaping (`compaction`, `context-edit`, `label`, `model-change`, `thinking-level-change`, `fork-point`, `session-info`, `session-start`, `session-end`). An export carries `context-edit` records as written - a consumer replays them latest-wins per target exactly like assembly, rather than receiving pre-edited text. User messages, assistant text/reasoning, and tool-call arguments are not redacted by export; review them before sharing and rotate any credential echoed there.

## Migration

A format version change is a change to the `v` field on new records. Old records keep their version and old readers keep working on the parts they understand.

A change that makes existing records unreadable needs a migration tool that rewrites session directories, run once, with the original preserved in a backup directory until the user removes it. This is a last resort. The first question for any format change is whether a new record type solves it, since unknown record types are already skipped.

The format version is recorded in `meta.json` and in the `session-start` record. Both are checked on load, and a mismatch between them is a corruption signal.

`lca migrate <id>` (gh #98) is the one rewrite this format ships: linkage backfill. Pre-linkage records (no `parent`, written before gh #37) chain to their log predecessor - exactly what `append` would have stamped - so the entry tree and the ancestry walk see old logs. The rules:

- One log per run. The original survives in `<session>/backups/migrate-<unix-millis>/log.jsonl` until the user removes it. Millisecond resolution (gh #313) replaced seconds, which collided for any two migrations inside one second and silently overwrote the earlier backup; a `-<n>` suffix claims a distinct directory on the remaining same-millisecond case. The rewrite of the log itself goes through the same atomic temp-and-rename path as every other write, so an interrupted migration cannot leave a truncated `log.jsonl`. Gh #625: the migrated log is staged to a sibling temp file, swapped in with a rename, and then verified against the pre-migration transcript and audit contents; **every failure restores the backup before reporting**, so a refused migration leaves `log.jsonl` byte-identical to what it was (the message says so). Only records this reader understands can be a link target, so a future record never becomes a parent the walk skips. A `meta.json` that cannot be parsed refuses the migration; it used to read as "the metadata agrees" (the version check took `.ok()`), which let a migration run against a version it never checked.
- Only stamped lines change, by value surgery (unknown fields survive); everything else - unknown-future lines, junction records, linked records - rides through byte-identical.
- Verified, not trusted: the Display and Audit id-sequences and the contents modulo `parent` must read identical before and after, or the rewrite is refused and the backup named.
- Refused with a message, never rewritten blind: a meta/header version mismatch (pick the true version by hand first) and a truncated log (repair it first). Unknown-future records migrate along verbatim with a warning, the same warn-and-skip the reader applies.
- A log with nothing to stamp reports `already current` and writes nothing.
- Fork relatives only add a note: tree collapse stays designed-not-built (see below); the one log still migrates.

## Migration note (gh #37, #98 touchpoint - recorded, not built)

Collapsing fork directories into single-file trees would need: a
one-shot rewriter that splices each child's records into its parent's
log at the fork point (re-chaining `parent` links across the splice),
re-homing attachments into one directory, reworking gc's mark phase
from directory walks to reference walks, and rebuilding every
`index.json` from the merged files - with the originals preserved in
a backup directory until the user removes them, per the rule above.
Nothing about the current format blocks it (ids are unique per
session today and would need family-scoped uniqueness), and nothing
about current usage demands it: forks stay cheap and the entry tree
already navigates across them via `/resume`. Revisit only on the
ADR-0046 signal (a real fork-chain defect class).
