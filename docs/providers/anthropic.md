# Anthropic provider

Source: `extensions/anthropic/`. Delivery: WASM, installed separately, not bundled by default. The Messages-API proof: prompt-cache breakpoints, interleaved thinking with signatures (P5A), and the Claude Pro/Max subscription login beside a plain API key.

## What it authenticates against

Either an `sk-ant-...` API key (stored, or `ANTHROPIC_API_KEY` in the native form), or a Claude Pro/Max subscription through pi's OAuth client (`packages/ai/src/auth/oauth/anthropic.ts`): the browser loopback flow or the copy-code paste. The token exchange is JSON (`platform.claude.com/v1/oauth/token`) — form would 400 — and pi keeps no account (opaque tokens), so neither does this extension. Headless machines use the paste shape (`lca auth login --provider anthropic` runs the browser flow; `/login anthropic` offers the copy-code method too). A 401 on the Messages call refreshes once and retries once; a second 401 asks the user to sign in again and keeps the login (the shared rule, `docs/providers/README.md#authentication-two-promises-every-provider-keeps-gh-633`). A subscription login retires a stored API key, so `/login` after a key login takes effect.

## Manifest

```toml
name = "anthropic"
version = "0.1.1"
abi = "0.7"
worlds = ["provider"]
description = "Anthropic Claude models via API key or Claude Pro/Max subscription."

[capabilities.net]
hosts = ["api.anthropic.com", "claude.ai", "platform.claude.com"]

[capabilities.oauth]
redirect_path = "/callback"

[capabilities.credentials]
namespace = "anthropic"
```

Two notes against the September spec this replaces: `worlds` is `provider` only — identity commands arrive host-namespaced through the provider world (FR-PROV-10), the way the other providers work; and there is deliberately **no `[capabilities.env]` section** (gh #484). `ANTHROPIC_API_KEY` and `ANTHROPIC_BASE_URL` are read only in the native form — the reads sit under `#[cfg(not(target_arch = "wasm32"))]`, so the sandboxed build never executes them. The `env` capability would forward a secret the guest has no code to read, which is a disclosure with no reader; the sandboxed build therefore authenticates through `credentials` (a stored key, or the subscription token) and reaches a non-default endpoint through a stored `base_url`. This is the same shape `llama`, `openrouter` and `antigravity` use, and the class-level audit in `tests/regressions/484-*.rs` keeps it honest: a read that ever moves out from under that gate must add the declaration.

`net` needs all three hosts because the authorize page, the token exchange, and the inference traffic land on different domains.

## Requests

Messages bodies over `POST {api_base}/v1/messages` with cache breakpoints on: `x-api-key` (the key or the subscription access token — pi sends both as `x-api-key`), `anthropic-version: 2023-06-01`. The OAuth-identity pair `claude-code-20250219,oauth-2025-04-20` rides on a subscription token, and `thinking-binding-controls-2026-08-01` rides when the body uses adaptive thinking (gh #732). No older cache/thinking beta is sent, and an API-key non-adaptive request carries no `anthropic-beta` header at all. The token budget is the turn's explicit budget, then the model's output ceiling (128,000 for current models). Thinking signatures and budgets ride the shared wire kit (P5A); the frozen tool list from #201 stays future work.

The thinking shape follows the model and the turn's level (gh #732). Adaptive models send `thinking: {"type": "adaptive", ...}` plus `output_config.effort`:

| Level | Adaptive body | Effort |
|---|---|---|
| not set | adaptive, shown | none; for a summary request with its own `max-tokens`, `low` and not shown |
| `off` | `disabled` when the model allows turning off, else adaptive and not shown | `low` |
| `minimal`, `low` | adaptive, shown | `low` |
| `medium`, `high`, `xhigh`, `max` | adaptive, shown | the same, or `high` when the model does not list it |

`display` is always sent (`summarized`/`omitted`), and every adaptive body carries `block_binding: {"prefix_mismatch_behavior": "drop_block"}`. Anthropic names `drop_block` for a planned rewrite such as our own compaction: without it a thinking block left before a summary fails the prefix-binding check with a 400; with it the affected block is dropped and the prompt cache misses only from that point. Budget-taking models (Claude Haiku 4.5) keep `thinking: {"type": "enabled", "budget_tokens": n}`. An empty thinking block replays as signed `thinking` with empty text; only a stored redacted block or a block without the empty marker replays as `redacted_thinking`.

A response with more than one thinking block resends **one `thinking` block per block, in order**, each with the signature that arrived with it (gh #641); a redacted block replays its opaque bytes as `redacted_thinking`, never its display marker as signed thinking. The wire kit opens a block with `thinking-start` and closes it with `thinking-signature`, both carrying the vendor's block index, so the host pairs text and signature by identity rather than by arrival order.

The order of content blocks in a resent answer is checked only by the live smoke row (`an_ordinary_tool_round_drops_no_thinking`), which skips without `LCA_SMOKE_ANTHROPIC_KEY`.

Two request-shape rules the API enforces, both fixed in gh #334/#335. **Cache breakpoints are three fixed anchors and never more**: the system prompt, the last tool declaration, and the final content block of the last message — whatever role that message has, so a turn ending in a tool result is covered. Anthropic caps a request at four `cache_control` breakpoints and rejects the rest with `invalid_request_error`, so the count must not scale with history length. **Thinking blocks come first**: `thinking` and `redacted_thinking` must precede every other assistant content block, so a replayed thinking turn serializes reasoning (signatures verbatim), then the merged text, then `tool_use`; anything else fails with "thinking blocks must precede all other content blocks".

## Usage reporting

The SSE lifecycle reports usage **twice**: `message_start` carries
`input_tokens` and the cache counters with `output_tokens` 0, and
`message_delta` carries the final `output_tokens` with the prompt counters
absent. The two are merged per field (`Usage::absorb`, gh #276): a later
non-zero value wins, zero means "not reported in this event", so the
prompt count that auto-compaction reads survives the delta. Taking the last
event alone would read a zero prompt count on every Anthropic turn.

A **100%-cache-hit** prompt reports `input_tokens: 0` and `output_tokens: 0`
with a non-zero `cache_read_input_tokens`; that is still usage and must reach
the footer and the record, because the cache read is exactly what the turn paid
for (gh #641). The mapping returns no usage only when **every** bucket — fresh
input, output, cache read, 5-minute cache write, and the 1-hour cache write —
is zero. A cache-only turn is then priced from the model catalog like any other
(`cost_cache_read`, gh #621).

## login, logout, usage

`login` offers three choices: the API key, the browser subscription, and the copy-code subscription. `logout` clears the namespace (no subscription-token revoke exists). `usage` is the credential-validity probe these gateways get — a live token is `Ok` with empty counts, which is what makes `auth check` answer `ready` for a live login.

## Limits

The model list comes from `GET /v1/models` once a day (cached per base under `model_list`, ten-minute retry after a failure, cleared on sign-in/logout). Without a sign-in or a connection LCA shows a built-in table, checked against Anthropic's deprecation page on 2026-12-25: Claude Opus/Sonnet/Fable/Haiku 5.x and 4.6-4.8, with Claude Opus 5.6 first and Claude Haiku 4.5 as the older budget-taking row. A retired model named explicitly fails with a message that points to `/model` and is never retried; the config file is never rewritten behind the user's back. Prices come from the bundled catalog, so a current model shows a cost; Claude Haiku 5.5 costs five times as much for a prompt above 100,000 tokens, which the catalog cannot express, so its displayed cost is then too low. Subscription turns never run in CI — the suite drives the mock gateway, and the live smoke skips without an operator-provided key (NFR-23).
