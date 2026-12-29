/* Empties staging: every account, project and file in it. PM_ENVIRONMENT=staging bun run staging:reset
   The app's updates stay, or the apps out there could not update any more. So do Stripe's sandbox customers, which nobody has then. */
import { Client } from 'pg';
import { MARK_KEY } from '../src/mark';
import { checkBucket, database, onlyStaging, stagingBuckets } from './lib/environment';
import { migrate } from './lib/migrate';

onlyStaging();
const url = (await database())!, buckets = stagingBuckets();
for (const { name, client } of buckets) await checkBucket(name, client);
const host = new URL(url).host;
if (prompt(`This deletes everything in staging (${host}, ${buckets.length - 1} buckets). Type "staging" to go on:`) !== 'staging') { console.error('Nothing was done.'); process.exit(1); }

const db = new Client({ connectionString: url });
await db.connect();
try { await db.query('begin; drop schema if exists public cascade; drop schema if exists drizzle cascade; create schema public; commit'); } finally { await db.end(); }
await migrate(url);
console.log('database: empty');
for (const { name, client } of buckets) {
  if (name.endsWith('-updates')) continue;
  let gone = 0;
  for (;;) {
    const keys = (await client.list({ maxKeys: 1000 })).contents?.map(({ key }) => key).filter((key) => key !== MARK_KEY) ?? [];
    if (!keys.length) break;
    for (let i = 0; i < keys.length; i += 50) await Promise.all(keys.slice(i, i + 50).map((key) => client.delete(key)));
    gone += keys.length;
  }
  console.log(`${name}: ${gone} deleted`);
}
