/* What happens to footage nobody pays for any more. Storage within a plan goes on for 30 days after the plan stops (7 when a
   payment is disputed), and extra storage until what was paid for it is used up. Its people are reminded more than once.
   Then footage goes, only as much as isn't paid for: what is held for deletion first, then files only old versions
   use, then the rest, from the projects changed longest ago. The edit, its history and the extensions are never touched,
   and until a file goes everyone in its project can download it.

   This takes people's work, so whatever is unclear keeps it:
   - A lapse is counted from when a run first saw it, and starts over if nobody looked for two days.
   - Nothing goes before two reminders arrived, the first at least a week before, the last at least a day.
   - Every file is written down, and logged, a day before it goes, and must still be due then.
   - Stripe is asked first, whatever our own records say, and again before the bytes go. No answer keeps everything.
   - `STORAGE_REMOVAL` must be `1`. Without it nobody is reminded, so nothing can go: this only logs what it would take, and
     puts back what is on its way out.
   What goes is held for two more days (`sweep.ts` deletes it after), and paying in that time puts it back. */
import { and, eq, inArray, isNotNull, isNull, sql } from 'drizzle-orm';
import { agreedBytes, lockStorage, pastPlan, paymentUnderWay, settleStorage, storageDisputed, untilEmpty } from './billing/storage';
import { idOf, liveSubscriptions, stripeClient } from './billing/stripe';
import { planById, planForPrice } from './billing/plans';
import { storageLimit, workspacePlan } from './billing/workspace-plan';
import type { Data, Db } from './db/client';
import { user } from './db/auth-schema';
import { list, rowsOf } from './db/list';
import { billingReversals, storageLapses, storagePayments, storageRemovals, stripeCustomers, workspaceMembers, workspaces } from './db/schema';
import { footageEndingEmail } from './email';
import { guestsIn, mailFrom, membersOf, record, tell } from './people';
import { HOLD_DAYS, usage } from './storage';
import { inUse } from './sync/footage';
import { pushLock } from './sync/lines';

const DAY = 86_400_000, PLAN_DAYS = 30, DISPUTED_DAYS = 7;
/** Days a file that went can still come back, out of the hold that everything taken out gets. */
const BACK_DAYS = 2;
/** The most workspaces one run takes footage from. More at once is more likely a mistake than so many who left. */
const AT_ONCE = 20;
const AERO = planById('aero').includes.storageBytes;
type Lapse = typeof storageLapses.$inferSelect;
const ago = (days: number) => new Date(Date.now() - days * DAY);

/** One file of a workspace, as it was before a lapse took it. */
interface File { sha256: string; size: number; /** Held for deletion already. */ held: boolean; /** Sent, and in no version yet. */ leased: boolean; planned: Date | null; done: boolean }
/** Every file, in the order they would go. */
async function filesOf(tx: Db, workspaceId: string): Promise<File[]> {
  // One that was sent again since, or is deleted, is none of ours any more.
  await tx.execute(sql`delete from storage_removals r where r.workspace_id = ${workspaceId}::uuid and r.done_at is not null and not exists (select 1 from workspace_media w where w.workspace_id = r.workspace_id and w.sha256 = r.sha256 and w.removed_at is not null)`);
  const used = await inUse(tx, workspaceId);
  const files = rowsOf<{ sha256: string; size: string; held: boolean; leased: boolean; planned: string | null; done: boolean }>(await tx.execute(sql`select w.sha256, w.size, (case when r.done_at is null then w.removed_at else r.held_since end) is not null as held, w.leased_until is not null as leased, r.planned_at as planned, r.done_at is not null as done
    from workspace_media w left join storage_removals r on r.workspace_id = w.workspace_id and r.sha256 = w.sha256
    left join lateral (select max(p.updated_at) as at from project_media m join projects p on p.id = m.project_id and p.workspace_id = w.workspace_id where m.sha256 = w.sha256) changed on true
    where w.workspace_id = ${workspaceId}::uuid order by changed.at nulls first, w.size, w.sha256`)).map((file) => ({ ...file, size: Number(file.size), planned: file.planned ? new Date(file.planned) : null }));
  // What went already stays first, or a project saved meanwhile would have it change places with another file.
  const rank = (file: File) => (file.held || file.leased ? 0 : used.has(file.sha256) ? 2 : 1) - (file.done ? 3 : 0);
  return files.sort((a, b) => rank(a) - rank(b));
}
/** The first of them that make up `bytes`, less any that needn't go because a larger one does. */
function first(files: File[], bytes: number): File[] {
  const going: File[] = [];
  for (const file of files) { if (bytes <= 0) break; going.push(file); bytes -= file.size; }
  return going.reverse().filter(({ size }) => { const spare = bytes + size <= 0; if (spare) bytes += size; return !spare; });
}

/** Whether its people were told often and early enough, or there is nobody left to tell. */
const told = (lapse: Lapse, people: number) => !people || lapse.told >= 2 && lapse.firstToldAt! <= ago(7) && lapse.toldAt! <= ago(1);
const due = (lapse: Lapse | undefined, at = Date.now()) => lapse !== undefined && lapse.dueAt.getTime() <= at;

interface Look { lapses: Lapse[]; /** Whether anything of it is out, and could come back. */ out: boolean; members: string[]; guests: string[]; /** Not paid for, whether due yet or not. */ over: number; /** What to take now, and what goes back. */ take: File[]; back: File[]; /** Written down now. */ planned: File[] }
/** Looks at one workspace, under its storage lock: begins, moves or ends its lapses, and works out what they come to. */
async function look(tx: Db, workspaceId: string): Promise<Look> {
  const { used: all, uploading } = await usage(tx, workspaceId), balance = await settleStorage(tx, workspaceId, all);
  // An upload that isn't finished goes by itself, within days: no file goes for it.
  const used = all - uploading;
  const limit = await storageLimit(tx, workspaceId), past = pastPlan(used);
  const before = new Map((await tx.select().from(storageLapses).where(eq(storageLapses.workspaceId, workspaceId))).map((row) => [row.part, row]));
  const renews = await workspacePlan(tx, workspaceId) === 'aero' && await agreedBytes(tx, workspaceId) !== null && !(await paymentUnderWay(tx, workspaceId))?.trouble && !await storageDisputed(tx, workspaceId);
  const [known] = await tx.select({ sha: storageRemovals.sha256 }).from(storageRemovals).where(eq(storageRemovals.workspaceId, workspaceId)).limit(1);
  // Nearly every workspace, nearly always.
  if (limit >= Math.min(used, AERO) && (past === 0 || renews) && !before.size && !known) return { lapses: [], out: false, members: [], guests: [], over: 0, take: [], back: [], planned: [] };
  const files = await filesOf(tx, workspaceId), footage = files.length > 0, disputed = await planDisputed(tx, workspaceId), now = new Date(), lapses: Lapse[] = [];

  /** Keeps one part's row as it should be: `ends` is when it may go, by today's figures. */
  const lapse = async (part: Lapse['part'], over: boolean, ends: (since: Date) => Date, sooner: boolean) => {
    const row = before.get(part), which = and(eq(storageLapses.workspaceId, workspaceId), eq(storageLapses.part, part));
    if (!over) { if (row) await tx.delete(storageLapses).where(which); return; }
    // Nobody looked for days: what happened meanwhile isn't known. A smaller plan than when it began is a plan that stopped since.
    const fresh = !row || row.seenAt < ago(2) || limit < row.limitBytes, since = fresh ? now : row.since;
    // Never sooner than a day people were told, or that was agreed with them.
    let dueAt = new Date(Math.max(ends(since).getTime(), fresh && row ? row.dueAt.getTime() : 0));
    // People were told a day: it comes sooner only for money that went back, and never within a week.
    if (!fresh && dueAt < row.dueAt) dueAt = sooner && !row.disputed ? new Date(Math.min(row.dueAt.getTime(), Math.max(dueAt.getTime(), now.getTime() + 7 * DAY))) : row.dueAt;
    const values = { since, dueAt, limitBytes: Math.max(limit, fresh ? 0 : row.limitBytes), disputed: sooner, seenAt: now, ...(fresh && { told: 0, firstToldAt: null, toldAt: null }) };
    const [saved] = await tx.insert(storageLapses).values({ workspaceId, part, ...values }).onConflictDoUpdate({ target: [storageLapses.workspaceId, storageLapses.part], set: values }).returning();
    lapses.push(saved!);
  };
  // Objects count too, and never go: only footage past the plan is anyone's to lose.
  await lapse('plan', limit < Math.min(used, AERO) && footage, (since) => new Date(since.getTime() + (disputed ? DISPUTED_DAYS : PLAN_DAYS) * DAY), disputed);
  await lapse('extra', past > 0 && !renews && footage, (since) => new Date(Math.max(since.getTime() + 7 * DAY, untilEmpty(balance, past).getTime())), await storageDisputed(tx, workspaceId));

  const members = await membersOf(tx, workspaceId), guests = (await guestsIn(tx, workspaceId)).filter((id) => !members.includes(id)), of = (part: Lapse['part']) => lapses.find((row) => row.part === part);
  /** What isn't paid for: all of it, or only what is due by then. */
  const unpaid = (by: number | null) => {
    const plan = of('plan'), extra = of('extra');
    const kept = (plan && (by === null || due(plan, by)) ? limit : AERO) + (extra && (by === null || due(extra, by) && (by > Date.now() || balance <= 0)) ? 0 : past);
    return Math.max(0, used - kept);
  };
  const ready = lapses.every((row) => !due(row) || told(row, members.length + guests.length));
  const going = ready ? first(files, unpaid(Date.now())) : [], soon = new Set(first(files, unpaid(Date.now() + 2 * DAY)).concat(going).map(({ sha256 }) => sha256)), goes = new Set(going.map(({ sha256 }) => sha256));
  const planned = files.filter(({ sha256, planned }) => soon.has(sha256) && !planned);
  if (planned.length) await tx.insert(storageRemovals).values(planned.map(({ sha256, size }) => ({ workspaceId, sha256, size }))).onConflictDoNothing();
  const spared = files.filter(({ sha256, planned, done }) => planned && !done && !soon.has(sha256));
  if (spared.length) await tx.delete(storageRemovals).where(and(eq(storageRemovals.workspaceId, workspaceId), inArray(storageRemovals.sha256, spared.map(({ sha256 }) => sha256)), isNull(storageRemovals.doneAt)));
  return { lapses, out: files.some(({ done }) => done), members, guests, over: unpaid(null), planned, take: going.filter(({ planned, done }) => !done && planned && planned <= ago(1)), back: files.filter(({ sha256, done }) => done && !goes.has(sha256)) };
}

/** Whether the plan stopped because its payment is disputed. */
async function planDisputed(db: Db, workspaceId: string): Promise<boolean> {
  const [row] = rowsOf<{ disputed: boolean }>(await db.execute(sql`select r.reason like 'charge.dispute.%' as disputed from billing_reversals r where r.workspace_id = ${workspaceId}::uuid and r.period_start is not null
    and r.period_start >= (select max(s.current_period_start) from subscriptions s where s.workspace_id = r.workspace_id) order by r.created_at desc limit 1`));
  return row?.disputed ?? false;
}

/** Marks files as taken out, with only `BACK_DAYS` of their hold left; or as they were before that. */
async function mark(tx: Db, workspaceId: string, files: File[], out: boolean): Promise<void> {
  const shas = files.map(({ sha256 }) => sha256), these = sql`w.workspace_id = ${workspaceId}::uuid and w.sha256 in ${list(shas)}`;
  if (out) {
    await tx.execute(sql`update storage_removals r set done_at = now(), held_since = w.removed_at from workspace_media w where r.workspace_id = w.workspace_id and r.sha256 = w.sha256 and r.done_at is null and ${these}`);
    await tx.execute(sql`update workspace_media w set removed_at = least(w.removed_at, now() - make_interval(days => ${HOLD_DAYS - BACK_DAYS})) where ${these}`);
  } else {
    await tx.execute(sql`update workspace_media w set removed_at = r.held_since from storage_removals r where r.workspace_id = w.workspace_id and r.sha256 = w.sha256 and r.done_at is not null and ${these}`);
    await tx.execute(sql`delete from storage_removals w where ${these}`);
  }
  const shown = files.filter(({ held }) => !held).map(({ sha256 }) => sha256), [from, to] = out ? ['stored', 'removed'] : ['removed', 'stored'];
  await tx.execute(sql`update project_media m set state = ${to}::media_state from projects p where p.id = m.project_id and p.workspace_id = ${workspaceId}::uuid and m.state = ${from}::media_state and m.sha256 in ${list(shown)}`);
}

const bytesOf = (files: File[]) => files.reduce((sum, { size }) => sum + size, 0);
async function nameOf(db: Db, workspaceId: string) {
  const [row] = await db.select({ id: workspaces.id, name: workspaces.name }).from(workspaces).where(eq(workspaces.id, workspaceId)).limit(1);
  return row!;
}

/** Tells everyone, and the log. How much a workspace holds isn't a guest's to know. */
async function announce(tx: Db, workspaceId: string, { members, guests }: Pick<Look, 'members' | 'guests'>, what: 'footage_ending' | 'footage_removed' | 'footage_back', bytes: number, on: Date, reason?: Lapse['part']): Promise<void> {
  const workspace = await nameOf(tx, workspaceId), at = on.toISOString(), detail = { workspace, ...(reason && { reason }), footage: { at } };
  await tell(tx, members, what, { ...detail, footage: { at, bytes } });
  await tell(tx, guests, what, detail);
  if (what !== 'footage_ending') await record(tx, workspaceId, null, what, { ...detail, footage: { at, bytes } });
}

/** Puts back what a lapse took, as far as it is paid for again. Whoever hears of a payment may call it. */
export async function putBack(data: Data, workspaceId: string, everything = false): Promise<void> {
  const [out] = await data.db.select({ sha: storageRemovals.sha256 }).from(storageRemovals).where(and(eq(storageRemovals.workspaceId, workspaceId), isNotNull(storageRemovals.doneAt))).limit(1);
  if (!out) return;
  await data.tx(async (tx) => {
    await lockStorage(tx, workspaceId);
    await pushLock(tx, workspaceId);
    const { back, ...who } = await look(tx, workspaceId), files = everything ? (await filesOf(tx, workspaceId)).filter(({ done }) => done) : back;
    if (!files.length) return;
    await mark(tx, workspaceId, files, false);
    await announce(tx, workspaceId, who, 'footage_back', bytesOf(files), new Date());
  });
}

/** The scheduled run, before anything stored is swept. */
export async function runLapses(data: Data, env: CloudflareBindings): Promise<void> {
  const on = env.STORAGE_REMOVAL === '1';
  // Suspended ones stay whole, for whoever looks into them. In any order, so that a run cut short starts elsewhere the next time.
  const some = rowsOf<{ id: string }>(await data.db.execute(sql`select w.id from workspaces w where w.suspended_at is null and (exists (select 1 from workspace_media m where m.workspace_id = w.id) or exists (select 1 from storage_lapses l where l.workspace_id = w.id)) order by random()`));
  let taken = 0;
  for (const { id } of some) {
    try {
      const seen = await data.tx(async (tx) => { await lockStorage(tx, id); return look(tx, id); });
      if (seen.planned.length) console.warn(on ? 'storage: to be removed' : 'storage: would be removed', { workspace: id, files: seen.planned.length, bytes: bytesOf(seen.planned), due: seen.lapses.map(({ part, dueAt }) => `${part} ${dueAt.toISOString()}`) });
      await putBack(data, id, !on);
      if (!on) continue;
      for (const lapse of seen.lapses) await remind(data, env, lapse, seen);
      if (!seen.take.length && !seen.out) continue;
      const holds = await paidAtStripe(data.db, env, id);
      if (holds) { console.error('storage: Stripe says it is paid for', { workspace: id, why: holds }); await putBack(data, id, true); continue; }
      await data.db.update(storageRemovals).set({ confirmedAt: new Date() }).where(and(eq(storageRemovals.workspaceId, id), isNotNull(storageRemovals.doneAt)));
      if (!seen.take.length) continue;
      if (taken === AT_ONCE) { console.error('storage: more workspaces to take footage from than one run may', id); continue; }
      if (await take(data, id)) taken++;
    } catch (error) { console.error('storage: lapse', id, (error as Error)?.name); }
  }
}

/** Takes out what is due, looked at again now that Stripe has answered. */
async function take(data: Data, workspaceId: string): Promise<boolean> {
  return data.tx(async (tx) => {
    await lockStorage(tx, workspaceId);
    // No push may start to use a file between the look and the removal.
    await pushLock(tx, workspaceId);
    const { take, ...who } = await look(tx, workspaceId);
    if (!take.length) return false;
    await mark(tx, workspaceId, take, true);
    await announce(tx, workspaceId, who, 'footage_removed', bytesOf(take), new Date(Date.now() + BACK_DAYS * DAY));
    console.warn('storage: removed', { workspace: workspaceId, files: take.length, bytes: bytesOf(take) });
    return true;
  });
}

/** Reminds everyone in the workspace and its projects: when it begins, a week before, and two days before. It counts once
    an owner's mail was taken too. */
async function remind(data: Data, env: CloudflareBindings, lapse: Lapse, { members, guests, over }: Look): Promise<void> {
  const { workspaceId, part, dueAt, toldAt } = lapse, now = Date.now(), left = dueAt.getTime() - now, last = toldAt?.getTime() ?? 0;
  const next = left > 7 * DAY ? 0 : dueAt.getTime() - (left > 2 * DAY ? 7 : 2) * DAY;
  // Late, whatever was missed is made up for, a day apart.
  if (!members.length && !guests.length || toldAt && (last > now - DAY || last >= next && !(left <= DAY && lapse.told < 2))) return;
  const { db } = data, { name } = await nameOf(db, workspaceId), on = new Date(Math.max(dueAt.getTime(), (lapse.firstToldAt?.getTime() ?? now) + 7 * DAY, now + DAY));
  const owners = new Set((await db.select({ id: workspaceMembers.userId }).from(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.role, 'owner')))).map(({ id }) => id));
  const people = await db.select({ id: user.id, email: user.email }).from(user).where(inArray(user.id, [...members, ...guests]));
  const write = (id: string, email: string) => mailFrom(db, env, email, footageEndingEmail(name, { why: part, on, bytes: guests.includes(id) ? null : over, owner: owners.has(id) }));
  let reached = owners.size === 0;
  for (const { id, email } of people) if (owners.has(id)) reached = await write(id, email) || reached;
  if (!reached) return;
  // Everyone else by mail once, with the last reminder that leaves time to act.
  if (left <= 7 * DAY && last < dueAt.getTime() - 7 * DAY) for (const { id, email } of people) if (!owners.has(id)) await write(id, email);
  await data.tx(async (tx) => {
    await announce(tx, workspaceId, { members, guests }, 'footage_ending', over, on, part);
    await tx.update(storageLapses).set({ told: sql`${storageLapses.told} + 1`, firstToldAt: lapse.firstToldAt ?? new Date(), toldAt: new Date() }).where(and(eq(storageLapses.workspaceId, workspaceId), eq(storageLapses.part, part)));
  });
}

/** Why Stripe says a workspace is paid for when our records don't, or null. Throws when it doesn't answer. */
async function paidAtStripe(db: Db, env: CloudflareBindings, workspaceId: string): Promise<string | null> {
  const [row] = await db.select({ customer: stripeCustomers.stripeCustomerId }).from(stripeCustomers).where(eq(stripeCustomers.workspaceId, workspaceId)).limit(1);
  if (!row) return null;
  const stripe = stripeClient(env), limit = await storageLimit(db, workspaceId);
  for (const sub of await liveSubscriptions(stripe, row.customer)) {
    const plan = sub.items.data.map(({ price }) => planForPrice(env, price)).find((one) => one !== null), latest = idOf(sub.latest_invoice);
    if (!plan || plan.includes.storageBytes <= limit || sub.status !== 'active' && sub.status !== 'trialing') continue;
    // Active is paid for, unless that money went back.
    const [back] = latest === null ? [] : await db.select({ id: billingReversals.invoiceId }).from(billingReversals).where(eq(billingReversals.invoiceId, latest)).limit(1);
    if (!back) return `${sub.id} is ${plan.name}, and ${sub.status}`;
  }
  const since = Math.floor(ago(60).getTime() / 1000);
  for (const invoice of await stripe.invoices.list({ customer: row.customer, status: 'paid', created: { gte: since }, limit: 100 }).autoPagingToArray({ limit: 1000 })) {
    if (!invoice.metadata?.storage_payment) continue;
    const [known] = await db.select({ id: storagePayments.id }).from(storagePayments).where(and(eq(storagePayments.invoiceId, invoice.id!), eq(storagePayments.state, 'paid'))).limit(1);
    if (!known) return `${invoice.id} is paid`;
  }
  return null;
}

/** Gives a workspace so many more days, from now or from the day it was told, and brings back what went. For someone we agreed
    it with. Null when it isn't about to lose anything. */
export async function keepLonger(data: Data, workspaceId: string, days: number): Promise<Date | null> {
  const until = await data.tx(async (tx) => {
    await lockStorage(tx, workspaceId);
    const rows = await tx.select().from(storageLapses).where(eq(storageLapses.workspaceId, workspaceId));
    for (const { part, dueAt } of rows) await tx.update(storageLapses).set({ dueAt: new Date(Math.max(dueAt.getTime(), Date.now()) + days * DAY) }).where(and(eq(storageLapses.workspaceId, workspaceId), eq(storageLapses.part, part)));
    return rows.length ? (await endingOf(tx, workspaceId))!.at : null;
  });
  if (until) await putBack(data, workspaceId);
  return until ? new Date(until) : null;
}

/** What a workspace is about to lose, for its members to see; null when nothing. */
export async function endingOf(db: Db, workspaceId: string): Promise<{ at: string; why: Lapse['part'] } | null> {
  const [next] = await db.select().from(storageLapses).where(eq(storageLapses.workspaceId, workspaceId)).orderBy(storageLapses.dueAt).limit(1);
  return next ? { at: next.dueAt.toISOString(), why: next.part } : null;
}
