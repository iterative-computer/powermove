/* After every cloud deploy: re-sync Mallo's tools with Median, check the route stays closed to everyone else, and check
   the help site's sign-in route sends a visitor nobody signed in to the browser sign-in page.
   MEDIAN_KEY=… bun scripts/median-check.ts [https://cloud.trypowermove.com/v1/median]
   (the key is the Worker's MEDIAN_KEY secret; keep it out of shell history and logs). Exits non-zero on any miss. */
const url = process.argv[2] ?? 'https://cloud.trypowermove.com/v1/median';
const key = process.env.MEDIAN_KEY;
if (!key) throw new Error('MEDIAN_KEY is not set');
const TOOLS = ['accountStatus', 'signOutEverywhere', 'billingHistory', 'billingPortalLink', 'startCheckout', 'resumeSubscription',
  'cancelSubscription', 'refundInvoice', 'aeroUsage', 'grantCredits', 'unblockAero', 'myExtensions', 'latestVersion', 'adjustExtraUsage', 'resumeExtraUsage', 'keepFootageLonger'];
const failures: string[] = [];
const check = (ok: boolean, what: string) => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`); if (!ok) failures.push(what); };

for (const [what, init] of [
  ['anonymous GET', {}],
  ['anonymous POST', { method: 'POST', body: '{"tool":"accountStatus"}' }],
  ['wrong key GET', { headers: { authorization: 'Bearer median_key_wrong' } }],
] as const) {
  const r = await fetch(url, init as RequestInit);
  const text = await r.text();
  check(r.status === 401, `${what}: 401 (${r.status})`);
  check(!TOOLS.some(name => text.includes(name)), `${what}: no tool names`);
  check(r.headers.get('cache-control')?.includes('no-store') ?? false, `${what}: Cache-Control no-store`);
}
const r = await fetch(url, { headers: { authorization: `Bearer ${key}` } });
const body = await r.json().catch(() => null) as { connected?: boolean; tools?: number } | null;
check(r.status === 200 && body?.connected === true, `bearer GET connects (${r.status})`);
check(body?.tools === TOOLS.length, `manifest has ${TOOLS.length} tools (${body?.tools})`);
check(r.headers.get('cache-control')?.includes('no-store') ?? false, 'bearer GET: Cache-Control no-store');
const origin = new URL(url).origin;
const site = await fetch(`${origin}/v1/support/site?median_request=median-check`, { redirect: 'manual' });
check(site.status === 302 && new URL(site.headers.get('location') ?? '/', origin).pathname === '/v1/support/sign-in', `site sign-in, signed out: the sign-in page (${site.status})`);
const signIn = Bun.spawnSync(['median', 'site', 'sign-in', 'get', '--json']);
const method = signIn.exitCode === 0 ? JSON.parse(signIn.stdout.toString()) as { method?: string; appUrl?: string } : null;
check(method?.method === 'app' && method.appUrl === `${origin}/v1/support/site`, `Median site signs in with this app (${method?.method} ${method?.appUrl})`);
if (failures.length) process.exit(1);

export {};
