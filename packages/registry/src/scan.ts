import type { ExtensionPermission } from './manifest';
import v3Permissions from './v3-permissions.json';
import v4Permissions from './v4-permissions.json';

export type ScanKind = 'openai_key' | 'anthropic_key' | 'aws_access_key' | 'github_token' | 'gitlab_token' | 'slack_token' | 'stripe_key' | 'google_api_key' | 'jwt' | 'pem_private_key' | 'high_entropy';
export interface ScanFinding { path: string; line: number; kind: ScanKind; hard: boolean; waived?: string }
export interface ScanResult { blocked: ScanFinding[]; waived: ScanFinding[] }
/** `assets` names no code: it is declared, never found. */
export type ScannedPermission = Exclude<ExtensionPermission, 'assets'>;
export interface CapabilityFinding { path: string; line: number; capability: ScannedPermission }
export const WAIVER_COMMENT = /powermove-secret-ok:\s*(.{3,200})/;
const textFile = /(?:\.(?:ts|tsx|js|mjs|svelte|json|md|txt|css|html|frag|vert|glsl|wgsl|yml|yaml|toml)|(?:^|\/)\.env[^/]*)$/i;
const hardPatterns: [ScanKind, RegExp][] = [
  ['anthropic_key', /\bsk-ant-[A-Za-z0-9_-]{16,}\b/g],
  ['stripe_key', /\b(?:sk_live_|rk_live_)[A-Za-z0-9]{16,}\b/g],
  ['openai_key', /\bsk-(?!ant-|live_)[A-Za-z0-9_-]{16,}\b/g],
  ['aws_access_key', /\bAKIA[0-9A-Z]{16}\b/g],
  ['github_token', /\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b/g],
  ['gitlab_token', /\bglpat-[A-Za-z0-9_-]{16,}\b/g],
  ['slack_token', /\bxox[abpr]-[A-Za-z0-9-]{16,}\b/g],
  ['google_api_key', /\bAIza[0-9A-Za-z_-]{35}\b/g],
  ['jwt', /\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b/g],
  ['pem_private_key', /-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----/g]
];
function entropy(s: string): number {
  const counts = new Map<string, number>();
  for (const c of s) counts.set(c, (counts.get(c) ?? 0) + 1);
  let bits = 0;
  for (const count of counts.values()) { const p = count / s.length; bits -= p * Math.log2(p); }
  return bits;
}
function waiver(lines: string[], index: number): string | undefined {
  for (const line of [lines[index], lines[index - 1]]) {
    if (!line) continue;
    const comment = line.indexOf('//');
    if (comment < 0) continue;
    const match = WAIVER_COMMENT.exec(line.slice(comment));
    if (match && match[1]?.trim().length && match[1].trim().length >= 3) return match[1].trim();
  }
  return undefined;
}
export function scanText(path: string, text: string): ScanFinding[] {
  if (!textFile.test(path) || text.slice(0, 8192).includes('\0')) return [];
  const lines = text.split(/\r?\n/);
  const findings: ScanFinding[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i] ?? '';
    for (const [kind, pattern] of hardPatterns) {
      pattern.lastIndex = 0;
      if (pattern.test(line)) findings.push({ path, line: i + 1, kind, hard: true });
    }
    const quoted = /(["'`])([^"'`\r\n]*?)\1/g;
    for (const match of line.matchAll(quoted)) {
      const value = match[2] ?? '';
      if (value.length < 32 || /\s/.test(value) || !/[A-Za-z]/.test(value) || !/\d/.test(value)) continue;
      if (/^(?:https?:\/\/|data:image\/|\.?\.?\/)/i.test(value) || value.includes('/') || value.includes('\\') || /^#[0-9a-f]+$/i.test(value)) continue;
      // Credentials are single tokens. Punctuation from CSS, code or prose
      // (`;`, `:`, brackets, commas) means this is not one.
      if (/[;:(),{}<>]/.test(value)) continue;
      if (hardPatterns.some(([, p]) => { p.lastIndex = 0; return p.test(value); })) continue;
      if (entropy(value) <= 4.5) continue;
      const reason = waiver(lines, i);
      findings.push(reason ? { path, line: i + 1, kind: 'high_entropy', hard: false, waived: reason } : { path, line: i + 1, kind: 'high_entropy', hard: false });
    }
  }
  return findings;
}
export function scanFiles(files: { path: string; text: string }[]): ScanResult {
  const blocked: ScanFinding[] = [], waived: ScanFinding[] = [];
  for (const file of files) for (const finding of scanText(file.path, file.text)) (finding.waived ? waived : blocked).push(finding);
  return { blocked, waived };
}
const sourceFile = /\.(?:[cm]?[jt]sx?|svelte|html?)$/i;
const gatedPermissions = ['network', 'clipboard', 'project:write', 'full-access'] as const;
/** apiVersion 4 members by the permission their confined runtime checks: `host.edit` is `ctx.host.edit`. */
const v4Members = new Map<string, ScannedPermission>(gatedPermissions.flatMap((permission) => v4Permissions[permission].map((member): [string, ScannedPermission] => [member, permission])));
/** apiVersion 3 members: the methods the native runtime gates and the aliases its API routes to them. */
const v3Members = new Map<string, ScannedPermission>([
  ...Object.entries(v3Permissions.methods).flatMap(([permission, methods]) => methods.filter((method) => method.includes('.')).map((method): [string, ScannedPermission] => [method, permission as ScannedPermission])),
  ...Object.entries(v3Permissions.aliases).map(([alias, method]): [string, ScannedPermission] => [alias, Object.entries(v3Permissions.methods).find(([, methods]) => methods.includes(method))![0] as ScannedPermission])
]);
/** The web's own network and clipboard, in any apiVersion: the global names and their members. */
const webGlobals = new Map<string, ScannedPermission>([['fetch', 'network'], ['XMLHttpRequest', 'network'], ['WebSocket', 'network'], ['EventSource', 'network']]);
const webMembers = new Map<string, ScannedPermission>([
  ['navigator.sendBeacon', 'network'],
  ['navigator.clipboard', 'clipboard'],
  ...['globalThis', 'window', 'self'].flatMap((root) => [...webGlobals].map(([name, permission]): [string, ScannedPermission] => [`${root}.${name}`, permission]))
]);

interface Token { kind: 'name' | 'string' | 'number' | 'punct'; text: string; line: number }
const nameStart = /[\p{ID_Start}$_]/u, namePart = /[\p{ID_Continue}$\u200c\u200d]/u;
const operatorChars = '=<>!+-*%&|^~?';
/** After these words a `/` starts a regular expression, not a division. */
const beforeRegex = new Set(['return', 'typeof', 'instanceof', 'in', 'of', 'new', 'delete', 'void', 'throw', 'case', 'do', 'else', 'yield', 'await']);

/** The file's code with everything else blanked, so lines keep their numbers: Svelte and HTML carry code in `<script>` elements, and Svelte markup in `{…}` expressions. */
function codeOf(path: string, text: string): string {
  if (!/\.(?:svelte|html?)$/i.test(path)) return text;
  const blank = (part: string) => part.replace(/[^\n]/g, ' ');
  const markup = (part: string) => {
    if (!/\.svelte$/i.test(path)) return blank(part);
    let out = '', depth = 0;
    for (const char of part.replace(/<style\b[\s\S]*?<\/style\s*>/gi, blank)) {
      if (char === '}' && depth > 0) depth--;
      out += depth > 0 || char === '\n' ? char : ' ';
      if (char === '{') depth++;
    }
    return out;
  };
  let out = '', last = 0;
  for (const match of text.matchAll(/(<script\b[^>]*>)([\s\S]*?)<\/script\s*>/gi)) {
    const start = match.index + match[1]!.length;
    out += markup(text.slice(last, start)) + match[2];
    last = start + match[2]!.length;
  }
  return out + markup(text.slice(last));
}

/** JavaScript and TypeScript tokens, without comments, string contents (a string is one token), regular expressions or template text. */
function tokenize(code: string): Token[] {
  const tokens: Token[] = [];
  const templates: number[] = [];
  let i = 0, line = 1, braces = 0;
  const push = (kind: Token['kind'], text: string, at: number) => tokens.push({ kind, text, line: at });
  const regexAllowed = () => {
    const prev = tokens.at(-1);
    if (!prev) return true;
    if (prev.kind === 'name') return beforeRegex.has(prev.text);
    if (prev.kind !== 'punct') return false;
    return ![')', ']', '}', '<'].includes(prev.text);
  };
  /** Template text from `i` to its end or its next `${`; one string token when the template is plain text. */
  const template = (plain: boolean) => {
    const at = line;
    let text = '';
    while (i < code.length) {
      const char = code[i]!;
      if (char === '\\') { text += code[i + 1] ?? ''; if (code[i + 1] === '\n') line++; i += 2; continue; }
      if (char === '`') { i++; push(plain ? 'string' : 'punct', plain ? text : '`', at); return; }
      if (char === '$' && code[i + 1] === '{') { i += 2; templates.push(braces); push('punct', '`', at); return; }
      if (char === '\n') line++;
      text += char;
      i++;
    }
  };
  while (i < code.length) {
    const char = code[i]!, next = code[i + 1];
    if (char === '\n') { line++; i++; continue; }
    if (/\s/.test(char)) { i++; continue; }
    if (char === '/' && next === '/') { while (i < code.length && code[i] !== '\n') i++; continue; }
    if (char === '/' && next === '*') {
      const close = code.indexOf('*/', i + 2), stop = close < 0 ? code.length : close + 2;
      for (; i < stop; i++) if (code[i] === '\n') line++;
      continue;
    }
    if (char === '"' || char === "'") {
      let text = '', j = i + 1;
      for (; j < code.length && code[j] !== char && code[j] !== '\n'; j++) {
        if (code[j] === '\\') { j++; if (code[j] === '\n') line++; }
        text += code[j] ?? '';
      }
      push('string', text, line);
      i = j + 1;
      continue;
    }
    if (char === '`') { i++; template(true); continue; }
    if (char === '}' && templates.length && templates.at(-1) === braces) { templates.pop(); i++; template(false); continue; }
    if (char === '/' && regexAllowed()) {
      let j = i + 1, inClass = false;
      for (; j < code.length && code[j] !== '\n'; j++) {
        if (code[j] === '\\') { j++; continue; }
        if (code[j] === '[') inClass = true;
        else if (code[j] === ']') inClass = false;
        else if (code[j] === '/' && !inClass) break;
      }
      // A `/` with no closing one on its line is a division after all.
      if (code[j] === '/') {
        i = j + 1;
        while (i < code.length && namePart.test(code[i]!)) i++;
        push('punct', '/re/', line);
        continue;
      }
    }
    if (nameStart.test(char) || char === '\\') {
      let j = i + 1;
      while (j < code.length && namePart.test(code[j]!)) j++;
      push('name', code.slice(i, j), line);
      i = j;
      continue;
    }
    if (/[0-9]/.test(char) || (char === '.' && /[0-9]/.test(next ?? ''))) {
      let j = i + 1;
      while (j < code.length && /[\w.]/.test(code[j]!)) j++;
      push('number', code.slice(i, j), line);
      i = j;
      continue;
    }
    if (char === '?' && next === '.' && !/[0-9]/.test(code[i + 2] ?? '')) { push('punct', '?.', line); i += 2; continue; }
    if (char === '.' && next === '.' && code[i + 2] === '.') { push('punct', '...', line); i += 3; continue; }
    if (operatorChars.includes(char)) {
      let j = i + 1;
      while (j < code.length && operatorChars.includes(code[j]!) && !(code[j] === '?' && code[j + 1] === '.')) j++;
      push('punct', code.slice(i, j), line);
      i = j;
      continue;
    }
    if (char === '{') braces++;
    if (char === '}') braces--;
    push('punct', char, line);
    i++;
  }
  return tokens;
}

/**
 * Member uses of a tokenized file, as `object.member` pairs with their lines: `ctx.host.edit`, `ctx?.host?.edit`, `ctx['host']['edit']` and a
 * chain split over lines all use `host.edit`. A name bound to a namespace stands for it (`const h = ctx.host` or `const { host: h } = ctx`,
 * then `h.edit`), and destructuring a member uses it (`const { edit } = ctx.host`). A member named by an expression the scan can't know
 * (`ctx.host[name]`, `ctx[pick()]`), an import made at run time, or a reference that leaves the file are not followed: the runtime's
 * permission gate refuses those calls when the permission isn't granted.
 */
function memberUses(tokens: Token[]): { member: string; line: number }[] {
  const uses: { member: string; line: number }[] = [];
  const aliases = new Map<string, string>();
  const resolve = (name: string) => {
    for (let step = 0; step < 8 && aliases.has(name); step++) name = aliases.get(name)!;
    return name;
  };
  const isMember = (token: Token | undefined) => token?.text === '.' || token?.text === '?.';
  /** The chain starting at `start`: its last segment, and the index after it. */
  const chain = (start: number) => {
    let index = start, last: string | undefined;
    if (tokens[index]?.kind !== 'name') return { last, index };
    last = resolve(tokens[index++]!.text);
    for (;;) {
      if (isMember(tokens[index]) && tokens[index + 1]?.kind === 'name') { last = tokens[index + 1]!.text; index += 2; continue; }
      const open = tokens[index]?.text === '?.' && tokens[index + 1]?.text === '[' ? index + 1 : tokens[index]?.text === '[' ? index : -1;
      if (open >= 0 && tokens[open + 1]?.kind === 'string' && tokens[open + 2]?.text === ']') { last = tokens[open + 1]!.text; index = open + 3; continue; }
      return { last, index };
    }
  };
  /** The object pattern opening at `open`, whose object is `parent` when known; returns the index after its `}`. */
  const pattern = (open: number, parent: string | undefined, into: { member: string; line: number }[] | undefined): number => {
    let index = open + 1;
    while (index < tokens.length && tokens[index]!.text !== '}') {
      const key = tokens[index]!;
      if (key.text === '...' || (key.kind !== 'name' && key.kind !== 'string')) { index = skip(index); continue; }
      if (parent && into) into.push({ member: `${parent}.${key.text}`, line: key.line });
      index++;
      if (tokens[index]?.text === ':') {
        const value = tokens[index + 1];
        if (value?.text === '{') index = pattern(index + 1, key.text, into);
        else if (value?.kind === 'name') { aliases.set(value.text, key.text); index += 2; }
      }
      index = skip(index);
    }
    return index + 1;
  };
  /** From `index` to the next `,` or `}` of the current pattern, past defaults and nested brackets. */
  const skip = (index: number) => {
    let depth = 0;
    for (; index < tokens.length; index++) {
      const text = tokens[index]!.text;
      if (depth === 0 && (text === '}' || text === ',')) return text === ',' ? index + 1 : index;
      if (text === '{' || text === '[' || text === '(') depth++;
      if (text === '}' || text === ']' || text === ')') depth--;
    }
    return index;
  };
  const closing = new Map<number, number>(), open: number[] = [];
  for (const [index, token] of tokens.entries()) {
    if (token.text === '{') open.push(index);
    else if (token.text === '}' && open.length) closing.set(open.pop()!, index);
  }
  /** A chain ends its expression at a separator or a line break (a call, `await x` or `a.b + c` binds no namespace). */
  const ends = (index: number) => {
    const token = tokens[index];
    return !token || [';', ',', ')', '}', ']'].includes(token.text) || token.line > tokens[index - 1]!.line;
  };
  // Bindings first, so a use before its binding in the file (a hoisted function) still resolves.
  for (let index = 0; index < tokens.length; index++) {
    const token = tokens[index]!;
    if (token.kind === 'name' && tokens[index + 1]?.text === '=' && !isMember(tokens[index - 1])) {
      const { last, index: end } = chain(index + 2);
      if (last !== undefined && last !== token.text && ends(end)) aliases.set(token.text, last);
    } else if (token.text === '{') {
      const close = closing.get(index) ?? tokens.length;
      const assigned = tokens[close + 1]?.text === '=';
      const parent = assigned ? chain(close + 2).last : undefined;
      pattern(index, parent, assigned ? uses : undefined);
    }
  }
  let segment: string | undefined;
  for (let index = 0; index < tokens.length; index++) {
    const token = tokens[index]!, next = tokens[index + 1];
    if (token.kind === 'name') { segment = resolve(token.text); continue; }
    if (isMember(token) && next?.kind === 'name') {
      if (segment !== undefined) uses.push({ member: `${segment}.${next.text}`, line: next.line });
      segment = next.text;
      index++;
      continue;
    }
    const open = token.text === '?.' && next?.text === '[' ? index + 1 : token.text === '[' ? index : -1;
    if (open >= 0 && segment !== undefined && tokens[open + 1]?.kind === 'string' && tokens[open + 2]?.text === ']') {
      uses.push({ member: `${segment}.${tokens[open + 1]!.text}`, line: tokens[open + 1]!.line });
      segment = tokens[open + 1]!.text;
      index = open + 2;
      continue;
    }
    // A TypeScript non-null assertion keeps the chain going.
    if (token.text === '!' && segment !== undefined && (isMember(next) || next?.text === '[')) continue;
    segment = undefined;
  }
  return uses;
}

/** What the code uses that needs a permission: the web's network and clipboard, and the members the runtime of the manifest's apiVersion gates. */
export function scanCapabilities(files: { path: string; text: string }[], apiVersion = 3): CapabilityFinding[] {
  const findings: CapabilityFinding[] = [];
  const members = apiVersion >= 4 ? v4Members : v3Members;
  for (const file of files) {
    if (!sourceFile.test(file.path) || file.text.slice(0, 8192).includes('\0')) continue;
    const tokens = tokenize(codeOf(file.path, file.text));
    const found = new Map<number, Set<ScannedPermission>>();
    const add = (line: number, permission: ScannedPermission | undefined) => {
      if (permission) found.set(line, (found.get(line) ?? new Set()).add(permission));
    };
    for (const [index, token] of tokens.entries()) {
      const before = tokens[index - 1]?.text;
      // A global by name, called or passed on; not a member of something else, nor an object key.
      if (token.kind === 'name' && before !== '.' && before !== '?.' && tokens[index + 1]?.text !== ':') add(token.line, webGlobals.get(token.text));
    }
    for (const use of memberUses(tokens)) add(use.line, webMembers.get(use.member) ?? members.get(use.member));
    for (const line of [...found.keys()].sort((a, b) => a - b))
      for (const capability of gatedPermissions) if (found.get(line)!.has(capability)) findings.push({ path: file.path, line, capability });
  }
  return findings;
}

/** Manifest `permissions` exist from apiVersion 3 (manifest.ts), so older code can declare none. */
export const PERMISSIONS_API_VERSION = 3;

/** The manifest change that grants `permissions`. Below apiVersion 3 that means raising it too. */
export function declarePermissionsHint(permissions: readonly ExtensionPermission[], apiVersion: number): string {
  const list = `\`permissions: [${permissions.map((permission) => `"${permission}"`).join(', ')}]\``;
  return apiVersion < PERMISSIONS_API_VERSION ? `Set \`apiVersion: ${PERMISSIONS_API_VERSION}\` and add ${list} to manifest.json.` : `Add ${list} to manifest.json.`;
}

/** Capabilities the code uses that the manifest doesn't grant. Below apiVersion 3 that is every one it uses. */
export function undeclaredCapabilities(files: { path: string; text: string }[], manifest: { apiVersion: number; permissions?: readonly string[] }): CapabilityFinding[] {
  const declared = manifest.apiVersion < PERMISSIONS_API_VERSION ? undefined : manifest.permissions;
  return scanCapabilities(files, manifest.apiVersion).filter((finding) => !declared?.includes(finding.capability));
}

/** Undeclared capabilities as one sentence, for a publish that the store refused. */
export function undeclaredCapabilitiesText(findings: readonly CapabilityFinding[], apiVersion: number): string {
  const first = findings[0];
  if (!first) return '';
  const needs = [...new Set(findings.map((finding) => finding.capability))];
  const more = findings.length > 1 ? ` and ${findings.length - 1} more ${findings.length === 2 ? 'place' : 'places'}` : '';
  const what = needs.length === 1 ? `the ${needs[0]} permission` : `the ${needs.join(', ')} permissions`;
  return `${first.path}:${first.line}${more} ${findings.length > 1 ? 'need' : 'needs'} ${what}, which manifest.json doesn't declare. ${declarePermissionsHint(needs, apiVersion)}`;
}
