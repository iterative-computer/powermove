/* What the page of a review link may ask of this Worker: all of it, and nothing else. Only the page's own Worker (apps/review)
   gets here, over a service binding to `ReviewPages` (index.ts); no address of ours leads to it. It knows no accounts: a
   visitor is let into one link by its secret, and what they do there is `src/reviews/page.ts`.

   `X-From` is the visitor's address, as that Worker saw it. `X-Secret`, `X-Pass-Secret` and `X-Visitor-Token` are what lets them
   in: our logs have the addresses and headers of requests, but leave out the values of headers with such names. */
import { Hono, type Context } from 'hono';
import { HTTPException } from 'hono/http-exception';
import { ZodError, type ZodType } from 'zod';
import { ReviewPage, ReviewSecret, shownText } from '@powermove/registry/wire';
import { gone, openLink, visitorAt } from '../access';
import { addressOf, consume, type Scope } from '../abuse';
import { readJsonLimited } from '../body';
import type { Data } from '../db/client';
import type { Env } from '../env';
import { telling } from '../live';
import { refusal } from '../mark';
import { isPassword } from '../reviews/password';
import { answer, edit, enter, known, page, played, reply, report, unreply, unwrite, visitorBy, write, type At, type Here } from '../reviews/page';
import { reachLink } from '../reviews/reach';
import { sha256Hex } from '@powermove/registry/git';
import { V2Error, v2Body } from '../v2-error';

const BODY_BYTES = 256 * 1024;
type C = Context<Env>;
const secretOf = (c: C): string => { const found = ReviewSecret.safeParse(c.req.header('X-Secret')); if (!found.success) throw gone(); return found.data; };
const passOf = (c: C) => c.req.header('X-Pass-Secret');
const bodyOf = async <T>(c: C, schema: { shape: { body: ZodType<T> } }): Promise<T> => schema.shape.body.parse(await readJsonLimited(c, BODY_BYTES));
const from = (c: C) => addressOf(c.req.header('X-From'));

/** The link, and who this browser said it is there. */
async function at(c: C): Promise<At> {
  const { db } = c.var.data, secret = secretOf(c), link = await visitorAt(db, c.env, secret, passOf(c));
  return { link, secret, visitor: await visitorBy(db, link, c.req.header('X-Visitor-Token')) };
}
async function limit(c: C, scope: Scope, key: string): Promise<void> {
  const used = await consume(c.var.data.db, scope, key);
  if (!used.ok) throw new V2Error(429, 'rate_limited', used.retryAfterSeconds);
}
/** The same, for what someone writes. */
async function writer(c: C): Promise<Here> {
  const here = known(await at(c));
  await limit(c, 'review_write_visitor', here.visitor.id);
  await limit(c, 'review_write_ip', from(c));
  return here;
}
/** Starts the quiet that ends a round. Lost, the scheduled run ends it. */
const stirred = async (c: C, { link }: At) => { await reachLink(c.env, link.hash, 'stirred').catch((error: unknown) => console.error('review link', (error as Error)?.name)); };

export function createReviewPage(deps: { data: (env: CloudflareBindings) => Data }) {
  const app = new Hono<Env>();
  app.use('*', async (c, next) => {
    const data = deps.data(c.env);
    c.set('data', data); c.set('openData', () => deps.data(c.env)); c.set('session', null);
    try {
      const problems = await refusal(c.env, data);
      if (problems.length) { console.error('refusing to serve: misconfigured', problems.join(',')); return c.json({ error: { code: 'misconfigured' } }, 503); }
      await next();
    } finally { await data.end(); }
  });
  app.use('*', telling);
  app.onError((error, c) => {
    if (error instanceof V2Error) return c.json(v2Body(error), error.status, error.retryAfter === undefined ? {} : { 'Retry-After': String(error.retryAfter) });
    if (error instanceof ZodError || error instanceof HTTPException) return c.json({ error: { code: 'bad_request' } }, 400);
    console.error('review page', (error as Error)?.name);
    return c.json({ error: { code: 'internal' } }, 500);
  });
  app.notFound((c) => c.json({ error: { code: 'gone' } }, 404));

  const id = <K extends string>(c: C, schema: { shape: { params: ZodType<Record<K, string>> } }) => { const found = schema.shape.params.safeParse({ ...c.req.param(), secret: secretOf(c) }); if (!found.success) throw gone(); return found.data; };
  // These three are asked of the link's object, and wake no database while it knows.
  const watch = async (c: C, what: 'file' | 'live', headers: Record<string, string>) => {
    const pass = passOf(c);
    return reachLink(c.env, await sha256Hex(new TextEncoder().encode(secretOf(c))), what, { ...headers, ...pass !== undefined && { 'X-Pass-Secret': pass } });
  };
  return app
    .get('/file/:fileId', (c) => watch(c, 'file', { 'X-File': c.req.param('fileId') }))
    .get('/live', (c) => c.req.header('Upgrade')?.toLowerCase() === 'websocket' ? watch(c, 'live', { Upgrade: 'websocket', 'X-From': from(c) }) : c.json({ error: { code: 'bad_request' } }, 426))
    // The name and picture a messenger shows of a link. One with a password shows neither.
    .get('/card', async (c) => {
      const { link, secret } = await at(c), [newest] = (await page(c.var.data.db, { link, secret, visitor: null })).videos;
      return c.json({ title: link.title, by: link.by, picture: newest?.poster ?? null, width: newest?.width ?? null, height: newest?.height ?? null });
    })
    .get('/', async (c) => c.json(await page(c.var.data.db, await at(c))))
    .post('/open', async (c) => {
      const { password } = await bodyOf(c, ReviewPage.Open.Req), { db } = c.var.data, link = await openLink(db, c.env, await sha256Hex(new TextEncoder().encode(secretOf(c))));
      if (!link) throw gone();
      if (link.pass === null) return c.json({ pass: '' });
      await limit(c, 'review_open_ip', `${link.id}|${from(c)}`);
      await limit(c, 'review_open_link', link.id);
      if (!await isPassword(password, link.password!)) throw new V2Error(403, 'wrong_password');
      return c.json({ pass: link.pass });
    })
    .post('/enter', async (c) => {
      const here = await at(c), typed = await readJsonLimited(c, BODY_BYTES) as { name?: unknown } | null;
      // A name pasted with characters nobody sees is the name without them.
      const { name } = ReviewPage.Enter.Req.shape.body.parse(typeof typed?.name === 'string' ? { ...typed, name: shownText(typed.name) } : typed);
      await limit(c, 'review_enter_ip', from(c));
      if (!here.visitor) await limit(c, 'review_enter_link', here.link.id);
      return c.json(await enter(c.var.data, here, c.req.header('X-Visitor-Token'), name));
    })
    .post('/notes', async (c) => {
      const here = await writer(c), note = await write(c.var.data, c.env, here, await bodyOf(c, ReviewPage.Write.Req));
      await stirred(c, here);
      return c.json(note);
    })
    .patch('/notes/:noteId', async (c) => {
      const here = await writer(c), { noteId } = id(c, ReviewPage.Edit.Req), note = await edit(c.var.data, c.env, here, noteId, (await bodyOf(c, ReviewPage.Edit.Req)).text);
      await stirred(c, here);
      return c.json(note);
    })
    .delete('/notes/:noteId', async (c) => { await unwrite(c.var.data, c.env, await writer(c), id(c, ReviewPage.Delete.Req).noteId); return c.body(null, 204); })
    .post('/notes/:noteId/replies', async (c) => {
      const here = await writer(c), { noteId } = id(c, ReviewPage.Reply.Req), note = await reply(c.var.data, c.env, here, noteId, await bodyOf(c, ReviewPage.Reply.Req));
      await stirred(c, here);
      return c.json(note);
    })
    .delete('/notes/:noteId/replies/:replyId', async (c) => { const { noteId, replyId } = id(c, ReviewPage.DeleteReply.Req); return c.json(await unreply(c.var.data, c.env, await writer(c), noteId, replyId)); })
    .put('/answer', async (c) => {
      const here = await writer(c);
      await limit(c, 'review_answer_ip', `${here.link.id}|${from(c)}`);
      return c.json(await answer(c.var.data, c.env, here, await bodyOf(c, ReviewPage.Answer.Req)));
    })
    .post('/played', async (c) => { await played(c.var.data.db, (await at(c)).link, (await bodyOf(c, ReviewPage.Played.Req)).videoId); return c.body(null, 204); })
    .post('/report', async (c) => {
      const { link } = await at(c), { reason } = await bodyOf(c, ReviewPage.Report.Req);
      await limit(c, 'review_report_ip', from(c));
      await report(c.var.data.db, link, reason);
      return c.body(null, 204);
    });
}
