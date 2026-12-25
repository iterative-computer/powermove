import { basename } from 'node:path';
import { encodeCommit, encodeLoose, hashObject } from '@powermove/registry/git';
import type { ExtensionManifest } from '@powermove/registry/manifest';
import { walkDir } from '@powermove/registry/node';
import { checkRelease } from '@powermove/registry/rules';
import { PERMISSIONS_API_VERSION, scanCapabilities, scanFiles, undeclaredCapabilities, undeclaredCapabilitiesText } from '@powermove/registry/scan';
import { snapshot, type SnapshotInput } from '@powermove/registry/snapshot';
import type { Snapshot } from '@powermove/registry/snapshot';

type Fetch = (input: string | URL | Request, init?: RequestInit) => Promise<Response>;
type Category = 'panels' | 'effects' | 'transitions' | 'themes' | 'layers' | 'commands' | 'tools';
export type BuiltinPlan = { coordinate: string; version: string; treeSha: string; fileCount: number; category: Category; status: 'published' | 'skipped' | 'planned' };
export type ExtensionPlan = BuiltinPlan;
export interface ExtensionListing {
  name: string;
  tagline: string;
  category: Category;
  licence: string;
  visibility?: 'public' | 'unlisted' | 'private';
}
export interface PublishExtensionsOptions {
  fetch: Fetch;
  dirs: string[];
  handle: string;
  token?: string;
  origin: string;
  listing?: ExtensionListing | ((manifest: ExtensionManifest, dir: string) => ExtensionListing);
  notes?: string | ((manifest: ExtensionManifest) => string);
  dryRun?: boolean;
  readDir?: (dir: string) => Promise<SnapshotInput[]>;
}
export interface PublishBuiltinsOptions {
  fetch: Fetch;
  dirs: string[];
  token?: string;
  origin: string;
  appVersion: string;
  notes?: string;
  dryRun?: boolean;
  readDir?: (dir: string) => Promise<SnapshotInput[]>;
}

export function builtinCategory(manifest: ExtensionManifest): Category {
  const first = manifest.contributes?.[0];
  if (first === 'panels' || first === 'effects' || first === 'transitions' || first === 'themes' || first === 'layers') return first;
  if (first === 'commands' || first === 'palette' || first === 'keybindings') return 'commands';
  return 'tools';
}

function textFiles(input: SnapshotInput[]): { path: string; text: string }[] {
  const decoder = new TextDecoder('utf-8', { fatal: true });
  return input.flatMap(file => {
    try { return [{ path: file.path, text: decoder.decode(file.bytes) }]; }
    catch { return []; }
  });
}

/** The release the Store takes, or why not: the rules native admission shares, the secret scan and the declared permissions. */
function checkExtension(input: SnapshotInput[], dir: string): ExtensionManifest {
  const checked = checkRelease(input);
  if (!checked.ok) throw new Error(`${dir}: ${checked.detail}`);
  const files = textFiles(input);
  const findings = scanFiles(input);
  if (findings.blocked.length || findings.waived.length) {
    throw new Error(`${dir}: secret scan found ${[...findings.blocked, ...findings.waived].map(f => `${f.path}:${f.line} (${f.kind})`).join(', ')}`);
  }
  const undeclared = undeclaredCapabilities(files, checked.manifest);
  if (undeclared.length) throw new Error(`${dir}: ${undeclaredCapabilitiesText(undeclared, checked.manifest.apiVersion)}`);
  return checked.manifest;
}

/**
 * A built-in written before manifest permissions (apiVersion 1 and 2, the v1 app's built-ins) as the Store takes it: apiVersion 3, declaring
 * the permissions its code uses. The Store keeps refusing undeclared use; the app granted these built-ins everything, so declaring what
 * they use grants nothing new. Other manifests, and every other file, are left as they are.
 */
export function migrateLegacyBuiltin(input: SnapshotInput[]): SnapshotInput[] {
  const file = input.find(item => item.path === 'manifest.json');
  if (!file) return input;
  let raw: Record<string, unknown>;
  try { raw = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(file.bytes)); }
  catch { return input; }
  if (typeof raw?.apiVersion !== 'number' || raw.apiVersion >= PERMISSIONS_API_VERSION) return input;
  const permissions = [...new Set(scanCapabilities(textFiles(input), PERMISSIONS_API_VERSION).map(finding => finding.capability))];
  const manifest = { ...raw, apiVersion: PERMISSIONS_API_VERSION, ...(permissions.length ? { permissions } : {}) };
  const bytes = new TextEncoder().encode(`${JSON.stringify(manifest, null, 2)}\n`);
  return input.map(item => item === file ? { ...item, bytes } : item);
}

async function api(fetcher: Fetch, url: string, token: string, init: RequestInit = {}): Promise<Response> {
  return fetcher(url, { ...init, headers: { Authorization: `Bearer ${token}`, ...init.headers } });
}

async function responseBody(response: Response): Promise<Record<string, unknown>> {
  try { return await response.json() as Record<string, unknown>; }
  catch { return {}; }
}

function failed(coordinate: string, step: string, response: Response, body: Record<string, unknown>): never {
  throw new Error(`${coordinate}: ${step} failed (${response.status} ${String(body.error ?? response.statusText)}${body.detail ? `: ${body.detail}` : ''})`);
}

async function uploadObjects(fetcher: Fetch, base: string, token: string, coordinate: string, snap: Snapshot, commit: { sha: string; type: 'commit'; body: Uint8Array }, repoId?: string): Promise<void> {
  const objects = [...snap.objects, commit];
  const missingResponse = await api(fetcher, `${base}/v1/objects/missing`, token, {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ shas: objects.map(object => object.sha), ...(repoId ? { repoId } : {}) })
  });
  const missingBody = await responseBody(missingResponse);
  if (!missingResponse.ok) failed(coordinate, 'objects/missing', missingResponse, missingBody);
  const missing = new Set(missingBody.missing as string[]);
  const pending = objects.filter(object => missing.has(object.sha));
  for (let start = 0; start < pending.length; start += 64) {
    const form = new FormData();
    for (const object of pending.slice(start, start + 64)) {
      const loose = await encodeLoose(object.type, object.body);
      form.append(object.sha, new Blob([new Uint8Array(loose)], { type: 'application/x-git-loose-object' }), 'object');
    }
    const response = await api(fetcher, `${base}/v1/objects`, token, { method: 'POST', body: form });
    const body = await responseBody(response);
    if (!response.ok) failed(coordinate, 'objects upload', response, body);
    if (Array.isArray(body.rejected) && body.rejected.length) throw new Error(`${coordinate}: objects upload rejected ${JSON.stringify(body.rejected)}`);
  }
}

export async function publishExtensions(options: PublishExtensionsOptions): Promise<ExtensionPlan[]> {
  const { fetch: fetcher, dirs, dryRun = false, readDir = walkDir } = options;
  if (!dryRun && !options.token) throw new Error('Registry token is required');
  const base = options.origin.replace(/\/+$/, '');
  const plans: BuiltinPlan[] = [];
  for (const dir of dirs) {
    const input = await readDir(dir);
    const manifest = checkExtension(input, dir);
    const coordinate = `${options.handle}/${manifest.id}`;
    const folder = basename(dir);
    if (folder !== manifest.id && folder !== `${manifest.id}@${manifest.version}`)
      throw new Error(`${dir}: manifest id/version ${manifest.id}@${manifest.version} does not match the directory name`);
    const snap = await snapshot(input);
    const listing = typeof options.listing === 'function' ? options.listing(manifest, dir) : options.listing;
    const finalListing = listing ?? { name: manifest.name, tagline: manifest.description ?? manifest.name, category: builtinCategory(manifest), licence: 'MIT' };
    const category = finalListing.category;
    const plan: BuiltinPlan = { coordinate, version: manifest.version, treeSha: snap.treeSha, fileCount: snap.files.length, category, status: 'planned' };
    if (dryRun) { plans.push(plan); continue; }

    const detailResponse = await api(fetcher, `${base}/v1/store/x/${coordinate}`, options.token!);
    let repoId: string | undefined;
    let parent: string | undefined;
    if (detailResponse.ok) {
      const detail = await responseBody(detailResponse);
      repoId = detail.repoId as string;
      const releases = detail.releases as Array<{ version: string; treeSha: string; commitSha: string }>;
      const currentVersion = releases.find(release => release.version === manifest.version);
      if (currentVersion) {
        if (currentVersion.treeSha !== snap.treeSha) throw new Error(`${coordinate}@${manifest.version}: bump the version in manifest.json`);
        plans.push({ ...plan, status: 'skipped' });
        continue;
      }
      parent = releases[0]?.commitSha;
      if (!parent) throw new Error(`${coordinate}: existing repo has no release to use as parent`);
    } else if (detailResponse.status !== 404) failed(coordinate, 'repo lookup', detailResponse, await responseBody(detailResponse));

    const identity = { name: options.handle, email: `${options.handle}@users.trypowermove.com`, time: Math.floor(Date.now() / 1000), tz: '+0000' };
    const commitBody = encodeCommit({ tree: snap.treeSha, parents: parent ? [parent] : [], author: identity, committer: identity, message: `Publish ${coordinate}@${manifest.version}` });
    const commit = { sha: await hashObject('commit', commitBody), type: 'commit' as const, body: commitBody };
    await uploadObjects(fetcher, base, options.token!, coordinate, snap, commit, repoId);
    const response = await api(fetcher, `${base}/v1/repos/${coordinate}/releases`, options.token!, {
      method: 'PUT', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ version: manifest.version, commitSha: commit.sha,
        notes: typeof options.notes === 'function' ? options.notes(manifest) : options.notes,
        listing: { name: finalListing.name, tagline: finalListing.tagline, category, licence: finalListing.licence },
        visibility: finalListing.visibility ?? 'public', waivers: [] })
    });
    if (!response.ok) {
      const body = await responseBody(response);
      if (body.error === 'version_exists') throw new Error(`${coordinate}@${manifest.version}: bump the version in manifest.json`);
      failed(coordinate, 'release publish', response, body);
    }
    plans.push({ ...plan, status: 'published' });
  }
  return plans;
}

export function publishBuiltins(options: PublishBuiltinsOptions): Promise<BuiltinPlan[]> {
  const readDir = options.readDir ?? walkDir;
  return publishExtensions({
    ...options,
    readDir: async (dir) => migrateLegacyBuiltin(await readDir(dir)),
    handle: 'powermove',
    notes: options.notes ?? `Powermove ${options.appVersion}`,
    listing: (manifest) => ({
      name: manifest.name,
      tagline: manifest.description ?? manifest.name,
      category: builtinCategory(manifest),
      licence: 'AGPL-3.0-or-later',
    }),
  });
}
