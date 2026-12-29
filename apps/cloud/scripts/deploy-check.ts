/* Runs before `wrangler deploy`: refuses when production would refuse to serve (src/production.ts), so a missing setting
   never takes the running Worker down. Reads the names of the Worker's secrets, never a value. */
import { DEVELOPMENT_ONLY, REQUIRED } from '../src/production';

export function deployProblems(vars: Record<string, string>, secrets: string[]): string[] {
  const set = (name: string) => !!vars[name] || secrets.includes(name);
  return [...REQUIRED.filter((name) => !set(name)).map((name) => `${name} missing`), ...DEVELOPMENT_ONLY.filter(set).map((name) => `${name} set`)];
}

if (import.meta.main) {
  const { default: config } = await import('../wrangler.jsonc') as unknown as { default: { vars: Record<string, string> } };
  const list = Bun.spawnSync(['bunx', 'wrangler', 'secret', 'list', '--format', 'json'], { stderr: 'inherit' });
  if (list.exitCode !== 0) process.exit(1);
  const problems = deployProblems(config.vars, (JSON.parse(list.stdout.toString()) as { name: string }[]).map(({ name }) => name));
  if (problems.length) { console.error(`Not deployed. ${problems.join(', ')}.`); process.exit(1); }
}
