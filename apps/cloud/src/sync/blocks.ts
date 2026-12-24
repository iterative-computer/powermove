/* Which versions of extensions a workspace won't load. An owner blocks one; whatever is made from it is blocked with it,
   until a version an owner cleared since. What a version was made from is written down when its files first come, so files
   the workspace had before are not blocked by coming back. */
import { sql } from 'drizzle-orm';
import { ownerOf, type Caller, type Place } from '../access';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { extensionBlocks } from '../db/schema';
import { readable } from '../objects/closure';
import { membersOf, record, tell } from '../people';
import { key } from './marks';

export interface Origin { id: string; tree: string; from: string[] }
/** Writes down what new versions were made from. Each list is in the order its versions came, and its first word on one
    counts; what several lists say of one is all true. */
export async function recordOrigins(tx: Db, workspaceId: string, ...lists: Origin[][]): Promise<void> {
  const all = new Map<string, { id: string; tree: string; from: Set<string> }>();
  for (const said of lists.map((one) => new Map([...one].reverse().map((origin) => [key(origin), origin])))) for (const [name, { id, tree, from }] of said) {
    const origin = all.get(name) ?? { id, tree, from: new Set() };
    for (const one of from) if (one !== tree) origin.from.add(one);
    all.set(name, origin);
  }
  if (all.size) await tx.execute(sql`insert into extension_origins (workspace_id, id, tree, made_from) select ${workspaceId}::uuid, r.id, r.tree, array(select jsonb_array_elements_text(r."from"))
    from ${rows([...all.values()].map(({ from, ...one }) => ({ ...one, from: [...from] })), 'id text, tree text, "from" jsonb')} on conflict do nothing`);
}

export interface Blocks { blocked: { id: string; tree: string; derived: boolean }[]; cleared: { id: string; tree: string }[] }
/** Every version the workspace won't load, and those an owner cleared. For a guest, the ones they may read. */
export async function blocksOf(db: Db, access: Place): Promise<Blocks> {
  const { workspaceId } = access, theirs = access.as === 'guest' ? sql`where ${readable(access, sql`f.tree`)}` : sql``;
  const found = rowsOf<{ id: string; tree: string; state: 'blocked' | 'derived' | 'cleared' }>(await db.execute(sql`with recursive bad(id, tree, at, derived) as (
      select id, tree, at, false from extension_blocks where workspace_id = ${workspaceId}::uuid and not cleared
      union select o.id, o.tree, b.at, true from bad b join extension_origins o on o.workspace_id = ${workspaceId}::uuid and o.made_from @> array[b.tree]
        where not exists (select 1 from extension_blocks c where c.workspace_id = o.workspace_id and c.tree = o.tree and c.cleared and c.at > b.at)
    )
    select f.id, f.tree, f.state from (select id, tree, case when bool_and(derived) then 'derived' else 'blocked' end as state, min(at) as at from bad group by id, tree
      union all select id, tree, 'cleared', at from extension_blocks c where workspace_id = ${workspaceId}::uuid and cleared and not exists (select 1 from bad where bad.tree = c.tree)) f ${theirs} order by f.at, f.id, f.tree`));
  return {
    blocked: found.flatMap(({ id, tree, state }) => state === 'cleared' ? [] : [{ id, tree, derived: state === 'derived' }]),
    cleared: found.flatMap(({ id, tree, state }) => state === 'cleared' ? [{ id, tree }] : []),
  };
}
/** Their trees: blocked whatever id one comes under. */
export const blockedTrees = async (db: Db, workspaceId: string) => new Set((await blocksOf(db, { projectId: null, workspaceId, as: 'member' })).blocked.map(({ tree }) => tree));

type Version = { id: string; tree: string };
export const block = (data: Data, caller: Caller, workspaceId: string, { id, tree }: Version) => data.tx(async (tx) => {
  await ownerOf(tx, caller, workspaceId, { hold: true });
  await tx.execute(sql`delete from extension_blocks where workspace_id = ${workspaceId}::uuid and tree = ${tree} and cleared`);
  const [made] = await tx.insert(extensionBlocks).values({ workspaceId, id, tree, by: caller.userId }).onConflictDoNothing().returning({ id: extensionBlocks.id });
  if (!made) return;
  await tell(tx, await membersOf(tx, workspaceId), 'extension_blocked', { extension: { id, tree } }, caller.userId);
  await record(tx, workspaceId, caller.userId, 'extension_blocked', { extension: { id, tree } });
});
/** Lets one load, and what is made from it. One nobody blocked needs that only if the workspace doesn't have it yet. */
export const clear = (data: Data, caller: Caller, workspaceId: string, { id, tree }: Version) => data.tx(async (tx) => {
  await ownerOf(tx, caller, workspaceId, { hold: true });
  const { blocked, cleared } = await blocksOf(tx, { projectId: null, workspaceId, as: 'member' });
  const had = rowsOf(await tx.execute(sql`select 1 from extension_origins where workspace_id = ${workspaceId}::uuid and tree = ${tree} limit 1`)).length > 0;
  if (!blocked.some((one) => one.tree === tree) && (had || cleared.some((one) => one.tree === tree))) return;
  await tx.execute(sql`delete from extension_blocks where workspace_id = ${workspaceId}::uuid and tree = ${tree}`);
  await tx.insert(extensionBlocks).values({ workspaceId, id, tree, by: caller.userId, cleared: true });
  await record(tx, workspaceId, caller.userId, 'extension_unblocked', { extension: { id, tree } });
});
