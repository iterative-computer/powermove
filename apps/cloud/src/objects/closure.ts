/* What commits and folders reach, from what their objects name (`object_links`). A walk stops at what the asker says and
   never reads the bucket, so its cost is a query however large the project is. */
import { sql, type SQL } from 'drizzle-orm';
import type { Place } from '../access';
import type { Db } from '../db/client';
import { list, rowsOf } from '../db/list';
import { heldObject } from '../storage';
import type { LockEntry } from './links';

/** Whether the caller may read the object `sha`: a member what the workspace holds, a guest what their project gives. */
export const readable = (access: Place, sha: SQL): SQL => access.as === 'guest'
  ? sql`exists (select 1 from project_objects po where po.project_id = ${access.projectId}::uuid and po.sha = ${sha})`
  : sql`exists (select 1 from workspace_objects wo where wo.workspace_id = ${access.workspaceId}::uuid and wo.sha = ${sha} and not ${heldObject('wo')})`;

/** Whose reading a walk is: it goes no further than what they may read, or the answer would tell them what is inside. Null
    is the server's own bookkeeping, whose answer nobody is shown. */
export type Reader = Place | null;
const opens = (reader: Reader, sha: SQL): SQL => reader ? readable(reader, sha) : sql`true`;

export interface Closure { folders: string[]; files: string[] }
export const everything = ({ folders, files }: Closure): string[] => [...new Set([...folders, ...files])];

/** Every folder and file under `trees`, themselves included, each once. One that isn't there for the reader is still named. */
export async function closureOf(db: Db, reader: Reader, trees: Iterable<string>): Promise<Closure> {
  const [row] = rowsOf<Closure>(await db.execute(sql`with recursive walk(sha) as (
      select jsonb_array_elements_text(${JSON.stringify([...trees])}::jsonb)
      union select f.sha from walk w join object_links l on l.sha = w.sha and ${opens(reader, sql`w.sha`)} cross join lateral unnest(l.folders) f(sha)
    )
    select coalesce((select jsonb_agg(sha) from walk), '[]') as folders,
      coalesce((select jsonb_agg(distinct f.sha) from walk w join object_links l on l.sha = w.sha and ${opens(reader, sql`w.sha`)} cross join lateral unnest(l.files) f(sha)), '[]') as files`));
  return row!;
}

/** Of what is named, what the caller may not read, or what is not the kind of object it is named as. */
export async function missingFrom(db: Db, access: Place, { folders, files, commits = [] }: Closure & { commits?: string[] }): Promise<string[]> {
  return rowsOf<{ sha: string }>(await db.execute(sql`select n.sha from (
      select value as sha, 'tree' as type from jsonb_array_elements_text(${JSON.stringify(folders)}::jsonb)
      union all select value, 'blob' from jsonb_array_elements_text(${JSON.stringify(files)}::jsonb)
      union all select value, 'commit' from jsonb_array_elements_text(${JSON.stringify(commits)}::jsonb)
    ) n left join objects o on o.sha = n.sha and o.type::text = n.type
    where o.sha is null or not ${readable(access, sql`n.sha`)}`)).map((row) => row.sha);
}

/** The media that project files name. */
export async function mediaIn(db: Db, reader: Reader, files: string[]): Promise<string[]> {
  return rowsOf<{ sha256: string }>(await db.execute(sql`select distinct m.sha256 from object_links l cross join lateral unnest(l.media) m(sha256) where l.sha in ${list(files)} and ${opens(reader, sql`l.sha`)}`)).map((row) => row.sha256);
}

export interface CommitNode { sha: string; tree: string | null; parents: string[]; line: boolean; readable: boolean }
/** `from` and its ancestors, down to those `stop` holds for, which are left out with everything before them. At most
    `limit` + 1. A commit that isn't stored has no tree. */
export async function ancestry(db: Db, access: Place, from: Iterable<string>, stop: (sha: SQL) => SQL, limit: number): Promise<CommitNode[]> {
  return rowsOf<CommitNode>(await db.execute(sql`with recursive walk(sha) as (
      select value from jsonb_array_elements_text(${JSON.stringify([...from])}::jsonb) where not ${stop(sql`value`)}
      union select p.sha from walk w join object_links l on l.sha = w.sha and ${readable(access, sql`w.sha`)} cross join lateral unnest(l.parents) p(sha) where not ${stop(sql`p.sha`)}
    )
    select w.sha, l.tree, coalesce(to_jsonb(l.parents), '[]') as parents, coalesce((l.facts->>'line')::boolean, false) as line, ${readable(access, sql`w.sha`)} as readable
    from walk w left join object_links l on l.sha = w.sha and l.tree is not null limit ${limit + 1}`));
}

/** The commits with every parent before its children. */
export function parentsFirst<T extends { sha: string; parents: string[] }>(commits: T[]): T[] {
  const bySha = new Map(commits.map((commit) => [commit.sha, commit])), done = new Set<string>(), out: T[] = [];
  for (const commit of commits) {
    const stack = [commit];
    while (stack.length) {
      const next = stack[stack.length - 1]!;
      const waiting = done.has(next.sha) ? undefined : next.parents.map((sha) => bySha.get(sha)).find((parent) => parent && !done.has(parent.sha));
      if (waiting) { stack.push(waiting); continue; }
      stack.pop();
      if (!done.has(next.sha)) { done.add(next.sha); out.push(next); }
    }
  }
  return out;
}

/** Each commit's `extensions.lock`: none is an empty one, one that can't be read is null. */
export async function locksOf(db: Db, reader: Reader, commits: Iterable<string>): Promise<Map<string, LockEntry[] | null>> {
  return new Map(rowsOf<{ sha: string; named: string | null; extensions: LockEntry[] | null }>(await db.execute(sql`select c.sha, t.facts->>'lock' as named, l.facts->'extensions' as extensions
    from object_links c join object_links t on t.sha = c.tree and ${opens(reader, sql`t.sha`)} left join object_links l on l.sha = t.facts->>'lock' and ${opens(reader, sql`l.sha`)} where c.sha in ${list(commits)} and ${opens(reader, sql`c.sha`)}`)).map(({ sha, named, extensions }) => [sha, named === null ? [] : extensions]));
}

/** What each extension folder's manifest says it is, where it says so. */
export async function manifestsOf(db: Db, trees: Iterable<string>): Promise<Map<string, { id: string; dependsOn: string[] }>> {
  return new Map(rowsOf<{ sha: string; extension: { id: string; dependsOn: string[] } }>(await db.execute(sql`select t.sha, m.facts->'extension' as extension
    from object_links t join object_links m on m.sha = t.facts->>'manifest' where t.sha in ${list(trees)} and m.facts->'extension' is not null`)).map(({ sha, extension }) => [sha, extension]));
}
