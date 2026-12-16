/* Metering one image call on the credit ledger, from the same credits as Aero inference: hold, then settle.

   Before the provider is called, the most the call can cost (imagegen.ts's bounds at the AERO_PRICING image
   prices) is held under the account's lock, plan credits first and the rest from extra usage; a balance that can't
   cover it is refused (402). The hold is a ledger row keyed `image:<user>:<request id>`, so a request id is billed
   once, ever. Then the hold becomes the spend:
   - the provider reported its usage: its exact cost, never more than the hold (a report past it is charged at the
     hold, logged and reported: the bounds on reference images and thinking are assumptions, not the provider's);
   - a definitive refusal (a 4xx before any work, per the provider's API) or a content block, without usage: nothing;
   - anything else (a 5xx, a cut connection, the deadline, an object that died mid-call): the whole hold, marked
     estimated. A hold that never settles is swept into that spend after HOLD_TTL_MS (billing/ledger.ts). */
import { and, eq, inArray, sql } from 'drizzle-orm';
import type { Data } from '../db/client';
import { aeroBlocks, creditLedger } from '../db/schema';
import { available, currentSubscription, exhausted, lockBalance, repayExtra, spendingPeriod } from '../billing/ledger';
import type { ImageMetered, ImageModel } from './catalogue';
import { HOLD_TTL_MS } from './meter';
import { V2Error } from '../v2-error';

/** Every image row's ledger model starts with this (Aero's chat in-flight limit leaves them out). */
export const IMAGE_PREFIX = 'image/';
export const imageLedgerModel = (model: ImageModel) => `${IMAGE_PREFIX}${model.id}`;
/** Image calls one account may have in flight (separate from chat's calls and transcriptions). */
export const MAX_IMAGES_IN_FLIGHT = 4;

export interface ImageHold { key: string; userId: string; holdNano: number; /** One credit in nano-USD. */ unit: number }
export interface ImageSettlement { source: 'reported' | 'hold' | 'none'; usage: ImageMetered; nanoUsd: number; estimated: boolean }
export const NO_USAGE: ImageMetered = { textInput: 0, imageInput: 0, textOutput: 0, imageOutput: 0 };

const insufficient = (cause: string, reason: string) => new V2Error(402, 'insufficient_credits', undefined, reason, { cause });

/** Why an account with no spending period can't make images: its payment failed, or it has no plan. */
async function planRefusal(data: Data, userId: string): Promise<V2Error> {
  const sub = await currentSubscription(data.db, userId);
  if (sub?.status === 'past_due' || sub?.status === 'unpaid') {
    return new V2Error(402, 'no_plan', undefined, 'Your Aerolite payment didn’t go through, so image generation is paused. Update your card in Settings › Account.', { cause: 'payment_failed' });
  }
  return new V2Error(402, 'no_plan', undefined, 'Image generation needs an Aerolite plan. Subscribe in Settings › Account.', { cause: 'plan_required' });
}

/** Holds `holdNano` for the request `key`. 402 without a plan or the credits, 403 under review, 429 with too many
    images running, 503 past the global daily ceiling, 400 for a request id already billed. */
export async function reserveImage(data: Data, options: { userId: string; key: string; model: ImageModel; holdNano: number; unit: number; globalDailyNano: number; priceVersion: string }): Promise<ImageHold> {
  const { userId, key, holdNano: hold } = options;
  const held = await data.tx(async (tx) => {
    await lockBalance(tx, userId);
    const now = await spendingPeriod(tx, userId);
    if (!now) return false;
    const [blocked] = await tx.select({ userId: aeroBlocks.userId }).from(aeroBlocks).where(eq(aeroBlocks.userId, userId)).limit(1);
    if (blocked) throw new V2Error(403, 'account_review', undefined, 'Your account is under review. Contact Powermove support.');
    const [{ running }] = await tx.select({ running: sql<number>`count(*)::int` }).from(creditLedger)
      .where(and(eq(creditLedger.userId, userId), eq(creditLedger.kind, 'hold'), sql`${creditLedger.model} like ${`${IMAGE_PREFIX}%`}`, sql`${creditLedger.holdExpiresAt} > clock_timestamp()`)) as [{ running: number }];
    if (running >= MAX_IMAGES_IN_FLIGHT) throw new V2Error(429, 'rate_limited', 5, 'Several images are already being made. Wait for one to finish and try again.', { cause: 'too_many_calls' });
    await repayExtra(tx, userId, now.period, options.unit);
    const pools = await available(tx, userId, now.period, options.unit);
    if (pools.planNano + pools.extraNano < hold) {
      const why = exhausted(pools);
      if (why === 'extra_usage_paused') throw insufficient(why, 'Extra usage is paused while we look at a payment. Contact Powermove support.');
      if (pools.planNano + pools.extraNano > 0) throw insufficient('request_exceeds_balance', 'Your remaining credits don’t cover this image. Try a lower quality or fewer reference images, or add extra usage in Settings › Account.');
      throw insufficient(why, 'You’re out of Aerolite credits and extra usage. Credits come back when your plan renews, or add extra usage in Settings › Account.');
    }
    const fromExtra = Math.max(0, hold - pools.planNano);
    await tx.execute(sql`select pg_advisory_xact_lock(hashtext('aero-global-daily'))`);
    const [{ today }] = await tx.select({ today: sql<string>`coalesce(sum(case when ${creditLedger.kind} = 'spend' then ${creditLedger.costNanoUsd} else ${creditLedger.holdNanoUsd} end), 0)` }).from(creditLedger)
      .where(and(inArray(creditLedger.kind, ['spend', 'hold']), sql`${creditLedger.createdAt} >= date_trunc('day', clock_timestamp() at time zone 'UTC') at time zone 'UTC'`)) as [{ today: string }];
    if (Number(today) + hold > options.globalDailyNano) {
      console.error('aero image global daily ceiling reached', Number(today), hold, options.globalDailyNano);
      throw new V2Error(503, 'unavailable', 3600, 'Image generation has reached its daily capacity. Try again later.', { cause: 'capacity_exhausted' });
    }
    const claimed = await tx.insert(creditLedger).values({
      userId, kind: 'hold', idempotencyKey: key, credits: 0, subscriptionId: now.subscriptionId,
      periodStart: now.period.start, periodEnd: now.period.end, model: imageLedgerModel(options.model), holdNanoUsd: hold, extraNanoUsd: fromExtra,
      holdExpiresAt: sql`clock_timestamp() + ${`${HOLD_TTL_MS} milliseconds`}::interval`, priceVersion: options.priceVersion,
    }).onConflictDoNothing({ target: creditLedger.idempotencyKey }).returning({ id: creditLedger.id });
    if (claimed.length === 0) throw new V2Error(400, 'invalid_request', undefined, 'This request id was already used. Send the request again with a new id.', { cause: 'request_reused' });
    return true;
  });
  if (!held) throw await planRefusal(data, userId);
  return { key, userId, holdNano: hold, unit: options.unit };
}

/** The hold becomes its spend (once: a settled row stays as it is), plan credits first; then plan credits free
    again repay extra usage of the period. Retried; throws when the database stays down (the object's alarm, and in
    the end the sweep, bill the hold). Returns whether this call wrote the spend. */
export async function settleImage(data: Data, hold: ImageHold, settlement: ImageSettlement): Promise<boolean> {
  const { usage, nanoUsd } = settlement;
  let lastError: unknown;
  for (let attempt = 0; attempt < 4; attempt++) {
    try {
      const updated = await data.db.update(creditLedger).set({
        kind: 'spend', costNanoUsd: nanoUsd, estimated: settlement.estimated, usageSource: settlement.source,
        extraNanoUsd: sql`greatest(0, ${nanoUsd}::bigint - (${creditLedger.holdNanoUsd} - ${creditLedger.extraNanoUsd}))`,
        inputTokens: usage.textInput + usage.imageInput, freshInputTokens: usage.textInput + usage.imageInput, outputTokens: usage.textOutput + usage.imageOutput,
      }).where(and(eq(creditLedger.idempotencyKey, hold.key), eq(creditLedger.userId, hold.userId), eq(creditLedger.kind, 'hold')))
        .returning({ start: creditLedger.periodStart, end: creditLedger.periodEnd });
      if (updated.length === 0) return false;
      const [row] = updated;
      if (row!.start && row!.end) {
        const period = { start: row!.start, end: row!.end };
        await data.tx(async (tx) => { await lockBalance(tx, hold.userId); await repayExtra(tx, hold.userId, period, hold.unit); })
          .catch(error => console.error('aero image repay extra usage deferred', hold.key, (error as Error)?.name));
      }
      return true;
    } catch (error) {
      lastError = error;
      await new Promise(resolve => setTimeout(resolve, 100 * 2 ** attempt));
    }
  }
  throw lastError;
}

/** The hold row of a request, if one committed (an object that died before recording its call still finds it). */
export async function heldFor(data: Data, key: string): Promise<number | null> {
  const [row] = await data.db.select({ hold: creditLedger.holdNanoUsd }).from(creditLedger).where(and(eq(creditLedger.idempotencyKey, key), eq(creditLedger.kind, 'hold')));
  return row ? row.hold : null;
}
