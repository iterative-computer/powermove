import { expect, test } from 'bun:test';
import { type CapabilityFinding, declarePermissionsHint, scanCapabilities, scanDynamicImports, scanFile, type ScanFinding, scanFiles, undeclaredCapabilities, undeclaredCapabilitiesText } from '../src/scan';
import { REGISTRY_LIMITS } from '../src/limits';
import scanCases from './fixtures/scan-cases.json';
import secretCases from './fixtures/secret-cases.json';
import v3Permissions from '../src/v3-permissions.json';
const utf8 = (text: string) => new TextEncoder().encode(text);
const scanText = (path: string, text: string) => scanFile(path, utf8(text));
/* Fixtures are assembled at runtime so no provider-shaped literal exists in
   the source: GitHub push protection and our own publish scanner would
   otherwise flag this test file. */
const samples = {
  openai_key: 'sk-' + 'ABCDEFGHIJKLMNOPQRSTUVWXYZ012345',
  anthropic_key: 'sk-ant-' + 'ABCDEFGHIJKLMNOPQRSTUVWXYZ012345',
  aws_access_key: 'AKIA' + 'ABCDEFGHIJKLMNOP',
  github_token: 'ghp_' + 'ABCDEFGHIJKLMNOPQRSTUVWXYZ012345',
  gitlab_token: 'glpat-' + 'ABCDEFGHIJKLMNOPQRSTUVWXYZ012345',
  slack_token: 'xoxb-' + '1234567890-1234567890-abcdefghijkl',
  stripe_key: 'sk_live_' + 'ABCDEFGHIJKLMNOPQRSTUVWXYZ012345',
  google_api_key: 'AIza' + 'A'.repeat(35),
  jwt: ['eyJhbGciOiJIUzI1NiJ9', 'eyJzdWIiOiIxMjM0NTY3ODkwIn0', 'SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c'].join('.'),
  pem_private_key: '-----BEGIN ' + 'RSA PRIVATE KEY-----'
} as const;
for (const [kind, token] of Object.entries(samples)) test(kind, () => expect(scanText('index.ts', `const value = '${token}'`).some((f) => f.kind === kind && f.hard)).toBe(true));
test('entropy waiver and hard override', () => {
  const entropy = 'q7Az9M2bP4xT8nV6kR3wY5cH1jL0sD4fG9uQ';
  const result = scanFiles([{ path: 'index.ts', bytes: utf8(`// powermove-secret-ok: test fixture\nconst v = '${entropy}';\nconst key = '${samples.github_token}'; // powermove-secret-ok: test fixture`) }]);
  expect(result.waived.some((f) => f.kind === 'high_entropy' && f.waived === 'test fixture')).toBe(true);
  expect(result.blocked.some((f) => f.kind === 'github_token' && f.hard)).toBe(true);
});
test('nonsecret content skipped', () => {
  expect(scanText('manifest.json', '{"id":"my-extension","version":"1.2.3"}')).toEqual([]);
  expect(scanText('index.ts', 'const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAUAABAAAA"')).toEqual([]);
  expect(scanText('style.css', '.card { content: "flex grow-0 shrink-0 rounded-md border-neutral-200 bg-slate-100 text-center"; }')).toEqual([]);
});

test('inline CSS declaration lists are not credentials', () => {
  const css = "el.style.cssText='position:absolute;right:124px;top:7px;z-index:6;display:flex;align-items:center';";
  expect(scanText('viewer.ts', css)).toEqual([]);
});
test('below apiVersion 3 nothing is declared, and the repair says to raise apiVersion', () => {
  const files = [{ path: 'panel.ts', text: 'navigator.clipboard.writeText(hex)\nfetch("https://example.com")' }];
  // A legacy manifest can't carry permissions; one that does anyway grants nothing.
  expect(undeclaredCapabilities(files, { apiVersion: 2, permissions: ['clipboard', 'network'] })).toEqual([
    { path: 'panel.ts', line: 1, capability: 'clipboard' },
    { path: 'panel.ts', line: 2, capability: 'network' }
  ]);
  expect(undeclaredCapabilities(files, { apiVersion: 3, permissions: ['clipboard', 'network'] })).toEqual([]);
  expect(undeclaredCapabilities(files, { apiVersion: 3, permissions: ['network'] })).toEqual([{ path: 'panel.ts', line: 1, capability: 'clipboard' }]);
  expect(declarePermissionsHint(['clipboard'], 1)).toBe('Set `apiVersion: 3` and add `permissions: ["clipboard"]` to manifest.json.');
  expect(declarePermissionsHint(['clipboard'], 3)).toBe('Add `permissions: ["clipboard"]` to manifest.json.');
  expect(undeclaredCapabilitiesText(undeclaredCapabilities(files, { apiVersion: 2 }), 2)).toBe(
    'panel.ts:1 and 1 more place need the clipboard, network permissions, which manifest.json doesn\'t declare. Set `apiVersion: 3` and add `permissions: ["clipboard", "network"]` to manifest.json.'
  );
  expect(undeclaredCapabilitiesText([{ path: 'panel.ts', line: 1, capability: 'clipboard' }], 3)).toBe(
    'panel.ts:1 needs the clipboard permission, which manifest.json doesn\'t declare. Add `permissions: ["clipboard"]` to manifest.json.'
  );
  expect(undeclaredCapabilitiesText([], 3)).toBe('');
});

test('apiVersion 4 members need the permissions their confined runtime checks', () => {
  const files = [
    { path: 'index.tsx', text: 'const r = await ctx.net.fetch(url)\nawait clipboard.writeText(hex)\nhost.apply("Move", cmds)\nawait ctx.fs.readText("~/a")\nawait host.query("project")\nctx.commands.register({ id: "x" }, run)' },
    { path: 'README.md', text: 'Call ctx.fs.readText to read a file.' }
  ];
  expect(undeclaredCapabilities(files, { apiVersion: 4, permissions: ['network', 'clipboard', 'project:write'] })).toEqual([{ path: 'index.tsx', line: 4, capability: 'full-access' }]);
  expect(undeclaredCapabilitiesText(undeclaredCapabilities(files, { apiVersion: 4, permissions: ['network'] }), 4)).toBe(
    'index.tsx:2 and 2 more places need the clipboard, project:write, full-access permissions, which manifest.json doesn\'t declare. Add `permissions: ["clipboard", "project:write", "full-access"]` to manifest.json.'
  );
});
test('the v4 table names every permission but assets, and no member or op twice', async () => {
  const { $comment: _, ops, ...lists } = (await import('../src/v4-permissions.json')).default;
  const members: string[] = Object.values(lists).flat();
  expect(new Set(members).size).toBe(members.length);
  expect(Object.keys(lists).sort()).toEqual(['clipboard', 'full-access', 'network', 'project:write']);
  // `ops` is the confined runtime's exact allowlist, under the same permissions plus `none`.
  const allowlist: string[] = Object.values(ops).flat();
  expect(new Set(allowlist).size).toBe(allowlist.length);
  expect(Object.keys(ops).sort()).toEqual(['clipboard', 'full-access', 'network', 'none', 'project:write']);
});
test('secrets in TSX are scanned', () => {
  expect(scanText('panel.tsx', `const key = '${samples.github_token}'`).some((f) => f.kind === 'github_token')).toBe(true);
});

test('an undeclared optional-chained edit is refused (the audit release)', () => {
  expect(undeclaredCapabilities([{ path: 'index.ts', text: 'export default (ctx) => ctx?.host?.edit({ op: "move" })' }], { apiVersion: 4, permissions: [] })).toEqual([
    { path: 'index.ts', line: 1, capability: 'project:write' }
  ]);
});
/** The cases the Mac's publish check (pm-services publish_tree) reads too. */
test('the shared scan cases', () => {
  const { cases } = scanCases as { cases: { name: string; apiVersion: number; files: { path: string; lines: string[] }[]; capabilities: string[]; dynamicImports?: string[] }[] };
  for (const item of cases) {
    const files = item.files.map(({ path, lines }) => ({ path, text: lines.join('\n') }));
    expect([item.name, scanCapabilities(files, item.apiVersion).map(({ path, line, capability }) => `${path}:${line} ${capability}`)]).toEqual([item.name, item.capabilities]);
    expect([item.name, scanDynamicImports(files).map(({ path, line }) => `${path}:${line}`)]).toEqual([item.name, item.dynamicImports ?? []]);
  }
});
/** The secrets the Mac's scan and its agents' find too. */
test('the shared secret cases', () => {
  for (const { name, path, text, encoding, finds } of secretCases.cases as { name: string; path: string | string[]; text: string | string[]; encoding?: 'latin1' | 'utf16le'; finds: string[] }[]) {
    const joined = (part: string | string[]) => [part].flat().join('');
    const found = scanFile(joined(path), Buffer.from(joined(text), encoding ?? 'utf8')).map((f) => [f.line, f.kind, f.waived].filter((part) => part !== undefined).join(' '));
    expect([name, found.sort()]).toEqual([name, finds]);
  }
});
test('every v3 alias reaches a gated method', () => {
  const methods = Object.values(v3Permissions.methods).flat();
  for (const method of Object.values(v3Permissions.aliases)) expect(methods).toContain(method);
});

/* A scan costs its input's length. Each input below is as large as a release's largest file and built so that a scan
   which starts over at every token start, or at every tag, does not finish within a test's time. */
const fileSized = (unit: string) => unit.repeat(REGISTRY_LIMITS.fileBytes / unit.length);
test('a file-sized line of token starts is scanned in its length, and what it holds is still found', () => {
  const starts = fileSized('eyJ-'), found = (kind: ScanFinding['kind']): ScanFinding[] => [{ path: 'notes.md', line: 1, kind, hard: true }];
  expect(scanText('notes.md', starts)).toEqual([]);
  expect(scanText('notes.md', `${starts}.one`)).toEqual([]);
  expect(scanText('notes.md', `${starts}.one.-`)).toEqual([]);
  expect(scanText('notes.md', `${starts}.one.two`)).toEqual(found('jwt'));
  expect(scanText('notes.md', `${starts} ${samples.jwt} ${starts}`)).toEqual(found('jwt'));
  expect(scanText('notes.md', `${starts} ${samples.github_token}`)).toEqual(found('github_token'));
  expect(scanText('notes.md', `${starts}\n${starts}\nkey: ${samples.aws_access_key}`)).toEqual([{ path: 'notes.md', line: 3, kind: 'aws_access_key', hard: true }]);
  for (const unit of ['sk-', 'sk-ant-', 'ghp_', 'xoxb-', 'AIza', '"', `"a'`, '-----BEGIN ']) {
    expect(scanText('notes.md', `${fileSized(unit)} ${samples.jwt}`).some((f) => f.kind === 'jwt')).toBe(true);
  }
});
test('a token is a JWT by its three dotted parts wherever it sits in a line', () => {
  const jwt = (text: string) => scanText('notes.md', text).some((f) => f.kind === 'jwt');
  for (const text of [samples.jwt, `Bearer ${samples.jwt}`, `token=${samples.jwt};`, `x-${samples.jwt}`, `a.${samples.jwt}.b`, 'eyJh.b.c', 'eyJh.b.--c-', 'eyJh.b.c.d']) {
    expect([text, jwt(text)]).toEqual([text, true]);
  }
  for (const text of ['eyJ.b.c', 'eyJh.b', 'eyJh..c', 'eyJh.b.', 'eyJh.b.--', 'xeyJh.b.c', '_eyJh.b.c', 'eyJh b.c.d', 'eyJh.b .c']) {
    expect([text, jwt(text)]).toEqual([text, false]);
  }
});
test('a line of many quoted strings reads its waiver comment once', () => {
  const value = 'q7Az9M2bP4xT8nV6kR3wY5cH1jL0sD4fG9uQ', count = Math.floor(REGISTRY_LIMITS.fileBytes / 2 / (value.length + 3));
  const line = `${`'${value}' `.repeat(count)}//${'x'.repeat(REGISTRY_LIMITS.fileBytes / 2)}`;
  expect(scanText('data.ts', line)).toHaveLength(count);
  const waived = scanText('data.ts', `${line} powermove-secret-ok: generated table`);
  expect([waived.length, waived.every((f) => f.kind === 'high_entropy' && f.waived === 'generated table')]).toEqual([count, true]);
});
test('a file-sized line in a settings file is read in its length', () => {
  for (const unit of ['a:', 'a=', 'a ', ' ', 'export ', 'a:b c', 'TOKEN=1 ', '-----BEGIN A ']) {
    expect([unit, scanText('app.ini', fileSized(unit)).length]).toEqual([unit, 0]);
    expect([unit, scanText('app.ini', `x=${fileSized(unit)} y`).length]).toEqual([unit, 0]);
  }
});
test('script and style tags left open cost a file its length, and code in closed elements is still read', () => {
  const v4 = { apiVersion: 4, permissions: [] }, scan = (path: string, text: string) => undeclaredCapabilities([{ path, text }], v4);
  for (const unit of ['<script>', '<script ', '<SCRIPT lang="ts">', '</script>', '<script><style>']) {
    expect([unit, scan('page.html', fileSized(unit))]).toEqual([unit, []]);
    expect([unit, scan('Panel.svelte', fileSized(unit))]).toEqual([unit, []]);
  }
  for (const unit of ['<style>', '<style ', '</style>']) expect([unit, scan('Panel.svelte', fileSized(unit))]).toEqual([unit, []]);
  // What a closed element holds is read as before, with tags left open around it.
  const script = '<script lang="ts">\nawait ctx.net.fetch(url)\n</script >\n';
  expect(scan('page.html', script + fileSized('<script>'))).toEqual([{ path: 'page.html', line: 2, capability: 'network' }]);
  expect(scan('page.html', `<p>ctx.net.fetch(url)</p>\n${script}`)).toEqual([{ path: 'page.html', line: 3, capability: 'network' }]);
  expect(scan('page.html', `<script\n${fileSized('data-x ')}`)).toEqual([]);
  const svelte = `${script}<style>\n.a { content: ctx.net.fetch }\n</style>\n<p>{ctx.host.edit(move)}</p>\n<STYLE>.b {}</STYLE\n>{clipboard.writeText(hex)}\n`;
  const uses: CapabilityFinding[] = [{ path: 'Panel.svelte', line: 2, capability: 'network' }, { path: 'Panel.svelte', line: 7, capability: 'project:write' }, { path: 'Panel.svelte', line: 9, capability: 'clipboard' }];
  expect(scan('Panel.svelte', svelte)).toEqual(uses);
  expect(scan('Panel.svelte', svelte + fileSized('<style>'))).toEqual(uses);
});
