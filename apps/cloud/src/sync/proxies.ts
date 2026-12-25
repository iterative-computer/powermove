/* What a project's assets say their files are: originals, and the small proxies named beside them. A workspace can take
   proxies only. The server can't tell one kind of bytes from the other, so this goes by what the asset's record says, and
   a file any record calls an original is one. What nothing smaller stands in for (a still, a sound without a proxy, a
   video as small as its proxy would be) is no original here: it goes as it is. */
import { sql } from 'drizzle-orm';
import { list, rowsOf } from '../db/list';
import type { Db } from '../db/client';
import { hasToGive } from '../media/store';
import { syncError } from '../v2-error';

/** `length`: of its originals together, as the record says. */
export interface Asset { name: string; originals: string[]; proxy: string | null; length: number; whole: boolean; versions: boolean }
/** The assets among a project's files, and the versions of originals it keeps beside them. */
export async function assetsIn(db: Db, files: string[]): Promise<Asset[]> {
  return rowsOf<{ media: string[]; asset: { name: string; proxy: string | null; length: number; whole?: true } | null }>(await db.execute(sql`select to_jsonb(l.media) as media, l.facts->'asset' as asset
    from object_links l where l.sha in ${list(files)} and (l.facts->'asset' is not null or l.facts->'originals' is not null)`))
    .map(({ media, asset }) => ({ name: asset?.name ?? '', proxy: asset?.proxy ?? null, length: asset?.length ?? 0, whole: asset?.whole ?? false, versions: !asset, originals: media.filter((sha256) => sha256 !== asset?.proxy) }));
}

/** Those of a push's `assets` that hold footage, with their originals. The list of versions says of a file only that it is
    kept: whether that is an original is for the asset that names it, now or when the project first had it. */
export async function footageOf(tx: Db, projectId: string, guest: boolean, assets: Asset[]): Promise<Asset[]> {
  const listed = new Set(assets.filter(({ versions }) => versions).flatMap(({ originals }) => originals)), said = new Set(assets.filter(({ versions }) => !versions).flatMap(({ originals }) => originals));
  if (listed.size) for (const { sha256 } of rowsOf<{ sha256: string }>(await tx.execute(sql`select m.sha256 from project_media m where m.project_id = ${projectId}::uuid and m.leased_until is null and m.kind = 'other' and ${mayKnow(guest)} and m.sha256 in ${list(listed)}`))) said.add(sha256);
  return assets.filter(({ whole }) => !whole).map((asset) => asset.versions ? { ...asset, originals: asset.originals.filter((sha256) => !said.has(sha256)) } : asset);
}

export async function takesOnlyProxies(db: Db, workspaceId: string): Promise<boolean> {
  return rowsOf<{ only: boolean }>(await db.execute(sql`select proxies_only as only from workspaces where id = ${workspaceId}::uuid`))[0]?.only ?? false;
}

/** Writes down what each file of the project is. Never the other way: an original isn't made a proxy by naming it as one. */
export async function nameKinds(tx: Db, projectId: string, assets: Asset[]): Promise<void> {
  if (!assets.length) return;
  const originals = list(new Set(assets.flatMap((asset) => asset.originals))), proxies = list(new Set(assets.flatMap(({ proxy }) => proxy ?? [])));
  await tx.execute(sql`update project_media set kind = 'original' where project_id = ${projectId}::uuid and kind <> 'original' and sha256 in ${originals}`);
  await tx.execute(sql`update project_media set kind = 'proxy' where project_id = ${projectId}::uuid and kind not in ('original', 'proxy') and sha256 in ${proxies}`);
}

type Refused = { sha256: string; name: string; why: 'original' | 'no_proxy' };
const refuse = (files: Refused[]): void => {
  if (files.length) throw syncError({ code: 'proxies_only', files: [...new Map(files.map((file) => [file.sha256, file])).values()].slice(0, 1000) });
};

/** Whether a project's guests may know it has the file `m`. */
export const guestsKnow = sql`(m.guests or m.state <> 'stored' and m.role = 'guest')`;
/** What refuses a guest says no more of the others than that. */
const mayKnow = (guest: boolean) => guest ? guestsKnow : sql`true`;

/** Before a push gives the project anything: refuses originals it would store, and ones new to the project that have no
    proxy. What the project had as an original stays as it is; what it had as something else is one only from now on. */
export async function refuseOriginals(tx: Db, projectId: string, workspaceId: string, guest: boolean, assets: Asset[], drive: { sha256: string; noProxy?: boolean }[]): Promise<void> {
  const known = new Map(rowsOf<{ sha256: string; state: string; back: boolean }>(await tx.execute(sql`select m.sha256, m.state, ${hasToGive(workspaceId, sql`m.sha256`)} as back
    from project_media m where m.project_id = ${projectId}::uuid and m.leased_until is null and m.kind = 'original' and ${mayKnow(guest)} and m.sha256 in ${list(new Set(assets.flatMap((asset) => asset.originals)))}`)).map((row) => [row.sha256, row]));
  const kept = new Map(drive.map((file) => [file.sha256, file])), proxied = new Set(assets.flatMap(({ originals, proxy }) => proxy ? originals : []));
  refuse(assets.flatMap(({ name, originals }) => originals.flatMap((sha256): Refused[] => {
    const before = known.get(sha256), here = kept.get(sha256);
    if (before && !(before.state === 'removed' && before.back && !guest && !here)) return [];
    if (!here) return [{ sha256, name, why: 'original' }];
    return proxied.has(sha256) || here.noProxy ? [] : [{ sha256, name, why: 'no_proxy' }];
  })));
}

/** Once the push's files are the project's: refuses a new original whose proxy isn't stored here, or isn't smaller. */
export async function refuseUnproxied(tx: Db, projectId: string, assets: Asset[], drive: { sha256: string; noProxy?: boolean }[]): Promise<void> {
  const kept = new Set(drive.filter((file) => !file.noProxy).map(({ sha256 }) => sha256)), asked = assets.filter(({ originals }) => originals.some((sha256) => kept.has(sha256)));
  const stored = new Map(rowsOf<{ sha256: string; size: string }>(await tx.execute(sql`select sha256, size from project_media where project_id = ${projectId}::uuid and state = 'stored' and kind = 'proxy' and sha256 in ${list(asked.flatMap(({ proxy }) => proxy ?? []))}`)).map((row) => [row.sha256, Number(row.size)]));
  const proxied = new Set(asked.flatMap(({ originals, proxy, length }) => proxy && (stored.get(proxy) ?? Infinity) < length ? originals : []));
  refuse(asked.flatMap(({ name, originals }) => originals.filter((sha256) => kept.has(sha256) && !proxied.has(sha256)).map((sha256): Refused => ({ sha256, name, why: 'no_proxy' }))));
}

/** Refuses to store a file the project knows as an original kept elsewhere (`states`), in a workspace that takes only
    proxies. `guest`: asked for one who only named it. A file they may not know is refused once they have sent it. */
export async function refuseBytes(db: Db, projectId: string, workspaceId: string, media: string[], states: ('drive' | 'removed')[] = ['drive', 'removed'], guest = false): Promise<void> {
  if (!await takesOnlyProxies(db, workspaceId)) return;
  refuse(rowsOf<{ sha256: string }>(await db.execute(sql`select m.sha256 from project_media m where m.project_id = ${projectId}::uuid and m.kind = 'original' and m.state::text in ${list(states)} and ${mayKnow(guest)} and m.sha256 in ${list(media)}`)).map(({ sha256 }) => ({ sha256, name: '', why: 'original' })));
}
