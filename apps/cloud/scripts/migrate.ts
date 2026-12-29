/* DATABASE_URL=… bun run db:migrate [--until 0015_billing_workspace_keys]
   Applies the migrations a database doesn't have yet while the Worker keeps serving (scripts/lib/migrate.ts). Safe to stop
   and to run again. DATABASE_URL is the direct connection, not the pooled one.
   PM_ENVIRONMENT=staging bun run db:migrate is staging's database (lib/environment.ts), here as in every script. */
import { database } from './lib/environment';
import { migrate } from './lib/migrate';

const url = await database(), at = process.argv.indexOf('--until');
if (!url) { console.error('Set DATABASE_URL.'); process.exit(2); }
let last = '';
await migrate(url, {
  until: at > 0 ? process.argv[at + 1] : undefined,
  log: ({ migration, piece, ms, gaveUp, rows }) => {
    if (migration !== last) console.log(last = migration);
    console.log(`  ${(ms / 1000).toFixed(2).padStart(7)}s  ${piece}${rows === undefined ? '' : `  ${rows} rows`}${gaveUp ? `  (a lock was not free ${gaveUp} times)` : ''}`);
  },
});
console.log('Up to date.');
