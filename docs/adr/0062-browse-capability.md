# 0062. A `browse` capability: approve a page, not each of its files

Status: accepted (2026-12-29). Gh #771.

Date: 2026-12-29.

## Context

A web page is never one file. `react.dev` loads 64 files from three hosts; a
news site or a GitHub page loads dozens more. On `net` every host is a separate
approval, so a browser built on it would ask three times for one page and
dozens of times on an ordinary site. After a few of those questions people
approve without reading, and the questions stop protecting anything. `net`
also blocks until the response head arrives, so a browser cannot load files in
parallel through it.

The browser extension (#768/#772) needs one approval for the page it visits,
the host making every connection, the local network still closed to public
pages, deny rules still winning, and byte-exact headers in both directions.

## Decision

Add one capability, `browse`, and one opt-in world, `browse`, with the host
interface `lca:host/browse` (`open-visit`, `seal-visit`, `close-visit`,
`start`, `wait`, `take`, `cancel`). The manifest declares
`[capabilities.browse]` with a required `reason`; a manifest that declares the
world without the grant is refused at link time, and an ungranted call is a
recorded `not-granted` error. The interface is additive on the open 0.7 line:
no existing world changes and no existing guest is rebuilt.

A **visit** is one approved page. Opening a visit checks, in order: the grant
is declared; the URL is `http` or `https`; local means `localhost`, a name
under `.localhost` or `.local`, or an address in the canonical local ranges,
and plain `http` is allowed for local hosts only; a deny rule refuses with no
question; an already approved host (`live_adhoc_net`, with `www.HOST` and
`HOST` one site, port 443 or a named port for public hosts and any port for
local ones) needs no question; otherwise the same per-host consent, saved
answers, `--allow-host` and "all public sites" answer as `webfetch` asks, with
the visit's deadline.

Every request belongs to a visit, and the visit decides what it may reach:

| Target | Public visit | Local visit |
|---|---|---|
| visited host or another public host, HTTPS | allowed | allowed |
| public host, plain HTTP | refused | refused |
| same local host, any port, HTTP or HTTPS | - | allowed |
| another name of this computer (`localhost`, `127.0.0.0/8`, `::1`) | refused | allowed only when the visited host is this computer too |
| any other local address | refused | refused |
| public name resolving to a local address | refused as rebinding | refused as rebinding |
| `.local` / `localhost` resolving to a public address | - | refused |
| host with a deny rule | refused | refused |
| uncontacted host after `seal-visit` | asks | asks |

Every refusal is recorded under `browse` in the denial journal. The host owns
every socket, resolves and pins checked addresses as `net` does, does not
follow redirects, caps requests at 32 in flight and 256 unfinished, finished
bodies at 128 MiB and visits at 64, allows bodies up to 32 MiB and timeouts
from 1 to 60000 ms, and stops all of a visit's/really the extension's running
requests on close, reset, disable or crash. Headers cross byte-for-byte
(one character per byte); the host drops hop-by-hop and proxy headers from
requests and adds LCA's User-Agent only when the guest sets none.

`seal-visit` separates the page's own loading from code the page did not
bring: after a page has loaded its files it seals the visit, so a script from
the model that contacts a new host needs the user's approval first. The host
sees the guest's claims and not the page itself. A dishonest extension holding
`browse` can therefore reach any public site after one page approval; the
install consent says so in plain words, and the local-network, rebinding,
`.local` and deny-rule checks still bound what any extension can reach.

## Alternatives considered

- **`net` with a `*` host.** Rejected: a consent screen that says "connect to
  anything" tells the user nothing to evaluate (FR-PERM-15), and a manifest
  cannot grant itself the internet.
- **A question per host through `net`.** Rejected: dozens of blind approvals
  per page, and sequential blocking requests, which is the fatigue the
  capability exists to remove.
- **A separate browser program making its own connections.** Rejected: its
  network traffic would bypass LCA's deny rules, local-range checks, rebinding
  pin, audit journal and cancellation.

## Consequences

One user question covers a page and the public files it loads; a redirect to a
new site is a new request and asks only if the visit is sealed or the host is
not approved. Local pages still work on any port and any local name that is
this computer, while a public page cannot reach the local network, a public
name cannot rebind locally, and `.local` cannot resolve out. `net` is
unchanged. The host keeps up to 128 MiB of untaken responses and stops them
when the extension crashes, is disabled, or drops.

## Revisit conditions

Revisit if a page needs server-sent streams or WebSockets (out of scope in
this slice), if users need per-extension upload limits inside a page visit, or
if a future transport trait (#686) changes how `net` and `browse` share their
HTTP exchange. Revisit the install wording if users report approving `browse`
without understanding that a page may load any public site.
