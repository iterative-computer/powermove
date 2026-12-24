/* Metering one transcription on the same ledger, and the same credits, as Aero: hold, then settle.

   Cost is the audio's length at ElevenLabs Scribe's list price, $0.20 an hour, billed per second and rounded up
   (40 credits an hour at 1 credit = $0.005). Before the audio goes to the provider the cost of the most it may be
   billed for is held (the length its FLAC STREAMINFO declares plus the slack its measured length is allowed,
   transcribe/flac.ts), plan credits first and the rest from extra usage, under the workspace's lock; a balance that
   can't cover it is refused (402). After the provider answers, the hold becomes the spend:
   - a transcript: the cost of the audio's length, the longest of what it declared, what its frames measured (those
     in another form than it declares only when its own fall short) and where its last word ended, never more than
     the hold;
   - a definitive refusal (a 4xx before any work, per its API): nothing;
   - anything else (a 5xx, a cut connection, an upload stopped for carrying more audio than its hold covers): the
     same length as far as it is known, marked estimated. A hold that never settles (a Worker that died) is swept
     into a spend of the whole hold after HOLD_TTL_MS (billing/ledger.ts). */
import { and, eq, inArray, sql } from 'drizzle-orm';
import type { Data } from '../db/client';
import { aeroBlocks, creditLedger } from '../db/schema';
import { available, exhausted, lockBalance, repayExtra, spendingPeriod, currentSubscription } from '../billing/ledger';
import { HOLD_TTL_MS } from '../aero/meter';
import { V2Error } from '../v2-error';

/** The ledger's model for transcription rows. Its `input_tokens` column holds the billed audio seconds. */
export const TRANSCRIBE_MODEL = 'transcribe/scribe-v3';
/** Every transcription row's model starts with this (Aero's in-flight limit leaves them out). */
export const TRANSCRIBE_PREFIX = 'transcribe/';
/** Scribe's list price: $0.20 per hour of audio, in nano-USD. */
export const NANO_USD_PER_HOUR = 200_000_000;
/** Transcriptions one account may have in flight (separate from Aero's calls). */
export const MAX_TRANSCRIBING = 3;

/** Whole seconds billed for `seconds` of audio (rounded up). */
export const billedSeconds = (seconds: number) => Math.max(1, Math.ceil(seconds - 1e-9));
/** What `seconds` of audio cost, in nano-USD (whole seconds, the last nano-USD rounded up). */
export const costNano = (seconds: number) => Math.ceil(billedSeconds(seconds) * NANO_USD_PER_HOUR / 3600);

export interface Hold { key: string; holdNano: number; seconds: number; /** One credit in nano-USD. */ unit: number }

/** Why a workspace with no spending period can't transcribe: its payment failed, or it has no plan. */
async function planRefusal(data: Data, workspaceId: string): Promise<'payment_failed' | 'plan_required'> {
  const sub = await currentSubscription(data.db, workspaceId);
  return sub?.status === 'past_due' || sub?.status === 'unpaid' ? 'payment_failed' : 'plan_required';
}

/** Holds the cost of `seconds` of audio for the request `key`. 402 without a plan or the credits, 409 for a request
    id already used, 429 with too many running, 503 past the global daily ceiling. */
export async function reserve(data: Data, options: { workspaceId: string; userId: string; key: string; seconds: number; unit: number; globalDailyNano: number; priceVersion?: string }): Promise<Hold> {
  const { workspaceId, userId, key, seconds } = options;
  const hold = costNano(seconds);
  const refusal = await data.tx(async (tx) => {
    await lockBalance(tx, workspaceId);
    const now = await spendingPeriod(tx, workspaceId);
    if (!now) return null;
    const [blocked] = await tx.select({ userId: aeroBlocks.userId }).from(aeroBlocks).where(eq(aeroBlocks.userId, userId)).limit(1);
    if (blocked) throw new V2Error(403, 'account_review');
    const [{ running }] = await tx.select({ running: sql<number>`count(*)::int` }).from(creditLedger)
      .where(and(eq(creditLedger.userId, userId), eq(creditLedger.kind, 'hold'), sql`${creditLedger.model} like ${`${TRANSCRIBE_PREFIX}%`}`, sql`${creditLedger.holdExpiresAt} > clock_timestamp()`)) as [{ running: number }];
    if (running >= MAX_TRANSCRIBING) throw new V2Error(429, 'too_many_calls', 5);
    await repayExtra(tx, workspaceId, now.period, options.unit);
    const pools = await available(tx, workspaceId, now.period, options.unit);
    if (pools.planNano + pools.extraNano < hold) throw new V2Error(402, exhausted(pools));
    const fromExtra = Math.max(0, hold - pools.planNano);
    await tx.execute(sql`select pg_advisory_xact_lock(hashtext('aero-global-daily'))`);
    const [{ today }] = await tx.select({ today: sql<string>`coalesce(sum(case when ${creditLedger.kind} = 'spend' then ${creditLedger.costNanoUsd} else ${creditLedger.holdNanoUsd} end), 0)` }).from(creditLedger)
      .where(and(inArray(creditLedger.kind, ['spend', 'hold']), sql`${creditLedger.createdAt} >= date_trunc('day', clock_timestamp() at time zone 'UTC') at time zone 'UTC'`)) as [{ today: string }];
    if (Number(today) + hold > options.globalDailyNano) {
      console.error('transcribe global daily ceiling reached', Number(today), hold, options.globalDailyNano);
      throw new V2Error(503, 'capacity_exhausted', 3600);
    }
    const claimed = await tx.insert(creditLedger).values({
      workspaceId, userId, kind: 'hold', usage: 'transcription', idempotencyKey: key, credits: 0, subscriptionId: now.subscriptionId,
      periodStart: now.period.start, periodEnd: now.period.end, model: TRANSCRIBE_MODEL, holdNanoUsd: hold, extraNanoUsd: fromExtra,
      inputTokens: billedSeconds(seconds), holdExpiresAt: sql`clock_timestamp() + ${`${HOLD_TTL_MS} milliseconds`}::interval`,
      priceVersion: options.priceVersion ?? null,
    }).onConflictDoNothing({ target: creditLedger.idempotencyKey }).returning({ id: creditLedger.id });
    if (claimed.length === 0) throw new V2Error(409, 'duplicate_request');
    return 'held' as const;
  });
  if (!refusal) throw new V2Error(402, await planRefusal(data, workspaceId));
  return { key, holdNano: hold, seconds, unit: options.unit };
}

export type Outcome = 'transcribed' | 'refused' | 'uncertain';

/** The hold becomes its spend (once: a settled row stays as it is): nothing for a refusal, else the cost of
    `seconds` of audio, never more than the hold; plan credits first, then plan credits free again repay extra usage
    of the period. Retried; throws when the database stays down (the sweep bills the hold). */
export async function settle(data: Data, hold: Hold, outcome: Outcome, seconds: number): Promise<boolean> {
  const nano = outcome === 'refused' ? 0 : Math.min(hold.holdNano, costNano(seconds));
  let lastError: unknown;
  for (let attempt = 0; attempt < 4; attempt++) {
    try {
      const updated = await data.db.update(creditLedger).set({
        kind: 'spend', costNanoUsd: nano, estimated: outcome === 'uncertain', usageSource: outcome === 'transcribed' ? 'reported' : outcome === 'refused' ? 'none' : 'hold',
        extraNanoUsd: sql`greatest(0, ${nano}::bigint - (${creditLedger.holdNanoUsd} - ${creditLedger.extraNanoUsd}))`,
        inputTokens: outcome === 'refused' ? 0 : billedSeconds(seconds),
      }).where(and(eq(creditLedger.idempotencyKey, hold.key), eq(creditLedger.kind, 'hold')))
        .returning({ workspaceId: creditLedger.workspaceId, start: creditLedger.periodStart, end: creditLedger.periodEnd });
      if (updated.length === 0) return false;
      const [row] = updated;
      if (row!.start && row!.end) {
        const period = { start: row!.start, end: row!.end }, workspaceId = row!.workspaceId!;
        await data.tx(async (tx) => { await lockBalance(tx, workspaceId); await repayExtra(tx, workspaceId, period, hold.unit); })
          .catch(error => console.error('transcribe repay extra usage deferred', hold.key, (error as Error)?.name));
      }
      return true;
    } catch (error) {
      lastError = error;
      await new Promise(resolve => setTimeout(resolve, 100 * 2 ** attempt));
    }
  }
  throw lastError;
}
