/* Loads docs/support/*.md into Mallo's knowledge base (Median), which is also the help center at
   support.trypowermove.com. Run with bun from the repo root after `median login`; run it again any time.
   - Each document is found by its `# title`: unchanged ones are left alone, changed ones edited in place, new ones written.
   - Each sits in its collection below and is published on the help center. A sync never unpublishes, moves out of its
     collection or deletes anything, and never touches documents from other sources (the site crawl, learned answers).
   - It ends by reading the library back and failing if any document is missing, misplaced or unpublished.
   `--check` changes nothing: it prints what a sync would do and fails if anything is out of date. */
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

/** The help center's collections, in order, and the files in each. A new article goes in one of these. */
const COLLECTIONS: Record<string, string[]> = {
  'Getting started': ['what-is-powermove.md', 'features.md', 'system-requirements.md', 'install-and-update.md', 'v1-to-v2.md'],
  'Account and billing': ['account-and-sign-in.md', 'plans-and-credits.md', 'billing.md'],
  'Agents and extensions': ['agent.md', 'extensions-and-store.md'],
  'Troubleshooting': ['troubleshooting-launch-and-crashes.md', 'troubleshooting-playback.md', 'troubleshooting-media-and-export.md'],
  'Privacy and community': ['privacy-and-telemetry.md', 'community-and-feedback.md'],
};

type Doc = { id: string; title: string; source?: string; folderId: string | null };
type Folder = { id: string; name: string; parentId: string | null };
const dir = import.meta.dir;
const dry = process.argv.includes('--check');
const WRITES = new Set(['write', 'edit', 'move', 'create', 'site.publishArticles']);
let pending = 0;
const median = (args: string[]) => {
  if (dry && args.some(arg => WRITES.has(arg))) { pending++; return { id: `(new ${args.at(-1)})` }; }
  const run = Bun.spawnSync(['median', ...args, '--json']);
  if (run.exitCode !== 0) throw new Error(`median ${args.slice(0, 2).join(' ')}: ${run.stderr.toString().trim()}`);
  return JSON.parse(run.stdout.toString());
};
const library = () => median(['knowledge', 'list']) as { documents: Doc[]; folders: Folder[] };
const published = () => new Set((median(['call', 'site.articles']) as Array<{ docId: string }>).map(article => article.docId));
const normal = (text: string) => text.replace(/\r\n/g, '\n').trim();

const files = readdirSync(dir).filter(file => file.endsWith('.md') && file !== 'README.md').sort();
const listed = Object.values(COLLECTIONS).flat();
const unlisted = files.filter(file => !listed.includes(file));
const gone = listed.filter(file => !files.includes(file));
if (unlisted.length || gone.length) {
  throw new Error([unlisted.length && `not in a collection: ${unlisted.join(', ')}`, gone.length && `listed but missing: ${gone.join(', ')}`].filter(Boolean).join('; '));
}

let { documents, folders } = library();
const folderOf = new Map<string, string>();
for (const name of Object.keys(COLLECTIONS)) {
  const found = folders.find(folder => folder.name === name && !folder.parentId);
  folderOf.set(name, found?.id ?? median(['knowledge', 'folders', 'create', name]).id);
  if (!found) console.log(`folder   ${name}`);
}
const manual = new Map(documents.filter(doc => !doc.source || doc.source === 'manual').map(doc => [doc.title, doc]));
const live = published();
const wanted: Array<{ title: string; folder: string }> = [];
const publish: string[] = [];
for (const [collection, names] of Object.entries(COLLECTIONS)) {
  const folder = folderOf.get(collection)!;
  for (const name of names) {
    const path = join(dir, name);
    const text = readFileSync(path, 'utf8');
    const title = text.match(/^# (.+)$/m)?.[1]?.trim();
    if (!title) throw new Error(`${name} has no # title`);
    wanted.push({ title, folder });
    // Match the previous title once so the renamed article keeps its ID and links.
    const doc = manual.get(title) ?? (name === 'agent.md'
      ? manual.get('The agent: Aero, Claude Code and Codex')
      : undefined);
    let id = doc?.id;
    if (!doc) {
      id = median(['knowledge', 'write', '--title', title, '--file', path, '--folder', folder]).id;
      console.log(`written  ${title}`);
    } else {
      if (doc.title !== title || normal(median(['knowledge', 'get', doc.id]).body ?? '') !== normal(text)) {
        median(['knowledge', 'edit', doc.id, '--title', title, '--file', path]);
        console.log(`edited   ${title}`);
      } else {
        console.log(`same     ${title}`);
      }
      if (doc.folderId !== folder) {
        median(['knowledge', 'move', doc.id, '--folder', folder]);
        console.log(`moved    ${title} → ${collection}`);
      }
    }
    if (!live.has(id!)) publish.push(id!);
  }
}
if (publish.length) {
  median(['call', 'site.publishArticles', '--data', JSON.stringify({ docIds: publish, published: true })]);
  console.log(`published ${publish.length}`);
}

// Read it all back: every document present once, in its collection, on the help center.
({ documents } = library());
const after = published();
const problems = wanted.flatMap(({ title, folder }) => {
  const matches = documents.filter(doc => doc.title === title && (!doc.source || doc.source === 'manual'));
  if (matches.length !== 1) return [`${title}: ${matches.length} documents`];
  const [doc] = matches;
  return [doc!.folderId !== folder && `${title}: not in its collection`, !after.has(doc!.id) && `${title}: not published`].filter((p): p is string => !!p);
});
if (dry) {
  if (pending) { console.log(`${pending} change(s) pending: run without --check to apply`); process.exit(1); }
  console.log(`ok       ${wanted.length} documents up to date`);
  process.exit(0);
}
if (problems.length) throw new Error(`after the sync:\n${problems.join('\n')}`);
console.log(`ok       ${wanted.length} documents in ${folderOf.size} collections, all published`);
