import { defineConfig } from '@mediansh/agent-tools';
import { sql } from 'drizzle-orm';
import type { Data } from '../db/client';
import { accountTools } from './tools/account';
import { billingTools } from './tools/billing';
import { creditTools } from './tools/credits';
import { storeTools } from './tools/store';

/** Mallo's tools (Median), for one request's connection and environment. Every account tool reads the customer from
    Median's verified visitor only (`visitor.ts`); stable answers live in the knowledge base (docs/support). */
export function medianConfig(data: Data, env: CloudflareBindings, origin: string) {
  return defineConfig({
    plugins: [
      { name: 'account', tools: accountTools(data, env).tools },
      { name: 'billing', tools: billingTools(data, env, origin).tools },
      { name: 'credits', tools: creditTools(data, env).tools },
      { name: 'store', tools: storeTools(data).tools },
    ],
    // Attached to a bug report: the service's own health, never a person's data.
    diagnostics: async () => ({
      service: 'powermove-cloud',
      environment: env.ENVIRONMENT ?? 'unknown',
      database: await data.db.execute(sql`select 1`).then(() => 'up', () => 'down'),
      billing: env.STRIPE_SECRET_KEY ? 'configured' : 'off',
      aero: env.AERO_PRICING ? 'configured' : 'off',
    }),
  });
}
