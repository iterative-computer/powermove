/* Which environment a database and a bucket belong to. Staging's say so, in a mark written once while they were empty
   (scripts/staging-mark.ts); production's say nothing, and never have to: no mark is production's (or a local stack's).
   A Worker or a script that finds the other's stops before it reads or writes anything else.

   In a database it is a table of its own schema, which neither the migrations nor a reset touch. In a bucket it is one
   object. */
import { sql } from 'drizzle-orm';
import type { Data, Db } from './db/client';
import { rowsOf } from './db/list';
import { productionProblems, isStaging } from './production';

export const MARK_KEY = '.powermove-environment';
export const MARK = 'staging';
/** Every bucket a Worker has; `UPDATES` is staging's alone. */
export const BUCKETS = ['OBJECTS', 'TARS', 'ICONS', 'MEDIA', 'REVIEWS', 'UPDATES'] as const;

/** Null when unmarked. Never an error for a database without the table. */
export async function databaseMark(query: (statement: string) => Promise<Record<string, unknown>[]>): Promise<string | null> {
  const [found] = await query(`select to_regclass('powermove_environment.mark') is not null as marked`);
  if (!found?.marked) return null;
  return String((await query('select name from powermove_environment.mark'))[0]?.name ?? 'unreadable');
}
export const markStatements = `create schema powermove_environment;
create table powermove_environment.mark (only_one boolean primary key default true check (only_one), name text not null);
insert into powermove_environment.mark (name) values ('${MARK}')`;

const ask = (db: Db) => async (statement: string) => rowsOf<Record<string, unknown>>(await db.execute(sql.raw(statement)));
const nameOf = (mark: string | null) => mark === null ? 'has no mark' : `is marked ${mark}`;

/** What of this environment belongs to the other one. Throws when that can't be found out. */
async function strangers(env: CloudflareBindings, data: Data): Promise<string[]> {
  const mine = isStaging(env) ? MARK : null;
  const [database, ...buckets] = await Promise.all([
    databaseMark(ask(data.db)),
    ...BUCKETS.map(async (name) => {
      const bucket = env[name];
      if (!bucket) return mine;
      return await (await bucket.get(MARK_KEY))?.text() ?? null;
    }),
  ]);
  return [['the database', database!] as const, ...buckets.map((mark, i) => [BUCKETS[i]!, mark] as const)]
    .filter(([, mark]) => mark !== mine).map(([what, mark]) => `${what} ${nameOf(mark)}`);
}

/** Looked at once by each instance of the Worker, whose bindings never change under it. */
const clean = new WeakMap<object, string>();
const LOOK_MS = 3000;
/** Why this Worker must not serve: its settings, then what its database and buckets say they are. A development one is
    not asked. */
export async function refusal(env: CloudflareBindings, data: Data): Promise<string[]> {
  const problems = productionProblems(env);
  if (problems.length || env.ENVIRONMENT !== 'production' && !isStaging(env) || clean.get(env.OBJECTS) === env.DATABASE_URL) return problems;
  try {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const found = await Promise.race([strangers(env, data), new Promise<never>((_, late) => { timer = setTimeout(() => late(new Error('no answer')), LOOK_MS); })]).finally(() => clearTimeout(timer));
    if (!found.length) clean.set(env.OBJECTS, env.DATABASE_URL);
    return found;
  } catch (error) {
    console.error('environment mark', (error as Error)?.name);
    // Production goes on as it did before there were marks: whatever is down says so itself. The next request looks again.
    return isStaging(env) ? ['the marks can\'t be read'] : [];
  }
}
