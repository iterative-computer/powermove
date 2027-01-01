import { expect, test, spyOn } from 'bun:test';
import { consume, RULES } from '../src/abuse';
import { createApp } from '../src/app';
import { withData } from './db';
import { makeEnv } from './env';
import { loopsOf } from './loops';
import { files, publisher, publishRequest, uploadTree } from './publish-fixture';
import { eq } from 'drizzle-orm';
import { abuseCounters } from '../src/db/schema';

const post = (body: unknown, clearance?: string) => ({ method: 'POST', headers: { 'Content-Type': 'application/json', ...(clearance ? { 'X-Powermove-Human': clearance } : {}) }, body: JSON.stringify(body) });
/** Answers for Cloudflare's check; anything else goes where it would. */
const siteverify = (answer: () => Response) => {
  const real = globalThis.fetch;
  return spyOn(globalThis, 'fetch').mockImplementation((async (input: RequestInfo | URL, init?: RequestInit) => String(input).startsWith('https://challenges.cloudflare.com/') ? answer() : real(input, init)) as typeof fetch);
};
const configure = (env: CloudflareBindings) => { env.TURNSTILE_SITE_KEY = 'real-site-key'; env.TURNSTILE_SECRET_KEY = 'real-secret-key'; };
const digest = async (ticket: string) => Buffer.from(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(ticket))).toString('base64url');

test('email clearance is verified, bound to identity/action, expires, and never exposes email to widget', () => withData(async data => {
  const env = makeEnv(data); configure(env);
  const app = createApp({ data: () => data });
  const request = (email: string, clearance?: string) => app.request('/v1/auth/email/send', post({ email }, clearance), env);
  const required = await request('alice@example.com');
  expect(required.status).toBe(403);
  const challenge = await required.json() as any;
  expect(loopsOf(env).outbox).toHaveLength(0);
  const page = await app.request(`/v1/human?ticket=${challenge.ticket}`, {}, env);
  const html = await page.text();
  expect(html).not.toContain('alice@example.com');
  expect(html).not.toContain('real-secret-key');
  expect(html).toContain("appearance:'interaction-only'");
  expect(page.headers.get('content-security-policy')).toContain("frame-ancestors 'none'");
  const expected = { success: true, hostname: 'cloud.trypowermove.com', action: 'email_send', cdata: await digest(challenge.ticket) };
  const verify = siteverify(() => Response.json(expected));
  try {
    const solved = await app.request('/v1/human/verify', post({ ticket: challenge.ticket, token: 'test-token' }), env);
    expect(solved.status).toBe(200);
    const receipt = await app.request('/v1/human/result', post({ ticket: challenge.ticket }), env);
    const { clearance } = await receipt.json() as any;
    expect((await app.request('/v1/human/result', post({ ticket: challenge.ticket }), env)).status).toBe(204);
    expect((await request('alice@example.com', clearance)).status).toBe(200);
    expect((await request('bob@example.com', clearance)).status).toBe(403);
    expect((await request('alice@example.com', `${clearance}tampered`)).status).toBe(403);
    expect((await request('alice@example.com', challenge.ticket)).status).toBe(403);
    const date = spyOn(Date, 'now').mockReturnValue(Date.now() + 31 * 86_400_000);
    try { expect((await request('alice@example.com', clearance)).status).toBe(403); } finally { date.mockRestore(); }
    for (const result of [{ ...expected, success: false }, { ...expected, hostname: 'evil.test' }, { ...expected, action: 'first_publish' }, { ...expected, cdata: 'wrong' }]) {
      verify.mockResolvedValueOnce(Response.json(result));
      expect((await app.request('/v1/human/verify', post({ ticket: challenge.ticket, token: 'test-token' }), env)).status).toBe(400);
    }
  } finally { verify.mockRestore(); }
}));

test('the check\'s page answers a person in every case: a page that says what to do, and fetches only from Cloudflare', () => withData(async data => {
  const env = makeEnv(data); configure(env);
  const app = createApp({ data: () => data });
  const { ticket } = await (await app.request('/v1/auth/email/send', post({ email: 'alice@example.com' }), env)).json() as { ticket: string };
  const visit = async (query: string) => { const response = await app.request(`/v1/human${query}`, {}, env); return { response, html: await response.text() }; };
  const works = await visit(`?ticket=${ticket}`);
  expect(works.response.status).toBe(200);
  expect(works.html).toContain('aria-label="Powermove"');
  expect(works.html).toContain('<noscript>');
  // Its script parses, and the ticket's remaining life goes along so the page can say when it is over.
  const script = works.html.match(/<script nonce="[^"]+">([\s\S]*?)<\/script>/)![1]!;
  expect(() => new Function(script)).not.toThrow();
  expect(Number(script.match(/"left":(\d+)/)![1])).toBeWithin(1, 5 * 60_000 + 1);
  const date = spyOn(Date, 'now').mockReturnValue(Date.now() + 6 * 60_000);
  let late; try { late = await visit(`?ticket=${ticket}`); } finally { date.mockRestore(); }
  for (const { response, html } of [late, await visit('?ticket=junk'), await visit('')]) {
    expect(response.status).toBe(400);
    expect(html).toContain('This page has expired');
    expect(html).not.toContain('<script');
  }
  delete env.TURNSTILE_SECRET_KEY;
  const down = await visit(`?ticket=${ticket}`);
  expect(down.response.status).toBe(500);
  expect(down.html).toContain('Verification is unavailable');
  for (const { response, html } of [works, late, down]) {
    expect(response.headers.get('cache-control')).toBe('no-store');
    expect(response.headers.get('referrer-policy')).toBe('no-referrer');
    const policy = response.headers.get('content-security-policy')!;
    expect(policy).toContain("default-src 'none'");
    expect([...new Set(policy.match(/https?:[^ ;]+/g))]).toEqual(['https://challenges.cloudflare.com']);
    expect((html.match(/(?:src|href)="(?!data:)[^"]+"/g) ?? [])).toEqual([]);
  }
}));

test('the help site\'s sign-in page binds its human check to the ticket, as the verifier requires', () => withData(async data => {
  const env = makeEnv(data); configure(env);
  const app = createApp({ data: () => data });
  const back = 'https://cloud.trypowermove.com/v1/support/site?median_request=req_check';
  const html = await (await app.request(`/v1/support/sign-in?return=${encodeURIComponent(back)}`, {}, env)).text();
  const script = html.match(/<script nonce="[^"]+">([\s\S]*?)<\/script>/)![1]!;
  // The page's own script, run against stand-ins: a document, a widget that passes at once, and this app as the network.
  const elements = new Map<string, any>();
  const document = { getElementById: (id: string) => elements.get(id) ?? elements.set(id, {
    value: '', dataset: {}, listeners: {} as Record<string, () => Promise<void>>, focus() {},
    addEventListener(type: string, listener: () => Promise<void>) { this.listeners[type] = listener; },
  }).get(id) };
  const rendered: Array<{ action?: string; cData?: string; callback: (token: string) => void }> = [];
  const turnstile = { render: (_target: string, options: (typeof rendered)[number]) => { rendered.push(options); queueMicrotask(() => options.callback('widget-token')); } };
  new Function('document', 'window', 'turnstile', 'fetch', script)(document, { turnstile }, turnstile, (path: string, init: RequestInit) => app.request(path, init, env));
  // Cloudflare's answer for the widget exactly as the page rendered it.
  const verify = siteverify(() => Response.json({ success: true, hostname: 'cloud.trypowermove.com', action: rendered.at(-1)!.action, cdata: rendered.at(-1)!.cData }));
  try {
    document.getElementById('email').value = 'mara@example.com';
    await document.getElementById('send').listeners.click();
  } finally { verify.mockRestore(); }
  expect(rendered).toHaveLength(1);
  expect(rendered[0]).toMatchObject({ action: 'email_send', cData: expect.stringMatching(/^[A-Za-z0-9_-]{43}$/) });
  expect(document.getElementById('status').textContent).toBe('We sent a code to mara@example.com.');
  expect(loopsOf(env).outbox.map(message => message.to)).toEqual(['mara@example.com']);
}));

test('asking for a check\'s result has a budget per caller, roomy enough for the app\'s polling', () => withData(async data => {
  const env = makeEnv(data); configure(env);
  const app = createApp({ data: () => data });
  const required = await app.request('/v1/auth/email/send', post({ email: 'alice@example.com' }), env);
  const { ticket } = await required.json() as { ticket: string };
  const ask = (ip: string, body: unknown) => app.request('/v1/human/result', { ...post(body), headers: { 'Content-Type': 'application/json', 'cf-connecting-ip': ip } }, env);
  const result = (ip: string) => ask(ip, { ticket });
  // A request without a ticket we signed is refused before anything is counted or read.
  for (const body of [{}, { ticket: 'junk' }, { ticket: `${ticket.split('.')[0]}.AAAA` }, 'junk']) expect((await ask('203.0.113.7', body)).status).toBe(400);
  expect(await data.db.select().from(abuseCounters).where(eq(abuseCounters.scope, 'human_result_ip'))).toEqual([]);
  // A check's page open for five minutes, polled every 1.5 seconds, fits several times over.
  expect(RULES.human_result_ip.limit).toBeGreaterThanOrEqual(3 * 200);
  for (let i = 1; i < RULES.human_result_ip.limit; i++) await consume(data.db, 'human_result_ip', '203.0.113.7');
  expect((await result('203.0.113.7')).status).toBe(204);
  const blocked = await result('203.0.113.7');
  expect(blocked.status).toBe(429);
  expect(blocked.headers.get('Retry-After')).toBeTruthy();
  expect((await result('203.0.113.8')).status).toBe(204);
}));

test('missing configuration fails closed when enabled; disabled development stays usable', () => withData(async data => {
  const env = makeEnv(data), app = createApp({ data: () => data });
  env.TURNSTILE_ENABLED = '1';
  expect((await app.request('/v1/auth/email/send', post({ email: 'test@example.com' }), env)).status).toBe(500);
  delete env.TURNSTILE_ENABLED;
  expect((await app.request('/v1/auth/email/send', post({ email: 'test@example.com' }), env)).status).toBe(200);
  env.TURNSTILE_SITE_KEY = '1x00000000000000000000AA'; env.TURNSTILE_SECRET_KEY = '1x0000000000000000000000000000000AA';
  expect((await app.request('/v1/auth/email/send', post({ email: 'test@example.com' }), env)).status).toBe(500);
}));

test('first publisher is gated; established publisher releases stay frictionless', () => withData(async data => {
  const env = makeEnv(data), actor = await publisher(data, env, 'alice');
  const built = await uploadTree(data, env, actor, files());
  configure(env);
  const gated = await publishRequest(data, env, actor, 'demo', built.commitSha);
  expect(gated.status).toBe(403);
  expect((await gated.json() as any).scope).toStartWith('first_publish:');
  expect((await env.TARS.list()).objects).toHaveLength(0);
  delete env.TURNSTILE_SITE_KEY; delete env.TURNSTILE_SECRET_KEY;
  expect((await publishRequest(data, env, actor, 'demo', built.commitSha)).status).toBe(201);
  configure(env);
  const next = await uploadTree(data, env, actor, files('demo', '1.0.1'), { parents: [built.commitSha] });
  expect((await publishRequest(data, env, actor, 'demo', next.commitSha, { version: '1.0.1' })).status).toBe(201);
}));
