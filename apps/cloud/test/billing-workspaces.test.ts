import { expect, test } from 'bun:test';
import { withData } from './db';
import { billing, periodOf, stack, subscribe } from './billing-helpers';
import { creditLedger } from '../src/db/schema';
import { CREDIT_NANO_USD } from './pricing';

test('what is not AI is paid from the same credits, and is neither AI in the breakdown nor in AI\'s own limits', () => withData(async (data) => {
  const s = await stack(data);
  try {
    await subscribe(s);
    const period = await periodOf(data, s.user.id);
    const used = (id: string, credits: number, row: Partial<typeof creditLedger.$inferInsert>) => ({ userId: s.user.id, kind: 'spend' as const, idempotencyKey: id, credits: 0, costNanoUsd: credits * CREDIT_NANO_USD, ...period, ...row });
    await data.db.insert(creditLedger).values([
      used('a', 10, { usage: 'inference', model: 'openai/gpt-6-luna' }), used('b', 5, { usage: 'transcription', model: 'transcribe/scribe-v3' }),
      used('c', 20, { usage: 'storage' }), used('d', 40, { usage: 'render' }),
      ...[1, 2, 3].map(i => used(`e${i}`, 0, { kind: 'hold', usage: 'render', holdNanoUsd: 1e6, holdExpiresAt: new Date(Date.now() + 60_000) })),
    ]);
    const state = await billing(s);
    expect(state.credits.used).toBe(75);
    expect(state.usage).toEqual({ inference: 10, transcription: 5 });
    // Three renders under way are not three requests under way, and what storage and render cost is no AI spend.
    const env = { ...s.env, AERO_GLOBAL_DAILY_USD: String((15 * CREDIT_NANO_USD) / 1e9 + 0.05) } as CloudflareBindings;
    s.calls.env = () => env;
    const r = await s.request('/v2/aero/chat/completions', { json: { model: 'openai/gpt-6-luna', max_tokens: 100, stream: true, messages: [{ role: 'user', content: 'hi' }] } });
    expect(r.status).toBe(200);
    await r.text();
  } finally { await s.stop(); }
}));
