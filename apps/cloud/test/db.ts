import { setSystemTime } from 'bun:test';
import { readdirSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { PGlite } from '@electric-sql/pglite';
import { drizzle } from 'drizzle-orm/pglite';
import { sql } from 'drizzle-orm';
import { localData, tables, type Data, type Db } from '../src/db/client';
/** The migrated, empty database, made once per process: every test starts from a copy of it. */
let migrated: Promise<Blob> | undefined;
async function migrate(): Promise<Blob> {
  const client = new PGlite();
  for (const name of readdirSync(resolve(import.meta.dir,'../drizzle')).filter(x=>x.endsWith('.sql')).sort()) {
    const migration = readFileSync(resolve(import.meta.dir,'../drizzle',name),'utf8');
    for (const statement of migration.split('--> statement-breakpoint').map(s=>s.trim()).filter(Boolean)) await client.exec(statement);
  }
  const files = await client.dumpDataDir('none');
  await client.close();
  return files;
}
export async function pgliteData(queries?: string[]): Promise<Data> {
  const client = new PGlite({ loadDataDir: await (migrated ??= migrate()) });
  const concrete = drizzle(client, { schema: tables, logger: queries && { logQuery: (query) => { queries.push(query); } } }); const db = concrete as unknown as Db;
  const data = { db, authDb:()=>db, tx: <T>(fn:(tx:Db)=>Promise<T>) => concrete.transaction(tx => fn(tx as unknown as Db)), end:async()=>{}, close:()=>client.close() };
  return data;
}
/** What a real database is asked over: `now()` there is ours before it is Postgres's own. */
export const clocked = (url: string) => { const own = new URL(url); own.searchParams.set('options', '-c search_path=public,clock,pg_catalog'); return own.toString(); };
let ours: Promise<unknown> | undefined;
/** Sets the time, or lets it go on as it is: the process's, which the in-memory database goes by, and a real database's too.
    Its columns' defaults were bound to Postgres's own `now()` when they were made. */
export async function setClock({ db }: Data, at?: Date): Promise<void> {
  setSystemTime(at);
  if (!process.env.TEST_DATABASE_URL) return;
  const tell = ['now', 'clock_timestamp'].map((name) => `create or replace function clock.${name}() returns timestamptz language sql ${name === 'now' ? 'stable' : 'volatile'} as $$ select ${at ? `timestamptz '${at.toISOString()}'` : `pg_catalog.${name}()`} $$;`).join(' ');
  await (ours ??= db.execute(sql.raw(`do $do$ declare d record; begin
    set local search_path = public; create schema if not exists clock; ${tell}
    for d in select adrelid::regclass as t, attname as c from pg_attrdef join pg_attribute on attrelid = adrelid and attnum = adnum where pg_get_expr(adbin, adrelid) = 'now()' loop
      execute format('alter table %s alter column %I set default clock.now()', d.t, d.c);
    end loop; end $do$`)).then());
  await db.execute(sql.raw(`do $do$ begin ${tell} end $do$`));
}
export async function withData<T>(fn: (data: Data) => Promise<T>): Promise<T> {
  const data = process.env.TEST_DATABASE_URL ? localData(clocked(process.env.TEST_DATABASE_URL)) : await pgliteData();
  try { if (process.env.TEST_DATABASE_URL) { await setClock(data); await data.authDb().execute(sql`truncate table "user", workspaces, "session", "account", verification, publishers, repos, refs, extensions, releases, release_objects, objects, object_leases, installs, user_settings, desktop_auth, featured, abuse_counters, moderation_log, reports, admins, stripe_customers, subscriptions, credit_ledger, stripe_events, media_blobs cascade`); } return await fn({ ...data, /* Every request ends its connection; the test goes on with this one. */ end: async () => {} }); }
  finally { if (process.env.TEST_DATABASE_URL) await data.end(); else await (data as Data & {close():Promise<void>}).close(); }
}
/** A pglite database that records every statement it is sent in `queries`. */
export async function withQueries<T>(fn: (data: Data, queries: string[]) => Promise<T>): Promise<T> {
  const queries: string[] = [], data = await pgliteData(queries);
  try { return await fn(data, queries); } finally { await (data as Data & {close():Promise<void>}).close(); }
}
