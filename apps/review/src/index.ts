/* The page of review links: a Worker and a host of its own, which anyone with a link may open. It has no database, no secret
   of ours and no cookie. What a link holds it asks of Powermove Cloud, over a binding that answers for one link at a time
   (`ReviewPages` in apps/cloud), and the bytes it reads from a bucket that has nothing but review links in it.

   A video goes out in short pieces, and each is asked for anew: a link that was turned off a moment ago gives no more. */
import { card, robots, withCard } from './card';
import { answer, pageHeaders, refuse } from './headers';
import { serve, type Found } from './serve';

export interface Bindings {
  /** The page as it was built (`dist`). */
  ASSETS: Fetcher;
  CLOUD: Fetcher;
  REVIEWS: R2Bucket;
  /** This page's own address, as links begin. */
  ORIGIN: string;
  /** Requests of one address, those of them that read all of a link from the database, and those for one that isn't there. */
  RL_PAGE: RateLimit;
  RL_LOOK: RateLimit;
  RL_GONE: RateLimit;
}

const SECRET = /^[A-Za-z0-9_-]{22}$/;
/** An address as limits count it: one IPv6 host commonly has a whole /64. */
export function countedAs(ip: string): string {
  if (!ip.includes(':') || ip.includes('.')) return ip;
  const [head = '', tail] = ip.split('::'), left = head ? head.split(':') : [], right = tail ? tail.split(':') : [];
  const groups = tail === undefined ? left : [...left, ...Array<string>(Math.max(0, 8 - left.length - right.length)).fill('0'), ...right];
  return groups.slice(0, 4).join(':');
}

export default {
  async fetch(request: Request, env: Bindings): Promise<Response> {
    const url = new URL(request.url), [, first = '', secret = '', what, file, ...more] = url.pathname.split('/');
    if (url.pathname === '/robots.txt') return robots();
    const from = request.headers.get('CF-Connecting-IP') ?? 'unknown', by = countedAs(from), reading = request.method === 'GET' || request.method === 'HEAD';
    if (first === 'api') {
      if (!(await env.RL_PAGE.limit({ key: by })).success) return refuse(429, 'rate_limited', { 'Retry-After': '60' });
      if (!SECRET.test(secret)) return refuse(404, 'gone');
      if ((!what || what === 'card') && !(await env.RL_LOOK.limit({ key: by })).success) return refuse(429, 'rate_limited', { 'Retry-After': '60' });
      // The cloud logs what it is asked, addresses and headers, but for the values of headers with `secret` or `token` in their
      // name. Our own requests aren't logged (wrangler.jsonc): a browser can only send the pass of a video or a live line in an address.
      const asking = new Headers({ 'X-From': from, 'X-Secret': secret });
      // Nothing else a browser says goes on.
      for (const [name, value] of [['Content-Type', request.headers.get('Content-Type')], ['Upgrade', request.headers.get('Upgrade')], ['X-Visitor-Token', request.headers.get('X-Visitor')],
        ['X-Pass-Secret', request.headers.get('X-Pass') ?? url.searchParams.get('pass')]] as const) if (value !== null) asking.set(name, value);
      const ask = async () => {
        const said = await env.CLOUD.fetch(new Request(`https://cloud${url.pathname.slice(`/api/${secret}`.length) || '/'}`, { method: request.method === 'HEAD' ? 'GET' : request.method, headers: asking, body: reading ? null : request.body }));
        // Whoever tries one address after the other.
        if (said.status === 404 && !(await env.RL_GONE.limit({ key: by })).success) return refuse(429, 'rate_limited', { 'Retry-After': '60' });
        return said;
      };
      if (what === 'file' && file && !more.length) {
        if (!reading) return refuse(405, 'bad_request');
        return serve(request, env.REVIEWS, file, url.searchParams.has('save'), async () => { const said = await ask(); return said.ok ? await said.json() as Found : said; });
      }
      // No page of another host writes here for its visitor.
      if (!reading && request.headers.get('Sec-Fetch-Site') === 'cross-site') return refuse(403, 'bad_request');
      const said = await ask();
      return said.status === 101 ? said : answer(said);
    }
    if (!reading) return refuse(405, 'bad_request');
    // `/<secret>`, and only that, is a page. Everything else is a file of it, or nothing.
    if (secret !== '' || !SECRET.test(first)) {
      const asset = first === '' || url.pathname === '/index.html' ? null : await env.ASSETS.fetch(new Request(`https://page${url.pathname}`, { method: request.method, headers: request.headers }));
      // Its files have the same names in every build: a browser asks each time whether it has the latest.
      if (asset && (asset.ok || asset.status === 304)) return withHeaders(asset, env, { 'Cache-Control': 'public, no-cache' });
      return new Response(null, { status: 404, headers: { ...pageHeaders(env.ORIGIN), 'Cache-Control': 'no-store' } });
    }
    if (!(await env.RL_PAGE.limit({ key: by })).success) return new Response(null, { status: 429, headers: { ...pageHeaders(env.ORIGIN), 'Retry-After': '60' } });
    const [page, shown] = await Promise.all([env.ASSETS.fetch(new Request('https://page/index.html')), (await env.RL_LOOK.limit({ key: by })).success ? card(env.CLOUD, first, from) : null]);
    return withCard(withHeaders(page, env, { 'Cache-Control': 'no-store' }, shown === 'gone' ? 404 : 200), env.ORIGIN, shown === 'gone' ? null : shown);
  },
};

function withHeaders(response: Response, env: Bindings, more: Record<string, string> = {}, status = response.status): Response {
  const headers = new Headers(response.headers);
  // The HTML says what its link does, so it isn't the file it was made from.
  if (more['Cache-Control'] === 'no-store') headers.delete('ETag');
  for (const [name, value] of Object.entries({ ...pageHeaders(env.ORIGIN), ...more })) headers.set(name, value);
  return new Response(response.body, { status, headers });
}
