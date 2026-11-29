/* Loads docs/support/*.md into Mallo's knowledge base (Median), by title: new files are written, changed ones
   edited. Run with bun from the repo root after `median login`. */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

const dir = import.meta.dir;
const median = (args: string[]) => {
  const run = Bun.spawnSync(['median', ...args, '--json']);
  if (run.exitCode !== 0) throw new Error(`median ${args[0]} ${args[1]}: ${run.stderr.toString().trim()}`);
  return JSON.parse(run.stdout.toString());
};
const existing = new Map<string, string>(
  (median(['knowledge', 'list']).documents as Array<{ id: string; title: string; source?: string }>)
    .filter(doc => !doc.source || doc.source === 'manual')
    .map(doc => [doc.title, doc.id]),
);
for (const name of readdirSync(dir).filter(file => file.endsWith('.md') && file !== 'README.md').sort()) {
  const path = join(dir, name);
  const title = readFileSync(path, 'utf8').match(/^# (.+)$/m)?.[1]?.trim();
  if (!title) throw new Error(`${name} has no # title`);
  const id = existing.get(title);
  median(id ? ['knowledge', 'edit', id, '--title', title, '--file', path] : ['knowledge', 'write', '--title', title, '--file', path]);
  console.log(`${id ? 'edited ' : 'written'} ${title}`);
}
