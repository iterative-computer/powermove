import { and, desc, eq, gte, inArray, isNull, lt, notInArray, sql } from 'drizzle-orm';
import type { Db } from '../db/client';
import { billingReversals, creditLedger, extraUsagePauses, subscriptions } from '../db/schema';
import { PLANS, isPlanId, planById } from './plans';

export type Status = 'active' | 'past_due' | 'canceled';
/** Stripe's subscription statuses as the app sees them. `incomplete` (Checkout not paid yet) is no plan. */
export function publicStatus(stripeStatus: string): Status | null {
  if (stripeStatus === 'active' || stripeStatus === 'trialing') return 'active';
  if (stripeStatus === 'past_due' || stripeStatus === 'unpaid' || stripeStatus === 'paused') return 'past_due';
  if (stripeStatus === 'canceled' || stripeStatus === 'incomplete_expired') return 'canceled';
  return null;
}

/** The subscription that decides the account's plan: the newest live one, else the newest ended one. */
export async function currentSubscription(db: Db, userId: string) {
  const [live] = await db.select().from(subscriptions)
    .where(and(eq(subscriptions.userId, userId), notInArray(subscriptions.status, ['canceled', 'incomplete_expired', 'incomplete'])))
    .orderBy(desc(subscriptions.currentPeriodStart)).limit(1);
  if (live) return live;
  const [ended] = await db.select().from(subscriptions).where(eq(subscriptions.userId, userId))
    .orderBy(desc(subscriptions.currentPeriodEnd)).limit(1);
  return ended ?? null;
}

export interface Credits { included: number; used: number; remaining: number }
export interface Period { start: Date; end: Date }
/** A period's money in exact nano-USD: what its grants include, what its requests have spent, and what running
    requests hold. */
export interface Balance { includedNano: number; usedNano: number; heldNano: number; remainingNano: number }

/** The period's requests: the holds and spends admitted in it, wherever they settle. */
const inPeriod = (period: Period) => sql`${creditLedger.kind} in ('spend', 'hold') and ${creditLedger.periodStart} = ${period.start.toISOString()}::timestamptz`;
/** A request's share of the balance. A spend is its cost. A hold counts in full until it settles: a live one as
    reserved, one older than its expiry (its call never settled) as spent, the safe side. */
const live = sql`${creditLedger.kind} = 'hold' and ${creditLedger.holdExpiresAt} > now()`;
/** A request's whole amount: its cost once settled, else its hold. `extra_nano_usd` is the part of it drawn from
    extra usage; the rest is its period's. */
const amount = sql`case when ${creditLedger.kind} = 'spend' then ${creditLedger.costNanoUsd} else ${creditLedger.holdNanoUsd} end`;
const planSpent = sql`case when ${live} then 0 else ${amount} - ${creditLedger.extraNanoUsd} end`;
const planReserved = sql`case when ${live} then ${creditLedger.holdNanoUsd} - ${creditLedger.extraNanoUsd} else 0 end`;
const isPlanGrant = sql`${creditLedger.kind} = 'grant' and ${creditLedger.pool} = 'plan'`;

/** The period's plan credits: its grants minus the plan part of the requests made inside it. Nothing carries over.
    `unit` is one credit in nano-USD (the pricing's creditNanoUsd). */
export async function periodBalance(db: Db, userId: string, period: Period, unit: number): Promise<Balance> {
  const [row] = await db.select({
    included: sql<string>`coalesce(sum(${creditLedger.credits}) filter (where ${isPlanGrant} and ${creditLedger.revokedAt} is null and ${creditLedger.periodStart} = ${period.start.toISOString()}::timestamptz), 0)`,
    used: sql<string>`coalesce(sum(${planSpent}) filter (where ${inPeriod(period)}), 0)`,
    held: sql<string>`coalesce(sum(${planReserved}) filter (where ${inPeriod(period)}), 0)`,
  }).from(creditLedger).where(eq(creditLedger.userId, userId));
  const includedNano = Number(row?.included ?? 0) * unit, usedNano = Number(row?.used ?? 0), heldNano = Number(row?.held ?? 0);
  return { includedNano, usedNano, heldNano, remainingNano: includedNano - usedNano - heldNano };
}

/** Extra usage: every extra grant and adjustment minus the extra part of every request, across all periods. It
    never expires. */
export async function extraBalance(db: Db, userId: string, unit: number): Promise<Balance> {
  const [row] = await db.select({
    included: sql<string>`coalesce(sum(${creditLedger.credits}) filter (where ${creditLedger.kind} = 'grant' and ${creditLedger.pool} = 'extra' and ${creditLedger.revokedAt} is null), 0)`,
    used: sql<string>`coalesce(sum(case when ${live} then 0 else ${creditLedger.extraNanoUsd} end) filter (where ${creditLedger.kind} in ('spend', 'hold')), 0)`,
    held: sql<string>`coalesce(sum(case when ${live} then ${creditLedger.extraNanoUsd} else 0 end) filter (where ${creditLedger.kind} in ('spend', 'hold')), 0)`,
  }).from(creditLedger).where(eq(creditLedger.userId, userId));
  const includedNano = Number(row?.included ?? 0) * unit, usedNano = Number(row?.used ?? 0), heldNano = Number(row?.held ?? 0);
  return { includedNano, usedNano, heldNano, remainingNano: includedNano - usedNano - heldNano };
}

/** Whole credits left to show: granted less spent, rounded down. What a running request holds is still the
    account's: a hold is the most the request could cost, often most of a plan, and nearly all of it comes back when
    the request settles, so counting it would show credits vanish and return. Admission still counts it
    (`available`). */
export const creditsLeft = (balance: Balance, unit: number) => Math.max(0, Math.floor((balance.includedNano - balance.usedNano) / unit));

/** Whole credits to show, derived from the exact balance (rounding is display only, never charged): `used` rounds
    up and `remaining` down, so the two add up to `included`. */
export function displayCredits(balance: Balance, unit: number): Credits {
  return { included: balance.includedNano / unit, used: Math.ceil(balance.usedNano / unit), remaining: creditsLeft(balance, unit) };
}

export interface BillingState {
  plan: { id: string; name: string; priceCents: number; interval: 'month' } | null;
  status: Status | null;
  cancelAtPeriodEnd: boolean;
  credits: Credits;
  period: { start: string; end: string } | null;
  daily: Array<{ date: string; credits: number }>;
  plans: Array<{ id: string; name: string; priceCents: number; credits: number }>;
  /** Extra usage: whole credits left (they never expire); whether Aero can spend them now (only with an active,
      paid plan, and not paused); and `paused` while a payment of it is refunded or disputed and a teammate hasn't
      resolved it. */
  extra: { remaining: number; usable: boolean; paused: boolean };
  /** This period's plan credits used, by what used them (one pool): inference (its spend in whole credits, rounded
      up) and transcription (the rest of `credits.used`, so the two add up to it). */
  usage: { inference: number; transcription: number };
}

const day = (date: Date) => date.toISOString().slice(0, 10);

/** `unit` is one credit in nano-USD; null (no usable pricing) shows every credit figure as zero. */
export async function billingState(db: Db, userId: string, unit: number | null, now = new Date()): Promise<BillingState> {
  const plans = PLANS.filter(plan => plan.forSale).map(({ id, name, priceCents, credits }) => ({ id, name, priceCents, credits }));
  const sub = await currentSubscription(db, userId);
  const status = sub ? publicStatus(sub.status) : null;
  const extraLeft = unit === null ? 0 : creditsLeft(await extraBalance(db, userId, unit), unit);
  const paused = await extraPaused(db, userId);
  if (!sub || !status || status === 'canceled' || !isPlanId(sub.plan)) {
    return { plan: null, status: status === 'canceled' ? 'canceled' : null, cancelAtPeriodEnd: false, credits: { included: 0, used: 0, remaining: 0 }, period: null, daily: [], plans, extra: { remaining: extraLeft, usable: false, paused }, usage: { inference: 0, transcription: 0 } };
  }
  const plan = planById(sub.plan);
  const period = { start: sub.currentPeriodStart, end: sub.currentPeriodEnd };
  const balance = unit === null ? null : await periodBalance(db, userId, period, unit);
  const rows = await db.select({
    date: sql<string>`to_char(${creditLedger.createdAt} at time zone 'UTC', 'YYYY-MM-DD')`,
    nano: sql<string>`sum(${planSpent})`,
    transcription: sql<string>`coalesce(sum(${planSpent}) filter (where ${creditLedger.model} like 'transcribe/%'), 0)`,
  }).from(creditLedger).where(and(eq(creditLedger.userId, userId), inPeriod(period)))
    .groupBy(sql`1`);
  const transcriptionNano = rows.reduce((sum, row) => sum + Number(row.transcription), 0);
  const byDay = new Map(rows.map(row => [row.date, Number(row.nano)]));
  // Each day shows the whole plan credits its spending crossed (the running total's rounded-up credits, day over
  // day), so the days add up to `used` exactly. Extra usage isn't in this month's chart.
  const daily: BillingState['daily'] = [];
  const last = day(now < period.end ? now : new Date(period.end.getTime() - 1));
  let total = 0, shown = 0;
  for (let cursor = new Date(`${day(period.start)}T00:00:00Z`); day(cursor) <= last; cursor = new Date(cursor.getTime() + 86_400_000)) {
    total += byDay.get(day(cursor)) ?? 0;
    const upTo = unit === null ? 0 : Math.ceil(total / unit);
    daily.push({ date: day(cursor), credits: upTo - shown });
    shown = upTo;
  }
  const credits = balance && unit !== null ? displayCredits(balance, unit) : { included: 0, used: 0, remaining: 0 };
  // Inference keeps its whole credits as before; transcription shows the rest of `used`.
  const inferenceNano = rows.reduce((sum, row) => sum + Number(row.nano), 0) - transcriptionNano;
  const transcription = unit === null ? 0 : credits.used - Math.min(credits.used, Math.ceil(inferenceNano / unit));
  return {
    plan: { id: plan.id, name: plan.name, priceCents: plan.priceCents, interval: 'month' },
    status,
    cancelAtPeriodEnd: sub.cancelAtPeriodEnd,
    credits,
    period: { start: period.start.toISOString(), end: period.end.toISOString() },
    daily,
    plans,
    extra: { remaining: extraLeft, usable: status === 'active' && !paused && await periodPaid(db, userId, period), paused },
    usage: { inference: credits.used - transcription, transcription },
  };
}

/** Serialises everything that changes what an account may spend (admitting a request, a subscription's period
    changing) for the rest of the transaction. */
export async function lockBalance(tx: Db, userId: string) {
  await tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`aero-balance:${userId}`}))`);
}

/** The subscription and period an Aero request spends against now, by the database's clock (sampled with the
    subscription, after any lock the caller holds): a paid plan whose period hasn't ended. Past the period's end,
    before the renewal arrives, there is nothing to spend against. */
export async function spendingPeriod(db: Db, userId: string): Promise<{ subscriptionId: string; period: Period } | null> {
  const [sub] = await db.select({
    id: subscriptions.id, status: subscriptions.status, start: subscriptions.currentPeriodStart, end: subscriptions.currentPeriodEnd,
    live: sql<boolean>`${subscriptions.currentPeriodStart} <= clock_timestamp() and clock_timestamp() < ${subscriptions.currentPeriodEnd}`,
  }).from(subscriptions)
    .where(and(eq(subscriptions.userId, userId), notInArray(subscriptions.status, ['canceled', 'incomplete_expired', 'incomplete'])))
    .orderBy(desc(subscriptions.currentPeriodStart)).limit(1);
  // A currently paid entitlement only: active (or trialing). past_due, unpaid, paused, incomplete and canceled
  // cannot spend.
  if (!sub || (sub.status !== 'active' && sub.status !== 'trialing') || !sub.live) return null;
  return { subscriptionId: sub.id, period: { start: sub.start, end: sub.end } };
}

/** Why an account with no spending period can't spend: `payment_failed` while its plan's payment failed
    (past_due, unpaid), else `credits_exhausted`. Both are 402, so older apps read either as "no credits". */
export async function refusal(db: Db, userId: string): Promise<'payment_failed' | 'credits_exhausted'> {
  const sub = await currentSubscription(db, userId);
  return sub?.status === 'past_due' || sub?.status === 'unpaid' ? 'payment_failed' : 'credits_exhausted';
}

/** Whether the period's plan was paid: its invoice's grant (a paid or comped invoice) is there and not revoked.
    A refunded, disputed or voided period has none. */
export async function periodPaid(db: Db, userId: string, period: Period): Promise<boolean> {
  const [paid] = await db.select({ id: creditLedger.id }).from(creditLedger).where(and(
    eq(creditLedger.userId, userId), isPlanGrant, sql`${creditLedger.idempotencyKey} like 'invoice:%'`,
    sql`${creditLedger.periodStart} = ${period.start.toISOString()}::timestamptz`, isNull(creditLedger.revokedAt),
  )).limit(1);
  return Boolean(paid);
}

/** Whether a plan invoice paid (or comped) a period starting at `from` or later, and wasn't reversed. */
export async function paidSince(db: Db, userId: string, from: Date): Promise<boolean> {
  const [paid] = await db.select({ id: creditLedger.id }).from(creditLedger).where(and(
    eq(creditLedger.userId, userId), isPlanGrant, sql`${creditLedger.idempotencyKey} like 'invoice:%'`,
    gte(creditLedger.periodStart, from), isNull(creditLedger.revokedAt),
  )).limit(1);
  return Boolean(paid);
}

/** Whether the account's extra usage is paused: a refunded or disputed payment of it that no one has resolved yet. */
export async function extraPaused(db: Db, userId: string): Promise<boolean> {
  const [open] = await db.select({ id: extraUsagePauses.eventId }).from(extraUsagePauses)
    .where(and(eq(extraUsagePauses.userId, userId), isNull(extraUsagePauses.resolvedAt))).limit(1);
  return Boolean(open);
}

/** What an Aero request may draw from each pool now, in nano-USD (never below zero): the period's plan credits,
    then extra usage. Extra usage only for a paid period and while it isn't paused (`extraBlocked` says which, with
    the extra usage that waits). */
export async function available(db: Db, userId: string, period: Period, unit: number): Promise<{ planNano: number; extraNano: number; extraBlocked: 'paused' | 'unpaid' | null; extraWaitingNano: number }> {
  const plan = await periodBalance(db, userId, period, unit);
  const extra = Math.max(0, (await extraBalance(db, userId, unit)).remainingNano);
  const blocked = await extraPaused(db, userId) ? 'paused' : await periodPaid(db, userId, period) ? null : 'unpaid';
  return { planNano: Math.max(0, plan.remainingNano), extraNano: blocked ? 0 : extra, extraBlocked: blocked, extraWaitingNano: blocked ? extra : 0 };
}

/** The 402 for an account with nothing it may spend: `extra_usage_paused` when only paused extra usage is left,
    else `credits_exhausted`. */
export const exhausted = (pool: { extraBlocked: 'paused' | 'unpaid' | null; extraWaitingNano: number }) =>
  pool.extraBlocked === 'paused' && pool.extraWaitingNano > 0 ? 'extra_usage_paused' : 'credits_exhausted';

/** What an Aero request may spend now, in nano-USD: plan credits and extra usage less running holds, or nothing. */
export async function spendable(db: Db, userId: string, unit: number): Promise<{ remainingNano: number; subscriptionId: string | null; period: Period | null; refusal: string }> {
  const current = await spendingPeriod(db, userId);
  if (!current) return { remainingNano: 0, subscriptionId: null, period: null, refusal: 'credits_exhausted' };
  const pools = await available(db, userId, current.period, unit);
  return { remainingNano: pools.planNano + pools.extraNano, ...current, refusal: exhausted(pools) };
}

/** After a request settles, under the account's lock: plan credits its period has free again (a hold that settled
    below what it reserved) take back extra usage that earlier requests of the period drew while those plan credits
    were held, newest first. Plan credits are always spent first, whatever order requests settle in. */
export async function repayExtra(tx: Db, userId: string, period: Period, unit: number): Promise<void> {
  let free = (await periodBalance(tx, userId, period, unit)).remainingNano;
  if (free <= 0) return;
  const drawn = await tx.select({ id: creditLedger.id, extra: creditLedger.extraNanoUsd }).from(creditLedger)
    .where(and(eq(creditLedger.userId, userId), eq(creditLedger.kind, 'spend'), sql`${creditLedger.extraNanoUsd} > 0`,
      sql`${creditLedger.periodStart} = ${period.start.toISOString()}::timestamptz`))
    .orderBy(desc(creditLedger.createdAt));
  for (const row of drawn) {
    if (free <= 0) break;
    const back = Math.min(row.extra, free);
    await tx.update(creditLedger).set({ extraNanoUsd: row.extra - back }).where(eq(creditLedger.id, row.id));
    free -= back;
  }
}

/** Holds past their expiry become spends of the whole hold, marked estimated: their calls never settled (an
    object killed before its alarm was armed, a database down past the hold's life). Conditional, so a hold that
    settles meanwhile keeps its own spend. Returns how many it converted. */
export async function sweepHolds(db: Db): Promise<number> {
  const swept = await db.update(creditLedger).set({ kind: 'spend', costNanoUsd: sql`${creditLedger.holdNanoUsd}`, estimated: true, usageSource: 'hold' })
    .where(and(eq(creditLedger.kind, 'hold'), sql`${creditLedger.holdExpiresAt} < now()`)).returning({ id: creditLedger.id });
  return swept.length;
}

/** Grants a period's credits, once per key (the invoice id), unless that invoice was already reversed. */
export async function recordGrant(db: Db, grant: { userId: string; key: string; invoiceId: string; credits: number; subscriptionId: string; period: Period }): Promise<boolean> {
  const [reversed] = await db.select({ id: billingReversals.invoiceId }).from(billingReversals).where(eq(billingReversals.invoiceId, grant.invoiceId)).limit(1);
  if (reversed) return false;
  const rows = await db.insert(creditLedger).values({
    userId: grant.userId, kind: 'grant', idempotencyKey: grant.key, credits: grant.credits, subscriptionId: grant.subscriptionId,
    periodStart: grant.period.start, periodEnd: grant.period.end,
  }).onConflictDoNothing({ target: creditLedger.idempotencyKey }).returning({ id: creditLedger.id });
  return rows.length === 1;
}

/** Reverses an invoice (refunded, disputed, voided, uncollectible), once: records it, and revokes every grant of
    its period, so the period's remaining credits are zero. Returns whether this call recorded it. */
export async function reverseInvoice(db: Db, reversal: { invoiceId: string; userId: string; reason: string; eventId: string }): Promise<boolean> {
  const [grant] = await db.select({ periodStart: creditLedger.periodStart }).from(creditLedger)
    .where(and(eq(creditLedger.idempotencyKey, `invoice:${reversal.invoiceId}`), eq(creditLedger.userId, reversal.userId))).limit(1);
  const recorded = await db.insert(billingReversals).values({ ...reversal, periodStart: grant?.periodStart ?? null }).onConflictDoNothing().returning({ id: billingReversals.invoiceId });
  if (grant?.periodStart) {
    // The period's plan credits only: extra usage is never part of a plan invoice.
    await db.update(creditLedger).set({ revokedAt: sql`now()` })
      .where(and(eq(creditLedger.userId, reversal.userId), isPlanGrant, eq(creditLedger.periodStart, grant.periodStart), isNull(creditLedger.revokedAt)));
  }
  return recorded.length === 1;
}

/** Credits already granted for the period that starts at `start`, revoked ones included (a reversed period gets no
    fresh grant). */
export async function grantedFor(db: Db, userId: string, start: Date): Promise<number> {
  const [row] = await db.select({ total: sql<string>`coalesce(sum(${creditLedger.credits}), 0)` }).from(creditLedger)
    .where(and(eq(creditLedger.userId, userId), isPlanGrant, eq(creditLedger.periodStart, start)));
  return Number(row?.total ?? 0);
}

/** The extra-usage grant of a bought pack, keyed by its payment. */
export const packKey = (paymentIntentId: string) => `extra-pack:${paymentIntentId}`;

/** Adds extra usage (or takes it back, a support adjustment's negative credits), once per key: a bought pack or a
    support grant. */
export async function grantExtra(db: Db, grant: { userId: string; key: string; credits: number; cause?: string | null }): Promise<boolean> {
  const rows = await db.insert(creditLedger).values({ userId: grant.userId, kind: 'grant', pool: 'extra', idempotencyKey: grant.key, credits: grant.credits, cause: grant.cause ?? null })
    .onConflictDoNothing({ target: creditLedger.idempotencyKey }).returning({ id: creditLedger.id });
  return rows.length === 1;
}

/** Pauses an account's extra usage for a refunded or disputed payment of it, once per Stripe event. Nothing is
    taken back: a teammate looks at it and adjusts by hand (Median's adjustExtraUsage, resumeExtraUsage). */
export async function pauseExtra(db: Db, pause: { eventId: string; userId: string; paymentIntentId: string; reason: string }): Promise<boolean> {
  const rows = await db.insert(extraUsagePauses).values(pause).onConflictDoNothing().returning({ id: extraUsagePauses.eventId });
  return rows.length === 1;
}

/** Resolves the account's pauses a teammate names (their payments, or every pause open now), once per support call:
    a replayed call (the same `call`) resolves nothing, whatever paused since. Returns the payments resolved and
    whether this call had already run. */
export async function resumeExtra(db: Db, userId: string, which: { payments: string[] | 'all'; by: string; call: string }): Promise<{ resolved: string[]; replay: boolean }> {
  const [done] = await db.select({ id: extraUsagePauses.eventId }).from(extraUsagePauses)
    .where(and(eq(extraUsagePauses.userId, userId), eq(extraUsagePauses.resolvedCall, which.call))).limit(1);
  if (done) return { resolved: [], replay: true };
  const rows = await db.update(extraUsagePauses).set({ resolvedAt: sql`now()`, resolvedBy: which.by, resolvedCall: which.call })
    .where(and(eq(extraUsagePauses.userId, userId), isNull(extraUsagePauses.resolvedAt),
      which.payments === 'all' ? undefined : inArray(extraUsagePauses.paymentIntentId, which.payments.length ? which.payments : [''])))
    .returning({ payment: extraUsagePauses.paymentIntentId });
  return { resolved: [...new Set(rows.map(row => row.payment ?? ''))], replay: false };
}

/** The open pauses of an account's extra usage: which payment, which Stripe event, why, since when. */
export async function extraPauses(db: Db, userId: string) {
  return db.select({ payment: extraUsagePauses.paymentIntentId, event: extraUsagePauses.eventId, reason: extraUsagePauses.reason, at: extraUsagePauses.createdAt }).from(extraUsagePauses)
    .where(and(eq(extraUsagePauses.userId, userId), isNull(extraUsagePauses.resolvedAt))).orderBy(extraUsagePauses.createdAt);
}

/** Support's adjustments of an account's extra usage, with the payment each settles. */
export async function extraAdjustments(db: Db, userId: string) {
  return db.select({ cause: creditLedger.cause, credits: creditLedger.credits, at: creditLedger.createdAt }).from(creditLedger)
    .where(and(eq(creditLedger.userId, userId), eq(creditLedger.pool, 'extra'), sql`${creditLedger.idempotencyKey} like 'adjust:%'`)).orderBy(creditLedger.createdAt);
}

/** Whether a payment of extra usage was ever refunded or disputed (resolved or not). */
export async function everPaused(db: Db, userId: string, paymentIntentId: string): Promise<boolean> {
  const [row] = await db.select({ id: extraUsagePauses.eventId }).from(extraUsagePauses)
    .where(and(eq(extraUsagePauses.userId, userId), eq(extraUsagePauses.paymentIntentId, paymentIntentId))).limit(1);
  return Boolean(row);
}

/** Moves the unspent part of old support goodwill grants (made when goodwill was plan credits, keys `goodwill:…`)
    into extra usage, once per grant: the plan grant keeps what its period spent of it, a new extra grant
    (`extra-from:<key>`) holds the rest. Plan credits are spent first, so a period's goodwill is unspent up to what
    the period has left. Ended periods count too: goodwill never should have expired. An account with a request
    still running is skipped (what its hold releases isn't known yet) and listed, to run again later. Idempotent. */
export async function migrateGoodwill(data: { tx: <T>(fn: (tx: Db) => Promise<T>) => Promise<T>; db: Db }, unit: number): Promise<{ moved: Array<{ userId: string; key: string; moved: number }>; skipped: string[] }> {
  const grants = await data.db.select({ userId: creditLedger.userId, key: creditLedger.idempotencyKey }).from(creditLedger)
    .where(and(isPlanGrant, sql`${creditLedger.idempotencyKey} like 'goodwill:%'`, isNull(creditLedger.revokedAt)))
    .orderBy(creditLedger.createdAt);
  const moved: Array<{ userId: string; key: string; moved: number }> = [];
  const skipped = new Set<string>();
  for (const { userId, key } of grants) {
    const result = await data.tx(async (tx) => {
      await lockBalance(tx, userId);
      const [running] = await tx.select({ id: creditLedger.id }).from(creditLedger).where(and(eq(creditLedger.userId, userId), eq(creditLedger.kind, 'hold'))).limit(1);
      if (running) { skipped.add(userId); return 0; }
      const [grant] = await tx.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, key)).limit(1);
      if (!grant || grant.pool !== 'plan' || grant.revokedAt || !grant.periodStart || !grant.periodEnd) return 0;
      const left = Math.max(0, Math.floor((await periodBalance(tx, userId, { start: grant.periodStart, end: grant.periodEnd }, unit)).remainingNano / unit));
      const unspent = Math.min(grant.credits, left);
      if (unspent <= 0) return 0;
      if (!await grantExtra(tx, { userId, key: `extra-from:${key}`, credits: unspent })) return 0;
      await tx.update(creditLedger).set({ credits: grant.credits - unspent }).where(eq(creditLedger.id, grant.id));
      return unspent;
    });
    if (result > 0) moved.push({ userId, key, moved: result });
  }
  return { moved, skipped: [...skipped] };
}
