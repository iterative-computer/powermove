import { defineConfig } from 'drizzle-kit';
// It writes migrations and never sees a database: scripts/migrate.ts applies them.
export default defineConfig({ dialect: 'postgresql', schema: ['./src/db/schema.ts', './src/db/auth-schema.ts'], out: './drizzle' });
