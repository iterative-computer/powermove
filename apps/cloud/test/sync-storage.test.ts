import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { encodeLoose, encodeTree, hexToBytes, sha256Hex } from '@powermove/registry/git';
import { runGc } from '../src/gc';
import { rowsOf } from '../src/db/list';
import { objects as objectRows, projectGuests, uploads, workspaceMembers } from '../src/db/schema';
import { comingMedia } from '../src/media/store';
import { usage } from '../src/storage';
import { withData } from './db';
import { bytesOf, commitOf, folder, mediaForm, object, objectForm, pushed, studio, type Obj, type Studio } from './sync-fixture';
import type { Data } from '../src/db/client';
import type { FakeR2 } from './r2';

const missing = (who: Studio['owner'], project: string, objects: Obj[], media: string[] = []) =>
  who.ask('POST', `/v2/projects/${project}/missing`, { objects: objects.map((o) => o.sha), media }).then((r) => r.body);
const age = (data: Data, table: string, column: string, by = '25 hours') => data.db.execute(sql.raw(`update ${table} set ${column} = ${column} - interval '${by}' where ${column} is not null`));

test('what arrives is stored for whoever sent it, and naming a hash shows nothing', () => withData(async (data) => {
  const s = await studio(data), { objects } = await folder({ 'project.json': '{"kind":"project"}', 'comps/a/comp.json': '{}' });
  expect(await s.owner.send(s.film, objects)).toEqual({ status: 200, body: { stored: expect.arrayContaining(objects.map((o) => o.sha)), rejected: [] } });
  // The workspace has them, so its members needn't send them for any project; a guest must, even in the same project.
  expect((await missing(s.member, s.other, objects)).objects).toEqual([]);
  expect((await missing(s.guest, s.film, objects)).objects.sort()).toEqual(objects.map((o) => o.sha).sort());
  expect((await s.guest.send(s.film, objects)).status).toBe(200);
  expect((await missing(s.guest, s.film, objects)).objects).toEqual([]);
  // Nobody else is even told that the project exists.
  expect(await s.guest.ask('POST', `/v2/projects/${s.other}/missing`, { objects: [] })).toEqual({ status: 404, body: { error: { code: 'not_found' } } });
  expect((await s.stranger.send(s.film, objects)).status).toBe(404);
  // What a workspace holds is no help to someone publishing to the Store.
  expect(await s.owner.ask('POST', '/v1/objects/missing', { shas: [objects[0]!.sha] })).toEqual({ status: 200, body: { missing: [objects[0]!.sha] } });
  // Someone taken out reads and sends nothing from then on.
  await data.db.delete(projectGuests); await data.db.delete(workspaceMembers).where(sql`user_id = ${s.member.id}`);
  for (const who of [s.guest, s.member]) for (const path of ['missing', 'objects']) expect((await who.ask('POST', `/v2/projects/${s.film}/${path}`, {})).status).toBe(404);
}));

test('trees that could trick a Mac are refused, and a wrong hash is never stored', () => withData(async (data) => {
  const s = await studio(data), file = await object('blob', bytesOf('x')), raw = (entries: [string, string][]) => Uint8Array.from(entries.flatMap(([mode, name]) => [...bytesOf(`${mode} ${name}\0`), ...hexToBytes(file.sha)]));
  const names = [['..'], ['.'], ['.git'], ['.GIT'], ['.g\u200cit'], ['git~1'], ['a\\b'], ['a\u0001b'], ['Glow.js', 'glow.js'], ['caf\u00e9', 'cafe\u0301'], ['node_modules']];
  const tricks = await Promise.all(names.map((some) => object('tree', encodeTree(some.map((name) => ({ mode: '100644', name, sha: file.sha }))))));
  const link = await object('tree', raw([['120000', 'link']])), module = await object('tree', raw([['160000', 'module']])), slash = await object('tree', raw([['100644', 'a/b']]));
  const program = await object('tree', encodeTree([{ mode: '100755', name: 'build.sh', sha: file.sha }]));
  const { body } = await s.owner.send(s.film, [...tricks, link, module, slash, program]);
  expect(body.stored).toEqual([program.sha]);
  expect(Object.fromEntries(body.rejected.map((r: { sha: string; code: string }) => [r.sha, r.code]))).toEqual({
    ...Object.fromEntries(tricks.map((t) => [t.sha, 'bad_tree'])), [link.sha]: 'bad_object', [module.sha]: 'bad_object', [slash.sha]: 'bad_object',
  });
  const wrong = { ...file, sha: 'a'.repeat(40) };
  expect((await s.owner.send(s.film, [wrong])).body).toEqual({ stored: [], rejected: [{ sha: wrong.sha, code: 'hash_mismatch' }] });
  expect((await missing(s.owner, s.film, [wrong])).objects).toEqual([wrong.sha]);
  // The Store's own upload still takes neither an executable nor any of these.
  expect((await s.owner.ask('POST', '/v1/objects', await objectForm([program]))).body.rejected).toEqual([{ sha: program.sha, code: 'bad_object' }]);
}));

test('small media is checked, kept once, and never found by its hash', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('clip'), sha = await sha256Hex(clip), path = `/v2/projects/${s.film}/media`;
  expect((await s.owner.ask('POST', path, await mediaForm([clip]))).body).toEqual({ stored: [sha], rejected: [] });
  expect((await missing(s.member, s.other, [], [sha])).media).toEqual([]);
  // Sent and in no version yet, it is not the project's guests' to hear of.
  expect((await missing(s.guest, s.film, [], [sha])).media).toEqual([sha]);
  const lie = new FormData(); lie.append('b'.repeat(64), new Blob(['clip']), 'file');
  expect((await s.owner.ask('POST', path, lie)).body).toEqual({ stored: [], rejected: [{ sha256: 'b'.repeat(64), code: 'hash_mismatch' }] });
  // Sent again it is still one file, and counts once.
  await s.guest.ask('POST', path, await mediaForm([clip]));
  expect((await missing(s.guest, s.film, [], [sha])).media).toEqual([]);
  expect((await (s.env.MEDIA as FakeR2).list()).objects.length).toBe(1);
  expect((await usage(data.db, s.workspace)).used).toBe(4);
  // A guest of one project learns nothing of a file only another holds.
  const secret = bytesOf('secret'), other = await sha256Hex(secret);
  await s.owner.ask('POST', `/v2/projects/${s.other}/media`, await mediaForm([secret]));
  expect((await missing(s.guest, s.film, [], [other])).media).toEqual([other]);
}));

test('a large file goes up in parts, goes on after an interruption, and is hashed before it counts as sent', () => withData(async (data) => {
  const s = await studio(data), size = 40 * 1024 * 1024, bytes = new Uint8Array(size).map((_, i) => i * 31 >> 7), sha = await sha256Hex(bytes);
  const base = `/v2/projects/${s.film}/uploads`, start = () => s.member.ask('POST', base, { kind: 'media', sha, size }).then((r) => r.body);
  const first = await start();
  expect(first).toMatchObject({ state: 'open', partCount: 3, partBytes: 16 * 1024 * 1024, parts: [] });
  const part = (n: number) => { const b = bytes.subarray((n - 1) * first.partBytes, n * first.partBytes); return s.member.request('PUT', `${base}/${first.id}/parts/${n}`, b, { 'content-length': String(b.length) }); };
  expect((await part(3)).status).toBe(204);
  expect((await part(1)).status).toBe(204);
  expect((await s.member.request('PUT', `${base}/${first.id}/parts/2`, bytesOf('short'), { 'content-length': '5' })).status).toBe(400);
  expect((await usage(data.db, s.workspace))).toEqual({ used: size, held: 0, uploading: size });
  // The app quit here. Starting again finds the same upload.
  expect(await start()).toMatchObject({ id: first.id, parts: [1, 3] });
  expect(await s.member.ask('POST', `${base}/${first.id}/finish`)).toEqual({ status: 409, body: { error: { code: 'parts_missing', parts: [2] } } });
  // It is theirs alone, and the file isn't there until it is whole.
  expect((await s.owner.ask('POST', `${base}/${first.id}/finish`)).status).toBe(404);
  expect((await missing(s.owner, s.film, [], [sha])).media).toEqual([sha]);
  await part(2);
  expect((await s.member.ask('POST', `${base}/${first.id}/finish`)).body).toEqual({ state: 'stored' });
  expect((await missing(s.owner, s.film, [], [sha])).media).toEqual([]);
  expect(await start()).toEqual({ state: 'stored' });
  expect(await usage(data.db, s.workspace)).toEqual({ used: size, held: 0, uploading: 0 });

  // Bytes that aren't what they were said to be are thrown away.
  const lie = await s.member.ask('POST', base, { kind: 'media', sha: 'c'.repeat(64), size: 4 });
  await s.member.request('PUT', `${base}/${lie.body.id}/parts/1`, bytesOf('lies'), { 'content-length': '4' });
  expect(await s.member.ask('POST', `${base}/${lie.body.id}/finish`)).toEqual({ status: 422, body: { error: { code: 'hash_mismatch' } } });
  expect((await missing(s.member, s.film, [], ['c'.repeat(64)])).media).toEqual(['c'.repeat(64)]);
  expect((await (s.env.MEDIA as FakeR2).list()).objects.length).toBe(1);
}));

test('a large git object goes up the same way, and is refused if it hides anything', () => withData(async (data) => {
  const s = await studio(data), base = `/v2/projects/${s.film}/uploads`;
  const send = async (sha: string, loose: Uint8Array) => {
    const { body } = await s.owner.ask('POST', base, { kind: 'object', sha, size: loose.length });
    if (body.state !== 'open') return body;
    await s.owner.request('PUT', `${base}/${body.id}/parts/1`, loose, { 'content-length': String(loose.length) });
    return (await s.owner.ask('POST', `${base}/${body.id}/finish`)).body;
  };
  const model = await object('blob', new Uint8Array(9 * 1024 * 1024).map((_, i) => i ^ i >> 9));
  expect(await send(model.sha, await encodeLoose('blob', model.body))).toEqual({ state: 'stored' });
  expect((await missing(s.member, s.film, [model])).objects).toEqual([]);
  expect(await send(model.sha, await encodeLoose('blob', model.body))).toEqual({ state: 'stored' });
  const [row] = await data.db.select().from(objectRows);
  expect(row).toMatchObject({ sha: model.sha, type: 'blob', size: model.body.length });
  const tree = await object('tree', encodeTree([{ mode: '100644', name: '.git', sha: model.sha }]));
  expect(await send(tree.sha, await encodeLoose('tree', tree.body))).toEqual({ error: { code: 'bad_tree' } });
  expect(await send('d'.repeat(40), await encodeLoose('blob', model.body))).toEqual({ error: { code: 'hash_mismatch' } });
  expect(await send('e'.repeat(40), bytesOf('nonsense'))).toEqual({ error: { code: 'bad_object' } });
  expect((await data.db.select().from(uploads)).length).toBe(0);
  expect((await (s.env.MEDIA as FakeR2).list()).objects.length).toBe(0);
}));

test('nothing more is stored past the plan, and one guest can’t fill it', () => withData(async (data) => {
  const s = await studio(data), path = `/v2/projects/${s.film}/uploads`, GB = 1_000_000_000, sha = (c: string) => c.repeat(64);
  const start = (who: Studio['owner'], c: string, size: number) => who.ask('POST', path, { kind: 'media', sha: sha(c), size });
  expect((await start(s.guest, 'a', 49 * GB)).status).toBe(200);
  // How much the workspace has is the members' to know.
  const full = await start(s.guest, 'b', 9 * GB);
  expect([full.status, full.body.error.code]).toEqual([413, 'guest_storage_full']);
  expect((await start(s.owner, 'b', 150 * GB)).status).toBe(200);
  expect((await start(s.owner, 'c', 100 * GB)).body.error).toMatchObject({ code: 'storage_full', needed: 100 * GB, used: 199 * GB });
  await data.db.execute(sql`update subscriptions set status = 'canceled'`);
  expect((await s.owner.send(s.film, [await object('blob', bytesOf('x'))]))).toMatchObject({ status: 402, body: { error: { code: 'plan_required' } } });
  expect((await s.guest.send(s.film, [await object('blob', bytesOf('x'))])).body.error).toMatchObject({ code: 'plan_required', used: 0, limit: 0 });
}));

test('what no push wanted goes after a day; what is kept stays whoever else lets go of it', () => withData(async (data) => {
  const s = await studio(data), { objects } = await folder({ 'a.json': 'a' }), clip = bytesOf('clip'), sha = await sha256Hex(clip);
  await s.owner.send(s.film, objects); await s.guest.send(s.film, objects);
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([clip]));
  await s.owner.ask('POST', `/v2/projects/${s.film}/uploads`, { kind: 'media', sha: 'a'.repeat(64), size: 5 });
  // One object is kept by the workspace for good, as a push makes it.
  await data.db.execute(sql`update workspace_objects set leased_until = null where sha = ${objects[0]!.sha}`);
  for (const [table, column] of [['objects', 'last_seen_at'], ['object_leases', 'expires_at']] as const) await age(data, table, column, '40 days');
  await runGc(data, s.env);
  expect((await missing(s.owner, s.film, objects, [sha]))).toEqual({ objects: [], media: [] });
  for (const [table, column] of [['workspace_objects', 'leased_until'], ['project_objects', 'leased_until'], ['workspace_media', 'leased_until'], ['project_media', 'leased_until'], ['media_blobs', 'last_seen_at'], ['uploads', 'expires_at']] as const) await age(data, table, column, '8 days');
  await runGc(data, s.env);
  expect((await missing(s.owner, s.film, objects, [sha]))).toEqual({ objects: objects.slice(1).map((o) => o.sha), media: [sha] });
  expect((await (s.env.OBJECTS as FakeR2).list()).objects.map((o) => o.key)).toEqual([`objects/${objects[0]!.sha}`]);
  expect((await (s.env.MEDIA as FakeR2).list()).objects).toEqual([]);
  expect((s.env.MEDIA as FakeR2).uploads.size).toBe(0);
  expect(rowsOf(await data.db.execute(sql`select 1 from project_objects union all select 1 from uploads union all select 1 from media_blobs`))).toEqual([]);
  // What was cleaned up can be sent again.
  expect((await s.owner.send(s.film, objects)).body.rejected).toEqual([]);
}));

test('what is held for 30 days is held as long when it is sent again and no push wants it, and is kept once one does', () => withData(async (data) => {
  const s = await studio(data), clip = bytesOf('clip'), sha = await sha256Hex(clip), asset = JSON.stringify({ kind: 'asset', id: 'a', media: { sha256: sha, length: 4 }, value: { name: 'a.mov' } });
  const send = (project: string) => mediaForm([clip]).then((form) => s.owner.ask('POST', `/v2/projects/${project}/media`, form)), finish = async () => (await s.owner.ask('POST', `/v2/projects/${s.film}/finish`)).body.removed;
  const restore = async () => (await s.owner.ask('POST', `/v2/workspaces/${s.workspace}/storage/restore`, { media: [sha] })).body.restored, used = () => usage(data.db, s.workspace);
  const days = async (by: number) => {
    for (const [table, columns] of Object.entries({ workspace_media: ['leased_until', 'removed_at'], project_media: ['leased_until'], media_blobs: ['last_seen_at'], workspace_objects: ['leased_until', 'dropped_at'], objects: ['last_seen_at'] })) for (const column of columns) await age(data, table, column, `${by} days`);
    await runGc(data, s.env);
  };
  const stored = async (project: string) => (await s.owner.ask('POST', `/v2/projects/${project}/downloads`, { media: [sha] })).body.media?.[0]?.state;
  const one = await commitOf({ 'assets/a.json': asset });
  await send(s.film); await pushed(s.owner, s.film, null, one);
  expect(await finish()).toEqual([sha]);
  const held = await used();
  expect(held.held).toBe(clip.length);
  expect(await comingMedia(data.db, s.workspace, [{ sha256: sha, size: 4 }])).toEqual({ bytes: 0, back: 4 });
  // There while the other project may still want it, and then held as it was, on the day it was going to go.
  await days(3); await send(s.other);
  expect([await stored(s.other), (await used()).held, (await used()).used]).toEqual(['stored', 0, held.used]);
  expect(await comingMedia(data.db, s.workspace, [{ sha256: sha, size: 4 }])).toEqual({ bytes: 0, back: 0 });
  await days(2);
  expect(await used()).toEqual(held);
  expect(await restore()).toEqual([sha]);
  await days(3);
  expect(await stored(s.film)).toBe('stored');
  // Put back while the other upload waits, it doesn't go with that.
  await finish(); await send(s.other);
  expect(await restore()).toEqual([sha]);
  await days(3);
  expect(await stored(s.film)).toBe('stored');
  // Sending it again and again holds it no longer.
  await finish(); await days(20); await send(s.other); await days(9.5);
  expect(await used()).toEqual(held);
  await send(s.other); await days(0.7);
  expect([await stored(s.other), (await used()).used]).toEqual(['stored', held.used]);
  await days(2);
  expect([await restore(), (await used()).held]).toEqual([[], 0]);
  // A project that takes it keeps it.
  await send(s.film); await finish(); await send(s.other);
  expect((await pushed(s.owner, s.other, null, one)).status).toBe(200);
  expect((await used()).held).toBe(0);
  await days(40);
  expect(await stored(s.other)).toBe('stored');
  expect((await s.owner.request('GET', (await s.owner.ask('POST', `/v2/projects/${s.other}/downloads`, { media: [sha] })).body.media[0].url)).status).toBe(200);

  // The same for what a project is made of.
  const root = await commitOf({ a: 'anew' }), here = async () => (await missing(s.member, s.film, one.objects)).objects.length, gone = await commitOf({ b: 'gone' }, [one.commit]);
  await pushed(s.owner, s.film, one.commit, gone);
  await s.owner.send(s.film, root.objects);
  expect((await s.owner.signed('start_history_again', { projectId: s.film, from: gone.commit, to: root.commit, extensions: [] }, 'POST', `/v2/projects/${s.film}/restart`, { from: gone.commit, to: root.commit })).status).toBe(200);
  const lost = async () => (await missing(s.member, s.film, gone.objects)).objects.length, before = await used();
  expect([await here(), await lost(), before.held > 0]).toEqual([0, gone.objects.length, true]);
  await days(5); await s.member.send(s.film, gone.objects);
  expect([await lost(), (await used()).held]).toEqual([0, 0]);
  await days(2);
  expect([await lost(), await used()]).toEqual([gone.objects.length, before]);
  await s.member.send(s.film, gone.objects); await days(22.5);
  expect(await used()).toEqual(before);
  // A guest's own, too, while someone else lets go of more.
  await s.guest.send(s.film, gone.objects); await days(0.7);
  const more = await commitOf({ a: 'and anew' });
  await s.owner.send(s.film, more.objects);
  expect((await s.owner.signed('start_history_again', { projectId: s.film, from: root.commit, to: more.commit, extensions: [] }, 'POST', `/v2/projects/${s.film}/restart`, { from: root.commit, to: more.commit })).status).toBe(200);
  expect([await lost(), (await missing(s.guest, s.film, gone.objects)).objects]).toEqual([0, []]);
  // A file of it that a new version has again is that version's.
  const back = await commitOf({ a: 'and anew', b: 'gone' }, [more.commit]);
  expect((await pushed(s.owner, s.film, more.commit, back)).status).toBe(200);
  await days(40);
  expect([(await missing(s.member, s.film, back.objects)).objects, (await used()).held]).toEqual([[], 0]);
}));
