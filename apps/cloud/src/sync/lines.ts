/* The lines of a library: what takes them from the versions they are at to the next. A project's push moves them (push.ts)
   and so does the Library's own (library.ts); what holds for a line holds whichever it was. */
import { sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import { SYNC_LIMITS, type Exposure, type LineMove as Wire } from '@powermove/registry/wire';
import type { Place } from '../access';
import type { Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { ancestry, closureOf, everything, manifestsOf, missingFrom, parentsFirst, type Closure, type CommitNode } from '../objects/closure';
import type { LockEntry } from '../objects/links';
import { syncError, V2Error } from '../v2-error';
import { settle } from './guests';
import { libraryOf, type Line } from './refs';

export type LineMove = z.infer<typeof Wire>;

/** One push at a time in a workspace: a line can matter to all its projects. Taken before any row is locked, so two never
    wait for each other. */
export const pushLock = (tx: Db, workspaceId: string) => tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`push:${workspaceId}`}))`);

export interface Mark { guest: string | null; at: string }
export const key = ({ id, tree }: { id: string; tree: string }) => `${id} ${tree}`;
/** What the workspace knows of versions by now: `clean` on a line already, `marked` with a guest's change nobody accepted. */
export interface Marks { clean: Set<string>; marked: Map<string, Mark> }

/** Of these moves, those that would start a line in a team's library, whose members could then read it. */
export async function joining(db: Db, workspaceId: string, moves: LineMove[]): Promise<LineMove[]> {
  const starts = moves.filter(({ from }) => from === null);
  if (!starts.length) return [];
  const [there] = rowsOf<{ team: boolean; ids: string[] }>(await db.execute(sql`select personal_of is null as team, coalesce((select jsonb_agg(e.id) from workspace_extensions e where e.workspace_id = w.id and e.id in ${list(starts.map(({ id }) => id))}), '[]') as ids
    from workspaces w where w.id = ${workspaceId}::uuid`));
  return there?.team ? starts.filter(({ id }) => !there.ids.includes(id)) : [];
}

/** Refuses to start a line under the id of a copy that whoever pushes has in another library. Each library's copy has its
    own, so that no id ever makes two of them look like one. */
async function refuseTaken(tx: Db, workspaceId: string, userId: string, ids: string[]): Promise<void> {
  const taken = rowsOf<{ id: string }>(await tx.execute(sql`select e.id from workspace_extensions e join workspace_members m on m.workspace_id = e.workspace_id and m.user_id = ${userId} where e.id in ${list(ids)} and e.workspace_id <> ${workspaceId}::uuid
    union select l.id from library_links l join workspaces w on w.id = ${workspaceId}::uuid and w.personal_of is null where l.user_id = ${userId} and l.id in ${list(ids)}`)).map(({ id }) => id);
  if (taken.length) throw syncError({ code: 'bad_extension', extensions: taken });
}

export abstract class Lines {
  protected readonly guest: boolean;
  protected readonly moves: LineMove[];
  /** The commits each move adds to its line, parents first. */
  protected readonly lines = new Map<string, CommitNode[]>();
  /** Commits and files this push needs that the caller hasn't sent, or may not read. */
  protected readonly absent = { objects: new Set<string>(), media: new Set<string>() };

  /** `mac`: the one that signed for a Library that syncs. `restart`: each ref is given one new first commit in place of
      its history, instead of moving forward. */
  constructor(protected readonly tx: Db, protected readonly access: Place, protected readonly userId: string, moves: LineMove[], protected readonly mac: string | null, protected readonly restart = false) {
    this.guest = access.as === 'guest';
    this.moves = [...moves].sort((a, b) => a.id < b.id ? -1 : 1);
    if (new Set(moves.map(({ id }) => id)).size !== moves.length || new Set(moves.map(({ extensionId }) => extensionId)).size !== moves.length) throw new V2Error(400, 'bad_request');
  }

  /** The refusal for whoever didn't see the newest version yet: where everything is. */
  protected abstract moved(): Promise<V2Error>;

  /** The commits that take one ref from `from` to `to`, parents first; none when it stays. `history` is every commit the
      ref ever had. */
  protected async advance(history: SQL, now: string | null, from: string | null, to: string): Promise<CommitNode[]> {
    const { tx, access } = this, recorded = async (shas: string[]) => rowsOf<{ sha: string; retired: boolean }>(await tx.execute(sql`select c.sha, c.retired_at is not null as retired ${history} and c.sha in ${list(shas)}`));
    const not = (reason: 'parents' | 'restarted', commits: string[]) => syncError({ code: 'not_forward', reason, commits });
    if (from !== now) {
      if (from !== null && (await recorded([from]))[0]?.retired) throw not('restarted', [from]);
      throw await this.moved();
    }
    if (to === now && !this.restart) return [];
    const commits = await ancestry(tx, access, [to], (sha) => sql`exists (select 1 ${history} and c.sha = ${sha})`, SYNC_LIMITS.commits);
    if (commits.length > SYNC_LIMITS.commits) throw new V2Error(413, 'too_large');
    const own = new Set(commits.map(({ sha }) => sha)), before = await recorded([to, ...commits.flatMap(({ parents }) => parents)]);
    const retired = before.filter((commit) => commit.retired).map(({ sha }) => sha);
    if (retired.length) throw not('restarted', retired);
    if (!own.has(to)) throw not('parents', [to]);
    const absent = commits.filter(({ tree, readable }) => !tree || !readable);
    for (const { sha } of absent) this.absent.objects.add(sha);
    if (absent.length) return [];
    const roots = commits.filter(({ parents }) => !parents.length);
    if (now === null || this.restart) {
      if (commits.length !== 1 || !roots.length) throw not('parents', [to]);
    } else if (roots.length || !commits.some(({ parents }) => parents.includes(now))) throw not('parents', roots.length ? roots.map(({ sha }) => sha) : [to]);
    return parentsFirst(commits);
  }

  /** Checks every move of a line, and what each adds to it. Answers with how many commits that is. */
  protected async advanceLines(library: Map<string, Line>): Promise<number> {
    const starts = this.moves.filter(({ id }) => !library.has(id)).map(({ id }) => id);
    if (starts.length) await refuseTaken(this.tx, this.access.workspaceId, this.userId, starts);
    for (const move of this.moves) this.lines.set(move.id, await this.advanceLine(move, library));
    return [...this.lines.values()].reduce((sum, line) => sum + line.length, 0);
  }
  private async advanceLine({ id, extensionId, from, to }: LineMove, library: Map<string, Line>): Promise<CommitNode[]> {
    const line = library.get(id), bad = () => syncError({ code: 'bad_extension', extensions: [id] });
    if (line ? line.extensionId !== extensionId : this.restart) throw bad();
    const commits = await this.advance(sql`from extension_commits c where c.workspace_id = ${this.access.workspaceId}::uuid and c.id = ${id}`, line?.commit ?? null, from, to);
    if (commits.some((commit) => !commit.line)) throw bad();
    const other = line ? undefined : [...library.values()].find((one) => one.extensionId === extensionId);
    if (other) throw syncError({ code: 'extension_exists', extensionId, existing: other.id, newest: { commit: other.commit, tree: other.tree } });
    return commits;
  }

  /** Keeps what this push needs for good, and notes what isn't there or isn't the caller's to share. Kept first and then
      looked at: cleanup deletes only what is still leased when it gets there. Answers with what was new. */
  protected async keep(commits: string[], ...closures: Closure[]): Promise<Set<string>> {
    const { tx, access } = this, { projectId, workspaceId } = access, all = list(new Set([...commits, ...closures.flatMap(everything)]));
    const fresh = rowsOf<{ sha: string }>(await tx.execute(sql`update workspace_objects set leased_until = null where workspace_id = ${workspaceId}::uuid and dropped_at is null and leased_until is not null and sha in ${all} returning sha`));
    if (projectId !== null && this.guest) await tx.execute(sql`update project_objects set leased_until = null where project_id = ${projectId}::uuid and leased_until is not null and sha in ${all}`);
    for (const closure of [...closures, { commits, folders: [], files: [] }]) for (const sha of await missingFrom(tx, access, closure)) this.absent.objects.add(sha);
    return new Set(fresh.map(({ sha }) => sha));
  }

  protected refuseMissing(): void {
    const { objects, media } = this.absent;
    if (objects.size || media.size) throw syncError({ code: 'objects_missing', objects: [...objects].slice(0, 1000), media: [...media].slice(0, 1000) });
  }

  /** An extension is what its own manifest says it is, and a line never moves to a version the workspace blocked. */
  protected async manifests(entries: LockEntry[] = []): Promise<void> {
    const { moves, lines } = this;
    const named = [...entries.map(({ id, extensionId, tree }) => ({ id, extensionId, tree })), ...moves.flatMap(({ id, extensionId }) => lines.get(id)!.map(({ tree }) => ({ id, extensionId, tree: tree! })))];
    const says = await manifestsOf(this.tx, named.map(({ tree }) => tree)), heads = moves.flatMap(({ id }) => lines.get(id)!.slice(-1).map(({ tree }) => ({ id, tree: tree! })));
    const blocked = new Set(rowsOf<{ tree: string }>(await this.tx.execute(sql`select tree from extension_blocks where workspace_id = ${this.access.workspaceId}::uuid and tree in ${list(heads.map(({ tree }) => tree))}`)).map(({ tree }) => tree));
    const bad = [...named.filter(({ extensionId, tree }) => (says.get(tree)?.id ?? extensionId) !== extensionId), ...heads.filter(({ tree }) => blocked.has(tree))];
    if (bad.length) throw syncError({ code: 'bad_extension', extensions: [...new Set(bad.map(({ id }) => id))] });
  }

  protected async marks(): Promise<Marks> {
    const { tx, access: { workspaceId } } = this;
    return {
      clean: new Set(rowsOf<{ id: string; tree: string }>(await tx.execute(sql`select id, tree from extension_commits where workspace_id = ${workspaceId}::uuid`)).map(key)),
      marked: new Map(rowsOf<Mark & { id: string; tree: string }>(await tx.execute(sql`select v.id, v.tree, v.guest, v.guest_at::text as at from project_versions v join projects p on p.id = v.project_id
        where p.workspace_id = ${workspaceId}::uuid and v.guest_mark and v.accepted_at is null`)).map((row) => [key(row), row])),
    };
  }

  /** Whether a version for a line holds what a guest brought, here or in another project. */
  protected async carries(id: string, tree: string, { clean, marked }: Marks): Promise<boolean> {
    if (clean.has(key({ id, tree }))) return false;
    if (marked.has(key({ id, tree }))) return true;
    const { workspaceId } = this.access, inside = everything(await closureOf(this.tx, null, [tree]));
    return rowsOf(await this.tx.execute(sql`select 1 from guest_content where workspace_id = ${workspaceId}::uuid and accepted_at is null and sha in ${list(inside)} limit 1`)).length > 0;
  }
  /** The versions these moves would put on a line that carry a guest's change. */
  protected async carried(marks: Marks): Promise<{ id: string; tree: string }[]> {
    const found: { id: string; tree: string }[] = [];
    for (const [id, line] of this.lines) for (const { tree } of line) if (await this.carries(id, tree!, marks)) found.push({ id, tree: tree! });
    return found;
  }

  protected async recordLines(): Promise<void> {
    const { tx, access: { projectId, workspaceId, as } } = this;
    // The order they are inserted in is the order they came in.
    for (const { id, extensionId, to } of this.moves) {
      await tx.execute(sql`insert into extension_commits (workspace_id, id, sha, tree, by, role, mac) select ${workspaceId}::uuid, ${id}, n.item->>'sha', n.item->>'tree', ${this.userId}, ${as}, ${this.mac}::uuid
        from jsonb_array_elements(${JSON.stringify(this.lines.get(id)!.map(({ sha, tree }) => ({ sha, tree })))}::jsonb) with ordinality n(item, place) order by n.place`);
      // Only the Library's own push puts one back that was taken out of it.
      await tx.execute(sql`insert into workspace_extensions as e (workspace_id, id, extension_id, commit) values (${workspaceId}::uuid, ${id}, ${extensionId}, ${to})
        on conflict (workspace_id, id) do update set commit = excluded.commit, removed_at = case when ${projectId === null} then null else e.removed_at end`);
    }
  }

  /** Brings every project one of these moves matters to up to date for its guests, or asks for the yes that needs. */
  protected async settle(withhold: boolean): Promise<void> {
    const { tx, access: { projectId, workspaceId } } = this, library = await libraryOf(tx, workspaceId);
    const others = rowsOf<{ id: string }>(await tx.execute(sql`select distinct p.id from projects p join project_extensions pe on pe.project_id = p.id
      where p.workspace_id = ${workspaceId}::uuid and p.deleted_at is null and p.id is distinct from ${projectId}::uuid and pe.used and pe.id in ${list(this.moves.map(({ id }) => id))} order by p.id`)).map(({ id }) => id);
    const exposures: Exposure[] = [];
    for (const id of [...(projectId === null ? [] : [projectId]), ...others]) {
      const exposure = await settle(tx, id, library);
      // Not a guest's to answer, nor to hear of.
      if (exposure && !this.guest) exposures.push(exposure);
    }
    if (exposures.length && !withhold) throw syncError({ code: 'needs_yes', exposures });
  }
}
