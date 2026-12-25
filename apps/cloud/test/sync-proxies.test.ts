/* Small proxies: files of their own beside the originals, and the workspace that takes nothing else. */
import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import type { Data } from '../src/db/client';
import { projectGuests } from '../src/db/schema';
import { sweepStorage } from '../src/sweep';
import { withData } from './db';
import { bytesOf, commitOf, extensionId, lineOf, lock, mediaForm, pushed, source, studio, type Files, type Studio } from './sync-fixture';

type Who = Studio['owner'];
const file = async (text: string) => { const bytes = bytesOf(text); return { bytes, sha256: await sha256Hex(bytes), length: bytes.length }; };
type File = Awaited<ReturnType<typeof file>>;
const named = ({ sha256, length }: File) => ({ sha256, length });
/** An asset's file as the app writes it. */
const asset = (name: string, media: object, proxy?: File): Files => ({ [`assets/${name}.json`]: JSON.stringify({ format: 1, id: name, kind: 'asset', media, value: { id: name, name: `${name}.mov`, kind: 'video' }, ...(proxy && { proxy: named(proxy) }) }) });
const send = async (who: Who, project: string, ...files: File[]) => who.ask('POST', `/v2/projects/${project}/media`, await mediaForm(files.map(({ bytes }) => bytes)));
const downloads = async (who: Who, project: string, ...files: File[]) => (await who.ask('POST', `/v2/projects/${project}/downloads`, { media: files.map(({ sha256 }) => sha256) })).body.media;
const drive = ({ sha256, length }: File, noProxy?: boolean) => ({ sha256, size: length, ...(noProxy && { noProxy }) });
const onlyProxies = (s: Studio, proxiesOnly = true) => s.owner.ask('PATCH', `/v2/workspaces/${s.workspace}`, { proxiesOnly });
const why = (answer: { status: number; body: any }) => [answer.status, answer.body.error?.code, ...(answer.body.error?.files ?? []).map((one: any) => `${one.name} ${one.why}`)];

test('a proxy is read as one, goes where its original goes, and is not found by the original’s hash', () => withData(async (data) => {
  const s = await studio(data), full = await file('the full footage'), small = await file('small'), film = await commitOf({ a: '1', ...asset('clip', named(full), small) });
  await send(s.owner, s.film, full, small);
  expect((await pushed(s.owner, s.film, null, film)).body.proxiesOnly).toBe(false);
  for (const who of [s.member, s.guest]) expect(await downloads(who, s.film, full, small)).toMatchObject([{ state: 'stored', kind: 'original' }, { state: 'stored', kind: 'proxy' }]);
  expect(await downloads(s.member, s.other, small)).toMatchObject([{ state: 'unknown' }]);
  // The original stays on a drive: what is said of it names no proxy.
  const second = await commitOf({ a: '2', ...asset('clip', named(full), small), ...asset('take', named(await file('another take')), await file('tiny')) }, [film.commit]);
  await send(s.owner, s.film, await file('tiny'));
  expect((await pushed(s.owner, s.film, film.commit, second, { driveMedia: [drive(await file('another take'))] })).status).toBe(200);
  const [original] = await downloads(s.guest, s.film, await file('another take'));
  expect(original).toMatchObject({ state: 'drive', kind: 'original' });
  expect(JSON.stringify(original)).not.toContain((await file('tiny')).sha256);
  // Naming an original as another asset's proxy doesn't make it one.
  const third = await commitOf({ a: '3', ...asset('clip', named(full), small), ...asset('fake', named(await file('longer than the full footage')), full) }, [second.commit]);
  await send(s.owner, s.film, await file('longer than the full footage'));
  expect((await pushed(s.owner, s.film, second.commit, third)).status).toBe(200);
  expect(await downloads(s.member, s.film, full)).toMatchObject([{ kind: 'original' }]);
}));

test('a workspace of proxies takes no original, and names each file that has none', () => withData(async (data) => {
  const s = await studio(data), old = await file('footage from before'), film = await commitOf({ a: '1', ...asset('old', named(old)) });
  await send(s.owner, s.film, old);
  await pushed(s.owner, s.film, null, film);
  expect((await s.member.ask('PATCH', `/v2/workspaces/${s.workspace}`, { proxiesOnly: true })).status).toBe(403);
  expect((await onlyProxies(s)).body).toMatchObject({ proxiesOnly: true, name: 'Studio' });
  expect((await s.owner.ask('PATCH', `/v2/workspaces/${s.workspace}`, {})).status).toBe(400);

  const full = await file('the full footage'), small = await file('small'), proxied = await commitOf({ a: '2', ...asset('old', named(old)), ...asset('clip', named(full), small) }, [film.commit]);
  // Whoever pushes, and whether or not the original's bytes are here already.
  for (const who of [s.member, s.guest]) expect(why(await pushed(who, s.film, film.commit, proxied))).toEqual([422, 'proxies_only', 'clip.mov original']);
  await send(s.member, s.film, full, small);
  expect(why(await pushed(s.member, s.film, film.commit, proxied))).toEqual([422, 'proxies_only', 'clip.mov original']);
  // Kept on the drive, with its proxy: what was sent of the original is not the project's.
  expect((await pushed(s.member, s.film, film.commit, proxied, { driveMedia: [drive(full)] })).body.proxiesOnly).toBe(true);
  expect(await downloads(s.guest, s.film, old, full, small)).toMatchObject([{ state: 'stored' }, { state: 'drive', kind: 'original' }, { state: 'stored', kind: 'proxy' }]);
  // Nor does it get there afterwards.
  expect(why(await send(s.member, s.film, full))).toEqual([422, 'proxies_only', ' original']);
  expect(why(await s.member.ask('POST', `/v2/projects/${s.film}/uploads`, { kind: 'media', sha: full.sha256, size: full.length }))).toEqual([422, 'proxies_only', ' original']);
  expect(why(await s.member.ask('POST', `/v2/projects/${s.film}/push`, { from: proxied.commit, to: proxied.commit, giveMedia: [full.sha256] }))).toEqual([422, 'proxies_only', ' original']);

  // No proxy, one that isn't smaller, one that stays on the drive, one never sent.
  const bare = await file('no proxy of it'), next = (more: Files) => commitOf({ a: '3', ...more }, [proxied.commit]), big = await file('a proxy larger than what it is for');
  await send(s.member, s.film, big);
  expect(why(await pushed(s.member, s.film, proxied.commit, await next(asset('bare', named(bare))), { driveMedia: [drive(bare)] }))).toEqual([422, 'proxies_only', 'bare.mov no_proxy']);
  expect(why(await pushed(s.member, s.film, proxied.commit, await next(asset('bare', named(bare), big)), { driveMedia: [drive(bare)] }))).toEqual([422, 'proxies_only', 'bare.mov no_proxy']);
  const lone = await file('lone');
  expect(why(await pushed(s.member, s.film, proxied.commit, await next(asset('bare', named(bare), lone)), { driveMedia: [drive(bare), drive(lone)] }))).toEqual([422, 'proxies_only', 'bare.mov no_proxy']);
  expect((await pushed(s.member, s.film, proxied.commit, await next(asset('bare', named(bare), lone)), { driveMedia: [drive(bare)] })).body.error).toMatchObject({ code: 'objects_missing', media: [lone.sha256] });
  // A sequence counts whole, and a version kept beside the assets is an original too.
  const frames = [await file('frame one'), await file('frame two')], sequence = asset('shot', { sequence: { frames: frames.map((frame, number) => ({ ...named(frame), number })) } }, small);
  expect(why(await pushed(s.member, s.film, proxied.commit, await next(sequence), { driveMedia: [drive(frames[0]!)] }))).toEqual([422, 'proxies_only', 'shot.mov original']);
  const kept = await next({ ...sequence, 'media-versions.json': JSON.stringify({ format: 1, id: 'media-versions', kind: 'mediaVersions', value: { originals: { v1: { sha256: bare.sha256, length: bare.length } } } }) });
  expect(why(await pushed(s.member, s.film, proxied.commit, kept, { driveMedia: frames.map((frame) => drive(frame)) }))).toEqual([422, 'proxies_only', ' original']);
  // The person was told that this one gets none.
  expect((await pushed(s.member, s.film, proxied.commit, kept, { driveMedia: [...frames.map((frame) => drive(frame)), drive(bare, true)] })).status).toBe(200);
  expect(await downloads(s.guest, s.film, bare)).toMatchObject([{ state: 'drive' }]);
  // An edit by someone else asks nothing more about it.
  expect((await pushed(s.guest, s.film, kept.commit, await commitOf({ a: '4', ...sequence, ...asset('bare', named(bare)) }, [kept.commit]))).status).toBe(200);
}));

test('footage another project brought before is still an original to a workspace of proxies', () => withData(async (data) => {
  const s = await studio(data), full = await file('shared footage'), one = await commitOf({ a: '1', ...asset('clip', named(full)) });
  await send(s.owner, s.film, full);
  await pushed(s.owner, s.film, null, one);
  await onlyProxies(s);
  const two = await commitOf({ b: '1', ...asset('clip', named(full)) });
  expect(why(await pushed(s.member, s.other, null, two))).toEqual([422, 'proxies_only', 'clip.mov original']);
  // Fonts and what comments carry are no footage.
  const font = await file('a font'), note = await file('a sketch'), plain = await commitOf({ b: '2', 'fonts.lock': JSON.stringify({ fonts: { Inter: { Regular: { sha256: font.sha256 } } } }), 'comments/c.json': JSON.stringify({ kind: 'comment', id: 'c', value: { files: [{ sha256: note.sha256 }] } }) });
  await send(s.member, s.other, font, note);
  expect((await pushed(s.member, s.other, null, plain)).status).toBe(200);
  expect(await downloads(s.member, s.other, font, note)).toMatchObject([{ kind: 'other' }, { kind: 'other' }]);
}));

test('what nothing smaller stands in for goes as it is', () => withData(async (data) => {
  const s = await studio(data), kinds = (name: string, kind: string, media: File, proxy?: File): Files => ({ [`assets/${name}.json`]: JSON.stringify({ format: 1, id: name, kind: 'asset', media: named(media), value: { id: name, name, kind }, ...(proxy && { proxy: named(proxy) }) }) });
  const versions = (...files: File[]): Files => ({ 'media-versions.json': JSON.stringify({ format: 1, id: 'media-versions', kind: 'mediaVersions', value: { originals: Object.fromEntries(files.map((one, n) => [`v${n}`, named(one)])) } }) });
  await onlyProxies(s);
  const [still, voice, tiny, song, copy] = [await file('a still'), await file('a short voice'), await file('a tiny film'), await file('a song, all of it'), await file('song')];
  const all = { ...kinds('still', 'image', still), ...kinds('voice', 'audio', voice), ...kinds('tiny', 'video', tiny, tiny) }, first = await commitOf({ a: '1', ...all, ...versions(still) });
  expect((await pushed(s.member, s.film, null, first)).body.error).toMatchObject({ code: 'objects_missing' });
  await send(s.member, s.film, still, voice, tiny, song, copy);
  expect((await pushed(s.member, s.film, null, first)).status).toBe(200);
  expect(await downloads(s.guest, s.film, still, voice, tiny)).toMatchObject([{ state: 'stored' }, { state: 'stored' }, { state: 'stored' }]);
  // A sound that has a proxy stays, like footage. The list of versions makes no original of the still sent before.
  const more = { a: '2', ...all, ...kinds('song', 'audio', song, copy), ...versions(still, song) }, second = await commitOf(more, [first.commit]);
  expect(why(await pushed(s.member, s.film, first.commit, second))).toEqual([422, 'proxies_only', 'song original']);
  expect((await pushed(s.member, s.film, first.commit, second, { driveMedia: [drive(song)] })).status).toBe(200);
  expect(await downloads(s.guest, s.film, still, song, copy)).toMatchObject([{ state: 'stored' }, { state: 'drive', kind: 'original' }, { state: 'stored', kind: 'proxy' }]);
  // Nor is one an asset calls footage let in because another calls it a still.
  const both = await commitOf({ ...more, a: '3', ...kinds('fake', 'image', song) }, [second.commit]), film = await file('a film');
  expect((await pushed(s.member, s.film, second.commit, both)).status).toBe(200);
  expect(await downloads(s.guest, s.film, song)).toMatchObject([{ state: 'drive' }]);
  await send(s.member, s.film, film);
  expect(why(await pushed(s.member, s.film, both.commit, await commitOf({ ...more, a: '4', ...kinds('one', 'image', film), ...kinds('two', 'video', film) }, [both.commit])))).toEqual([422, 'proxies_only', 'two original']);
}));

/** Two days pass, for what is held for one, and long enough for bytes that are nobody's. */
async function later(data: Data, s: Studio) {
  await data.db.execute(sql`update workspace_media set leased_until = now() - interval '2 days' where leased_until is not null`);
  await data.db.execute(sql`update media_blobs set last_seen_at = now() - interval '90 days'`);
  await sweepStorage(data, s.env.MEDIA); await sweepStorage(data, s.env.MEDIA);
}

test('an upload begun before the push that names it an original isn’t let in when it is finished', () => withData(async (data) => {
  const s = await studio(data), full = await file('the full footage, long'), small = await file('small'), at = `/v2/projects/${s.film}/uploads`;
  await onlyProxies(s);
  const { body: { id } } = await s.member.ask('POST', at, { kind: 'media', sha: full.sha256, size: full.length });
  await s.member.request('PUT', `${at}/${id}/parts/1`, full.bytes, { 'content-length': String(full.length) });
  await send(s.member, s.film, small);
  expect((await pushed(s.member, s.film, null, await commitOf(asset('clip', named(full), small)), { driveMedia: [drive(full)] })).status).toBe(200);
  expect((await s.member.ask('POST', `${at}/${id}/finish`)).body.error).toMatchObject({ code: 'proxies_only', files: [{ sha256: full.sha256, why: 'original' }] });
  expect(await downloads(s.guest, s.film, full)).toMatchObject([{ state: 'drive' }]);
  // It is gone, and counts no more.
  expect((await s.member.ask('POST', `${at}/${id}/finish`)).status).toBe(404);
}));

test('footage sent and then left on a drive is nobody’s to take, and doesn’t stay', () => withData(async (data) => {
  const s = await studio(data), full = await file('the full footage, long'), film = await commitOf({ a: '1', ...asset('clip', named(full)) }), copy = await commitOf({ b: '1', ...asset('clip', named(full)) });
  await data.db.insert(projectGuests).values({ projectId: s.other, userId: s.stranger.id });
  await send(s.member, s.film, full);
  expect((await pushed(s.member, s.film, null, film, { driveMedia: [drive(full)] })).status).toBe(200);
  // Not by a copy of the project elsewhere that says nothing of it, before its bytes go or after.
  const refused = { code: 'objects_missing', media: [full.sha256] };
  expect((await pushed(s.owner, s.other, null, copy)).body.error).toMatchObject(refused);
  await later(data, s);
  expect(await data.db.execute(sql`select 1 from workspace_media`)).toMatchObject({ rows: [] });
  expect((await pushed(s.owner, s.other, null, copy)).body.error).toMatchObject(refused);
  expect(await downloads(s.stranger, s.other, full)).toMatchObject([{ state: 'unknown' }]);
}));

for (const as of ['another’s proxy', 'a comment’s file']) test(`a file the project had as ${as} is an original once an asset says so`, () => withData(async (data) => {
  const s = await studio(data), full = await file('the full footage, long'), one = await file('one that is much longer than the other footage'), small = await file('small');
  await onlyProxies(s);
  await send(s.member, s.film, full, small);
  const proxy = as === 'another’s proxy', first = await commitOf(proxy ? asset('one', named(one), full) : { 'comments/c.json': JSON.stringify({ kind: 'comment', id: 'c', value: { files: [{ sha256: full.sha256 }] } }) });
  expect((await pushed(s.member, s.film, null, first, proxy ? { driveMedia: [drive(one)] } : {})).status).toBe(200);
  expect(why(await pushed(s.member, s.film, first.commit, await commitOf(asset('clip', named(full), small), [first.commit])))).toEqual([422, 'proxies_only', 'clip.mov original']);
}));

test('an original whose bytes were taken out and are gone holds up no later version', () => withData(async (data) => {
  const s = await studio(data), full = await file('the full footage, long'), film = await commitOf({ a: '1', ...asset('clip', named(full)) });
  await send(s.member, s.film, full);
  await pushed(s.member, s.film, null, film);
  await data.db.execute(sql`update project_media set state = 'removed'`);
  await data.db.execute(sql`update workspace_media set removed_at = now()`);
  await onlyProxies(s);
  expect((await pushed(s.member, s.film, film.commit, await commitOf({ a: '2', ...asset('clip', named(full)) }, [film.commit]))).status).toBe(200);
  expect(await downloads(s.member, s.film, full)).toMatchObject([{ state: 'removed' }]);
}));

test('a guest who names footage they weren’t shown is answered as for any other file', () => withData(async (data) => {
  const s = await studio(data), at = `/v2/projects/${s.film}`, mine = 'c1111111-0000-4000-8000-000000000000', rig = extensionId(2), r1 = await lineOf(source('rig', 'secret'));
  const [full, small, open, nobodys] = await Promise.all(['the full footage, long', 'small', 'footage of the first cut', 'never sent'].map(file)) as [File, File, File, File];
  await onlyProxies(s);
  await send(s.owner, s.film, small);
  const first = await commitOf({ a: '1', ...asset('open', named(open), small) });
  expect((await pushed(s.owner, s.film, null, first, { driveMedia: [drive(open)] })).status).toBe(200);
  const waits = await commitOf({ a: '1', ...asset('open', named(open), small), ...asset('clip', named(full), small), ...lock({ [rig]: { id: 'rig', tree: r1.tree } }) }, [first.commit]);
  expect((await pushed(s.member, s.film, first.commit, waits, { also: r1.objects, extensions: [{ id: rig, extensionId: 'rig', from: null, to: r1.commit }], withhold: true, driveMedia: [drive(full)] })).status).toBe(200);
  expect(await downloads(s.guest, s.film, full)).toEqual([{ sha256: full.sha256, state: 'unknown' }]);
  await s.guest.ask('POST', `${at}/branches`, { id: mine, name: 'Mine', from: first.commit });
  const start = async ({ sha256, length }: File, who = s.guest) => { const { status, body } = await who.ask('POST', `${at}/uploads`, { kind: 'media', sha: sha256, size: length }); return [status, body.error?.code ?? body.state]; };
  const names = async (one: File) => { const made = await commitOf(asset('mine', named(one)), [first.commit]); await s.guest.send(s.film, made.objects); return why(await s.guest.ask('POST', `${at}/branches/${mine}/push`, { from: first.commit, to: made.commit })); };
  expect([await start(full), await names(full)]).toEqual([await start(nobodys), await names(nobodys)]);
  expect(await names(full)).toEqual([422, 'proxies_only', 'mine.mov original']);
  // What they were shown they are told of, and a member is told of it all.
  expect([await start(open), await start(full, s.member)]).toEqual([[422, 'proxies_only'], [422, 'proxies_only']]);
  expect(await names(open)).toEqual([200, undefined]);
  // Its bytes are still no way in.
  expect((await send(s.guest, s.film, full)).body.error.code).toBe('proxies_only');
}));
