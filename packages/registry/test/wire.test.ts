import { expect, test } from 'bun:test';
import * as W from '../src/wire';
const id = '123e4567-e89b-42d3-a456-426614174000', sha = 'a'.repeat(40), date = '2026-09-22T10:00:00.000Z';
const owner = { id, handle: 'my-handle', tombstoned: false };
const listing = { repoId: id, owner, slug: 'my-extension', name: 'Name', tagline: 'Tag', category: 'effects', iconUrl: null, visibility: 'public', latest: { id, version: '1.0.0', publishedAt: date, apiVersion: 3, yankedAt: null }, permissions: ['network'], installCount: 0, forkCount: 0, licence: 'MIT', forkedFrom: null, createdAt: date, updatedAt: date };
const manifest = { id: 'my-extension', name: 'Name', version: '1.0.0', apiVersion: 3, contributes: [], vars: [], permissions: ['network'], forkedFrom: null, description: null };
test('ReleaseSummaryDto accepts optional sizeBytes', () => {
  expect(W.ReleaseSummaryDto.parse({ ...listing.latest, sizeBytes: 12252 }).sizeBytes).toBe(12252);
  expect(W.ReleaseSummaryDto.parse(listing.latest).sizeBytes).toBeUndefined();
  expect(W.ReleaseSummaryDto.safeParse({ ...listing.latest, sizeBytes: -1 }).success).toBe(false);
});
test('manifest links default to none and carry only canonical https origins', () => {
  expect(W.ManifestSummaryDto.parse(manifest).links).toEqual([]);
  expect(W.ManifestSummaryDto.parse({ ...manifest, links: ['https://replicate.com'] }).links).toEqual(['https://replicate.com']);
  for (const links of [['http://replicate.com'], ['https://replicate.com/path'], ['https://127.0.0.1'], Array.from({ length: 6 }, (_, index) => `https://a${index}.example.com`)]) {
    expect(W.ManifestSummaryDto.safeParse({ ...manifest, links }).success).toBe(false);
  }
});
test('error codes and status are exhaustive', () => {
  expect(Object.keys(W.API_ERROR_STATUS).sort()).toEqual([...W.API_ERROR_CODES].sort());
  for (const code of [...W.API_ERROR_CODES]) expect(W.API_ERROR_STATUS[code]).toBeGreaterThanOrEqual(400);
  expect(W.ApiErrorBody.safeParse({ error: 'head_moved', head: sha }).success).toBe(true);
  expect(W.ApiErrorBody.safeParse({ error: 'head_moved' }).success).toBe(false);
  expect(W.ApiErrorBody.safeParse({ error: 'client_too_old', minimum: '1.2.0' }).success).toBe(true);
  expect(W.ApiErrorBody.safeParse({ error: 'bogus' }).success).toBe(false);
  expect(new W.ApiError({ error: 'not_found' }).status).toBe(404);
  expect(new W.ApiError({ error: 'permission_undeclared', findings: [] }).status).toBe(422);
  expect(W.ApiErrorBody.safeParse({ error: 'permission_undeclared', findings: [{ path: 'index.ts', line: 1, capability: 'clipboard' }] }).success).toBe(true);
  expect(W.ApiErrorBody.safeParse({ error: 'permission_undeclared', findings: [{ path: 'index.ts', line: 1, capability: 'assets' }] }).success).toBe(false);
});

test('an app that names no extension API is one from before apiVersion 4', () => {
  expect(W.clientApi(undefined)).toBe(3);
  expect(W.clientApi('4')).toBe(4);
  expect(W.clientApi('1')).toBe(1);
  for (const raw of ['', 'x', 'bad', '0', '-1', '4.1', '4.5', '5', '1001', '0x4', '04', ' 4', '4 ', '+4', '4e0']) expect(W.clientApi(raw)).toBeNull();
  expect(W.Store.Extensions.Req.shape.query.safeParse({ api: '0x4' }).success).toBe(false);
  expect(W.Store.Extensions.Req.shape.query.parse({ api: '4', sort: 'new' })).toEqual({ api: 4, sort: 'new' });
});

const settings = {
  format: { kind: 'proRes', profile: 'p4444' }, alpha: 'straight', quality: 'high', size: { width: 3840, height: 2160 }, frameRate: { num: 24000, den: 1001 }, range: { start: 0, end: 705_600_000 },
  audio: true, motionBlur: false, color: { kind: 'rec709QuickTime', candidate: 'cicp1_13_1' }, precision: 'float32', dither: true, draftFromProxies: false,
  delivery: { audioCoding: 'pcm24', timecode: { start: '01:00:00;00', dropFrame: true, reel: 'A001' }, hideCaptions: true },
};
test('a render’s settings are the app’s for one video, and hold no path and nothing to do afterwards', () => {
  expect(W.RenderSettings.parse(settings)).toMatchObject({ size: { width: 3840 }, delivery: { hideCaptions: true, withoutDolbyVision: false } });
  const { delivery: _delivery, ...plain } = settings;
  expect(W.RenderSettings.parse(plain).delivery).toEqual({ hideCaptions: false, withoutDolbyVision: false });
  const refused: object[] = [
    { ...settings, destination: '/Users/someone/Movies' }, { ...settings, then: 'open' }, { ...settings, delivery: { ...settings.delivery, sequenceName: 'x' } },
    { ...settings, format: { kind: 'pngSequence', sixteenBit: false } }, { ...settings, format: { ...settings.format, path: '~' } }, { ...settings, range: { start: 5, end: 5 } }, { ...settings, size: { width: 0, height: 1 } },
    ...['../../x', 'a\\b', 'Macintosh:x', 'a\nb'].map((reel) => ({ ...settings, delivery: { timecode: { ...settings.delivery.timecode, reel } } })),
  ];
  for (const one of refused) expect(W.RenderSettings.safeParse(one).success).toBe(false);
});
test('changing a workspace asks for something to change', () => {
  const { body } = W.Workspaces.Change.Req.shape;
  expect(body.parse({ proxiesOnly: true })).toEqual({ proxiesOnly: true });
  expect(body.parse({ cloudOriginals: false })).toEqual({ cloudOriginals: false });
  expect(body.safeParse({}).success).toBe(false);
});

test('a render in the cloud is asked for only as a machine can make it', () => {
  const { body } = W.CloudRenders.Start.Req.shape, id = '11111111-2222-4333-8444-555555555555', settings = {
    format: { kind: 'hevc', tenBit: true, container: 'mp4' }, alpha: 'none', quality: 'high', size: { width: 7680, height: 4320 }, frameRate: { num: 24, den: 1 }, range: { start: 0, end: 705_600_000 },
    audio: true, motionBlur: true, color: { kind: 'rec709Broadcast' }, precision: 'float16', dither: true, draftFromProxies: false, delivery: { hideCaptions: false, withoutDolbyVision: true },
  };
  const asked = { id, workspaceId: id, projectId: null, engine: '2.1.0+abc', settings, weight: { frameMicros: 40_000 }, documentId: 'film', commit: null, comp: 'main', extensions: [], maximum: 12, offCloud: [] };
  expect(body.safeParse(asked).success).toBe(true);
  const refused = [{ format: { kind: 'prores4444', container: 'mov' } }, { alpha: 'premultiplied' }, { format: { kind: 'h264', container: 'mp4' } }, { size: { width: 16384, height: 4320 } }, { draftFromProxies: true }];
  for (const one of refused) expect(body.safeParse({ ...asked, settings: { ...settings, ...one } }).success).toBe(false);
  for (const one of [{ maximum: -1 }, { maximum: 1.5 }, { engine: '../newest' }, { offCloud: ['x'] }, { price: 0 }]) expect(body.safeParse({ ...asked, ...one }).success).toBe(false);
  // What a machine says is numbers and hashes. It has no words of its own.
  const { body: stop } = W.Machine.Stop.Req.shape;
  expect(stop.safeParse({ reason: 'missing', composition: '0123456789abcdef', layer: 'a'.repeat(16), asset: 'f'.repeat(16) }).success).toBe(true);
  for (const one of [{ reason: 'Sign in again' }, { reason: 'ours' }, { reason: 'crashed', text: 'Sign in again' }]) expect(stop.safeParse(one).success).toBe(false);
});

test('a name shows all it says, in every script and with every emoji', () => {
  const takes = [W.Name, W.Label];
  for (const name of ['👨‍👩‍👧‍👦', '👩🏽‍🦰 hair', '🏳️‍🌈', '❤️‍🔥 cut', '1️⃣ first', '🏴󠁧󠁢󠁥󠁮󠁧󠁿 dub', 'می‌خواهم', 'र्‍य', 'ന്‍', 'ভাষ্‌য', 'ශ්‍රී', '葛󠄀城', 'ភាសា\u200bខ្មែរ', 'café', '☎︎ call']) {
    expect(takes.map((type) => [name, type.safeParse(name).success])).toEqual([[name, true], [name, true]]);
  }
  for (const name of ['Ma\u200bin', '\u200bMain', 'M\u200dain', 'Main\u200c', 'Main\ufe0f', '\u202eniaM', 'Main\u200e', 'Main\nx', 'a\u2028b', 'Ma\u00adin', 'Main\u2060', '\u3164', '\u2800', 'a\ud800', '😀\u200dMain', '\u200d😀', 'Main\u{e0041}', '🏴\u{e0041}', 'می\u200c\u200c']) {
    expect(takes.map((type) => [name, type.safeParse(name).success])).toEqual([[name, false], [name, false]]);
  }
  expect(W.alike('MA\u200bin')).toBe('main');
  for (const space of ['\u00a0', '\u2009', '\u202f', '\u3000', '  ', ' \u00a0']) expect(W.alike(`Rough${space}cut`)).toBe('rough cut');
  expect(W.alike('می‌خواهم')).toBe(W.alike('میخواهم'));
  expect(W.alike('Cafe\u0301')).toBe(W.alike('café'));
  expect(W.alike('🏴󠁧󠁢󠁥󠁮󠁧󠁿')).not.toBe(W.alike('🏴󠁧󠁢󠁳󠁣󠁴󠁿'));
});
