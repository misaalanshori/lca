# A frozen pre-command-argv artifact, kept on purpose

`conformance-tool-world.wasm` is the committed `conformance` component built at
`aabf20d6` — **before** gh #171 slice 6 added the optional `lca:ext/command-argv`
companion export. It is frozen: the live fixture under
`extensions/conformance/fixtures/` is rebuilt against the current `wit/` like
every other committed component.

It is the witness for the additive-companion claim: a command-world guest that
exports only `command-spec` and `invoke` still links on the current host and
keeps receiving slice 1's one space-joined `argument: string`. `crates/lca-ext-host/tests/command_argv_171f.rs`
loads this file against the current conformance manifest and drives the old
path.

Rebuilding it would destroy its only reason to exist, so it sits outside
`extensions/*/fixtures/` (the same rule as `tests/data/abi-0.6/`):
`scripts/wasm-check.sh` compares committed fixtures against fresh builds, and a
frozen artifact is deliberately stale.
