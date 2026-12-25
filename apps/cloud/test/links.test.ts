/* The files of a project as the app writes them: `an_asset_says_what_its_bytes_are` (engine/crates/pm-model/tests/
   shared_tree.rs) checks that the app still writes exactly this tree. */
import { expect, test } from 'bun:test';
import { encodeTree, type TreeEntry } from '@powermove/registry/git';
import tree from '../../../engine/crates/pm-model/tests/fixtures/shared_tree.json';
import { linksOf } from '../src/objects/links';

const files = tree as Record<string, string>;
const read = (path: string) => linksOf('blob', new TextEncoder().encode(files[path]));
const hash = (digit: string) => digit.repeat(64);

test('every file of a project names the media the app gave it, and nothing else', () => {
  const named = Object.fromEntries(Object.keys(files).map((path) => [path, read(path)]).filter(([, links]) => links));
  const none = { tree: null, parents: [], folders: [], files: [] };
  expect(named).toEqual({
    'assets/+a%2fb.json': { ...none, media: [hash('2')], facts: { asset: { name: 'b.png', proxy: null, length: 3, whole: true } } },
    // A sequence with a missing frame, and its proxy.
    'assets/z.json': { ...none, media: [hash('b'), hash('a'), hash('d')], facts: { asset: { name: 'z.mov', proxy: hash('d'), length: 15 } } },
    'comments/c2.json': { ...none, media: [hash('c')], facts: null },
    'media-versions.json': { ...none, media: [hash('2')], facts: { originals: true } },
  });
});

test('only an asset that is one file is its own proxy', () => {
  const [one, two] = ['1', '2'].map((digit) => ({ sha256: hash(digit), length: 9 })), record = (media: object, more: object = {}) =>
    linksOf('blob', new TextEncoder().encode(JSON.stringify({ kind: 'asset', id: 'a', media, proxy: one, value: { name: 'a.mov', kind: 'video', ...more } })))!.facts!.asset!.whole;
  expect([record(one!), record(two!), record({ sequence: { frames: [one, two] } }), record(one!, { poster: two })]).toEqual([true, undefined, undefined, undefined]);
});

test('the app gives every file a name the server takes', () => {
  const folders = new Map<string, Set<string>>();
  for (const path of Object.keys(files)) path.split('/').forEach((name, i, all) => {
    const folder = all.slice(0, i).join('/');
    folders.set(folder, (folders.get(folder) ?? new Set()).add(`${i < all.length - 1 ? 'd' : 'f'}${name}`));
  });
  for (const names of folders.values()) {
    const entries = [...names].map((name): TreeEntry => ({ mode: name[0] === 'd' ? '40000' : '100644', name: name.slice(1), sha: '1'.repeat(40) }));
    expect(linksOf('tree', encodeTree(entries))).not.toBeNull();
  }
});
