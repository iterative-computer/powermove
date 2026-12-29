/* Routes only staging has. What is deployed and the app's updates need neither the database nor a sign-in, so an app whose
   sign-in is broken can still be updated: these come before everything else. */
import { type Context, Hono, type Next } from 'hono';
import { constantTimeEqual } from '../constant-time';
import type { Env } from '../env';
import { isStaging } from '../production';
import { unseal } from '../sealed';

const UPDATE = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;
const stagingOnly = async (c: Context<Env>, next: Next) => c.env && isStaging(c.env) ? next() : c.json({ error: 'not_found' }, 404);
export const stagingRoutes = (run: (env: CloudflareBindings) => Promise<void>) => new Hono<Env>()
  /** What is deployed. */
  .get('/version', stagingOnly, (c) => {
    c.header('Cache-Control', 'no-store');
    return c.json({ commit: c.env.COMMIT ?? null, build: Number(c.env.BUILD) || null, deployedAt: c.env.DEPLOYED_AT ?? null });
  })
  /** The app's feed and archives, for whoever has the app's key. */
  .get('/updates/:file', stagingOnly, async (c) => {
    const { UPDATES, UPDATE_KEY } = c.env, file = c.req.param('file') ?? '';
    c.header('Cache-Control', 'no-store');
    if (!UPDATES || !UPDATE_KEY || !constantTimeEqual(c.req.header('X-Powermove-Update-Key') ?? '', UPDATE_KEY) || !UPDATE.test(file)) return c.json({ error: 'not_found' }, 404);
    const object = await UPDATES.get(file);
    if (!object) return c.json({ error: 'not_found' }, 404);
    return c.body(object.body, 200, { 'Content-Type': file.endsWith('.xml') ? 'application/xml; charset=utf-8' : 'application/octet-stream', 'Content-Length': String(object.size), 'X-Content-Type-Options': 'nosniff' });
  })
  /** The scheduled run, now, for whoever can sign as this server does (scripts/staging-billing.ts). */
  .post('/sweep', stagingOnly, async (c) => {
    const pass = await unseal(c.env, 'sweep', c.req.header('X-Powermove-Sweep')) as { expires?: number } | null;
    if (!pass?.expires || pass.expires < Date.now()) return c.json({ error: 'not_found' }, 404);
    await run(c.env);
    return c.json({ ok: true });
  });
