/* No deploy of production starts by itself. */
import { expect, test } from 'bun:test';
import { isDry, PRODUCTION, refuses } from '../scripts/deploy-guard';

test('production is deployed only when asked for by name, from a clean commit on main; trying it out is always fine', () => {
  const tree = { clean: true, onMain: true, pushed: true }, main = () => tree, real = () => 'node wrangler deploy';
  expect(refuses(PRODUCTION, 'deploy', 'production', real, main)).toBeNull();
  expect(refuses(PRODUCTION, 'dev', undefined, real, main)).toBeNull();
  expect(refuses(PRODUCTION, 'deploy', undefined, () => 'node wrangler deploy --dry-run --outdir dist', main)).toBeNull();
  for (const [asked, line, at] of [[undefined, real, main], ['staging', real, main], ['1', real, main], ['production', real, () => ({ ...tree, clean: false })], ['production', real, () => ({ ...tree, onMain: false })],
    ['production', real, () => ({ ...tree, pushed: false })], ['production', () => 'node wrangler deploy --name other', main], ['production', () => 'node wrangler deploy --env x', main],
    [undefined, () => 'node wrangler deploy --dry-run false', main], [undefined, () => 'node wrangler deploy --dry-run=false', main],
    [undefined, () => 'node wrangler deploy --dry-run --outdir dist --dry-run=false', main], [undefined, () => 'node wrangler deploy --dry-run --no-dry-run', main], [undefined, () => 'node wrangler deploy --dry-run --dryRun=false', main],
    [undefined, () => 'node wrangler deploy --message try --dry-run it', main], [undefined, () => '', main]] as const) expect(refuses(PRODUCTION, 'deploy', asked, line, at)).not.toBeNull();
  expect(refuses(PRODUCTION, undefined, undefined, real, main)).not.toBeNull();
  expect(refuses(PRODUCTION, 'versions upload', undefined, () => 'node wrangler versions upload', main)).not.toBeNull();
  expect(isDry('node wrangler deploy --dry-run')).toBe(true);
});

test('both Workers run it before they are deployed', async () => {
  for (const [config, command] of [['../wrangler.jsonc', 'bun scripts/deploy-guard.ts'], ['../../admin/wrangler.jsonc', 'bun ../cloud/scripts/deploy-guard.ts']] as const) expect((await import(config)).default.build).toEqual({ command });
});
