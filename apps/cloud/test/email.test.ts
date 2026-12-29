/* Mail through Loops (email.ts), against its API as documented (loops.ts). */
import { expect, spyOn, test } from 'bun:test';
import { createApp } from '../src/app';
import { deliver, otpEmail } from '../src/email';
import { deployProblems } from '../scripts/deploy-check';
import { publishTemplates, TEMPLATES } from '../scripts/loops-templates';
import { mailCheck } from '../scripts/mail-check';
import { withData } from './db';
import { makeEnv } from './env';
import { loopsAccount, loopsOf, mailSettings } from './loops';

const setup = () => { const env = mailSettings() as unknown as CloudflareBindings; return { env, loops: loopsOf(env) }; };
/** What was logged while `run` ran. */
async function logged<T>(run: () => Promise<T>): Promise<[T, string]> {
  const lines: unknown[][] = [], spies = (['log', 'warn', 'error'] as const).map((level) => spyOn(console, level).mockImplementation((...line) => { lines.push(line); }));
  try { return [await run(), JSON.stringify(lines)]; } finally { for (const spy of spies) spy.mockRestore(); }
}

test('a code is all in its mail, and nobody lands on the newsletter list', async () => {
  const { env, loops } = setup();
  for (const code of ['123456', '654321']) expect(await deliver(env, 'mara@example.com', otpEmail(code))).toBe(true);
  const [one, two] = loops.outbox;
  expect(one).toMatchObject({ to: 'mara@example.com', from: 'Powermove <sign-in@mail.trypowermove.com>', subject: 'Your Powermove sign-in code', preview: 'Your code is 123456. It expires in 5 minutes.' });
  for (const line of ['Your sign-in code', '123456', 'It expires in 5 minutes.', 'Powermove · trypowermove.com']) expect(one!.text).toContain(line);
  // The whole of what Loops is sent: no contact is made of it.
  expect(Object.keys(one!.body)).toEqual(['email', 'transactionalId', 'dataVariables']);
  expect(two!.text).toContain('654321');
  expect(loops.audience.size).toBe(0);
});

for (const [what, first] of [['too many a second', { status: 429 }], ['a fault of theirs', { status: 503 }], ['a fault after it was taken', { status: 502, taken: true }]] as const) {
  test(`${what} is tried once more, and the code arrives`, async () => {
    const { env, loops } = setup();
    loops.next.push(first);
    expect(await deliver(env, 'mara@example.com', otpEmail('123456'))).toBe(true);
    expect(loops.tries).toHaveLength(2);
    // Loops uses a key up on a try that failed: with one, the second would be answered as if the mail were out.
    expect(loops.tries).toEqual(['', '']);
    // Out already, for all its error: the same code twice, and never none.
    expect(loops.outbox.map(({ text }) => text.includes('123456'))).toEqual('taken' in first ? [true, true] : [true]);
  });
}

test('no answer in time is tried once more', async () => {
  const { env, loops } = setup(), real = AbortSignal.timeout, soon = spyOn(AbortSignal, 'timeout').mockImplementation(() => real.call(AbortSignal, 300));
  try {
    loops.next.push({ status: 'silence', taken: true });
    expect(await deliver(env, 'mara@example.com', otpEmail('123456'))).toBe(true);
    expect([soon.mock.calls, loops.tries.length, loops.outbox.length]).toEqual([[[8_000], [8_000]], 2, 2]);
  } finally { soon.mockRestore(); }
});

test('what isn’t sent is said to be, and no log names the person or the code', async () => {
  const { env, loops } = setup();
  loops.next.push({ status: 500 }, { status: 500 });
  expect(await logged(() => deliver(env, 'mara@example.com', otpEmail('123456')))).toEqual([false, '[["email send failed",500]]']);
  expect(loops.tries).toHaveLength(2);
  // Nothing a second try would change.
  for (const status of [400, 401, 404]) {
    loops.next.push({ status }); loops.tries.length = 0;
    expect(await logged(() => deliver(env, 'mara@example.com', otpEmail('123456')))).toEqual([false, `[["email send failed",${status}]]`]);
    expect(loops.tries).toHaveLength(1);
  }
  // Not set up, or the key would go somewhere that isn't Loops.
  loops.tries.length = 0;
  for (const change of [{ LOOPS_API_KEY: undefined }, { LOOPS_CODE_TEMPLATE: '' }, { LOOPS_API_BASE: 'https://example.com' }]) {
    expect(await logged(() => deliver({ ...env, ...change } as CloudflareBindings, 'mara@example.com', otpEmail('123456')))).toEqual([false, '[["email delivery unavailable"]]']);
  }
  expect([loops.tries, loops.outbox]).toEqual([[], []]);
});

test('the template is made once and updated after, under the id it had', async () => {
  const { key, loops } = loopsAccount(), base = `${loops.url}/api/v1`;
  // Others in the account, enough for a second page.
  for (let n = 0; n < 60; n++) loops.publish(`Other ${n}`, '<Paragraph>Hi</Paragraph>');
  const others = structuredClone(loops.templates), made = await publishTemplates(key, base);
  expect(made.map(({ env, made }) => [env, made])).toEqual([['LOOPS_CODE_TEMPLATE', true]]);
  const env = { LOOPS_API_KEY: key, LOOPS_API_BASE: loops.url, LOOPS_CODE_TEMPLATE: made[0]!.id } as unknown as CloudflareBindings;
  expect(await deliver(env, 'mara@example.com', otpEmail('123456'))).toBe(true);
  expect(loops.outbox).toMatchObject([{ subject: 'Your Powermove sign-in code', from: 'Powermove <sign-in@mail.trypowermove.com>', replyTo: 'hello@iterative.computer' }]);
  expect(await publishTemplates(key, base)).toEqual(made.map((one) => ({ ...one, made: false })));
  expect(loops.templates.slice(0, 60)).toEqual(others);
  expect(loops.templates).toHaveLength(61);
  // Two of one name: which of them the Worker uses is not for the script to guess.
  loops.publish(TEMPLATES[0].name, '<Paragraph>Hi</Paragraph>');
  await expect(publishTemplates(key, base)).rejects.toThrow('2 templates called');
});

test('a template Loops would change on the way in is not published', async () => {
  const { key, loops } = loopsAccount(), file = spyOn(Bun, 'file').mockImplementation((() => new Blob(['<Paragraph colour="red">{data.preview}</Paragraph>'])) as unknown as typeof Bun.file);
  try { await expect(publishTemplates(key, `${loops.url}/api/v1`)).rejects.toThrow('unknown_attr'); } finally { file.mockRestore(); }
  expect(loops.templates.map(({ published }) => published)).toEqual([null]);
});

test('a deploy waits for every setting production needs', () => {
  const vars = { TURNSTILE_SITE_KEY: 'x', STRIPE_PRICE_AEROLITE: 'x', LOOPS_CODE_TEMPLATE: 'x' }, secrets = ['BETTER_AUTH_SECRET', 'TURNSTILE_SECRET_KEY', 'STRIPE_SECRET_KEY', 'STRIPE_WEBHOOK_SECRET', 'LOOPS_API_KEY'];
  expect(deployProblems(vars, secrets)).toEqual([]);
  expect(deployProblems({ ...vars, LOOPS_CODE_TEMPLATE: '' }, secrets.slice(0, -1))).toEqual(['LOOPS_API_KEY missing', 'LOOPS_CODE_TEMPLATE missing']);
  expect(deployProblems(vars, [...secrets, 'DEV_LOG_OTP'])).toEqual(['DEV_LOG_OTP set']);
});

test('a real code is tried on the version nobody else uses, through the browser check, and only on that one', () => withData(async (data) => {
  const version = 'dc8dcd28-271b-4367-9840-6c244f84cb40', env = { ...makeEnv(data), VERSION: { id: version }, TURNSTILE_SITE_KEY: 'real-site-key', TURNSTILE_SECRET_KEY: 'real-secret-key' } as unknown as CloudflareBindings;
  const app = createApp({ data: () => data }), named: (string | null)[] = [];
  const server = Bun.serve({ port: 0, hostname: '127.0.0.1', fetch: (request) => { named.push(request.headers.get('Cloudflare-Workers-Version-Overrides')); return app.fetch(request, env); } });
  const origin = `http://127.0.0.1:${server.port}`, said: string[] = [], real = globalThis.fetch;
  const cloudflare = spyOn(globalThis, 'fetch').mockImplementation((async (input: RequestInfo | URL, init?: RequestInit) => {
    if (!String(input).startsWith('https://challenges.cloudflare.com/')) return real(input, init);
    const ticket = said[0]!.split('ticket=')[1]!, cdata = Buffer.from(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(ticket))).toString('base64url');
    return Response.json({ success: true, hostname: 'cloud.trypowermove.com', action: 'email_send', cdata });
  }) as typeof fetch);
  const io = {
    say: (line: string) => { said.push(line); const ticket = line.split('ticket=')[1]; if (ticket) void app.request('/v1/human/verify', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ ticket, token: 'passed' }) }, env); },
    ask: () => loopsOf(env).outbox[0]!.text.match(/\b\d{6}\b/)![0],
  };
  try {
    await mailCheck(origin, version, 'ours@example.com', io);
    expect(said.at(-1)).toBe('Signed in with it, and out again.');
    expect(new Set(named)).toEqual(new Set([`powermove-cloud="${version}"`]));
    // Cloudflare passes a request on to whatever version it has: nothing is sent, and it says so.
    await expect(mailCheck(origin, 'another', 'ours@example.com', io)).rejects.toThrow(`Version ${version} answered`);
    expect(loopsOf(env).outbox).toHaveLength(1);
  } finally { cloudflare.mockRestore(); await server.stop(true); }
}));
