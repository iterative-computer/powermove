/* Moves the unspent part of support goodwill grants made before extra usage existed (plan credits then, keys
   `goodwill:…`) into extra usage, which never expires. Safe to run again: each grant moves once
   (migrateGoodwill in src/billing/ledger.ts). Run once against DATABASE_URL after the 0011 migration is applied.

   DATABASE_URL=… AERO_PRICING='…' bun scripts/migrate-goodwill.ts */
import { localData } from '../src/db/client';
import { migrateGoodwill } from '../src/billing/ledger';
import { parsePricing } from '../src/aero/pricing';

const databaseUrl = process.env.DATABASE_URL;
const pricing = parsePricing(process.env.AERO_PRICING);
if (!databaseUrl || !pricing) {
  console.error('Usage: DATABASE_URL=… AERO_PRICING=… bun scripts/migrate-goodwill.ts');
  process.exit(2);
}
const data = localData(databaseUrl);
try {
  const moved = await migrateGoodwill(data, pricing.creditNanoUsd);
  for (const row of moved) console.log(`${row.userId}  ${row.key}  ${row.moved} credits to extra usage`);
  console.log(`${moved.length} goodwill grant(s) moved on ${new URL(databaseUrl).host}.`);
} finally {
  await data.end();
}
