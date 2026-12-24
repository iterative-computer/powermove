/* Whose change a version of an extension carries, while nobody who may has accepted it. The one place that decides it: for a
   project's push and a Library's, on a line or held.

   A mark follows the change wherever whoever pushes could have it from: every workspace they are in, as a member or as a
   guest of one of its projects. Accepting it in the workspace pushed to settles it there. Elsewhere, what someone did
   themselves is no stranger's change, and whose it is isn't told.

   A file a guest brought counts in the extension they brought it to. In any other it counts while some project is still on a
   guest's version of that extension: once the change is undone, a licence it had in common with others is only a licence.
   What an extension's own line holds already is no news in it. */
import { sql } from 'drizzle-orm';
import type { Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { closureOf, everything } from '../objects/closure';

export interface Mark { guest: string | null; at: string }
export const key = ({ id, tree }: { id: string; tree: string }) => `${id} ${tree}`;
const unaccepted = sql`v.guest_mark and v.accepted_at is null`;

export class Marks {
  private constructor(private readonly tx: Db, private readonly workspaceId: string, private readonly userId: string, /** On a line here already. */ private readonly clean: Set<string>, private readonly here: Map<string, Mark>, private readonly away: Map<string, Mark>) {}

  static async read(tx: Db, workspaceId: string, userId: string): Promise<Marks> {
    const versions = async <T>(where: ReturnType<typeof sql>) => rowsOf<T>(await tx.execute(sql`select v.id, v.tree, v.guest, v.guest_at::text as at from project_versions v join projects p on p.id = v.project_id where ${unaccepted} and ${where}`));
    return new Marks(tx, workspaceId, userId,
      new Set(rowsOf<{ id: string; tree: string }>(await tx.execute(sql`select id, tree from extension_commits where workspace_id = ${workspaceId}::uuid`)).map(key)),
      new Map((await versions<Mark & { id: string; tree: string }>(sql`p.workspace_id = ${workspaceId}::uuid`)).map((row) => [key(row), row])),
      new Map((await versions<Mark & { tree: string }>(sql`${elsewhere(sql`p.workspace_id`, workspaceId, userId)} and v.guest is distinct from ${userId}
        and not exists (select 1 from project_versions a join projects ap on ap.id = a.project_id where ap.workspace_id = ${workspaceId}::uuid and a.tree = v.tree and a.accepted_at is not null)`)).map(({ tree, at }) => [tree, { guest: null, at }])));
  }

  /** A version the library took is its own. */
  onLine(version: { id: string; tree: string }): boolean { return this.clean.has(key(version)); }

  async of(version: { id: string; extensionId: string; tree: string }): Promise<Mark | null> {
    if (this.onLine(version)) return null;
    return this.here.get(key(version)) ?? this.away.get(version.tree) ?? this.inside(version);
  }

  private async inside({ id, extensionId, tree }: { id: string; extensionId: string; tree: string }): Promise<Mark | null> {
    const { tx, workspaceId, userId } = this;
    const now = rowsOf<{ tree: string }>(await tx.execute(sql`select c.tree from workspace_extensions e join extension_commits c on c.workspace_id = e.workspace_id and c.id = e.id and c.sha = e.commit where e.workspace_id = ${workspaceId}::uuid and e.id = ${id}`)).map((row) => row.tree);
    const had = new Set(now.length ? everything(await closureOf(tx, null, now)) : []), files = everything(await closureOf(tx, null, [tree])).filter((sha) => !had.has(sha));
    const [found] = rowsOf<Mark>(await tx.execute(sql`select case when g.workspace_id = ${workspaceId}::uuid then g.guest end as guest, g.at::text as at from guest_content g where g.accepted_at is null and g.sha in ${list(files)}
      and (g.workspace_id = ${workspaceId}::uuid or ${elsewhere(sql`g.workspace_id`, workspaceId, userId)} and g.guest is distinct from ${userId}
        and not exists (select 1 from guest_content a where a.workspace_id = ${workspaceId}::uuid and a.sha = g.sha and a.accepted_at is not null))
      and (g.extension_id = ${extensionId} or exists (select 1 from projects p join project_refs f on f.project_id = p.id join object_links c on c.sha in (f.commit, f.guest_commit) join object_links t on t.sha = c.tree join object_links l on l.sha = t.facts->>'lock'
        cross join lateral jsonb_array_elements(l.facts->'extensions') e join project_versions v on v.project_id = p.id and v.id = e->>'id' and v.tree = e->>'tree' and ${unaccepted}
        where p.workspace_id = g.workspace_id and e->>'extensionId' = g.extension_id))
      order by g.workspace_id = ${workspaceId}::uuid desc limit 1`));
    return found ?? null;
  }
}

/** Another workspace whoever pushes is in. */
const elsewhere = (workspace: ReturnType<typeof sql>, workspaceId: string, userId: string) => sql`(${workspace} <> ${workspaceId}::uuid and ${workspace} in (select workspace_id from workspace_members where user_id = ${userId}
  union select gp.workspace_id from project_guests pg join projects gp on gp.id = pg.project_id where pg.user_id = ${userId}))`;
