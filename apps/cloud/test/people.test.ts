import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { Admin, ApiErrorBody, Notices, Projects, Workspaces } from '@powermove/registry/wire';
import { sweepStorage } from '../src/sweep';
import { user } from '../src/db/auth-schema';
import { projectRefs, projects, publishers, workspaceMembers, workspaces } from '../src/db/schema';
import { withData } from './db';
import { seedAdmin } from './helpers';
import { cloud, code, each, join } from './people-helpers';

test('a guest sees their project and nothing else of the workspace', () => withData(async (data) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude', { plan: 'aero' }), max = await someone('max'), gil = await someone('gil');
  const team = await jude.team();
  const film = await jude.project('film', team.id), secret = await jude.project('secret', team.id);
  await join(jude, max, { workspaceId: team.id, role: 'member' });
  await join(jude, gil, { projectId: film });
  // Nobody but who shares it hears of one that is still on its way.
  const listed = async (who: typeof max) => (await who.call('GET', `/v2/workspaces/${team.id}/projects`))[1].items.length;
  expect([await listed(jude), await listed(max), (await gil.call('GET', '/v2/projects/shared'))[1].items]).toEqual([2, 0, []]);
  await data.db.insert(projectRefs).values({ projectId: film, commit: 'a'.repeat(40) });
  expect([await listed(jude), await listed(max)]).toEqual([2, 1]);
  const shared = Projects.Shared.Res.parse((await gil.call('GET', '/v2/projects/shared'))[1]).items;
  expect(shared.map((one) => [one.id, one.as, one.workspace.name, one.owners.map((owner) => [owner.name, owner.email])])).toEqual([[film, 'guest', 'Studio', [['jude', null]]]]);
  expect((await max.call('GET', '/v2/projects/shared'))[1].items).toEqual([]);
  // By name, address or count, the other member isn't named; the members see everyone.
  const [, seen] = await gil.call('GET', `/v2/projects/${film}/people`);
  expect(Projects.People.Res.parse(seen).people.map((one) => [one.name, one.as, one.email])).toEqual([['jude', 'owner', null], ['gil', 'guest', null]]);
  expect([seen.others, seen.invites]).toEqual([1, []]);
  expect((await max.call('GET', `/v2/projects/${film}/people`))[1].people.map((one: { email: string }) => one.email)).toEqual(['jude@example.com', 'max@example.com', 'gil@example.com']);
  // The document id finds only what they can open.
  expect((await gil.call('GET', '/v2/projects/find?documentId=doc-film'))[1].items.map((one: { id: string }) => one.id)).toEqual([film]);
  expect((await gil.call('GET', '/v2/projects/find?documentId=doc-secret'))[1].items).toEqual([]);
  // Everything else answers as if it weren't there.
  const nothing = crypto.randomUUID();
  for (const id of [secret, nothing]) {
    for (const [method, path, body] of [['GET', ''], ['GET', '/people'], ['PATCH', '', { name: 'x' }], ['DELETE', ''], ['POST', '/restore'], ['POST', '/leave'], ['DELETE', `/guests/${jude.id}`], ['POST', '/invites', { to: 'a@example.com' }]] as const) {
      expect([path, ...code(await gil.call(method, `/v2/projects/${id}${path}`, body))]).toEqual([path, 404, 'not_found']);
    }
  }
  for (const id of [team.id, nothing]) {
    for (const [method, path, body] of [['GET', ''], ['GET', '/projects'], ['GET', '/activity'], ['GET', '/blocks'], ['PATCH', '', { name: 'x' }], ['DELETE', ''], ['POST', '/restore'], ['POST', '/leave'], ['POST', '/invites', { to: 'a@example.com', role: 'member' }]] as const) {
      expect([path, ...code(await gil.call(method, `/v2/workspaces/${id}${path}`, body))]).toEqual([path, 404, 'not_found']);
    }
    expect(code(await gil.call('POST', '/v2/projects', { workspaceId: id, documentId: 'd', name: 'x' }))).toEqual([404, 'not_found']);
    expect(code(await gil.call('POST', '/v2/reports', { about: 'workspace', id, reason: 'x' }))).toEqual([404, 'not_found']);
  }
  for (const path of ['/v2/workspaces', '/v2/projects/shared', '/v2/invites', '/v2/notices', '/v2/person/keys', `/v2/projects/${film}`]) expect((await gil.call('GET', path, undefined, { Authorization: '' }))[0]).toBe(401);
  // In the project, a guest can't do what a member does, nor a member what an owner does.
  expect(code(await gil.call('PATCH', `/v2/projects/${film}`, { name: 'x' }))).toEqual([403, 'members_only']);
  for (const who of [gil, max]) expect(code(await who.call('DELETE', `/v2/projects/${film}`))).toEqual([403, 'owners_only']);
  for (const who of [gil, max]) expect(code(await who.call('DELETE', `/v2/projects/${film}/guests/${gil.id}`))).toEqual([403, 'owners_only']);
  expect((await max.call('PATCH', `/v2/projects/${film}`, { name: 'Film 2' }))[1].name).toBe('Film 2');
}));

test('someone who never gave a name goes by their handle, or by how their address starts', () => withData(async (data) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude', { plan: 'aero' }), max = await someone('max'), team = await jude.team();
  await join(jude, max, { workspaceId: team.id, role: 'member' });
  const names = async () => (await jude.call('GET', `/v2/workspaces/${team.id}`))[1].people.map((one: { name: string }) => one.name);
  await data.db.update(user).set({ name: '' });
  expect(await names()).toEqual(['jude-h', 'max-h']);
  await data.db.delete(publishers).where(eq(publishers.userId, max.id));
  expect(await names()).toEqual(['jude-h', 'max']);
  await max.call('POST', `/v2/workspaces/${team.id}/leave`);
  expect((await jude.call('GET', '/v2/notices'))[1].items[0].detail.person.name).toBe('max');
}));

test('someone removed is out at once, whichever way they came in', () => withData(async (data) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude', { plan: 'aero' }), max = await someone('max');
  const team = await jude.team(), film = await jude.project('film', team.id);
  await join(jude, max, { projectId: film });
  const [, again] = await jude.invite({ projectId: await jude.project('other', team.id) }, '@max-h');
  await join(jude, max, { workspaceId: team.id, role: 'member' });
  expect((await max.call('GET', `/v2/projects/${film}`))[1].as).toBe('member');
  expect((await jude.call('DELETE', `/v2/workspaces/${team.id}/members/${max.id}`))[0]).toBe(204);
  for (const path of [`/v2/projects/${film}`, `/v2/workspaces/${team.id}`, `/v2/workspaces/${team.id}/projects`]) expect(code(await max.call('GET', path))).toEqual([404, 'not_found']);
  expect((await max.call('GET', '/v2/projects/shared'))[1].items).toEqual([]);
  expect(code(await max.accept(again.invite.id))).toEqual([409, 'invite_closed']);
  expect(await max.notices()).toEqual(['removed_from_workspace']);
  await join(jude, max, { projectId: film });
  expect((await max.call('POST', `/v2/projects/${film}/leave`))[0]).toBe(204);
  expect(code(await max.call('GET', `/v2/projects/${film}`))).toEqual([404, 'not_found']);
}));

each('a workspace takes guests and members as its own plan says, and its owners alone change it', async (data, another) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude'), max = await someone('max', { plan: 'aero' }), id = await jude.workspace(another), at = `/v2/workspaces/${id}`;
  const invite = async () => code(await jude.invite({ workspaceId: id, role: 'member' }, 'x@example.com')), push = async () => code(await jude.call('POST', '/v2/projects', { workspaceId: id, documentId: 'd', name: 'Film' }));
  const says = async () => { const { plan, hosts, takesMembers } = Workspaces.Get.Res.parse((await jude.call('GET', at))[1]).workspace; return [plan, hosts, takesMembers]; };
  // Its people's own plans are not its.
  expect([await says(), await invite(), await push()]).toEqual([[null, false, false], [402, 'plan_required'], [402, 'plan_required']]);
  await jude.plan(id, 'aerolite');
  expect([await says(), await invite(), (await push())[0]]).toEqual([['aerolite', true, false], [402, 'plan_required'], 201]);
  const film = await jude.project('film', id);
  expect((await jude.invite({ projectId: film }, 'gil@example.com'))[0]).toBe(201);
  await jude.plan(id, 'aero');
  expect([await says(), (await invite())[0]]).toEqual([['aero', true, true], 201]);
  await join(jude, max, { workspaceId: id, role: 'member' });
  expect(await jude.notices()).toEqual(['member_joined']);
  // Someone in a workspace never made any choice for it: its owners do.
  expect((await max.call('GET', at))[1].workspace).toMatchObject({ role: 'member', default: false, members: 2 });
  expect((await max.call('GET', `/v2/projects/${film}`))[1].as).toBe('member');
  expect(code(await max.call('PATCH', at, { name: 'Mine' }))).toEqual([403, 'owners_only']);
  expect(code(await max.call('DELETE', at))).toEqual([403, 'owners_only']);
  expect(code(await max.call('GET', `${at}/activity`))).toEqual([403, 'owners_only']);
  expect((await jude.call('PATCH', at, { name: 'Ours' }))[1]).toMatchObject({ name: 'Ours', role: 'owner' });
  // A plan that takes no members any more stops it for everyone in it, and keeps it.
  await jude.plan(id, 'aerolite');
  expect(await says()).toEqual(['aerolite', false, false]);
  expect(code(await max.call('POST', '/v2/projects', { workspaceId: id, documentId: 'e', name: 'e' }))).toEqual([402, 'plan_required']);
  expect((await max.call('GET', `/v2/projects/${film}`))[0]).toBe(200);
});

each('owners are made with a yes, hand it over and leave, and one always stays', async (data, another) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude'), max = await someone('max'), id = await jude.workspace(another, 'aero'), at = `/v2/workspaces/${id}`;
  const spare = (await jude.call('POST', '/v2/workspaces', { name: ' Spare ' }))[1];
  expect(Workspaces.Create.Res.parse(spare)).toMatchObject({ name: 'Spare', role: 'owner', default: false, plan: null, hosts: false, takesMembers: false, members: 1 });
  await join(jude, max, { workspaceId: id, role: 'member' });
  // The last owner can't go by any door.
  for (const answer of [await jude.call('POST', `${at}/leave`), await jude.call('DELETE', `${at}/members/${jude.id}`), await jude.call('PATCH', `${at}/members/${jude.id}`, { role: 'member' })]) expect(code(answer)).toEqual([409, 'last_owner']);
  expect(code(await max.signed('make_owner', { workspaceId: id, userId: max.id }, 'PATCH', `${at}/members/${max.id}`, { role: 'owner' }))).toEqual([403, 'owners_only']);
  expect(code(await jude.call('PATCH', `${at}/members/${max.id}`, { role: 'owner' }))).toEqual([403, 'person_required', 'missing']);
  expect((await jude.signed('make_owner', { workspaceId: id, userId: max.id }, 'PATCH', `${at}/members/${max.id}`, { role: 'owner' }))[0]).toBe(204);
  expect((await jude.call('POST', `${at}/leave`))[0]).toBe(204);
  expect(code(await jude.call('GET', at))).toEqual([404, 'not_found']);
  expect((await max.call('GET', at))[1].people.map((one: { id: string; role: string }) => [one.id, one.role])).toEqual([[max.id, 'owner']]);
  const [, log] = await max.call('GET', `${at}/activity`);
  expect(Workspaces.Activity.Res.parse(log).items.map((line) => [line.action, line.actor?.name])).toEqual([['member_left', 'jude'], ['role_changed', 'jude'], ['member_joined', 'max'], ['member_invited', 'jude'], ...another ? [['workspace_created', 'jude']] : []]);
  // Theirs to delete now, and gone for good or back.
  expect((await max.call('DELETE', at))[0]).toBe(204);
  expect((await max.call('POST', `${at}/restore`))[1]).toMatchObject({ id, deletedAt: null, default: false });
});

each('someone always owns a workspace, and the one a request without a name means is one of them', async (data, another) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude'), max = await someone('max'), id = await jude.workspace(another, 'aero'), at = `/v2/workspaces/${id}`;
  const mine = async (who: typeof jude) => Workspaces.List.Res.parse((await who.call('GET', '/v2/workspaces'))[1]).items.filter((one) => !one.deletedAt).map((one) => [one.id, one.role, one.default]);
  // Whichever is left is the one that is meant: what an app that names none sees and spends from.
  if (another) expect((await jude.call('DELETE', `/v2/workspaces/${jude.own}`))[0]).toBe(204);
  expect(await mine(jude)).toEqual([[id, 'owner', true]]);
  expect((await jude.call('GET', '/v2/billing'))[1].plan.id).toBe('aero');
  const last = async () => expect(code(await jude.call('DELETE', at))).toEqual([409, 'last_workspace']);
  await last();
  // Nor with someone to hand it to, nor as a member of it.
  await join(jude, max, { workspaceId: id, role: 'member' });
  await jude.signed('make_owner', { workspaceId: id, userId: max.id }, 'PATCH', `${at}/members/${max.id}`, { role: 'owner' });
  await last();
  for (const answer of [await jude.call('POST', `${at}/leave`), await jude.call('DELETE', `${at}/members/${jude.id}`), await jude.call('PATCH', `${at}/members/${jude.id}`, { role: 'member' })]) expect(code(answer)).toEqual([409, 'last_workspace']);
  expect(await mine(jude)).toEqual([[id, 'owner', true]]);
  expect(await mine(max)).toEqual([[max.own, 'owner', true], [id, 'owner', false]]);
  // Made a member or taken out by another owner, they get a new one, as a new account does.
  expect((await max.call('PATCH', `${at}/members/${jude.id}`, { role: 'member' }))[0]).toBe(204);
  const fresh = (await mine(jude))[0]![0] as string;
  expect(await mine(jude)).toEqual([[fresh, 'owner', true], [id, 'member', false]]);
  expect((await jude.call('GET', '/v2/billing'))[1].plan).toBeNull();
  expect((await jude.call('GET', `/v2/workspaces/${fresh}`))[1].workspace).toMatchObject({ name: 'jude’s Workspace', members: 1, plan: null });
  expect((await max.call('DELETE', `${at}/members/${jude.id}`))[0]).toBe(204);
  expect(await mine(jude)).toEqual([[fresh, 'owner', true]]);
  // With one more they may leave any, the one meant included: that moves on.
  const [, next] = await jude.call('POST', '/v2/workspaces', { name: 'Next' });
  expect((await jude.call('DELETE', `/v2/workspaces/${fresh}`))[0]).toBe(204);
  expect(await mine(jude)).toEqual([[next.id, 'owner', true]]);
  expect((await jude.call('POST', `/v2/workspaces/${fresh}/restore`))[1].default).toBe(false);
});

test('someone whose last workspace another owner deletes has a new one', () => withData(async (data) => {
  const { someone } = await cloud(data), jude = await someone('jude', { plan: 'aero' }), max = await someone('max');
  await join(jude, max, { workspaceId: jude.own, role: 'member' });
  await jude.signed('make_owner', { workspaceId: jude.own, userId: max.id }, 'PATCH', `/v2/workspaces/${jude.own}/members/${max.id}`, { role: 'owner' });
  expect((await max.call('DELETE', `/v2/workspaces/${jude.own}`))[0]).toBe(204);
  const [now, held] = (await jude.call('GET', '/v2/workspaces'))[1].items;
  expect([now, held]).toMatchObject([{ name: 'jude’s Workspace', default: true, deletedAt: null }, { id: jude.own, default: false }]);
  expect(await jude.notices()).toEqual(['workspace_deleted', 'member_joined']);
  expect((await jude.call('GET', '/v2/billing'))[0]).toBe(200);
}));

test('a project moves to another workspace, for its people there and no longer for those it left', () => withData(async (data) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude', { plan: 'aero' }), max = await someone('max'), gil = await someone('gil'), ana = await someone('ana');
  const from = await jude.team('From'), to = await jude.team('To'), film = await jude.project('film', from.id), move = (who: typeof jude, workspaceId: string) => who.call('POST', `/v2/projects/${film}/move`, { workspaceId });
  await join(jude, max, { workspaceId: from.id, role: 'member' });
  await join(jude, ana, { workspaceId: to.id, role: 'member' });
  for (const one of [gil, ana]) await join(jude, one, { projectId: film });
  // An owner's to do, and only to where they are.
  for (const who of [max, gil]) expect(code(await move(who, from.id))[0]).toBe(200);
  expect(code(await move(max, to.id))).toEqual([403, 'owners_only']);
  expect(code(await move(jude, max.own))).toEqual([404, 'not_found']);
  // Not over one that is there, nor where there is no plan.
  const other = await jude.project('film', to.id);
  expect(code(await move(jude, to.id))).toEqual([409, 'project_exists']);
  await jude.call('DELETE', `/v2/projects/${other}`);
  const poor = (await jude.call('POST', '/v2/workspaces', { name: 'Poor' }))[1].id;
  expect(code(await move(jude, poor))).toEqual([402, 'plan_required']);
  const [status, moved] = await move(jude, to.id);
  expect([status, moved.id, moved.workspace, moved.guests]).toEqual([200, film, { id: to.id, name: 'To' }, 1]);
  expect([(await ana.call('GET', `/v2/projects/${film}`))[1].as, (await gil.call('GET', `/v2/projects/${film}`))[1].as]).toEqual(['member', 'guest']);
  expect(code(await max.call('GET', `/v2/projects/${film}`))).toEqual([404, 'not_found']);
  expect((await max.notices()).filter((kind) => kind === 'project_moved')).toHaveLength(1);
  expect((await ana.notices()).includes('project_moved')).toBe(false);
  expect((await jude.call('GET', `/v2/workspaces/${from.id}/projects`))[1].items).toEqual([]);
  // And back.
  expect((await move(jude, from.id))[1].workspace.name).toBe('From');
  expect((await max.call('GET', `/v2/projects/${film}`))[0]).toBe(200);
}));

test('a project has the picture its people last gave it, for its people', () => withData(async (data) => {
  const { someone } = await cloud(data), jude = await someone('jude', { plan: 'aero' }), gil = await someone('gil'), sly = await someone('sly');
  const film = await jude.project('film'), at = `/v2/projects/${film}/picture`, jpeg = (...middle: number[]) => btoa(String.fromCharCode(0xff, 0xd8, ...middle, 0xff, 0xd9));
  const now = async () => (await jude.call('GET', `/v2/projects/${film}`))[1].picture;
  await join(jude, gil, { projectId: film });
  await data.db.insert(projectRefs).values({ projectId: film, commit: 'a'.repeat(40) });
  expect([await now(), code(await jude.call('GET', at))]).toEqual([null, [404, 'not_found']]);
  expect((await jude.call('PUT', at, { jpeg: jpeg(1) }))[0]).toBe(204);
  const first = await now();
  expect(first).toBeTruthy();
  expect((await gil.call('PUT', at, { jpeg: jpeg(2) }))[0]).toBe(204);
  expect(await now()).not.toBe(first);
  expect((await jude.call('GET', `/v2/workspaces/${jude.own}/projects`))[1].items[0].picture).toBe(await now());
  expect((await gil.call('GET', '/v2/projects/shared'))[1].items[0].picture).toBe(await now());
  for (const method of ['GET', 'PUT']) expect(code(await sly.call(method, at, method === 'PUT' ? { jpeg: jpeg(3) } : undefined))).toEqual([404, 'not_found']);
  for (const wrong of [btoa('GIF89a'), btoa(''), 'no', jpeg(...Array(200 * 1024).fill(0))]) expect((await jude.call('PUT', at, { jpeg: wrong }))[0]).toBeGreaterThanOrEqual(400);
  expect((await gil.call('GET', '/v2/projects/shared'))[1].items[0].picture).toBe(await now());
}));

test('a deleted workspace or project is gone for everyone, comes back within 30 days, and then goes for good', () => withData(async (data) => {
  const { env, someone } = await cloud(data);
  const jude = await someone('jude', { plan: 'aero' }), gil = await someone('gil');
  const team = await jude.team(), film = await jude.project('film', team.id), at = `/v2/workspaces/${team.id}`;
  await join(jude, gil, { projectId: film });
  expect((await jude.call('DELETE', `/v2/projects/${film}`))[0]).toBe(204);
  expect(await gil.notices()).toEqual(['project_deleted']);
  for (const who of [jude, gil]) expect(code(await who.call('GET', `/v2/projects/${film}`))).toEqual([404, 'not_found']);
  expect((await jude.call('GET', `${at}/projects`))[1].items).toEqual([]);
  const [, held] = await jude.call('GET', `${at}/projects?deleted=1`);
  expect(held.items.map((one: { id: string }) => one.id)).toEqual([film]);
  expect(new Date(held.items[0].goneAt).getTime() - new Date(held.items[0].deletedAt).getTime()).toBe(30 * 86400000);
  // Pushed anew meanwhile: the two can't both be there.
  const anew = await jude.project('film', team.id);
  expect(anew).not.toBe(film);
  expect(code(await jude.call('POST', `/v2/projects/${film}/restore`))).toEqual([409, 'project_exists']);
  await jude.call('DELETE', `/v2/projects/${anew}`);
  expect((await jude.call('POST', `/v2/projects/${film}/restore`))[1]).toMatchObject({ id: film, deletedAt: null });
  expect((await gil.call('GET', `/v2/projects/${film}`))[0]).toBe(200);
  expect((await jude.call('DELETE', at))[0]).toBe(204);
  expect(code(await gil.call('GET', `/v2/projects/${film}`))).toEqual([404, 'not_found']);
  expect(code(await jude.call('GET', at))).toEqual([404, 'not_found']);
  expect((await jude.call('GET', '/v2/workspaces'))[1].items[1].deletedAt).not.toBeNull();
  expect((await jude.call('POST', `${at}/restore`))[1].deletedAt).toBeNull();
  expect((await gil.call('GET', `/v2/projects/${film}`))[0]).toBe(200);
  await jude.call('DELETE', `/v2/projects/${film}`);
  const long = new Date(Date.now() - 31 * 86400000);
  await data.db.update(projects).set({ deletedAt: long }).where(eq(projects.id, film));
  expect(code(await jude.call('POST', `/v2/projects/${film}/restore`))).toEqual([404, 'not_found']);
  await sweepStorage(data, env.MEDIA);
  expect((await data.db.select().from(projects)).map((row) => row.id)).toEqual([anew]);
  // A suspended one stays whole until someone has looked into it.
  await data.db.update(workspaces).set({ deletedAt: long, suspendedAt: long }).where(eq(workspaces.id, team.id));
  await sweepStorage(data, env.MEDIA);
  expect(await data.db.select().from(projects)).toHaveLength(1);
  await data.db.update(workspaces).set({ suspendedAt: null }).where(eq(workspaces.id, team.id));
  await sweepStorage(data, env.MEDIA);
  expect(await data.db.select().from(projects)).toEqual([]);
  expect(await data.db.select().from(workspaceMembers).where(eq(workspaceMembers.workspaceId, team.id))).toEqual([]);
  // What it was billed is kept with it.
  expect(await data.db.select({ id: workspaces.id }).from(workspaces).where(eq(workspaces.id, team.id))).toEqual([{ id: team.id }]);
}));

test('a first push makes a project once, on a plan that hosts', () => withData(async (data) => {
  const { someone } = await cloud(data), jude = await someone('jude', { plan: 'aerolite' }), free = await someone('free');
  const push = (who: typeof jude) => who.call('POST', '/v2/projects', { workspaceId: who.own, documentId: 'abc1234', name: 'Film' });
  expect(code(await push(free))).toEqual([402, 'plan_required']);
  const [first, made] = await push(jude), [second, same] = await push(jude);
  expect([first, second, same.id]).toEqual([201, 200, made.id]);
  expect(code(await free.call('POST', '/v2/projects', { workspaceId: jude.own, documentId: 'abc1234', name: 'Film' }))).toEqual([404, 'not_found']);
  expect((await free.call('GET', '/v2/projects/find?documentId=abc1234'))[1].items).toEqual([]);
}));

each('closing an account takes the workspaces nobody else owns, those with others in them by a yes to each, or hands them over', async (data, another) => {
  const { someone, outbox } = await cloud(data);
  const jude = await someone('jude'), max = await someone('max'), gil = await someone('gil'), id = await jude.workspace(another, 'aero'), alone = await jude.team('Alone');
  const film = await jude.project('film', alone.id), shared = await jude.project('shared', id);
  await join(jude, max, { workspaceId: id, role: 'member' });
  for (const projectId of [film, shared]) await join(jude, gil, { projectId });
  const { name } = (await jude.call('GET', `/v2/workspaces/${id}`))[1].workspace;
  // An app that knows nothing of it is told which; a yes to another is none to this.
  for (const agreed of [undefined, {}, { workspaces: [alone.id] }, { workspaces: 'all' }]) {
    const [status, refused] = await jude.call('DELETE', '/v1/me', agreed);
    expect([status, ApiErrorBody.parse(refused)]).toEqual([409, { error: 'sole_owner', workspaces: [{ id, name }] }]);
  }
  const outcome = async () => (await data.db.select().from(workspaces)).filter((one) => [id, alone.id].includes(one.id)).map((one) => [one.id, one.deletedAt !== null, one.defaultOf]).sort();
  await jude.signed('make_owner', { workspaceId: id, userId: max.id }, 'PATCH', `/v2/workspaces/${id}/members/${max.id}`, { role: 'owner' });
  expect((await jude.call('DELETE', '/v1/me'))[0]).toBe(204);
  expect(await outcome()).toEqual([[id, false, null], [alone.id, true, null]].sort());
  expect(outbox.at(-1)).toMatchObject({ to: gil.email, subject: 'A project shared with you is gone' });
  const [, told] = await gil.call('GET', '/v2/notices');
  expect(Notices.List.Res.parse(told).items.map((notice) => [notice.kind, notice.detail.project?.name])).toEqual([['owner_closed_account', 'film']]);
  expect((await gil.call('POST', '/v2/notices/read', { ids: [told.items[0].id] }))[0]).toBe(204);
  expect((await gil.call('GET', '/v2/notices'))[1].unread).toBe(0);
  expect(code(await gil.call('GET', `/v2/projects/${film}`))).toEqual([404, 'not_found']);
  expect((await gil.call('GET', `/v2/projects/${shared}`))[0]).toBe(200);
  expect((await data.db.select().from(workspaceMembers).where(eq(workspaceMembers.workspaceId, id))).map((row) => [row.userId, row.role])).toEqual([[max.id, 'owner']]);
  // Who left stays in the log without a name.
  expect((await max.call('GET', `/v2/workspaces/${id}/activity`))[1].items.at(-1).actor).toBeNull();
  // Theirs now, it goes with them by a yes to it, and whoever is in it hears.
  const ann = await someone('ann');
  await join(max, ann, { workspaceId: id, role: 'member' });
  expect((await max.call('DELETE', '/v1/me', { workspaces: [id] }))[0]).toBe(204);
  expect(await outcome()).toEqual([[id, true, null], [alone.id, true, null]].sort());
  expect(await ann.notices()).toEqual(['workspace_deleted']);
  expect((await ann.call('GET', '/v2/workspaces'))[1].items.map((one: { id: string }) => one.id)).toEqual([ann.own]);
});

test('reports reach admins, who can suspend a project or a workspace and lift it', () => withData(async (data) => {
  const { env, request, someone } = await cloud(data), admin = await seedAdmin(data, env);
  const jude = await someone('jude', { plan: 'aerolite' }), gil = await someone('gil'), film = await jude.project('film');
  const [, sent] = await jude.invite({ projectId: film }, gil.email);
  expect((await gil.call('POST', '/v2/reports', { about: 'invite', id: sent.invite.id, reason: 'Spam' }))[0]).toBe(204);
  await join(jude, gil, { projectId: film });
  expect((await gil.call('GET', '/v1/admin/workspace-reports'))[0]).toBe(403);
  const reports = Admin.WorkspaceReports.Res.parse((await request(admin.headers, 'GET', '/v1/admin/workspace-reports'))[1]).items;
  expect(reports).toMatchObject([{ reason: 'Spam', reporter: { id: gil.id }, project: { id: film, suspended: false }, workspace: { owners: [{ email: jude.email }] } }]);
  const suspend = (path: string, suspended: boolean) => request(admin.headers, 'POST', `/v1/admin/${path}/suspension`, { suspended, reason: 'Abuse' });
  expect((await gil.call('POST', `/v1/admin/projects/${film}/suspension`, { suspended: true, reason: '' }))[0]).toBe(403);
  expect((await suspend(`projects/${film}`, true))[0]).toBe(204);
  for (const who of [jude, gil]) expect(code(await who.call('GET', `/v2/projects/${film}`))).toEqual([403, 'suspended']);
  expect((await jude.call('GET', `/v2/workspaces/${jude.own}/projects`))[1].items[0].suspended).toBe(true);
  await suspend(`projects/${film}`, false);
  await suspend(`workspaces/${jude.own}`, true);
  expect(code(await gil.call('GET', `/v2/projects/${film}`))).toEqual([403, 'suspended']);
  expect(code(await jude.call('POST', '/v2/projects', { workspaceId: jude.own, documentId: 'x', name: 'x' }))).toEqual([403, 'suspended']);
  await suspend(`workspaces/${jude.own}`, false);
  expect((await gil.call('GET', `/v2/projects/${film}`))[0]).toBe(200);
  expect(await jude.notices()).toEqual(['unsuspended', 'suspended', 'unsuspended', 'suspended', 'guest_joined']);
  expect(Admin.Log.Res.parse((await request(admin.headers, 'GET', '/v1/admin/log'))[1]).items.map((line) => [line.action, line.target?.kind])).toEqual([['unsuspend', 'workspace'], ['suspend', 'workspace'], ['unsuspend', 'project'], ['suspend', 'project']]);
}));

test('the log turns its pages without losing or repeating a line', () => withData(async (data) => {
  const { someone } = await cloud(data), jude = await someone('jude'), at = `/v2/workspaces/${jude.own}`;
  for (let i = 0; i < 103; i++) await jude.call('PATCH', at, { name: `W${i}` });
  const [, first] = await jude.call('GET', `${at}/activity`), [, rest] = await jude.call('GET', `${at}/activity?before=${first.before}`);
  expect([first.items.length, rest.items.length, rest.before]).toEqual([100, 3, null]);
  expect([...first.items, ...rest.items].map((line: any) => line.detail.workspace.name)).toEqual(Array.from({ length: 103 }, (_, i) => `W${102 - i}`));
  expect(code(await jude.call('GET', `${at}/activity?before=x`))).toEqual([400, 'bad_request']);
}));

test('a person says what they are called, and the workspace they came with follows until it has a name of its own', () => withData(async (data) => {
  const { someone } = await cloud(data), jo = await someone('jo'), kit = await someone('kit');
  const call = (body: unknown, who = jo) => who.call('PUT', '/v1/me/name', body), mine = async () => (await jo.call('GET', '/v1/me'))[1].user.name;
  const at = async () => (await jo.call('GET', `/v2/workspaces/${jo.own}`))[1];
  // As a mailed code makes an account.
  await data.db.update(user).set({ name: '' }).where(eq(user.id, jo.id));
  await jo.call('PATCH', `/v2/workspaces/${jo.own}`, { name: 'jo’s Workspace' });
  expect(await call({ name: '  Jo Park ' })).toEqual([200, { name: 'Jo Park' }]);
  expect([await mine(), (await at()).workspace.name, (await at()).people[0].name]).toEqual(['Jo Park', 'Jo Park’s Workspace', 'Jo Park']);
  expect(await call({ name: 'Jo' })).toEqual([200, { name: 'Jo' }]);
  expect((await at()).workspace.name).toBe('Jo’s Workspace');
  await jo.call('PATCH', `/v2/workspaces/${jo.own}`, { name: 'Studio' });
  await call({ name: 'Jo Park' });
  expect((await at()).workspace.name).toBe('Studio');
  for (const wrong of [{}, { name: '' }, { name: '   ' }, { name: 'x'.repeat(81) }, { name: 7 }]) expect((await call(wrong))[0]).toBe(400);
  expect([await mine(), (await kit.call('GET', '/v1/me'))[1].user.name]).toEqual(['Jo Park', 'kit']);
}));
