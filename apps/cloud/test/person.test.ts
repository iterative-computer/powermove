import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { PersonKeys, PERSON_HEADER } from '@powermove/registry/wire';
import { personChallenges, personKeys } from '../src/db/schema';
import { withData } from './db';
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
  expect(outbox.at(-1)!.subject).toBe('A Mac can now approve things for you');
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
  expect(outbox.at(-1)!.subject).toBe('A Mac is asking to approve things for you');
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
