import RULES from './store-rules.json';
import { parseManifest, type ExtensionManifest } from './manifest';

/** What a Store release must meet for the native app to admit it (store-rules.json, which native admission reads too). */
export const STORE_RULES = RULES;

export type ReleaseCheck =
  | { ok: true; manifest: ExtensionManifest }
  | { ok: false; error: 'manifest_invalid' | 'tree_invalid'; detail: string };

const encoder = new TextEncoder();
const NUMBER = /-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/y;
const control = /[\u0000-\u001f\u007f-\u009f]/;
const loneSurrogate = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/;

/**
 * A path native admission takes: within its byte limit and `treeDepth` folders, no forbidden or control character, no
 * empty or dot segment, and no `node_modules` folder in any ASCII case (History never records one, so checkout never
 * writes one: pm-ext-history `ignored`).
 */
export function admissiblePath(path: string): boolean {
  const segments = path.split('/');
  return encoder.encode(path).length <= RULES.pathBytes && segments.length - 1 <= RULES.treeDepth &&
    ![...RULES.pathForbiddenChars].some((char) => path.includes(char)) && !control.test(path) &&
    segments.every((segment) => segment && !segment.startsWith('.') && segment.replace(/[A-Z]/g, (c) => c.toLowerCase()) !== 'node_modules');
}

/** Two spellings the Mac's filesystem takes for one file or folder (`Lib/a.ts` and `lib/b.ts`), as pm-ext-history `case_clashes` finds them. */
function caseClash(paths: string[]): string | null {
  const seen = new Map<string, string>();
  for (const path of paths) {
    for (let end = path.indexOf('/'); ; end = path.indexOf('/', end + 1)) {
      const spelled = end < 0 ? path : path.slice(0, end);
      const other = seen.get(spelled.toLowerCase());
      if (other === undefined) seen.set(spelled.toLowerCase(), spelled);
      else if (other !== spelled) return `"${other}" and "${spelled}"`;
      if (end < 0) break;
    }
  }
  return null;
}

/**
 * What JSON.parse accepts but the native reader refuses, in text JSON.parse already took: a key twice in one object,
 * nesting deeper than `RULES.jsonDepth`, a number past the finite range (`1e400`), or an `apiVersion` not written as
 * an integer (`3.0`: the native reader takes it as an unsigned integer).
 */
function jsonShapeProblem(text: string): string | null {
  const objects: (Set<string> | null)[] = [];
  let key = false, topKey = '';
  for (let i = 0; i < text.length; i++) {
    const char = text[i]!;
    if (char === '"') {
      let end = i + 1;
      while (text[end] !== '"') end += text[end] === '\\' ? 2 : 1;
      const keys = objects.at(-1);
      if (key && keys) {
        const name = JSON.parse(text.slice(i, end + 1)) as string;
        if (keys.has(name)) return `"${name}" appears twice`;
        keys.add(name);
        if (objects.length === 1) topKey = name;
        key = false;
      }
      i = end;
    } else if (char === '-' || (char >= '0' && char <= '9')) {
      NUMBER.lastIndex = i;
      const number = NUMBER.exec(text)![0];
      if (!Number.isFinite(Number(number))) return `${number} is out of range`;
      if (objects.length === 1 && topKey === 'apiVersion' && !/^\d+$/.test(number)) return '"apiVersion" must be written as a whole number';
      i += number.length - 1;
    } else if (char === '{' || char === '[') {
      objects.push(char === '{' ? new Set() : null);
      if (objects.length > RULES.jsonDepth) return 'it is nested too deeply';
      key = char === '{';
    } else if (char === '}' || char === ']') {
      objects.pop();
    } else if (char === ',') {
      key = objects.at(-1) instanceof Set;
    }
  }
  return null;
}

function wellFormed(value: unknown): boolean {
  if (typeof value === 'string') return !loneSurrogate.test(value);
  if (Array.isArray(value)) return value.every(wellFormed);
  if (value && typeof value === 'object') return Object.entries(value).every(([key, item]) => wellFormed(key) && wellFormed(item));
  return true;
}

/**
 * A release's files held to the rules native admission applies (and the entry its compiler loads): every path, the
 * manifest's bytes, JSON and fields, the declared icon and permission reason, and the entry file. The manifest it
 * returns is `parseManifest`'s.
 */
export function checkRelease(files: { path: string; bytes: Uint8Array }[]): ReleaseCheck {
  const tree = (detail: string) => ({ ok: false, error: 'tree_invalid', detail }) as const;
  const invalid = (detail: string) => ({ ok: false, error: 'manifest_invalid', detail }) as const;
  const bad = files.find((file) => !admissiblePath(file.path));
  if (bad) return tree(`"${bad.path}" is not a path the app takes (no ${JSON.stringify(RULES.pathForbiddenChars.replace('\0', ''))} or control characters, node_modules or more than ${RULES.treeDepth} folders deep)`);
  const clash = caseClash(files.map((file) => file.path));
  if (clash) return tree(`${clash} differ only in case, which the Mac takes for one name`);
  const bytes = files.find((file) => file.path === 'manifest.json')?.bytes;
  if (!bytes) return invalid('manifest.json is missing');
  if (bytes.length > RULES.manifestBytes) return invalid(`manifest.json is over ${RULES.manifestBytes} bytes`);
  if (bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) return invalid('manifest.json starts with a byte order mark');
  let raw: unknown, text: string;
  try {
    text = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(bytes);
    raw = JSON.parse(text);
  } catch {
    return invalid('manifest.json is invalid JSON or UTF-8');
  }
  const shape = jsonShapeProblem(text);
  if (shape) return invalid(`manifest.json can't be read: ${shape}`);
  if (!wellFormed(raw)) return invalid('manifest.json has a broken Unicode escape');
  const parsed = parseManifest(raw);
  if (!parsed.ok) return invalid(parsed.error);
  const { icon, reason } = raw as { icon?: unknown; reason?: unknown };
  if (icon !== undefined && icon !== null && (typeof icon !== 'string' || !admissiblePath(icon) || !files.some((file) => file.path === icon)))
    return invalid('"icon" must name a file in the release');
  if (reason !== undefined && reason !== null && (typeof reason !== 'string' || [...reason].length > RULES.permissionReasonChars || control.test(reason)))
    return invalid(`"reason" must be text of at most ${RULES.permissionReasonChars} characters`);
  const entry = parsed.manifest.entry ?? RULES.defaultEntry;
  if (!files.some((file) => file.path === entry)) return invalid(`the entry file ${entry} is missing`);
  return parsed;
}
