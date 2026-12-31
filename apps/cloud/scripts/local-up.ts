import { constants } from 'node:fs';
import { copyFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { composeEnv, databaseUrl } from './lib/local-env';
import { migrate } from './lib/migrate';
import { markDatabase } from './staging-mark';

const cloud = resolve(import.meta.dir, '..');

const docker = Bun.spawn(['docker', 'compose', 'up', '-d', '--wait'], { cwd: cloud, env: composeEnv, stdout: 'inherit', stderr: 'inherit' });
if (await docker.exited !== 0) throw new Error('docker compose up failed');

// PM_ENVIRONMENT=staging: a staging on this machine, marked while it is empty as the real one is.
if (process.env.PM_ENVIRONMENT === 'staging') await markDatabase(databaseUrl);
await migrate(databaseUrl);
console.log('Postgres migrations applied.');

try {
  await copyFile(resolve(cloud, '.dev.vars.example'), resolve(cloud, '.dev.vars'), constants.COPYFILE_EXCL);
  console.log('Created .dev.vars from .dev.vars.example.');
} catch (error) {
  if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error;
  console.log('Kept existing .dev.vars.');
}
console.log('Next: bun run dev:local (this terminal), then bun run local:seed --publish and bun run local:review (another terminal).');
