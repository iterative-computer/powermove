/* The one avatar of an account: picked by the database once, changed only by its person, and sent wherever they are named. */
import { deflateSync } from 'node:zlib';
import { expect, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { Avatar, FACE_COLOURS, FACES } from '@powermove/registry/wire';
import { accountPhotos, user } from '../src/db/auth-schema';
import { setAvatar } from '../src/avatar';
import type { Data, Db } from '../src/db/client';
import { withData } from './db';
import { cloud } from './people-helpers';
import { avatarOf, commitOf, pushed, settings, studio } from './sync-fixture';

const chunk = (type: string, body: Uint8Array) => { const named = Buffer.concat([Buffer.from(type), body]), out = Buffer.alloc(body.length + 12); out.writeUInt32BE(body.length); named.copy(out, 4); out.writeUInt32BE(Bun.hash.crc32(named), named.length + 4); return out; };
const header = (width: number, height: number) => { const ihdr = Buffer.alloc(13); ihdr.writeUInt32BE(width); ihdr.writeUInt32BE(height, 4); ihdr[8] = 8; ihdr[9] = 2; return chunk('IHDR', ihdr); };
const pixels = (width: number, height: number, shade = 0) => chunk('IDAT', deflateSync(Buffer.alloc((width * 3 + 1) * height, shade && Buffer.from([0, ...Array(width * 3).fill(shade)]))));
const file = (...chunks: Buffer[]) => Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), ...chunks, chunk('IEND', Buffer.alloc(0))]);
const png = (width: number, height = width, shade = 0) => file(header(width, height), pixels(width, height, shade));
const photos = async (data: Data) => (await data.db.select({ userId: accountPhotos.userId }).from(accountPhotos)).map(({ userId }) => userId);

test('every account has a face from the moment it is there, whoever makes it, and never none', () => withData(async ({ db }) => {
  // As a server that knows nothing of avatars makes them, and as the column finds those that are there already.
  await db.execute(sql`insert into "user" (id, name, email) select 'u' || n, 'Someone', n || '@example.com' from generate_series(1, 400) n`);
  const made = await db.select({ avatar: user.avatar }).from(user);
  const seen = (of: 'face' | 'colour') => new Set(made.map(({ avatar }) => (avatar as Record<string, string>)[of]!));
  for (const { avatar } of made) expect(Avatar.parse(avatar)).toEqual(avatar);
  expect([...seen('face')].sort()).toEqual([...FACES].sort());
  expect([...seen('colour')].sort()).toEqual([...FACE_COLOURS].sort());
  for (const none of [sql`null`, sql`'{}'::jsonb`, sql`'null'::jsonb`, sql`'{"face": "dizzy"}'::jsonb`]) expect(async () => { await db.execute(sql`update "user" set avatar = ${none} where id = 'u1'`); }).toThrow();
}));

test('it stays until its person changes it: a face, another one, or a photo', () => withData(async (data) => {
  const { someone } = await cloud(data), ana = await someone('ana'), bo = await someone('bo');
  const put = (body: unknown) => ana.call('PUT', '/v1/me/avatar', body), mine = async () => (await ana.call('GET', '/v1/me'))[1].user.avatar;
  const first = await avatarOf(data, ana.id), bos = await avatarOf(data, bo.id);
  expect(await mine()).toEqual(first);
  expect(await put({ face: 'dizzy', colour: 'red' })).toEqual([200, { avatar: { face: 'dizzy', colour: 'red' } }]);
  expect(await mine()).toEqual({ face: 'dizzy', colour: 'red' });
  let last = await mine();
  for (let i = 0; i < 25; i++) {
    const [status, { avatar }] = await put({ shuffle: true });
    expect([status, Avatar.safeParse(avatar).success]).toEqual([200, true]);
    expect(avatar).not.toEqual(last);
    last = avatar;
  }
  for (const wrong of [{}, { face: 'dizzy' }, { face: 'nobody', colour: 'red' }, { face: 'dizzy', colour: 'purple' }, { face: 'dizzy', colour: 'red', photo: 'AAAA' }, { photo: crypto.randomUUID() }, { shuffle: false }]) expect((await put(wrong))[0]).toBe(400);
  expect(await mine()).toEqual(last);
  expect(await avatarOf(data, bo.id)).toEqual(bos);
}));

test('another one is another one, even when the same comes up again', () => withData(async (data) => {
  const { someone } = await cloud(data), ana = await someone('ana'), had = { face: 'pip', colour: 'blue' } as const, other = { face: 'nova', colour: 'red' };
  await setAvatar(data, ana.id, had);
  let got: Avatar | undefined;
  // The database picks theirs twice before it picks another; all of it undone after.
  const twice = { ...data, tx: <T>(change: (tx: Db) => Promise<T>) => data.tx(async (tx) => {
    await tx.execute(sql`create temporary sequence picks`);
    await tx.execute(sql.raw(`alter table "user" alter avatar set default case when nextval('picks') < 3 then '${JSON.stringify(had)}'::jsonb else '${JSON.stringify(other)}'::jsonb end`));
    got = await change(tx) as Avatar;
    throw new Error('undone');
  }) };
  await expect(setAvatar(twice, ana.id, 'another')).rejects.toThrow('undone');
  expect(got).toEqual(other as Avatar);
}));

test('a photo is small, square and nothing but its pixels, and is gone once it is replaced or its account is', () => withData(async (data) => {
  const s = await studio(data), put = (photo: Uint8Array) => s.guest.bare('PUT', '/v1/me/avatar', { photo: Buffer.from(photo).toString('base64') });
  const before = await avatarOf(data, s.guest.id), head = header(8, 8), body = pixels(8, 8);
  const refused: Record<string, Uint8Array> = {
    'not square': png(8, 9), 'too large': png(257), 'too heavy': file(head, chunk('IDAT', Buffer.alloc(300 * 1024))), 'no picture': file(head), 'cut off': png(8).subarray(0, -6), 'no end': png(8).subarray(0, -12),
    'two sizes': file(head, header(4000, 4000), body), 'no PNG': Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"/>'), empty: new Uint8Array(0),
  };
  for (const [why, photo] of Object.entries(refused)) expect([why, (await put(photo)).status]).toEqual([why, 400]);
  expect((await put(new Uint8Array(400 * 1024))).status).toBe(413);
  expect([await avatarOf(data, s.guest.id), await photos(data)]).toEqual([before, []]);

  // Where it was taken stays with whoever took it.
  const told = await put(file(head, chunk('eXIf', Buffer.from('at home')), chunk('tEXt', Buffer.from('Author\0Someone')), body, chunk('tIME', Buffer.alloc(7))));
  expect(told).toEqual({ status: 200, body: { avatar: { photo: expect.any(String) } } });
  const id = told.body.avatar.photo as string, get = (id: string, headers = s.owner.headers as Record<string, string>) => s.app.request(`/v2/photos/${id}`, { headers }, s.env);
  const seen = await get(id);
  expect([seen.status, seen.headers.get('content-type'), seen.headers.get('x-content-type-options'), seen.headers.get('cache-control')]).toEqual([200, 'image/png', 'nosniff', 'private, no-store']);
  expect(Buffer.from(await seen.arrayBuffer())).toEqual(png(8));
  expect([(await get(id, {})).status, (await get(crypto.randomUUID())).status, (await get('me')).status]).toEqual([401, 404, 400]);

  // The largest there may be; the one before it is gone, and so is this one with a face, and the last with the account.
  const next = (await put(png(256, 256, 7))).body.avatar.photo as string;
  expect([next === id, (await get(id)).status, (await get(next)).status]).toEqual([false, 404, 200]);
  for (const face of [{ face: 'pip', colour: 'blue' }, { shuffle: true }]) {
    const { photo } = (await put(png(9))).body.avatar;
    expect(await photos(data)).toEqual([s.guest.id]);
    expect((await s.guest.bare('PUT', '/v1/me/avatar', face)).status).toBe(200);
    expect([(await get(photo)).status, await photos(data)]).toEqual([404, []]);
  }
  const { photo } = (await put(png(9))).body.avatar;
  expect((await s.guest.bare('DELETE', '/v1/me')).status).toBe(204);
  expect([(await get(photo)).status, await photos(data)]).toEqual([404, []]);
}));

test('it comes with the name, wherever someone is named, as it is now; what they signed in with has no part in it', () => withData(async (data) => {
  const s = await studio(data), film = `/v2/projects/${s.film}`, studioAt = `/v2/workspaces/${s.workspace}`;
  await data.db.update(user).set({ image: sql`'https://pictures.example/' || id` });
  const first = await commitOf({ a: '1' });
  expect((await pushed(s.guest, s.film, null, first)).status).toBe(200);
  expect((await s.guest.ask('POST', `${film}/branches`, { id: crypto.randomUUID(), name: 'Shorter', from: first.commit })).status).toBe(200);
  expect((await s.guest.ask('POST', `${film}/renders`, { id: crypto.randomUUID(), commit: first.commit, comp: 'main', to: s.owner.id, extensions: [], settings })).body.error ?? null).toBeNull();
  // Their photo, since all of that was written down.
  const { avatar } = (await s.guest.bare('PUT', '/v1/me/avatar', { photo: png(8).toString('base64') })).body;
  const people = new Map(await Promise.all([s.owner, s.member, s.guest].map(async ({ id }) => [id, await avatarOf(data, id)] as const)));
  expect(people.get(s.guest.id)).toEqual(avatar);

  /** Everyone named in an answer. */
  const named = (value: unknown): { id: string; avatar?: unknown }[] => typeof value !== 'object' || value === null ? [] :
    [...'name' in value && 'id' in value && people.has(value.id as string) ? [value as { id: string }] : [], ...Object.values(value).flatMap(named)];
  const places = [studioAt, `${studioAt}/activity`, '/v2/notices', `${film}/people`, `${film}/refs`, `${film}/history`, `${film}/people/versions`, `${film}/exposure`, `${film}/renders`, `${film}/renders/people`];
  for (const place of places) {
    const { status, body } = await s.owner.ask('GET', place), those = named(body);
    expect([place, status, those.length > 0]).toEqual([place, 200, true]);
    expect([place, those.map(({ avatar }) => avatar)]).toEqual([place, those.map(({ id }) => people.get(id)!)]);
    expect(JSON.stringify(body)).not.toContain('pictures.example');
  }
  // A closed account leaves its name in what was written down, and no avatar.
  expect((await s.guest.bare('DELETE', '/v1/me')).status).toBe(204);
  const left = [(await s.owner.ask('GET', '/v2/notices')).body, (await s.owner.ask('GET', `${studioAt}/activity`)).body].flatMap(named).filter(({ id }) => id === s.guest.id);
  expect(left.length).toBeGreaterThan(0);
  for (const one of left) expect(one).not.toHaveProperty('avatar');
}));
