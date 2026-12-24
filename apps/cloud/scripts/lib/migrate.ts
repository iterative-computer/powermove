/* Applies `drizzle/` to a database that is being used. Every migration runs in short pieces instead of one transaction, so
   no request waits long for it: a lock that isn't free within half a second is given up and asked for again later.

   What drizzle-kit generates runs as it is, in one transaction. A comment before a statement asks for something else:
     -- then     starts another transaction (so one table's lock is gone before the next one's is taken)
     -- alone    outside any transaction: CREATE INDEX CONCURRENTLY, VALIDATE CONSTRAINT; those wait, but block nobody
     -- batch    again and again, each time in a transaction of its own, until it changes nothing
   What is done is written down with it, so a run that stops halfway goes on from there. It keeps drizzle-kit's own record. */
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { Client } from 'pg';

const LOCK_MS = 500, TRIES = 200;
/** A lock that wasn't free, a deadlock Postgres broke, two that touched the same row. */
const AGAIN = ['55P03', '40P01', '40001'];
type Piece = { kind: 'together' | 'alone' | 'batch'; statements: string[] };

export function pieces(file: string): Piece[] {
  const all: Piece[] = [];
  for (const text of file.split('--> statement-breakpoint').map((one) => one.trim()).filter(Boolean)) {
    const kind = text.match(/^-- (then|alone|batch)\n/)?.[1];
    if (kind === 'alone' || kind === 'batch') all.push({ kind, statements: [text] });
    else if (kind || all.at(-1)?.kind !== 'together') all.push({ kind: 'together', statements: [text] });
    else all.at(-1)!.statements.push(text);
  }
  return all;
}

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));
export interface Progress { migration: string; piece: string; ms: number; /** Times a lock was given up. */ gaveUp: number; rows?: number }

/** `until`: the last migration to apply (its tag). */
export async function migrate(url: string, options: { folder?: string; until?: string; log?: (done: Progress) => void } = {}): Promise<void> {
  const folder = options.folder ?? resolve(import.meta.dir, '../../drizzle');
  const journal = JSON.parse(readFileSync(resolve(folder, 'meta/_journal.json'), 'utf8')) as { entries: { tag: string; when: number }[] };
  if (options.until && !journal.entries.some((entry) => entry.tag === options.until)) throw new Error(`no migration ${options.until}`);
  const client = new Client({ connectionString: url });
  await client.connect();
  try {
    const [lock] = (await client.query(`select pg_try_advisory_lock(hashtext('powermove-migrations')) as mine`)).rows;
    if (!lock.mine) throw new Error('Another migration is running.');
    await client.query(`create schema if not exists drizzle;
      create table if not exists drizzle.__drizzle_migrations (id serial primary key, hash text not null, created_at bigint);
      create table if not exists drizzle.partly (tag text primary key, pieces integer not null)`);
    const [last] = (await client.query('select created_at from drizzle.__drizzle_migrations order by created_at desc limit 1')).rows;
    for (const { tag, when } of journal.entries) {
      if (last && Number(last.created_at) >= when) { if (tag === options.until) break; continue; }
      const file = readFileSync(resolve(folder, `${tag}.sql`), 'utf8'), todo = pieces(file);
      const [partly] = (await client.query('select pieces from drizzle.partly where tag = $1', [tag])).rows;
      for (let i = partly?.pieces ?? 0; i < todo.length; i++) {
        const done = `insert into drizzle.partly values ('${tag}', ${i + 1}) on conflict (tag) do update set pieces = excluded.pieces`;
        const began = performance.now(), result = await run(client, todo[i]!, done);
        options.log?.({ migration: tag, piece: todo[i]!.statements[0]!.replace(/^-- \w+\n/, '').split('\n')[0]!.slice(0, 90), ms: performance.now() - began, ...result });
      }
      await client.query(`begin; insert into drizzle.__drizzle_migrations (hash, created_at) values ('${createHash('sha256').update(file).digest('hex')}', ${when}); delete from drizzle.partly where tag = '${tag}'; commit`);
      if (tag === options.until) break;
    }
  } finally { await client.end(); }
}

async function run(client: Client, { kind, statements }: Piece, done: string): Promise<{ gaveUp: number; rows?: number }> {
  let gaveUp = 0;
  const again = async <T>(act: () => Promise<T>): Promise<T> => {
    for (let tries = 1; ; tries++) {
      try { return await act(); } catch (error) {
        await client.query('rollback');
        if (!AGAIN.includes((error as { code?: string }).code ?? '') || tries === TRIES) throw error;
        gaveUp++;
        await sleep(200 + Math.random() * 800);
      }
    }
  };
  if (kind === 'together') {
    // One message, so that the locks last only as long as the work.
    await again(() => client.query([`begin; set local lock_timeout = '${LOCK_MS}ms'`, ...statements.map((one) => one.replace(/;$/, '')), done, 'commit'].join(';\n')));
    return { gaveUp };
  }
  const [statement] = statements as [string];
  if (kind === 'batch') {
    for (let rows = 0; ;) {
      const began = performance.now();
      const changed = await again(async () => {
        await client.query(`begin; set local lock_timeout = '${LOCK_MS}ms'`);
        const { rowCount } = await client.query(statement);
        await client.query(rowCount ? 'commit' : `${done}; commit`);
        return rowCount ?? 0;
      });
      if (!changed) return { gaveUp, rows };
      rows += changed;
      // As long again for everyone else.
      await sleep(performance.now() - began);
    }
  }
  const index = statement.match(/CREATE (?:UNIQUE )?INDEX CONCURRENTLY "(\w+)"/)?.[1];
  const [there] = index ? (await client.query('select i.indisvalid as valid from pg_class c join pg_index i on i.indexrelid = c.oid where c.relname = $1', [index])).rows : [];
  // One that stopped halfway leaves an index nothing reads.
  if (there && !there.valid) await client.query(`drop index concurrently "${index}"`);
  if (!there?.valid) await client.query(statement);
  await client.query(done);
  return { gaveUp };
}
