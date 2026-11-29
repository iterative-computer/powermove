import { randomBytes, randomUUID } from 'node:crypto';
import { resolve } from 'node:path';
import { Pool } from 'pg';
import { databaseUrl, workerUrl } from './lib/local-env';

const cloud = resolve(import.meta.dir, '..');
const pool = new Pool({ connectionString: databaseUrl, max: 2 });

async function seedUser(email: string, name: string, handle: string): Promise<string> {
  const id = randomUUID();
  const user = await pool.query<{ id: string }>(
    `insert into "user" (id, name, email, email_verified, username, display_username)
     values ($1, $2, $3, true, $4, $4)
     on conflict (email) do update set email_verified = true
     returning id`,
    [id, name, email, handle],
  );
  const userId = user.rows[0]!.id;
  await pool.query(
    `insert into publishers (handle, user_id) values ($1, $2)
     on conflict (handle) do nothing`,
    [handle, userId],
  );
  const token = Buffer.from(randomBytes(32)).toString('hex');
  await pool.query(
    `insert into "session" (id, token, user_id, expires_at, created_at, updated_at)
     values ($1, $2, $3, now() + interval '90 days', now(), now())`,
    [randomUUID(), token, userId],
  );
  return token;
}

let judeToken: string;
let maraToken: string;
try {
  judeToken = await seedUser('jude@localhost', 'Jude', 'powermove');
  maraToken = await seedUser('mara@localhost', 'Mara', 'mara');
  // Local only: jude@localhost can sign in to the admin panel (apps/admin).
  await pool.query(`insert into admins (user_id) select id from "user" where email = 'jude@localhost' on conflict do nothing`);
} finally {
  await pool.end();
}
// POWERMOVE_REGISTRY_* keep their legacy names: the v1 desktop's publish script (the consumer
// of the environment below, and of this line when a developer pastes it) reads exactly those.
console.log(`POWERMOVE_REGISTRY_TOKEN=${judeToken}`);
console.log(`MARA_REGISTRY_TOKEN=${maraToken}`);

if (process.argv.includes('--publish')) {
  const health = await fetch(`${workerUrl}/health`).catch(() => null);
  if (!health?.ok) throw new Error(`Worker is not reachable at ${workerUrl}. Run \`bun run dev:local\` before \`bun run local:seed --publish\`.`);
  const { v1Desktop: desktop } = await import('./lib/v1-ref');
  const publisher = Bun.spawn(['bun', 'scripts/publish-builtins.mjs'], {
    cwd: desktop,
    env: { ...process.env, POWERMOVE_REGISTRY_URL: workerUrl, POWERMOVE_REGISTRY_TOKEN: judeToken },
    stdout: 'inherit', stderr: 'inherit',
  });
  if (await publisher.exited !== 0) throw new Error('Built-ins publisher failed.');
  const samples = Bun.spawn(['bun', 'scripts/local-samples.ts'], {
    cwd: cloud,
    env: { ...process.env, MARA_REGISTRY_TOKEN: maraToken },
    stdout: 'inherit', stderr: 'inherit',
  });
  if (await samples.exited !== 0) throw new Error('Sample extensions publisher failed.');
}
