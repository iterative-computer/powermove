/* A push: the project's ref and every extension line it touches move together, or nothing does. All that decides is asked
   inside the one transaction, from the server's own records: who the caller is, what they may read, what is there. */
import { eq, sql, type SQL } from 'drizzle-orm';
import type { z } from 'zod';
import { SYNC_LIMITS, type Sync } from '@powermove/registry/wire';
import { projectAccess, requireHosting, type Caller, type ProjectAccess } from '../access';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { projects } from '../db/schema';
import { ancestry, closureOf, everything, locksOf, manifestsOf, mediaIn, missingFrom, parentsFirst, type Closure, type CommitNode } from '../objects/closure';
import type { LockEntry } from '../objects/links';
import { record } from '../people';
import { syncError, V2Error } from '../v2-error';
import { settle, ungrant } from './guests';
import { assetsIn, nameKinds, refuseBytes, refuseOriginals, refuseUnproxied, takesOnlyProxies } from './proxies';
import { libraryOf, projectRef, refState, type Line, type RefState } from './refs';

export type Asked = z.infer<typeof Sync.Push.Req>['body'];
type LineMove = Asked['extensions'][number];

/** One push at a time in a workspace: a line can matter to all its projects. Taken before any row is locked, so two never
    wait for each other. */
export const pushLock = (tx: Db, workspaceId: string) => tx.execute(sql`select pg_advisory_xact_lock(hashtext(${`push:${workspaceId}`}))`);

/** The project as a notice or the workspace's log names it. */
export async function about(tx: Db, projectId: string): Promise<{ id: string; name: string }> {
  const [project] = await tx.select({ id: projects.id, name: projects.name }).from(projects).where(eq(projects.id, projectId)).limit(1);
  return project!;
}

export async function push(data: Data, caller: Caller, projectId: string, asked: Asked): Promise<RefState> {
  return data.tx(async (tx) => {
    await pushLock(tx, (await projectAccess(tx, caller, projectId)).workspaceId);
    const access = await projectAccess(tx, caller, projectId, { hold: true });
    if (access.as === 'guest' && asked.giveMedia.length) throw new V2Error(403, 'members_only');
    if (!await landed(tx, access, asked)) {
      await requireHosting(tx, access.workspaceId);
      await new Move(tx, access, caller.userId, asked).run();
    }
    await give(tx, access, caller.userId, asked.giveMedia);
    return refState(tx, access);
  });
}

/** Whether every ref asked for is part of the history the caller reads: the answer to this push got lost. */
async function landed(tx: Db, access: ProjectAccess, { to, extensions }: Asked): Promise<boolean> {
  const [there] = rowsOf<{ all: boolean }>(await tx.execute(sql`select exists (select 1 from project_commits c where c.project_id = ${access.projectId}::uuid and c.sha = ${to} and c.retired_at is null
      ${access.as === 'guest' ? sql`and exists (select 1 from project_objects o where o.project_id = c.project_id and o.sha = c.sha and o.leased_until is null)` : sql``})
    and not exists (select 1 from ${rows(extensions, 'id text, "to" text')} where not exists (select 1 from extension_commits x where x.workspace_id = ${access.workspaceId}::uuid and x.id = r.id and x.sha = r."to" and x.retired_at is null)) as all`));
  return there!.all;
}

/** Gives the project files it knew only as kept on a drive. A member says so for each: that a version names a hash, or
    that the workspace has it for another project, never does it. */
async function give(tx: Db, { projectId, workspaceId, as }: ProjectAccess, userId: string, media: string[]): Promise<void> {
  if (!media.length) return;
  await refuseBytes(tx, projectId, workspaceId, media);
  await tx.execute(sql`update project_media m set state = 'stored', size = w.size, by = ${userId}, role = ${as}, at = now() from workspace_media w
    where m.project_id = ${projectId}::uuid and m.state = 'drive' and m.sha256 in ${list(media)} and w.workspace_id = ${workspaceId}::uuid and w.sha256 = m.sha256 and w.removed_at is null`);
  await tx.execute(sql`update workspace_media set leased_until = null where workspace_id = ${workspaceId}::uuid and leased_until is not null and sha256 in ${list(media)}
    and exists (select 1 from project_media m where m.project_id = ${projectId}::uuid and m.sha256 = workspace_media.sha256 and m.state = 'stored' and m.leased_until is null)`);
}

/** Nothing worth calling a guest's: every folder may have an empty file. */
const EMPTY = ['e69de29bb2d1d6434b8b29ae775ad8c2e48c5391', '4b825dc642cb6eb9a060e54bf8d69288fbee4904'];
interface Mark { guest: string | null; at: string }
const key = ({ id, tree }: { id: string; tree: string }) => `${id} ${tree}`;

export class Move {
  private readonly guest: boolean;
  /** Commits and files this push needs that the caller hasn't sent, or may not read. */
  private readonly absent = { objects: new Set<string>(), media: new Set<string>() };

  /** `restart`: each ref is given one new first commit in place of its history, instead of moving forward. */
  constructor(private readonly tx: Db, private readonly access: ProjectAccess, private readonly userId: string, private readonly asked: Asked, private readonly restart = false) { this.guest = access.as === 'guest'; }

  async run(): Promise<void> {
    const { tx, access, asked } = this, { projectId, workspaceId } = access;
    if (this.guest && asked.extensions.length) throw syncError({ code: 'guest_extension', extensions: asked.extensions.map(({ id }) => id) });
    const moves = [...asked.extensions].sort((a, b) => a.id < b.id ? -1 : 1);
    if (new Set(moves.map(({ id }) => id)).size !== moves.length || new Set(moves.map(({ extensionId }) => extensionId)).size !== moves.length) throw new V2Error(400, 'bad_request');

    const ref = await projectRef(tx, projectId);
    if (this.guest && ref && ref.guestCommit !== ref.commit) throw new V2Error(409, 'waiting');
    const project = sql`from project_commits c where c.project_id = ${projectId}::uuid`;
    const commits = await this.advance(project, ref?.commit ?? null, asked.from, asked.to);
    const library = await libraryOf(tx, workspaceId), lines = new Map<string, CommitNode[]>();
    for (const move of moves) lines.set(move.id, await this.advanceLine(move, library));
    if (commits.length + [...lines.values()].reduce((sum, line) => sum + line.length, 0) > SYNC_LIMITS.commits) throw new V2Error(413, 'too_large');
    this.refuseMissing();

    // Everything the new commits reach: the project's own files, then the extension versions their locks name.
    const files = await closureOf(tx, access, commits.map(({ tree }) => tree!));
    const named = [...(await locksOf(tx, access, commits.map(({ sha }) => sha))).values()].flatMap((lock) => lock ?? []), moved = [...lines.values()].flat();
    const sources = await closureOf(tx, access, [...named, ...moved].map(({ tree }) => tree!));
    const fresh = await this.keep([...commits, ...moved].map(({ sha }) => sha), files, sources);
    await this.media(files.files);

    const locks = await this.locks(commits, ref?.commit ?? null, moves, library);
    const entries = commits.flatMap(({ sha }) => locks.get(sha)!);
    if (this.guest) await this.guestEntries(entries, fresh);
    await this.manifests(entries, moves, lines);
    await this.versions(commits, locks, moves, lines, fresh);
    if (this.restart) await this.retire(moves);
    await this.recordCommits(commits, moves, lines);
    await this.settle(moves);
    await tx.execute(sql`update projects set updated_at = now() where id = ${projectId}::uuid`);
    const where = moves.length ? await about(tx, projectId) : undefined;
    for (const { id } of moves) for (const { tree } of lines.get(id)!.slice(-1)) await record(tx, workspaceId, this.userId, 'extension_updated', { project: where, extension: { id, tree: tree! } });
  }

  /** Keeps what this push needs for good, and notes what isn't there or isn't the caller's to share. Kept first and then
      looked at: cleanup deletes only what is still leased when it gets there. Answers with what was new. */
  private async keep(commits: string[], ...closures: Closure[]): Promise<Set<string>> {
    const { tx, access } = this, { projectId, workspaceId } = access, all = list(new Set([...commits, ...closures.flatMap(everything)]));
    const fresh = rowsOf<{ sha: string }>(await tx.execute(sql`update workspace_objects set leased_until = null where workspace_id = ${workspaceId}::uuid and dropped_at is null and leased_until is not null and sha in ${all} returning sha`));
    if (this.guest) await tx.execute(sql`update project_objects set leased_until = null where project_id = ${projectId}::uuid and leased_until is not null and sha in ${all}`);
    for (const closure of [...closures, { commits, folders: [], files: [] }]) for (const sha of await missingFrom(tx, access, closure)) this.absent.objects.add(sha);
    return new Set(fresh.map(({ sha }) => sha));
  }

  private refuseMissing(): void {
    const { objects, media } = this.absent;
    if (objects.size || media.size) throw syncError({ code: 'objects_missing', objects: [...objects].slice(0, 1000), media: [...media].slice(0, 1000) });
  }

  /** The commits that take one ref from `from` to `to`, parents first; none when it stays. `history` is every commit the
      ref ever had. */
  private async advance(history: SQL, now: string | null, from: string | null, to: string): Promise<CommitNode[]> {
    const { tx, access } = this, recorded = async (shas: string[]) => rowsOf<{ sha: string; retired: boolean }>(await tx.execute(sql`select c.sha, c.retired_at is not null as retired ${history} and c.sha in ${list(shas)}`));
    const not = (reason: 'parents' | 'restarted', commits: string[]) => syncError({ code: 'not_forward', reason, commits });
    if (from !== now) {
      if (from !== null && (await recorded([from]))[0]?.retired) throw not('restarted', [from]);
      throw syncError({ code: 'moved', refs: await refState(tx, access) });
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

  private async advanceLine({ id, extensionId, from, to }: LineMove, library: Map<string, Line>): Promise<CommitNode[]> {
    const line = library.get(id), bad = () => syncError({ code: 'bad_extension', extensions: [id] });
    if (line ? line.extensionId !== extensionId : this.restart) throw bad();
    const commits = await this.advance(sql`from extension_commits c where c.workspace_id = ${this.access.workspaceId}::uuid and c.id = ${id}`, line?.commit ?? null, from, to);
    if (commits.some((commit) => !commit.line)) throw bad();
    const other = line ? undefined : [...library.values()].find((one) => one.extensionId === extensionId);
    if (other) throw syncError({ code: 'extension_exists', extensionId, existing: other.id });
    return commits;
  }

  /** What each new commit is locked to. An entry names a line of the library, or what is held here in place of one. */
  private async locks(commits: CommitNode[], from: string | null, moves: LineMove[], library: Map<string, Line>): Promise<Map<string, LockEntry[]>> {
    const read = await locksOf(this.tx, null, [...commits.flatMap(({ sha, parents }) => [sha, ...parents]), ...(from ? [from] : [])]);
    const names = new Map([...[...library.values()].map(({ id, extensionId }) => [id, extensionId] as const), ...moves.map(({ id, extensionId }) => [id, extensionId] as const)]);
    const bad = new Set<string>(), bases: { id: string; base: string }[] = [];
    for (const { sha } of commits) {
      const lock = read.get(sha);
      if (!lock) throw syncError({ code: 'bad_extension', extensions: [] });
      for (const { id, extensionId, held } of lock) {
        if (names.has(id) ? names.get(id) !== extensionId : !held) bad.add(id);
        if (held?.base) bases.push({ id, base: held.base });
      }
    }
    // Held from a version of the line, whether or not its history was started again since.
    const known = new Set(rowsOf<{ id: string; sha: string }>(await this.tx.execute(sql`select c.id, c.sha from extension_commits c where c.workspace_id = ${this.access.workspaceId}::uuid and c.sha in ${list(new Set(bases.map(({ base }) => base)))}
      ${this.guest ? sql`and exists (select 1 from project_objects o where o.project_id = ${this.access.projectId}::uuid and o.sha = c.sha and o.leased_until is null)` : sql``}`)).map(({ id, sha }) => `${id} ${sha}`));
    if (this.guest) for (const { id, base } of rowsOf<{ id: string; base: string }>(await this.tx.execute(sql`select id, base from project_versions where project_id = ${this.access.projectId}::uuid and base is not null`))) known.add(`${id} ${base}`);
    for (const { id, base } of bases) if (!known.has(`${id} ${base}`) && !moves.some((move) => move.id === id && move.to === base)) bad.add(id);
    if (bad.size) throw syncError({ code: 'bad_extension', extensions: [...bad] });
    return new Map([...read].map(([sha, lock]) => [sha, lock ?? []]));
  }

  /** Records the media the new versions name. A member shares what their workspace has; a guest only what is the
      project's already, or what they sent it. What stays on a drive is written down and gives nobody anything, and it
      stays that way until someone gives it (`give`): a guest may have named it, for a member's next version to carry. */
  private async media(files: string[]): Promise<void> {
    const { tx, access, access: { projectId, workspaceId, as }, asked: { driveMedia } } = this, named = await mediaIn(tx, access, files), held = list(named);
    const assets = await assetsIn(tx, files), only = assets.length > 0 && await takesOnlyProxies(tx, workspaceId);
    if (only) await refuseOriginals(tx, projectId, workspaceId, this.guest, assets, driveMedia);
    // Sent, and then left on a drive after all.
    if (driveMedia.length) await tx.execute(sql`update project_media set state = 'drive', by = ${this.userId}, role = ${as} where project_id = ${projectId}::uuid and state = 'stored' and leased_until is not null
      and (by = ${this.userId} or ${only} and sha256 in ${list(assets.flatMap(({ originals }) => originals))}) and sha256 in ${list(driveMedia.map(({ sha256 }) => sha256))} and sha256 in ${held}`);
    await tx.execute(sql`update workspace_media set leased_until = null where workspace_id = ${workspaceId}::uuid and removed_at is null and leased_until is not null and sha256 in ${held}`);
    await tx.execute(sql`update project_media set leased_until = null where project_id = ${projectId}::uuid and leased_until is not null and sha256 in ${held}`);
    if (!this.guest) {
      await tx.execute(sql`insert into project_media (project_id, sha256, size, state, by, role) select ${projectId}::uuid, w.sha256, w.size, 'stored', ${this.userId}, ${as} from workspace_media w
        where w.workspace_id = ${workspaceId}::uuid and w.removed_at is null and w.sha256 in ${held} and w.sha256 not in ${list(driveMedia.map(({ sha256 }) => sha256))}
        on conflict (project_id, sha256) do update set state = 'stored', size = excluded.size where project_media.state = 'removed'`);
    }
    const wanted = new Set(named);
    await tx.execute(sql`insert into project_media (project_id, sha256, size, state, by, role) select ${projectId}::uuid, r.sha256, r.size, 'drive', ${this.userId}, ${as}
      from ${rows([...new Map(driveMedia.filter(({ sha256 }) => wanted.has(sha256)).map((file) => [file.sha256, file])).values()], 'sha256 text, size bigint')} on conflict do nothing`);
    for (const { sha256 } of rowsOf<{ sha256: string }>(await tx.execute(sql`select n.sha256 from jsonb_array_elements_text(${JSON.stringify(named)}::jsonb) n(sha256) where not exists (select 1 from project_media m where m.project_id = ${projectId}::uuid and m.sha256 = n.sha256 ${this.guest ? sql`and (m.guests or m.state <> 'stored')` : sql``})`))) this.absent.media.add(sha256);
    this.refuseMissing();
    await nameKinds(tx, projectId, assets);
    if (only) await refuseUnproxied(tx, projectId, assets, driveMedia);
  }

  /** A guest names what this project already gave its guests, or holds what they changed. */
  private async guestEntries(entries: LockEntry[], fresh: Set<string>): Promise<void> {
    const { tx, access: { projectId, workspaceId } } = this;
    const lines = new Set(rowsOf<{ id: string }>(await tx.execute(sql`select id from workspace_extensions where workspace_id = ${workspaceId}::uuid and id in ${list(entries.map(({ id }) => id))}`)).map(({ id }) => id));
    const given = new Set(rowsOf<{ id: string }>(await tx.execute(sql`select id from project_extensions where project_id = ${projectId}::uuid and guests`)).map(({ id }) => id));
    const versions = new Set(rowsOf<{ id: string; tree: string }>(await tx.execute(sql`select id, tree from extension_commits where workspace_id = ${workspaceId}::uuid union select id, tree from project_versions where project_id = ${projectId}::uuid`)).map(key));
    const refused = entries.filter((entry) => lines.has(entry.id) ? !given.has(entry.id) || (!entry.held && (fresh.has(entry.tree) || !versions.has(key(entry)))) : !entry.held);
    if (refused.length) throw syncError({ code: 'guest_extension', extensions: [...new Set(refused.map(({ id }) => id))] });
  }

  /** An extension is what its own manifest says it is, and a line never moves to a version the workspace blocked. */
  private async manifests(entries: LockEntry[], moves: LineMove[], lines: Map<string, CommitNode[]>): Promise<void> {
    const named = [...entries.map(({ id, extensionId, tree }) => ({ id, extensionId, tree })), ...moves.flatMap(({ id, extensionId }) => lines.get(id)!.map(({ tree }) => ({ id, extensionId, tree: tree! })))];
    const says = await manifestsOf(this.tx, named.map(({ tree }) => tree)), heads = moves.flatMap(({ id }) => lines.get(id)!.slice(-1).map(({ tree }) => ({ id, tree: tree! })));
    const blocked = new Set(rowsOf<{ tree: string }>(await this.tx.execute(sql`select tree from extension_blocks where workspace_id = ${this.access.workspaceId}::uuid and tree in ${list(heads.map(({ tree }) => tree))}`)).map(({ tree }) => tree));
    const bad = [...named.filter(({ extensionId, tree }) => (says.get(tree)?.id ?? extensionId) !== extensionId), ...heads.filter(({ tree }) => blocked.has(tree))];
    if (bad.length) throw syncError({ code: 'bad_extension', extensions: [...new Set(bad.map(({ id }) => id))] });
  }

  /** Records each version the new commits name, and whether it carries a guest's change that no member accepted. That
      stays with the content, whoever pushes, merges or restores it after them: a version has it if it was made from one
      that did, or holds a file a guest brought. */
  private async versions(commits: CommitNode[], locks: Map<string, LockEntry[]>, moves: LineMove[], lines: Map<string, CommitNode[]>, fresh: Set<string>): Promise<void> {
    const { tx, access: { projectId, workspaceId, as } } = this;
    const before = new Map(rowsOf<{ id: string; tree: string; marked: boolean; guest: string | null; at: string }>(await tx.execute(sql`select id, tree, guest_mark and accepted_at is null as marked, guest, guest_at::text as at from project_versions where project_id = ${projectId}::uuid`)).map((row) => [key(row), row]));
    const clean = new Set(rowsOf<{ id: string; tree: string }>(await tx.execute(sql`select id, tree from extension_commits where workspace_id = ${workspaceId}::uuid`)).map(key));
    const elsewhere = new Map(rowsOf<Mark & { id: string; tree: string }>(await tx.execute(sql`select v.id, v.tree, v.guest, v.guest_at::text as at from project_versions v join projects p on p.id = v.project_id
      where p.workspace_id = ${workspaceId}::uuid and v.guest_mark and v.accepted_at is null`)).map((row) => [key(row), row]));
    const marks = new Map<string, Mark | null>([...before].map(([name, row]) => [name, row.marked ? row : null]));
    const now = new Date().toISOString(), made: (LockEntry & { mark: Mark | null })[] = [], brought = new Map<string, Mark>();
    const mark = async (entry: { id: string; tree: string }, parents: LockEntry[][]): Promise<Mark | null> => {
      const name = key(entry);
      if (marks.has(name)) return marks.get(name)!;
      let found: Mark | null = null;
      if (!clean.has(name)) {
        found = this.guest ? { guest: this.userId, at: now } : elsewhere.get(name) ?? null;
        for (const lock of parents) for (const parent of lock) if (!found && parent.id === entry.id) found = marks.get(key(parent)) ?? null;
        const inside = everything(await closureOf(tx, null, [entry.tree]));
        if (!found) [found = null] = rowsOf<Mark>(await tx.execute(sql`select guest, at::text as at from guest_content where workspace_id = ${workspaceId}::uuid and accepted_at is null and sha in ${list(inside)} limit 1`));
        if (found) {
          // Theirs too when they sent it earlier, as another kind of file.
          const sent = new Set(rowsOf<{ sha: string }>(await tx.execute(sql`select sha from workspace_objects where workspace_id = ${workspaceId}::uuid and by_guest and sha in ${list(inside)}`)).map(({ sha }) => sha));
          for (const sha of inside) if ((fresh.has(sha) || sent.has(sha)) && !EMPTY.includes(sha)) brought.set(sha, brought.get(sha) ?? found);
        }
      }
      marks.set(name, found);
      return found;
    };
    // A history that starts again still comes from the one it replaces.
    const came = this.restart && this.asked.from ? [this.asked.from] : [];
    const unheld: LockEntry[] = [];
    for (const { sha, parents } of commits) {
      for (const entry of locks.get(sha)!) {
        const found = await mark(entry, [...parents, ...came].map((parent) => locks.get(parent) ?? []));
        if (found && !entry.held) unheld.push(entry);
        made.push({ ...entry, mark: found });
      }
    }
    const head = locks.get(this.asked.to) ?? (await locksOf(tx, null, [this.asked.to])).get(this.asked.to) ?? [];
    const carried: { id: string; tree: string }[] = [];
    for (const { id } of moves) {
      for (const { tree } of lines.get(id)!) if (await this.carries(id, tree!, clean, elsewhere)) carried.push({ id, tree: tree! });
      // While a guest's version is held here, this project isn't where the line moves on from.
      const held = head.find((entry) => entry.id === id && entry.held);
      if (held && marks.get(key(held))) carried.push(held);
    }
    const refused = [...new Map([...unheld, ...carried].map(({ id, tree }) => [`${id} ${tree}`, { id, tree }])).values()];
    if (refused.length) throw syncError({ code: 'guest_change', extensions: refused });

    const last = [...new Map(made.map((entry) => [key(entry), entry])).values()].map(({ id, tree, held, mark: found }) => ({ id, tree, held: held !== null, base: held?.base ?? null, marked: found !== null, guest: found?.guest ?? null, guest_at: found?.at ?? null }));
    await tx.execute(sql`insert into project_versions (project_id, id, tree, held, base, by, role, guest_mark, guest, guest_at) select ${projectId}::uuid, r.id, r.tree, r.held, r.base, ${this.userId}, ${as}, r.marked, (select u.id from "user" u where u.id = r.guest), r.guest_at
      from ${rows(last, 'id text, tree text, held boolean, base text, marked boolean, guest text, guest_at timestamptz')} on conflict (project_id, id, tree) do update set held = excluded.held, base = excluded.base`);
    await tx.execute(sql`insert into guest_content (workspace_id, sha, guest, at) select ${workspaceId}::uuid, r.sha, (select u.id from "user" u where u.id = r.guest), r.at
      from ${rows([...brought].map(([sha, found]) => ({ sha, ...found })), 'sha text, guest text, at timestamptz')} on conflict do nothing`);
  }

  /** Whether a version for a line holds what a guest brought, here or in another project. */
  private async carries(id: string, tree: string, clean: Set<string>, marked: Map<string, unknown>): Promise<boolean> {
    if (clean.has(key({ id, tree }))) return false;
    if (marked.has(key({ id, tree }))) return true;
    const { workspaceId } = this.access, inside = everything(await closureOf(this.tx, null, [tree]));
    return rowsOf(await this.tx.execute(sql`select 1 from guest_content where workspace_id = ${workspaceId}::uuid and accepted_at is null and sha in ${list(inside)} limit 1`)).length > 0;
  }

  /** Ends the histories that start again. What they were stays on record, so nothing made from them comes back. */
  private async retire(moves: LineMove[]): Promise<void> {
    const { tx, access: { projectId, workspaceId } } = this, kept = await locksOf(tx, null, [this.asked.to]);
    await ungrant(tx, projectId);
    await tx.execute(sql`update project_commits set retired_at = now() where project_id = ${projectId}::uuid and retired_at is null`);
    await tx.execute(sql`update extension_commits set retired_at = now() where workspace_id = ${workspaceId}::uuid and retired_at is null and id in ${list(moves.map(({ id }) => id))}`);
    await tx.execute(sql`delete from project_versions v where project_id = ${projectId}::uuid and not exists (select 1 from ${rows(kept.get(this.asked.to) ?? [], 'id text, tree text')} where r.id = v.id and r.tree = v.tree)`);
    await tx.execute(sql`update project_extensions pe set guest_commit = null from projects p where p.id = pe.project_id and p.workspace_id = ${workspaceId}::uuid and pe.id in ${list(moves.map(({ id }) => id))}`);
  }

  private async recordCommits(commits: CommitNode[], moves: LineMove[], lines: Map<string, CommitNode[]>): Promise<void> {
    const { tx, access: { projectId, workspaceId, as }, asked } = this;
    // The order they are inserted in is the order they came in.
    await tx.execute(sql`insert into project_commits (project_id, sha, by, role) select ${projectId}::uuid, n.sha, ${this.userId}, ${as} from jsonb_array_elements_text(${JSON.stringify(commits.map(({ sha }) => sha))}::jsonb) with ordinality n(sha, place) order by n.place`);
    await tx.execute(sql`insert into project_refs (project_id, commit) values (${projectId}::uuid, ${asked.to}) on conflict (project_id) do update set commit = excluded.commit`);
    for (const { id, extensionId, to } of moves) {
      await tx.execute(sql`insert into extension_commits (workspace_id, id, sha, tree, by, role) select ${workspaceId}::uuid, ${id}, n.item->>'sha', n.item->>'tree', ${this.userId}, ${as}
        from jsonb_array_elements(${JSON.stringify(lines.get(id)!.map(({ sha, tree }) => ({ sha, tree })))}::jsonb) with ordinality n(item, place) order by n.place`);
      await tx.execute(sql`insert into workspace_extensions (workspace_id, id, extension_id, commit) values (${workspaceId}::uuid, ${id}, ${extensionId}, ${to}) on conflict (workspace_id, id) do update set commit = excluded.commit`);
    }
  }

  /** Brings every project one of these moves matters to up to date for its guests, or asks for the yes that needs. */
  private async settle(moves: LineMove[]): Promise<void> {
    const { tx, access: { projectId, workspaceId } } = this, library = await libraryOf(tx, workspaceId);
    const others = rowsOf<{ id: string }>(await tx.execute(sql`select distinct p.id from projects p join project_extensions pe on pe.project_id = p.id
      where p.workspace_id = ${workspaceId}::uuid and p.deleted_at is null and p.id <> ${projectId}::uuid and pe.used and pe.id in ${list(moves.map(({ id }) => id))} order by p.id`)).map(({ id }) => id);
    const exposures = [];
    for (const id of [projectId, ...others]) {
      const exposure = await settle(tx, id, library);
      // Not a guest's to answer, nor to hear of.
      if (exposure && !this.guest) exposures.push(exposure);
    }
    if (exposures.length && !this.asked.withhold) throw syncError({ code: 'needs_yes', exposures });
  }
}
