# Powermove review links: the page

Somebody opens a link, watches a video and writes on it, without an account. This is the host those links are on:
`review.trypowermove.com`, a Worker of its own.

- `src/*.ts` is the Worker, `src/page` the page itself. What the page and the cloud say to each other is `ReviewPage` in
  `packages/registry/src/wire/reviews.ts`.
- The secret in an address, and the pass of a link with a password, are kept out of every log: requests aren't logged here
  (`invocation_logs`), and the cloud is told both, and the visitor's token, in headers whose names its logs leave out.
- It has no database address, no secret and no cookie. It asks Powermove Cloud over a service binding to `ReviewPages`
  (`apps/cloud/src/index.ts`), which answers for the link whose secret is in the address and for nothing else.
- Files come straight from the bucket `REVIEWS`, which holds nothing but review links. Each request is first asked about at
  the link's Durable Object (`apps/cloud/src/reviews/link-object.ts`), which is told of every change before the change is
  answered: a link that was turned off, a video taken back or a new password counts from the next request on. An answer to
  a range is 4 MiB at most.

## On this machine

```sh
cd apps/cloud
bun run local:billing      # everything; the last lines have the links' addresses
```

or, without the billing parts, `bun run local:up`, then `bun run dev:local` (both Workers) and, in another terminal,
`bun run local:review`, which makes three links with real ten-second videos (it needs FFmpeg) and prints their addresses:
one with V1, V2 and notes, one with a password, and one whose video is still on its way. It also prints the session of Kit,
who sent them, for the app's side (`Reviews`). Again, it makes three more.

The page is at `http://localhost:8789`, the cloud at `http://localhost:8787`. Beside another stack, give this one a name and
ports (the cloud is on base+1, the page on base+5):

```sh
PM_CLOUD_STACK=mine PM_CLOUD_PORT_BASE=54810 bun run local:billing
```

The Worker serves the page from `dist`; until it is built, a line that says so. It picks up a new build by itself. Its files have
the same names in every build, and browsers ask for them anew each time: a deploy keeps nothing of the one before it, so a page
that was loading just then would otherwise find no script and no styles.

A link in the browser is a secret: anyone with the address gets in. The visitor's name and pass are kept by the page and sent
as `X-Visitor` and `X-Pass`. With `curl`, for a link's secret in `$S`:

```sh
P=http://localhost:8789/api/$S
curl -s $P                                                                         # Page
T=$(curl -s $P/enter -H 'content-type: application/json' -d '{"name":"Nova"}' | jq -r .token)
curl -s $P/notes -H "X-Visitor: $T" -H 'content-type: application/json' \
  -d '{"id":"'$(uuidgen | tr A-Z a-z)'","videoId":"<id>","frame":48,"text":"Hello"}'
curl -si "http://localhost:8789$(curl -s $P | jq -r '.videos[0].src')" -H 'Range: bytes=0-1' | head
```

## Checks

`apps/cloud/test/reviews*.test.ts` run this Worker together with the cloud's side, and `bun run typecheck` in `apps/cloud`
covers its types.

## Deploying

Like the cloud: production only with `PM_DEPLOY=production`, from a clean commit on `origin/main`, the cloud before the page;
staging only by `scripts/staging`. Both need the bucket `REVIEWS` first (`powermove-reviews`; `powermove-staging-reviews`, marked with
`bun run staging:mark` like the others), and production the host in `routes`.
