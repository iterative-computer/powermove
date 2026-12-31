/* The page of review links on this machine (apps/review): a second `wrangler dev`, which finds the cloud's by itself and reads
   the same local buckets. */
import { existsSync } from 'node:fs';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { ports, reviewUrl, wranglerEnv } from './local-env';

const review = resolve(import.meta.dir, '../../../review');
/** `state`: where the cloud's Worker keeps its buckets, in full. */
export async function startReviewPage(state: string, staging = false): Promise<ReturnType<typeof Bun.spawn>> {
  // Until it is built the Worker needs a page to serve. `vite build --watch` in apps/review puts the real one there.
  const page = resolve(review, 'dist/index.html');
  if (!existsSync(page)) { await mkdir(resolve(page, '..'), { recursive: true }); await writeFile(page, '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Review</title></head><body>The page isn’t built yet: apps/review.</body></html>\n'); }
  return Bun.spawn([resolve(import.meta.dir, '../../node_modules/.bin/wrangler'), 'dev', '--config', staging ? 'wrangler.staging.jsonc' : 'wrangler.jsonc', '--port', String(ports.review), '--inspector-port', String(ports.reviewInspector), '--persist-to', state, '--var', `ORIGIN:${reviewUrl}`], { cwd: review, env: wranglerEnv(state), stdout: 'inherit', stderr: 'inherit' });
}
/** Waits until a Worker answers. */
export async function answers(url: string, child: ReturnType<typeof Bun.spawn>): Promise<void> {
  for (let i = 0; ; i++) {
    if ((await fetch(url).catch(() => null))?.ok) return;
    if (i > 240 || child.exitCode !== null) throw new Error(`${url} did not start.`);
    await Bun.sleep(500);
  }
}
