/* Both Workers on this machine: Powermove Cloud, and the page of review links beside it. After `bun run local:up`. */
import { resolve } from 'node:path';
import { databaseUrl, ports, reviewUrl, stack, workerUrl, wranglerEnv } from './lib/local-env';
import { startReviewPage } from './lib/review-page';

const cloud = resolve(import.meta.dir, '..'), state = resolve(cloud, process.env.PM_CLOUD_STACK ? `.wrangler/state-${stack}` : '.wrangler/state');
const vars = { DATABASE_URL: databaseUrl, APP_ORIGIN: workerUrl, REVIEW_ORIGIN: reviewUrl };
const children = [
  Bun.spawn([resolve(cloud, 'node_modules/.bin/wrangler'), 'dev', '--port', String(ports.worker), '--inspector-port', String(ports.inspector), '--test-scheduled', '--persist-to', state, ...Object.entries(vars).flatMap(([name, value]) => ['--var', `${name}:${value}`])], { cwd: cloud, env: wranglerEnv(state), stdin: 'inherit', stdout: 'inherit', stderr: 'inherit' }),
  await startReviewPage(state),
];
const stop = () => { for (const child of children) child.kill(); };
process.on('SIGINT', stop); process.on('SIGTERM', stop);
// One without the other is of no use.
await Promise.race(children.map(({ exited }) => exited));
stop();
