/* A workspace's Library, as each person in it syncs it to their Macs: its lines, and the Store extensions they installed. It
   is joined, stopped and linked by a person, and moved by the Macs that joined (macs.ts) or, by someone who doesn't sync it,
   as a project's push would.

   Nothing here takes anything from one workspace to another. A link only records that a person keeps two copies together;
   their app then pushes a change to each, and each push is let in or refused on its own. */
import { and, eq, isNull, or, sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import { SYNC_LIMITS, type Exposure, type Library, type LibraryLine, type LibraryLink, type LibraryPeople, type LibraryReaders, type LibraryState } from '@powermove/registry/wire';
import { hosted, libraryAccess, notFound, type Caller, type Place } from '../access';
import { canSyncLibrary, workspacePlan } from '../billing/workspace-plan';
import type { Data, Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { libraryMacs, personKeys } from '../db/schema';
import { closureOf } from '../objects/closure';
import { record } from '../people';
import { fingerprint, usable } from '../person';
import { syncError, V2Error } from '../v2-error';
import { othersIn, readersOf } from './guests';
import { blocksOf, recordOrigins } from './blocks';
import { Lines, pushLock } from './lines';
import { joinedMacs, movingMac, requireMac } from './macs';
import { requireShared, type Vouched } from './push';
import { iso, libraryOf, page, PAGE, stampColumns, stampOf, type StampRow } from './refs';

type Body<K extends 'Join' | 'Push' | 'Link'> = z.infer<(typeof Library)[K]['Req']>['body'];
const changed = () => new V2Error(409, 'changed');

interface MoverRow { mac_id: string | null; mac_name: string | null; mac_asks: boolean | null }
/** The columns `moverOf` reads, for the Mac `id` names when it is `userId`'s: another person's Macs are their own affair. */
const moverColumns = (id: SQL, userId: string) => {
  const of = (column: SQL) => sql`(select ${column} from library_macs m join person_keys k on k.id = m.person_key_id where m.id = ${id} and m.user_id = ${userId})`;
  return sql`${of(sql`m.id`)} as mac_id, ${of(sql`k.name`)} as mac_name, ${of(sql`k.recovered`)} as mac_asks`;
};
const moverOf = (row: MoverRow): LibraryLine['mac'] => row.mac_id === null ? null : { id: row.mac_id, name: row.mac_name ?? '', asks: row.mac_asks === true };

/** The projects of a workspace whose guests a change to these extensions reaches: all of its lines when none are named. */
async function reached(db: Db, workspaceId: string, ids?: string[]): Promise<Omit<LibraryReaders, 'told'>[]> {
  const found = rowsOf<{ id: string; name: string; extensions: { id: string; extensionId: string }[] }>(await db.execute(sql`select p.id, p.name, jsonb_agg(jsonb_build_object('id', e.id, 'extensionId', e.extension_id) order by e.extension_id) as extensions
    from projects p join project_extensions pe on pe.project_id = p.id and pe.used and pe.guests join workspace_extensions e on e.workspace_id = p.workspace_id and e.id = pe.id
    where p.workspace_id = ${workspaceId}::uuid and p.deleted_at is null ${ids ? sql`and e.id in ${list(ids)}` : sql``} group by p.id, p.name order by p.id`));
  const readers: { projectId: string; name: string; workspaceId: string; guests: Exposure['guests']; extensions: { id: string; extensionId: string }[] }[] = [];
  for (const { id, name, extensions } of found) {
    const guests = await readersOf(db, id);
    if (guests.length) readers.push({ projectId: id, name, workspaceId, guests, extensions });
  }
  return readers;
}
/** Everyone else who reads all of a workspace's Library. An address someone was invited by is for its owners. */
async function peopleOf(db: Db, { workspaceId, as }: Place, userId: string): Promise<LibraryPeople['people']> {
  return (await othersIn(db, workspaceId, userId)).map((one) => one.invited && as !== 'owner' ? { ...one, name: '' } : one);
}
type Reached = Pick<LibraryPeople, 'workspaceId' | 'people'>;
/** Refuses a yes given with other readers in mind. */
function sameReaders(readers: Omit<LibraryReaders, 'told'>[], people: Reached[], shown: string[]): void {
  const all = new Set([...readers.flatMap(({ projectId, guests }) => guests.map(({ id }) => `${projectId} ${id}`)), ...people.flatMap(({ workspaceId, people: others }) => others.map(({ id }) => `${workspaceId} ${id}`))]), had = new Set(shown);
  if (all.size !== had.size || [...all].some((one) => !had.has(one))) throw changed();
}
const toldOf = async (db: Db, workspaceId: string, userId: string) => new Set(rowsOf<{ told: string[] }>(await db.execute(sql`select to_jsonb(told) as told from libraries where workspace_id = ${workspaceId}::uuid and user_id = ${userId}`))[0]?.told);

export async function libraryState(db: Db, access: Place, userId: string): Promise<LibraryState> {
  const { workspaceId } = access, told = await toldOf(db, workspaceId, userId);
  const [own] = rowsOf<{ on: boolean }>(await db.execute(sql`select on_since is not null as on from libraries where workspace_id = ${workspaceId}::uuid and user_id = ${userId}`));
  const [store] = rowsOf<MoverRow & { items: LibraryState['store']['items']; revision: number; at: string }>(await db.execute(sql`select items, revision, ${iso(sql`at`)} as at, ${moverColumns(sql`store_lists.mac`, userId)} from store_lists where user_id = ${userId}`));
  const lines = rowsOf<StampRow & MoverRow & { id: string; extension_id: string; commit: string; tree: string; removed: StampRow | null; yours: (MoverRow & { commit: string; tree: string; at: string }) | null }>(await db.execute(sql`
    select e.id, e.extension_id, e.commit, c.tree, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)}, ${moverColumns(sql`c.mac`, userId)},
      case when e.removed_at is not null then (select to_jsonb(r) from (select ${stampColumns(sql`e.removed_by`, sql`e.removed_role`, sql`e.removed_at`)}) r) end as removed,
      (select to_jsonb(y) from (select o.sha as commit, o.tree, ${iso(sql`o.at`)} as at, ${moverColumns(sql`o.mac`, userId)} from extension_commits o
        where o.workspace_id = e.workspace_id and o.id = e.id and o.by = ${userId} and o.retired_at is null order by o.seq desc limit 1) y) as yours
    from workspace_extensions e join extension_commits c on c.workspace_id = e.workspace_id and c.id = e.id and c.sha = e.commit where e.workspace_id = ${workspaceId}::uuid order by e.extension_id`));
  return {
    workspaceId, on: own?.on ?? false, included: await syncs(db, workspaceId),
    macs: await Promise.all((await joinedMacs(db, workspaceId, userId)).map(async ({ id, name, publicKey, joinedAt }) => ({ id, name, fingerprint: await fingerprint(publicKey), joinedAt: joinedAt.toISOString() }))),
    extensions: lines.map((row) => ({
      id: row.id, extensionId: row.extension_id, commit: row.commit, tree: row.tree, by: stampOf(row), mac: moverOf(row),
      yours: row.yours && { commit: row.yours.commit, tree: row.yours.tree, at: row.yours.at, mac: moverOf(row.yours) }, removed: row.removed && stampOf(row.removed),
    })),
    ...await blocksOf(db, { projectId: null, workspaceId, as: 'owner' }),
    store: { revision: store?.revision ?? 0, items: store?.items ?? [], at: store?.at ?? null, mac: store ? moverOf(store) : null },
    people: await peopleOf(db, access, userId),
    readers: (await reached(db, workspaceId)).map((one) => ({ ...one, told: told.has(one.projectId) })),
    links: (await linksOf(db, userId)).filter((link) => link.workspaceId === workspaceId || link.other.workspaceId === workspaceId),
  };
}

export async function libraryHistory(db: Db, { workspaceId }: Place, userId: string, id: string, before?: string) {
  const rows = rowsOf<StampRow & MoverRow & { sha: string; tree: string }>(await db.execute(sql`select c.sha, c.tree, ${stampColumns(sql`c.by`, sql`c.role`, sql`c.at`)}, ${moverColumns(sql`c.mac`, userId)} from extension_commits c
    where c.workspace_id = ${workspaceId}::uuid and c.id = ${id} and c.retired_at is null
      ${before ? sql`and c.seq < (select seq from extension_commits b where b.workspace_id = c.workspace_id and b.id = c.id and b.sha = ${before} and b.retired_at is null)` : sql``}
    order by c.seq desc limit ${PAGE + 1}`));
  return page(rows, (row) => ({ commit: row.sha, tree: row.tree, by: stampOf(row), mac: moverOf(row) }));
}

/** The Library for a transaction that changes it, or how the caller syncs it: one at a time, and no push meanwhile. */
async function held(tx: Db, caller: Caller, workspaceId: string): Promise<Place> {
  await libraryAccess(tx, caller, workspaceId);
  await pushLock(tx, workspaceId);
  const access = await libraryAccess(tx, caller, workspaceId, { hold: true });
  await tx.execute(sql`insert into libraries (workspace_id, user_id) values (${workspaceId}::uuid, ${caller.userId}) on conflict do nothing`);
  return access;
}
const syncs = async (db: Db, workspaceId: string) => canSyncLibrary(await workspacePlan(db, workspaceId)) && hosted(db, workspaceId);
export async function requireSync(tx: Db, workspaceId: string): Promise<void> {
  if (!await syncs(tx, workspaceId)) throw new V2Error(402, 'plan_required');
}

/** Lets a Mac in with the key it will sign with, on the word of its person key (`keyId`). */
export async function join(data: Data, caller: Caller, workspaceId: string, keyId: string, { publicKey, readers }: Body<'Join'>): Promise<{ macId: string; library: LibraryState }> {
  const { userId } = caller;
  return data.tx(async (tx) => {
    const access = await held(tx, caller, workspaceId);
    await requireSync(tx, workspaceId);
    const [key] = await tx.select({ id: personKeys.id }).from(personKeys).where(and(eq(personKeys.id, keyId), eq(personKeys.userId, userId), usable)).for('share').limit(1);
    if (!key) throw changed();
    const reads = await reached(tx, workspaceId);
    sameReaders(reads, [{ workspaceId, people: await peopleOf(tx, access, userId) }], readers);
    // One key for each Mac: this one may have been here before.
    await tx.update(libraryMacs).set({ endedAt: sql`now()` }).where(and(eq(libraryMacs.workspaceId, workspaceId), eq(libraryMacs.userId, userId), isNull(libraryMacs.endedAt), or(eq(libraryMacs.publicKey, publicKey), eq(libraryMacs.personKeyId, keyId))));
    const [mac] = await tx.insert(libraryMacs).values({ workspaceId, userId, personKeyId: keyId, publicKey }).returning({ id: libraryMacs.id });
    await tx.execute(sql`update libraries set on_since = coalesce(on_since, now()) where workspace_id = ${workspaceId}::uuid and user_id = ${userId}`);
    await tell(tx, workspaceId, userId, reads.map(({ projectId }) => projectId));
    return { macId: mac!.id, library: await libraryState(tx, access, userId) };
  });
}
/** Writes down that the person knows a change reaches the guests of these projects. */
const tell = (tx: Db, workspaceId: string, userId: string, projectIds: string[]) => tx.execute(sql`update libraries set told = array(select unnest(told) union select value::uuid from jsonb_array_elements_text(${JSON.stringify(projectIds)}::jsonb)) where workspace_id = ${workspaceId}::uuid and user_id = ${userId}`);

export async function stop(data: Data, caller: Caller, workspaceId: string): Promise<LibraryState> {
  return data.tx(async (tx) => {
    const access = await held(tx, caller, workspaceId), { userId } = caller;
    await tx.update(libraryMacs).set({ endedAt: sql`now()` }).where(and(eq(libraryMacs.workspaceId, workspaceId), eq(libraryMacs.userId, userId), isNull(libraryMacs.endedAt)));
    await tx.execute(sql`update libraries set on_since = null, told = '{}' where workspace_id = ${workspaceId}::uuid and user_id = ${userId}`);
    return libraryState(tx, access, userId);
  });
}

export async function pushLibrary(data: Data, caller: Caller, workspaceId: string, asked: Body<'Push'>, vouched: Vouched): Promise<LibraryState> {
  const { userId } = caller;
  return data.tx(async (tx) => {
    const access = await held(tx, caller, workspaceId);
    // The Store list runs on every Mac of theirs, wherever they sync.
    const mac = asked.store ? await requireMac(tx, workspaceId, userId, vouched.mac) : await movingMac(tx, access, userId, [asked], vouched.mac);
    if (mac) await standFor(tx, workspaceId, userId, asked.extensions.map(({ id, to }) => ({ id, to })), mac);
    if (!await landed(tx, workspaceId, userId, asked)) {
      await requireSync(tx, workspaceId);
      requireShared(await new LibraryMove(tx, access, userId, asked, mac).run(), vouched);
    }
    return libraryState(tx, access, userId);
  });
}
/** What the person moved while none of their Macs signed, and this one has: it signed for exactly these versions. */
const standFor = (tx: Db, workspaceId: string, userId: string, versions: { id: string; to: string }[], mac: string) => tx.execute(sql`update extension_commits c set mac = ${mac}::uuid from jsonb_to_recordset(${JSON.stringify(versions)}::jsonb) as r(id text, "to" text)
  where c.workspace_id = ${workspaceId}::uuid and c.id = r.id and c.sha = r."to" and c.by = ${userId} and c.mac is null and c.retired_at is null`);
/** Whether all of it is there already: the answer to this push got lost, or it only stood for what is there. */
async function landed(tx: Db, workspaceId: string, userId: string, { extensions, removed, store }: Body<'Push'>): Promise<boolean> {
  const [there] = rowsOf<{ all: boolean }>(await tx.execute(sql`select not exists (select 1 from jsonb_to_recordset(${JSON.stringify(extensions)}::jsonb) as r(id text, "to" text) where not exists (select 1 from extension_commits x join workspace_extensions e on e.workspace_id = x.workspace_id and e.id = x.id and e.removed_at is null where x.workspace_id = ${workspaceId}::uuid and x.id = r.id and x.sha = r."to" and x.retired_at is null))
    and not exists (select 1 from jsonb_to_recordset(${JSON.stringify(removed)}::jsonb) as r(id text, "from" text) where not exists (select 1 from workspace_extensions e where e.workspace_id = ${workspaceId}::uuid and e.id = r.id and e.commit = r."from" and e.removed_at is not null))
    and ${store ? sql`exists (select 1 from store_lists where user_id = ${userId} and revision = ${store.from + 1} and items = ${JSON.stringify(store.items)}::jsonb)` : sql`true`} as all`));
  return there!.all;
}

class LibraryMove extends Lines {
  constructor(tx: Db, access: Place, userId: string, private readonly asked: Body<'Push'>, mac: string | null) {
    super(tx, access, userId, asked.extensions, mac);
    const taken = asked.removed.map(({ id }) => id);
    if (new Set(taken).size !== taken.length || this.moves.some(({ id }) => taken.includes(id))) throw new V2Error(400, 'bad_request');
  }

  protected async moved(): Promise<V2Error> { return syncError({ code: 'library_moved', library: await libraryState(this.tx, this.access, this.userId) }); }

  /** Answers with what others in the workspace would read for the first time. */
  async run(): Promise<string[]> {
    const { tx, access, access: { workspaceId, as }, userId, asked } = this, library = await libraryOf(tx, workspaceId);
    if (asked.removed.some(({ id, from }) => library.get(id)?.commit !== from)) throw await this.moved();
    if (await this.advanceLines(library) > SYNC_LIMITS.commits) throw new V2Error(413, 'too_large');
    this.refuseMissing();
    const added = [...this.lines.values()].flat();
    await this.keep(added.map(({ sha }) => sha), await closureOf(tx, access, added.map(({ tree }) => tree!)));
    this.refuseMissing();
    const shows = await this.starts(library);
    await recordOrigins(tx, workspaceId, await this.lineOrigins());
    await this.manifests();
    const carried = await this.carried(await this.marks());
    if (carried.length) throw syncError({ code: 'guest_change', extensions: carried });

    await this.recordLines();
    await tx.execute(sql`update workspace_extensions set removed_at = now(), removed_by = ${userId}, removed_role = ${as} where workspace_id = ${workspaceId}::uuid and removed_at is null and id in ${list(asked.removed.map(({ id }) => id))}`);
    if (asked.store) {
      const { from, items } = asked.store;
      if (!rowsOf(await tx.execute(sql`insert into store_lists as l (user_id, items, revision, at, mac) select ${userId}, ${JSON.stringify(items)}::jsonb, 1, now(), ${this.mac}::uuid where ${from} = 0 or exists (select 1 from store_lists where user_id = ${userId})
        on conflict (user_id) do update set items = excluded.items, revision = l.revision + 1, at = excluded.at, mac = excluded.mac where l.revision = ${from} returning 1`)).length) throw await this.moved();
    }
    await tell(tx, workspaceId, userId, (await reached(tx, workspaceId)).map(({ projectId }) => projectId).filter((id) => asked.told.includes(id)));
    const told = await toldOf(tx, workspaceId, userId);
    // What they would newly read is asked for as in a project's push; this is what they read already, and would see change.
    await this.settle(asked.withhold);
    const news = (await reached(tx, workspaceId, this.moves.map(({ id }) => id))).filter(({ projectId }) => !told.has(projectId));
    if (news.length) throw syncError({ code: 'new_readers', readers: news.map((one) => ({ ...one, told: false })) });
    for (const { id } of this.moves) for (const { tree } of this.lines.get(id)!.slice(-1)) await record(tx, workspaceId, userId, 'extension_updated', { extension: { id, tree: tree! } });
    return shows;
  }
}

async function linksOf(db: Db, userId: string): Promise<LibraryLink[]> {
  return rowsOf<{ home_id: string; id: string; extension_id: string; workspace_id: string; name: string; team_id: string; at: string }>(await db.execute(sql`select l.home_id, l.id, l.extension_id, l.workspace_id, w.name, l.team_id, ${iso(sql`l.made_at`)} as at
    from library_links l join workspaces w on w.id = l.workspace_id join workspaces h on h.id = l.home_id where l.user_id = ${userId} and w.deleted_at is null and h.deleted_at is null order by l.extension_id, l.id`))
    .map((row) => ({ workspaceId: row.home_id, id: row.id, extensionId: row.extension_id, other: { workspaceId: row.workspace_id, name: row.name, id: row.team_id }, madeAt: row.at }));
}

/** An extension where it is at home, and its copy in another workspace. */
export interface Pair { workspaceId: string; id: string; otherWorkspaceId: string; otherId: string }
/** What a link would join, or a refusal: a copy in a workspace the caller is in, and one at home in another, of the same
    extension. The one at home may be on their Macs alone; it is never on a line of a third, or that would be joined too. */
async function pairOf(tx: Db, caller: Caller, { workspaceId, id, otherWorkspaceId, otherId }: Pair, hold?: true): Promise<{ places: Place[]; extensionId: string }> {
  if (workspaceId === otherWorkspaceId) throw new V2Error(400, 'bad_request');
  const places: Place[] = [];
  // In the order in which every other transaction holds several.
  for (const one of [workspaceId, otherWorkspaceId].sort()) places.push(await libraryAccess(tx, caller, one, { hold }));
  const [there] = rowsOf<{ extension_id: string }>(await tx.execute(sql`select extension_id from workspace_extensions where workspace_id = ${otherWorkspaceId}::uuid and id = ${otherId}`));
  if (!there) throw notFound();
  const [wrong] = rowsOf(await tx.execute(sql`select 1 from workspace_extensions e where e.id = ${id} and (
    e.workspace_id = ${workspaceId}::uuid and e.extension_id <> ${there.extension_id} or e.workspace_id <> ${workspaceId}::uuid and exists (select 1 from workspace_members m where m.workspace_id = e.workspace_id and m.user_id = ${caller.userId}))`));
  // The one its home has a line of, when it has.
  const [another] = rowsOf(await tx.execute(sql`select 1 from workspace_extensions where workspace_id = ${workspaceId}::uuid and extension_id = ${there.extension_id} and id <> ${id}`));
  if (wrong || another || id === otherId) throw syncError({ code: 'bad_extension', extensions: [id] });
  return { places, extensionId: there.extension_id };
}
/** Whom a link would reach, on both sides. */
export async function linkReaders(tx: Db, caller: Caller, pair: Pair, hold?: true): Promise<{ people: LibraryPeople[]; readers: LibraryReaders[]; home: Place; extensionId: string }> {
  const { userId } = caller, { places, extensionId } = await pairOf(tx, caller, pair, hold);
  const people: LibraryPeople[] = [], readers: LibraryReaders[] = [];
  for (const place of places) {
    const { workspaceId } = place, [workspace] = rowsOf<{ name: string }>(await tx.execute(sql`select name from workspaces where id = ${workspaceId}::uuid`)), told = await toldOf(tx, workspaceId, userId);
    people.push({ workspaceId, name: workspace!.name, people: await peopleOf(tx, place, userId) });
    readers.push(...(await reached(tx, workspaceId, [workspaceId === pair.workspaceId ? pair.id : pair.otherId])).map((one) => ({ ...one, told: told.has(one.projectId) })));
  }
  return { people, readers, home: places.find((place) => place.workspaceId === pair.workspaceId)!, extensionId };
}

export async function link(data: Data, caller: Caller, pair: Pair, shown: string[]): Promise<LibraryState> {
  const { userId } = caller, { workspaceId, id, otherWorkspaceId, otherId } = pair;
  return data.tx(async (tx) => {
    await pairOf(tx, caller, pair);
    // Both held still while their readers are looked at, always in the same order.
    for (const one of [workspaceId, otherWorkspaceId].sort()) await pushLock(tx, one);
    const { home, extensionId, people, readers } = await linkReaders(tx, caller, pair, true);
    const [there] = rowsOf(await tx.execute(sql`select 1 from library_links where user_id = ${userId} and id = ${id} and home_id = ${workspaceId}::uuid and workspace_id = ${otherWorkspaceId}::uuid and team_id = ${otherId}`));
    if (!there) {
      sameReaders(readers, people, shown);
      const made = rowsOf(await tx.execute(sql`insert into library_links (user_id, id, extension_id, home_id, workspace_id, team_id) values (${userId}, ${id}, ${extensionId}, ${workspaceId}::uuid, ${otherWorkspaceId}::uuid, ${otherId}) on conflict do nothing returning 1`));
      if (!made.length) throw new V2Error(409, 'linked');
    }
    return libraryState(tx, home, userId);
  });
}
/** The caller's link of the copy at home here, or a 404. */
export async function linkOf(db: Db, userId: string, workspaceId: string, id: string): Promise<Pair> {
  const [row] = rowsOf<{ workspace_id: string; team_id: string }>(await db.execute(sql`select workspace_id, team_id from library_links where user_id = ${userId} and home_id = ${workspaceId}::uuid and id = ${id}`));
  if (!row) throw notFound();
  return { workspaceId, id, otherWorkspaceId: row.workspace_id, otherId: row.team_id };
}
export const unlink = (db: Db, userId: string, { workspaceId, id, otherWorkspaceId, otherId }: Pair) =>
  db.execute(sql`delete from library_links where user_id = ${userId} and home_id = ${workspaceId}::uuid and id = ${id} and workspace_id = ${otherWorkspaceId}::uuid and team_id = ${otherId}`);
