import { and, desc, eq, gte, inArray, isNull, like, lt, notInArray, sql } from 'drizzle-orm';
import { memberOf } from '../access';
import { creditUnit } from '../aero/pricing';
import type { Db } from '../db/client';
import { outer } from '../db/list';
import { billingReversals, creditLedger, extraUsagePauses, subscriptions } from '../db/schema';
import { isPlanId, planById, plansForSale } from './plans';

export type Status = 'active' | 'past_due' | 'canceled';
/** Stripe's subscription statuses as the app sees them. `incomplete` (Checkout not paid yet) is no plan. */
export function publicStatus(stripeStatus: string): Status | null {
  if (stripeStatus === 'active' || stripeStatus === 'trialing') return 'active';
  if (stripeStatus === 'past_due' || stripeStatus === 'unpaid' || stripeStatus === 'paused') return 'past_due';
  if (stripeStatus === 'canceled' || stripeStatus === 'incomplete_expired') return 'canceled';
  return null;
}

/** The subscription that decides the workspace's plan: the newest live one, else the newest ended one. */
export async function currentSubscription(db: Db, workspaceId: string) {
  const [live] = await db.select().from(subscriptions)
    .where(and(eq(subscriptions.workspaceId, workspaceId), notInArray(subscriptions.status, ['canceled', 'incomplete_expired', 'incomplete'])))
    .orderBy(desc(subscriptions.currentPeriodStart)).limit(1);
  if (live) return live;
  const [ended] = await db.select().from(subscriptions).where(eq(subscriptions.workspaceId, workspaceId))
    .orderBy(desc(subscriptions.currentPeriodEnd)).limit(1);
  return ended ?? null;
}

export interface Credits { included: number; used: number; remaining: number }
export interface Period { start: Date; end: Date }
/** A period's money in exact nano-USD: what its grants include, what its requests have spent, and what running
    requests hold. */
export interface Balance { includedNano: number; usedNano: number; heldNano: number; remainingNano: number }

/** What AI used: Aero's requests and transcriptions. */
export const isAi = inArray(creditLedger.usage, ['inference', 'transcription']);
/** The rows of requests: a hold, the spend it becomes, and what was given back of one. */
const isRequest = sql`${creditLedger.kind} in ('spend', 'hold', 'payback')`;
/** The period's requests: the holds and spends admitted in it, wherever they settle. */
const inPeriod = (period: Period) => sql`${creditLedger.pool} <> 'storage' and ${isRequest} and ${creditLedger.periodStart} = ${period.start.toISOString()}::timestamptz`;
/** A request's share of the balance. A spend is its cost. A hold counts in full until it settles: a live one as
    reserved, one older than its expiry (its call never settled) as spent, the safe side. */
const live = sql`${creditLedger.kind} = 'hold' and ${creditLedger.holdExpiresAt} > now()`;
/** A request's whole amount: its cost once settled, else its hold; less than nothing for a payback. `extra_nano_usd` is the
    part of it drawn from extra usage (or given back to it); the rest is its period's. */
const amount = sql`case ${creditLedger.kind} when 'spend' then ${creditLedger.costNanoUsd} when 'payback' then - ${creditLedger.costNanoUsd} else ${creditLedger.holdNanoUsd} end`;
const extra = sql`case when ${creditLedger.kind} = 'payback' then - ${creditLedger.extraNanoUsd} else ${creditLedger.extraNanoUsd} end`;
const planSpent = sql`case when ${live} then 0 else ${amount} - (${extra}) end`;
const planReserved = sql`case when ${live} then ${creditLedger.holdNanoUsd} - ${creditLedger.extraNanoUsd} else 0 end`;
const isPlanGrant = sql`${creditLedger.kind} = 'grant' and ${creditLedger.pool} = 'plan'`;

/** The period's plan credits: its grants minus the plan part of the requests made inside it. Nothing carries over.
    `unit` is one credit in nano-USD (the pricing's creditNanoUsd). */
export async function periodBalance(db: Db, workspaceId: string, period: Period, unit: number): Promise<Balance> {
  const [row] = await db.select({
    included: sql<string>`coalesce(sum(${creditLedger.credits}) filter (where ${isPlanGrant} and ${creditLedger.revokedAt} is null and ${creditLedger.periodStart} = ${period.start.toISOString()}::timestamptz), 0)`,
    used: sql<string>`coalesce(sum(${planSpent}) filter (where ${inPeriod(period)}), 0)`,
    held: sql<string>`coalesce(sum(${planReserved}) filter (where ${inPeriod(period)}), 0)`,
  }).from(creditLedger).where(eq(creditLedger.workspaceId, workspaceId));
  const includedNano = Number(row?.included ?? 0) * unit, usedNano = Number(row?.used ?? 0), heldNano = Number(row?.held ?? 0);
  return { includedNano, usedNano, heldNano, remainingNano: includedNano - usedNano - heldNano };
}

/** Extra usage: every extra grant and adjustment minus the extra part of every request, across all periods. It
    never expires. */
export async function extraBalance(db: Db, workspaceId: string, unit: number): Promise<Balance> {
  const [row] = await db.select({
    included: sql<string>`coalesce(sum(${creditLedger.credits}) filter (where ${creditLedger.kind} = 'grant' and ${creditLedger.pool} = 'extra' and ${creditLedger.revokedAt} is null), 0)`,
    used: sql<string>`coalesce(sum(case when ${live} then 0 else ${extra} end) filter (where ${isRequest}), 0)`,
    held: sql<string>`coalesce(sum(case when ${live} then ${creditLedger.extraNanoUsd} else 0 end) filter (where ${isRequest}), 0)`,
  }).from(creditLedger).where(eq(creditLedger.workspaceId, workspaceId));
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
  /** The plan it moves down to when its period ends. */
  nextPlan: string | null;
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

/** Without usable pricing every credit figure is zero. */
export async function billingState(db: Db, env: CloudflareBindings, workspaceId: string, now = new Date()): Promise<BillingState> {
  const unit = creditUnit(env), plans = plansForSale(env).map(({ id, name, priceCents, credits }) => ({ id, name, priceCents, credits }));
  const sub = await currentSubscription(db, workspaceId);
  const status = sub ? publicStatus(sub.status) : null;
  const extraLeft = unit === null ? 0 : creditsLeft(await extraBalance(db, workspaceId, unit), unit);
  const paused = await extraPaused(db, workspaceId);
  if (!sub || !status || status === 'canceled' || !isPlanId(sub.plan)) {
    return { plan: null, status: status === 'canceled' ? 'canceled' : null, cancelAtPeriodEnd: false, nextPlan: null, credits: { included: 0, used: 0, remaining: 0 }, period: null, daily: [], plans, extra: { remaining: extraLeft, usable: false, paused }, usage: { inference: 0, transcription: 0 } };
  }
  const plan = planById(sub.plan);
  const period = { start: sub.currentPeriodStart, end: sub.currentPeriodEnd };
  const balance = unit === null ? null : await periodBalance(db, workspaceId, period, unit);
  const rows = await db.select({
    date: sql<string>`to_char(${creditLedger.createdAt} at time zone 'UTC', 'YYYY-MM-DD')`,
    nano: sql<string>`sum(${planSpent})`,
    inference: sql<string>`coalesce(sum(${planSpent}) filter (where ${creditLedger.usage} = 'inference'), 0)`,
    ai: sql<string>`coalesce(sum(${planSpent}) filter (where ${isAi}), 0)`,
  }).from(creditLedger).where(and(eq(creditLedger.workspaceId, workspaceId), inPeriod(period)))
    .groupBy(sql`1`);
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
  // Whole credits of each: inference's rounded up, and transcription the rest of what AI used.
  const whole = (kind: 'inference' | 'ai') => unit === null ? 0 : Math.min(credits.used, Math.ceil(rows.reduce((sum, row) => sum + Number(row[kind]), 0) / unit));
  const inference = whole('inference');
  return {
    plan: { id: plan.id, name: plan.name, priceCents: plan.priceCents, interval: 'month' },
    status,
    cancelAtPeriodEnd: sub.cancelAtPeriodEnd,
    nextPlan: sub.cancelAtPeriodEnd ? null : sub.nextPlan,
    credits,
    period: { start: period.start.toISOString(), end: period.end.toISOString() },
    daily,
    plans,
    extra: { remaining: extraLeft, usable: status === 'active' && !paused && await periodPaid(db, workspaceId, period), paused },
    usage: { inference, transcription: whole('ai') - inference },
  };
}

/** Serialises everything that changes what a workspace may spend (admitting a request, a subscription's period
    changing) for the rest of the transaction. */
export async function lockBalance(tx: Db, workspaceId: string) {
  await tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`aero-balance:${workspaceId}`}))`);
}

/** Holds what a person may spend of a workspace's, for the transaction that reserves it: they are in the workspace, and
    stay in it until it ends (`not_found`, `suspended`); nothing else spends its balance; and they start nothing else
    anywhere, so a limit on what one person runs at once counts every workspace. */
export async function lockSpender(tx: Db, workspaceId: string, userId: string) {
  await memberOf(tx, { kind: 'person', userId }, workspaceId, { hold: true });
  await lockBalance(tx, workspaceId);
  await tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`aero-person:${userId}`}))`);
}

/** Since midnight UTC. By `now()`, which an index can be read by (`clock_timestamp()` reads the whole ledger): a transaction
    that began before midnight also counts the day before. */
export const isToday = sql`${creditLedger.createdAt} >= date_trunc('day', now() at time zone 'UTC') at time zone 'UTC'`;
/** What AI has spent and holds today across every workspace, in nano-USD, for the transaction that adds to it: nobody else
    adds until it ends. */
export async function spentToday(tx: Db): Promise<number> {
  await tx.execute(sql`select pg_advisory_xact_lock(hashtext('aero-global-daily'))`);
  const [row] = await tx.select({ nano: sql<string>`coalesce(sum(${amount}), 0)` }).from(creditLedger).where(and(isAi, isToday));
  return Number(row!.nano);
}

/** The subscription and period an Aero request spends against now, by the database's clock (sampled with the
    subscription, after any lock the caller holds): a paid plan whose period hasn't ended. Past the period's end,
    before the renewal arrives, there is nothing to spend against. */
export async function spendingPeriod(db: Db, workspaceId: string): Promise<{ subscriptionId: string; period: Period } | null> {
  const [sub] = await db.select({
    id: subscriptions.id, status: subscriptions.status, start: subscriptions.currentPeriodStart, end: subscriptions.currentPeriodEnd,
    live: sql<boolean>`${subscriptions.currentPeriodStart} <= clock_timestamp() and clock_timestamp() < ${subscriptions.currentPeriodEnd}`,
  }).from(subscriptions)
    .where(and(eq(subscriptions.workspaceId, workspaceId), notInArray(subscriptions.status, ['canceled', 'incomplete_expired', 'incomplete'])))
    .orderBy(desc(subscriptions.currentPeriodStart)).limit(1);
  // A currently paid entitlement only: active (or trialing). past_due, unpaid, paused, incomplete and canceled
  // cannot spend.
  if (!sub || (sub.status !== 'active' && sub.status !== 'trialing') || !sub.live) return null;
  return { subscriptionId: sub.id, period: { start: sub.start, end: sub.end } };
}

/** Why a workspace with no spending period can't spend: `payment_failed` while its plan's payment failed
    (past_due, unpaid), else `credits_exhausted`. Both are 402, so older apps read either as "no credits". */
export async function refusal(db: Db, workspaceId: string): Promise<'payment_failed' | 'credits_exhausted'> {
  const sub = await currentSubscription(db, workspaceId);
  return sub?.status === 'past_due' || sub?.status === 'unpaid' ? 'payment_failed' : 'credits_exhausted';
}

/** Whether the period's plan was paid: its invoice's grant (a paid or comped invoice) is there and not revoked.
    A refunded, disputed or voided period has none. */
export async function periodPaid(db: Db, workspaceId: string, period: Period): Promise<boolean> {
  const [paid] = await db.select({ id: creditLedger.id }).from(creditLedger).where(and(
    eq(creditLedger.workspaceId, workspaceId), isPlanGrant, sql`${creditLedger.idempotencyKey} like 'invoice:%'`,
    sql`${creditLedger.periodStart} = ${period.start.toISOString()}::timestamptz`, isNull(creditLedger.revokedAt),
  )).limit(1);
  return Boolean(paid);
}

/** Whether a plan invoice paid (or comped) a period starting at `from` or later, and wasn't reversed. */
export async function paidSince(db: Db, workspaceId: string, from: Date): Promise<boolean> {
  const [paid] = await db.select({ id: creditLedger.id }).from(creditLedger).where(and(
    eq(creditLedger.workspaceId, workspaceId), isPlanGrant, sql`${creditLedger.idempotencyKey} like 'invoice:%'`,
    gte(creditLedger.periodStart, from), isNull(creditLedger.revokedAt),
  )).limit(1);
  return Boolean(paid);
}

/** Whether the workspace's extra usage is paused: a refunded or disputed payment of it that no one has resolved yet. */
export async function extraPaused(db: Db, workspaceId: string): Promise<boolean> {
  const [open] = await db.select({ id: extraUsagePauses.eventId }).from(extraUsagePauses)
    .where(and(eq(extraUsagePauses.workspaceId, workspaceId), isNull(extraUsagePauses.resolvedAt))).limit(1);
  return Boolean(open);
}

/** What an Aero request may draw from each pool now, in nano-USD (never below zero): the period's plan credits,
    then extra usage. Extra usage only for a paid period and while it isn't paused (`extraBlocked` says which, with
    the extra usage that waits). */
export async function available(db: Db, workspaceId: string, period: Period, unit: number): Promise<{ planNano: number; extraNano: number; extraBlocked: 'paused' | 'unpaid' | null; extraWaitingNano: number }> {
  const plan = await periodBalance(db, workspaceId, period, unit);
  const extra = Math.max(0, (await extraBalance(db, workspaceId, unit)).remainingNano);
  const blocked = await extraPaused(db, workspaceId) ? 'paused' : await periodPaid(db, workspaceId, period) ? null : 'unpaid';
  return { planNano: Math.max(0, plan.remainingNano), extraNano: blocked ? 0 : extra, extraBlocked: blocked, extraWaitingNano: blocked ? extra : 0 };
}

/** The 402 for a workspace with nothing it may spend: `extra_usage_paused` when only paused extra usage is left,
    else `credits_exhausted`. */
export const exhausted = (pool: { extraBlocked: 'paused' | 'unpaid' | null; extraWaitingNano: number }) =>
  pool.extraBlocked === 'paused' && pool.extraWaitingNano > 0 ? 'extra_usage_paused' : 'credits_exhausted';

/** What an Aero request may spend now, in nano-USD: plan credits and extra usage less running holds, or nothing. */
export async function spendable(db: Db, workspaceId: string, unit: number): Promise<{ remainingNano: number; subscriptionId: string | null; period: Period | null; refusal: string }> {
  const current = await spendingPeriod(db, workspaceId);
  if (!current) return { remainingNano: 0, subscriptionId: null, period: null, refusal: 'credits_exhausted' };
  const pools = await available(db, workspaceId, current.period, unit);
  return { remainingNano: pools.planNano + pools.extraNano, ...current, refusal: exhausted(pools) };
}

/** After a request settles, under the workspace's lock: plan credits its period has free again (a hold that settled
    below what it reserved) take back extra usage that earlier requests of the period drew while those plan credits
    were held, newest first. Plan credits are always spent first, whatever order requests settle in. One that was paid back
    has given its extra usage back already. */
export async function repayExtra(tx: Db, workspaceId: string, period: Period, unit: number): Promise<void> {
  let free = (await periodBalance(tx, workspaceId, period, unit)).remainingNano;
  if (free <= 0) return;
  const drawn = await tx.select({ id: creditLedger.id, extra: creditLedger.extraNanoUsd }).from(creditLedger)
    .where(and(eq(creditLedger.workspaceId, workspaceId), eq(creditLedger.kind, 'spend'), sql`${creditLedger.extraNanoUsd} > 0`,
      sql`${creditLedger.periodStart} = ${period.start.toISOString()}::timestamptz`, sql`not exists (select 1 from credit_ledger back where back.idempotency_key = 'payback:' || ${outer(creditLedger.idempotencyKey)})`))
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

/** Grants a period's credits, once per key (the invoice id); revoked from the start when that invoice was already reversed. */
export async function recordGrant(db: Db, grant: { workspaceId: string; userId: string | null; key: string; invoiceId: string; credits: number; subscriptionId: string; period: Period }): Promise<boolean> {
  const [reversed] = await db.select({ id: billingReversals.invoiceId }).from(billingReversals).where(eq(billingReversals.invoiceId, grant.invoiceId)).limit(1);
  const rows = await db.insert(creditLedger).values({
    workspaceId: grant.workspaceId, userId: grant.userId, kind: 'grant', idempotencyKey: grant.key, credits: grant.credits, subscriptionId: grant.subscriptionId,
    periodStart: grant.period.start, periodEnd: grant.period.end, revokedAt: reversed ? new Date() : null,
  }).onConflictDoNothing({ target: creditLedger.idempotencyKey }).returning({ id: creditLedger.id });
  return rows.length === 1 && !reversed;
}

/** Reverses an invoice (refunded, disputed, voided, uncollectible), once: records it, and revokes every grant its
    subscription had for its period, so the period's remaining credits are zero. Returns whether this call recorded it. */
export async function reverseInvoice(db: Db, { periodStart, beside = false, ...reversal }: { invoiceId: string; workspaceId: string; userId: string | null; reason: string; eventId: string; /** The period it paid for, when it isn't granted yet. */ periodStart: Date | null; /** It paid for a subscription beside the plan: no period of the plan's is unpaid now. */ beside?: boolean }): Promise<boolean> {
  const grant = await grantOf(db, reversal);
  const recorded = await db.insert(billingReversals).values({ ...reversal, periodStart: beside ? null : grant?.periodStart ?? periodStart }).onConflictDoNothing().returning({ id: billingReversals.invoiceId });
  if (grant?.periodStart) {
    // The period's plan credits only: extra usage is never part of a plan invoice.
    await db.update(creditLedger).set({ revokedAt: sql`now()` })
      .where(and(grant.sameSubscription, eq(creditLedger.periodStart, grant.periodStart), isNull(creditLedger.revokedAt)));
  }
  return recorded.length === 1;
}
/** The period an invoice was granted, and the plan grants of the same subscription. */
async function grantOf(db: Db, { invoiceId, workspaceId }: { invoiceId: string; workspaceId: string }) {
  const [grant] = await db.select({ periodStart: creditLedger.periodStart, subscriptionId: creditLedger.subscriptionId }).from(creditLedger)
    .where(and(eq(creditLedger.idempotencyKey, `invoice:${invoiceId}`), eq(creditLedger.workspaceId, workspaceId))).limit(1);
  return grant && { periodStart: grant.periodStart, sameSubscription: and(eq(creditLedger.workspaceId, workspaceId), isPlanGrant, sql`${creditLedger.subscriptionId} is not distinct from ${grant.subscriptionId}`) };
}

/** Undoes `reverseInvoice`, for a dispute the bank decided for us: the period is paid again, with the credits it brought. */
export async function restoreInvoice(db: Db, invoiceId: string): Promise<void> {
  const [was] = await db.delete(billingReversals).where(and(eq(billingReversals.invoiceId, invoiceId), like(billingReversals.reason, 'charge.dispute.%'))).returning();
  if (!was?.periodStart) return;
  const grant = await grantOf(db, was);
  // All that `reverseInvoice` revoked: another invoice's grant for the same period too.
  if (grant) await db.update(creditLedger).set({ revokedAt: null }).where(and(grant.sameSubscription, eq(creditLedger.periodStart, was.periodStart), sql`not exists (select 1 from billing_reversals r where r.workspace_id = ${outer(creditLedger.workspaceId)} and r.period_start = ${outer(creditLedger.periodStart)})`));
}

/** Credits already granted for the period that starts at `start`, revoked ones included (a reversed period gets no
    fresh grant). */
export async function grantedFor(db: Db, workspaceId: string, start: Date): Promise<number> {
  const [row] = await db.select({ total: sql<string>`coalesce(sum(${creditLedger.credits}), 0)` }).from(creditLedger)
    .where(and(eq(creditLedger.workspaceId, workspaceId), isPlanGrant, eq(creditLedger.periodStart, start)));
  return Number(row?.total ?? 0);
}

/** The extra-usage grant of a bought pack, keyed by its payment. */
export const packKey = (paymentIntentId: string) => `extra-pack:${paymentIntentId}`;

/** Adds extra usage (or takes it back, a support adjustment's negative credits), once per key: a bought pack or a
    support grant. */
export async function grantExtra(db: Db, grant: { workspaceId: string; userId: string | null; key: string; credits: number; cause?: string | null }): Promise<boolean> {
  const rows = await db.insert(creditLedger).values({ workspaceId: grant.workspaceId, userId: grant.userId, kind: 'grant', pool: 'extra', idempotencyKey: grant.key, credits: grant.credits, cause: grant.cause ?? null })
    .onConflictDoNothing({ target: creditLedger.idempotencyKey }).returning({ id: creditLedger.id });
  return rows.length === 1;
}

/** Pauses a workspace's extra usage for a refunded or disputed payment of it, once per Stripe event. Nothing is
    taken back: a teammate looks at it and adjusts by hand (Median's adjustExtraUsage, resumeExtraUsage). */
export async function pauseExtra(db: Db, pause: { eventId: string; workspaceId: string; userId: string | null; paymentIntentId: string; reason: string }): Promise<boolean> {
  const rows = await db.insert(extraUsagePauses).values(pause).onConflictDoNothing().returning({ id: extraUsagePauses.eventId });
  return rows.length === 1;
}

/** Resolves the workspace's pauses a teammate names (their payments, or every pause open now), once per support call:
    a replayed call (the same `call`) resolves nothing, whatever paused since. Returns the payments resolved and
    whether this call had already run. */
export async function resumeExtra(db: Db, workspaceId: string, which: { payments: string[] | 'all'; by: string; call: string }): Promise<{ resolved: string[]; replay: boolean }> {
  const [done] = await db.select({ id: extraUsagePauses.eventId }).from(extraUsagePauses)
    .where(and(eq(extraUsagePauses.workspaceId, workspaceId), eq(extraUsagePauses.resolvedCall, which.call))).limit(1);
  if (done) return { resolved: [], replay: true };
  const rows = await db.update(extraUsagePauses).set({ resolvedAt: sql`now()`, resolvedBy: which.by, resolvedCall: which.call })
    .where(and(eq(extraUsagePauses.workspaceId, workspaceId), isNull(extraUsagePauses.resolvedAt),
      which.payments === 'all' ? undefined : inArray(extraUsagePauses.paymentIntentId, which.payments.length ? which.payments : [''])))
    .returning({ payment: extraUsagePauses.paymentIntentId });
  return { resolved: [...new Set(rows.map(row => row.payment ?? ''))], replay: false };
}

/** The open pauses of a workspace's extra usage: which payment, which Stripe event, why, since when. */
export async function extraPauses(db: Db, workspaceId: string) {
  return db.select({ payment: extraUsagePauses.paymentIntentId, event: extraUsagePauses.eventId, reason: extraUsagePauses.reason, at: extraUsagePauses.createdAt }).from(extraUsagePauses)
    .where(and(eq(extraUsagePauses.workspaceId, workspaceId), isNull(extraUsagePauses.resolvedAt))).orderBy(extraUsagePauses.createdAt);
}

/** Support's adjustments of a workspace's extra usage, with the payment each settles. */
export async function extraAdjustments(db: Db, workspaceId: string) {
  return db.select({ cause: creditLedger.cause, credits: creditLedger.credits, at: creditLedger.createdAt }).from(creditLedger)
    .where(and(eq(creditLedger.workspaceId, workspaceId), eq(creditLedger.pool, 'extra'), sql`${creditLedger.idempotencyKey} like 'adjust:%'`)).orderBy(creditLedger.createdAt);
}

/** Whether a payment of extra usage was ever refunded or disputed (resolved or not). */
export async function everPaused(db: Db, workspaceId: string, paymentIntentId: string): Promise<boolean> {
  const [row] = await db.select({ id: extraUsagePauses.eventId }).from(extraUsagePauses)
    .where(and(eq(extraUsagePauses.workspaceId, workspaceId), eq(extraUsagePauses.paymentIntentId, paymentIntentId))).limit(1);
  return Boolean(row);
}

/** Moves the unspent part of old support goodwill grants (made when goodwill was plan credits, keys `goodwill:…`)
    into extra usage, once per grant: the plan grant keeps what its period spent of it, a new extra grant
    (`extra-from:<key>`) holds the rest. Plan credits are spent first, so a period's goodwill is unspent up to what
    the period has left. Ended periods count too: goodwill never should have expired. An account with a request
    still running is skipped (what its hold releases isn't known yet) and listed, to run again later. Idempotent. */
export async function migrateGoodwill(data: { tx: <T>(fn: (tx: Db) => Promise<T>) => Promise<T>; db: Db }, unit: number): Promise<{ moved: Array<{ userId: string | null; key: string; moved: number }>; skipped: string[] }> {
  const grants = await data.db.select({ workspaceId: creditLedger.workspaceId, userId: creditLedger.userId, key: creditLedger.idempotencyKey }).from(creditLedger)
    .where(and(isPlanGrant, sql`${creditLedger.idempotencyKey} like 'goodwill:%'`, isNull(creditLedger.revokedAt)))
    .orderBy(creditLedger.createdAt);
  const moved: Array<{ userId: string | null; key: string; moved: number }> = [];
  const skipped = new Set<string>();
  for (const { workspaceId, userId, key } of grants) {
    const result = await data.tx(async (tx) => {
      await lockBalance(tx, workspaceId);
      const [running] = await tx.select({ id: creditLedger.id }).from(creditLedger).where(and(eq(creditLedger.workspaceId, workspaceId), eq(creditLedger.kind, 'hold'))).limit(1);
      if (running) { skipped.add(userId ?? workspaceId); return 0; }
      const [grant] = await tx.select().from(creditLedger).where(eq(creditLedger.idempotencyKey, key)).limit(1);
      if (!grant || grant.pool !== 'plan' || grant.revokedAt || !grant.periodStart || !grant.periodEnd) return 0;
      const left = Math.max(0, Math.floor((await periodBalance(tx, workspaceId, { start: grant.periodStart, end: grant.periodEnd }, unit)).remainingNano / unit));
      const unspent = Math.min(grant.credits, left);
      if (unspent <= 0) return 0;
      if (!await grantExtra(tx, { workspaceId, userId, key: `extra-from:${key}`, credits: unspent })) return 0;
      await tx.update(creditLedger).set({ credits: grant.credits - unspent }).where(eq(creditLedger.id, grant.id));
      return unspent;
    });
    if (result > 0) moved.push({ userId, key, moved: result });
  }
  return { moved, skipped: [...skipped] };
}
