/* Moves the unspent part of support goodwill grants made before extra usage existed (plan credits then, keys
   `goodwill:…`) into extra usage, which never expires. Safe to run again: each grant moves once
   (migrateGoodwill in src/billing/ledger.ts). Run against DATABASE_URL after the 0011 migration is applied, and
   again while it lists accounts it skipped (a request was still running).

   DATABASE_URL=… AERO_PRICING='…' bun scripts/migrate-goodwill.ts */
import { localData } from '../src/db/client';
import { migrateGoodwill } from '../src/billing/ledger';
import { parsePricing } from '../src/aero/pricing';
import { database } from './lib/environment';

const databaseUrl = await database();
const pricing = parsePricing(process.env.AERO_PRICING);
if (!databaseUrl || !pricing) {
  console.error('Usage: DATABASE_URL=… AERO_PRICING=… bun scripts/migrate-goodwill.ts');
  process.exit(2);
}
const data = localData(databaseUrl);
try {
  const { moved, skipped } = await migrateGoodwill(data, pricing.creditNanoUsd);
  for (const row of moved) console.log(`${row.userId}  ${row.key}  ${row.moved} credits to extra usage`);
  console.log(`${moved.length} goodwill grant(s) moved on ${new URL(databaseUrl).host}.`);
  // An account with a request still running is left for later: run the script again once it settles.
  for (const userId of skipped) console.log(`${userId}  skipped: a request is still running; run again later`);
} finally {
  await data.end();
}
