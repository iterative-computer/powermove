/* The lines of a library: what takes them from the versions they are at to the next. A project's push moves them (push.ts)
   and so does the Library's own (library.ts); what holds for a line holds whichever it was. */
import { sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import { SYNC_LIMITS, type Exposure, type LineMove as Wire } from '@powermove/registry/wire';
import type { Place } from '../access';
import type { Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { ancestry, closureOf, everything, manifestsOf, missingFrom, parentsFirst, type Closure, type CommitNode } from '../objects/closure';
import type { LockEntry } from '../objects/links';
import { syncError, V2Error } from '../v2-error';
import { blockedTrees, type Origin } from './blocks';
import { settle } from './guests';
import { key, Marks } from './marks';
import { libraryOf, type Line } from './refs';

export type LineMove = z.infer<typeof Wire>;

/** One push at a time in a workspace: a line can matter to all its projects. Taken before any row is locked, so two never
    wait for each other. */
export const pushLock = (tx: Db, workspaceId: string) => tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`push:${workspaceId}`}))`);

interface Start { id: string; extensionId: string }
/** Refuses an extension that starts under an id that isn't the workspace's own to give: another workspace has it, on a line
    or held in a project, or it is someone's own copy that they keep together with a team's. Nor does a line of a person's own
    start beside that copy, under another id. */
async function refuseTaken(tx: Db, workspaceId: string, userId: string, starts: Start[], lines: Start[]): Promise<void> {
  // Two workspaces that start one at once wait for each other here.
  for (const id of new Set(starts.map((start) => start.id).sort())) await tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`extension:${id}`}))`);
  const ids = list(starts.map(({ id }) => id)), taken = rowsOf<{ id: string }>(await tx.execute(sql`select id from workspace_extensions where id in ${ids} and workspace_id <> ${workspaceId}::uuid
    union select v.id from project_versions v join projects p on p.id = v.project_id where v.id in ${ids} and p.workspace_id <> ${workspaceId}::uuid
    union select l.id from library_links l join workspaces w on w.id = ${workspaceId}::uuid and w.personal_of is distinct from l.user_id where l.id in ${ids}
    union select r.id from ${rows(lines, 'id text, "extensionId" text')} join library_links l on l.user_id = ${userId} and l.extension_id = r."extensionId" and l.id <> r.id join workspaces w on w.id = ${workspaceId}::uuid and w.personal_of = ${userId}`)).map(({ id }) => id);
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

  /** An extension is what its own manifest says it is, and a line never moves to a version the workspace won't load. */
  protected async manifests(entries: LockEntry[] = []): Promise<void> {
    const { moves, lines } = this;
    const named = [...entries.map(({ id, extensionId, tree }) => ({ id, extensionId, tree })), ...moves.flatMap(({ id, extensionId }) => lines.get(id)!.map(({ tree }) => ({ id, extensionId, tree: tree! })))];
    const says = await manifestsOf(this.tx, named.map(({ tree }) => tree)), heads = moves.flatMap(({ id }) => lines.get(id)!.slice(-1).map(({ tree }) => ({ id, tree: tree! })));
    const blocked = heads.length ? await blockedTrees(this.tx, this.access.workspaceId) : new Set();
    const bad = [...named.filter(({ extensionId, tree }) => (says.get(tree)?.id ?? extensionId) !== extensionId), ...heads.filter(({ tree }) => blocked.has(tree))];
    if (bad.length) throw syncError({ code: 'bad_extension', extensions: [...new Set(bad.map(({ id }) => id))] });
  }

  /** What the versions these moves add were made from. */
  protected async lineOrigins(): Promise<Origin[]> {
    // One that starts again has no parent, and still comes from what it replaces.
    const added = this.moves.flatMap(({ id, from }) => this.lines.get(id)!.map(({ tree, parents }) => ({ id, tree: tree!, after: parents.length || !from ? parents : [from] })));
    const trees = await this.treesOf(added.flatMap(({ after }) => after));
    return added.map(({ after, ...version }) => ({ ...version, from: after.map((sha) => trees.get(sha)!) }));
  }
  protected async treesOf(commits: string[]): Promise<Map<string, string>> {
    return new Map(commits.length ? rowsOf<{ sha: string; tree: string }>(await this.tx.execute(sql`select sha, tree from object_links where sha in ${list(commits)}`)).map(({ sha, tree }) => [sha, tree]) : []);
  }

  /** What this push is the first to bring to the workspace, on a line or held in a project: checked, and for a team's
      members, who could then read it, named as `share_extension` does. */
  protected async starts(library: Map<string, Line>, entries: LockEntry[] = []): Promise<string[]> {
    const { tx, access: { workspaceId } } = this, lines = this.moves.filter(({ id }) => !library.has(id)), begun = new Set(lines.map(({ id }) => id));
    const off = entries.filter(({ id }) => !library.has(id) && !begun.has(id));
    const known = new Set(off.length ? rowsOf<{ id: string }>(await tx.execute(sql`select distinct v.id from project_versions v join projects p on p.id = v.project_id where p.workspace_id = ${workspaceId}::uuid and v.id in ${list(off.map(({ id }) => id))}`)).map(({ id }) => id) : []);
    const held = new Map(off.filter(({ id }) => !known.has(id)).map((entry) => [entry.id, entry]));
    if (!lines.length && !held.size) return [];
    await refuseTaken(tx, workspaceId, this.userId, [...lines, ...held.values()], lines);
    const [workspace] = rowsOf<{ team: boolean }>(await tx.execute(sql`select personal_of is null as team from workspaces where id = ${workspaceId}::uuid`));
    return workspace!.team && !this.guest ? [...lines.map(({ id, to }) => `${id} ${to}`), ...[...held.values()].map(key)] : [];
  }

  protected marks(): Promise<Marks> { return Marks.read(this.tx, this.access.workspaceId, this.userId); }
  /** The versions these moves would put on a line that carry a guest's change. */
  protected async carried(marks: Marks): Promise<{ id: string; tree: string }[]> {
    const found: { id: string; tree: string }[] = [];
    for (const { id, extensionId } of this.moves) for (const { tree } of this.lines.get(id)!) if ((await marks.of({ id, extensionId, tree: tree! })).length) found.push({ id, tree: tree! });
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
