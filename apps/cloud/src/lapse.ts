/* What happens to footage nobody pays for any more. Storage within a plan goes on for 30 days after the plan stops (7 when a
   payment is disputed), and extra storage until what was paid for it is used up. Its people are reminded more than once.
   Then footage goes, only as much as isn't paid for: what is held for deletion first, then files only old versions
   use, then the rest, from the projects changed longest ago. The edit, its history and the extensions are never touched,
   and until a file goes everyone in its project can download it. The videos of review links are files like these. On a plan
   without links they go first, all of them, whatever room there is; what clients wrote on them stays.

   This takes people's work, so whatever is unclear keeps it:
   - A lapse is counted from when a run first saw it, and starts over if nobody looked for two days.
   - Nothing goes before two reminders arrived, the first at least a week before, the last at least a day.
   - Every file is written down, and logged, a day before it goes, and must still be due then.
   - Stripe is asked each time, before anyone is reminded, before a file goes and before its bytes do, and our records are put
     right by what it says (`askStripe`). No answer keeps everything.
   - `STORAGE_REMOVAL` must be `1`. Without it nobody is reminded, so nothing can go: this only logs what it would take, and
     puts back what is on its way out.
   What goes is held for two more days (`sweep.ts` deletes it after), and paying in that time puts it back. */
import { and, desc, eq, gte, inArray, isNotNull, isNull, sql } from 'drizzle-orm';
import { forgetPast, keepPaid, lockStorage, pastOfNow, renews, settleStorage, storageDisputed, untilEmpty } from './billing/storage';
import { currentSubscription } from './billing/ledger';
import { askStripe } from './billing/webhook';
import { canLink, storageLimit, workspacePlan } from './billing/workspace-plan';
import type { Data, Db } from './db/client';
import { user } from './db/auth-schema';
import { list, rowsOf } from './db/list';
import { billingReversals, storageLapses, storageRemovals, workspaceMembers, workspaces } from './db/schema';
import { blocked, footageEndingEmail } from './email';
import { keepMedia } from './media/store';
import { linksChanged } from './reviews/files';
import { guestsIn, mailFrom, membersOf, record, tell } from './people';
import { HOLD_DAYS, usage } from './storage';
import { inUse } from './sync/footage';
import { pushLock } from './sync/lines';

const DAY = 86_400_000, PLAN_DAYS = 30, DISPUTED_DAYS = 7;
/** Days a file that went can still come back, out of the hold that everything taken out gets. */
const BACK_DAYS = 2;
/** The most workspaces one run takes footage from. More at once is more likely a mistake than so many who left. */
const AT_ONCE = 20;
type Lapse = typeof storageLapses.$inferSelect;
const ago = (days: number) => new Date(Date.now() - days * DAY);

/** One file of a workspace, as it was before a lapse took it. A review link's video goes by its id in place of a hash: the
    same bytes may be a project's too, and are kept twice. */
interface File { sha256: string; review: boolean; size: number; /** Held for deletion already. */ held: boolean; /** Sent, and in no version yet. */ leased: boolean; planned: Date | null; done: boolean }
/** Every file, in the order they would go. `linked`: whether its plan has review links. */
async function filesOf(tx: Db, workspaceId: string, linked: boolean): Promise<File[]> {
  const used = await inUse(tx, workspaceId);
  type Row = Omit<File, 'size' | 'planned'> & { size: string; planned: string | null };
  // At a link, what its client sees first is what is used.
  const videos = rowsOf<Row & { newest: boolean }>(await tx.execute(sql`select f.id::text as sha256, f.size, true as review, false as held, f.leased_until is not null as leased, s.planned_at as planned, s.done_at is not null as done,
      exists (select 1 from review_videos v where v.review_id = r.id and v.file_id = f.id and not exists (select 1 from review_videos later where later.review_id = r.id and later.number > v.number and later.state = 'ready')) as newest
    from review_files f join reviews r on r.id = f.review_id left join storage_removals s on s.workspace_id = r.workspace_id and s.sha256 = f.id::text
    where r.workspace_id = ${workspaceId}::uuid and f.kind = 'video' order by f.created_at, f.id`));
  for (const { sha256, newest } of videos) if (newest) used.add(sha256);
  const files = rowsOf<Row>(await tx.execute(sql`select w.sha256, w.size, false as review, (case when r.done_at is null then w.removed_at else r.held_since end) is not null as held, w.leased_until is not null as leased, r.planned_at as planned, r.done_at is not null as done
    from workspace_media w left join storage_removals r on r.workspace_id = w.workspace_id and r.sha256 = w.sha256
    left join lateral (select max(p.updated_at) as at from project_media m join projects p on p.id = m.project_id and p.workspace_id = w.workspace_id where m.sha256 = w.sha256) changed on true
    where w.workspace_id = ${workspaceId}::uuid order by changed.at nulls first, w.size, w.sha256`)).concat(videos).map((file) => ({ ...file, size: Number(file.size), planned: file.planned ? new Date(file.planned) : null }));
  // What went already stays first, or a project saved meanwhile would have it change places with another file.
  const rank = (file: File) => file.review && !linked ? -4 : (file.held || file.leased ? 0 : used.has(file.sha256) ? 2 : 1) - (file.done ? 3 : 0);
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

interface Look { lapses: Lapse[]; /** Whether anything of it is out, and could come back. */ out: boolean; members: string[]; guests: string[]; /** Not paid for, whether due yet or not. */ over: { bytes: number; files: File[] }; /** What to take now, and what goes back. */ take: File[]; back: File[]; /** Written down now. */ planned: File[] }
/** Looks at one workspace, under its storage lock: begins, moves or ends its lapses, and works out what they come to. `paid`:
    a payment asks, not the scheduled run, so that a lapse may only end, and nothing more is written down to go. */
async function look(tx: Db, env: CloudflareBindings, workspaceId: string, paid = false): Promise<Look> {
  // One that was sent again since, or is deleted, is none of ours any more.
  const gone = rowsOf<{ size: string }>(await tx.execute(sql`delete from storage_removals r where r.workspace_id = ${workspaceId}::uuid and r.done_at is not null and not exists (select 1 from workspace_media w where w.workspace_id = r.workspace_id and w.sha256 = r.sha256 and w.removed_at is not null)
    and not exists (select 1 from review_files f where f.id::text = r.sha256 and f.review_id is not null and f.taken_at is not null) returning r.size`));
  if (gone.length) await forgetPast(tx, workspaceId, gone.reduce((sum, { size }) => sum + Number(size), 0));
  const { used: all, uploading } = await usage(tx, workspaceId), settled = await settleStorage(tx, workspaceId, all), { balance } = settled;
  // An upload that isn't finished goes by itself, within days: no file goes for it.
  const used = all - uploading;
  const limit = await storageLimit(tx, workspaceId), linked = canLink(await workspacePlan(tx, workspaceId));
  const sent = !linked && rowsOf(await tx.execute(sql`select 1 from review_files f join reviews r on r.id = f.review_id where r.workspace_id = ${workspaceId}::uuid and f.kind = 'video' limit 1`)).length > 0;
  const before = new Map((await tx.select().from(storageLapses).where(eq(storageLapses.workspaceId, workspaceId))).map((row) => [row.part, row]));
  let past = settled.past(used);
  if (!past && used > limit && due(before.get('plan')) && await keepPaid(tx, workspaceId, all - limit)) past = used - limit;
  /** The plan's part: `past` is what is paid for beside it. */
  const inPlan = used - past, goesOn = past === 0 || await renews(tx, env, workspaceId);
  const [known] = await tx.select({ sha: storageRemovals.sha256 }).from(storageRemovals).where(eq(storageRemovals.workspaceId, workspaceId)).limit(1);
  // Nearly every workspace, nearly always.
  if (limit >= inPlan && !sent && goesOn && !before.size && !known) return { lapses: [], out: false, members: [], guests: [], over: { bytes: 0, files: [] }, take: [], back: [], planned: [] };
  const files = await filesOf(tx, workspaceId, linked), footage = files.length > 0, disputed = await planDisputed(tx, workspaceId), now = new Date(), lapses: Lapse[] = [];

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
    if (paid) { lapses.push({ workspaceId, part, told: 0, firstToldAt: null, toldAt: null, ...row, ...values }); return; }
    const [saved] = await tx.insert(storageLapses).values({ workspaceId, part, ...values }).onConflictDoUpdate({ target: [storageLapses.workspaceId, storageLapses.part], set: values }).returning();
    lapses.push(saved!);
  };
  // Objects count too, and never go: only footage past the plan is anyone's to lose.
  await lapse('plan', (limit < inPlan || sent) && footage, (since) => new Date(since.getTime() + (disputed ? DISPUTED_DAYS : PLAN_DAYS) * DAY), disputed);
  // Used up, it ended then: the day people were told stays.
  await lapse('extra', !goesOn && footage, (since) => new Date(Math.max(since.getTime() + 7 * DAY, balance > 0 ? untilEmpty(balance, past).getTime() : 0)), await storageDisputed(tx, workspaceId));

  const members = await membersOf(tx, workspaceId), guests = (await guestsIn(tx, workspaceId)).filter((id) => !members.includes(id)), of = (part: Lapse['part']) => lapses.find((row) => row.part === part);
  /** What isn't paid for: all of it, or only what is due by then. Without links in the plan, first all that was sent to them. */
  const unpaid = (by: number | null) => {
    const plan = of('plan'), extra = of('extra'), over = plan && (by === null || due(plan, by));
    const kept = (over ? limit : inPlan) + (extra && (by === null || due(extra, by) && (by > Date.now() || balance <= 0)) ? 0 : past);
    const videos = over && !linked ? files.filter(({ review }) => review) : [];
    return { bytes: Math.max(0, used - kept, bytesOf(videos)), files: videos.concat(first(files.filter((file) => !videos.includes(file)), used - kept - bytesOf(videos))) };
  };
  const ready = lapses.every((row) => !due(row) || told(row, members.length + guests.length));
  const going = ready ? unpaid(Date.now()).files : [], soon = new Set(unpaid(Date.now() + 2 * DAY).files.concat(going).map(({ sha256 }) => sha256)), goes = new Set(going.map(({ sha256 }) => sha256));
  const planned = paid ? [] : files.filter(({ sha256, planned }) => soon.has(sha256) && !planned);
  if (planned.length) await tx.insert(storageRemovals).values(planned.map(({ sha256, size }) => ({ workspaceId, sha256, size }))).onConflictDoNothing();
  const spared = files.filter(({ sha256, planned, done }) => planned && !done && !soon.has(sha256));
  if (spared.length) await tx.delete(storageRemovals).where(and(eq(storageRemovals.workspaceId, workspaceId), inArray(storageRemovals.sha256, spared.map(({ sha256 }) => sha256)), isNull(storageRemovals.doneAt)));
  return { lapses, out: files.some(({ done }) => done), members, guests, over: unpaid(null), planned, take: going.filter(({ planned, done }) => !done && planned && planned <= ago(1)), back: files.filter(({ sha256, done }) => done && !goes.has(sha256)) };
}

/** Whether the plan stopped because its payment is disputed. */
async function planDisputed(db: Db, workspaceId: string): Promise<boolean> {
  const sub = await currentSubscription(db, workspaceId);
  const [row] = sub ? await db.select({ reason: billingReversals.reason }).from(billingReversals).where(and(eq(billingReversals.workspaceId, workspaceId), gte(billingReversals.periodStart, sub.currentPeriodStart))).orderBy(desc(billingReversals.createdAt)).limit(1) : [];
  return row?.reason.startsWith('charge.dispute.') ?? false;
}

/** Marks files as taken out, with only `BACK_DAYS` of their hold left; or as they were before that. */
async function mark(tx: Db, workspaceId: string, files: File[], out: boolean): Promise<void> {
  const videos = files.filter(({ review }) => review).map(({ sha256 }) => sha256);
  if (videos.length) {
    await tx.execute(sql`update review_files set taken_at = ${out ? sql`now()` : null} where id::text in ${list(videos)}`);
    if (out) await tx.execute(sql`update storage_removals set done_at = now() where workspace_id = ${workspaceId}::uuid and done_at is null and sha256 in ${list(videos)}`);
    await linksChanged(tx, sql`r.id in (select review_id from review_files where id::text in ${list(videos)})`);
  }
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
  // Sent again meanwhile, it has a lease no project needs any more.
  if (!out) await keepMedia(tx, workspaceId, shown);
}

const bytesOf = (files: File[]) => files.reduce((sum, { size }) => sum + size, 0);
async function nameOf(db: Db, workspaceId: string) {
  const [row] = await db.select({ id: workspaces.id, name: workspaces.name }).from(workspaces).where(eq(workspaces.id, workspaceId)).limit(1);
  return row!;
}

/** Whether videos at review links are among `files`, or all of them. */
const sentToo = (files: Look['over']['files']) => files.some(({ review }) => review) ? files.every(({ review }) => review) ? 'only' as const : 'too' as const : undefined;
/** Tells everyone, and the log. How much a workspace holds isn't a guest's to know. */
async function announce(tx: Db, workspaceId: string, { members, guests }: Pick<Look, 'members' | 'guests'>, what: 'footage_ending' | 'footage_removed' | 'footage_back', { bytes, files }: Look['over'], on: Date, reason?: Lapse['part']): Promise<void> {
  const workspace = await nameOf(tx, workspaceId), at = on.toISOString(), sent = sentToo(files), footage = { at, ...(sent && { sent }) }, detail = { workspace, ...(reason && { reason }), footage };
  await tell(tx, members, what, { ...detail, footage: { ...footage, bytes } });
  await tell(tx, guests, what, detail);
  if (what !== 'footage_ending') await record(tx, workspaceId, null, what, { ...detail, footage: { ...footage, bytes } });
}

/** Ends a lapse that is paid for again, and puts back what it took, as far as that goes. Whoever hears of a payment may call it. */
export async function putBack(data: Data, env: CloudflareBindings, workspaceId: string, everything = false): Promise<void> {
  const [some] = rowsOf(await data.db.execute(sql`select 1 from storage_lapses where workspace_id = ${workspaceId}::uuid union all select 1 from storage_removals where workspace_id = ${workspaceId}::uuid and done_at is not null limit 1`));
  if (!some) return;
  await data.tx(async (tx) => {
    await lockStorage(tx, workspaceId);
    await pushLock(tx, workspaceId);
    const { back, ...who } = await look(tx, env, workspaceId, true), files = everything ? (await filesOf(tx, workspaceId, true)).filter(({ done }) => done) : back;
    if (!files.length) return;
    await mark(tx, workspaceId, files, false);
    await announce(tx, workspaceId, who, 'footage_back', { bytes: bytesOf(files), files }, new Date());
  });
}

/** The scheduled run, before anything stored is swept. */
export async function runLapses(data: Data, env: CloudflareBindings): Promise<void> {
  const on = env.STORAGE_REMOVAL === '1';
  // Suspended ones stay whole, for whoever looks into them. In any order, so that a run cut short starts elsewhere the next time.
  const some = rowsOf<{ id: string }>(await data.db.execute(sql`select w.id from workspaces w where w.suspended_at is null and (exists (select 1 from workspace_media m where m.workspace_id = w.id) or exists (select 1 from reviews r where r.workspace_id = w.id and r.ended_at is null) or exists (select 1 from storage_lapses l where l.workspace_id = w.id)) order by random()`));
  let taken = 0;
  for (const { id } of some) {
    try {
      const see = () => data.tx(async (tx) => { await lockStorage(tx, id); return look(tx, env, id); });
      let seen = await see();
      const { planned } = seen;
      if (seen.lapses.length || seen.out) {
        // Word of a payment can be lost for good: whether this is one is Stripe's to say.
        const paid = await askStripe(data, env, id);
        if (paid) {
          console.error('storage: Stripe says it is paid for', { workspace: id, why: paid });
          await putBack(data, env, id, true);
          await data.db.delete(storageLapses).where(eq(storageLapses.workspaceId, id));
          continue;
        }
        seen = await see(); planned.push(...seen.planned);
      }
      if (planned.length && seen.lapses.length) console.warn(on ? 'storage: to be removed' : 'storage: would be removed', { workspace: id, files: planned.length, bytes: bytesOf(planned), due: seen.lapses.map(({ part, dueAt }) => `${part} ${dueAt.toISOString()}`) });
      await putBack(data, env, id, !on);
      if (!on) continue;
      for (const lapse of seen.lapses) await remind(data, env, lapse, seen);
      if (seen.out) await data.db.update(storageRemovals).set({ confirmedAt: new Date() }).where(and(eq(storageRemovals.workspaceId, id), isNotNull(storageRemovals.doneAt)));
      if (!seen.take.length) continue;
      if (taken === AT_ONCE) { console.error('storage: more workspaces to take footage from than one run may', id); continue; }
      if (await take(data, env, id)) taken++;
    } catch (error) { console.error('storage: lapse', id, (error as Error)?.name); }
  }
}

/** Takes out what is due, looked at again now that Stripe has answered. */
async function take(data: Data, env: CloudflareBindings, workspaceId: string): Promise<boolean> {
  return data.tx(async (tx) => {
    await lockStorage(tx, workspaceId);
    // No push may start to use a file between the look and the removal.
    await pushLock(tx, workspaceId);
    const { take, ...who } = await look(tx, env, workspaceId);
    if (!take.length) return false;
    await mark(tx, workspaceId, take, true);
    await announce(tx, workspaceId, who, 'footage_removed', { bytes: bytesOf(take), files: take }, new Date(Date.now() + BACK_DAYS * DAY));
    console.warn('storage: removed', { workspace: workspaceId, files: take.length, bytes: bytesOf(take) });
    return true;
  });
}

/** Reminds everyone in the workspace and its projects: when it begins, a week before, and two days before. It counts once
    an owner's mail was taken too, for an address that surely isn't blocked. */
async function remind(data: Data, env: CloudflareBindings, lapse: Lapse, { members, guests, over }: Look): Promise<void> {
  const { workspaceId, part, dueAt, toldAt } = lapse, now = Date.now(), left = dueAt.getTime() - now, last = toldAt?.getTime() ?? 0;
  const next = left > 7 * DAY ? 0 : dueAt.getTime() - (left > 2 * DAY ? 7 : 2) * DAY;
  // Late, whatever was missed is made up for, a day apart.
  if (!members.length && !guests.length || toldAt && (last > now - DAY || last >= next && !(left <= DAY && lapse.told < 2))) return;
  const { db } = data, { name } = await nameOf(db, workspaceId), on = new Date(Math.max(dueAt.getTime(), (lapse.firstToldAt?.getTime() ?? now) + 7 * DAY, now + DAY));
  const owners = new Set((await db.select({ id: workspaceMembers.userId }).from(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.role, 'owner')))).map(({ id }) => id));
  const people = await db.select({ id: user.id, email: user.email }).from(user).where(inArray(user.id, [...members, ...guests]));
  const write = async (id: string, email: string) => await blocked(env, email) === false && mailFrom(db, env, email, footageEndingEmail(name, { why: part, sent: sentToo(over.files), on, bytes: guests.includes(id) ? null : over.bytes, owner: owners.has(id) }));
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

/** Gives a workspace so many more days, from now or from the day it was told, and brings back what went. For someone we agreed
    it with. Null when it isn't about to lose anything. */
export async function keepLonger(data: Data, env: CloudflareBindings, workspaceId: string, days: number): Promise<Date | null> {
  const until = await data.tx(async (tx) => {
    await lockStorage(tx, workspaceId);
    const rows = await tx.select().from(storageLapses).where(eq(storageLapses.workspaceId, workspaceId));
    for (const { part, dueAt } of rows) await tx.update(storageLapses).set({ dueAt: new Date(Math.max(dueAt.getTime(), Date.now()) + days * DAY) }).where(and(eq(storageLapses.workspaceId, workspaceId), eq(storageLapses.part, part)));
    return rows.length ? (await endingOf(tx, workspaceId))!.at : null;
  });
  if (until) await putBack(data, env, workspaceId);
  return until ? new Date(until) : null;
}

/** What a workspace is about to lose, for its members to see; null when nothing. */
export async function endingOf(db: Db, workspaceId: string): Promise<{ at: string; why: Lapse['part']; onlyReviews: boolean } | null> {
  const [next] = await db.select().from(storageLapses).where(eq(storageLapses.workspaceId, workspaceId)).orderBy(storageLapses.dueAt).limit(1);
  return next ? { at: next.dueAt.toISOString(), why: next.part, onlyReviews: next.part === 'plan' && await onlyReviews(db, workspaceId) } : null;
}
/** Whether a plan without links loses only their videos, as `look` counts it: the rest fits, or none of it is footage. The
    pictures beside them count, and never go. */
async function onlyReviews(db: Db, workspaceId: string): Promise<boolean> {
  if (canLink(await workspacePlan(db, workspaceId))) return false;
  const [row] = rowsOf<{ videos: string; footage: boolean }>(await db.execute(sql`select
    (select coalesce(sum(f.size), 0) from review_files f join reviews r on r.id = f.review_id where r.workspace_id = ${workspaceId}::uuid and f.kind = 'video') as videos,
    exists (select 1 from workspace_media where workspace_id = ${workspaceId}::uuid) as footage`));
  const videos = Number(row!.videos);
  if (!videos || !row!.footage) return videos > 0;
  const { used: all, uploading } = await usage(db, workspaceId), used = all - uploading;
  return used - videos <= await storageLimit(db, workspaceId) + await pastOfNow(db, workspaceId, used);
}
