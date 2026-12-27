# 0063. Allow all public sites with one answer

Status: accepted (2026-12-27). Gh #777.

Date: 2026-12-27.

## Context

Every new website needed its own answer. A model reading documentation meets
many — `docs.rs`, `github.com`, `raw.githubusercontent.com`, `crates.io` — and
each project started from zero because "always" was saved per project. After
the tenth question people pressed `a` without reading, so the question stopped
protecting anything and only annoyed. Folder trust does not cover hosts,
`/permissions` had no host rule, and `--yolo` approved every shell command too.

## Decision

An extension's question about a public website offers two more answers: **all
public sites, in this project** (`p`, project scope) and **all public sites,
everywhere** (`e`, global scope). The word is `public-sites`; the running
session can hold it from `--allow-host public-sites`, and `/permissions` and
`/grants` add, show and remove it per scope. It is given by the user and kept
outside the project: `.lca/config.toml` has no key for it, so a repository
cannot switch the questions off (FR-PERM-34).

It covers only `Action::Net` questions whose `public_site` flag is true — an
extension's consent-shaped request to a host that is not local and contains a
dot. Local names and addresses (`localhost`, `.localhost`, `.local`, and the
canonical local ranges) still ask, a deny rule still wins, a public name that
resolves to a local address is still refused as rebinding, and the provider's
endpoint and `/login` still ask as before. Editors over ACP get one fourth
option, `allow_public_sites`, for the project scope; the SDK callback may
return the same decision and it counts only on a public-site question.

## Alternatives considered

- **Cover hosts with folder trust.** Rejected: trust is about running code in
  this folder, not about where data may leave it.
- **A `*` host in a manifest.** Rejected: a manifest cannot grant itself the
  internet; FR-PERM-15 stays, and consent stays per host by default.
- **A list of well-known sites.** Rejected: many of them accept uploads and
  user content, and the list would never fit.

## Consequences

With the choice on, nothing asks before an extension's request carries data
from the project to a public website — for example when a page tricks the
model into sending it. It is off by default, the transcript says the choice
and where to undo it, `/grants` removes it, the resolved-address check still
defends the local network, and every request is in the debug log. The format
number of `grants.json` stays 2; an older LCA skips a word it cannot read and
asks again.

## Revisit conditions

Revisit if a host allow-list for groups (`*.example.com`), a per-upload
question, or a per-extension opt-out is requested; if `public-sites` needs to
cover provider endpoints or MCP servers; or if users report the everywhere
answer being pressed by accident.
