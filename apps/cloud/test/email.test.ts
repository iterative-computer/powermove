/* Mail through Loops (email.ts), against its API as documented (loops.ts). */
import { expect, spyOn, test } from 'bun:test';
import { createApp } from '../src/app';
import { footageEndingEmail, inviteEmail, macCodeEmail, messageEmail, deliver, otpEmail, projectGoneEmail } from '../src/email';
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
  expect(await deliver(env, 'mara@example.com', otpEmail('123456'))).toBe(true);
  expect(await deliver(env, 'mara@example.com', macCodeEmail('654321', 'Studio Mac', '3 days'))).toBe(true);
  const [code, mac] = loops.outbox;
  expect(code).toMatchObject({ to: 'mara@example.com', from: 'Powermove <sign-in@mail.trypowermove.com>', subject: 'Your Powermove sign-in code', preview: 'Your code is 123456. It expires in 5 minutes.' });
  for (const line of ['Your sign-in code', '123456', 'It expires in 5 minutes.', 'Powermove · trypowermove.com']) expect(code!.text).toContain(line);
  for (const line of ['Your approval code', '654321', '“Studio Mac”. 3 days later, that computer can approve', 'never give it to anyone']) expect(mac!.text).toContain(line);
  // The whole of what Loops is sent: no contact is made of it.
  expect(Object.keys(code!.body)).toEqual(['email', 'transactionalId', 'dataVariables']);
  expect(loops.audience.size).toBe(0);
});

test('a message has every line, and a button only when it has one', async () => {
  const { env, loops } = setup();
  await deliver(env, 'mara@example.com', messageEmail('News', ['One.', 'Two.', 'Three.'], { label: 'Open Powermove', url: 'https://cloud.trypowermove.com/v2/invites/open' }));
  await deliver(env, 'mara@example.com', projectGoneEmail('Film'));
  expect(loops.outbox.map(({ subject, preview }) => [subject, preview])).toEqual([['News', 'One.'], ['A project shared with you is gone', loops.outbox[1]!.preview]]);
  expect(loops.outbox[0]!.text).toMatch(/^News\s+One\.\s+Two\.\s+Three\.\s+Open Powermove: https:\/\/cloud\.trypowermove\.com\/v2\/invites\/open\s+Powermove · /);
  expect(loops.outbox[0]!.html).toContain('<a href="https://cloud.trypowermove.com/v2/invites/open">Open Powermove</a>');
  expect(loops.outbox[1]!.html).not.toContain('<a');
});

test('a name is only ever a name: never markup, a link or another variable, in the subject too', async () => {
  const { env, loops } = setup();
  for (const name of ['<a href="https://evil.example">Hi</a>', '{data.buttonUrl}{data.lines}', '{{x}} {DATA_VARIABLE:x}', '&lt;b&gt; evil&#46;example &#123;data.subject&#125;', 'https://evil.example/a@b', 'evil.example', '"/><Button href="https://evil.example">', 'a\u202eb\r\nBcc: x@evil.example', '</Paragraph>']) {
    loops.outbox.length = 0;
    const from = { name, email: 'jude@example.com' };
    for (const mail of [inviteEmail(from, { project: name }, 'https://cloud.trypowermove.com/open'), inviteEmail(from, { workspace: name }, 'https://cloud.trypowermove.com/open'), projectGoneEmail(name), macCodeEmail('123456', name, null),
      footageEndingEmail(name, { why: 'plan', on: new Date(), bytes: 1e9, owner: true })]) expect(await deliver(env, 'mara@example.com', mail)).toBe(true);
    for (const { subject, preview, html, text } of loops.outbox) {
      // The only markup is the template's own, and the only link ours.
      expect(html.replace(/<\/?div>|<a href="https:\/\/cloud\.trypowermove\.com\/open">Open Powermove<\/a>/g, '')).not.toMatch(/[<>{}]|&#?\w+;/);
      for (const words of [subject, preview, text]) {
        expect(words).not.toMatch(/evil[.]example|https:\/\/evil|[<>{}]/);
        expect(words.replace(/\n/g, '')).not.toMatch(/(?!\u2060)\p{C}/u);
      }
    }
    expect(loops.outbox).toHaveLength(5);
  }
});

test('an ordinary name reads as it was typed', async () => {
  const { env, loops } = setup();
  await deliver(env, 'mara@example.com', footageEndingEmail('Tom & Mara’s “Film” #2', { why: 'extra', on: new Date('2026-12-30T00:00:00Z'), bytes: null, owner: false }));
  expect(loops.outbox[0]!.subject.replaceAll('\u2060', '')).toBe('Footage in “Tom & Mara’s “Film” #2” leaves the cloud on December 30');
});

test('when only review videos go, the reminder says nothing of footage that goes', async () => {
  const { env, loops } = setup();
  for (const owner of [true, false]) await deliver(env, 'mara@example.com', footageEndingEmail('Studio', { why: 'plan', sent: 'only', on: new Date('2026-12-30T00:00:00Z'), bytes: owner ? 96e6 : null, owner }));
  const [own, other] = loops.outbox.map(({ subject, text }) => ({ subject, text: text.replaceAll('\u2060', '') }));
  expect(own!.subject.replaceAll('\u2060', '')).toBe('Review videos in “Studio” leave the cloud on December 30');
  expect(own!.text).toContain('take the videos (96 MB) out of the cloud. Comments stay.');
  expect(own!.text).toContain('To keep them in the cloud');
  expect(other!.text).toContain('take the videos out of the cloud.');
  expect(other!.text).toContain('by paying for them in Settings');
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
  expect(await logged(() => deliver(env, 'mara@example.com', otpEmail('123456')))).toEqual([false, '[["email send failed","code",500]]']);
  expect(loops.tries).toHaveLength(2);
  // Nothing a second try would change.
  for (const status of [400, 401, 404]) {
    loops.next.push({ status }); loops.tries.length = 0;
    expect(await logged(() => deliver(env, 'mara@example.com', projectGoneEmail('Film')))).toEqual([false, `[["email send failed","message",${status}]]`]);
    expect(loops.tries).toHaveLength(1);
  }
  // Not set up, or the key would go somewhere that isn't Loops.
  loops.tries.length = 0;
  for (const change of [{ LOOPS_API_KEY: undefined }, { LOOPS_CODE_TEMPLATE: '' }, { LOOPS_API_BASE: 'https://example.com' }]) {
    expect(await logged(() => deliver({ ...env, ...change } as CloudflareBindings, 'mara@example.com', otpEmail('123456')))).toEqual([false, '[["email delivery unavailable"]]']);
  }
  expect([loops.tries, loops.outbox]).toEqual([[], []]);
});

test('the templates are made once and updated after, under the ids they had', async () => {
  const { key, loops } = loopsAccount(), base = `${loops.url}/api/v1`;
  // Others in the account, enough for a second page.
  for (let n = 0; n < 60; n++) loops.publish(`Other ${n}`, '<Paragraph>Hi</Paragraph>');
  const others = structuredClone(loops.templates), made = await publishTemplates(key, base);
  expect(made.map(({ env, made }) => [env, made])).toEqual([['LOOPS_CODE_TEMPLATE', true], ['LOOPS_MESSAGE_TEMPLATE', true]]);
  const [code, message] = made.map(({ id }) => id), env = { LOOPS_API_KEY: key, LOOPS_API_BASE: loops.url, LOOPS_CODE_TEMPLATE: code, LOOPS_MESSAGE_TEMPLATE: message } as unknown as CloudflareBindings;
  expect(await deliver(env, 'mara@example.com', otpEmail('123456'))).toBe(true);
  expect(await deliver(env, 'mara@example.com', projectGoneEmail('Film'))).toBe(true);
  expect(loops.outbox.map(({ subject, from, replyTo }) => [subject, from, replyTo])).toEqual([['Your Powermove sign-in code', 'Powermove <sign-in@mail.trypowermove.com>', 'hello@iterative.computer'], ['A project shared with you is gone', 'Powermove <sign-in@mail.trypowermove.com>', 'hello@iterative.computer']]);
  expect(await publishTemplates(key, base)).toEqual(made.map((one) => ({ ...one, made: false })));
  expect(loops.templates.slice(0, 60)).toEqual(others);
  expect(loops.templates).toHaveLength(62);
  // Staging has its own, so trying one out there changes nobody else's mail.
  const staging = await publishTemplates(key, base, 'Powermove Staging');
  expect(staging.map(({ id, made }) => [made, [code, message].includes(id)])).toEqual([[true, false], [true, false]]);
  expect(loops.templates.slice(-2).map(({ name, published }) => [name, published!.fromName])).toEqual([['Powermove Staging: a code', 'Powermove Staging'], ['Powermove Staging: a message', 'Powermove Staging']]);
  // Two of one name: which of them the Worker uses is not for the script to guess.
  loops.publish(TEMPLATES[0].name, '<Paragraph>Hi</Paragraph>');
  await expect(publishTemplates(key, base)).rejects.toThrow('2 templates called');
});

test('a template Loops would change on the way in is not published', async () => {
  const { key, loops } = loopsAccount(), real = Bun.file, file = spyOn(Bun, 'file').mockImplementation(((path: URL) => String(path).endsWith('message.lmx') ? new Blob(['<Paragraph colour="red">{data.preview}</Paragraph>']) : real(path)) as typeof Bun.file);
  try { await expect(publishTemplates(key, `${loops.url}/api/v1`)).rejects.toThrow('unknown_attr'); } finally { file.mockRestore(); }
  expect(loops.templates.map(({ published }) => published)).toEqual([null, null]);
});

test('a deploy waits for every setting production needs', () => {
  const vars = { TURNSTILE_SITE_KEY: 'x', STRIPE_PRICE_AEROLITE: 'x', LOOPS_CODE_TEMPLATE: 'x', LOOPS_MESSAGE_TEMPLATE: 'x' }, secrets = ['BETTER_AUTH_SECRET', 'TURNSTILE_SECRET_KEY', 'STRIPE_SECRET_KEY', 'STRIPE_WEBHOOK_SECRET', 'LOOPS_API_KEY'];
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
