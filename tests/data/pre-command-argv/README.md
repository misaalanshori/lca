# A frozen pre-command-argv artifact, kept on purpose

`conformance-tool-world.wasm` is the committed `conformance` component built
**without** gh #171 slice 6's optional `lca:ext/command-argv` companion export:
it exports only `command-spec` and `invoke`, so it drives slice 1's one
space-joined `argument: string` path. It was rebuilt against the current `wit/`
during gh #192 P2: adding `images` to `lca:ext/types.tool-result` is a
record-field change that invalidates calls through old typed exports, so an
older binary can no longer register its command. The refreshed witness still
omits the `command-argv` export, which is the property the CLI and host rows
prove.

Rebuilding it with the export would destroy its only reason to exist, so it
sits outside `extensions/*/fixtures/` (the same rule as
`tests/data/abi-0.6/`): `scripts/wasm-check.sh` compares committed fixtures
against fresh builds, and a frozen artifact is deliberately stale.
