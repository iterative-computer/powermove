/* Asking someone to render a version of a project (wire/renders.ts). A request is checked as a push from the asker would
   be, and for the other person too: it never makes a version, an extension or a file anyone's to read. Each step asks
   again what the last one found, since between them people leave, extensions are blocked and files are taken out. */
import { sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import type { Avatar, RenderFailure, RenderRequest, Renders, Stamp } from '@powermove/registry/wire';
import { notFound, projectAccess, requireHosting, type Caller, type ProjectAccess } from '../access';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import type { LockedExtension, LockedRelease } from '../db/schema';
import { keepMedia, takeMedia } from '../media/store';
import { closureOf, mediaIn } from '../objects/closure';
import { avatarSql, calledSql, named, record, tell, within, type NoticeKind } from '../people';
import { syncError, V2Error } from '../v2-error';
import { assetsIn } from './proxies';
import { blockedTrees } from './blocks';
import { about, still } from './push';
import { guestsOn, iso, knownTo, projectRef, stampColumns, stampOf, stillTold, type Branch, type KnownRow } from './refs';

type Body<K extends 'Ask' | 'Accept' | 'Fail'> = z.infer<(typeof Renders)[K]['Req']>['body'];
type Asked = Body<'Ask'>;
const week = sql.raw(`interval '7 days'`);
const changed = () => new V2Error(409, 'changed');
const isRelease = (one: { id: string }): one is LockedRelease => one.id.startsWith('store:');

const inProject = (user: SQL) => sql`(exists (select 1 from project_guests g where g.project_id = r.project_id and g.user_id = ${user})
  or exists (select 1 from projects p join workspace_members m on m.workspace_id = p.workspace_id where p.id = r.project_id and m.user_id = ${user}))`;
/** Still waiting for something: over once its time is, or once either person is out of the project. */
export const isOpen = sql`(r.state in ('asked', 'accepted') and r.expires_at > now() and ${inProject(sql`r.asked_by`)} and ${inProject(sql`r.asked_of`)})`;
/** Where a request is now, its time and its people counted in. */
const stateNow = sql`case when r.state not in ('asked', 'accepted') or ${isOpen} then r.state::text when r.expires_at <= now() then 'expired' else 'cancelled' end`;
export async function statesOf(db: Db, ids: string[]): Promise<Map<string, Row['state']>> {
  if (!ids.length) return new Map();
  return new Map(rowsOf<Pick<Row, 'id' | 'state'>>(await db.execute(sql`select r.id, ${stateNow} as state from render_requests r where r.id::text in ${list(ids)}`)).map(({ id, state }) => [id, state]));
}
/** What a guest may read of a version is all of it, once its commit is theirs. */
const guestsRead = (projectId: SQL, commit: SQL) => sql`exists (select 1 from project_objects o where o.project_id = ${projectId} and o.sha = ${commit} and o.leased_until is null)`;

interface Row {
  id: string; project_id: string; commit: string; comp: string; settings: RenderRequest['settings']; extensions: (LockedExtension | LockedRelease)[]; state: RenderRequest['state'];
  asked_by: string | null; asked_of: string | null; from_name: string | null; to_name: string | null; from_avatar: Avatar | null; to_avatar: Avatar | null; from_known: boolean; to_known: boolean; drive: string[]; drawn: number; failure: { reason: RenderFailure; media: string[] } | null;
  asked_at: string; expires_at: string; answered_at: string | null; ended_at: string | null; video: string | null; video_size: string | null; video_state: string | null;
}
/** The requests the caller may see: a member all of the project's, a guest their own and finished videos of versions they read
    and are still told of. */
async function requests(db: Db, access: ProjectAccess, userId: string, id?: string): Promise<Row[]> {
  const party = sql`${userId} in (r.asked_by, r.asked_of)`, guest = access.as === 'guest';
  const known = (user: SQL) => guest ? sql`coalesce(${party} or ${knownTo(access, user)}, false)` : sql`true`;
  return rowsOf<Row>(await db.execute(sql`select r.id, r.project_id, r.commit, r.comp, r.settings, r.extensions, r.asked_by, r.asked_of, to_jsonb(r.drive) as drive, r.drawn, r.failure, r.video,
      ${stateNow} as state,
      ${calledSql(sql`r.asked_by`)} as from_name, ${calledSql(sql`r.asked_of`)} as to_name, ${avatarSql(sql`r.asked_by`)} as from_avatar, ${avatarSql(sql`r.asked_of`)} as to_avatar, ${known(sql`r.asked_by`)} as from_known, ${known(sql`r.asked_of`)} as to_known,
      ${iso(sql`r.asked_at`)} as asked_at, ${iso(sql`r.expires_at`)} as expires_at, ${iso(sql`r.answered_at`)} as answered_at, ${iso(sql`r.ended_at`)} as ended_at, m.size as video_size, m.state::text as video_state
    from render_requests r left join project_media m on m.project_id = r.project_id and m.sha256 = r.video
    where r.project_id = ${access.projectId}::uuid ${id === undefined ? sql`` : sql`and r.id = ${id}::uuid`}
      ${guest ? sql`and (${party} or r.state = 'done' and ${guestsRead(sql`r.project_id`, sql`r.commit`)} and ${stillTold(access, userId, sql`r.commit`)})` : sql``}
    order by r.asked_at desc, r.id limit 200`));
}

async function toRequests(db: Db, access: ProjectAccess, found: Row[]): Promise<RenderRequest[]> {
  const versions = found.flatMap((row) => row.extensions.flatMap((one) => isRelease(one) ? [] : [one]));
  const blocked = versions.length ? await blockedTrees(db, access.workspaceId) : new Set<string>();
  // A guest is told of the extensions they may read, and of no others.
  const told = access.as !== 'guest' || !versions.length ? null : new Set(rowsOf<{ id: string; tree: string }>(await db.execute(sql`select r.id, r.tree from ${rows(versions.map(({ id, tree }) => ({ id, tree })), 'id text, tree text')}
    join project_extensions pe on pe.project_id = ${access.projectId}::uuid and pe.id = r.id and pe.guests where ${guestsRead(sql`pe.project_id`, sql`r.tree`)}`)).map(({ id, tree }) => `${id} ${tree}`));
  // Whose changes a version carries now, and carried when it was asked for: accepted since, it still runs as it was sent.
  const now = versions.length ? await marks(db, access, versions) : new Map<string, LockedExtension['guests']>();
  const guests = list(new Set([...versions.flatMap((one) => one.guests), ...[...now.values()].flat()].flatMap(({ id }) => id ?? [])));
  const names = new Map(versions.length ? rowsOf<{ id: string; name: string; avatar: Avatar; known: boolean }>(await db.execute(sql`select u.id, ${calledSql(sql`u.id`)} as name, u.avatar, ${knownTo(access, sql`u.id`)} as known from "user" u where u.id in ${guests}`)).map((row) => [row.id, row]) : []);
  const stamp = (guest: LockedExtension['guests'][number]): Stamp => stampOf({ user_id: guest.id, user_name: names.get(guest.id ?? '')?.name ?? null, user_avatar: names.get(guest.id ?? '')?.avatar ?? null, role: 'guest', at: guest.at }, names.get(guest.id ?? '')?.known ?? false);
  const person = (id: string | null, name: string | null, avatar: Avatar | null, known: boolean) => id !== null && known ? { id, name: name ?? '', avatar: avatar ?? undefined } : null;
  return found.map((row) => ({
    id: row.id, projectId: row.project_id, commit: row.commit, comp: row.comp, settings: row.settings,
    extensions: row.extensions.filter((one) => isRelease(one) || !told || told.has(`${one.id} ${one.tree}`)).map((one) => {
      if (isRelease(one)) return one;
      const carries = one.guests.length ? one.guests : now.get(`${one.id} ${one.tree}`) ?? [];
      return { id: one.id, extensionId: one.extensionId, tree: one.tree, guests: carries.map(stamp), blocked: blocked.has(one.tree) };
    }),
    from: person(row.asked_by, row.from_name, row.from_avatar, row.from_known), to: person(row.asked_of, row.to_name, row.to_avatar, row.to_known), state: row.state,
    askedAt: row.asked_at, expiresAt: row.expires_at, answeredAt: row.answered_at, endedAt: row.ended_at, drive: row.drive, drawn: row.drawn, failure: row.failure,
    video: row.video === null ? null : { sha256: row.video, size: Number(row.video_size ?? 0), state: row.video_state === 'stored' ? 'stored' : 'removed' },
  }));
}
/** Everyone whose unaccepted change each of these versions of the project carries. */
const marks = async (db: Db, access: ProjectAccess, versions: { tree: string }[]): Promise<Map<string, LockedExtension['guests']>> =>
  new Map([...await guestsOn(db, access, versions.map(({ tree }) => tree))].map(([name, all]) => [name, all.map(({ user_id, at }) => ({ id: user_id, at }))]));

export const listRenders = async (db: Db, access: ProjectAccess, userId: string) => toRequests(db, access, await requests(db, access, userId));
/** One request the caller may see, or a 404. */
async function one(db: Db, access: ProjectAccess, userId: string, id: string): Promise<Row> {
  const [row] = await requests(db, access, userId, id);
  if (!row) throw notFound();
  return row;
}
const dto = async (db: Db, access: ProjectAccess, userId: string, id: string) => (await toRequests(db, access, [await one(db, access, userId, id)]))[0]!;

/** The files a version uses that aren't in the cloud, by what its assets call them. */
async function absentFrom(db: Db, access: ProjectAccess, userId: string, commit: string) {
  const [version] = rowsOf<{ tree: string }>(await db.execute(sql`select tree from object_links where sha = ${commit}`));
  const { files } = await closureOf(db, access, [version!.tree]), names = new Map((await assetsIn(db, files)).flatMap(({ name, originals, proxy }) => [...originals, ...(proxy ? [proxy] : [])].map((sha256) => [sha256, name] as const)));
  return rowsOf<KnownRow & { sha256: string; size: string; state: 'drive' | 'removed' }>(await db.execute(sql`select m.sha256, m.size, m.state, ${knownTo(access, sql`m.by`)} as known, ${stampColumns(sql`m.by`, sql`m.role`, sql`m.at`)} from project_media m
    where m.project_id = ${access.projectId}::uuid and m.state <> 'stored' and m.sha256 in ${list(await mediaIn(db, access, files))} order by m.sha256`))
    .map((row) => ({ sha256: row.sha256, size: Number(row.size), state: row.state, name: names.get(row.sha256) ?? '', by: stampOf(row, row.known), yours: row.state === 'drive' && row.user_id === userId }));
}
export async function readRender(db: Db, access: ProjectAccess, userId: string, id: string) {
  const row = await one(db, access, userId, id);
  return { request: (await toRequests(db, access, [row]))[0]!, absent: await readsVersion(db, access, row.commit) ? await absentFrom(db, access, userId, row.commit) : [] };
}

/** Whom the caller can ask to render the newest version they read, and its files that aren't in the cloud. */
export async function renderPeople(db: Db, access: ProjectAccess, userId: string, branch: Branch) {
  const ref = await projectRef(db, access.projectId, branch), commit = access.as === 'guest' ? ref?.guestCommit : ref?.commit;
  if (!commit) return { commit: null, people: [], absent: [] };
  const people = rowsOf<{ id: string; name: string; avatar: Avatar; as: Stamp['as']; seen: 'now' | 'day' | 'week' | null }>(await db.execute(sql`select u.id, ${calledSql(sql`u.id`)} as name, u.avatar, p.as,
      case when s.at > now() - interval '6 minutes' then 'now' when s.at > now() - interval '1 day' then 'day' when s.at > now() - interval '7 days' then 'week' end as seen
    from (select m.user_id, m.role::text as as from workspace_members m where m.workspace_id = ${access.workspaceId}::uuid
      union all select g.user_id, 'guest' from project_guests g where g.project_id = ${access.projectId}::uuid and ${guestsRead(sql`g.project_id`, sql`${commit}`)}
        and not exists (select 1 from workspace_members m where m.workspace_id = ${access.workspaceId}::uuid and m.user_id = g.user_id)) p
    join "user" u on u.id = p.user_id left join account_seen s on s.user_id = u.id
    where u.id <> ${userId} and (p.as = 'owner' or ${knownTo(access, sql`u.id`)}) order by s.at desc nulls last, name, u.id`));
  return { commit, people: people.map(({ id, name, avatar, as, seen }) => ({ user: { id, name, avatar }, as, seen })), absent: await absentFrom(db, access, userId, commit) };
}

const readsVersion = async (db: Db, access: ProjectAccess, commit: string): Promise<boolean> => rowsOf(await db.execute(sql`select 1 from project_commits c where c.project_id = ${access.projectId}::uuid and c.sha = ${commit} and c.retired_at is null
  ${access.as === 'guest' ? sql`and ${guestsRead(sql`c.project_id`, sql`c.sha`)}` : sql``}`)).length > 0;

type Trouble = { id: string; why: 'unknown' | 'blocked' | 'not_theirs' };
/** The extensions this caller couldn't have pushed the project with: not a version it or its library holds, not theirs to
    read, not a release of the Store, or blocked. */
async function troubles(db: Db, access: ProjectAccess, extensions: Asked['extensions']): Promise<Trouble[]> {
  const versions = extensions.flatMap((one) => 'tree' in one ? [one] : []), releases = extensions.flatMap((one) => 'tree' in one ? [] : [{ id: one.id, repo: one.id.slice('store:'.length), release: one.release }]);
  const blocked = await blockedTrees(db, access.workspaceId), found = rowsOf<{ id: string; tree: string }>(await db.execute(sql`select r.id, r.tree
    from ${rows(versions, 'id text, "extensionId" text, tree text')} join project_extensions pe on pe.project_id = ${access.projectId}::uuid and pe.id = r.id and pe.extension_id = r."extensionId"
    where (exists (select 1 from extension_commits x where x.workspace_id = ${access.workspaceId}::uuid and x.id = r.id and x.tree = r.tree and x.retired_at is null)
        or exists (select 1 from project_versions v where v.project_id = pe.project_id and v.id = r.id and v.tree = r.tree))
      ${access.as === 'guest' ? sql`and pe.guests and ${guestsRead(sql`pe.project_id`, sql`r.tree`)}` : sql``}`));
  const there = new Map(found.map(({ id, tree }) => [id, blocked.has(tree)]));
  const known = new Set(releases.length ? rowsOf<{ id: string }>(await db.execute(sql`select r.id from ${rows(releases, 'id text, repo uuid, release uuid')} join releases s on s.id = r.release and s.repo_id = r.repo`)).map(({ id }) => id) : []);
  return [
    ...versions.flatMap(({ id }): Trouble[] => !there.has(id) ? [{ id, why: 'unknown' }] : there.get(id) ? [{ id, why: 'blocked' }] : []),
    ...releases.flatMap(({ id }): Trouble[] => known.has(id) ? [] : [{ id, why: 'unknown' }]),
  ];
}

/** What someone else is to the project, or null. */
const accessOf = (tx: Db, projectId: string, userId: string | null) => userId === null ? null
  : projectAccess(tx, { kind: 'person', userId }, projectId).catch((error: unknown) => { if (error instanceof V2Error && error.status === 404) return null; throw error; });

export async function askRender(data: Data, caller: Caller, projectId: string, asked: Asked): Promise<RenderRequest> {
  return data.tx(async (tx) => {
    const access = await still(tx, caller, projectId), { userId } = caller;
    const [before] = rowsOf<{ mine: boolean }>(await tx.execute(sql`select project_id = ${projectId}::uuid and asked_by = ${userId} as mine from render_requests where id = ${asked.id}::uuid`));
    if (before && !before.mine) throw new V2Error(400, 'bad_request');
    if (before) return dto(tx, access, userId, asked.id);
    if (asked.to === userId || new Set(asked.extensions.map(({ id }) => id)).size !== asked.extensions.length) throw new V2Error(400, 'bad_request');
    await requireHosting(tx, access.workspaceId);
    const to = await accessOf(tx, projectId, asked.to);
    // A guest can ask whom they see in the project, and learns of nobody else.
    const [seen] = rowsOf<{ known: boolean }>(await tx.execute(sql`select ${knownTo(access, sql`${asked.to}`)} as known`));
    if (!to || !(seen!.known || to.as === 'owner') || !await readsVersion(tx, access, asked.commit)) throw notFound();
    const own = await troubles(tx, access, asked.extensions), refused = new Set(own.map(({ id }) => id));
    const theirs = (await troubles(tx, to, asked.extensions)).filter(({ id }) => !refused.has(id)).map(({ id }) => ({ id, why: 'not_theirs' as const })), version = !await readsVersion(tx, to, asked.commit);
    if (own.length || theirs.length || version) throw syncError({ code: 'render_refused', version, extensions: [...own, ...theirs] });
    within('renders', rowsOf<{ open: number }>(await tx.execute(sql`select count(*)::int as open from render_requests r where r.asked_by = ${userId} and ${isOpen}`))[0]!.open);

    const marked = await marks(tx, access, asked.extensions.flatMap((one) => 'tree' in one ? [one] : []));
    const extensions = asked.extensions.map((one) => 'tree' in one ? { ...one, guests: marked.get(`${one.id} ${one.tree}`) ?? [] } : one) satisfies (LockedExtension | LockedRelease)[];
    await tx.execute(sql`insert into render_requests (id, project_id, commit, comp, settings, extensions, asked_by, asked_of, expires_at)
      values (${asked.id}::uuid, ${projectId}::uuid, ${asked.commit}, ${asked.comp}, ${JSON.stringify(asked.settings)}::jsonb, ${JSON.stringify(extensions)}::jsonb, ${userId}, ${asked.to}, now() + ${week})`);
    const detail = { project: await about(tx, projectId), person: await named(tx, userId), render: { id: asked.id } };
    await tell(tx, [asked.to], 'render_asked', detail);
    await record(tx, access.workspaceId, userId, 'render_asked', { ...detail, person: await named(tx, asked.to) });
    return dto(tx, access, userId, asked.id);
  });
}

/** What a yes to the caller's drive names: these files, whatever their number. */
export async function driveSubject(drive: string[]): Promise<string> {
  const hash = await crypto.subtle.digest('SHA-256', new TextEncoder().encode([...new Set(drive)].sort().join('\n')));
  return Array.from(new Uint8Array(hash), (byte) => byte.toString(16).padStart(2, '0')).join('');
}
type Part = 'asked_by' | 'asked_of';
/** The request, for the person whose part in it this is; anyone else who may see it is told it isn't theirs. */
export async function mine(db: Db, access: ProjectAccess, userId: string, id: string, part: Part): Promise<Row> {
  const row = await one(db, access, userId, id);
  if (row[part] !== userId) throw new V2Error(403, 'not_yours');
  return row;
}

/** One person's step in a request: what `work` changes, and who hears of it. Nothing happens to a request that isn't in
    one of `states`, but the same step taken again. */
async function step(data: Data, caller: Caller, projectId: string, id: string, part: Part, states: RenderRequest['state'][], again: (row: Row) => boolean, news: NoticeKind, work: (tx: Db, access: ProjectAccess, row: Row) => Promise<SQL>): Promise<RenderRequest> {
  return data.tx(async (tx) => {
    const access = await still(tx, caller, projectId), { userId } = caller, row = await mine(tx, access, userId, id, part);
    if (again(row)) return dto(tx, access, userId, id);
    if (!states.includes(row.state)) throw changed();
    await tx.execute(sql`update render_requests set ${await work(tx, access, row)} where id = ${id}::uuid`);
    const other = part === 'asked_by' ? row.asked_of : row.asked_by;
    if (other) await tell(tx, [other], news, { project: await about(tx, projectId), person: await named(tx, userId), render: { id } });
    return dto(tx, access, userId, id);
  });
}
const ended = (state: 'declined' | 'cancelled') => async () => sql`state = ${state}, ended_at = now()`;

export const acceptRender = (data: Data, caller: Caller, projectId: string, id: string, { drive }: Body<'Accept'>) => step(data, caller, projectId, id, 'asked_of', ['asked'], (row) => row.state === 'accepted' && row.drive.join() === [...new Set(drive)].sort().join(), 'render_accepted', async (tx, access, row) => {
  // As it was asked, still: by someone who may, of a version both read, with nothing in it blocked since.
  const from = await accessOf(tx, projectId, row.asked_by);
  for (const who of [from, access]) if (!who || !await readsVersion(tx, who, row.commit) || (await troubles(tx, who, row.extensions)).length) throw changed();
  const absent = new Set((await absentFrom(tx, access, caller.userId, row.commit)).map(({ sha256 }) => sha256));
  if (drive.some((sha256) => !absent.has(sha256))) throw changed();
  return sql`state = 'accepted', answered_at = now(), expires_at = now() + ${week}, drive = array(select jsonb_array_elements_text(${JSON.stringify([...new Set(drive)].sort())}::jsonb))`;
});
export const declineRender = (data: Data, caller: Caller, projectId: string, id: string) => step(data, caller, projectId, id, 'asked_of', ['asked'], (row) => row.state === 'declined', 'render_declined', ended('declined'));
export const cancelRender = (data: Data, caller: Caller, projectId: string, id: string) => step(data, caller, projectId, id, 'asked_by', ['asked', 'accepted'], (row) => row.state === 'cancelled', 'render_cancelled', ended('cancelled'));

/** How far the person asked is. Nobody hears of it, and one that ended meanwhile stays as it is. */
export async function renderDrawn(db: Db, access: ProjectAccess, userId: string, id: string, drawn: number): Promise<void> {
  if ((await mine(db, access, userId, id, 'asked_of')).state !== 'accepted') throw changed();
  await db.execute(sql`update render_requests set drawn = ${drawn} where id = ${id}::uuid and state = 'accepted'`);
}
export const failRender = (data: Data, caller: Caller, projectId: string, id: string, { reason, media }: Body<'Fail'>) => step(data, caller, projectId, id, 'asked_of', ['accepted'], (row) => row.state === 'failed', 'render_failed', async (tx, access, row) => {
  const [version] = rowsOf<{ tree: string }>(await tx.execute(sql`select tree from object_links where sha = ${row.commit}`)), uses = new Set(await mediaIn(tx, access, (await closureOf(tx, access, [version!.tree])).files));
  if (media.some((sha256) => !uses.has(sha256))) throw new V2Error(400, 'bad_request');
  return sql`state = 'failed', ended_at = now(), failure = ${JSON.stringify({ reason, media })}::jsonb`;
});

/** Makes the video, which the renderer sent like any file, one of the project's for good: its people's to read, its
    guests' once they may read the version it shows. */
export const finishRender = (data: Data, caller: Caller, projectId: string, id: string, sha256: string) => step(data, caller, projectId, id, 'asked_of', ['accepted'], (row) => row.state === 'done' && row.video === sha256, 'render_finished', async (tx, access, row) => {
  const { workspaceId, as } = access, { userId } = caller;
  if (as !== 'guest') await takeMedia(tx, access, userId, [sha256], 'removed', 'render');
  const there = rowsOf(await tx.execute(sql`update project_media m set leased_until = null, kind = case kind when 'other' then 'render' else kind end, guests = guests or ${guestsRead(sql`m.project_id`, sql`${row.commit}`)}
    where project_id = ${projectId}::uuid and sha256 = ${sha256} and state = 'stored' ${as === 'guest' ? sql`and guests` : sql``} returning 1`));
  if (!there.length) throw syncError({ code: 'objects_missing', objects: [], media: [sha256] });
  await keepMedia(tx, workspaceId, [sha256]);
  await record(tx, workspaceId, userId, 'render_finished', { project: await about(tx, projectId), render: { id } });
  return sql`state = 'done', ended_at = now(), video = ${sha256}`;
});
