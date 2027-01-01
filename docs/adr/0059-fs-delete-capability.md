# ADR-0059: Deleting a file uses the fs read-write scope

Status: accepted. Annotates ADR-0005; does not reopen it.

Date: 2026-12-19.

## Context

`lca:host/fs` exposed `read`, `write`, `list-entries`, and `stat`. A `read-write`
grant therefore let an extension create or overwrite a file but not remove one.
The atomic multi-file `patch` extension (gh #223) must apply
`*** Delete File: <path>` inside the capability sandbox; its issue requires
`capabilities.fs` only, so reaching for `process` to run `rm` or truncating the
file to zero bytes would be a workaround with a different security meaning (a
process grant, or a file that still exists).

## Decision

- **`lca:host/fs` gains `delete(scope, path) -> result<_, error>`.** It resolves
  the path through the same scope engine as `read` and `write`, with the same
  state-directory exclusion, root confinement, deny-recording, and symlink
  refusal, and it requires the grant's `read-write` mode (a write-shaped
  operation). A missing path is `not-found`; a directory is refused as
  `invalid`; the OS refusal is `io`.
- **No new capability or consent line.** The authority is the existing
  `[capabilities.fs]` scope and mode a user already approved; narrowing a scope
  to `read` refuses `delete` exactly as it refuses `write`.
- **Additive on the 0.7 line.** The host satisfies a host-import interface
  whether or not a guest calls a member, so components built against
  `@0.7.0` keep loading; a guest that wants `delete` rebuilds against the
  updated `wit/`. The ABI label does not move.
- **The core engine owns the operation.** `lca-tools::Capabilities::fs_delete`
  is the one implementation, and the host import (`host_imports/sys.rs`) maps
  its errors onto the WIT `fs::error` vocabulary, so the native and WASM
  delivery modes agree about scope escapes, missing files, and refusals.

## Alternatives considered

**Add a separate `delete` capability.** It would duplicate the fs scope
vocabulary and add a second consent screen for an operation that is part of
what `read-write` means. Rejected; the scope and mode are the authority.

**Implement Delete through `process` (`rm`/`del`).** That asks the user for a
process grant (with a reason string) and a shell per file, and breaks the
issue's "strictly `capabilities.fs`" constraint. Rejected.

**Truncate the file to zero bytes instead of unlinking.** The path still exists
and any later read sees an empty file rather than an absent one; a `Delete`
summary would be false. Rejected.

**Rely on the host's path check alone and skip guest-side validation.** The host
refuses escapes, but the guest should reject an absolute or `..` path while
parsing one envelope, before any read or earlier operation touches disk, so the
refusal names the offending path and the whole batch stays untouched. Keep both
layers.

## Consequences

- A `read-write` fs grant now covers removal of files inside its scope; the
  existing consent text ("Read and write ...") stays accurate, and the
  capability catalog states the operation explicitly.
- `extensions/patch` can implement all three of its operations through `fs`
  alone; rollback of a failed commit restores a deleted file with `write`.
- The committed components keep loading unchanged; only the guest that calls
  `delete` (and any future guest that wants it) rebuilds, and the line stays
  0.7 (`docs/abi-versioning.md` carries the annotation).
- `docs/capabilities.md`, `wit/CHANGELOG.md`, and the `fs` capability tests
  (`crates/lca-tools/tests/fs_delete_223.rs`) carry the contract.

## Revisit conditions

If a later capability needs directory removal or a scoped trash/undo surface,
that is a different operation with a different confirmation posture; this ADR
covers single-file deletion only.

## Annotation (2027-01-01, gh #791)

`delete` resolves only the parent path through the scope engine; the last
component is joined as-is and checked with `symlink_metadata`. A symbolic link
- to a file, to a folder, or dangling - is removed itself, never the target it
points to. Deleting through a path whose parent is a link outside the scope is
still refused as an escape. `admit_change` checks both the link's path and its
resolved target when the target exists, so a deny rule on either name refuses
the delete. The rest of the decision above stands.
