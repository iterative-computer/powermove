import { expect, test } from 'bun:test';
import { checkRelease } from '../src/rules';
import fixture from './fixtures/store-rules-cases.json';

type Case = { name: string; admit: boolean; manifest?: Record<string, unknown>; files?: Record<string, string>; raw?: string; pad?: number; bom?: boolean; nest?: number };
const enc = new TextEncoder();

/** A case's release files, built the way pm-store-host's cross-check test builds them. */
function caseFiles(c: Case) {
  let text = c.raw ?? JSON.stringify({ ...fixture.base, ...c.manifest });
  if (c.nest) text = `${text.slice(0, -1)},"deep":${'['.repeat(c.nest)}${']'.repeat(c.nest)}}`;
  text += ' '.repeat(c.pad ?? 0);
  const manifest = enc.encode(text);
  return [
    { path: 'manifest.json', bytes: c.bom ? new Uint8Array([0xef, 0xbb, 0xbf, ...manifest]) : manifest },
    { path: 'index.ts', bytes: enc.encode('export default 1\n') },
    ...Object.entries(c.files ?? {}).map(([path, text]) => ({ path, bytes: enc.encode(text) })),
  ];
}

test('the Store refuses every release native admission refuses (shared cases)', () => {
  for (const c of fixture.cases as Case[]) {
    const result = checkRelease(caseFiles(c));
    expect([c.name, result.ok]).toEqual([c.name, c.admit]);
  }
});
