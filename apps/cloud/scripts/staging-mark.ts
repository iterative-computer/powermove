/* Marks staging's database and buckets as staging's, once, while they are empty: PM_ENVIRONMENT=staging bun run staging:mark
   Whatever holds anything already is left alone and refused. One that is marked stays as it is. */
import { Client } from 'pg';
import { databaseMark, MARK, MARK_KEY, markStatements } from '../src/mark';
import { bucketMark, key, notProductions, onlyStaging, stagingBuckets } from './lib/environment';

export async function markDatabase(url: string): Promise<'marked' | 'already'> {
  const client = new Client({ connectionString: url });
  await client.connect();
  try {
    const mark = await databaseMark(async (statement) => (await client.query(statement)).rows);
    if (mark === MARK) return 'already';
    if (mark !== null) throw new Error(`The database is marked "${mark}". Left alone.`);
    const { rows } = await client.query(`select n.nspname || '.' || c.relname as name from pg_class c join pg_namespace n on n.oid = c.relnamespace
      where c.relkind in ('r', 'p', 'v', 'm', 'S', 'f') and n.nspname not in ('pg_catalog', 'information_schema') and n.nspname not like 'pg\\_%' limit 1`);
    if (rows.length) throw new Error(`The database isn't empty (it has ${rows[0].name}), so it isn't a new one of staging's. Left alone.`);
    await client.query(`begin; ${markStatements}; commit`);
    return 'marked';
  } finally { await client.end(); }
}

if (import.meta.main) {
  onlyStaging();
  notProductions(key('database-url'));
  // Every one of them is looked at before any is marked.
  const buckets = [];
  for (const { name, client } of stagingBuckets()) {
    const mark = await bucketMark(client);
    if (mark !== null && mark !== MARK) throw new Error(`The bucket ${name} is marked "${mark}". Left alone.`);
    if (mark === null && (await client.list({ maxKeys: 1 })).contents?.length) throw new Error(`The bucket ${name} isn't empty, so it isn't a new one of staging's. Left alone.`);
    buckets.push({ name, client, mark });
  }
  console.log(`database: ${await markDatabase(key('database-url'))}`);
  for (const { name, client, mark } of buckets) {
    if (mark === null) await client.write(MARK_KEY, MARK);
    console.log(`${name}: ${mark === null ? 'marked' : 'already'}`);
  }
}
