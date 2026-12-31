# Powermove Cloud

The hosted backend for the desktop app: a Hono Worker on Cloudflare that runs
identity, the extension Store, billing (Stripe) and Aero inference. Postgres on Neon through Drizzle, R2 for
git objects, release tarballs and icons, Better Auth for accounts.

The contract with the desktop lives in `packages/registry` (`wire/` schemas,
manifest parser, snapshot hashing, git codec, tar, scanner). Every request
body is validated with those schemas here and every response is parsed with
them on the desktop.

## Layout

- `src/app.ts` builds the app from a data-layer factory; `src/index.ts` binds
  it to Neon (or local Postgres with `LOCAL_POSTGRES=1`) and exports `fetch` + `scheduled` (GC).
- `src/routes/` one file per resource: `auth-desktop` (the PKCE hand-off,
  for the desktop and for the admin panel's `/v1/auth/web`), `auth-email`,
  `auth-signout`, `me`, `objects`, `publish`, `repo-management` (yank, patch,
  tombstone, reports, icons), `admin` (everything under `/v1/admin`), `store`
  (public reads, versions batch), `installs`, `health`; v2: `billing`
  (`/v2/billing`, checkout, portal, the return page), `stripe-webhook`
  (`/v2/stripe/webhook`), `aero` (`/v2/aero/models`, `/v2/aero/chat/completions`).
  v2 errors are `{"error": {"code": "…"}}` and never carry the backend's text.
- `src/billing/` plans (`plans.ts`, matching the website), the credit ledger and
  billing state (`ledger.ts`), the Stripe client (`stripe.ts`) and the webhook's
  event handling (`webhook.ts`, idempotent by event id via `stripe_events`).
- `src/aero/` the model catalogue (`catalogue.ts`, public facts only) and what calls
  cost (`pricing.ts`, from the `AERO_PRICING` secret), Chat Completions in to AI SDK `streamText` out
  (`translate.ts`, prompt caching for both providers), and AI SDK stream parts
  back to Chat Completions SSE in the subset fx parses (`sse.ts`). Each call runs in
  a Durable Object of its own (`call.ts`, binding `AERO_CALLS`) that reserves, calls the
  provider once and settles the request's credits (`meter.ts`); an uncertain settle takes the whole
  hold, and a period never spends past its grant.
- `src/cloud/` renders in Powermove Cloud (`/v2/cloud-renders` for people, `/v2/machine` for the machines): the render from the
  press to its end (`renders.ts`), its money on the credit ledger (`money.ts`), its files and who may have them drawn
  (`files.ts`), a machine's ticket, pass and video (`machine.ts`), and what goes on when nobody asks (`drive.ts`), kept going by a
  Durable Object (`driver.ts`, binding `CLOUD_RENDERS`) and the cron. `door.ts` says what a provider of machines must
  do. None is connected yet, so nothing is drawn; tests have one made up (`test/machines.ts`). Prices, limits and the builds it draws are
  in the `CLOUD_RENDER` secret (`settings.ts`); without it Cloud is off.
- `src/live.ts` is `GET /v1/live`, the WebSocket the app hears changes on, and the one place that sends on it, around
  every request and the scheduled run. Each account's lines are in a Durable Object (`live-object.ts`, binding `LIVE`) that
  must sleep between messages: awake, it is paid for by the second for every account. `test/live.test.ts` fails when
  something in it could keep it up, and when a new changing route doesn't tell of what it changes.
- `src/reviews/` review links: what the app asks (`links.ts`), what a visitor may see and do (`page.ts`, asked by the page's
  own Worker over the entrypoint `ReviewPages`), and the files they keep (`files.ts`), in a bucket and a table apart from
  footage. A Durable Object per link (`link-object.ts`, binding `REVIEW_LINKS`) says what may be watched right now and
  sleeps between messages, like `LIVE`. Whatever changes that calls `linksChanged`; a link that can't be told is an answer of `try_again`.
- `src/lifecycle.ts` is the state table (visibility × moderation × tombstone
  × yank). Every read decides through it.
- `src/objects/` presence, references (the one reachability predicate shared
  by presence and GC), the streaming multipart parser.
- `src/db/` Drizzle schema (`schema.ts`, `auth-schema.ts`) and `client.ts`
  (the `Data` type: HTTP reads plus a WebSocket pool for transactions).
- `drizzle/` generated migrations, applied in order by `bun run db:migrate` (`scripts/lib/migrate.ts`), never by
  drizzle-kit: they run while requests do, and the ones on big tables are cut by hand into pieces it knows.
- `test/` bun:test suites on PGlite plus an in-memory R2 fake; the billing and
  Aero suites run the fake Stripe and the AI simulator in process.
- `scripts/fake-stripe.ts`, `scripts/ai-simulator.ts` the local Stripe and the
  local OpenAI Responses / Anthropic Messages stand-ins (below).

## Local commands

From `apps/cloud`:

```sh
bun run types        # regenerate worker-configuration.d.ts from wrangler.jsonc
bun run typecheck
bun run types:emit   # emits dist/types (AppType) for the desktop's typed client
bun test
bun run build        # wrangler deploy --dry-run
bun run dev          # wrangler dev on http://localhost:8787 (500s without DATABASE_URL)
bun run dev:emulate  # seeded Google OAuth emulator on http://localhost:4002
```

`bun test` runs on an in-memory PGlite database with the checked-in
migrations. Set `TEST_DATABASE_URL` to run the same suite with node-postgres against a
disposable Postgres; the helper truncates tables between tests, and tests that move
the clock (`setClock`) move that database's too. Files run
serially because PGlite has one connection, so the "two racing first
publishes" invariant is exercised through a test hook rather than real
concurrency. `test/races.test.ts` (owners, invites and signatures used at the
same moment) and `test/cloud-races.test.ts` run only with `TEST_DATABASE_URL`, migrated first with
`DATABASE_URL=… bun run db:migrate`.

`worker-configuration.d.ts` is generated and git-ignored. The bundle aliases
Better Auth's unused Kysely fallback to `src/kysely-unavailable.ts` so the
optional PGlite dialect never enters the Worker.

## Workspaces, projects and access

Everything under `/v2/workspaces`, `/v2/projects`, `/v2/invites`, `/v2/person`,
`/v2/notices`, `/v2/photos` and `/v2/reports`; the schemas are in `packages/registry/src/wire`.

- `src/access.ts` alone decides who may open what. Someone without access gets
  `not_found`, whether or not the thing exists. A transaction that writes passes
  `hold`, so a removal and a write can't pass each other.
- `src/person.ts` checks the signature that inviting, accepting and approving
  need on top of the sign-in, and says which keys count and why.
- `src/billing/workspace-plan.ts` says what a workspace's plan allows.
- Plans, credits and extra usage belong to a workspace; the ledger's `user_id`
  is who spent. `/v2/billing`, `/v2/aero` and `/v2/transcribe` are about the
  workspace named in `X-Powermove-Workspace`, or the caller's default without it
  (`requestWorkspace`). Anyone in it reads its balance and spends it; only its
  owners open Checkout and the Portal, and only the one whose card it is
  (`src/billing/cardholder.ts`, 403 `not_cardholder`).
- Every workspace is alike, the one made with an account too. What one may do
  comes from its plan alone: members need Aero. `src/ownership.ts` keeps
  everyone the owner of at least one, and one of theirs the default.
- `scripts/billing-check.ts` reads a database and says whether every billing
  row has its workspace and still says what it said before.

## Local stack

Requires Bun and OrbStack or Docker Desktop with Docker Compose running.

### Billing and Aero (one command)

```sh
cd apps/cloud
bun run local:billing
```

This starts Postgres (Compose), the fake Stripe, the AI simulator, runs
`stripe:setup` against the fake, starts the Worker (`wrangler dev`) and seeds
Jude on Free, Mara on Aerolite with four days of usage and Kit on Aero with a
few review links, whose page runs beside it (`apps/review/README.md`). It
prints their session tokens. Ctrl-C stops the Worker and the fakes; `bun run local:down`
removes Postgres. Nothing leaves the machine and no real key is read.

To run a second stack beside the usual one (another lane or checkout), give it
a name and a port base: Postgres on base+0, the Worker on base+1, its inspector
on base+2, the fake Stripe on base+3, the AI simulator on base+4, the page of
review links on base+5. The same two variables go in front of `local:down`.

```sh
PM_CLOUD_STACK=w113 PM_CLOUD_PORT_BASE=54410 bun run local:billing
PM_CLOUD_STACK=w113 PM_CLOUD_PORT_BASE=54410 bun run local:down
```

Walk the flow with curl (default ports; `$T` is Jude's printed token):

```sh
W=http://localhost:8787; H="Authorization: Bearer $T"
curl -s $W/v2/billing -H "$H"                                   # Free: plan null, 0 credits
URL=$(curl -s -X POST $W/v2/billing/checkout -H "$H" -H 'content-type: application/json' \
  -d '{"plan":"aerolite"}' | jq -r .url)                        # the fake Checkout page
curl -s -X POST "$URL/pay" -o /dev/null -w '%{redirect_url}\n'  # Pay: signed webhooks to the Worker
curl -s $W/v2/billing -H "$H"                                   # active, 1,000 credits
curl -sN $W/v2/aero/chat/completions -H "$H" -H 'content-type: application/json' \
  -d '{"model":"openai/gpt-6.2-sol","stream":true,"messages":[{"role":"user","content":"hi"}]}'
curl -s $W/v2/billing -H "$H" | jq .credits                     # credits dropped
```

The fake Stripe also serves the Customer Portal page (cancel at period end,
resume, switch plan) and development controls:
`POST http://localhost:12111/_fake/subscriptions/<sub_id>/renew` (a new period
starts now and its invoice is paid), `/fail-renewal` (past due), `/end` (a
subscription set to cancel ends). A user message containing `[slow]` makes the
AI simulator stream slowly, for trying a client abort.

The pieces run on their own too: `bun run dev:stripe` (fake Stripe on :12111,
webhooks to :8787), `bun run dev:ai` (simulator on :4010) and `bun run
dev:local`; `.dev.vars.example` has the matching values. `bun run
stripe:setup` creates the two products ("Powermove Aerolite", "Powermove
Aero") and monthly prices, and the one-time extra usage pack (1,000 credits
for $5; Checkout lets a person take 1 to 20) and $5 of extra storage, by lookup key, once, against whatever
`STRIPE_SECRET_KEY` (and `STRIPE_API_BASE`, loopback only) name; it refuses a
live key without `--live`.

Billing secrets in production are Worker secrets: `STRIPE_SECRET_KEY`,
`STRIPE_WEBHOOK_SECRET`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`. The Worker takes
a plan only by its exact price id, `STRIPE_PRICE_AEROLITE` (and
`STRIPE_PRICE_AERO`), and extra usage only by `STRIPE_PRICE_EXTRA_USAGE`,
storage past Aero's by `STRIPE_PRICE_STORAGE` (without its id either isn't sold), never by lookup key or metadata; `local:billing` passes the
ids `stripe:setup` prints. `STRIPE_API_BASE` and `AERO_*_BASE_URL` are honoured
only on loopback hosts.

### The Store

Run these commands in order:

```sh
cd apps/cloud
bun run local:up
bun run dev:local
```

Leave the Worker running. In a second terminal:

```sh
cd apps/cloud
bun run local:seed --publish
```

This prints a `POWERMOVE_REGISTRY_TOKEN` for Jude and a
`MARA_REGISTRY_TOKEN` for Mara. It publishes the ten built-ins and the four
sample extensions to the local Store. The publisher needs the Worker on port
8787. In a third terminal:

```sh
cd apps/desktop
bun run dev:local
```

The desktop's Store now uses `http://localhost:8787`. Settings › Advanced
shows the Registry URL marked “(from environment)”. The local override is
active only in the unpackaged development app; it does not replace the stored
Registry URL. `normalizeOrigin` accepts this HTTP localhost origin.

`local:up` creates `.dev.vars` from `.dev.vars.example` only when missing.
Local Postgres is at `localhost:54329`; the R2 buckets, rate limits,
and scheduled handler are simulated by Wrangler. R2 objects
live under `apps/cloud/.wrangler/state/`. With the example's `DEV_LOG_OTP=1`,
email sign-in codes appear in the `dev:local` terminal as `OTP for …: …`.
The words of every other mail appear there too, as `Mail for …: …`.

For Google sign-in instead, run `bun run dev:emulate` from `apps/cloud` in
another terminal, uncomment the three Google variables in `.dev.vars`, then
restart `dev:local`. The emulator offers Jude and Mara accounts. The OAuth
callback uses `powermove://`. `dev:local` sets `POWERMOVE_DEV_PROTOCOL=1` to
request registration of the development app. Verify that Return to Powermove
actually reaches that app: macOS may route to another installed copy or fail
to recognize an unbundled development runtime. A successful browser callback
alone does not prove desktop sign-in; verify the packaged app handoff before launch.

Smoke checklist:

1. Sign in on the desktop with a fresh `@example.com` email and the code printed
   by Wrangler.
2. Claim a handle. The seed has already assigned `powermove` to Jude and
   `mara` to Mara.
3. Browse the Store and see the ten `powermove/*` built-ins.
4. Built-ins show as Built in. Install a third-party sample such as Glass Tint.
5. Publish a local extension under the signed-in handle.
6. Sign in with a second fresh `@example.com` address, claim another handle, then modify and publish a Store-installed extension as a fork.

To delete local Postgres and all local R2 state, stop the Worker and run
`bun run local:down` from `apps/cloud`. This removes the Compose named volume
and `.wrangler/state/`. `.dev.vars` is kept so local settings survive a reset.

### Sample extensions

`bun run local:seed --publish` publishes `mara/glass-tint@1.0.0`,
`mara/ease-lab@1.0.0`, `mara/colour-match@1.0.0`, and
`mara/wipe-set@1.0.0`. To publish just the samples again, from `apps/cloud`:

```sh
bun run local:samples
```

The command uses `MARA_REGISTRY_TOKEN` when set, or reads Mara's latest
unexpired local session from Postgres. Existing identical versions are skipped.
Keep the Worker running at `http://localhost:8787`.

Try these flows in the desktop Store:

1. Open `mara/glass-tint` and install 1.0.0. It appears in Library; apply its
   effect from Effects & Presets. Then run `bun run local:samples --update`
   from `apps/cloud`. The command publishes 1.1.0 with an Edge control and a
   What's new note. Return to Library, check for updates, and choose Update.
2. Install `mara/colour-match`. Install and set up offers an OpenAI
   API key and palette size; either field can be left blank. Run “Check Colour Match
   connection” from the command palette to see an HTTP status or an offline
   error toast. The sample does not modify the project.
3. Install `mara/ease-lab`, open its Ease Lab panel, choose a curve, and press
   Apply. The panel remembers the preset. Alt+Shift+E runs the same command.
   Install `mara/wipe-set` to try its three layer transitions.
4. To make a fork under `jude`, sign in with a fresh `@example.com` account and
   claim the `jude` handle (seeded `jude@localhost` owns `powermove`). Install
   `mara/ease-lab`, reveal its folder from Library, edit a source file, then
   choose Publish. The Store shows “Forked from mara/ease-lab” on the new
   listing. Open your published version's detail page and choose Withdraw…;
   the installed copy remains available locally. Choose Uninstall… in Library
   when you are finished.

The Store detail page lists older versions but currently offers installation
of the latest only, so `--update` publishes Glass Tint 1.1.0 after you install
1.0.0.

## Before every production deploy

`ENVIRONMENT=production` (wrangler.jsonc) makes the Worker, its Aero call objects
and its cron refuse to serve (503 `misconfigured`, names logged, never values)
while any development setting is present or a required one is missing
(`src/production.ts`). Check, in order:

1. **Secrets set** (`wrangler secret put`): `AERO_PRICING` (JSON, shape in
   `src/aero/pricing.ts`; without it Aero answers 503 `misconfigured`), `BETTER_AUTH_SECRET`,
   `TURNSTILE_SECRET_KEY` (live, not Cloudflare's `1x0000…` test key),
   `STRIPE_SECRET_KEY` (`sk_live_` or a live restricted `rk_live_` key, which must also
   be allowed to write customers and payment methods: an owner's card is taken off when they leave),
   `STRIPE_WEBHOOK_SECRET`, `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`,
   `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `DATABASE_URL`.
2. **Vars set** (wrangler.jsonc or `--var`): `ENVIRONMENT=production`,
   `TURNSTILE_ENABLED=1`, a live `TURNSTILE_SITE_KEY`, `STRIPE_PRICE_AEROLITE`
   (and `STRIPE_PRICE_AERO`), `STRIPE_PRICE_EXTRA_USAGE` and `STRIPE_PRICE_STORAGE` as the live price ids `stripe:setup --live` printed, the webhook endpoint also
   sending `checkout.session.async_payment_succeeded`, `AERO_GLOBAL_DAILY_USD` (250 in `wrangler.jsonc`, fallback 50) and `LOOPS_CODE_TEMPLATE` and
   `LOOPS_MESSAGE_TEMPLATE` (what `bun run loops:templates` prints; see “Mail” below). `EMAIL_DAILY_LIMIT` overrides the most mails sent in a
   day (5,000; addresses without an account take at most four fifths of it, invites and news two fifths).
   `POSTHOG_KEY` is the desktop app's public PostHog project key
   (`apps/native/crates/telemetry`); set it with `wrangler secret put POSTHOG_KEY`
   (kept out of the repo only because the secret scanner can't tell a public key
   from a private one). Without it the Worker sends no PostHog events.
3. **Unset everywhere** (secrets and vars): `DEV_LOG_OTP`, `OTP_SENDER`,
   `GOOGLE_DISCOVERY_URL`, `LOCAL_POSTGRES`, `STRIPE_API_BASE`, `LOOPS_API_BASE`,
   `AERO_OPENAI_BASE_URL`, `AERO_ANTHROPIC_BASE_URL`, `ELEVENLABS_BASE_URL`. `bun run deploy:production` reads the vars and the names of
   the secrets first, and refuses when one of these is set or one production can't run without is missing.
4. **Bindings**: `AERO_CALLS` and `LIVE` (Durable Objects, migrations `aero-calls` and `live`), the rate
   limits `RL_UPLOAD`, `RL_AUTH`, `RL_ADMIN`, `RL_AERO`, `RL_STORE`, and the cron (it also
   sweeps expired Aero holds into full-hold spends, takes off the cards of people who are no longer owners, and charges
   and renews prepaid storage). `STORAGE_REMOVAL` stays unset: see “Footage nobody pays for” below.
5. **Stripe dashboard** (live mode): business branding **Iterative Computer**;
   **Stripe Tax on** with the registrations in place; the **Customer Portal**
   limited to Aerolite (no switching to other prices, cancellation at period
   end); a webhook endpoint `https://cloud.trypowermove.com/v2/stripe/webhook`
   subscribed to `checkout.session.completed`, `checkout.session.expired`,
   `customer.subscription.created|updated|deleted`, `invoice.paid`,
   `invoice.payment_failed`, `invoice.payment_action_required`, `invoice.voided`, `invoice.marked_uncollectible`,
   `charge.refunded`, `charge.dispute.created` and `charge.dispute.closed` (a void, a refund
   or a dispute reverses a period's credits); its signing secret is `STRIPE_WEBHOOK_SECRET`.
6. **Spend alerts**: provider budget alerts on the OpenAI and Anthropic accounts
   (hard limits where offered) at or under `AERO_GLOBAL_DAILY_USD` × 30; alerts
   on the logs `aero global daily ceiling reached`, `aero spend over its hold`
   (an account blocked for review in `aero_blocks`), `billing: to be undone`
   (a second plan, or a payment for a workspace that is gone: it is refunded and ended by itself), `billing: not undone yet`
   (Stripe refused, and the cron tries again; look when it goes on for a day),
   `billing: the end of a plan is not as it was chosen`
   (a change of plan failed halfway, and so did going back: set what they chose at Stripe),
   `billing: a payment of a customer the Worker did not make` and `email ceiling reached`; a Stripe alert on disputes.
   `scripts/lost-payments.ts` lists, reading only, money that was taken for something nobody has. A restricted Stripe key
   must also be allowed to read customers, Checkout Sessions, charges, invoice payments and disputes, and to write refunds, invoices and invoice items.
7. **Migrations** applied to the production database (`bun run db:migrate`) before the Worker deploy.
8. **Support (Median) after every deploy**: `MEDIAN_KEY` (`median_key_…`) is a Worker secret and
   `MEDIAN_TOOLS_URL` a var. Right after the deploy run `MEDIAN_KEY=… bun run median:check`: it re-syncs Mallo's
   tools with Median (otherwise the manifest Median holds drifts from the code) and checks that anonymous and
   wrong-key requests get 401 with no tool names. Mallo's knowledge lives in `docs/support` (`bun docs/support/sync.ts`).

## Deploying

`bun run deploy:production`, here and in `apps/admin`, from a clean commit that is on `origin/main`. Nothing else deploys
production: wrangler runs `scripts/deploy-guard.ts` (`staging-guard.ts` for staging) before every deploy and version upload, and it refuses a plain
`wrangler deploy`, uncommitted changes, any other commit, and a flag that points the Worker somewhere else. Dry runs and
`wrangler dev` go on. The guard can't see what wrangler does without a build (`secret put`, `rollback`, `versions deploy`),
and a checkout from before it has none.

## Staging

A second Powermove Cloud to try things on, for the people who make it. It shares nothing with production: its own Worker
(`wrangler.staging.jsonc`), database, buckets, Stripe sandbox, keys and app (“Powermove Staging”). `scripts/staging` at the
top of the repository deploys it.

- **Mail.** Through Loops too, with a key (`loops.key` in its folder) and a pair of templates of its own: `bun run loops:templates --staging`
  makes them and prints their ids, which go in `loops.json` there (`{"LOOPS_CODE_TEMPLATE": …, "LOOPS_MESSAGE_TEMPLATE": …}`).
- **Marks.** Staging's database (`powermove_environment.mark`) and each of its buckets (`.powermove-environment`) say whose
  they are. Staging serves nothing unless all of them say staging, production serves nothing if any of them does, and
  every script here that is given a database asks first (`src/mark.ts`). Production's carry no mark.
- **Settings.** `src/production.ts` refuses a live Stripe key, or any id or address of production's, on staging, and
  anything of staging's on production. `scripts/lib/compare-configs.ts` holds the two wrangler configs against each other:
  a binding or var added to one belongs in the other, with a name of its own, or on its list of exceptions.
- **People.** Only the addresses in the `STAGING_PEOPLE` secret get an account, a session or mail; `name+anything@` counts as
  `name@`. Without a session everything is closed but the list in `src/staging.ts`; a new route is closed until it is there.
- **Scripts.** `PM_ENVIRONMENT=staging` makes a script staging's. Its keys then come from one folder on the Mac that runs it
  (`PM_STAGING_SECRETS`), never from the shell, and it checks that the database isn't on production's server and that the
  Stripe key is the sandbox's: `staging:mark`, `staging:deploy`, `staging:reset`, `staging:billing` (renewals, declined cards
  and the end of a plan, now instead of next month), and `migrate`, `stripe-setup`, `grant-admin`, `billing-check`.
- **It sleeps.** Its database is paid for by the hour it is awake, so nothing asks it regularly but the six-hourly run, and a
  request without a session is refused before it is asked.

One on your own machine, beside the usual local stack:
`PM_ENVIRONMENT=staging PM_CLOUD_STACK=staging PM_CLOUD_PORT_BASE=54420 bun run local:billing`.

## Production provisioning

Cloudflare provisioned on 2026-09-26 in **Motioner** (`98dbb6e46f4901896327e5ff4035d637`):

- Worker `powermove-cloud`, custom domain `https://cloud.trypowermove.com`.
  The HTTPS `/health` endpoint returns 200. It checks the Worker only, not Postgres.
- Private R2 buckets `powermove-objects`, `powermove-tars`, `powermove-icons`,
  Standard storage in WNAM. No public bucket endpoints are needed.
- Not made yet: `powermove-media`, shared projects' files. Make it before deploying a
  Worker that has the `MEDIA` binding, with a lifecycle rule that aborts unfinished
  multipart uploads after 7 days.
- Mail goes out through Loops from `sign-in@mail.trypowermove.com`; see “Mail” below.
- Managed Turnstile widget `Powermove production`, restricted to
  `cloud.trypowermove.com`. Production enforcement and 30-day clearance are set.
- Worker secrets `BETTER_AUTH_SECRET`, `TURNSTILE_SECRET_KEY` installed.
  Values are never in this repository. (`ADMIN_TOKEN` is no longer read; see
  Admins below.)
- Rate-limit bindings, six-hour GC schedule and observability deployed.
  Request query strings are redacted; workers.dev and preview URLs are disabled.

Neon is connected to the existing **Powermove** project (`rough-fire-58809767`),
AWS Ohio, PostgreSQL 18. The `production` branch has all seven migrations (19
public tables), and a separate `dev` branch was cloned from that migrated
schema. The Worker uses a pooled Neon connection in its `DATABASE_URL`
secret. The production Store browse endpoint returns 200 from the real database;
unauthenticated account requests return 401 as expected.

Google OAuth is configured in the dedicated `powermove-509806` project with
external audience and publishing status **In production**. The production web
client uses `https://cloud.trypowermove.com/v1/auth/oauth2/callback/google`;
`GOOGLE_CLIENT_ID` and `GOOGLE_CLIENT_SECRET` are installed as Worker secrets.
The real browser flow completed Google sign-in and returned a desktop handoff;
the PKCE exchange and authenticated `/v1/me` both returned 200. The reserved
`powermove` publisher is provisioned for the signed-in owner account. Google
confirms sensitive-scope verification is not required; branding is not yet
verified, so the consent screen currently identifies the app by its domain.

**Still pending:** packaged-app handoff, built-in publication, production email
OTP delivery, and end-to-end production Store installation/publishing tests.
Do not interpret `/health` alone as a release-readiness check. The Neon project
is currently on its Free plan with six-hour history retention; review capacity
and recovery requirements before opening the store to users.

The source was merged without squashing. No desktop release tag or app build
was triggered. Provisioning the backend does not publish a desktop update.

No workflow migrates or deploys the backend. By hand, one person at a time, before the app release that needs it: tests,
`bun run db:migrate` on the direct Neon connection, `bun run deploy:production` (see below), then the Worker and Store health checks. Migrations and
API changes must stay compatible with already-installed clients and with the Worker that is still serving; nothing rolls
them back.

Remaining setup reference (skip resources already listed above):

1. **Neon.** Project with branches `production` and `dev` (provisioned). Apply the
   migrations to each (`bun run db:migrate` with `DATABASE_URL` set to the direct
   connection). CI may create a branch per run.
2. **R2.** Buckets `powermove-objects`, `powermove-tars`, `powermove-icons`, `powermove-media`,
   `powermove-reviews` (names in `wrangler.jsonc`). No public access; the Workers serve them.
3. **OAuth app.** Google, redirect URI
   `https://cloud.trypowermove.com/v1/auth/oauth2/callback/google`.
4. **Loops.** The sending domain `mail.trypowermove.com`, verified there, then
   the key and the templates; see “Mail” below.
5. **DNS.** `cloud.trypowermove.com` as the Worker's custom domain.
6. **Workers Paid plan** (interactive Postgres transactions and the Rate
   Limiting binding). Rate limiters are declared as `unsafe.bindings` in
   `wrangler.jsonc`; confirm the account has them enabled.
7. **Secrets** (`bunx wrangler secret put <NAME>`), never in `vars` or git:
   `DATABASE_URL`, `BETTER_AUTH_SECRET` (≥ 32 random chars),
   `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`.
8. **Deploy** `bun run deploy:production`, then `curl https://cloud.trypowermove.com/health`.
9. **The first admin.** Sign in once (desktop or admin panel) with the
   account, then run `bun scripts/grant-admin.ts <email>` with the direct
   `DATABASE_URL` (see Admins below).
10. **The `powermove` publisher.** Sign in once from the desktop app with the
   account that will own the built-ins (skip the handle step), find its user
   id in the `user` table, then seed the reserved handle as an admin, with the
   token of a sign-in to the admin panel:
   `curl -X POST https://cloud.trypowermove.com/v1/admin/publishers -H "Authorization: Bearer <admin session token>" -H "content-type: application/json" -d '{"handle":"powermove","userId":"<id>"}'`.
   Reserved handles (`src/handles.ts`) can only be claimed this way.
11. **Built-ins.** See below.

Without `GOOGLE_CLIENT_ID` Google sign-in is omitted so local boot works.
`DEV_LOG_OTP=1` prints codes and mails to the console instead of sending them.
Never set that in production.

## Mail

Every mail goes out through [Loops](https://loops.so) (`src/email.ts`) as transactional mail: no tracking, and it never puts
anyone on the newsletter list. What a mail says is in the code; how it looks is in two templates, `emails/code.lmx` (a code to type in) and
`emails/message.lmx` (a few lines and maybe a button). After changing one:

    LOOPS_API_KEY=… bun run loops:templates

creates or updates both at Loops, publishes them and prints their ids, which stay the same from then on and are vars in
`wrangler.jsonc`. What it publishes is what goes out next: there is no test mode. A template and code that need each other are
published first, then deployed, so a new variable must not be needed by the templates before the Worker sends it.
The key is the Worker secret `LOOPS_API_KEY`. Without it or an id, `bun run deploy:production` refuses, and a production Worker serves nothing.

A change to mail is tried before anyone depends on it: a version deployed at 0% answers only requests that name it.

    bun scripts/deploy-check.ts && PM_DEPLOY=production bunx wrangler versions upload
    bunx wrangler versions deploy <old>@100% <new>@0%
    bun run mail:check <new> <an address of ours>
    bunx wrangler versions deploy <new>@100%

A mail that can't be handed over is tried once more; then whoever asked is told, and the log says `email send failed` with the
kind of mail and Loops' status, never an address.
Loops blocks an address whose mail bounced or was marked as spam, and answers as if it had sent. So it is asked first
(`GET https://app.loops.so/api/v1/contacts/suppression?email=…`). An account's address is let through again, once a month: they
lift 100 in 30 days, on a paid plan. Otherwise whoever asked is told that no code can come (`email_blocked`). When Loops doesn't
say, the code goes out. An invite or a storage reminder to a blocked address counts as not sent; a reminder also when Loops doesn't say.

Everyone with an account is on the newsletter list at Loops (its audience) until they unsubscribe, with the link in each newsletter,
or delete the account (`src/newsletter.ts`). It has their name, and the best plan of the workspaces they own as the user group (Free, Aerolite or Aero), so a newsletter can go to one
plan only. A new account is put on it at once, and so is a plan that changes. The clean-up job goes over the list every six hours:
it adds what Loops didn't take then (everyone, the first time) and takes deleted accounts off. It only ever adds, so whoever unsubscribed stays unsubscribed.
Only production does, since other stacks have made-up people. When Loops doesn't answer, it goes on from there the next time, and
the log says `newsletter: stopped`. The newsletters themselves are written and sent by hand in Loops. Two of its settings matter
here: open and click tracking stays off (Settings › Sending), as our privacy page says, and a workflow that starts when a contact is
added would mail every new account.

## Local sign-in with the Google emulator

Run `bun run dev:emulate` alongside `bun run dev`. The emulator seeds the
OAuth client `powermove-local` and two users, `jude@example.com` and
`mara@example.com`. Its consent page offers a button for each seeded user;
clicking one posts the user's email and OAuth request fields to
`/o/oauth2/v2/auth/callback`.

Put these values in local `.dev.vars`:

```dotenv
GOOGLE_CLIENT_ID=powermove-local
GOOGLE_CLIENT_SECRET=powermove-local-secret
GOOGLE_DISCOVERY_URL=http://localhost:4002/.well-known/openid-configuration
APP_ORIGIN=http://localhost:8787
DEV_LOG_OTP=1
```

`GOOGLE_DISCOVERY_URL` is optional and defaults to Google's production OIDC
discovery URL. The emulator documents local and self-hosted `--base-url`
setups; its docs do not describe a hosted `emulators.dev` instance. A
deployed development Worker needs an HTTPS-reachable emulator and a matching
registered callback URI.

## Publishing built-ins

The Electron app's ten built-in extensions are published under
`powermove/<id>` with `publishBuiltins` (`scripts/lib/publish-builtins.ts`),
which drives the same objects + publish protocol as the desktop. The app
ships from `main`, so the built-in trees come from a v1 checkout: point
`PM_V1_REF` at it (default `/tmp/pm-ref-v1.2.0`). A changed tree must bump
`version` in its `manifest.json`. After bumping,
refresh the file with `check:builtins --update`. A pull-request workflow
runs the check; the release workflow publishes when `POWERMOVE_REGISTRY_TOKEN`
is configured and skips otherwise.

`--dry-run` prints coordinates, versions, tree hashes and file counts with no
network. Re-running is safe: an unchanged tree at an existing version is a
skip. PENDING(provision): issuing the `powermove` bearer token to the release
engineer is a manual step (sign in as that account, or add an admin
token-minting route later); do not commit it anywhere.

## Operations

- **Footage nobody pays for** (`src/lapse.ts`). When a plan ends, or gets smaller than what is stored, footage stays 30 days
  (7 if the payment is disputed), and extra storage until what was paid for it is used up;
  money left for storage once the plan's days are up goes on keeping what it can. Everyone in the project is
  reminded, then just enough of it is taken out, held for two more days, and deleted. Paying before that brings it all
  back. The edit, its history and extensions stay. It happens only with `STORAGE_REMOVAL=1`; without it nothing is
  taken, nobody is reminded, and the cron logs `storage: would be removed` for what it would take. Read those logs for a
  while before setting it. Each step is logged: `storage: to be removed` a day ahead, `storage: removed`, and
  `storage: Stripe says it is paid for` when a webhook was lost for good:
  the cron asks Stripe about everyone with something unpaid, puts our records right, and brings everything back.
- **GC** runs on the cron (`0 */6 * * *`): claim unreferenced, unleased
  objects idle for 24 h → recheck → mark `deleting` → delete the R2 key →
  delete the row. It also expires leases and `desktop_auth` rows.
- **Renders in the cloud** (`src/cloud`). `"on": false` in `CLOUD_RENDER` starts nothing new; what machines draw already is
  finished. An engine set to `null` does the same for that build of the app, and ends the renders that wait for it.
  `GET /v1/admin/cloud-renders` lists the workspaces Cloud paused for because their renders kept coming to nothing, and
  the claims past what is paid back on a person's word; `POST …/workspaces/:id/cloud-looked` and
  `POST …/cloud-renders/:id/claim` answer them. Logged: `cloud: paused`, `cloud: the day is spent`,
  `cloud: ended machines of no render`, `cloud: a second machine had a ticket`, and `cloud: a machine had no walls`.
- **Moderation**: `POST /v1/admin/repos/:repoId/moderation` as an admin
  (the admin panel's Extensions page); actions `hide`, `unhide`, `remove`.
  Each writes `moderation_log` with the admin's user id as the actor.
  Reports arrive at `POST /v1/store/x/:handle/:slug/report`.
- **Lifecycle** (what each state means for browse, detail, files, updates,
  installs and forks) is the table in `docs-private/store-plan.md` §2.6 and
  the code in `src/lifecycle.ts`.

## Admins

Admin is a row in `admins` for a user, not a shared secret. Every
`/v1/admin/*` route needs a Better Auth session (bearer) made by signing in to
the admin panel (`admin_sessions`): 401 signed out, 403 for a user without an
`admins` row and for an admin's sign-in from the app. Requests are rate limited per
admin (`RL_ADMIN`, 120/min) and writes by an hourly budget. Every admin
action (moderation, verify/unverify, grant/revoke) writes `moderation_log`
with the acting user's id as `actor`; rows from before this change say
`admin`.

The admin panel is `apps/admin` (`admin.trypowermove.com`). Its server keeps
the session token in an httpOnly cookie on its own origin and calls this API
server-to-server (a service binding in production), so the browser never
calls the API cross-origin and no CORS is configured. Google sign-in uses
`/v1/auth/web`: the desktop's PKCE hand-off, with the one-time token returned
to `ADMIN_ORIGIN/auth/callback` (a Worker var; locally `.dev.vars`): a sign-in
whose token went there is the panel's. An email code is sent by the same
`/v1/auth/email/send` as the desktop's and signs in to the panel at
`/v1/auth/web/email`.

Admins grant and revoke other admins in the panel (never the last one). The
first admin, or a way back in, is a script run with `DATABASE_URL` set to the
target database (the direct Neon URL for production). The account must have
signed in once:

```sh
cd apps/cloud
DATABASE_URL=… bun scripts/grant-admin.ts <email>
DATABASE_URL=… bun scripts/revoke-admin.ts <email>   # refuses the last admin
```

`bun run local:seed` makes `jude@localhost` an admin of the local stack.

## Auth schema note

`src/db/auth-schema.ts` was written by hand (the Better Auth CLI could not run
in the build sandbox) and later compared column for column with
`@better-auth/cli generate` output for core + username + email-otp +
one-time-token: identical. Regenerate and diff again after a Better Auth
upgrade.

### Occasional browser verification (Turnstile)

The production **Managed** Turnstile widget is configured with the hostname from `APP_ORIGIN`
(for example `cloud.trypowermove.com`). The widget runs on the Worker's
`/v1/human` page in the user's default browser, not inside the editor.
Set `TURNSTILE_SITE_KEY` as a Worker variable and `TURNSTILE_SECRET_KEY` as a
Worker secret. Setting `TURNSTILE_ENABLED=1` makes missing keys fail closed;
with neither keys nor the flag, verification is disabled so existing local
setups remain usable. Configure keys before enabling it in production.

The gate protects email-code requests and a publisher's first release.
Google sign-in, OTP entry, browsing, installs, editing, and subsequent
publications do not add a Turnstile step. Existing rate limits always apply.
Managed `interaction-only` appearance requests a checkbox only when needed.
The desktop automatically picks up the browser result and returns focus to
the app; it does not depend on custom-protocol routing. Closing/ignoring the
browser leaves the operation uncompleted and it times out after three minutes.

Successful verification is remembered with OS-encrypted storage on that
app profile. The signed clearance is bound to the action and email/publisher,
expires after 30 days by default (`TURNSTILE_CLEARANCE_DAYS`, 1–90), and is
validated by the Worker on each protected request. It is not an auth session
or a rate-limit exemption. Clearing the app profile or losing secure-storage
access requires verification again. The browser only receives an opaque
signed ticket, not the app's bearer token or the email address.

For local Computer Use testing, `.dev.vars.example` includes Cloudflare's always-pass
keys, which override the production widget variables in `wrangler.jsonc`. Existing
local `.dev.vars` files must include these overrides too. Those are accepted only on localhost/127.0.0.1; production hostname,
action and challenge binding remain mandatory with real keys. Automated tests
mock Siteverify to exercise success, failures, identity binding and expiry.
Real keys and a deployed-browser check are still required before launch.
