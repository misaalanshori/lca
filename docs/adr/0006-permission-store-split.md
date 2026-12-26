# ADR-0006: Split permission store

Status: accepted.

Date: 2026-09-20.

## Context

The agent remembers approvals. When a user approves a shell command pattern with the always option, that approval persists. The question is where it lives.

A store in the project directory can be committed, reviewed in a pull request, and shared across a team. A new person clones the repository and the agent already knows which build commands are safe.

A store in the project directory also means that pulling a branch can change what the agent is allowed to run, and the change looks like an ordinary configuration diff. In a large merge, nobody reads it. That turns a routine git operation into a privilege escalation path.

A store in the user directory has neither problem and neither benefit. Every developer on a team approves the same commands again, one at a time.

## Decision

Split the two roles. The project file holds proposals. The user store holds grants. Only the user store is consulted when an action runs.

A proposal is a suggestion from the repository. It has no force. Approving a proposal copies it into the user store, once, behind a prompt that shows what is being added.

The user store records the hash of the proposal set it approved. When the project file changes, the hash stops matching, and the agent prompts again showing only the difference rather than the whole file. Without the hash check, an edit to a proposal buried in a large merge lands silently, which is the exact failure the split exists to prevent.

The user store is keyed by the canonical path of the working copy. Two checkouts of the same repository are two projects, because trust attaches to the directory a person chose to open, not to a remote URL.

This composes with the project trust rule already in the requirements. An untrusted project has its proposals ignored entirely, so an unreviewed clone proposes nothing.

## Alternatives considered

User directory only, keyed by project path. Nothing leaks into the repository and nothing is shareable. It is the safe answer and it makes team use worse for no security gain over the split, because the split also enforces from the user store.

Project directory only, committed. Team sharing works with no extra machinery. A pull request that edits the permission file is a privilege escalation that reads like a configuration change, and a fresh clone grants whatever the file says. Rejected on that alone.

Project directory, committed, with a signature. Signing the permission file would stop unauthorized edits. It needs a key distribution story that a coding agent has no business owning.

## Consequences

Two files instead of one, and a prompt flow that handles the difference case. This is more work than either single-location option, and it is the only one that gives sharing without turning a clone into a grant.

The difference prompt needs to be readable. Showing a diff of a permission file is the moment where a user either understands what they are approving or gives up and approves anyway. This deserves interface attention in Phase 1.

Enforcement reads exactly one source. A grant that exists only in the project file never takes effect, which makes the enforcement path simple to audit.

Two requirements follow. WHEN the project proposal set changes after approval, the agent SHALL prompt with the difference before it applies the change. The agent SHALL NOT enforce a grant that exists only in the project file.

## Revisit conditions

Evidence that users approve proposal differences without reading them at a rate that makes the mechanism theater. That would argue for narrowing what a proposal can contain, not for removing the split.

## Addendum (2026-12-01, gh #630) — the store file is written for more than one process

The Decision above describes one store file per user; it did not describe how that file is
written. It was written as "serialize the in-memory state, through a fixed `grants.json.tmp`,
0477 & ~umask", which is wrong in three ways once two LCA processes share the file - and they do,
routinely (`lca ext disable` while a TUI session is running):

- **A lost update.** Each process holds the snapshot it read at start and wrote *that*, so the
  second save silently dropped whatever the first had added - including a grant the user had just
  approved.
- **A clobbered temp.** One fixed temp name means two savers write through the same file, and the
  rename publishes whichever bytes survived.
- **A readable file.** `grants.json` was 0644 everywhere: rule patterns, project paths and
  extension decisions readable by every other account on the machine.

A save now: takes an exclusive lock on a stable sibling (`grants.json.lock`, held across the
whole read-modify-write, bounded wait, `Error::Busy` rather than a hang) → **re-reads the file** →
applies its one change to what is there now → writes to a unique temp file (`<store>.<pid>.<n>.tmp`,
`create_new`, `0o600` on unix, an owner-only DACL on Windows) → renames → and only then swaps
memory, so a save that fails leaves the process answering what it answered before.

The merge decision is the one this ADR's "one source of enforcement" framing implies: every
mutator expresses **one absolute change** (add this rule, revoke that pattern, set this flag),
so applying it to the freshly read file keeps every other writer's changes. There is no
"last writer wins per rule" to reason about, and no version vector to get wrong. A store file
that no longer parses inside the lock is **refused**, never overwritten: clobbering a store this
build cannot read is how a user loses every grant they ever made.

The owner-only write moved to `lca-permissions` (from `lca-tools`, which re-exports it) because
the store owns its own file's protection; the ACE sequence is unchanged and is still one
implementation for both crates.

Guards: `tests/regressions/630-trust-and-platform-gates.rs` - two writers keep both changes, a
removal sees a rule another process added, a save whose read or write fails changes nothing in
memory, a held lock is reported rather than waited out, the file and its lock are `0600`, and a
successful save leaves no temp file behind.

## Addendum (2026-12-26, gh #760) — keys that decide approvals are not proposals

The Decision says the project file holds proposals with no force. It did not
say a project file could set the permission mode, the shell interpreter or its
prefix, the extension catalogs, or the trust default — and those keys did have
force: `permissions.mode = "yolo"` in a commit approved everything, and a
catalog URL chose where code came from. A key that decides what runs without a
question is not a proposal the user reviews; it is a setting only the user may
set. Those five keys are refused when they come from a project file, with an
error naming the key, the file and where to set it instead; untrusted project
files are still never read, and `--no-approve` skips the layer for one run.
