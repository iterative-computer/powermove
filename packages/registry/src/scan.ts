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
/**
 * A JSON Web Token: three runs of base64url text joined by dots, the first holding `eyJ` at a word boundary and the
 * last a letter, digit or `_`. Each dotted run of the text is cut at its dots once, so a line costs its length
 * however often `eyJ` starts in it.
 */
const jwt = {
  test: (text: string) => text.includes('eyJ') && (text.match(/[A-Za-z0-9_.-]+/g) ?? []).some((run) => {
    const parts = run.split('.');
    return parts.some((part, i) => i + 2 < parts.length && /(?:^|-)eyJ./.test(part) && parts[i + 1] !== '' && /\w/.test(parts[i + 2]!));
  })
};
const hardPatterns: [ScanKind, { test(text: string): boolean }][] = [
  ['anthropic_key', /\bsk-ant-[A-Za-z0-9_-]{16,}\b/],
  ['stripe_key', /\b(?:sk_live_|rk_live_)[A-Za-z0-9]{16,}\b/],
  ['openai_key', /\bsk-(?!ant-|live_)[A-Za-z0-9_-]{16,}\b/],
  ['aws_access_key', /\bAKIA[0-9A-Z]{16}\b/],
  ['github_token', /\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b/],
  ['gitlab_token', /\bglpat-[A-Za-z0-9_-]{16,}\b/],
  ['slack_token', /\bxox[abpr]-[A-Za-z0-9-]{16,}\b/],
  ['google_api_key', /\bAIza[0-9A-Za-z_-]{35}\b/],
  ['jwt', jwt],
  ['pem_private_key', /-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----/]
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
      if (pattern.test(line)) findings.push({ path, line: i + 1, kind, hard: true });
    }
    // Read once a line, however many of its strings need it.
    let waived: { reason: string | undefined } | undefined;
    const quoted = /(["'`])([^"'`\r\n]*?)\1/g;
    for (const match of line.matchAll(quoted)) {
      const value = match[2] ?? '';
      if (value.length < 32 || /\s/.test(value) || !/[A-Za-z]/.test(value) || !/\d/.test(value)) continue;
      if (/^(?:https?:\/\/|data:image\/|\.?\.?\/)/i.test(value) || value.includes('/') || value.includes('\\') || /^#[0-9a-f]+$/i.test(value)) continue;
      // Credentials are single tokens. Punctuation from CSS, code or prose
      // (`;`, `:`, brackets, commas) means this is not one.
      if (/[;:(),{}<>]/.test(value)) continue;
      if (hardPatterns.some(([, pattern]) => pattern.test(value))) continue;
      if (entropy(value) <= 4.5) continue;
      const reason = (waived ??= { reason: waiver(lines, i) }).reason;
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

/** Where `pattern` (a `g` pattern) next matches in `text` at or after `from`. */
function find(pattern: RegExp, text: string, from: number): { start: number; end: number } | null {
  pattern.lastIndex = from;
  const match = pattern.exec(text);
  return match && { start: match.index, end: pattern.lastIndex };
}
const scriptOpen = /<script\b/gi, scriptClose = /<\/script\s*>/gi, styleOpen = /<style\b/gi, styleClose = /<\/style\s*>/gi;

/**
 * The file's code with everything else blanked, so lines keep their numbers: Svelte and HTML carry code in `<script>` elements, and Svelte markup in `{…}` expressions.
 * Elements are found by searching forward for a tag, then its end, then its closing tag: a search that finds none ends the walk, so
 * tags left open cost nothing more.
 */
function codeOf(path: string, text: string): string {
  if (!/\.(?:svelte|html?)$/i.test(path)) return text;
  const blank = (part: string) => part.replace(/[^\n]/g, ' ');
  const markup = (part: string) => {
    if (!/\.svelte$/i.test(path)) return blank(part);
    let unstyled = '', at = 0;
    for (;;) {
      const open = find(styleOpen, part, at), close = open && find(styleClose, part, open.end);
      if (!open || !close) break;
      unstyled += part.slice(at, open.start) + blank(part.slice(open.start, close.end));
      at = close.end;
    }
    let out = '', depth = 0;
    for (const char of unstyled + part.slice(at)) {
      if (char === '}' && depth > 0) depth--;
      out += depth > 0 || char === '\n' ? char : ' ';
      if (char === '{') depth++;
    }
    return out;
  };
  let out = '', last = 0, at = 0;
  for (;;) {
    // An opening tag runs to its first `>`; the element's code, to the first closing tag after that.
    const open = find(scriptOpen, text, at), tagEnd = open ? text.indexOf('>', open.end) + 1 : 0;
    const close = tagEnd > 0 ? find(scriptClose, text, tagEnd) : null;
    if (!close) break;
    out += markup(text.slice(last, tagEnd)) + text.slice(tagEnd, close.start);
    last = close.start;
    at = close.end;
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

/** The web's names a file can bind for itself: a local of the same name is not the web's. */
const webRoots = new Set(['fetch', 'XMLHttpRequest', 'WebSocket', 'EventSource', 'navigator', 'globalThis', 'window', 'self']);
const controlWords = new Set(['if', 'for', 'while', 'switch', 'with', 'return', 'typeof', 'await', 'new', 'delete', 'void', 'throw', 'case', 'in', 'of', 'instanceof', 'yield']);

/** Each `{` with its `}`, and for each token the innermost `{` around it (-1 at the top). */
function blocks(tokens: Token[]): { closing: Map<number, number>; enclosing: number[] } {
  const closing = new Map<number, number>(), open: number[] = [], enclosing: number[] = [];
  for (const [index, token] of tokens.entries()) {
    if (token.text === '}' && open.length) closing.set(open.pop()!, index);
    enclosing.push(open.at(-1) ?? -1);
    if (token.text === '{') open.push(index);
  }
  return { closing, enclosing };
}

/**
 * The tokens that name one of the web's names (`webRoots`) where the file binds that name itself, so they are its own:
 * a `function`, `class`, `const`, `let` or `var` (destructured too) in the block that holds it, an import in the
 * whole file, and a parameter in its function's body. A method named like one (`fetch() {}`) is a definition, not a use.
 */
function localWebNames(tokens: Token[], closing: Map<number, number>, enclosing: number[]): Set<number> {
  const scopes: { name: string; from: number; to: number }[] = [];
  const own = new Set<number>();
  const block = (index: number) => {
    const open = enclosing[index] ?? -1;
    return open < 0 ? { from: 0, to: tokens.length } : { from: open, to: closing.get(open) ?? tokens.length };
  };
  const bind = (index: number, scope: { from: number; to: number }) => {
    const name = tokens[index]!.text;
    if (webRoots.has(name)) scopes.push({ name, ...scope });
  };
  const isOpen = (text: string | undefined) => text === '(' || text === '[' || text === '{';
  const isClose = (text: string | undefined) => text === ')' || text === ']' || text === '}';
  /** The matching closer of the bracket at `open`. */
  const match = (open: number) => {
    let depth = 0;
    for (let index = open; index < tokens.length; index++) {
      if (isOpen(tokens[index]!.text)) depth++;
      else if (isClose(tokens[index]!.text) && --depth === 0) return index;
    }
    return tokens.length;
  };
  /** The names a destructuring pattern from `open` to its closer binds (`{ a, b: c, d = e }` binds a, c and d). */
  const pattern = (open: number, scope: { from: number; to: number }) => {
    const close = match(open);
    for (let index = open + 1; index < close; index++) {
      const token = tokens[index]!;
      if (token.kind !== 'name') continue;
      const before = tokens[index - 1]?.text, after = tokens[index + 1]?.text;
      if (['{', '[', ',', ':', '...'].includes(before!) && [',', '}', ']', '='].includes(after!)) bind(index, scope);
    }
    return close;
  };
  /** Where a body starting at `start` ends: its block, or an expression up to a `,` or `;` at its own depth. */
  const body = (start: number) => {
    if (tokens[start]?.text === '{') return { from: start, to: closing.get(start) ?? tokens.length };
    let depth = 0, index = start;
    for (; index < tokens.length; index++) {
      const text = tokens[index]!.text;
      if (isOpen(text)) depth++;
      else if (isClose(text) && --depth < 0) break;
      else if (depth === 0 && (text === ',' || text === ';')) break;
    }
    return { from: start, to: index };
  };
  /** The parameters from `open` to `close`, bound there and in the body: a name before a `,`, `)`, `=`, `:` or `?` at the top, and every pattern. */
  const parameters = (open: number, close: number, inner: { from: number; to: number }) => {
    const scope = { from: open, to: inner.to };
    let skipping = false;
    for (let index = open + 1; index < close; index++) {
      const token = tokens[index]!;
      if (token.text === ',') { skipping = false; continue; }
      if (skipping) { if (isOpen(token.text)) index = match(index); continue; }
      if (token.text === ':' || token.text === '=') { skipping = true; continue; }
      if (token.text === '{' || token.text === '[') { index = pattern(index, scope); continue; }
      if (token.kind === 'name' && [',', ')', '=', ':', '?'].includes(tokens[index + 1]?.text ?? ')')) bind(index, scope);
    }
  };
  const member = (index: number) => tokens[index - 1]?.text === '.' || tokens[index - 1]?.text === '?.';
  for (let index = 0; index < tokens.length; index++) {
    const token = tokens[index]!, next = tokens[index + 1];
    if (token.kind !== 'name' && token.text !== '(') continue;
    if (token.kind === 'name' && member(index)) continue;
    if (token.text === 'const' || token.text === 'let' || token.text === 'var') {
      if (next?.kind === 'name') bind(index + 1, block(index));
      else if (next?.text === '{' || next?.text === '[') pattern(index + 1, block(index));
    } else if ((token.text === 'function' || token.text === 'class') && next?.kind === 'name') {
      bind(index + 1, block(index));
    } else if (token.text === 'import' && next?.text !== '(' && next?.text !== '.') {
      for (let at = index + 1; at < tokens.length && tokens[at]!.kind !== 'string' && tokens[at]!.text !== ';'; at++) {
        const name = tokens[at]!;
        if (name.kind === 'name' && name.text !== 'from' && [',', '}', 'from'].includes(tokens[at + 1]?.text ?? '')) bind(at, { from: 0, to: tokens.length });
        if (name.text === 'from') break;
      }
    } else if (token.kind === 'name' && next?.text === '=>') {
      bind(index, { from: index, to: body(index + 2).to });
    } else if (token.text === '(') {
      const close = match(index), after = tokens[close + 1]?.text, before = tokens[index - 1];
      const fn = before?.text === 'function' || (before?.kind === 'name' && tokens[index - 2]?.text === 'function');
      // A method, or a `catch` clause: a name, then a parameter list, then a block.
      const method = before?.kind === 'name' && !controlWords.has(before.text) && !fn && after === '{' && !member(index - 1);
      if (after === '=>') parameters(index, close, body(close + 2));
      else if (fn || method) {
        let start = close + 1;
        while (start < tokens.length && tokens[start]!.text !== '{') start++;
        parameters(index, close, body(start));
        if (method && webRoots.has(before!.text)) own.add(index - 1);
      }
    }
  }
  for (const [index, token] of tokens.entries()) {
    if (token.kind === 'name' && webRoots.has(token.text) && !member(index) && scopes.some((scope) => scope.name === token.text && scope.from <= index && index <= scope.to)) own.add(index);
  }
  return own;
}

/**
 * Member uses of a tokenized file, as `object.member` pairs with their lines: `ctx.host.edit`, `ctx?.host?.edit`, `ctx['host']['edit']`,
 * `ctx.host['ed' + 'it']` and a chain split over lines all use `host.edit`. A name bound to a namespace stands for it (`const h = ctx.host` or
 * `const { host: h } = ctx`, then `h.edit`), a `const` bound to constant text stands for it (`const m = 'edit'`, then `ctx.host[m]`), and
 * destructuring a member uses it (`const { edit } = ctx.host`). One of the web's names the file binds itself (`own`) is not the web's. A member
 * named by an expression the scan can't know (`ctx.host[name]`, `ctx[pick()]`), an import made at run time, or a reference that leaves the
 * file are not followed: the runtime's permission gate refuses those calls when the permission isn't granted.
 */
function memberUses(tokens: Token[], closing: Map<number, number>, own: Set<number>): { member: string; line: number }[] {
  const uses: { member: string; line: number }[] = [];
  const aliases = new Map<string, string>(), constants = new Map<string, string>();
  const resolve = (name: string) => {
    for (let step = 0; step < 8 && aliases.has(name); step++) name = aliases.get(name)!;
    return name;
  };
  /** A chain's first name: the web's own names stand for themselves, or for nothing where the file binds them (`own`). */
  const root = (index: number) => {
    const name = tokens[index]!.text;
    return own.has(index) ? `#${name}` : webRoots.has(name) ? name : resolve(name);
  };
  const isMember = (token: Token | undefined) => token?.text === '.' || token?.text === '?.';
  /** Constant text from `start`: strings and constants joined by `+`; with the index after it. */
  const text = (start: number): { value: string; index: number } | undefined => {
    let value = '', index = start;
    for (;;) {
      const token = tokens[index];
      if (token?.kind === 'string') value += token.text;
      else if (token?.kind === 'name' && constants.has(token.text)) value += constants.get(token.text);
      else return undefined;
      index++;
      if (tokens[index]?.text !== '+') return { value, index };
      index++;
    }
  };
  /** A member named in brackets at `open` by constant text: its name and the index after its `]`. */
  const bracket = (open: number) => {
    const key = tokens[open]?.text === '[' ? text(open + 1) : undefined;
    return key && tokens[key.index]?.text === ']' ? { name: key.value, line: tokens[open + 1]!.line, index: key.index + 1 } : undefined;
  };
  /** The chain starting at `start`: its last segment, and the index after it. */
  const chain = (start: number) => {
    let index = start, last: string | undefined;
    if (tokens[index]?.kind !== 'name') return { last, index };
    last = root(index++);
    for (;;) {
      if (isMember(tokens[index]) && tokens[index + 1]?.kind === 'name') { last = tokens[index + 1]!.text; index += 2; continue; }
      const key = bracket(tokens[index]?.text === '?.' ? index + 1 : index);
      if (key) { last = key.name; index = key.index; continue; }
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
  /** A chain ends its expression at a separator or a line break (a call, `await x` or `a.b + c` binds no namespace). */
  const ends = (index: number) => {
    const token = tokens[index];
    return !token || [';', ',', ')', '}', ']'].includes(token.text) || token.line > tokens[index - 1]!.line;
  };
  // Bindings first, so a use before its binding in the file (a hoisted function) still resolves.
  for (let index = 0; index < tokens.length; index++) {
    const token = tokens[index]!;
    if (token.kind === 'name' && tokens[index + 1]?.text === '=' && !isMember(tokens[index - 1])) {
      const constant = tokens[index - 1]?.text === 'const' ? text(index + 2) : undefined;
      if (constant && ends(constant.index)) { constants.set(token.text, constant.value); continue; }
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
    if (token.kind === 'name') { segment = root(index); continue; }
    if (isMember(token) && next?.kind === 'name') {
      if (segment !== undefined) uses.push({ member: `${segment}.${next.text}`, line: next.line });
      segment = next.text;
      index++;
      continue;
    }
    const key = segment === undefined ? undefined : bracket(token.text === '?.' ? index + 1 : index);
    if (key) {
      uses.push({ member: `${segment}.${key.name}`, line: key.line });
      segment = key.name;
      index = key.index - 1;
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
    const { closing, enclosing } = blocks(tokens);
    const own = localWebNames(tokens, closing, enclosing);
    const found = new Map<number, Set<ScannedPermission>>();
    const add = (line: number, permission: ScannedPermission | undefined) => {
      if (permission) found.set(line, (found.get(line) ?? new Set()).add(permission));
    };
    for (const [index, token] of tokens.entries()) {
      const before = tokens[index - 1]?.text;
      // A global by name, called or passed on; not a member of something else, nor an object key.
      if (token.kind === 'name' && before !== '.' && before !== '?.' && tokens[index + 1]?.text !== ':' && !own.has(index)) add(token.line, webGlobals.get(token.text));
    }
    for (const use of memberUses(tokens, closing, own)) add(use.line, webMembers.get(use.member) ?? members.get(use.member));
    for (const line of [...found.keys()].sort((a, b) => a - b))
      for (const capability of gatedPermissions) if (found.get(line)!.has(capability)) findings.push({ path: file.path, line, capability });
  }
  return findings;
}

/**
 * Imports made at run time (`import(…)`), one per line: what they load is not in the scan's reach, so they are named
 * apart, as publish feedback, not as a capability. The runtime gates every call the loaded code makes either way.
 */
export function scanDynamicImports(files: { path: string; text: string }[]): { path: string; line: number }[] {
  const found: { path: string; line: number }[] = [];
  for (const file of files) {
    if (!sourceFile.test(file.path) || file.text.slice(0, 8192).includes('\0')) continue;
    const tokens = tokenize(codeOf(file.path, file.text));
    for (const [index, token] of tokens.entries()) {
      const before = tokens[index - 1]?.text;
      if (token.text === 'import' && tokens[index + 1]?.text === '(' && before !== '.' && before !== '?.' && !(found.at(-1)?.path === file.path && found.at(-1)?.line === token.line))
        found.push({ path: file.path, line: token.line });
    }
  }
  return found;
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
