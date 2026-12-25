/* What only people decide about a shared project: what its guests may read, whether a guest's change is taken, and
   starting its history again. The routes ask for the person's signature first; here it is checked that what they said yes
   to is still what is there. */
import { sql } from 'drizzle-orm';
import type { z } from 'zod';
import type { Sync } from '@powermove/registry/wire';
import { lockWorkspace, projectAccess, type Caller, type ProjectAccess } from '../access';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { closureOf, everything, mediaIn, missingFrom } from '../objects/closure';
import { named, record, tell } from '../people';
import { dropUnreached } from '../sweep';
import { syncError, V2Error } from '../v2-error';
import { exposureOf, readersOf, settle } from './guests';
import { pushLock } from './lines';
import { movingMac } from './macs';
import { about, Move, still } from './push';
import { headLocks, libraryOf, projectRefs, refState, type RefState } from './refs';

type Body<K extends 'Expose' | 'Accept' | 'Restart'> = z.infer<(typeof Sync)[K]['Req']>['body'];
const changed = () => new V2Error(409, 'changed');

async function asMember(tx: Db, caller: Caller, projectId: string): Promise<ProjectAccess> {
  const access = await still(tx, caller, projectId);
  if (access.as === 'guest') throw new V2Error(403, 'members_only');
  return access;
}
/** Refuses a yes given with other readers in mind. */
async function sameReaders(tx: Db, projectId: string, shown: string[]): Promise<void> {
  const now = await readersOf(tx, projectId);
  if (now.length !== new Set(shown).size || now.some(({ id }) => !shown.includes(id))) throw changed();
}

export async function expose(data: Data, caller: Caller, projectId: string, { guests, extensions }: Body<'Expose'>): Promise<RefState> {
  return data.tx(async (tx) => {
    const access = await asMember(tx, caller, projectId);
    await sameReaders(tx, projectId, guests);
    const library = await libraryOf(tx, access.workspaceId), waiting = (await exposureOf(tx, projectId, library)).extensions;
    // Every version of an extension that would open, and none that wouldn't.
    const same = (a: { id: string; tree: string }) => (b: { id: string; tree: string }) => a.id === b.id && a.tree === b.tree;
    if (extensions.some((one) => !waiting.some(same(one))) || waiting.some((one) => extensions.some(({ id }) => id === one.id) && !extensions.some(same(one)))) throw changed();
    await tx.execute(sql`update project_extensions set guests = true where project_id = ${projectId}::uuid and id in ${list(extensions.map(({ id }) => id))}`);
    await settle(tx, projectId, library);
    const project = await about(tx, projectId);
    for (const extension of extensions) await record(tx, access.workspaceId, caller.userId, 'guests_may_read', { project, extension });
    return refState(tx, access, caller.userId);
  });
}

export async function accept(data: Data, caller: Caller, projectId: string, { id, tree, guests }: Body<'Accept'>): Promise<RefState> {
  return data.tx(async (tx) => {
    const access = await asMember(tx, caller, projectId), { workspaceId } = access;
    await sameReaders(tx, projectId, guests);
    const held = (await headLocks(tx, projectId)).flatMap(({ lock }) => lock).find((entry) => entry.id === id && entry.tree === tree && entry.held);
    const [marked] = rowsOf<{ guests: string[]; accepted: boolean }>(await tx.execute(sql`select coalesce((select jsonb_agg(g.guest order by g.at) from version_guests g where g.project_id = v.project_id and g.id = v.id and g.tree = v.tree and g.guest is not null), '[]') as guests,
      v.accepted_at is not null as accepted from project_versions v where v.project_id = ${projectId}::uuid and v.id = ${id} and v.tree = ${tree} and v.guest_mark`));
    if (!held || !marked) throw changed();
    if (marked.accepted) return refState(tx, access, caller.userId);
    const content = await closureOf(tx, access, [tree]);
    if ((await missingFrom(tx, access, content)).length) throw changed();
    // The version, wherever in the workspace it is named, and the files it is made of. Others a guest brought stay theirs.
    await tx.execute(sql`update project_versions v set accepted_by = ${caller.userId}, accepted_at = now() from projects p where p.id = v.project_id and p.workspace_id = ${workspaceId}::uuid and v.id = ${id} and v.tree = ${tree} and v.guest_mark and v.accepted_at is null`);
    await tx.execute(sql`update guest_content set accepted_at = now() where workspace_id = ${workspaceId}::uuid and accepted_at is null and sha in ${list(everything(content))}`);
    // Ones a guest of another workspace brought there too: here it is settled.
    await tx.execute(sql`insert into guest_content (workspace_id, sha, extension_id, accepted_at) select distinct ${workspaceId}::uuid, g.sha, ${held.extensionId}, now() from guest_content g
      where g.workspace_id <> ${workspaceId}::uuid and g.accepted_at is null and g.sha in ${list(everything(content))} on conflict do nothing`);
    const detail = { project: await about(tx, projectId), extension: { id, tree } };
    await tell(tx, marked.guests, 'guest_change_accepted', detail, caller.userId);
    await record(tx, workspaceId, caller.userId, 'guest_change_accepted', { ...detail, guests: await Promise.all(marked.guests.map((guest) => named(tx, guest))) });
    return refState(tx, access, caller.userId);
  });
}

export async function restart(data: Data, caller: Caller, projectId: string, asked: Body<'Restart'>, signedBy: string | null): Promise<RefState> {
  return data.tx(async (tx) => {
    const { workspaceId } = await projectAccess(tx, caller, projectId);
    await pushLock(tx, workspaceId);
    await lockWorkspace(tx, workspaceId);
    const access = await projectAccess(tx, caller, projectId, { hold: true });
    if (access.as !== 'owner') throw new V2Error(403, 'owners_only');
    const [done] = rowsOf<{ all: boolean }>(await tx.execute(sql`select exists (select 1 from project_refs where project_id = ${projectId}::uuid and commit = ${asked.to})
      and not exists (select 1 from ${rows(asked.extensions, 'id text, "to" text')} where not exists (select 1 from workspace_extensions e where e.workspace_id = ${workspaceId}::uuid and e.id = r.id and e.commit = r."to")) as all`));
    if (!done!.all) {
      // They end too, as their owner saw them: with nothing newer on one, and none more or fewer.
      const seen = new Map(asked.branches.map(({ id, commit }) => [id, commit])), now = (await projectRefs(tx, projectId)).filter(({ branch }) => branch !== null);
      if (now.length !== seen.size || now.some(({ branch, commit }) => seen.get(branch!) !== commit)) throw changed();
      const shows = await new Move(tx, access, null, caller.userId, { ...asked, driveMedia: [], giveMedia: [], withhold: true }, await movingMac(tx, access, caller.userId, asked.extensions, signedBy), true).run();
      // It starts again from what is there.
      if (shows.length) throw syncError({ code: 'bad_extension', extensions: shows.map((one) => one.split(' ')[0]!) });
      const [{ tree }] = rowsOf<{ tree: string }>(await tx.execute(sql`select tree from object_links where sha = ${asked.to}`)) as [{ tree: string }];
      await tx.execute(sql`delete from project_media where project_id = ${projectId}::uuid and leased_until is null and sha256 not in ${list(await mediaIn(tx, access, (await closureOf(tx, access, [tree])).files))}`);
      // Videos of the old history go with it, and nobody is still asked to make one.
      await tx.execute(sql`delete from render_requests where project_id = ${projectId}::uuid`);
      await dropUnreached(tx, workspaceId);
      await record(tx, workspaceId, caller.userId, 'history_started_again', { project: await about(tx, projectId) });
    }
    return refState(tx, access, caller.userId);
  });
}
