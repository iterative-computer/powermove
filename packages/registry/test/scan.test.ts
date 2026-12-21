import { expect, test } from 'bun:test';
import { declarePermissionsHint, scanCapabilities, scanFiles, scanText, undeclaredCapabilities, undeclaredCapabilitiesText } from '../src/scan';
import v3Permissions from '../src/v3-permissions.json';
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
  const result = scanFiles([{ path: 'index.ts', text: `// powermove-secret-ok: test fixture\nconst v = '${entropy}';\nconst key = '${samples.github_token}'; // powermove-secret-ok: test fixture` }]);
  expect(result.waived.some((f) => f.kind === 'high_entropy' && f.waived === 'test fixture')).toBe(true);
  expect(result.blocked.some((f) => f.kind === 'github_token' && f.hard)).toBe(true);
});
test('nonsecret content and binary skipped', () => {
  expect(scanText('manifest.json', '{"id":"my-extension","version":"1.2.3"}')).toEqual([]);
  expect(scanText('index.ts', 'const png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAUAABAAAA"')).toEqual([]);
  expect(scanText('style.css', '.card { content: "flex grow-0 shrink-0 rounded-md border-neutral-200 bg-slate-100 text-center"; }')).toEqual([]);
  expect(scanText('image.png', samples.aws_access_key)).toEqual([]);
  expect(scanText('index.ts', `\0${samples.aws_access_key}`)).toEqual([]);
});

test('inline CSS declaration lists are not credentials', () => {
  const css = "el.style.cssText='position:absolute;right:124px;top:7px;z-index:6;display:flex;align-items:center';";
  expect(scanText('viewer.ts', css)).toEqual([]);
});
test('reading the project is not a capability', () => {
  expect(scanCapabilities([
    { path: 'index.ts', text: 'await api.project.get()\napi.project.selection()\napi.project.snapshot()\napi.events.on("project:changed", f)\napi.on(\'selection\', f)' }
  ])).toEqual([]);
});
test('capability scanner finds network and clipboard uses in text files', () => {
  expect(scanCapabilities([
    { path: 'index.ts', text: 'fetch("https://example.com")\nnew WebSocket("wss://example.com")\nXMLHttpRequest\nnew EventSource("/events")\nnavigator.sendBeacon("/ping")\nnavigator.clipboard.writeText("hi")' },
    { path: 'panel.svelte', text: '<script>navigator.clipboard.readText()</script>' },
    { path: 'image.png', text: 'fetch(\nnavigator.clipboard' },
    { path: 'binary.ts', text: '\0fetch(' }
  ])).toEqual([
    { path: 'index.ts', line: 1, capability: 'network' },
    { path: 'index.ts', line: 2, capability: 'network' },
    { path: 'index.ts', line: 3, capability: 'network' },
    { path: 'index.ts', line: 4, capability: 'network' },
    { path: 'index.ts', line: 5, capability: 'network' },
    { path: 'index.ts', line: 6, capability: 'clipboard' },
    { path: 'panel.svelte', line: 1, capability: 'clipboard' }
  ]);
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
  expect(scanCapabilities(files, 4)).toEqual([
    { path: 'index.tsx', line: 1, capability: 'network' },
    { path: 'index.tsx', line: 2, capability: 'clipboard' },
    { path: 'index.tsx', line: 3, capability: 'project:write' },
    { path: 'index.tsx', line: 4, capability: 'full-access' }
  ]);
  // The same words in apiVersion 3 code are not the v4 API, and `net.fetch` is not the web's global fetch.
  expect(scanCapabilities(files, 3)).toEqual([]);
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

const lines = (findings: { line: number; capability: string }[]) => findings.map(({ line, capability }) => `${line} ${capability}`);
test('the v4 scan reads code, not comments or strings, through every way to reach a member', () => {
  const text = [
    'await ctx?.host?.edit(change)',
    '// ctx.host.edit() in a comment',
    'const note = "ctx.host.edit()"; const re = /ctx.host.edit/',
    '/* ctx.net.fetch(url)',
    '   still a comment */',
    "await ctx['host']['edit'](x)",
    'await ctx',
    '  .host',
    '  .select(ids)',
    'const h = ctx.host',
    'h.beginGesture()',
    'const { writeText } = ctx.clipboard',
    'const { host: { apply } } = ctx',
    'const { fs: files } = ctx',
    'await files.readText(path)',
    'ctx.host!.cancelGesture()',
    'const total = a / b; ctx?.["net"].fetch(u)',
    'const label = `${await ctx.host.commitGesture()} done`',
    'ctx.host[name]()',
    "const { 'shell': sh } = ctx; sh.openUrl(u)"
  ].join('\n');
  expect(lines(scanCapabilities([{ path: 'index.ts', text }], 4))).toEqual([
    '1 project:write',
    '6 project:write',
    '9 project:write',
    '11 project:write',
    '12 clipboard',
    '13 project:write',
    '15 full-access',
    '16 project:write',
    '17 network',
    '18 project:write',
    '20 full-access'
  ]);
  // The audit's release: an undeclared optional-chained edit is refused.
  expect(undeclaredCapabilities([{ path: 'index.ts', text: 'export default (ctx) => ctx?.host?.edit({ op: "move" })' }], { apiVersion: 4, permissions: [] })).toEqual([
    { path: 'index.ts', line: 1, capability: 'project:write' }
  ]);
});
test('the v3 scan finds the methods the native runtime gates and the members routed to them', () => {
  const text = [
    'pm.project.apply(cmds)',
    'await pm.transport.toggle()',
    'pm.ui.copy(hex)',
    'const t = pm.transport',
    't.step(1)',
    'const { setTime } = pm.transport',
    'pm.project.get(); pm.transport.time(); pm.ui.toast("hi")',
    'const f = fetch; f(url)',
    'window.fetch(url); const options = { fetch: true }; cache.fetch(key)'
  ].join('\n');
  expect(lines(scanCapabilities([{ path: 'index.js', text }], 3))).toEqual([
    '1 project:write',
    '2 project:write',
    '3 clipboard',
    '5 project:write',
    '6 project:write',
    '8 network',
    '9 network'
  ]);
});
test('the scan reads Svelte and HTML code only, and no prose', () => {
  const svelte = '<script>\n  export let ctx\n</script>\n<p>Don\'t fetch(it) here</p>\n<button on:click={() => ctx.host.edit(x)}>Edit</button>\n<style>\n  .a { color: red }\n</style>';
  const html = '<p>fetch(url) is prose</p>\n<script>\n  navigator.clipboard.writeText(x)\n</script>';
  expect(scanCapabilities([
    { path: 'panel.svelte', text: svelte },
    { path: 'page.html', text: html },
    { path: 'README.md', text: 'Call fetch(url) and ctx.host.edit().' }
  ], 4)).toEqual([
    { path: 'panel.svelte', line: 5, capability: 'project:write' },
    { path: 'page.html', line: 3, capability: 'clipboard' }
  ]);
});
test('every v3 alias reaches a gated method', () => {
  const methods = Object.values(v3Permissions.methods).flat();
  for (const method of Object.values(v3Permissions.aliases)) expect(methods).toContain(method);
});
