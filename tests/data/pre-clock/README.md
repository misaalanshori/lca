# A frozen pre-clock artifact, kept on purpose

`conformance-tool-world.wasm` is the committed `conformance` component built
**without** the gh #4 `lca:host/clock` import (and the `state` /
`session-turns` imports) on the `hooks`, `hooks-message` and
`hooks-tool-result` worlds. It was rebuilt against the current `wit/` during
gh #192 P2: adding `images` to `lca:ext/types.tool-result` is a record-field
change that invalidates calls through the old typed exports, so a binary from
before that window cannot exercise the hooks world any more. The refreshed
witness still maps no clock import, which is the property the row proves: a
guest built without the clock import still links on a host that provides the
new interface and its hooks answer.

Rebuilding it further would erase that missing-import property, so it sits
outside `extensions/*/fixtures/` (the same rule as `tests/data/abi-0.6/`):
`scripts/wasm-check.sh` compares committed fixtures against fresh builds.
