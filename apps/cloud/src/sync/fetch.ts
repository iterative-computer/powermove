/* What a pull reads: objects in the Store's frame format, and media by short-lived links. */
import { sql } from 'drizzle-orm';
import type { z } from 'zod';
import type { MediaKind, Stamp, Sync } from '@powermove/registry/wire';
import type { Place, ProjectAccess } from '../access';
import type { Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { ancestry, closureOf, everything, locksOf, mediaIn, missingFrom, readable } from '../objects/closure';
import type { StoredObject } from '../objects/frames';
import { seal, unseal } from '../sealed';
import { syncError } from '../v2-error';
import { iso, knownTo, stampColumns, stampOf, type KnownRow } from './refs';

/** More commits than a project will have; past it a walk stops rather than run away. */
const COMMITS = 100_000;
const never = () => sql`false`;

/** What the caller may read of these, with the bytes each takes. */
async function sizesOf(db: Db, access: Place, shas: string[]): Promise<(StoredObject & { type: string })[]> {
  return rowsOf<StoredObject & { type: string }>(await db.execute(sql`select o.sha, w.size, o.type::text as type from objects o join workspace_objects w on w.sha = o.sha and w.workspace_id = ${access.workspaceId}::uuid
    where o.sha in ${list(shas)} and ${readable(access, sql`o.sha`)}`)).map((row) => ({ ...row, size: Number(row.size) }));
}

export async function listObjects(db: Db, access: Place, want: string[], have: string[]): Promise<StoredObject[]> {
  const wanted = await sizesOf(db, access, want), there = new Map(wanted.map((object) => [object.sha, object.type]));
  const absent = want.filter((sha) => !there.has(sha));
  if (absent.length) throw syncError({ code: 'objects_missing', objects: absent, media: [] });
  const known = await sizesOf(db, access, have), of = (some: typeof wanted, type: string) => some.filter((object) => object.type === type).map(({ sha }) => sha);
  const old = await ancestry(db, access, of(known, 'commit'), never, COMMITS), before = new Set(old.map(({ sha }) => sha)), tips = new Set(have);
  const commits = (await ancestry(db, access, of(wanted, 'commit'), never, COMMITS)).filter(({ sha, readable: may }) => may && !before.has(sha));
  const held = new Set(everything(await closureOf(db, access, [...of(known, 'tree'), ...old.flatMap(({ sha, tree }) => tips.has(sha) && tree ? [tree] : [])])));
  const files = everything(await closureOf(db, access, [...of(wanted, 'tree'), ...commits.flatMap(({ tree }) => tree ?? [])])).filter((sha) => !held.has(sha));
  const order = ['commit', 'tree', 'blob'];
  return (await sizesOf(db, access, [...commits.map(({ sha }) => sha), ...of(wanted, 'blob'), ...files])).sort((a, b) => order.indexOf(a.type) - order.indexOf(b.type)).map(({ sha, size }) => ({ sha, size }));
}

/** The objects asked for, in that order, or a refusal that names what the caller can't have. */
export async function objectsFor(db: Db, access: Place, shas: string[]): Promise<StoredObject[]> {
  const found = new Map((await sizesOf(db, access, shas)).map((object) => [object.sha, object])), absent = shas.filter((sha) => !found.has(sha));
  if (absent.length) throw syncError({ code: 'objects_missing', objects: absent, media: [] });
  return shas.map((sha) => found.get(sha)!);
}

const LINK_MS = 15 * 60_000;
interface Link { project: string; user: string; sha256: string; expires: number }
type Download = z.infer<typeof Sync.Downloads.Res>['media'][number];
export async function downloads(db: Db, env: CloudflareBindings, access: ProjectAccess, userId: string, media: string[]): Promise<Download[]> {
  const found = new Map(rowsOf<KnownRow & { sha256: string; size: string; state: 'stored' | 'drive' | 'removed'; kind: MediaKind; mine: boolean }>(await db.execute(sql`
    select m.sha256, m.size, m.state, m.kind, ${access.as !== 'guest'} or m.guests as mine, ${knownTo(access, sql`m.by`)} as known, ${stampColumns(sql`m.by`, sql`m.role`, sql`m.at`)} from project_media m where m.project_id = ${access.projectId}::uuid and m.sha256 in ${list(media)}`)).map((row) => [row.sha256, row]));
  const expires = Date.now() + LINK_MS;
  return Promise.all(media.map(async (sha256): Promise<Download> => {
    const row = found.get(sha256), size = Number(row?.size);
    if (!row?.mine) return { sha256, state: 'unknown' };
    const { kind } = row;
    if (row.state === 'drive') return { sha256, state: 'drive', kind, size, by: stampOf(row, row.known) satisfies Stamp };
    if (row.state === 'removed') return { sha256, state: 'removed', kind, size };
    return { sha256, state: 'stored', kind, size, url: `/v2/media/${await seal(env, 'media', { project: access.projectId, user: userId, sha256, expires } satisfies Link)}`, expiresAt: new Date(expires).toISOString() };
  }));
}
export async function readLink(env: CloudflareBindings, token: string): Promise<Link | null> {
  const link = await unseal(env, 'media', token) as Link | null;
  return link && link.expires > Date.now() ? link : null;
}
/** Where a file's bytes are, while the caller may read it in this project. */
export async function mediaKey(db: Db, access: ProjectAccess, sha256: string): Promise<{ key: string; size: number } | null> {
  const [row] = rowsOf<{ key: string; size: string }>(await db.execute(sql`select b.key, b.size from project_media m join media_blobs b on b.sha256 = m.sha256 and b.ready
    where m.project_id = ${access.projectId}::uuid and m.sha256 = ${sha256} and m.state = 'stored' ${access.as === 'guest' ? sql`and m.guests` : sql``}`));
  return row ? { key: row.key, size: Number(row.size) } : null;
}

/** All that exactly one version of a project needs, and nothing of any other: its objects, the extension versions it is
    locked to with theirs, and its media with where each is. For whoever may read one version and no more. */
export async function versionOf(db: Db, projectId: string, commit: string) {
  const [there] = rowsOf<{ tree: string }>(await db.execute(sql`select l.tree from project_commits c join object_links l on l.sha = c.sha where c.project_id = ${projectId}::uuid and c.sha = ${commit} and c.retired_at is null`));
  if (!there) return null;
  const own = await closureOf(db, null, [there.tree]), extensions = (await locksOf(db, null, [commit])).get(commit) ?? [], sources = await closureOf(db, null, extensions.map(({ tree }) => tree));
  const media = rowsOf<{ sha256: string; size: string; state: 'stored' | 'drive' | 'removed'; kind: MediaKind }>(await db.execute(sql`select sha256, size, state, kind from project_media where project_id = ${projectId}::uuid and sha256 in ${list(await mediaIn(db, null, own.files))}`));
  return { objects: [...new Set([commit, ...everything(own), ...everything(sources)])], extensions, media: media.map((file) => ({ ...file, size: Number(file.size) })) };
}
