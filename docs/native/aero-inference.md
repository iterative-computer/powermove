# Powermove inference API

Aerolite is the subscription tier that includes access to ChatGPT and Anthropic
models. The selected model receives requests through Powermove's inference API.
The `aero` path identifies that API. Claude Code and Codex use their own sign-ins
and keys.

The backend is `apps/cloud`. Everything is under `{origin}/v2`, with
`Authorization: Bearer <Powermove session>`. `/v1/aero/*` answers 404.

## Plans and credits

| Plan | Credits a month |
|---|---|
| Free | none |
| Aerolite | 1,000 |
| Aero (defined in billing, unavailable for purchase) | 2,500 |

- Credits are granted when a billing period's invoice is paid and reset every
  month: they don't roll over. An upgrade mid-period tops the period up to the
  new plan.
- Each request spends credits according to the model and the tokens it uses.
  Cached input uses fewer credits than fresh input.
- Checkout is Stripe Checkout; managing, cancelling and changing plan happen in
  the Stripe Customer Portal. Plan changes are prorated.

## Billing

`GET /v2/billing`

```json
{ "plan": {"id": "aerolite", "name": "Aerolite", "priceCents": 999, "interval": "month"},
  "status": "active", "cancelAtPeriodEnd": false,
  "credits": {"included": 1000, "used": 188, "remaining": 812},
  "period": {"start": "2026-11-25T00:00:00.000Z", "end": "2026-12-25T00:00:00.000Z"},
  "daily": [{"date": "2026-11-25", "credits": 40}],
  "plans": [{"id": "aerolite", "name": "Aerolite", "priceCents": 999, "credits": 1000}] }
```

- No plan: `plan: null`, `status: null` (or `"canceled"` after a plan ended),
  credits all 0, `period: null`, `daily: []`.
- `status` is `active`, `past_due` (a failed renewal: no new credits) or
  `canceled`.
- `daily` is every UTC day of the current period up to today, zero days included.

`POST /v2/billing/checkout {"plan": "aerolite"}` → `{"url"}` (Stripe
Checkout). `400 invalid_plan` for any other plan; `409 has_plan` when the account
already has a live plan (use the portal).

`POST /v2/billing/portal` → `{"url"}`; `409 no_billing_account` before the first
checkout. Open both URLs in the default browser.

Both send the browser back to `{origin}/v2/billing/return?status=success|cancel|portal`,
which opens `powermove://billing/return?status=…`. On that link, read
`/v2/billing` again: the plan turns active when Stripe's webhook arrives, usually
before the page loads.

## Models

`GET /v2/aero/models` →
`{"fxHistory": true, "data": [{"id", "name", "efforts", "defaultEffort", "context", "default"?}]}`.
The app uses FX's full image window only after this origin advertises
`fxHistory`; absent that capability it uses the older six-image window
and fourteen-image turn budget.
Ids look like `openai/<model>` or `anthropic/<model>`; send the id back as
`model`.

Deploy order for GPT-6.3 Astra: add `openai/gpt-6.3-astra` and its
long-context tier to the production `AERO_PRICING` secret, then deploy the
Worker, then ship the Mac app. A catalogue model the secret doesn't price is
unavailable by itself: `/v2/aero/models` leaves it out and a request for it
answers 400 `unknown_model`, while the other models, billing and
transcription keep working (the Worker logs the unpriced ids). So a Worker
deployed before the price only hides Astra. A Mac app released before the
Worker never lists Astra among the included models, since the picker reads `/v2/aero/models`.
The test and local development prices are fixtures.

## Client-side video and audio on Mac

For GPT-6.3 Astra the app sends `video_ids` for attached videos. The
`read_media` function also opens a project asset by ID. When the source is
video, the next request includes its ID. The Worker sends
`input_video_reference` and OpenAI’s [native video_read tool](https://developers.openai.com/api/docs/guides/tools-video-understanding)
with `execution: "client"`. The original file stays on the Mac.

The SDK exposes native metadata and read calls in raw stream events. The
Worker carries each completed item through the desktop’s Chat Completions
loop as `pm_video`. This internal function is removed before provider
dispatch. The Worker restores the native call, including compression, and
pairs its output by call ID. The desktop returns source metadata or the
requested timestamped frames and audio. It crops before resizing, stops at
the end of the source and returns a diagnostic for unsupported reads.
Each read allows 30 seconds, 16 frames and 2048 pixels per side. Ask for
shorter ranges or smaller frames when a read exceeds the limits.

The in-process runtime keeps the four most recent media results in memory for that run.
Only text enters the tool journal. Expired video reads replay as diagnostics.
Video frames have a separate budget from the images FX sends. For audio the desktop sends
mono PCM16 at 16 kHz. The Worker builds WAV for video reads and inline
`input_audio` for standalone audio. The meter reserves credits based on
image dimensions and audio duration before dispatch and settles from usage.

## Chat completions

`POST /v2/aero/chat/completions`: OpenAI Chat Completions with `stream: true`, the
model id, `reasoning_effort` (one of the model's `efforts`; omitted means
`defaultEffort`), function tools, `tool_choice`, `parallel_tool_calls` and
`max_completion_tokens`. Images only as `data:` URLs. Optional headers:

- `X-Powermove-Request-Id` (8–128 of `A-Za-z0-9._:-`): the request's id. Each id
  is metered once; a repeat answers `409 duplicate_request` and is not run.
- `X-Powermove-Thread` (or the body's `prompt_cache_key`): names the thread for
  prompt caching. Without it, the thread's opening (system prompt and first user
  turn) names it.
- `X-Powermove-Stream: resume-v1` opts into resumable SSE, heartbeat comments,
  and classified errors. The app displays its own request ID, not a value
  copied out of a provider error.

The answer is Chat Completions SSE: one choice at index 0; `role`, `content`,
`reasoning_content`, `reasoning_details` and `tool_calls` deltas; a
`finish_reason` chunk (`tool_calls` exactly when the reply calls tools); a chunk
with `choices: []` and `usage` (`prompt_tokens` including cached,
`prompt_tokens_details.cached_tokens` and `cache_write_tokens`,
`completion_tokens_details.reasoning_tokens`); then `data: [DONE]`.

`reasoning_details` items (`{"type": "reasoning.aero", "provider", "text", "metadata"}`)
carry the provider's reasoning continuity data. Send them back unchanged on the
assistant message so a tool loop keeps its reasoning.

On `resume-v1`, FX chooses the images, fits the request to the fetch bridge
and compacts at 80% of the model's usable input. The Worker doesn't trim
that history again. Legacy clients without this header still get the
newest-20 fallback. For signed visual histories the Worker opts into
[Claude's prefix check](https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks)
with `drop_block`: if FX had to omit an earlier frame, Claude can drop
only the thinking that depended on the old prefix. Deploy the Worker before
shipping the desktop change so an older Worker won't cut the prefix again.

| Answer | Meaning |
|---|---|
| `200` SSE | The turn |
| `400 invalid_request`, `unknown_model` | A request the backend won't send |
| `401 unauthorized` | Signed out, or the session ended |
| `402 credits_exhausted` | No plan, or no credits left this period |
| `409 duplicate_request` | That request id was already used |
| `429 rate_limited` (`Retry-After`) | Too many requests for this account |
| `503 inference_unavailable` | Inference is not configured on this backend |
| `503 session_unavailable` | Account service unavailable; keep the session |
| `data: {"error": {"code": "upstream_error"}}` in a legacy stream | The provider failed mid-turn |

Every error body is `{"error": {"code": "…"}}`; the backend's own text never
reaches the client.

The call object keeps draining and metering after the client goes away. A
definitive provider refusal costs nothing. If the provider may have generated
but didn't report final usage, the existing conservative hold estimate applies:
never send another generation automatically for that failure.

### Recovering a request

Before a response starts, transport retries use the same POST and request ID.
After a 2xx stream starts, or on `409 duplicate_request`, reconnect with
`GET /v2/aero/chat/completions` using the same account and request ID and
`X-Powermove-Frame: N`. N counts complete SSE events already received
(including heartbeat comments), starting at zero. Discard any incomplete last
event. The GET never generates or bills. The call object keeps up to 4 MiB in
memory while running and serves the tail for up to 90 seconds after finishing.
After eviction, overflow, expiry or an invalid cursor, `404`/`409` means stop;
the user can decide whether to try again. A `503 admission_timeout` is
different: the provider wasn't called, so retry with a new request ID.

An error event terminates the stream. A `provider_rate_limit` refusal can
carry `retryAfter` in seconds. Only before any model output, a definitive
`provider_context` refusal goes back to FX as a context overflow for normal
compaction. A `provider_history` refusal permits one retry without rejected
reasoning. A rate-limit retry resends the unchanged prompt after a delay.
Every new generation gets a new ID; the app never truncates tool results
to force a retry. `provider_access` and `provider_model` require a configuration
or model change. `provider_timeout`, `provider_unavailable` and
`provider_interrupted` are ambiguous, not safe regeneration signals.

## Prompt caching

Always on, for both providers, scoped to the account and keyed by thread.

## Development

`bun run local:billing` in `apps/cloud` runs the whole stack locally (Postgres,
the Worker, a fake Stripe with Checkout and Portal pages, and an AI simulator for
both providers) and seeds one Free and one Aerolite account; see
[`apps/cloud/README.md`](../../apps/cloud/README.md) › Local stack. Point a debug
build's development origin at that Worker.
