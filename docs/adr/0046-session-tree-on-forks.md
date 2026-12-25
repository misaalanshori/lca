# 0046. Sessions grow a tree on top of forks, not instead of them

Status: accepted (2026-10-10).

## Context

Pi stores a session as one JSONL file whose entries form an
`id`/`parentId` tree (`docs/session-format.md`): branching sets a leaf
pointer, labels bookmark entries, branch summaries carry abandoned-path
context forward, and `/tree` navigates in place. LCA stores a session
as one JSONL file per session directory, and a branch is a child
directory with a `fork-point` record (`docs/session-log-format.md`,
"Fork"). `/tree` browses fork directories; there are no labels, no
summaries, no in-place rewind (gh #37).

The question is fork-chain vs in-file tree: migrate the log to
`id`/`parentId` linkage, or keep forks and add tree semantics on top.

## Decision

**Keep forks; layer the tree on top.** The fork machinery is shipped,
tested, and load-bearing far beyond branching: attachment sharing walks
the fork chain, `lca session gc` mark-and-sweeps the fork tree, export
resolves ancestors, and every existing session on disk is a fork chain.
An in-file migration would rewrite or dual-read all of that, under a
freeze that forbids breaking record shapes, for a payoff (one file per
branch family) that users never asked for. So:

- Forks stay the branch container. Navigating to an earlier message and
  continuing means fork-at-record plus switch, until the tree phase says
  otherwise. The "leaf" today is the tip of the live fork.
- Labels work on record ids under either model, so they come first (gh
  #47 already defined the `label` record; this cycle wires writers and
  surfaces). A label names a record, never a session: it survives
  whatever the tree phase later decides.
- A later phase adds an additive optional `parent` on records plus a
  leaf pointer, enabling one-log branch/resume (the
  `branching_at_a_record_and_resuming_the_branch_keeps_one_log`
  acceptance), then tree navigation UI, branch summaries (pi's
  `branch_summary` shape: `fromId` + summary at the navigation point),
  and rename surfaces. Old fork-chain sessions keep loading unchanged;
  no migration tool is built (the #98 touchpoint stays a note).

What pi behaviors we adopt regardless: the `label` vocabulary and its
latest-wins semantics, the `branch_summary` shape when summaries land,
and the leaf-ancestry rule for context assembly when the tree lands.

## Alternatives considered

**Migrate to pi's single-file tree now.** Rejected: every existing log
would need a rewrite or a dual reader, GC/attach/export would need
reworking against references instead of directories, and the freeze
turns every record-shape change into a minor-version decision. The
benefit is one file per family; the cost is the durability story
(`docs/session-log-format.md` is stricter than it looks necessary on
purpose). Revisited only if fork chains prove unmaintainable in
practice — the revisit signal is named below, not assumed.

**Labels keyed by session.** Rejected: bookmarks mark entries ("the
auth-refactor turn"), and sessions already have titles. Keying by record
id keeps labels valid across forks and across the future tree.

## Consequences

- New `label` writers append; latest wins per target; absent clears.
  Assembly ignores labels; export carries them (they are conversation
  shaping, not audit).
- `/jump` is fork-at-record plus switch with the label named in the
  notice — honest about the model, no fake in-place semantics.
- Trust flags (`-a`/`-na`, `trust.default_project`) ride ADR-0039, not
  this record: process-scoped session trust/distrust, refused loudly in
  project files.

## Phase cut lines

- Phase 1 (this): this ADR, label add/list/jump on record ids, trust
  flags.
- Phase 2: additive `parent` linkage, resume-from-record in one log,
  branch summaries.
- Phase 3: tree navigation UI, rename surfaces, tree-aware export.
- Never in this epic: migration machinery (a #98-adjacent note only),
  stream observation (came with #45, stays deferred per gh #80).

## Addendum (2026-10-10, gh #37 phase 2)

Phase 2 landed three decided details worth pinning:

- **No stored leaf pointer.** The walk starts at the log tip and a
  branch jump is transparent, which covers every navigation
  (including re-navigation with nothing appended yet: the tip *is*
  the jump). One less piece of mutable state; the log stays the sole
  authority.
- **Forks inherit chains, not prefixes.** Splicing the taken
  record's ancestry keeps an abandoned path out of the child; on
  unlinked parents the walk degrades to the old prefix exactly.
- **GC and labels see the file.** Reachability walks audit minus
  compaction suppression (abandoned attachments survive, orphans do
  not); bookmarks resolve file-globally. Display, transcript, and
  model context see the live chain only.

## Addendum (2026-10-10, gh #37 phase 3)

- **`/tree` is the entry tree now.** Record rows (user, assistant,
  summaries, compactions; labels as marks, live chain ticked)
  replace the fork-directory rows; Enter branches in place and
  replays the chain. Fork switching lives on `/resume`, forking on
  `/fork` - no capability lost, the picker finally matches pi's
  shape on our fork-preserving model.
- **Renames trail entries.** `store.rename` appends `session-info`
  before the meta write; `/rename`, `lca rename`, `--name`, and
  clone titling share the path. `/resume` keeps showing the meta
  title.
- **No migration built.** The note lives in
  `docs/session-log-format.md` under Migration; #98 stays the
  touchpoint.

## Revisit conditions

- Fork chains produce a real defect class (broken-chain truncation
  reports, GC misses, attach misses) at a rate that in-file ancestry
  would structurally prevent. Anecdotes do not qualify; the
  regressions directory is the counter.
- A tree-phase prototype shows the leaf pointer cannot live alongside
  fork directories without dual readers everywhere. Then the migration
  gets priced, not assumed.

## Addendum, 2026-12-03 (gh #625 slice 3)

Two things this record left implicit were settled by use, and the second one
changes a consequence stated above.

**A record id is resolvable through the ancestry.** "A label names a record,
never a session" was read as "any session in the chain may name it", but `fork`
checked only the parent's own log, so a fork of a fork could not be made at any
message its parent had inherited - most of the history a `/tree` user is looking
at. `record_in_chain` walks the chain the resolver already walks. `meta.json`
still names the immediate parent: that is the chain edge, and a record two files
up is not a parent session.

**A name means one record.** "Latest wins per target" (this ADR, FR-SESS-10) is
pi's rule and stays. LCA adds a name-to-record direction that pi does not have
(`/labels`, `/jump <name>`), and with only a per-target map the two directions
disagreed: moving `wip` from `r1` to `r2` left `r1` marked while `/jump wip` went
to `r2`, and clearing `r2` left `/labels` listing a name `/jump` answered `None`
for. The map is now name-keyed (`label_targets`) with the per-target rule applied
inside it, and `labels()` - the row marks - is its inverse. `/labels`, `/jump`
and `/tree`'s marks are therefore one read, which is what "a bookmark survives
whatever the tree phase decides" was meant to buy.

The read stays over the resolved chain rather than the live path: a bookmark is
metadata about a record, `/tree` shows every branch, and `/jump` is how a user
returns to one. A path-filtered read would drop a bookmark the moment the user
navigated.

## Addendum, 2026-12-25 (gh #719)

The writer now chains every tool call of one response: the first links to the
assistant record (or to its `context-edit` when a `hooks-message` replacement
landed), and each later call links to the call before it. v0.7.0 linked the
calls as siblings under the assistant record, so a display/model walk reached
only the last one; in a large round it also linked a result past the records
before it. Because the log is append-only, the damage is repaired in the reader:
when an ancestry link goes from a record to its `parent`, the walk adds the
intervening records whose own links lead back to that parent, in file order.
The rule never follows a `branch-point` or `branch-summary`, and it never
rewrites the file; audit export unchanged.
