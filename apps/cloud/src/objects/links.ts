/* What a git object names, read once when it arrives (`object_links`), so a push is checked in the database however many
   files it has. Nothing here trusts the object: a name that could trick a Mac is refused, and what a file says it needs
   is only ever something to look for. */
import { isSha1Hex, isSha256Hex, parseCommit, parseTree, type GitObjectType } from '@powermove/registry/git';
import { ExtensionCloudId, LINE_IDENTITY } from '@powermove/registry/wire';

/** An entry of `extensions.lock`: the version of an extension a project was saved with. */
export interface LockEntry { id: string; extensionId: string; tree: string; held: { base: string | null } | null }
/** What only some objects say. */
export interface ObjectFacts {
  /** A commit in the form a library's line takes (`LINE_IDENTITY`). */
  line?: true;
  /** A folder's own `extensions.lock` and `manifest.json`. */
  lock?: string;
  manifest?: string;
  /** A project's `fonts.lock`. */
  fonts?: string;
  /** An `extensions.lock`: its entries, Store extensions left out. Null when it can't be read. */
  extensions?: LockEntry[] | null;
  /** An extension's `manifest.json`. */
  extension?: { id: string; dependsOn: string[] };
  /** An asset's record: what it is called, its proxy, and the length of its originals, which are all else it names.
      `whole`: nothing smaller stands in for it, so it goes as it is also where only proxies do. */
  asset?: { name: string; proxy: string | null; length: number; whole?: true };
  /** All this file names are originals: the versions of them a project uses. */
  originals?: true;
}
export interface Links { tree: string | null; parents: string[]; folders: string[]; files: string[]; media: string[]; facts: ObjectFacts | null }

/** A tree entry or file name a Mac can't write as it is, or that would mean something else there. */
export class UnsafeName extends Error {}

/** Characters a Mac's older filesystem leaves out of names, so `.g<200c>it` is `.git` there. */
const INVISIBLE = /[\u200c-\u200f\u202a-\u202e\u206a-\u206f\ufeff]/g;
/** One spelling for all names a Mac takes for one file: case and composition don't matter to it. */
const folded = (name: string) => name.normalize('NFD').toUpperCase().toLowerCase().normalize('NFD');

function checkName(name: string): void {
  const plain = folded(name.replace(INVISIBLE, ''));
  if (plain === '.' || plain === '..' || /[\0-\x1f\x7f/\\]/.test(name) || new TextEncoder().encode(name).length > 255
    // The names no extension's history holds (`ignored` in ext-history), and the short name Windows gives `.git`.
    || ['.git', 'git~1', 'node_modules', '.ds_store'].includes(plain)) throw new UnsafeName(name);
}

/** JSON past this size is not read: it is data, never one of the small files that name others. */
const JSON_BYTES = 8 * 1024 * 1024;
const none = (): Links => ({ tree: null, parents: [], folders: [], files: [], media: [], facts: null });

export function linksOf(type: GitObjectType, body: Uint8Array): Links | null {
  if (type === 'commit') {
    const { tree, parents, author, committer } = parseCommit(body);
    const neutral = [author, committer].every((who) => who.name === LINE_IDENTITY.name && who.email === LINE_IDENTITY.email && who.time === LINE_IDENTITY.time && who.tz === LINE_IDENTITY.tz);
    return { ...none(), tree, parents: [...new Set(parents)], facts: neutral ? { line: true } : null };
  }
  if (type === 'tree') {
    const entries = parseTree(body, { executables: true }), seen = new Set<string>();
    for (const { name } of entries) {
      checkName(name);
      const one = folded(name);
      if (seen.has(one)) throw new UnsafeName(name);
      seen.add(one);
    }
    const file = (name: string) => entries.find((entry) => entry.name === name && entry.mode !== '40000')?.sha;
    const facts: ObjectFacts = { lock: file('extensions.lock'), manifest: file('manifest.json'), fonts: file('fonts.lock') };
    const named = (folder: boolean) => [...new Set(entries.filter((entry) => (entry.mode === '40000') === folder).map((entry) => entry.sha))];
    return { ...none(), folders: named(true), files: named(false), facts: facts.lock || facts.manifest || facts.fonts ? facts : null };
  }
  return linksOfJson(body);
}

/** What a JSON file names, by what kind of file it says it is; null for any other. */
function linksOfJson(body: Uint8Array): Links | null {
  if (body[0] !== 0x7b || body.length > JSON_BYTES) return null;
  let json: Record<string, unknown>;
  try { json = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(body)) as Record<string, unknown>; } catch { return null; }
  if (isRecord(json.extensions)) return { ...none(), facts: { extensions: lockEntries(json.extensions) } };
  if (typeof json.id === 'string' && typeof json.apiVersion === 'number') {
    const dependsOn = Array.isArray(json.dependsOn) ? json.dependsOn.filter((id): id is string => typeof id === 'string').slice(0, 64) : [];
    return { ...none(), facts: { extension: { id: json.id, dependsOn } } };
  }
  // Layers, compositions and settings name assets by id. Extensions keep data of their own in them, which may well
  // hold a hash that is no file of ours.
  if (!isRecord(json.fonts) && (typeof json.kind !== 'string' || ['project', 'comp', 'layer'].includes(json.kind))) return null;
  const media = new Set<string>();
  const { proxy, ...rest } = json;
  collect(rest, media);
  const facts: ObjectFacts | null = json.kind === 'asset' ? { asset: { name: nameOf(json), proxy: proxyOf(proxy, media), length: lengthOf(json.media), ...(goesWhole(json, media) && { whole: true }) } } : json.kind === 'mediaVersions' ? { originals: true } : null;
  collect({ proxy }, media);
  return media.size ? { ...none(), media: [...media], facts } : null;
}

const isRecord = (value: unknown): value is Record<string, unknown> => typeof value === 'object' && value !== null && !Array.isArray(value);

const nameOf = ({ value }: Record<string, unknown>) => isRecord(value) && typeof value.name === 'string' ? value.name.slice(0, 300) : '';
/** The file beside the original, unless the asset names it as the original too. */
const proxyOf = (proxy: unknown, originals: Set<string>) => isRecord(proxy) && typeof proxy.sha256 === 'string' && isSha256Hex(proxy.sha256) && !originals.has(proxy.sha256) ? proxy.sha256 : null;
/** Whether an asset without a proxy is one that has none: it isn't video, or is one file that
    names itself as its own, being as small. */
const goesWhole = ({ value, proxy }: Record<string, unknown>, originals: Set<string>) => isRecord(proxy)
  ? typeof proxy.sha256 === 'string' && originals.size === 1 && originals.has(proxy.sha256)
  : isRecord(value) && typeof value.kind === 'string' && value.kind !== 'video';
/** Of one file, or of a sequence's frames together. */
function lengthOf(media: unknown): number {
  if (!isRecord(media)) return 0;
  const files = isRecord(media.sequence) && Array.isArray(media.sequence.frames) ? media.sequence.frames : [media];
  return files.reduce((sum: number, file: unknown) => sum + (isRecord(file) && typeof file.length === 'number' && file.length > 0 ? file.length : 0), 0);
}

/** Every `"sha256": "<hash>"`: a file's, a comment's, each frame's of a sequence. Not what an extension keeps with an
    asset (`ext`), which may be no file of ours. */
function collect(value: unknown, into: Set<string>): void {
  const waiting = [value];
  while (waiting.length) {
    const next = waiting.pop();
    if (Array.isArray(next)) { for (const item of next) if (typeof item === 'object') waiting.push(item); continue; }
    if (!isRecord(next)) continue;
    for (const [key, item] of Object.entries(next)) {
      if (key === 'sha256' && typeof item === 'string' && isSha256Hex(item)) into.add(item);
      else if (key !== 'ext') waiting.push(item);
    }
  }
}

function lockEntries(extensions: Record<string, unknown>): LockEntry[] | null {
  const entries: LockEntry[] = [];
  for (const [id, entry] of Object.entries(extensions)) {
    if (id.startsWith('store:')) continue;
    if (!ExtensionCloudId.safeParse(id).success || !isRecord(entry) || typeof entry.id !== 'string' || typeof entry.tree !== 'string' || !isSha1Hex(entry.tree)) return null;
    const base = isRecord(entry.held) ? entry.held.base ?? null : null;
    if (base !== null && (typeof base !== 'string' || !isSha1Hex(base))) return null;
    entries.push({ id, extensionId: entry.id, tree: entry.tree, held: entry.held ? { base } : null });
  }
  return entries;
}

