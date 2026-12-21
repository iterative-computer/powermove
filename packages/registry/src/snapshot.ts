import { encodeTree, hashObject, type GitObjectType, type TreeEntry } from './git/objects';
import { REGISTRY_LIMITS, type RegistryLimits } from './limits';

export interface SnapshotInput { path: string; bytes: Uint8Array }
export interface SnapshotFile { path: string; sha: string; size: number }
export interface SnapshotObject { sha: string; type: GitObjectType; body: Uint8Array }
export interface Snapshot { treeSha: string; files: SnapshotFile[]; objects: SnapshotObject[]; totalBytes: number }
export type SnapshotErrorCode = 'bad_path' | 'path_too_long' | 'duplicate_path' | 'case_collision' |
  'file_dir_collision' | 'too_many_files' | 'file_too_large' | 'tree_too_large' | 'empty_tree' | 'symlink' | 'not_regular';

export class SnapshotError extends Error {
  constructor(public readonly code: SnapshotErrorCode, public readonly path?: string) {
    super(path ? `${code}: ${path}` : code);
    this.name = 'SnapshotError';
  }
}

const encoder = new TextEncoder();

/** Left out of every tree: dot entries and `node_modules` in any ASCII case, as History leaves them out (pm-ext-history `ignored`). */
export function isExcludedPath(path: string): boolean {
  return path.split('/').some((segment) => segment.startsWith('.') || segment.replace(/[A-Z]/g, (c) => c.toLowerCase()) === 'node_modules');
}

export function normalizePath(path: string): string {
  if (typeof path !== 'string' || !path || path.startsWith('/') || path.includes('\\') || path.includes('\0')) {
    throw new SnapshotError('bad_path', path);
  }
  const normal = path.normalize('NFC');
  if (normal.split('/').some((segment) => !segment || segment === '.' || segment === '..')) {
    throw new SnapshotError('bad_path', path);
  }
  return normal;
}

function comparePaths(a: string, b: string): number {
  const x = encoder.encode(a);
  const y = encoder.encode(b);
  for (let i = 0; i < Math.min(x.length, y.length); i++) {
    if (x[i] !== y[i]) return x[i]! - y[i]!;
  }
  return x.length - y.length;
}

interface TreeNode { files: Map<string, string>; dirs: Map<string, TreeNode> }
function node(): TreeNode { return { files: new Map(), dirs: new Map() }; }

/** How a ustar header holds the path, a name of up to 100 bytes after a prefix of up to 155 split at a `/`; null when it can't. Release tars are ustar, so a snapshot takes only paths one can hold. */
export function ustarParts(path: string): { name: string; prefix: string } | null {
  if (encoder.encode(path).length <= 100) return { name: path, prefix: '' };
  for (let at = path.lastIndexOf('/'); at > 0; at = path.lastIndexOf('/', at - 1)) {
    const prefix = path.slice(0, at), name = path.slice(at + 1);
    if (encoder.encode(prefix).length <= 155 && encoder.encode(name).length <= 100) return { name, prefix };
  }
  return null;
}

export async function snapshot(inputs: SnapshotInput[], limits: RegistryLimits = REGISTRY_LIMITS): Promise<Snapshot> {
  const selected: SnapshotInput[] = [];
  const exact = new Set<string>();
  const folded = new Map<string, string>();
  for (const input of inputs) {
    const path = normalizePath(input.path);
    if (isExcludedPath(path)) continue;
    if (encoder.encode(path).length > limits.pathChars || !ustarParts(path)) throw new SnapshotError('path_too_long', path);
    if (exact.has(path)) throw new SnapshotError('duplicate_path', path);
    const other = folded.get(path.toLowerCase());
    if (other !== undefined) throw new SnapshotError('case_collision', path);
    exact.add(path);
    folded.set(path.toLowerCase(), path);
    selected.push({ path, bytes: input.bytes });
  }
  if (!selected.length) throw new SnapshotError('empty_tree');
  if (selected.length > limits.files) throw new SnapshotError('too_many_files');
  selected.sort((a, b) => comparePaths(a.path, b.path));
  const files: SnapshotFile[] = [];
  const objects: SnapshotObject[] = [];
  const objectShas = new Set<string>();
  let totalBytes = 0;
  for (const input of selected) {
    if (input.bytes.length > limits.fileBytes) throw new SnapshotError('file_too_large', input.path);
    totalBytes += input.bytes.length;
    if (totalBytes > limits.treeBytes) throw new SnapshotError('tree_too_large', input.path);
    const sha = await hashObject('blob', input.bytes);
    files.push({ path: input.path, sha, size: input.bytes.length });
    if (!objectShas.has(sha)) { objects.push({ sha, type: 'blob', body: input.bytes }); objectShas.add(sha); }
  }
  const { treeSha, trees } = await treesOf(files);
  objects.push(...trees);
  return { treeSha, files, objects, totalBytes };
}

/**
 * The tree objects that hold `files` (paths in byte order with their blob shas), each once, a folder before the
 * folder that holds it and the root last: a release's whole tree, from the file inventory alone.
 */
export async function treesOf(files: { path: string; sha: string }[]): Promise<{ treeSha: string; trees: SnapshotObject[] }> {
  const root = node();
  for (const file of files) {
    const segments = file.path.split('/');
    let cursor = root;
    for (const segment of segments.slice(0, -1)) {
      if (cursor.files.has(segment)) throw new SnapshotError('file_dir_collision', file.path);
      let child = cursor.dirs.get(segment);
      if (!child) { child = node(); cursor.dirs.set(segment, child); }
      cursor = child;
    }
    const name = segments[segments.length - 1]!;
    if (cursor.dirs.has(name)) throw new SnapshotError('file_dir_collision', file.path);
    cursor.files.set(name, file.sha);
  }
  const trees: SnapshotObject[] = [], seen = new Set<string>();
  async function writeTree(tree: TreeNode): Promise<string> {
    const entries: TreeEntry[] = [];
    for (const [name, sha] of tree.files) entries.push({ mode: '100644', name, sha });
    for (const [name, child] of tree.dirs) entries.push({ mode: '40000', name, sha: await writeTree(child) });
    const body = encodeTree(entries);
    const sha = await hashObject('tree', body);
    if (!seen.has(sha)) { trees.push({ sha, type: 'tree', body }); seen.add(sha); }
    return sha;
  }
  return { treeSha: await writeTree(root), trees };
}
