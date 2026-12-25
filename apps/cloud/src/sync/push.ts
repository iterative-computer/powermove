/* A push: the project's ref and every extension line it touches move together, or nothing does. All that decides is asked
   inside the one transaction, from the server's own records: who the caller is, what they may read, what is there. */
import { eq, sql } from 'drizzle-orm';
import type { z } from 'zod';
import { SYNC_LIMITS, type Sync } from '@powermove/registry/wire';
import { projectAccess, requireHosting, type Caller, type ProjectAccess } from '../access';
import type { Data, Db } from '../db/client';
import { list, rows, rowsOf } from '../db/list';
import { projects } from '../db/schema';
import { keepMedia, lockMedia, takeMedia } from '../media/store';
import { closureOf, everything, locksOf, mediaIn, type CommitNode } from '../objects/closure';
import type { LockEntry } from '../objects/links';
import { record } from '../people';
import { syncError, V2Error } from '../v2-error';
import { recordOrigins, type Origin } from './blocks';
import { branchAt } from './branches';
import { ungrant } from './guests';
import { Lines, pushLock, type LineMove } from './lines';
import { movingMac } from './macs';
import { key, together, type Mark } from './marks';
import { assetsIn, footageOf, guestsKnow, nameKinds, refuseOriginals, refuseUnproxied, takesOnlyProxies } from './proxies';
import { hasNow, libraryOf, projectRef, reached, refState, type Branch, type Line, type Refs, type RefState } from './refs';

export type Asked = z.infer<typeof Sync.Push.Req>['body'];
/** What came with the request: the Mac that signed it, and the extensions its person agreed to show to the others in the
    workspace, as `share_extension` names them. */
export interface Vouched { mac: string | null; shared: string[] }
/** Asked for last, so that a person is only asked about what would go through. */
export function requireShared(shows: string[], { shared }: Vouched): void {
  if (shows.some((one) => !shared.includes(one))) throw new V2Error(403, 'person_required', undefined, 'missing', { extensions: shows });
}
/** Nothing worth calling a guest's: every folder may have an empty file. */
const EMPTY = ['e69de29bb2d1d6434b8b29ae775ad8c2e48c5391', '4b825dc642cb6eb9a060e54bf8d69288fbee4904'];

/** The project as a notice or the workspace's log names it. */
export async function about(tx: Db, projectId: string): Promise<{ id: string; name: string }> {
  const [project] = await tx.select({ id: projects.id, name: projects.name }).from(projects).where(eq(projects.id, projectId)).limit(1);
  return project!;
}

/** The caller at the project with everything about it standing still. */
export async function still(tx: Db, caller: Caller, projectId: string): Promise<ProjectAccess> {
  await pushLock(tx, (await projectAccess(tx, caller, projectId)).workspaceId);
  return projectAccess(tx, caller, projectId, { hold: true });
}

export async function push(data: Data, caller: Caller, projectId: string, branch: Branch, asked: Asked, vouched: Vouched): Promise<RefState> {
  return data.tx(async (tx) => {
    const access = await still(tx, caller, projectId);
    if (branch !== null) await branchAt(tx, access, branch);
    if (access.as === 'guest' && asked.giveMedia.length) throw new V2Error(403, 'members_only');
    if (!await landed(tx, access, branch, asked)) {
      await requireHosting(tx, access.workspaceId);
      requireShared(await new Move(tx, access, branch, caller.userId, asked, await movingMac(tx, access, caller.userId, asked.extensions, vouched.mac)).run(), vouched);
    }
    await give(tx, access, caller.userId, asked.giveMedia);
    return refState(tx, access, caller.userId, branch);
  });
}

/** Whether every ref asked for is part of the history the caller reads there: the answer to this push got lost. */
async function landed(tx: Db, access: ProjectAccess, branch: Branch, { to, extensions }: Asked): Promise<boolean> {
  const [there] = rowsOf<{ all: boolean }>(await tx.execute(sql`select exists (select 1 from project_commits c where c.project_id = ${access.projectId}::uuid and c.sha = ${to} and c.retired_at is null
      ${access.as === 'guest' ? sql`and exists (select 1 from project_objects o where o.project_id = c.project_id and o.sha = c.sha and o.leased_until is null)` : sql``})
    and not exists (select 1 from ${rows(extensions, 'id text, "to" text')} where not exists (select 1 from extension_commits x where x.workspace_id = ${access.workspaceId}::uuid and x.id = r.id and x.sha = r."to" and x.retired_at is null)) as all`));
  if (!there!.all) return false;
  const now = await projectRef(tx, access.projectId, branch);
  return now !== null && comesFrom(tx, now.commit, to);
}

/** Whether a version is `before`, or was made from it. */
export const comesFrom = async (tx: Db, commit: string, before: string): Promise<boolean> => commit === before || rowsOf(await tx.execute(sql`select 1 where ${before} in ${reached(sql`select ${commit}::text`)}`)).length > 0;

/** Gives the project files it knew only as kept on a drive. A member says so for each: that a version names a hash, or
    that the workspace has it for another project, never does it. */
async function give(tx: Db, access: ProjectAccess, userId: string, media: string[]): Promise<void> {
  if (!media.length) return;
  const known = rowsOf<{ sha256: string }>(await tx.execute(sql`select sha256 from project_media where project_id = ${access.projectId}::uuid and state = 'drive' and sha256 in ${list(media)}`));
  await takeMedia(tx, access, userId, known.map(({ sha256 }) => sha256), 'drive');
}

export class Move extends Lines {
  constructor(tx: Db, protected override readonly access: ProjectAccess, private readonly branch: Branch, userId: string, private readonly asked: Asked, mac: string | null, restart = false) { super(tx, access, userId, asked.extensions, mac, restart); }

  protected async moved(): Promise<V2Error> { return syncError({ code: 'moved', refs: await refState(this.tx, this.access, this.userId, this.branch) }); }

  /** Answers with what others in the workspace would read for the first time. */
  async run(): Promise<string[]> {
    const { tx, access, branch, asked, moves, lines } = this, { projectId, workspaceId } = access;
    if (this.guest && asked.extensions.length) throw syncError({ code: 'guest_extension', extensions: asked.extensions.map(({ id }) => id) });

    const ref = await projectRef(tx, projectId, branch);
    if (this.guest && ref && ref.guestCommit !== ref.commit) throw new V2Error(409, 'waiting');
    const project = sql`from project_commits c where c.project_id = ${projectId}::uuid`;
    const commits = await this.follows(ref) ? [] : await this.advance(project, ref?.commit ?? null, asked.from, asked.to);
    if (this.guest) await this.guestParents(commits);
    const library = await libraryOf(tx, workspaceId);
    if (commits.length + await this.advanceLines(library) > SYNC_LIMITS.commits) throw new V2Error(413, 'too_large');
    this.refuseMissing();

    // Everything the new commits reach: the project's own files, then the extension versions their locks name.
    const files = await closureOf(tx, access, commits.map(({ tree }) => tree!));
    const named = [...(await locksOf(tx, access, commits.map(({ sha }) => sha))).values()].flatMap((lock) => lock ?? []), moved = [...lines.values()].flat();
    const sources = await closureOf(tx, access, [...named, ...moved].map(({ tree }) => tree!));
    const fresh = await this.keep([...commits, ...moved].map(({ sha }) => sha), files, sources);
    await this.media(files.files);

    const locks = await this.locks(commits, ref?.commit ?? null, library);
    const entries = commits.flatMap(({ sha }) => locks.get(sha)!);
    if (this.guest) await this.guestEntries(entries, fresh);
    const shows = await this.starts(library, entries);
    await recordOrigins(tx, workspaceId, await this.lineOrigins(), await this.heldOrigins(commits, locks));
    await this.manifests(entries);
    await this.versions(commits, locks, fresh);
    if (this.restart) await this.retire(moves);
    await this.recordCommits(commits);
    await this.recordLines();
    await this.settle(asked.withhold, branch);
    await tx.execute(sql`update projects set updated_at = now() where id = ${projectId}::uuid`);
    const where = moves.length ? await about(tx, projectId) : undefined;
    for (const { id } of moves) for (const { tree } of lines.get(id)!.slice(-1)) await record(tx, workspaceId, this.userId, 'extension_updated', { project: where, extension: { id, tree: tree! } });
    return shows;
  }

  /** Whether this only moves the branch on to a version the project has already: another branch's, made from this one's. */
  private async follows(ref: Refs | null): Promise<boolean> {
    const { tx, access: { projectId }, asked: { from, to } } = this;
    if (this.restart || !ref || from !== ref.commit || to === from) return false;
    if (!rowsOf(await tx.execute(sql`select 1 from project_commits where project_id = ${projectId}::uuid and sha = ${to} and retired_at is null`)).length || !await comesFrom(tx, to, from)) return false;
    if (this.guest) await this.theirs([to]);
    return true;
  }
  /** A guest goes on only from versions they were given: what one of theirs comes from opens with it. */
  private async guestParents(commits: CommitNode[]): Promise<void> {
    const own = new Set(commits.map(({ sha }) => sha));
    await this.theirs(commits.flatMap(({ parents }) => parents).filter((sha) => !own.has(sha)));
  }
  private async theirs(commits: string[]): Promise<void> {
    for (const { sha } of rowsOf<{ sha: string }>(await this.tx.execute(sql`select n.sha from ${list(commits)} n(sha) where not exists (select 1 from project_objects o where o.project_id = ${this.access.projectId}::uuid and o.sha = n.sha and o.leased_until is null)`))) this.absent.objects.add(sha);
  }

  /** What each new commit is locked to. An entry names a line of the library, or what is held here in place of one. */
  private async locks(commits: CommitNode[], from: string | null, library: Map<string, Line>): Promise<Map<string, LockEntry[]>> {
    const { moves } = this;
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
    const assets = await footageOf(tx, projectId, this.guest, await assetsIn(tx, files)), only = assets.length > 0 && await takesOnlyProxies(tx, workspaceId);
    if (only) await refuseOriginals(tx, projectId, workspaceId, this.guest, assets, driveMedia);
    await lockMedia(tx, workspaceId, named);
    // Sent, and then left on a drive after all.
    if (driveMedia.length) await tx.execute(sql`update project_media set state = 'drive', by = ${this.userId}, role = ${as} where project_id = ${projectId}::uuid and state = 'stored' and leased_until is not null
      and (by = ${this.userId} or ${only} and sha256 in ${list(assets.flatMap(({ originals }) => originals))}) and sha256 in ${list(driveMedia.map(({ sha256 }) => sha256))} and sha256 in ${held}`);
    await tx.execute(sql`update project_media set leased_until = null where project_id = ${projectId}::uuid and leased_until is not null and sha256 in ${held}`);
    const kept = new Set(driveMedia.map(({ sha256 }) => sha256));
    if (!this.guest) await takeMedia(tx, access, this.userId, named.filter((sha256) => !kept.has(sha256)), 'removed');
    const wanted = new Set(named);
    await tx.execute(sql`insert into project_media (project_id, sha256, size, state, by, role) select ${projectId}::uuid, r.sha256, r.size, 'drive', ${this.userId}, ${as}
      from ${rows([...new Map(driveMedia.filter(({ sha256 }) => wanted.has(sha256)).map((file) => [file.sha256, file])).values()], 'sha256 text, size bigint')} on conflict do nothing`);
    for (const { sha256 } of rowsOf<{ sha256: string }>(await tx.execute(sql`select n.sha256 from jsonb_array_elements_text(${JSON.stringify(named)}::jsonb) n(sha256) where not exists (select 1 from project_media m where m.project_id = ${projectId}::uuid and m.sha256 = n.sha256 ${this.guest ? sql`and ${guestsKnow}` : sql``})`))) this.absent.media.add(sha256);
    this.refuseMissing();
    await keepMedia(tx, workspaceId, named);
    await nameKinds(tx, projectId, assets);
    if (only) await refuseUnproxied(tx, projectId, assets, driveMedia);
  }

  /** What the versions named here were made from: what was held here before, and the line version they are held from, unless
      that one was held from it too. A line says itself what its own come from. */
  private async heldOrigins(commits: CommitNode[], locks: Map<string, LockEntry[]>): Promise<Origin[]> {
    const said = commits.flatMap(({ sha, parents }) => locks.get(sha)!.map((entry) => ({ ...entry, before: [...parents, ...this.replaced()].flatMap((parent) => locks.get(parent) ?? []).filter(({ id, held }) => held && id === entry.id) })));
    const bases = await this.treesOf(said.flatMap(({ held }) => held?.base ?? []));
    return said.map(({ id, tree, held, before }) => ({ id, tree, from: [...before.map((one) => one.tree), ...(held?.base && !before.some((one) => one.held!.base === held.base) ? [bases.get(held.base)!] : [])] }));
  }
  /** A history that starts again still comes from the one it replaces. */
  private replaced(): string[] { return this.restart && this.asked.from ? [this.asked.from] : []; }

  /** A guest names what this project already gave its guests, or holds what they changed. */
  private async guestEntries(entries: LockEntry[], fresh: Set<string>): Promise<void> {
    const { tx, access: { projectId, workspaceId } } = this;
    const lines = new Set(rowsOf<{ id: string }>(await tx.execute(sql`select id from workspace_extensions where workspace_id = ${workspaceId}::uuid and id in ${list(entries.map(({ id }) => id))}`)).map(({ id }) => id));
    const given = new Set(rowsOf<{ id: string }>(await tx.execute(sql`select id from project_extensions where project_id = ${projectId}::uuid and guests`)).map(({ id }) => id));
    const versions = new Set(rowsOf<{ id: string; tree: string }>(await tx.execute(sql`select id, tree from extension_commits where workspace_id = ${workspaceId}::uuid union select id, tree from project_versions where project_id = ${projectId}::uuid`)).map(key));
    const refused = entries.filter((entry) => lines.has(entry.id) ? !given.has(entry.id) || (!entry.held && (fresh.has(entry.tree) || !versions.has(key(entry)))) : !entry.held);
    if (refused.length) throw syncError({ code: 'guest_extension', extensions: [...new Set(refused.map(({ id }) => id))] });
  }

  /** Records each version the new commits name, and every guest whose change it carries that no member accepted. That
      stays with the content, whoever pushes, merges or restores it after them: a version has them if it was made from one
      that did, or holds a file they brought. */
  private async versions(commits: CommitNode[], locks: Map<string, LockEntry[]>, fresh: Set<string>): Promise<void> {
    const { tx, access: { projectId, workspaceId, as }, moves } = this;
    const before = new Map(rowsOf<{ id: string; tree: string; marks: Mark[] }>(await tx.execute(sql`select v.id, v.tree, coalesce((select jsonb_agg(jsonb_build_object('guest', g.guest, 'at', g.at) order by g.at) from version_guests g
      where g.project_id = v.project_id and g.id = v.id and g.tree = v.tree and v.accepted_at is null), '[]') as marks from project_versions v where v.project_id = ${projectId}::uuid`)).map((row) => [key(row), row]));
    const known = await this.marks();
    const marks = new Map<string, Mark[]>([...before].map(([name, row]) => [name, row.marks]));
    const now = new Date().toISOString(), made: (LockEntry & { marks: Mark[] })[] = [], brought = new Map<string, Mark & { sha: string; extension: string; fresh: boolean }>();
    const mark = async (entry: LockEntry, parents: LockEntry[][]): Promise<Mark[]> => {
      const name = key(entry);
      if (marks.has(name)) return marks.get(name)!;
      const found = known.onLine(entry) ? [] : together(parents.flat().filter(({ id }) => id === entry.id).flatMap((parent) => marks.get(key(parent)) ?? []), await known.of(entry), this.guest ? [{ guest: this.userId, at: now }] : []);
      if (found.length) {
        const inside = everything(await closureOf(tx, null, [entry.tree]));
        // Theirs too when they sent it earlier, as another kind of file.
        const sent = new Set(rowsOf<{ sha: string }>(await tx.execute(sql`select sha from workspace_objects where workspace_id = ${workspaceId}::uuid and by_guest and sha in ${list(inside)}`)).map(({ sha }) => sha));
        for (const sha of inside) if ((fresh.has(sha) || sent.has(sha)) && !EMPTY.includes(sha)) for (const one of found) brought.set(`${sha} ${entry.extensionId} ${one.guest}`, { ...one, sha, extension: entry.extensionId, fresh: fresh.has(sha) });
      }
      marks.set(name, found);
      return found;
    };
    const unheld: LockEntry[] = [];
    for (const { sha, parents } of commits) {
      for (const entry of locks.get(sha)!) {
        const found = await mark(entry, [...parents, ...this.replaced()].map((parent) => locks.get(parent) ?? []));
        if (found.length && !entry.held) unheld.push(entry);
        made.push({ ...entry, marks: found });
      }
    }
    const head = locks.get(this.asked.to) ?? (await locksOf(tx, null, [this.asked.to])).get(this.asked.to) ?? [];
    const carried = await this.carried(known);
    for (const { id } of moves) {
      // While a guest's version is held here, this project isn't where the line moves on from.
      const held = head.find((entry) => entry.id === id && entry.held);
      if (held && marks.get(key(held))?.length) carried.push(held);
    }
    const refused = [...new Map([...unheld, ...carried].map(({ id, tree }) => [`${id} ${tree}`, { id, tree }])).values()];
    if (refused.length) throw syncError({ code: 'guest_change', extensions: refused });

    const last = [...new Map(made.map((entry) => [key(entry), entry])).values()].map(({ held, ...entry }) => ({ ...entry, held: held !== null, base: held?.base ?? null, marked: entry.marks.length > 0 }));
    await tx.execute(sql`insert into project_versions (project_id, id, tree, held, base, by, role, guest_mark) select ${projectId}::uuid, r.id, r.tree, r.held, r.base, ${this.userId}, ${as}, r.marked
      from ${rows(last.map(({ marks: _, ...entry }) => entry), 'id text, tree text, held boolean, base text, marked boolean')} on conflict (project_id, id, tree) do update set held = excluded.held, base = excluded.base`);
    const named = last.filter((entry) => !before.has(key(entry))).flatMap(({ id, tree, marks: all }) => all.map((one) => ({ id, tree, ...one })));
    if (named.length) await tx.execute(sql`insert into version_guests (project_id, id, tree, guest, at) select ${projectId}::uuid, r.id, r.tree, (select u.id from "user" u where u.id = r.guest), r.at
      from ${rows(named, 'id text, tree text, guest text, at timestamptz')}`);
    // Whose a file is that was here already was settled when it came.
    if (brought.size) await tx.execute(sql`insert into guest_content (workspace_id, sha, extension_id, guest, at) select ${workspaceId}::uuid, r.sha, r.extension, (select u.id from "user" u where u.id = r.guest), r.at
      from ${rows([...brought.values()], 'sha text, extension text, guest text, at timestamptz, fresh boolean')} where not exists (select 1 from guest_content c
        where c.workspace_id = ${workspaceId}::uuid and c.sha = r.sha and c.extension_id = r.extension and (not r.fresh or c.accepted_at is not null or c.guest is not distinct from r.guest))`);
  }

  /** Ends the histories that start again. What they were stays on record, so nothing made from them comes back. */
  private async retire(moves: LineMove[]): Promise<void> {
    const { tx, access: { projectId, workspaceId } } = this, kept = await locksOf(tx, null, [this.asked.to]);
    await ungrant(tx, projectId);
    await tx.execute(sql`delete from project_branches where project_id = ${projectId}::uuid`);
    await tx.execute(sql`update project_commits set retired_at = now() where project_id = ${projectId}::uuid and retired_at is null`);
    await tx.execute(sql`update extension_commits set retired_at = now() where workspace_id = ${workspaceId}::uuid and retired_at is null and id in ${list(moves.map(({ id }) => id))}`);
    await tx.execute(sql`delete from project_versions v where project_id = ${projectId}::uuid and not exists (select 1 from ${rows(kept.get(this.asked.to) ?? [], 'id text, tree text')} where r.id = v.id and r.tree = v.tree)`);
    await tx.execute(sql`update project_extensions pe set guest_commit = null from projects p where p.id = pe.project_id and p.workspace_id = ${workspaceId}::uuid and pe.id in ${list(moves.map(({ id }) => id))}`);
  }

  private async recordCommits(commits: CommitNode[]): Promise<void> {
    const { tx, access: { projectId, as }, branch, asked } = this;
    // The order they are inserted in is the order they came in.
    await tx.execute(sql`with has as (${hasNow(projectId, this.userId, asked.to, branch)}) insert into project_commits (project_id, sha, by, role) select ${projectId}::uuid, n.sha, ${this.userId}, ${as} from jsonb_array_elements_text(${JSON.stringify(commits.map(({ sha }) => sha))}::jsonb) with ordinality n(sha, place) order by n.place`);
    if (branch !== null) await tx.execute(sql`update project_branches set commit = ${asked.to} where id = ${branch}::uuid`);
    else await tx.execute(sql`insert into project_refs (project_id, commit) values (${projectId}::uuid, ${asked.to}) on conflict (project_id) do update set commit = excluded.commit`);
  }
}
