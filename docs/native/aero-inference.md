# Aero inference API

Aero, Powermove's own agent, runs only on Powermove inference and is paid for by
the person's Powermove plan. There are no bring-your-own keys and no custom
endpoint. Claude Code and Codex keep their own sign-ins and keys.

The backend is `apps/cloud`. Everything is under `{origin}/v2`, with
`Authorization: Bearer <Powermove session>`. `/v1/aero/*` answers 404.

## Plans and credits

| Plan | Credits a month |
|---|---|
| Free | none |
| Aerolite | 1,000 |
| Aero | 2,500 |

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
  "plans": [{"id": "aerolite", "name": "Aerolite", "priceCents": 999, "credits": 1000},
            {"id": "aero", "name": "Aero", "priceCents": 1999, "credits": 2500}] }
```

- No plan: `plan: null`, `status: null` (or `"canceled"` after a plan ended),
  credits all 0, `period: null`, `daily: []`.
- `status` is `active`, `past_due` (a failed renewal: no new credits) or
  `canceled`.
- `daily` is every UTC day of the current period up to today, zero days included.

`POST /v2/billing/checkout {"plan": "aerolite" | "aero"}` → `{"url"}` (Stripe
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
`{"data": [{"id", "name", "efforts", "defaultEffort", "context", "default"?}], "images": […]}`.
Ids look like `openai/<model>` or `anthropic/<model>`; send the id back as
`model`. `images` lists the image models (see Images).

Before deploying a Worker with GPT-6.3 Astra, add `openai/gpt-6.3-astra`
and its long-context tier to the production `AERO_PRICING` secret. The Worker
validates the entire catalogue. An incomplete price table blocks all Aero
models. The test and local development prices are fixtures.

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

Aero keeps the four most recent media results in memory for that run.
Only text enters the tool journal. Expired video reads replay as diagnostics.
Video frames share the request’s image budget. For audio the desktop sends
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
rate-limit, `provider_history`, `provider_context` or `provider_invalid_request`
refusal permits one fresh request with a new ID: strip prior reasoning and
shorten large historical tool results, keeping the user's instructions and
tool/result associations. A rate-limit retry may resend an unchanged prompt
after a delay. `provider_access` and `provider_model` require a configuration
or model change. `provider_timeout`, `provider_unavailable` and
`provider_interrupted` are ambiguous, not safe regeneration signals.

## Images

`POST /v2/aero/images` makes one image with GPT Image or Nano Banana, paid from
the same credits as chat. Send `Content-Type: application/json` and
`X-Powermove-Request-Id` (8–128 of `A-Za-z0-9._:-`; the app sends
`aero-image-<32 hex>`).

```json
{ "model": "gpt-image-2.6-sunburst",
  "prompt": "A lighthouse at dusk, wide shot",
  "images": [{"data": "<standard base64>", "mime": "image/png"}],
  "aspect": "16:9",
  "quality": "medium" }
```

- `model`: an id from `images` in `GET /v2/aero/models`, sent back unchanged.
- `prompt`: up to 32,000 characters.
- `images` (optional): up to 4 reference images, PNG, JPEG or WebP. Each is
  judged by its bytes, not its `mime`, and must be at most 8,000 pixels on a
  side and 40 megapixels. A body is at most 32 MiB; GPT Image takes each reference
  under about 15 MB, Nano Banana about 14 MB in all.
- `aspect` (optional): `1:1`, `2:3`, `3:2`, `3:4`, `4:3`, `4:5`, `5:4`, `9:16`,
  `16:9` or `21:9`. Without it, the one nearest the first reference's, or `1:1`.
- `quality` (optional): `low`, `medium` or `high`. GPT Image makes about
  1.3 megapixels at `low` and 2.4 otherwise (16:9 is 1536x864, or 2048x1152);
  Nano Banana makes 1K, 2K or 4K. Without it the provider decides (GPT Image's
  `auto`, Nano Banana's 1K).

`200`:

```json
{ "id": "aero-image-…",
  "model": "gpt-image-2.6-sunburst",
  "images": [{"data": "<standard base64>", "mime": "image/png", "width": 2048, "height": 1152}],
  "revisedPrompt": "…",
  "credits": {"charged": 36.5, "remaining": 951} }
```

- `id` is the request id, also in the `X-Powermove-Request-Id` response header
  (the backend names a request sent without one).
- `images` holds the one image. Its `mime`, `width` and `height` are read
  from its bytes: Nano Banana often answers JPEG.
- `revisedPrompt` is the provider's rewrite of the prompt, or the prompt as sent.
- `credits.charged` is what the image cost, in fractional credits;
  `credits.remaining` the whole credits left after it, plan and extra usage
  together (`null` when the balance couldn't be read).

### Image models

`images` in `GET /v2/aero/models`:

```json
[{"id": "gpt-image-2.6-sunburst", "name": "GPT Image 2.6 Sunburst", "provider": "openai",
  "default": true, "available": true, "credits": {"perImage": 36.4}},
 {"id": "nano-banana-pro", "name": "Nano Banana Pro", "provider": "google",
  "available": false, "reason": "Nano Banana Pro isn’t available right now."}]
```

- Ids are bare, with no provider prefix. Exactly one model is `default`.
- `provider` is `openai` (GPT Image) or `google` (Nano Banana).
- `available` is false when the backend has no key or no price for the model;
  `reason` then says so, and a request for it answers `503 unavailable`.
- `credits.perImage` is what a typical image costs: its image output alone
  (GPT Image at 16:9 and medium, Nano Banana at 1K), rounded up to a tenth. It
  is absent when the model has no price.

### Repeats

Each request id is metered once, ever. A repeat with the same id and the same
body is the same call:

- While the call runs, a repeat waits up to 50 seconds for it, then answers
  `409 duplicate_request` with `retryAfter` in seconds (in the body and in
  `Retry-After`). Ask again with the same id after that time.
- Once the call has finished, a repeat gets its answer (the image or the error)
  for 15 minutes.
- The same id with another body answers `400 invalid_request`
  (`request_reused`), and so does an id whose 15 minutes have passed
  (`request_expired`, or `request_reused` once the backend has forgotten it).
- A refusal before anything is held (an invalid request, no credits, a rate
  limit) isn't kept: a repeat is judged afresh.

The call runs to its end whatever happens to the connection, with a deadline of
300 seconds once it is sent. After a `500`, a `520`–`524` or no response,
re-post the same body with the same id: it gets the call's answer, never a
second image or a second charge.

Before the provider is called, the most the image can cost is held. That
covers the prompt, the references, the size and quality, and Nano Banana's
thinking. The image then costs what the provider reports, never more than the
hold. A refusal that did no work costs nothing. A content-policy block costs
what the provider reports for it, or nothing without a report. A failure whose
outcome is unknown costs the whole hold: a provider 5xx, the deadline, or an
interrupted call. An account runs at most 4 images at once; chat has its own
limit.

### Image errors

Every error body is `{"error": {"code", "reason", "retryAfter"?, "detail"?}}`.
`reason` is a sentence for the person, never the provider's text: show it.
`detail` is for logs and support: a `cause` and, for a provider failure, the
`provider`, its `status` and its `providerCode`.

| Answer | Meaning |
|---|---|
| `200` | The image |
| `400 invalid_request` | A request the backend won't send; `detail.cause` says which part (`model`, `prompt`, `aspect`, `quality`, `images`, `image_type`, `image_undecodable`, `image_too_large`, `body`, `request_id`, `request_reused`, `request_expired`, `provider_rejected`) |
| `401 unauthorized` | Signed out, or the session ended |
| `402 no_plan` | No plan, or its payment failed |
| `402 insufficient_credits` | The credits left don't cover this image, or extra usage is paused |
| `403 account_review` | The account is under review |
| `409 duplicate_request` (`retryAfter`) | The call is still running: ask again with the same id |
| `413 invalid_request` | The body is over 32 MiB |
| `422 content_policy` | The provider refused the prompt, the references or the image it made |
| `429 rate_limited` (`retryAfter`) | Too many requests or images at once, or the provider is busy |
| `502 provider_error` | The provider failed, returned no image, or the call was interrupted |
| `503 unavailable` | The model isn't configured or priced, the provider refused the backend's key, the call couldn't start, or the day's capacity is used up (`retryAfter`) |
| `503 misconfigured` | Aero's pricing isn't set; no `reason` |
| `504 timeout` | The provider took longer than 300 seconds |

Only a `409` and a transport failure are retried with the same id. Every other
answer is final for that id: the person can try again, which sends a new id.
`retryAfter` on a `429` or a `503` says when a new attempt can succeed.

## Prompt caching

Always on, for both providers, scoped to the account and keyed by thread.

## Development

`bun run local:billing` in `apps/cloud` runs the whole stack locally (Postgres,
the Worker, a fake Stripe with Checkout and Portal pages, and an AI simulator for
both chat providers and the image models) and seeds one Free and one Aerolite account; see
[`apps/cloud/README.md`](../../apps/cloud/README.md) › Local stack. Point a debug
build's development origin at that Worker.
