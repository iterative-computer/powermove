/* Wrangler runs this before every deploy (`build` in the Workers' configs), so a deploy nobody asked for stops here,
   however it was started. `wrangler dev` and dry runs go on. Production is deployed with PM_DEPLOY=production, from a clean
   commit that is on origin/main.

   What wrangler does without a build it can't see: `secret put`, `rollback`, and `versions deploy` of a version uploaded before. */
import { dirname } from 'node:path';

const read = (...command: string[]) => {
  const { exitCode, stdout } = Bun.spawnSync(command, { cwd: dirname(import.meta.dir) });
  return exitCode === 0 ? stdout.toString().trim() : null;
};

/** Whether a wrangler command line only tries a deploy out: `--dry-run` once, and nothing else about it. A message or a tag may hold any
    text, so with one it isn't believed. */
export function isDry(command: string): boolean {
  const words = command.split(/\s+/), at = words.indexOf('--dry-run');
  return at > 0 && words[at + 1] !== 'false' && words.filter((word) => /^--(no-?)?dry-?run/i.test(word)).length === 1 && !words.some((word) => /^--(message|tag|var|define)\b/.test(word));
}
/** The wrangler this runs under. */
function wrangler(): string {
  for (let pid = process.ppid; pid > 1;) {
    const line = read('ps', '-o', 'ppid=,command=', '-p', String(pid));
    if (!line) return '';
    const [, parent, command] = /^\s*(\d+)\s+(.*)$/.exec(line) ?? [];
    if (/wrangler(\.js|-dist\/cli\.js)?["']?\s/.test(command!) && !command!.includes('-guard.ts')) return command!;
    pid = Number(parent);
  }
  return '';
}

/** What is deployed, and what PM_DEPLOY has to say for it. */
export interface Target { name: string; /** Said when it doesn't. */ unasked: string; /** Only from a commit on origin/main. */ main: boolean }
export const PRODUCTION: Target = { name: 'production', unasked: 'this deploys PRODUCTION, and nobody said so. If that is what you want: PM_DEPLOY=production', main: true };

export interface Tree { clean: boolean; onMain: boolean; pushed: boolean }
/** Why this deploy must not go on, or null. */
export function refuses(target: Target, command: string | undefined, asked: string | undefined, line: () => string, tree: () => Tree): string | null {
  if (command === 'dev' || command === 'types') return null;
  if (isDry(line())) return null;
  if (asked !== target.name) return target.unasked;
  // The config names the Worker and its routes, and was checked: a flag that says otherwise wasn't.
  if (/\s--(name|env|routes?|domains?|dispatch-namespace)\b/.test(line())) return 'the Worker is the one its config names, with no --name, --env, --route or --domain';
  const { clean, onMain, pushed } = tree();
  if (!clean) return 'there are changes that are not committed';
  if (target.main && !onMain) return `${target.name} is deployed only from a commit on origin/main`;
  if (!pushed) return 'this commit is not on origin';
  return null;
}

export function guard(target: Target): void {
  const why = refuses(target, process.env.WRANGLER_COMMAND, process.env.PM_DEPLOY, wrangler, () => {
    // What origin has now, not when this checkout last asked.
    const asked = read('git', 'fetch', '--quiet', 'origin') !== null;
    return {
      clean: read('git', 'status', '--porcelain') === '',
      onMain: asked && read('git', 'merge-base', '--is-ancestor', 'HEAD', 'refs/remotes/origin/main') !== null,
      pushed: asked && !!read('git', 'branch', '-r', '--contains', 'HEAD'),
    };
  });
  if (why) { console.error(`Not deployed: ${why}.`); process.exit(1); }
}
if (import.meta.main) guard(PRODUCTION);
