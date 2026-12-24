/* A person's Library on all their Macs: the lines of their own workspace and the Store extensions they installed. It is
   joined, stopped and linked by a person, and moved by the Macs that joined (macs.ts).

   Nothing here takes anything from one workspace to another. A link only records that a person keeps two copies together;
   their app then pushes a change to each, and each push is let in or refused on its own. */
import { and, eq, isNull, or, sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import { SYNC_LIMITS, type Exposure, type Library, type LibraryLine, type LibraryLink, type LibraryReaders, type LibraryState } from '@powermove/registry/wire';
import { memberOf, notFound, ownLibrary, type Caller, type Place } from '../access';
import { canSyncLibrary, workspacePlan } from '../billing/workspace-plan';
import type { Data, Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { libraryMacs, personKeys } from '../db/schema';
import { closureOf } from '../objects/closure';
import { fingerprint, usable } from '../person';
import { syncError, V2Error } from '../v2-error';
import { readersOf } from './guests';
import { blocksOf, recordOrigins } from './blocks';
import { Lines, pushLock } from './lines';
import { joinedMacs, requireMac } from './macs';
import { iso, libraryOf, page, PAGE } from './refs';

type Body<K extends 'Join' | 'Push' | 'Link'> = z.infer<(typeof Library)[K]['Req']>['body'];
const changed = () => new V2Error(409, 'changed');

interface MoverRow { mac_id: string | null; mac_name: string | null; mac_asks: boolean | null }
/** The columns `moverOf` reads, for the Mac `id` names. */
const moverColumns = (id: SQL) => sql`(select m.id from library_macs m where m.id = ${id}) as mac_id, (select k.name from library_macs m join person_keys k on k.id = m.person_key_id where m.id = ${id}) as mac_name,
  (select k.recovered from library_macs m join person_keys k on k.id = m.person_key_id where m.id = ${id}) as mac_asks`;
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
/** Refuses a yes given with other readers in mind. */
function sameReaders(now: Omit<LibraryReaders, 'told'>[], shown: string[]): void {
  const all = new Set(now.flatMap(({ projectId, guests }) => guests.map(({ id }) => `${projectId} ${id}`))), had = new Set(shown);
  if (all.size !== had.size || [...all].some((one) => !had.has(one))) throw changed();
}

export async function libraryState(db: Db, { workspaceId }: Place, userId: string): Promise<LibraryState> {
  const [own] = rowsOf<MoverRow & { on: boolean; store: LibraryState['store']['items']; store_revision: number; at: string | null; told: string[] }>(await db.execute(sql`select on_since is not null as on, store, store_revision, ${iso(sql`store_at`)} as at, to_jsonb(told) as told, ${moverColumns(sql`libraries.store_mac`)}
    from libraries where workspace_id = ${workspaceId}::uuid`));
  const lines = rowsOf<MoverRow & { id: string; extension_id: string; commit: string; tree: string; at: string; removed: boolean }>(await db.execute(sql`select e.id, e.extension_id, e.commit, c.tree, ${iso(sql`c.at`)} as at, e.removed_at is not null as removed, ${moverColumns(sql`c.mac`)}
    from workspace_extensions e join extension_commits c on c.workspace_id = e.workspace_id and c.id = e.id and c.sha = e.commit where e.workspace_id = ${workspaceId}::uuid order by e.extension_id`));
  const told = new Set(own?.told);
  return {
    workspaceId, on: own?.on ?? false, included: canSyncLibrary(await workspacePlan(db, workspaceId)),
    macs: await Promise.all((await joinedMacs(db, userId)).map(async ({ id, name, publicKey, joinedAt }) => ({ id, name, fingerprint: await fingerprint(publicKey), joinedAt: joinedAt.toISOString() }))),
    extensions: lines.map((row) => ({ id: row.id, extensionId: row.extension_id, commit: row.commit, tree: row.tree, at: row.at, mac: moverOf(row), removed: row.removed })),
    ...await blocksOf(db, { projectId: null, workspaceId, as: 'owner' }),
    store: { revision: own?.store_revision ?? 0, items: own?.store ?? [], at: own?.at ?? null, mac: own ? moverOf(own) : null },
    readers: (await reached(db, workspaceId)).map((one) => ({ ...one, told: told.has(one.projectId) })),
    links: await linksOf(db, userId),
  };
}

export async function libraryHistory(db: Db, { workspaceId }: Place, id: string, before?: string) {
  const rows = rowsOf<MoverRow & { sha: string; tree: string; at: string }>(await db.execute(sql`select c.sha, c.tree, ${iso(sql`c.at`)} as at, ${moverColumns(sql`c.mac`)} from extension_commits c
    where c.workspace_id = ${workspaceId}::uuid and c.id = ${id} and c.retired_at is null
      ${before ? sql`and c.seq < (select seq from extension_commits b where b.workspace_id = c.workspace_id and b.id = c.id and b.sha = ${before} and b.retired_at is null)` : sql``}
    order by c.seq desc limit ${PAGE + 1}`));
  return page(rows, (row) => ({ commit: row.sha, tree: row.tree, at: row.at, mac: moverOf(row) }));
}

/** The caller's Library, for a transaction that changes it: one at a time, and no push of its projects meanwhile. */
async function held(tx: Db, caller: Caller): Promise<Place> {
  await pushLock(tx, (await ownLibrary(tx, caller)).workspaceId);
  const own = await ownLibrary(tx, caller, { hold: true });
  await tx.execute(sql`insert into libraries (workspace_id) values (${own.workspaceId}::uuid) on conflict do nothing`);
  return own;
}
export async function requireSync(tx: Db, { workspaceId }: Place): Promise<void> {
  if (!canSyncLibrary(await workspacePlan(tx, workspaceId))) throw new V2Error(402, 'plan_required');
}

/** Lets a Mac in with the key it will sign with, on the word of its person key (`keyId`). */
export async function join(data: Data, caller: Caller, keyId: string, { publicKey, readers }: Body<'Join'>): Promise<{ macId: string; library: LibraryState }> {
  const { userId } = caller;
  return data.tx(async (tx) => {
    const own = await held(tx, caller);
    await requireSync(tx, own);
    const [key] = await tx.select({ id: personKeys.id }).from(personKeys).where(and(eq(personKeys.id, keyId), eq(personKeys.userId, userId), usable)).for('share').limit(1);
    if (!key) throw changed();
    const reads = await reached(tx, own.workspaceId);
    sameReaders(reads, readers);
    // One key for each Mac: this one may have been here before.
    await tx.update(libraryMacs).set({ endedAt: sql`now()` }).where(and(eq(libraryMacs.userId, userId), isNull(libraryMacs.endedAt), or(eq(libraryMacs.publicKey, publicKey), eq(libraryMacs.personKeyId, keyId))));
    const [mac] = await tx.insert(libraryMacs).values({ userId, personKeyId: keyId, publicKey }).returning({ id: libraryMacs.id });
    await tx.execute(sql`update libraries set on_since = coalesce(on_since, now()) where workspace_id = ${own.workspaceId}::uuid`);
    await tell(tx, own, reads.map(({ projectId }) => projectId));
    return { macId: mac!.id, library: await libraryState(tx, own, userId) };
  });
}
/** Writes down that the person knows a change reaches the guests of these projects. */
const tell = (tx: Db, { workspaceId }: Place, projectIds: string[]) => tx.execute(sql`update libraries set told = array(select unnest(told) union select value::uuid from jsonb_array_elements_text(${JSON.stringify(projectIds)}::jsonb)) where workspace_id = ${workspaceId}::uuid`);

export async function stop(data: Data, caller: Caller): Promise<LibraryState> {
  return data.tx(async (tx) => {
    const own = await held(tx, caller);
    await tx.update(libraryMacs).set({ endedAt: sql`now()` }).where(and(eq(libraryMacs.userId, caller.userId), isNull(libraryMacs.endedAt)));
    await tx.execute(sql`update libraries set on_since = null, told = '{}' where workspace_id = ${own.workspaceId}::uuid`);
    return libraryState(tx, own, caller.userId);
  });
}

export async function pushLibrary(data: Data, caller: Caller, asked: Body<'Push'>, signed: string | null): Promise<LibraryState> {
  return data.tx(async (tx) => {
    const own = await held(tx, caller), mac = await requireMac(tx, caller.userId, signed);
    if (!await landed(tx, own, asked)) {
      await requireSync(tx, own);
      await new LibraryMove(tx, own, caller.userId, asked, mac).run();
    }
    return libraryState(tx, own, caller.userId);
  });
}
/** Whether all of it is there already: the answer to this push got lost. */
async function landed(tx: Db, { workspaceId }: Place, { extensions, removed, store }: Body<'Push'>): Promise<boolean> {
  const [there] = rowsOf<{ all: boolean }>(await tx.execute(sql`select not exists (select 1 from jsonb_to_recordset(${JSON.stringify(extensions)}::jsonb) as r(id text, "to" text) where not exists (select 1 from extension_commits x join workspace_extensions e on e.workspace_id = x.workspace_id and e.id = x.id and e.removed_at is null where x.workspace_id = ${workspaceId}::uuid and x.id = r.id and x.sha = r."to" and x.retired_at is null))
    and not exists (select 1 from jsonb_to_recordset(${JSON.stringify(removed)}::jsonb) as r(id text, "from" text) where not exists (select 1 from workspace_extensions e where e.workspace_id = ${workspaceId}::uuid and e.id = r.id and e.commit = r."from" and e.removed_at is not null))
    and ${store ? sql`exists (select 1 from libraries where workspace_id = ${workspaceId}::uuid and store_revision = ${store.from + 1} and store = ${JSON.stringify(store.items)}::jsonb)` : sql`true`} as all`));
  return there!.all;
}

class LibraryMove extends Lines {
  constructor(tx: Db, access: Place, userId: string, private readonly asked: Body<'Push'>, mac: string) {
    super(tx, access, userId, asked.extensions, mac);
    const taken = asked.removed.map(({ id }) => id);
    if (new Set(taken).size !== taken.length || this.moves.some(({ id }) => taken.includes(id))) throw new V2Error(400, 'bad_request');
  }

  protected async moved(): Promise<V2Error> { return syncError({ code: 'library_moved', library: await libraryState(this.tx, this.access, this.userId) }); }

  async run(): Promise<void> {
    const { tx, access, access: { workspaceId }, asked } = this, library = await libraryOf(tx, workspaceId);
    if (asked.removed.some(({ id, from }) => library.get(id)?.commit !== from)) throw await this.moved();
    if (await this.advanceLines(library) > SYNC_LIMITS.commits) throw new V2Error(413, 'too_large');
    this.refuseMissing();
    const added = [...this.lines.values()].flat();
    await this.keep(added.map(({ sha }) => sha), await closureOf(tx, access, added.map(({ tree }) => tree!)));
    this.refuseMissing();
    await this.starts(library);
    await recordOrigins(tx, workspaceId, await this.lineOrigins());
    await this.manifests();
    const carried = await this.carried(await this.marks());
    if (carried.length) throw syncError({ code: 'guest_change', extensions: carried });

    await this.recordLines();
    await tx.execute(sql`update workspace_extensions set removed_at = now() where workspace_id = ${workspaceId}::uuid and removed_at is null and id in ${list(asked.removed.map(({ id }) => id))}`);
    if (asked.store) {
      const { from, items } = asked.store;
      if (!rowsOf(await tx.execute(sql`update libraries set store = ${JSON.stringify(items)}::jsonb, store_revision = store_revision + 1, store_at = now(), store_mac = ${this.mac}::uuid where workspace_id = ${workspaceId}::uuid and store_revision = ${from} returning 1`)).length) throw await this.moved();
    }
    await tell(tx, access, (await reached(tx, workspaceId)).map(({ projectId }) => projectId).filter((id) => asked.told.includes(id)));
    const [{ told }] = rowsOf<{ told: string[] }>(await tx.execute(sql`select to_jsonb(told) as told from libraries where workspace_id = ${workspaceId}::uuid`)) as [{ told: string[] }];
    // What they would newly read is asked for as in a project's push; this is what they read already, and would see change.
    await this.settle(asked.withhold);
    const news = (await reached(tx, workspaceId, this.moves.map(({ id }) => id))).filter(({ projectId }) => !told.includes(projectId));
    if (news.length) throw syncError({ code: 'new_readers', readers: news.map((one) => ({ ...one, told: false })) });
  }
}

async function linksOf(db: Db, userId: string): Promise<LibraryLink[]> {
  return rowsOf<{ id: string; extension_id: string; workspace_id: string; name: string; team_id: string; at: string }>(await db.execute(sql`select l.id, l.extension_id, l.workspace_id, w.name, l.team_id, ${iso(sql`l.made_at`)} as at
    from library_links l join workspaces w on w.id = l.workspace_id where l.user_id = ${userId} and w.deleted_at is null order by l.extension_id, l.id`))
    .map((row) => ({ id: row.id, extensionId: row.extension_id, team: { workspaceId: row.workspace_id, name: row.name, id: row.team_id }, madeAt: row.at }));
}

interface Pair { id: string; workspaceId: string; teamId: string }
/** What a link would join, or a refusal: the team's copy in a team the caller is in, and a copy of their own of the same
    extension. Their own may be on their Macs alone; it is never one of a team's, or two teams would be joined by it. */
async function pairOf(tx: Db, caller: Caller, { id, workspaceId, teamId }: Pair, hold?: true): Promise<{ own: Place; extensionId: string }> {
  const own = await ownLibrary(tx, caller, { hold }), team = await memberOf(tx, caller, workspaceId, { hold });
  if (team.personal) throw new V2Error(400, 'bad_request');
  const [theirs] = rowsOf<{ extension_id: string }>(await tx.execute(sql`select extension_id from workspace_extensions where workspace_id = ${workspaceId}::uuid and id = ${teamId}`));
  if (!theirs) throw notFound();
  const [wrong] = rowsOf(await tx.execute(sql`select 1 from workspace_extensions e where e.id = ${id} and (
    e.workspace_id = ${own.workspaceId}::uuid and e.extension_id <> ${theirs.extension_id} or e.workspace_id <> ${own.workspaceId}::uuid and exists (select 1 from workspace_members m where m.workspace_id = e.workspace_id and m.user_id = ${caller.userId}))`));
  // Their Library's own copy, when it has one.
  const [other] = rowsOf(await tx.execute(sql`select 1 from workspace_extensions where workspace_id = ${own.workspaceId}::uuid and extension_id = ${theirs.extension_id} and id <> ${id}`));
  if (wrong || other || id === teamId) throw syncError({ code: 'bad_extension', extensions: [id] });
  return { own, extensionId: theirs.extension_id };
}
/** Whose guests a link would reach, on both sides. */
export async function linkReaders(tx: Db, caller: Caller, pair: Pair, hold?: true): Promise<{ readers: LibraryReaders[]; own: Place; extensionId: string }> {
  const { own, extensionId } = await pairOf(tx, caller, pair, hold);
  const [library] = rowsOf<{ told: string[] }>(await tx.execute(sql`select to_jsonb(told) as told from libraries where workspace_id = ${own.workspaceId}::uuid`));
  const readers = [...await reached(tx, own.workspaceId, [pair.id]), ...await reached(tx, pair.workspaceId, [pair.teamId])];
  return { own, extensionId, readers: readers.map((one) => ({ ...one, told: library?.told.includes(one.projectId) ?? false })) };
}

export async function link(data: Data, caller: Caller, id: string, { workspaceId, teamId, readers: shown }: Body<'Link'>): Promise<LibraryState> {
  const { userId } = caller, pair = { id, workspaceId, teamId };
  return data.tx(async (tx) => {
    // Both held still while their readers are looked at, always in the same order.
    for (const one of [(await pairOf(tx, caller, pair)).own.workspaceId, workspaceId].sort()) await pushLock(tx, one);
    const { own, extensionId, readers } = await linkReaders(tx, caller, pair, true);
    const [there] = rowsOf(await tx.execute(sql`select 1 from library_links where user_id = ${userId} and id = ${id} and workspace_id = ${workspaceId}::uuid and team_id = ${teamId}`));
    if (!there) {
      sameReaders(readers, shown);
      const made = rowsOf(await tx.execute(sql`insert into library_links (user_id, id, extension_id, workspace_id, team_id) values (${userId}, ${id}, ${extensionId}, ${workspaceId}::uuid, ${teamId}) on conflict do nothing returning 1`));
      if (!made.length) throw new V2Error(409, 'linked');
    }
    return libraryState(tx, own, userId);
  });
}
/** The caller's link of their copy `id`, or a 404. */
export async function linkOf(db: Db, userId: string, id: string): Promise<Pair> {
  const [row] = rowsOf<{ workspace_id: string; team_id: string }>(await db.execute(sql`select workspace_id, team_id from library_links where user_id = ${userId} and id = ${id}`));
  if (!row) throw notFound();
  return { id, workspaceId: row.workspace_id, teamId: row.team_id };
}
export const unlink = (db: Db, userId: string, { id, workspaceId, teamId }: Pair) =>
  db.execute(sql`delete from library_links where user_id = ${userId} and id = ${id} and workspace_id = ${workspaceId}::uuid and team_id = ${teamId}`);
