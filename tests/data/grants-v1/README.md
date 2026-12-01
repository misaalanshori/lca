# A version-1 grant store (gh #630)

The store `~/.lca/grants.json` looked like this before a rule carried the action
kind it was written for: `rules.allow` and `rules.deny` are arrays of **bare
strings**, and a pattern matched every action whose `match_value()` it globbed -
a read path, a write path, or a command's text.

`tests/regressions/630-rule-verb-erasure.rs` loads this file and pins what
happens to it: the deny stays as broad as it was, the allow admits reads and
nothing else, and loading rewrites nothing. `docs/security.md` states the
interpretation.

The `projects` table is empty on purpose: its keys are canonical filesystem
paths, which a fixture cannot know. The global rules carry the case.
