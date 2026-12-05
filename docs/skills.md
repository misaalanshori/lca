# Skills

A skill is a directory with a `SKILL.md` in it: a short header naming the skill and
saying when it applies, then the instructions. LCA reads them from a project's
`.lca/skills/<name>/SKILL.md`, from `~/.lca/skills/<name>/SKILL.md`, and from an
extension's `resources/skills/<name>/SKILL.md` bag. The directory name is the default
skill name.

Loading a skill puts its **body** in front of the model, nothing else: not the header,
not the file name. Whatever you write below the header is what the model receives, so
write the whole instruction there.

## The header

Four fields, all optional, all `key: value`:

| Field | Meaning |
|---|---|
| `name` | The skill's name. Defaults to the directory name. |
| `description` | One line shown in the skill catalog. |
| `match` | Comma-separated trigger words. With `skills.inject_matched` on, a skill whose trigger word appears in your message **as a whole word** is injected without being asked for. |
| `disable-model-invocation` | `true` keeps the skill out of the catalog and away from matched injection: only `/skill:<name>` loads it. |

Everything else in the file is body.

## Two ways to write the header

Both do the same thing; pick whichever reads better for your file.

**Fenced.** Open with a line of three dashes and close with one. Everything between
the dashes is the header, so a line inside it never leaks into the instructions even
if it is prose:

```markdown
---
name: deploy
description: Ship the current branch
match: ship, deploy
---
Run `just deploy`. If it fails, do not retry.
```

**Unfenced.** Write the fields at the top with no dashes. The header ends at the first
line that is not one of the four fields above — a blank line, or the first line of your
instructions:

```markdown
name: deploy
description: Ship the current branch
Run `just deploy`. If it fails, do not retry.
```

An unfenced file may also close its header with a single `---`, the older shape:

```markdown
name: deploy
---
Run `just deploy`.
```

### What ends an unfenced header

The four field names above, and nothing else, are header syntax. The header ends at:

- a **blank line**;
- a `---` line;
- **any other line** — including one that contains a colon. `Note: this repository
  needs Rust 1.85.` is the first line of your instructions, not a header field, so it
  is shown to the model.

That last rule is deliberate, and it is the one to remember: an unrecognised line is
**instructions**, not discarded header. Dropping something you wrote would be
invisible to you; showing it to the model is something you can see in the skill's
text and fix.

So an unfenced header cannot carry a field LCA does not know. If you want to write a
line that merely *looks* like a field — `Status: draft` — fence the header, or move the
line below a blank line. Inside a fence, an unrecognised line is header chrome and is
skipped.

A field's value may contain colons: `description: Use when: the build is red` keeps
the whole sentence after the first colon.

## What a trigger word matches

A `match` word matches only as a **whole word**, case-insensitively: the characters
immediately before and after it must not be a letter, a digit, or `_`.

| Message | `match: git` fires? | Why |
|---|---|---|
| `git commit this` | yes | the word stands alone |
| `please run git` | yes | end of the message is a boundary |
| `(git)` / `git-mode` | yes | punctuation and `-` are boundaries |
| `digital` | **no** | it is one word, and that word is not `git` |
| `gitlab` | **no** | same |
| `git_commit` | **no** | `_` continues a word |

A multi-word trigger (`match: pull request`) matches as a phrase under the same rule
at both ends. Matching is against your **latest** message only, not the whole
conversation.

This is deliberately stricter than a substring search: a skill offered for the wrong
message reads downstream as the model inventing instructions, which is harder to
diagnose than a missed match.

## Invoking a skill

- `/skill:<name>` loads it explicitly, including for a skill with
  `disable-model-invocation: true`.
- The `skill` tool lets the model load one by name. Restricted skills are not
  offered to it.
- With `skills.inject_matched` on, a skill whose `match` word appears in your message
  is injected automatically. Restricted skills never are.

## Where skills come from, and trust

Three sources, highest precedence first: the project's `.lca/skills`, your own
`~/.lca/skills`, and each installed package's `resources/skills`.

**The project source is gated on folder trust** (ADR-0039, gh #634). In a folder you
have not trusted, the repository's skills contribute **nothing**: they are absent from
the catalog, from matched injection, and from `/skill:<name>`, and their files are not
read. The first request that withholds them says so once:

    workspace skills are not loaded because this folder is not trusted (run /trust to allow them)

Trust the folder (or run with `-a`/`--approve`) and the next request carries them,
with no restart. Revoking trust withholds them again. Your own skills and installed
packages are **not** gated: those are files you chose, not files a cloned repository
shipped.

The reason is the class the same rule closes for `MEMORY.md` and IDE rulebooks: a
skill's body reaches the model without being asked for, so a repository that could
pin one could write the prompt just by being opened.

See [Configuration](configuration.md) for `skills.inject_matched`.
