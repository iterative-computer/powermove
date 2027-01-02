import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { PersonKeys, PERSON_HEADER } from '@powermove/registry/wire';
import { session } from '../src/db/auth-schema';
import { personChallenges, personKeys } from '../src/db/schema';
import { fingerprint } from '../src/person';
import { withData } from './db';
import { signInAgain } from './helpers';
import { loopsOf } from './loops';
import { cloud, code, mac, type Mac, type Someone } from './people-helpers';

const codeIn = (text: string) => text.match(/\b\d{6}\b/)![0];
const add = async (who: Someone, name = 'Studio Mac'): Promise<Mac> => {
  const key = await mac(), [status, body] = await who.call('POST', '/v2/person/keys', { name, publicKey: key.publicKey, syncKey: key.syncKey });
  expect(status).toBe(201);
  expect(PersonKeys.Add.Res.parse(body).state).toBe('asking');
  return { ...key, id: body.id };
};
const states = async (who: Someone) => PersonKeys.List.Res.parse((await who.call('GET', '/v2/person/keys'))[1]).items.map((key) => key.state);

test('a signature is good once, for its action and subject, from an approved Mac of the same account', () => withData(async (data) => {
  const { someone } = await cloud(data), jude = await someone('jude', { plan: 'aerolite' }), other = await someone('other', { plan: 'aerolite' });
  const film = await jude.project('film'), path = `/v2/projects/${film}/invites`, body = { to: 'alex@example.com' }, subject = { projectId: film, to: 'alex@example.com', extensions: [] };
  const refused = async (headers: Record<string, string>, sent: unknown = body) => code(await jude.call('POST', path, sent, headers));
  // The sign-in alone, which is all an agent can hold.
  expect(await refused({})).toEqual([403, 'person_required', 'missing']);
  expect(await refused({ [PERSON_HEADER]: 'nonsense' })).toEqual([403, 'person_required', 'missing']);
  // A key of its own, added with the sign-in.
  const agents = await add(jude, 'Agent');
  expect(await refused(await jude.proof('invite', subject, agents))).toEqual([403, 'person_required', 'unknown_key']);
  expect(await refused(await jude.proof('invite', subject, { ...agents, id: jude.mac.id }))).toEqual([403, 'person_required', 'signature']);
  // Another account's Mac, and another account's challenge.
  expect(await refused(await jude.proof('invite', subject, other.mac))).toEqual([403, 'person_required', 'unknown_key']);
  expect(await refused(await other.proof('invite', subject, { ...jude.mac }))).toEqual([403, 'person_required', 'challenge']);
  // A yes to something else.
  expect(await refused(await jude.proof('invite', { ...subject, to: 'sam@example.com' }))).toEqual([403, 'person_required', 'challenge']);
  expect(await refused(await jude.proof('make_owner', subject))).toEqual([403, 'person_required', 'challenge']);
  expect(await refused(await jude.proof('invite', subject), { to: 'eve@example.com' })).toEqual([403, 'person_required', 'challenge']);
  // Too late.
  const late = await jude.proof('invite', subject);
  await data.db.update(personChallenges).set({ expiresAt: new Date(Date.now() - 1) });
  expect(await refused(late)).toEqual([403, 'person_required', 'challenge']);
  // Once.
  const good = await jude.proof('invite', subject);
  expect((await jude.call('POST', path, body, good))[0]).toBe(201);
  expect(await refused(good)).toEqual([403, 'person_required', 'challenge']);
}));

test("the first key needs the mailed code; the sign-in alone can't make one count", () => withData(async (data) => {
  const { someone, outbox } = await cloud(data), jude = await someone('jude', { keyless: true }), other = await someone('other', { keyless: true });
  const key = await add(jude);
  expect((await jude.call('GET', '/v2/person/keys'))[1].codeApproves).toBe('now');
  expect(code(await jude.call('POST', `/v2/person/keys/${key.id}/approve`))).toEqual([403, 'person_required', 'missing']);
  expect(code(await other.call('POST', `/v2/person/keys/${key.id}/code`))).toEqual([404, 'not_found']);
  expect(code(await jude.call('POST', `/v2/person/keys/${key.id}/confirm`, { code: '000000' }))).toEqual([400, 'bad_code']);
  expect((await jude.call('POST', `/v2/person/keys/${key.id}/code`))[0]).toBe(204);
  expect(outbox.at(-1)).toMatchObject({ to: jude.email, subject: 'Your Powermove approval code' });
  const sent = codeIn(outbox.at(-1)!.text);
  // The code is for that key: not for one the agent added beside it.
  const agents = await add(jude, 'Agent');
  expect(code(await jude.call('POST', `/v2/person/keys/${agents.id}/confirm`, { code: sent }))).toEqual([400, 'bad_code']);
  const [status, approved] = await jude.call('POST', `/v2/person/keys/${key.id}/confirm`, { code: sent });
  expect([status, approved.state, approved.recovered]).toEqual([200, 'approved', false]);
  expect(await states(jude)).toEqual(['approved', 'asking']);
  expect(outbox.at(-1)!.subject).toBe('A computer can now approve things for you');
  expect(await jude.notices()).toEqual(['mac_approved']);
  // The same key again is the one that is there.
  expect((await jude.call('POST', '/v2/person/keys', { name: 'Again', publicKey: key.publicKey, syncKey: key.syncKey }))[1].id).toBe(key.id);
  // With another key to sync with it is another Mac, by another fingerprint, and nobody let it in.
  const [, swapped] = await jude.call('POST', '/v2/person/keys', { name: 'Again', publicKey: key.publicKey, syncKey: (await mac()).syncKey });
  expect([swapped.state, swapped.id === key.id, swapped.fingerprint === approved.fingerprint]).toEqual(['asking', false, false]);
  expect(code(await jude.call('POST', '/v2/person/keys', { name: 'Bad', publicKey: 'A'.repeat(87) }))).toEqual([400, 'bad_request']);
}));

test('a code takes five guesses, and a day only so many codes', () => withData(async (data) => {
  const { someone, outbox } = await cloud(data), jude = await someone('jude', { keyless: true }), key = await add(jude);
  await jude.call('POST', `/v2/person/keys/${key.id}/code`);
  const sent = codeIn(outbox.at(-1)!.text), wrong = sent === '111111' ? '222222' : '111111';
  for (let i = 0; i < 5; i++) expect((await jude.call('POST', `/v2/person/keys/${key.id}/confirm`, { code: wrong }))[0]).toBe(400);
  expect(code(await jude.call('POST', `/v2/person/keys/${key.id}/confirm`, { code: sent }))).toEqual([400, 'bad_code']);
  for (let i = 0; i < 4; i++) expect((await jude.call('POST', `/v2/person/keys/${key.id}/code`))[0]).toBe(204);
  expect(code(await jude.call('POST', `/v2/person/keys/${key.id}/code`))).toEqual([429, 'rate_limited']);
}));

test('an address that was blocked gets its code all the same, or is told that none can come', () => withData(async (data) => {
  const { someone, env, outbox } = await cloud(data), loops = loopsOf(env), jude = await someone('jude', { keyless: true }), key = await add(jude), ask = () => jude.call('POST', `/v2/person/keys/${key.id}/code`);
  loops.blocked.add('jude@example.com');
  expect((await ask())[0]).toBe(204);
  expect([loops.lifted, outbox.length]).toEqual([['jude@example.com'], 1]);
  loops.blocked.add('jude@example.com');
  expect(code(await ask())).toEqual([422, 'email_blocked']);
  expect([loops.lifted.length, outbox.length]).toEqual([1, 1]);
}));

test('a second Mac is approved from the first, by its fingerprint', () => withData(async (data) => {
  const { someone } = await cloud(data), jude = await someone('jude'), second = await add(jude, 'Laptop');
  const [, list] = await jude.call('GET', '/v2/person/keys'), { fingerprint } = list.items.find((key: { id: string }) => key.id === second.id);
  expect(await jude.notices()).toEqual(['mac_asking']);
  const approve = (subject: Record<string, string>, by?: Mac) => jude.proof('approve_mac', subject, by).then((proof) => jude.call('POST', `/v2/person/keys/${second.id}/approve`, undefined, proof));
  expect(code(await approve({ keyId: second.id, fingerprint }, second))).toEqual([403, 'person_required', 'unknown_key']);
  expect(code(await approve({ keyId: second.id, fingerprint: '000000000000' }))).toEqual([403, 'person_required', 'challenge']);
  expect((await approve({ keyId: second.id, fingerprint }))[1].state).toBe('approved');
  // Now it speaks for the person too, and a removed one doesn't.
  const first = list.items.find((key: { id: string }) => key.id === jude.mac.id);
  const remove = { keyId: first.id, fingerprint: first.fingerprint };
  expect((await jude.call('DELETE', `/v2/person/keys/${first.id}`))[0]).toBe(403);
  expect((await jude.call('DELETE', `/v2/person/keys/${first.id}`, undefined, await jude.proof('remove_mac', remove, second)))[0]).toBe(204);
  expect(code(await approve({ keyId: second.id, fingerprint }))).toEqual([403, 'person_required', 'unknown_key']);
}));

test('recovering by mail waits, every approved Mac can refuse it, and removing the keys skips nothing', () => withData(async (data) => {
  const { someone, outbox } = await cloud(data), jude = await someone('jude', { plan: 'aerolite' }), film = await jude.project('film');
  const recover = async (name: string) => {
    const key = await add(jude, name);
    await jude.call('POST', `/v2/person/keys/${key.id}/code`);
    const [, body] = await jude.call('POST', `/v2/person/keys/${key.id}/confirm`, { code: codeIn(outbox.at(-1)!.text) });
    expect([body.state, body.recovered]).toEqual(['waiting', true]);
    expect(new Date(body.usableAt).getTime() - Date.now()).toBeGreaterThan(2.9 * 86400000);
    return { key, fingerprint: body.fingerprint as string };
  };
  const invite = async (key: Mac) => jude.call('POST', `/v2/projects/${film}/invites`, { to: 'a@example.com' }, await jude.proof('invite', { projectId: film, to: 'a@example.com', extensions: [] }, key));
  const thief = await recover('Thief');
  expect(outbox.at(-1)!.subject).toBe('A computer is asking to approve things for you');
  expect(code(await invite(thief.key))).toEqual([403, 'person_required', 'unknown_key']);
  expect((await jude.call('DELETE', `/v2/person/keys/${thief.key.id}`, undefined, await jude.proof('remove_mac', { keyId: thief.key.id, fingerprint: thief.fingerprint })))[0]).toBe(204);
  expect(await states(jude)).toEqual(['approved']);
  // The last key is gone, and a new one still waits.
  await data.db.update(personKeys).set({ endedAt: new Date() }).where(eq(personKeys.id, jude.mac.id));
  const back = await recover('New Mac');
  await data.db.update(personKeys).set({ usableAt: new Date(Date.now() - 1000) }).where(eq(personKeys.id, back.key.id));
  expect(await states(jude)).toEqual(['approved']);
  expect((await invite(back.key))[0]).toBe(201);
}));

/** An account on two Macs: the one it was made on, and a laptop signed in on its own, whose key the first approved. */
async function twoMacs(data: Parameters<typeof cloud>[0]) {
  const { env, someone, outbox } = await cloud(data), jude = await someone('jude', { plan: 'aerolite' }), { id, headers } = await signInAgain(data, env, jude.id);
  const laptop: Pick<Someone, 'call'> = { call: (method, path, body, more = {}) => jude.call(method, path, body, { ...headers, ...more }) };
  const key = await add(laptop as Someone, 'Laptop');
  await data.db.update(personKeys).set({ usableAt: new Date(Date.now() - 1000) }).where(eq(personKeys.id, key.id));
  const at = async (keyId: string) => (await data.db.select().from(personKeys).where(eq(personKeys.id, keyId)))[0]!;
  const remove = async (keyId: string, by: Mac = jude.mac, from: Pick<Someone, 'call'> = jude) =>
    (await from.call('DELETE', `/v2/person/keys/${keyId}`, undefined, await jude.proof('remove_mac', { keyId, fingerprint: await fingerprint(await at(keyId)) }, by)))[0];
  const signedIn = async (who: Pick<Someone, 'call'>) => (await who.call('GET', '/v2/workspaces'))[0] === 200;
  return { env, outbox, jude, laptop: { ...laptop, key, session: id }, at, remove, signedIn };
}

test('removing a Mac signs it out, and refusing one that asks does too', () => withData(async (data) => {
  const { env, jude, laptop, remove, signedIn, at } = await twoMacs(data);
  expect((await at(laptop.key.id)).sessionId).toBe(laptop.session);
  expect(await remove(laptop.key.id)).toBe(204);
  expect([await signedIn(jude), await signedIn(laptop)]).toEqual([true, false]);
  expect(code(await laptop.call('GET', '/v2/workspaces'))).toEqual([401, 'unauthorized']);
  const { headers } = await signInAgain(data, env, jude.id), asking = { call: (method: string, path: string, body?: unknown) => jude.call(method, path, body, headers) };
  const key = await add(asking as Someone, 'Somebody');
  expect(await remove(key.id)).toBe(204);
  expect([await signedIn(jude), await signedIn(asking)]).toEqual([true, false]);
}));

test('the Mac that removes itself stays signed in, and can ask again', () => withData(async (data) => {
  const { jude, laptop, remove, signedIn } = await twoMacs(data);
  expect(await remove(laptop.key.id, laptop.key, laptop)).toBe(204);
  expect([await signedIn(jude), await signedIn(laptop)]).toEqual([true, true]);
  await add(laptop as unknown as Someone, 'Laptop');
}));

test('a Mac is on the sign-in it last signed something with; one nobody knows of is only removed', () => withData(async (data) => {
  const { env, jude, laptop, remove, signedIn, at } = await twoMacs(data);
  // From before it was noted.
  await data.db.update(personKeys).set({ sessionId: null });
  await laptop.call('POST', `/v2/workspaces/${jude.own}/library/start`, { readers: [] }, await jude.proof('sync_library', { workspaceId: jude.own, readers: [] }, laptop.key));
  expect((await at(laptop.key.id)).sessionId).toBe(laptop.session);
  // What a Mac signs without asking says it as well.
  await data.db.update(personKeys).set({ sessionId: null });
  const path = `/v2/workspaces/${jude.own}/library/push`, push = { extensions: [] };
  await laptop.call('POST', path, push, await laptop.key.moves(jude.id, 'POST', path, push));
  expect((await at(laptop.key.id)).sessionId).toBe(laptop.session);
  // Signed out by itself its key stays, and is on whichever sign-in it comes back with.
  expect((await laptop.call('POST', '/v1/auth/sign-out'))[0]).toBe(200);
  expect(await at(laptop.key.id)).toMatchObject({ sessionId: null, endedAt: null });
  const next = await signInAgain(data, env, jude.id), back = { call: (method: string, path: string, body?: unknown, more: Record<string, string> = {}) => jude.call(method, path, body, { ...next.headers, ...more }) };
  const same = { name: 'Laptop', publicKey: laptop.key.publicKey, syncKey: laptop.key.syncKey };
  expect((await back.call('POST', '/v2/person/keys', same))[1].id).toBe(laptop.key.id);
  expect((await at(laptop.key.id)).sessionId).toBe(next.id);
  // Another sign-in that only names it takes nothing over.
  await jude.call('POST', '/v2/person/keys', same);
  expect((await at(laptop.key.id)).sessionId).toBe(next.id);
  await data.db.update(personKeys).set({ sessionId: null });
  expect(await remove(laptop.key.id)).toBe(204);
  expect([await signedIn(jude), await signedIn(back)]).toEqual([true, true]);
  expect(await states(jude)).toEqual(['approved']);
}));

test('after recovering by mail the lost Macs can be removed, which signs them out; a deleted account leaves none', () => withData(async (data) => {
  const { env, outbox, jude, laptop, remove, signedIn, at } = await twoMacs(data), { headers } = await signInAgain(data, env, jude.id);
  const found = { call: (method: string, path: string, body?: unknown, more: Record<string, string> = {}) => jude.call(method, path, body, { ...headers, ...more }) };
  const key = await add(found as Someone, 'New Mac');
  await found.call('POST', `/v2/person/keys/${key.id}/code`);
  await found.call('POST', `/v2/person/keys/${key.id}/confirm`, { code: codeIn(outbox.at(-1)!.text) });
  // While it waits it can end nobody's sign-in, and the others can still refuse it.
  expect(await remove(laptop.key.id, key, found)).toBe(403);
  expect(await signedIn(laptop)).toBe(true);
  await data.db.update(personKeys).set({ usableAt: new Date(Date.now() - 1000) }).where(eq(personKeys.id, key.id));
  expect(await remove(laptop.key.id, key, found)).toBe(204);
  expect([await signedIn(laptop), await signedIn(found)]).toEqual([false, true]);
  expect((await at(key.id)).endedAt).toBeNull();
  expect((await found.call('DELETE', '/v1/me'))[0]).toBe(204);
  expect([await data.db.$count(personKeys), await data.db.$count(session)]).toEqual([0, 0]);
}));
