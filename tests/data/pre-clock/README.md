# A frozen pre-clock artifact, kept on purpose

`conformance-tool-world.wasm` is the committed `conformance` component built at
`dfdebae0` — **before** gh #4 added `lca:host/clock` (and the `state` /
`session-turns` imports) to the `hooks`, `hooks-message` and
`hooks-tool-result` worlds. It is frozen: the live fixture under
`extensions/conformance/fixtures/` is rebuilt against the current `wit/` like
every other committed component.

It is the witness for gh #4's additive-import claim: a guest that never heard of
the clock import still links on a host that provides the new interface. The
imports are host-satisfied whether or not a guest calls them, so an old hooks
component keeps loading and its exports keep working. `src/lca-ext-host/tests/clock_4.rs`
loads this file against the current conformance manifest and drives its hooks.

Rebuilding it would destroy its only reason to exist, so it sits outside
`extensions/*/fixtures/` (the same rule as `tests/data/abi-0.6/`):
`scripts/wasm-check.sh` compares committed fixtures against fresh builds, and a
frozen artifact is deliberately stale.
