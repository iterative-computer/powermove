import { and, eq } from 'drizzle-orm';
import { expect, test } from 'bun:test';
import { LIBRARY_MAC_HEADER, PERSON_HEADER, LibraryState } from '@powermove/registry/wire';
import type { Data } from '../src/db/client';
import { personKeys, projectExtensions, projectGuests, projects, subscriptions, workspaceMembers, workspaceObjects, workspaces } from '../src/db/schema';
import { fingerprint } from '../src/person';
import { withData } from './db';
import { mac } from './people-helpers';
import { commitOf, extensionId, lineOf, lock, objectForm, pushed, source, studio, type Made, type Obj, type Studio } from './sync-fixture';

type Who = Studio['owner'];
const code = ({ status, body }: { status: number; body: any }) => [status, body?.error?.code];
const [glow, rig, teamGlow, otherGlow] = [extensionId(1), extensionId(2), extensionId(3), extensionId(4)];

/** A workspace of someone's, on a plan, with a project in it: the one made with their account, or `another`. */
async function library(data: Data, who: Who, another: boolean, plan = 'aerolite') {
  const { db } = data, [workspace] = another ? await db.insert(workspaces).values({ name: `${who.name}'s other` }).returning() : await db.select().from(workspaces).where(eq(workspaces.defaultOf, who.id)), id = workspace!.id;
  if (another) await db.insert(workspaceMembers).values({ workspaceId: id, userId: who.id, role: 'owner' });
  const pay = (status: string) => db.insert(subscriptions).values({ id: `own-${id}`, userId: who.id, workspaceId: id, stripeCustomerId: `c-${id}`, stripePriceId: 'price', plan, status, currentPeriodStart: new Date(Date.now() - 86_400_000), currentPeriodEnd: new Date(Date.now() + 86_400_000), stripeUpdatedAt: new Date() })
    .onConflictDoUpdate({ target: subscriptions.id, set: { status } });
  await pay('active');
  const [home] = await db.insert(projects).values({ documentId: 'home', name: 'home', workspaceId: id, createdBy: who.id }).returning();
  return { id, home: home!.id, pay, ...macsIn(data, who, id) };
}
/** What someone's Macs do in a workspace's Library. */
function macsIn({ db }: Data, who: Who, id: string) {
  const at = `/v2/workspaces/${id}/library`;
  const send = async (objects: Obj[]) => {
    const { body } = await who.ask('POST', `${at}/objects`, await objectForm(objects));
    expect(body.rejected).toEqual([]);
  };
  const from = (key: Who['mac']) => {
    const header = (method: string, path: string, body: unknown, { as = who.id, time = Date.now() } = {}) => key.moves(as, method, path, body, time);
    const ask = async (path: string, body: unknown) => who.bare('POST', path, body, await header('POST', path, body));
    return { ...key, header, ask, push: (body: unknown) => ask(`${at}/push`, body) };
  };
  /** Another Mac of theirs, approved. */
  const newMac = async (name: string) => {
    const key = await mac(), [made] = await db.insert(personKeys).values({ userId: who.id, name, publicKey: key.publicKey, syncKey: key.syncKey, usableAt: new Date(Date.now() - 1000) }).returning();
    return from({ ...key, id: made!.id });
  };
  const start = (readers: string[] = []) => who.signed('sync_library', { workspaceId: id, readers }, 'POST', `${at}/start`, { readers }), stop = () => who.signed('stop_library_sync', { workspaceId: id }, 'POST', `${at}/stop`);
  return { at, send, desk: from(who.mac), newMac, start, stop, state: async (): Promise<LibraryState> => LibraryState.parse((await who.ask('GET', at)).body) };
}
/** Whether a person's Mac was let in yet. */
const approve = (data: Data, who: Who, yes: boolean) => data.db.update(personKeys).set({ usableAt: yes ? new Date(Date.now() - 1000) : null }).where(eq(personKeys.id, who.mac.id));
type Own = (data: Data, who: Who, plan?: 'aero') => ReturnType<typeof library>;
/** A rule for every workspace alike: once in the one made with the account, and once in another. */
const each = (rule: string, run: (data: Data, own: Own) => Promise<void>) => {
  for (const another of [false, true]) test(`${rule} (${another ? 'another workspace' : 'the one made with the account'})`, () => withData((data) => run(data, (data, who, plan) => library(data, who, another, plan))));
};
const move = (id: string, extension: string, from: Made | null, to: Made) => ({ id, extensionId: extension, from: from?.commit ?? null, to: to.commit });

each('a Library follows its person to a new Mac, and two that were apart merge', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), v1 = await lineOf(source('glow', '1'));
  const desk = me.desk;
  expect(await me.state()).toMatchObject({ on: true, included: true, macs: [{ id: desk.id, name: 'owner\'s Mac', fingerprint: await fingerprint(desk) }], extensions: [] });
  await me.send(v1.objects);
  const store = [{ repoId: crypto.randomUUID(), release: crypto.randomUUID(), edited: true }];
  const first = { extensions: [move(glow, 'glow', null, v1)], store: { from: 0, items: store } };
  const landed = await desk.push(first);
  expect(landed.body).toMatchObject({ extensions: [{ id: glow, commit: v1.commit, mac: { id: desk.id, asks: false }, removed: null }], store: { revision: 1, items: store, mac: { id: desk.id } } });
  // The answer got lost: the same again changes nothing.
  expect((await desk.push(first)).body).toEqual(landed.body);

  // A new Mac: everything is there to read, and it brings all of it.
  const laptop = await me.newMac('Laptop'), wanted = (await s.owner.ask('POST', `${me.at}/objects/list`, { want: [v1.commit] })).body.objects.map((o: { sha: string }) => o.sha);
  expect(wanted.sort()).toEqual([...new Set(v1.objects.map(({ sha }) => sha))].sort());
  expect((await s.owner.request('POST', `${me.at}/objects/fetch`, { objects: wanted })).status).toBe(200);
  expect((await me.state()).macs.map(({ name }) => name)).toEqual(['owner\'s Mac', 'Laptop']);

  // Both changed it while offline: the second is told where things are, and nothing of either is lost.
  const a = await lineOf(source('glow', '2a'), [v1.commit]), b = await lineOf(source('glow', '2b'), [v1.commit]);
  await me.send([...a.objects, ...b.objects]);
  expect((await desk.push({ extensions: [move(glow, 'glow', v1, a)] })).status).toBe(200);
  const late = await laptop.push({ extensions: [move(glow, 'glow', v1, b)], store: { from: 1, items: [] } });
  expect(code(late)).toEqual([409, 'library_moved']);
  expect(late.body.error.library).toMatchObject({ extensions: [{ commit: a.commit }], store: { revision: 1, items: store } });
  expect(code(await laptop.push({ extensions: [move(glow, 'glow', a, b)] }))).toEqual([409, 'not_forward']);
  const both = await lineOf(source('glow', '3'), [a.commit, b.commit]);
  await me.send(both.objects);
  expect((await laptop.push({ extensions: [move(glow, 'glow', a, both)] })).body.extensions[0]).toMatchObject({ commit: both.commit, mac: { name: 'Laptop' } });
  const history = (await s.owner.ask('GET', `${me.at}/extensions/${glow}/history`)).body.commits;
  expect(history.map((one: { commit: string }) => one.commit).sort()).toEqual([v1.commit, a.commit, b.commit, both.commit].sort());
  // The Store list the same way, whole.
  expect(code(await desk.push({ store: { from: 0, items: [] } }))).toEqual([409, 'library_moved']);

  // Taken out of the Library, from what this Mac last saw; the line stays, and a later version puts it back.
  expect(code(await desk.push({ removed: [{ id: glow, from: a.commit }] }))).toEqual([409, 'library_moved']);
  expect((await desk.push({ removed: [{ id: glow, from: both.commit }] })).body.extensions[0]).toMatchObject({ commit: both.commit, removed: { user: { id: s.owner.id }, as: 'owner' } });
  const back = await lineOf(source('glow', '4'), [both.commit]);
  await me.send(back.objects);
  expect((await desk.push({ extensions: [move(glow, 'glow', both, back)] })).body.extensions[0]).toMatchObject({ commit: back.commit, removed: null });
});

each('an approved Mac stands for what its person moved with the sign-in alone', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), v1 = await lineOf(source('glow', '1')), v2 = await lineOf(source('glow', '2'), [v1.commit]);
  await me.send([...v1.objects, ...v2.objects]);
  await approve(data, s.owner, false);
  for (const [from, to] of [[null, v1], [v1, v2]] as const) expect((await s.owner.bare('POST', `${me.at}/push`, { extensions: [move(glow, 'glow', from, to)] })).status).toBe(200);
  await approve(data, s.owner, true);
  const desk = me.desk, laptop = await me.newMac('Laptop'), same = { extensions: [move(glow, 'glow', v2, v2)] };
  expect((await me.state()).extensions[0]).toMatchObject({ commit: v2.commit, mac: null, yours: { commit: v2.commit, mac: null } });
  // Not with the sign-in alone, and an older version says nothing of the newest.
  expect(code(await s.owner.bare('POST', `${me.at}/push`, same))).toEqual([403, 'mac_required']);
  expect((await desk.push({ extensions: [move(glow, 'glow', v1, v1)] })).body.extensions[0].yours).toMatchObject({ commit: v2.commit, mac: null });
  expect((await desk.push(same)).body.extensions[0]).toMatchObject({ commit: v2.commit, yours: { commit: v2.commit, mac: { id: desk.id, asks: false } } });
  // Once one does, it stays that one's.
  expect((await laptop.push(same)).body.extensions[0].yours.mac.id).toBe(desk.id);
});

each('while a Library syncs its lines move only from an approved Mac, by whichever way', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), v1 = await lineOf(source('glow', '1')), v2 = await lineOf(source('glow', '2'), [v1.commit]);
  await me.send([...v1.objects, ...v2.objects]);
  const first = { extensions: [move(glow, 'glow', null, v1)] }, path = `${me.at}/push`;
  // The Store list runs on every Mac of theirs, so it never moves with the sign-in alone.
  expect(code(await s.owner.bare('POST', path, { store: { from: 0, items: [] } }))).toEqual([403, 'mac_required']);
  const desk = me.desk, theirs = macsIn(data, s.member, me.id).desk, unknown = await mac();
  for (const header of [
    {}, await desk.header('POST', path, { ...first, withhold: true }), await desk.header('POST', `${me.at}/stop`, first), await desk.header('PUT', path, first), await desk.header('POST', path, first, { time: Date.now() - 6 * 60_000 }),
    await desk.header('POST', path, first, { as: s.member.id }), await theirs.header('POST', path, first), await theirs.header('POST', path, first, { as: s.owner.id }), await unknown.moves(s.owner.id, 'POST', path, first),
  ]) expect(code(await s.owner.bare('POST', path, first, header))).toEqual([403, 'mac_required']);
  expect((await desk.push(first)).status).toBe(200);

  // A project of theirs moves the same line.
  const one = await commitOf(lock({ [glow]: { id: 'glow', tree: v2.tree } })), body = { from: null, to: one.commit, extensions: [move(glow, 'glow', v1, v2)] }, project = `/v2/projects/${me.home}`;
  await s.owner.send(me.home, one.objects);
  expect(code(await s.owner.bare('POST', `${project}/push`, body))).toEqual([403, 'mac_required']);
  expect((await me.state()).extensions[0]!.commit).toBe(v1.commit);
  expect((await desk.ask(`${project}/push`, body)).status).toBe(200);
  expect((await me.state()).extensions[0]).toMatchObject({ commit: v2.commit, mac: { id: desk.id } });
  // Starting its history again too, besides the person's yes.
  const again = await lineOf(source('glow', '2')), fresh = await commitOf(lock({ [glow]: { id: 'glow', tree: again.tree } }), [], undefined, 'Again');
  await s.owner.send(me.home, [...fresh.objects, ...again.objects]);
  const restart = { from: one.commit, to: fresh.commit, extensions: [move(glow, 'glow', v2, again)] };
  const unsigned = { [LIBRARY_MAC_HEADER]: '' };
  expect(code(await s.owner.signed('start_history_again', { projectId: me.home, from: one.commit, to: fresh.commit, extensions: [`${glow} ${v2.commit} ${again.commit}`] }, 'POST', `${project}/restart`, restart, unsigned))).toEqual([403, 'mac_required']);
  // What moves no line needs no Mac.
  const plain = await commitOf({ ...lock({ [glow]: { id: 'glow', tree: v2.tree } }), note: '' }, [one.commit]);
  expect((await pushed(s.owner, me.home, one.commit, plain)).status).toBe(200);

  // A Mac counts while its person key does.
  const spare = await me.newMac('Spare'), v3 = await lineOf(source('glow', '3'), [v2.commit]), next = { extensions: [move(glow, 'glow', v2, v3)] };
  await me.send(v3.objects);
  expect((await me.state()).macs.map(({ id }) => id)).toEqual([desk.id, spare.id]);
  await data.db.update(personKeys).set({ endedAt: new Date() }).where(eq(personKeys.id, spare.id));
  expect((await me.state()).macs.map(({ id }) => id)).toEqual([desk.id]);
  expect(code(await spare.push(next))).toEqual([403, 'mac_required']);
  // One let in by email is named as such on what it moved.
  await data.db.update(personKeys).set({ recovered: true }).where(eq(personKeys.id, desk.id));
  expect((await desk.push(next)).body.extensions[0].mac).toMatchObject({ id: desk.id, asks: true });

  // Stopped by a person only, on all their Macs: all of it stays, and whatever holds the sign-in moves its lines as before.
  expect(code(await s.owner.bare('POST', `${me.at}/stop`, {}))).toEqual([403, 'person_required']);
  expect((await me.stop()).body).toMatchObject({ on: false, macs: [{ id: desk.id }], extensions: [{ commit: v3.commit, mac: { name: 'owner\'s Mac' } }] });
  const v4 = await lineOf(source('glow', '4'), [v3.commit]), last = { extensions: [move(glow, 'glow', v3, v4)] }, after = await commitOf(lock({ [glow]: { id: 'glow', tree: v4.tree } }), [plain.commit]);
  await me.send(v4.objects);
  await s.owner.send(me.home, after.objects);
  expect((await s.owner.bare('POST', `${project}/push`, { from: plain.commit, to: after.commit, ...last })).status).toBe(200);
  // It says that no Mac vouched for it: none takes it by itself.
  expect((await me.state()).extensions[0]).toMatchObject({ commit: v4.commit, mac: null, yours: { commit: v4.commit, mac: null } });
});

each('sync is on until its person turns it off, and then until they turn it on', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), v1 = await lineOf(source('glow', '1')), first = { extensions: [move(glow, 'glow', null, v1)] }, path = `${me.at}/push`, bare = (door: string, body: unknown = {}) => s.owner.bare('POST', `${me.at}/${door}`, body);
  // On their first Mac nobody is asked anything: there is no other for whatever holds the sign-in to reach.
  await approve(data, s.owner, false);
  await me.send(v1.objects);
  expect(await me.state()).toMatchObject({ on: true, included: true, macs: [] });
  expect((await bare('push', first)).body.extensions[0]).toMatchObject({ commit: v1.commit, mac: null });
  expect((await bare('stop')).body.on).toBe(false);
  expect((await bare('start')).body.on).toBe(true);
  // From the first approved one on, it takes a person.
  await approve(data, s.owner, true);
  for (const door of ['stop', 'start']) expect(code(await bare(door))).toEqual([403, 'person_required']);
  expect((await me.stop()).body.on).toBe(false);

  // Off stays off: for a new Mac, over a plan that lapses and comes back, and in every answer.
  const laptop = await me.newMac('Laptop');
  await laptop.push({ extensions: [move(glow, 'glow', v1, v1)] });
  expect((await me.state()).on).toBe(false);
  await me.pay('canceled');
  expect(await me.state()).toMatchObject({ on: false, included: false });
  expect(code(await me.start())).toEqual([402, 'plan_required']);
  await me.pay('active');
  expect(await me.state()).toMatchObject({ on: false, included: true });
  expect(code(await s.owner.signed('sync_library', { workspaceId: s.workspace, readers: [] }, 'POST', `${me.at}/start`, { readers: [] }))).toEqual([403, 'person_required']);
  expect((await me.start()).body.on).toBe(true);
  // Each person's own, and each workspace's.
  await me.stop();
  await data.db.insert(workspaceMembers).values({ workspaceId: me.id, userId: s.member.id, role: 'member' });
  expect((await macsIn(data, s.member, me.id).state()).on).toBe(true);
  expect((await s.owner.ask('GET', `/v2/workspaces/${s.workspace}/library`)).body.on).toBe(true);
});

each('everyone in a workspace reads all of its Library, changes it and adds to it, until they are out of it', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner, 'aero'), room = `/v2/workspaces/${me.id}`, added = otherGlow;
  const v1 = await lineOf(source('glow', '1')), v2 = await lineOf(source('glow', '2'), [v1.commit]), v3 = await lineOf(source('glow', '3'), [v2.commit]), r1 = await lineOf(source('rig', '1')), n1 = await lineOf(source('new', '1'));
  const desk = me.desk;
  await me.send([...v1.objects, ...r1.objects]);
  expect((await desk.push({ extensions: [move(glow, 'glow', null, v1), move(rig, 'rig', null, r1)] })).status).toBe(200);

  // Someone is let in by a yes to all of it: which ones, and none that came or went since they were shown.
  const all = (await s.owner.ask('GET', room)).body.extensions;
  expect(all.map((one: { id: string }) => one.id).sort()).toEqual([glow, rig]);
  const invite = (extensions: string[]) => { const asked = { to: 'member@example.com', role: 'member' as const, extensions }; return s.owner.signed('invite', { workspaceId: me.id, ...asked }, 'POST', `${room}/invites`, asked); };
  for (const shown of [[], [glow], [glow, rig, added]]) expect(code(await invite(shown))).toEqual([409, 'changed']);
  const sent = (await invite([glow, rig])).body.invite;
  // They are named to whoever would sync it from then on, and read nothing yet.
  expect((await me.state()).people).toEqual([{ id: `invite:${sent.id}`, name: 'member@example.com', invited: true }]);
  expect(code(await s.member.ask('GET', me.at))).toEqual([404, 'not_found']);
  expect((await s.member.signed('accept_invite', { inviteId: sent.id }, 'POST', `/v2/invites/${sent.id}/accept`)).status).toBe(200);

  const them = macsIn(data, s.member, me.id), seen = await them.state();
  expect(seen).toMatchObject({ on: true, included: true, macs: [{ id: them.desk.id }], people: [{ id: s.owner.id, invited: false }], extensions: [{ id: glow, commit: v1.commit, by: { user: { id: s.owner.id }, as: 'owner' }, mac: null, yours: null }, { id: rig }] });
  // Whose Macs brought it is their own affair.
  expect(JSON.stringify(seen)).not.toContain('owner\'s Mac');
  expect(JSON.stringify(seen)).not.toContain(desk.id);
  const wanted = (await s.member.ask('POST', `${me.at}/objects/list`, { want: [v1.commit, r1.commit] })).body.objects.map((one: { sha: string }) => one.sha);
  expect((await s.member.request('POST', `${me.at}/objects/fetch`, { objects: wanted })).status).toBe(200);
  expect((await s.member.ask('GET', `${me.at}/extensions/${glow}/history`)).body.commits).toMatchObject([{ commit: v1.commit, mac: null }]);

  // Theirs reaches the owner as a change by somebody else: the newest, and not what their other Macs take by themselves.
  await them.send([...v2.objects, ...v3.objects, ...n1.objects]);
  const push = (body: unknown, yes?: string[]) => yes ? s.member.signed('share_extension', { workspaceId: me.id, extensions: yes }, 'POST', `${me.at}/push`, body) : s.member.ask('POST', `${me.at}/push`, body);
  expect((await push({ extensions: [move(glow, 'glow', v1, v2)] })).status).toBe(200);
  expect((await me.state()).extensions[0]).toMatchObject({ commit: v2.commit, by: { user: { id: s.member.id }, as: 'member' }, mac: null, yours: { commit: v1.commit, mac: { id: desk.id } } });
  // What the others would newly run or read needs their yes; what is taken out says by whom.
  const start = { extensions: [move(added, 'new', null, n1)] };
  expect((await push(start)).body.error).toMatchObject({ code: 'person_required', extensions: [`${added} ${n1.commit}`] });
  expect((await push(start, [`${added} ${n1.commit}`])).status).toBe(200);
  expect((await push({ removed: [{ id: rig, from: r1.commit }] })).status).toBe(200);
  expect((await me.state()).extensions.map((one) => [one.id, one.removed?.user?.id ?? null, one.yours?.commit ?? null])).toEqual([[glow, null, v1.commit], [added, null, null], [rig, s.member.id, r1.commit]]);
  // Turned off, it is on again with a yes that has the others in it in mind, for themselves alone.
  await them.stop();
  expect(code(await them.start())).toEqual([409, 'changed']);
  expect((await them.start([`${me.id} ${s.owner.id}`])).body.on).toBe(true);
  const laptop = await them.newMac('Laptop');
  expect((await laptop.push({ extensions: [move(glow, 'glow', v2, v3)] })).body.extensions[0]).toMatchObject({ mac: { id: laptop.id }, yours: { commit: v3.commit } });
  expect(await me.state()).toMatchObject({ macs: [{ id: desk.id }], extensions: [{ commit: v3.commit, mac: null, yours: { commit: v1.commit } }, {}, {}] });

  // A guest of a project here reads what it uses, and no Library.
  await data.db.insert(projectGuests).values({ projectId: me.home, userId: s.guest.id });
  const doors = async (who: Who) => Promise.all([
    who.ask('GET', me.at), who.ask('GET', `${me.at}/extensions/${glow}/history`), who.ask('POST', `${me.at}/objects/list`, { want: [v1.commit] }), who.ask('POST', `${me.at}/objects/fetch`, { objects: [v1.commit] }), who.ask('POST', `${me.at}/missing`, { objects: [v1.commit], media: [] }),
    who.ask('POST', `${me.at}/push`, { removed: [{ id: glow, from: v3.commit }] }), who.ask('GET', `${me.at}/links/${glow}/readers?otherWorkspaceId=${s.workspace}&otherId=${teamGlow}`), who.ask('GET', room), who.ask('GET', `${room}/projects`),
  ]);
  for (const answer of await doors(s.guest)) expect(code(answer)).toEqual([404, 'not_found']);

  // Out of it, whichever way: nothing more to read or move, by their Macs either. What they added stays.
  const rest = (await me.state()).extensions.map(({ id, commit }) => [id, commit]);
  expect((await s.owner.ask('DELETE', `${room}/members/${s.member.id}`)).status).toBe(204);
  for (const answer of [...await doors(s.member), await laptop.push({ removed: [{ id: glow, from: v3.commit }] })]) expect(code(answer)).toEqual([404, 'not_found']);
  expect((await me.state()).extensions.map(({ id, commit }) => [id, commit])).toEqual(rest);
  expect((await me.state()).people).toEqual([]);
  // Back in, what they left is there again.
  await data.db.insert(workspaceMembers).values({ workspaceId: me.id, userId: s.member.id, role: 'member' });
  expect((await them.state()).extensions.map(({ id, commit }) => [id, commit])).toEqual(rest);
  expect((await s.member.ask('POST', `${room}/leave`)).status).toBe(204);
  for (const answer of await doors(s.member)) expect(code(answer)).toEqual([404, 'not_found']);
});

each('a plan that lapsed stops the Library and loses nothing of it', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), v1 = await lineOf(source('glow', '1')), v2 = await lineOf(source('glow', '2'), [v1.commit]), desk = me.desk;
  await me.send([...v1.objects, ...v2.objects]);
  await desk.push({ extensions: [move(glow, 'glow', null, v1)], store: { from: 0, items: [{ repoId: rig.slice(4), release: rig.slice(4) }] } });
  const before = await me.state();
  await me.pay('canceled');
  expect(code(await desk.push({ extensions: [move(glow, 'glow', v1, v2)] }))).toEqual([402, 'plan_required']);
  expect(code(await desk.push({ store: { from: 1, items: [] } }))).toEqual([402, 'plan_required']);
  expect(code(await s.owner.ask('POST', `${me.at}/objects`, await objectForm((await lineOf(source('glow', 'more'))).objects)))).toEqual([402, 'plan_required']);
  expect(await me.state()).toEqual({ ...before, included: false });
  expect((await s.owner.request('POST', `${me.at}/objects/fetch`, { objects: [v1.commit, v1.tree] })).status).toBe(200);
  // Paid again, the same Mac goes on where it was.
  await me.pay('active');
  expect((await desk.push({ extensions: [move(glow, 'glow', v1, v2)] })).body.extensions[0].commit).toBe(v2.commit);
});

each('who a change reaches is named before it does, and what is new to them is asked for', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), { db } = data, v1 = await lineOf(source('glow', '1')), film = await commitOf(lock({ [glow]: { id: 'glow', tree: v1.tree } }));
  expect((await pushed(s.owner, me.home, null, film, { also: v1.objects, extensions: [move(glow, 'glow', null, v1)] })).status).toBe(200);
  const open = async (projectId: string, guest: string) => { await db.insert(projectGuests).values({ projectId, userId: guest }); await db.update(projectExtensions).set({ guests: true }).where(eq(projectExtensions.projectId, projectId)); };
  await open(me.home, s.guest.id);
  expect((await me.state()).readers).toMatchObject([{ projectId: me.home, guests: [{ id: s.guest.id }], extensions: [{ id: glow }], told: false }]);
  // A yes that had nobody in mind, or somebody else.
  await me.stop();
  expect(code(await me.start())).toEqual([409, 'changed']);
  expect(code(await me.start([`${me.home} ${s.stranger.id}`]))).toEqual([409, 'changed']);
  expect(await me.state()).toMatchObject({ on: false });
  expect((await me.start([`${me.home} ${s.guest.id}`])).body.readers).toMatchObject([{ projectId: me.home, told: true }]);
  const desk = me.desk;
  const v2 = await lineOf(source('glow', '2'), [v1.commit]), v3 = await lineOf(source('glow', '3'), [v2.commit]);
  await me.send([...v2.objects, ...v3.objects]);
  expect((await desk.push({ extensions: [move(glow, 'glow', v1, v2)] })).status).toBe(200);
  const reads = async () => (await s.guest.ask('GET', `/v2/projects/${me.home}/refs`)).body.extensions.map((one: { tree: string }) => one.tree);

  // Another project with a guest, since: named once.
  const [other] = await db.insert(projects).values({ documentId: 'other', name: 'other', workspaceId: me.id, createdBy: s.owner.id }).returning();
  expect((await pushed(s.owner, other!.id, null, film)).status).toBe(200);
  await open(other!.id, s.stranger.id);
  const third = { extensions: [move(glow, 'glow', v2, v3)] }, named = await desk.push(third);
  expect(code(named)).toEqual([409, 'new_readers']);
  expect(named.body.error.readers).toMatchObject([{ projectId: other!.id, name: 'other', guests: [{ id: s.stranger.id }], told: false }]);
  expect((await me.state()).extensions[0]!.commit).toBe(v2.commit);
  expect((await desk.push({ ...third, told: [other!.id, s.film] })).status).toBe(200);
  expect((await me.state()).readers.every(({ told }) => told)).toBe(true);

  // Glow starts to need Rig, which its guests never read: a person decides, and until then they stay where they were.
  const r1 = await lineOf(source('rig', 'secret')), v4 = await lineOf(source('glow', '4', ['rig']), [v3.commit]), fourth = { extensions: [move(glow, 'glow', v3, v4), move(rig, 'rig', null, r1)] };
  await me.send([...r1.objects, ...v4.objects]);
  const asked = await desk.push(fourth);
  expect(code(asked)).toEqual([409, 'needs_yes']);
  expect(asked.body.error.exposures.map((one: { extensions: { id: string }[] }) => one.extensions.map(({ id }) => id))).toEqual([[rig], [rig]]);
  expect(await reads()).toEqual([v3.tree]);
  expect((await desk.push({ ...fourth, withhold: true })).status).toBe(200);
  expect(await reads()).toEqual([v3.tree]);
  expect(code(await s.guest.ask('POST', `/v2/projects/${me.home}/objects/list`, { want: [r1.tree] }))).toEqual([422, 'objects_missing']);
});

each('a guest’s change enters a Library only once its person took it', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), v1 = await lineOf(source('glow', '1')), film = await commitOf(lock({ [glow]: { id: 'glow', tree: v1.tree } }));
  await pushed(s.owner, me.home, null, film, { also: v1.objects, extensions: [move(glow, 'glow', null, v1)] });
  await data.db.insert(projectGuests).values({ projectId: me.home, userId: s.guest.id });
  await s.owner.signed('widen_guest_reading', { projectId: me.home, guests: [s.guest.id], extensions: [`${glow} ${v1.tree}`] }, 'POST', `/v2/projects/${me.home}/exposure`, { guests: [s.guest.id], extensions: [{ id: glow, tree: v1.tree }] });
  const evil = await lineOf(source('glow', 'theirs'), [v1.commit]), held = await commitOf(lock({ [glow]: { id: 'glow', tree: evil.tree, held: { base: v1.commit } } }), [film.commit]);
  expect((await pushed(s.guest, me.home, film.commit, held, { also: evil.objects })).status).toBe(200);
  const { desk } = me;
  await me.send(evil.objects);
  expect(code(await desk.push({ extensions: [move(glow, 'glow', v1, evil)] }))).toEqual([409, 'guest_change']);
  // Nor a version the workspace blocked, a commit that is none, or another extension under this id.
  await s.owner.ask('PUT', `/v2/workspaces/${me.id}/blocked/${glow}/${(await lineOf(source('glow', 'bad'))).tree}`);
  for (const wrong of [await lineOf(source('glow', 'bad'), [v1.commit]), await commitOf(source('glow', 'signed'), [v1.commit]), await lineOf(source('rig', '1'), [v1.commit])]) {
    await me.send(wrong.objects);
    expect(code(await desk.push({ extensions: [move(glow, 'glow', v1, wrong)] }))).toEqual([422, 'bad_extension']);
  }
  expect((await me.state()).extensions[0]!.commit).toBe(v1.commit);
});

each('an extension joins a workspace’s Library with a person’s yes to that version', async (data, own) => {
  const s = await studio(data), v1 = await lineOf(source('glow', '1')), film = await commitOf(lock({ [glow]: { id: 'glow', tree: v1.tree } })), path = `/v2/projects/${s.other}/push`;
  const body = { from: null, to: film.commit, extensions: [move(glow, 'glow', null, v1)] }, yes = (extensions: string[], workspaceId = s.workspace) => s.member.signed('share_extension', { workspaceId, extensions }, 'POST', path, body);
  // What can't go through is said first, so that nobody is asked for nothing.
  expect(code(await s.member.ask('POST', path, body))).toEqual([422, 'objects_missing']);
  await s.member.send(s.other, [...film.objects, ...v1.objects]);
  expect(code(await s.member.ask('POST', path, body))).toEqual([403, 'person_required']);
  expect(code(await yes([`${glow} ${film.commit}`]))).toEqual([403, 'person_required']);
  expect(code(await yes([`${glow} ${v1.commit}`], s.other))).toEqual([403, 'person_required']);
  expect((await s.member.ask('GET', `/v2/projects/${s.other}/refs`)).body.project).toBeNull();
  expect((await yes([`${glow} ${v1.commit}`])).status).toBe(200);
  // Asked once: the same push again, and later versions, go on without.
  expect((await s.member.ask('POST', path, body)).status).toBe(200);
  const v2 = await lineOf(source('glow', '2'), [v1.commit]), next = await commitOf(lock({ [glow]: { id: 'glow', tree: v2.tree } }), [film.commit]);
  await s.owner.send(s.other, [...next.objects, ...v2.objects]);
  expect((await s.owner.ask('POST', path, { from: film.commit, to: next.commit, extensions: [move(glow, 'glow', v1, v2)] })).status).toBe(200);
});

each('Keep Together is one person’s, between a copy at home and one in another workspace of theirs', async (data, own) => {
  const s = await studio(data), me = await own(data, s.member), { db } = data, v1 = await lineOf(source('glow', '1')), film = await commitOf(lock({ [teamGlow]: { id: 'glow', tree: v1.tree } }));
  expect((await pushed(s.owner, s.film, null, film, { also: v1.objects, extensions: [move(teamGlow, 'glow', null, v1)], withhold: true })).status).toBe(200);
  await db.update(projectExtensions).set({ guests: true }).where(eq(projectExtensions.projectId, s.film));
  const readers = [`${s.film} ${s.guest.id}`, `${s.workspace} ${s.owner.id}`], pair = { otherWorkspaceId: s.workspace, otherId: teamGlow };
  const link = (who: Who, id = glow, at = pair, shown = readers) => who.signed('keep_together', { workspaceId: me.id, id, ...at, readers: shown }, 'PUT', `${me.at}/links/${id}`, { ...at, readers: shown });
  expect((await s.member.ask('GET', `${me.at}/links/${glow}/readers?otherWorkspaceId=${s.workspace}&otherId=${teamGlow}`)).body).toMatchObject({ people: [{ workspaceId: me.id, people: [] }, { workspaceId: s.workspace, name: 'Studio', people: [{ id: s.owner.id }] }].sort((a, b) => a.workspaceId < b.workspaceId ? -1 : 1), readers: [{ projectId: s.film, guests: [{ id: s.guest.id }] }] });

  expect(code(await s.member.ask('PUT', `${me.at}/links/${glow}`, { ...pair, readers }))).toEqual([403, 'person_required']);
  for (const shown of [[], readers.slice(0, 1), readers.slice(1), [...readers, `${s.other} ${s.guest.id}`]]) expect(code(await link(s.member, glow, pair, shown))).toEqual([409, 'changed']);
  // Not with a workspace one isn't in, with itself, or under an id that is another workspace's.
  expect(code(await link(s.guest))).toEqual([404, 'not_found']);
  expect(code(await link(s.member, glow, { otherWorkspaceId: me.id, otherId: teamGlow }))).toEqual([400, 'bad_request']);
  const [second] = await db.insert(workspaces).values({ name: 'Second' }).returning();
  await db.insert(workspaceMembers).values({ workspaceId: second!.id, userId: s.member.id, role: 'owner' });
  await db.insert(subscriptions).values({ id: 'second', userId: s.member.id, workspaceId: second!.id, stripeCustomerId: 'second', stripePriceId: 'price', plan: 'aero', status: 'active', currentPeriodStart: new Date(Date.now() - 1000), currentPeriodEnd: new Date(Date.now() + 86_400_000), stripeUpdatedAt: new Date() });
  const [there] = await db.insert(projects).values({ documentId: 'there', name: 'there', workspaceId: second!.id, createdBy: s.member.id }).returning();
  const elsewhere = await commitOf(lock({ [otherGlow]: { id: 'glow', tree: v1.tree } })), startAs = (id: string, made: Made) => pushed(s.member, there!.id, null, made, { also: v1.objects, extensions: [move(id, 'glow', null, v1)] });
  expect((await startAs(otherGlow, elsewhere)).status).toBe(200);
  expect(code(await link(s.member, otherGlow))).toEqual([422, 'bad_extension']);

  // Without sync, or a copy of their own in the cloud, it still holds; again is the same, and a second is refused.
  expect((await link(s.member)).body.links).toMatchObject([{ workspaceId: me.id, id: glow, extensionId: 'glow', other: { workspaceId: s.workspace, id: teamGlow, name: 'Studio' } }]);
  expect((await link(s.member)).status).toBe(200);
  expect(code(await link(s.member, glow, { otherWorkspaceId: second!.id, otherId: otherGlow }, []))).toEqual([409, 'linked']);
  expect(code(await link(s.member, extensionId(9)))).toEqual([409, 'linked']);
  // Nor with a third workspace through another id, which would join all of them by way of this person.
  expect(code(await link(s.member, extensionId(9), { otherWorkspaceId: second!.id, otherId: otherGlow }, []))).toEqual([409, 'linked']);
  // It is theirs alone, seen from both sides, and the id it has at home is never another workspace's.
  const away = `/v2/workspaces/${s.workspace}/library`;
  expect((await s.member.ask('GET', away)).body.links).toMatchObject([{ workspaceId: me.id, id: glow }]);
  expect((await s.owner.ask('GET', away)).body.links).toEqual([]);
  const [blank] = await db.insert(projects).values({ documentId: 'blank', name: 'blank', workspaceId: second!.id, createdBy: s.member.id }).returning(), v0 = await lineOf(source('rig', '1'));
  expect(code(await pushed(s.member, blank!.id, null, await commitOf(lock({ [glow]: { id: 'rig', tree: v0.tree } })), { also: v0.objects, extensions: [move(glow, 'rig', null, v0)] }))).toEqual([422, 'bad_extension']);

  expect(code(await s.member.ask('DELETE', `${me.at}/links/${glow}`))).toEqual([403, 'person_required']);
  expect((await s.member.signed('keep_separate', { workspaceId: me.id, id: glow, ...pair }, 'DELETE', `${me.at}/links/${glow}`)).status).toBe(204);
  expect((await me.state()).links).toEqual([]);
  // Leaving either workspace ends it as well.
  await link(s.member);
  expect((await me.state()).links).toHaveLength(1);
  await db.delete(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, s.workspace), eq(workspaceMembers.userId, s.member.id)));
  expect((await me.state()).links).toEqual([]);
});

each('kept separate, nothing passes between two workspaces, whatever they have in common', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), { db } = data, desk = me.desk;
  const holds = async (workspaceId: string) => (await db.select({ sha: workspaceObjects.sha }).from(workspaceObjects).where(eq(workspaceObjects.workspaceId, workspaceId))).map(({ sha }) => sha).sort();
  await db.delete(projectGuests);
  // The same extension, and the same first version of it, on both sides.
  const v1 = await lineOf(source('glow', '1')), film = await commitOf(lock({ [teamGlow]: { id: 'glow', tree: v1.tree } }));
  await me.send(v1.objects);
  expect((await desk.push({ extensions: [move(glow, 'glow', null, v1)] })).status).toBe(200);
  // What the server stores for one is not there for the other: it must be sent, though its bytes are kept once.
  expect((await s.owner.ask('POST', `/v2/projects/${s.film}/missing`, { objects: [v1.commit], media: [] })).body.objects).toEqual([v1.commit]);
  await s.owner.send(s.film, film.objects);
  const start = { from: null, to: film.commit, extensions: [move(teamGlow, 'glow', null, v1)] };
  expect(code(await s.owner.push(s.film, start))).toEqual([422, 'objects_missing']);
  await s.owner.send(s.film, v1.objects);
  expect((await s.owner.push(s.film, start)).status).toBe(200);

  // Each side moves on, by a push, by sync, and by starting again: the other keeps its version, its lines and its objects.
  const mine = await lineOf(source('glow', 'mine'), [v1.commit]), theirs = await lineOf(source('glow', 'theirs'), [v1.commit]), next = await commitOf(lock({ [teamGlow]: { id: 'glow', tree: theirs.tree } }), [film.commit]);
  const team = await holds(s.workspace);
  await me.send(mine.objects);
  expect((await desk.push({ extensions: [move(glow, 'glow', v1, mine)] })).status).toBe(200);
  expect(await holds(s.workspace)).toEqual(team);
  const home = await holds(me.id);
  expect((await pushed(s.owner, s.film, film.commit, next, { also: theirs.objects, extensions: [move(teamGlow, 'glow', v1, theirs)] })).status).toBe(200);
  expect((await s.owner.ask('GET', `/v2/projects/${s.film}/refs`)).body.extensions).toMatchObject([{ id: teamGlow, commit: theirs.commit }]);
  expect((await me.state()).extensions).toMatchObject([{ id: glow, commit: mine.commit }]);
  const root = await lineOf(source('glow', 'theirs')), fresh = await commitOf(lock({ [teamGlow]: { id: 'glow', tree: root.tree } }), [], undefined, 'Again');
  await s.owner.send(s.film, [...root.objects, ...fresh.objects]);
  const again = { from: next.commit, to: fresh.commit, extensions: [move(teamGlow, 'glow', theirs, root)] };
  expect((await s.owner.signed('start_history_again', { projectId: s.film, from: next.commit, to: fresh.commit, extensions: [`${teamGlow} ${theirs.commit} ${root.commit}`] }, 'POST', `/v2/projects/${s.film}/restart`, again)).status).toBe(200);
  expect(await holds(me.id)).toEqual(home);
  expect((await me.state()).extensions).toMatchObject([{ id: glow, commit: mine.commit }]);
  expect((await s.owner.ask('GET', `${me.at}/extensions/${glow}/history`)).body.commits).toHaveLength(2);

  // Nor can either be read through the other, by one person in both.
  for (const [base, sha] of [[`${me.at}`, theirs.tree], [`/v2/projects/${me.home}`, theirs.commit], [`/v2/projects/${s.film}`, mine.tree], [`/v2/projects/${s.other}`, mine.commit]] as const) {
    expect(code(await s.owner.ask('POST', `${base}/objects/list`, { want: [sha] }))).toEqual([422, 'objects_missing']);
    expect(code(await s.owner.ask('POST', `${base}/objects/fetch`, { objects: [sha] }))).toEqual([422, 'objects_missing']);
    expect((await s.owner.ask('POST', `${base}/missing`, { objects: [sha], media: [] })).body.objects).toEqual([sha]);
  }
  // Or a line move to the other's version by its name alone, or start under the other's id.
  expect(code(await desk.push({ extensions: [move(glow, 'glow', mine, theirs)] }))).toEqual([422, 'objects_missing']);
  const taken = await lineOf(source('rig', '1'));
  await me.send(taken.objects);
  expect(code(await desk.push({ extensions: [move(teamGlow, 'rig', null, taken)] }))).toEqual([422, 'bad_extension']);
  // The Library takes no media, and nobody else's is anyone's to ask for.
  expect(code(await s.owner.ask('POST', `${me.at}/missing`, { objects: [], media: ['a'.repeat(64)] }))).toEqual([400, 'bad_request']);
  expect(code(await s.owner.ask('POST', `${me.at}/uploads`, { kind: 'media', sha: 'a'.repeat(64), size: 10 }))).toEqual([400, 'bad_request']);
  expect(code(await s.owner.ask('POST', `${me.at}/media`, { }))).toEqual([404, 'not_found']);
  expect(code(await s.member.ask('GET', me.at))).toEqual([404, 'not_found']);
});

each('a link and the Library have one id for an extension', async (data, own) => {
  const s = await studio(data), me = await own(data, s.member), v1 = await lineOf(source('glow', '1')), pair = { otherWorkspaceId: s.workspace, otherId: teamGlow }, readers = [`${s.film} ${s.guest.id}`, `${s.workspace} ${s.owner.id}`];
  await pushed(s.owner, s.film, null, await commitOf(lock({ [teamGlow]: { id: 'glow', tree: v1.tree } })), { also: v1.objects, extensions: [move(teamGlow, 'glow', null, v1)], withhold: true });
  await data.db.update(projectExtensions).set({ guests: true }).where(eq(projectExtensions.projectId, s.film));
  const link = (id: string) => s.member.signed('keep_together', { workspaceId: me.id, id, ...pair, readers }, 'PUT', `${me.at}/links/${id}`, { ...pair, readers });
  const desk = me.desk;
  await me.send(v1.objects);
  expect((await link(glow)).status).toBe(200);
  expect((await desk.push({ extensions: [move(extensionId(9), 'glow', null, v1)] })).body.error).toEqual({ code: 'bad_extension', extensions: [extensionId(9)] });
  expect((await desk.push({ extensions: [move(glow, 'glow', null, v1)] })).status).toBe(200);
  await s.member.signed('keep_separate', { workspaceId: me.id, id: glow, ...pair }, 'DELETE', `${me.at}/links/${glow}`);
  expect(code(await link(extensionId(9)))).toEqual([422, 'bad_extension']);
  expect((await link(glow)).status).toBe(200);
});

each('a Mac let in by one that came back by email is asked about like that one', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), v1 = await lineOf(source('glow', '1')), back = await me.newMac('Back by email'), key = await mac();
  await data.db.update(personKeys).set({ recovered: true }).where(eq(personKeys.id, back.id));
  const [fresh] = await data.db.insert(personKeys).values({ userId: s.owner.id, name: 'New', publicKey: key.publicKey, syncKey: key.syncKey }).returning();
  const { body: { id: challenge, message } } = await s.owner.ask('POST', '/v2/person/challenges', { action: 'approve_mac', subject: { keyId: fresh!.id, fingerprint: await fingerprint(key) } });
  expect((await s.owner.ask('POST', `/v2/person/keys/${fresh!.id}/approve`, undefined, { [PERSON_HEADER]: `${back.id}.${challenge}.${await back.sign(message)}` })).status).toBe(200);
  await me.send(v1.objects);
  const push = { extensions: [move(glow, 'glow', null, v1)] }, path = `${me.at}/push`;
  expect((await s.owner.bare('POST', path, push, await key.moves(s.owner.id, 'POST', path, push))).body.extensions).toMatchObject([{ mac: { asks: true } }]);
});

each('an extension only held in a shared workspace’s project needs the same yes as one on a line', async (data, own) => {
  const s = await studio(data), me = await own(data, s.member), v1 = await lineOf(source('glow', 'my own')), desk = me.desk, path = `/v2/projects/${s.other}/push`;
  await me.send(v1.objects);
  await desk.push({ extensions: [move(glow, 'glow', null, v1)] });
  const holding = (id: string) => commitOf(lock({ [id]: { id: 'glow', tree: v1.tree, held: { base: null } } })), mine = await holding(glow), fresh = await holding(rig);
  await s.member.send(s.other, [...v1.objects, ...mine.objects, ...fresh.objects]);
  // Never under the id their own Library has it by, whoever says yes.
  expect((await s.member.ask('POST', path, { from: null, to: mine.commit, withhold: true })).body.error).toEqual({ code: 'bad_extension', extensions: [glow] });
  const body = { from: null, to: fresh.commit, withhold: true }, extensions = [`${rig} ${v1.tree}`];
  expect((await s.member.ask('POST', path, body)).body.error).toEqual({ code: 'person_required', reason: 'missing', extensions });
  expect(code(await s.member.signed('share_extension', { workspaceId: s.workspace, extensions: [`${rig} ${v1.commit}`] }, 'POST', path, body))).toEqual([403, 'person_required']);
  expect((await s.owner.ask('GET', `/v2/projects/${s.other}/refs`)).body).toMatchObject({ project: null, held: [] });
  expect((await s.member.signed('share_extension', { workspaceId: s.workspace, extensions }, 'POST', path, body)).status).toBe(200);
  // The team has it now, so a later version asks nobody.
  const edited = await commitOf(source('glow', 'edited')), next = await commitOf(lock({ [rig]: { id: 'glow', tree: edited.tree, held: { base: null } } }), [fresh.commit]);
  await s.owner.send(s.other, [...edited.objects, ...next.objects]);
  expect((await s.owner.ask('POST', path, { from: fresh.commit, to: next.commit })).status).toBe(200);
});

each('a guest’s change in a shared workspace’s project is still theirs in a member’s own workspace', async (data, own) => {
  const s = await studio(data), me = await own(data, s.member), v1 = await lineOf(source('glow', '1')), theirs = await lineOf({ ...source('glow', '1'), 'more.js': 'theirs' }, [v1.commit]);
  const first = await commitOf(lock({ [teamGlow]: { id: 'glow', tree: v1.tree } })), seen = { guests: [s.guest.id], extensions: [{ id: teamGlow, tree: v1.tree }] };
  await pushed(s.owner, s.film, null, first, { also: v1.objects, extensions: [move(teamGlow, 'glow', null, v1)], withhold: true });
  await s.owner.signed('widen_guest_reading', { projectId: s.film, guests: seen.guests, extensions: [`${teamGlow} ${v1.tree}`] }, 'POST', `/v2/projects/${s.film}/exposure`, seen);
  const held = await commitOf(lock({ [teamGlow]: { id: 'glow', tree: theirs.tree, held: { base: v1.commit } } }), [first.commit]);
  expect((await pushed(s.guest, s.film, first.commit, held, { also: theirs.objects.filter(({ sha }) => sha !== theirs.commit) })).status).toBe(200);

  const desk = me.desk, part = await lineOf({ ...source('glow', '2'), 'more.js': 'theirs' }, [v1.commit]);
  await me.send([...v1.objects, ...theirs.objects, ...part.objects]);
  await desk.push({ extensions: [move(glow, 'glow', null, v1)] });
  for (const made of [theirs, part]) expect((await desk.push({ extensions: [move(glow, 'glow', v1, made)] })).body.error).toEqual({ code: 'guest_change', extensions: [{ id: glow, tree: made.tree }] });
  // Held in a project of their own it is a guest's, and whose isn't told. Their yes there is enough for their Library.
  const home = await commitOf(lock({ [glow]: { id: 'glow', tree: part.tree, held: { base: v1.commit } } }));
  expect((await pushed(s.member, me.home, null, home, { also: part.objects })).body.held).toMatchObject([{ id: glow, guests: [{ user: null }] }]);
  const yes = { id: glow, tree: part.tree, guests: [] };
  expect((await s.member.signed('accept_guest_change', { projectId: me.home, ...yes }, 'POST', `/v2/projects/${me.home}/accept`, yes)).status).toBe(200);
  expect((await desk.push({ extensions: [move(glow, 'glow', v1, part)] })).status).toBe(200);
  // It settled nothing for the team.
  expect((await s.owner.ask('GET', `/v2/projects/${s.film}/refs`)).body.held).toMatchObject([{ guests: [{ user: { id: s.guest.id } }] }]);
});

each('an extension taken out of the Library comes back at the version it had', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), v1 = await lineOf(source('glow', '1')), desk = me.desk, same = { extensions: [move(glow, 'glow', v1, v1)] };
  await me.send(v1.objects);
  await desk.push({ extensions: [move(glow, 'glow', null, v1)] });
  expect((await desk.push({ removed: [{ id: glow, from: v1.commit }] })).body.extensions).toMatchObject([{ removed: { user: { id: s.owner.id } } }]);
  for (let i = 0; i < 2; i++) expect((await desk.push(same)).body.extensions).toMatchObject([{ commit: v1.commit, removed: null }]);
});

each('a Library takes nothing made from a version its person blocked', async (data, own) => {
  const s = await studio(data), me = await own(data, s.owner), desk = me.desk, v1 = await lineOf(source('glow', '1')), v2 = await lineOf(source('glow', '2'), [v1.commit]), v3 = await lineOf(source('glow', '3'), [v2.commit]), at = `/v2/workspaces/${me.id}/blocked/${glow}`;
  await me.send([...v1.objects, ...v2.objects, ...v3.objects]);
  await desk.push({ extensions: [move(glow, 'glow', null, v1)] });
  await desk.push({ extensions: [move(glow, 'glow', v1, v2)] });
  await s.owner.ask('PUT', `${at}/${v2.tree}`);
  expect(await me.state()).toMatchObject({ blocked: [{ id: glow, tree: v2.tree, derived: false }], cleared: [] });
  expect(code(await desk.push({ extensions: [move(glow, 'glow', v2, v3)] }))).toEqual([422, 'bad_extension']);
  await s.owner.signed('unblock_extension', { workspaceId: me.id, id: glow, tree: v3.tree }, 'DELETE', `${at}/${v3.tree}`);
  expect((await desk.push({ extensions: [move(glow, 'glow', v2, v3)] })).body).toMatchObject({ extensions: [{ commit: v3.commit }], cleared: [{ id: glow, tree: v3.tree }] });
});
