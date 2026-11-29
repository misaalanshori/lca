# `session-log-pre-149` — the gh #149 migration receipt

A session log in the shape the writer produced **before** gh #149, kept as a
fixture so a later change cannot quietly break a user's existing sessions.

Provenance: hand-written to `docs/session-log-format.md` and to the sample records
in `crates/lca-protocol/tests/records.rs`, with a header claiming the previous
line (`"abi_version":"0.6"`, `"agent_version":"0.6.0"`). It carries what the
change under test is about, in the exact form an old log has it:

- `tool-result.status` as the string `ok` / `denied` / `timeout` / `error` (four
  records, one per case, in one session),
- `t` tags for `session-start`, `user`, `assistant`, `tool-call`, `tool-result`,
  `session-end`.

`crates/lca-session/tests/log/vocabulary_149.rs` reads it through the current
build, checks the assembled conversation, and re-serialises every line: the
re-serialised bytes must equal the file's bytes. That is the whole claim gh #149
makes about the log — the wire strings did not change, only what a guest's
compiler checks — and the row is what would fail if a `#[serde(rename)]`, a
newtype, or a field reorder ever sneaked in behind it.

Regenerate only with a reason: this file is meant to stay pre-change forever.
