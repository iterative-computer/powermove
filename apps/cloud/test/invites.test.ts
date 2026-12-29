import { expect, test } from 'bun:test';
import { eq } from 'drizzle-orm';
import { Invites } from '@powermove/registry/wire';
import { projectInvites, subscriptions, workspaceInvites } from '../src/db/schema';
import { withData } from './db';
import { loopsOf } from './loops';
import { cloud, code, join } from './people-helpers';

test('an invite is for one account, once, until it is cancelled or expires', () => withData(async (data) => {
  const { someone, outbox, env } = await cloud(data);
  const jude = await someone('jude', { plan: 'aerolite' }), alex = await someone('alex'), eve = await someone('eve'), film = await jude.project('film');
  const [status, sent] = await jude.invite({ projectId: film }, ' Alex@Example.com ');
  expect(status).toBe(403); // The yes was to what was typed; the app sends it as it will be used.
  void sent;
  const [made, first] = await jude.invite({ projectId: film }, 'alex@example.com');
  expect([made, Invites.ToProject.Res.parse(first).emailed]).toEqual([201, true]);
  expect(outbox.at(-1)!.to).toBe('alex@example.com');
  expect(outbox.at(-1)!.text).toContain('jude@example.com');
  const [, waiting] = await alex.call('GET', '/v2/invites');
  expect(Invites.List.Res.parse(waiting).items[0]).toMatchObject({ from: { email: 'jude@example.com', handle: 'jude-h' }, project: { name: 'film' }, role: null });
  // Someone else, with a yes of their own.
  expect((await eve.call('GET', '/v2/invites'))[1].items).toEqual([]);
  for (const answer of [await eve.accept(first.invite.id), await eve.call('POST', `/v2/invites/${first.invite.id}/decline`), await eve.call('DELETE', `/v2/invites/${first.invite.id}`), await alex.call('DELETE', `/v2/invites/${first.invite.id}`), await alex.accept(crypto.randomUUID())]) {
    expect(code(answer)).toEqual([404, 'not_found']);
  }
  // Their agent, with the sign-in alone.
  expect(code(await alex.call('POST', `/v2/invites/${first.invite.id}/accept`))).toEqual([403, 'person_required', 'missing']);
  // One that can't be mailed waits in the app, and says so.
  const loops = loopsOf(env);
  loops.blocked.add('sam@example.com');
  expect((await jude.invite({ projectId: film }, 'sam@example.com'))[1].emailed).toBe(false);
  expect(loops.lifted).toEqual([]);
  // A second one replaces the first.
  const [, second] = await jude.invite({ projectId: film }, 'alex@example.com');
  expect(code(await alex.accept(first.invite.id))).toEqual([409, 'invite_closed']);
  expect((await jude.call('DELETE', `/v2/invites/${second.invite.id}`))[0]).toBe(204);
  expect(code(await alex.accept(second.invite.id))).toEqual([409, 'invite_closed']);
  const [, third] = await jude.invite({ projectId: film }, 'alex@example.com');
  await data.db.update(projectInvites).set({ expiresAt: new Date(Date.now() - 1000) }).where(eq(projectInvites.id, third.invite.id));
  expect((await alex.call('GET', '/v2/invites'))[1].items).toEqual([]);
  expect(code(await alex.accept(third.invite.id))).toEqual([409, 'invite_closed']);
  const [, byHandle] = await jude.invite({ projectId: film }, '@alex-h');
  const [, byMail] = await jude.invite({ projectId: film }, 'alex@example.com');
  expect(await alex.accept(byHandle.invite.id)).toEqual([200, { workspaceId: null, projectId: film }]);
  expect(code(await alex.accept(byHandle.invite.id))).toEqual([409, 'invite_closed']);
  // Joining closed the other one, so it can't undo a removal.
  expect((await jude.call('DELETE', `/v2/projects/${film}/guests/${alex.id}`))[0]).toBe(204);
  expect(code(await alex.accept(byMail.invite.id))).toEqual([409, 'invite_closed']);
  expect(code(await alex.call('GET', `/v2/projects/${film}`))).toEqual([404, 'not_found']);
}));

test('only owners invite, with a plan that hosts, and nobody who is in already', () => withData(async (data) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude', { plan: 'aero' }), max = await someone('max'), gil = await someone('gil');
  const team = await jude.team(), film = await jude.project('film', team.id);
  await join(jude, max, { workspaceId: team.id, role: 'member' });
  await join(jude, gil, { projectId: film });
  for (const who of [max, gil]) expect(code(await who.invite({ projectId: film }, 'x@example.com'))).toEqual([403, 'owners_only']);
  expect(code(await max.invite({ workspaceId: team.id, role: 'owner' }, 'x@example.com'))).toEqual([403, 'owners_only']);
  expect(code(await gil.invite({ workspaceId: team.id, role: 'member' }, 'x@example.com'))).toEqual([404, 'not_found']);
  expect(code(await jude.invite({ workspaceId: jude.own, role: 'member' }, 'jude@example.com'))).toEqual([409, 'already_in']);
  expect(code(await jude.invite({ projectId: film }, '@nobody-here'))).toEqual([404, 'no_such_handle']);
  for (const to of ['max@example.com', '@gil-h', 'jude@example.com']) expect(code(await jude.invite({ projectId: film }, to))).toEqual([409, 'already_in']);
  // A lapsed plan: no invites, and those already out wait for it.
  const [, open] = await jude.invite({ projectId: film }, 'eve@example.com'), eve = await someone('eve');
  await data.db.update(subscriptions).set({ status: 'past_due' });
  expect(code(await jude.invite({ projectId: film }, 'x@example.com'))).toEqual([402, 'plan_required']);
  expect(code(await eve.accept(open.invite.id))).toEqual([402, 'plan_required']);
  expect((await max.call('GET', `/v2/projects/${film}`))[0]).toBe(200);
  await data.db.update(subscriptions).set({ status: 'active' });
  expect((await eve.accept(open.invite.id))[0]).toBe(200);
}));

test('an invite dies with the owner who sent it, and with the place it leads to', () => withData(async (data) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude', { plan: 'aero' }), max = await someone('max'), alex = await someone('alex');
  const team = await jude.team(), film = await jude.project('film', team.id);
  await join(jude, max, { workspaceId: team.id, role: 'owner' });
  const [, a] = await max.invite({ projectId: film }, 'alex@example.com'), [, b] = await max.invite({ workspaceId: team.id, role: 'owner' }, 'alex@example.com');
  expect((await jude.call('PATCH', `/v2/workspaces/${team.id}/members/${max.id}`, { role: 'member' }))[0]).toBe(204);
  for (const { invite } of [a, b]) expect(code(await alex.accept(invite.id))).toEqual([409, 'invite_closed']);
  expect((await data.db.select().from(workspaceInvites).where(eq(workspaceInvites.id, b.invite.id)))[0]!.state).toBe('cancelled');
  const [, c] = await jude.invite({ projectId: film }, 'alex@example.com');
  await jude.call('DELETE', `/v2/projects/${film}`);
  expect((await alex.call('GET', '/v2/invites'))[1].items).toEqual([]);
  expect(code(await alex.accept(c.invite.id))).toEqual([409, 'invite_closed']);
}));

test('names in a mail are short and never links', () => withData(async (data) => {
  const { someone, outbox } = await cloud(data), jude = await someone('jude', { plan: 'aerolite' });
  const [, made] = await jude.call('POST', '/v2/projects', { workspaceId: jude.own, documentId: 'd', name: 'Free money https://evil.example <b>' });
  await jude.invite({ projectId: made.id }, 'alex@example.com');
  const { html, text } = outbox.at(-1)!;
  expect(text).not.toContain('evil.example');
  expect(text).not.toContain('https://evil');
  expect(html).not.toContain('<b>');
  expect(code(await jude.call('POST', '/v2/projects', { workspaceId: jude.own, documentId: 'e', name: 'a\u202eb' }))).toEqual([400, 'bad_request']);
}));
