/* Two requests at the same moment. These need a real Postgres (TEST_DATABASE_URL, as in the README): the in-memory one
   runs one transaction at a time. */
import { expect, test } from 'bun:test';
import { and, eq, isNull, sql } from 'drizzle-orm';
import { projectAccess } from '../src/access';
import { localData } from '../src/db/client';
import { creditLedger, projectGuests, projects, subscriptions, uploads, workspaceInvites, workspaceMembers, workspaces } from '../src/db/schema';
import { MAX_TRANSCRIBING, reserve } from '../src/transcribe/meter';
import { reconcileAll } from '../src/billing/webhook';
import { sweepStorage } from '../src/sweep';
import { purgeBranches } from '../src/sync/branches';
import { pushLock } from '../src/sync/lines';
import { checkout, selling, stack, team } from './billing-helpers';
import { withData } from './db';
import { seedSession } from './helpers';
import { cloud, code, join, type Someone } from './people-helpers';
import { commitOf, extensionId, lineOf, objectForm, pushed, source, studio } from './sync-fixture';

const url = process.env.TEST_DATABASE_URL, race = test.skipIf(!url), ROUNDS = 12;
const statuses = (answers: [number, unknown][]) => answers.map(([status]) => status).sort();

race('two owners going at once never leave a workspace without one', () => withData(async (data) => {
  const { someone } = await cloud(data, () => localData(url!)), a = await someone('ann', { plan: 'aero' });
  const team = await a.team(), at = `/v2/workspaces/${team.id}`;
  // With someone else in it, it can't go with whoever closes their account.
  await join(a, await someone('mel'), { workspaceId: team.id, role: 'member' });
  const owners = async () => (await data.db.select().from(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, team.id), eq(workspaceMembers.role, 'owner')))).length;
  for (let round = 0; round < ROUNDS; round++) {
    const b = await someone(`bob${round}`);
    const both = async () => {
      for (const userId of [a.id, b.id]) await data.db.insert(workspaceMembers).values({ workspaceId: team.id, userId, role: 'owner' }).onConflictDoUpdate({ target: [workspaceMembers.workspaceId, workspaceMembers.userId], set: { role: 'owner' } });
    };
    await both();
    expect(statuses(await Promise.all([a.call('POST', `${at}/leave`), b.call('POST', `${at}/leave`)]))).toEqual([204, 409]);
    expect(await owners()).toBe(1);
    await both();
    await Promise.all([a.call('PATCH', `${at}/members/${b.id}`, { role: 'member' }), b.call('PATCH', `${at}/members/${a.id}`, { role: 'member' })]);
    expect(await owners()).toBe(1);
    await both();
    await Promise.all([a.call('DELETE', `${at}/members/${b.id}`), b.call('DELETE', `${at}/members/${a.id}`)]);
    expect(await owners()).toBe(1);
    await both();
    // One closes their account while the other leaves.
    const [closed, left] = await Promise.all([b.call('DELETE', '/v1/me'), a.call('POST', `${at}/leave`)]);
    expect(statuses([closed, left])).toEqual([204, 409]);
    expect(await owners()).toBe(1);
    await data.db.delete(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, team.id), eq(workspaceMembers.userId, b.id)));
  }
}), 60000);

race('one signature, one invite and one document are each used once', () => withData(async (data) => {
  const { someone } = await cloud(data, () => localData(url!)), jude = await someone('jude', { plan: 'aerolite' }), film = await jude.project('film');
  for (let round = 0; round < ROUNDS; round++) {
    const guest = await someone(`guest${round}`), proof = await jude.proof('invite', { projectId: film, to: guest.email, extensions: [] });
    const sent = await Promise.all([1, 2, 3].map(() => jude.call('POST', `/v2/projects/${film}/invites`, { to: guest.email }, proof)));
    expect(statuses(sent)).toEqual([201, 403, 403]);
    const { invite } = sent.find(([status]) => status === 201)![1];
    const yes = [await guest.proof('accept_invite', { inviteId: invite.id }), await guest.proof('accept_invite', { inviteId: invite.id })];
    const answers = await Promise.all([...yes.map((header) => guest.call('POST', `/v2/invites/${invite.id}/accept`, undefined, header)), jude.call('DELETE', `/v2/invites/${invite.id}`)]);
    // One of the three closed it; they are in only if it was theirs.
    expect(answers.filter(([status]) => status < 300)).toHaveLength(1);
    const there = await data.db.select().from(projectGuests).where(eq(projectGuests.userId, guest.id));
    expect(there).toHaveLength(answers[2]![0] === 204 ? 0 : 1);
    await data.db.delete(projectGuests);
    const pushes = await Promise.all([1, 2, 3].map(() => jude.call('POST', '/v2/projects', { workspaceId: jude.own, documentId: `d${round}`, name: 'x' })));
    expect(new Set(pushes.map(([, body]) => body.id)).size).toBe(1);
  }
}), 60000);

race('a removal waits for a push that holds access, and a push after it finds the guest gone', () => withData(async (data) => {
  const { someone } = await cloud(data, () => localData(url!)), jude = await someone('jude', { plan: 'aerolite' }), gil = await someone('gil'), film = await jude.project('film');
  await join(jude, gil, { projectId: film });
  const pusher = localData(url!), caller = { kind: 'person' as const, userId: gil.id }, order: string[] = [];
  try {
    let removal: Promise<unknown> | undefined;
    await pusher.tx(async (tx) => {
      await projectAccess(tx, caller, film, { hold: true });
      removal = jude.call('DELETE', `/v2/projects/${film}/guests/${gil.id}`).then(([status]) => order.push(`removed ${status}`));
      await new Promise((resolve) => setTimeout(resolve, 300));
      await tx.update(projects).set({ updatedAt: new Date() }).where(eq(projects.id, film));
      order.push('pushed');
    });
    await removal;
    expect(order).toEqual(['pushed', 'removed 204']);
    expect(await pusher.tx((tx) => projectAccess(tx, caller, film, { hold: true })).catch((error) => error.code)).toBe('not_found');
  } finally { await pusher.end(); }
  expect(code(await gil.call('GET', `/v2/projects/${film}`))).toEqual([404, 'not_found']);
}), 60000);

race('one person starts no more at once by spending from several workspaces', () => withData(async (data) => {
  const { someone } = await cloud(data, () => localData(url!)), a = await someone('ann', { plan: 'aero' }), teams = [a.own, ...await Promise.all([1, 2, 3].map(async (n) => (await a.team(`Studio ${n}`)).id))];
  for (const { workspaceId, currentPeriodStart, currentPeriodEnd } of await data.db.select().from(subscriptions)) {
    await data.db.insert(creditLedger).values({ workspaceId, userId: a.id, kind: 'grant', idempotencyKey: `invoice:${workspaceId}`, credits: 1000, periodStart: currentPeriodStart, periodEnd: currentPeriodEnd });
  }
  for (let round = 0; round < ROUNDS; round++) {
    const own = localData(url!), other = localData(url!);
    const asked = await Promise.allSettled([...teams, ...teams].map((workspaceId, i) => reserve(i % 2 ? own : other, { workspaceId, userId: a.id, key: `${round}:${i}`, seconds: 1, unit: 1e6, globalDailyNano: 1e15 })));
    expect(asked.filter((one) => one.status === 'fulfilled')).toHaveLength(MAX_TRANSCRIBING);
    await data.db.delete(creditLedger).where(eq(creditLedger.kind, 'hold'));
    await Promise.all([own.end(), other.end()]);
  }
}), 60000);

race('someone’s last two workspaces never both go, whoever ends which, and one that is theirs is the default', () => withData(async (data) => {
  const { someone } = await cloud(data, () => localData(url!)), statusesOf = async (...asked: Promise<[number, unknown]>[]) => statuses(await Promise.all(asked));
  const at = (id: string, more = '') => `/v2/workspaces/${id}${more}`, { db } = data;
  const leaves = (who: Someone, id: string) => who.call('POST', at(id, '/leave')), deletes = (who: Someone, id: string) => who.call('DELETE', at(id)), stepsDown = (who: Someone, id: string) => who.call('PATCH', at(id, `/members/${who.id}`), { role: 'member' });
  const ways = [
    (a: Someone, _: Someone, own: string, other: string) => [deletes(a, own), deletes(a, other)], (a: Someone, _: Someone, own: string, other: string) => [leaves(a, own), leaves(a, other)],
    (a: Someone, _: Someone, own: string, other: string) => [deletes(a, own), leaves(a, other)], (a: Someone, _: Someone, own: string, other: string) => [stepsDown(a, own), deletes(a, other)],
    // Ended by someone else, it is no fault of theirs: they have a new one, and nobody is refused for it unless it was the last.
    (a: Someone, b: Someone, own: string, other: string) => [leaves(a, own), b.call('DELETE', at(other, `/members/${a.id}`))], (a: Someone, b: Someone, own: string, other: string) => [deletes(b, own), leaves(a, other)],
    (a: Someone, b: Someone, own: string, other: string) => [deletes(b, own), b.call('DELETE', at(other, `/members/${a.id}`))],
  ];
  let made = 0;
  for (let round = 0; round < 4; round++) for (const [i, way] of ways.entries()) {
    const a = await someone(`a${++made}`), b = await someone(`b${made}`), other = (await a.call('POST', '/v2/workspaces', { name: 'Other' }))[1].id as string;
    await db.insert(workspaceMembers).values([a.own, other].map((workspaceId) => ({ workspaceId, userId: b.id, role: 'owner' as const })));
    const said = await statusesOf(...way(a, b, a.own, other));
    if (i < 4) expect([i, said]).toEqual([i, [204, 409]]);
    else if (i < 6) expect([[204, 204], [204, 409]]).toContainEqual(said);
    else expect([i, said]).toEqual([i, [204, 204]]);
    for (const who of [a, b]) {
      const owned = await db.select({ id: workspaces.id, of: workspaces.defaultOf }).from(workspaces).innerJoin(workspaceMembers, and(eq(workspaceMembers.workspaceId, workspaces.id), eq(workspaceMembers.userId, who.id), eq(workspaceMembers.role, 'owner'))).where(isNull(workspaces.deletedAt));
      expect(owned.filter((one) => one.of === who.id)).toHaveLength(1);
      expect(await db.select().from(workspaces).where(eq(workspaces.defaultOf, who.id))).toHaveLength(1);
      expect((await who.call('GET', '/v2/billing'))[0]).toBe(200);
    }
  }
}), 60000);

race('an invite answered as its workspace goes, or its sender does, lets someone in or doesn’t, and never half', () => withData(async (data) => {
  const { someone } = await cloud(data, () => localData(url!));
  for (let round = 0; round < ROUNDS; round++) for (const another of [false, true]) {
    const name = `${round}${another}`, a = await someone(`a${name}`), b = await someone(`b${name}`), c = await someone(`c${name}`), workspaceId = await a.workspace(another, 'aero');
    await data.db.insert(workspaceMembers).values({ workspaceId, userId: b.id, role: 'owner' });
    const [, { invite }] = await a.invite({ workspaceId, role: 'member' }, c.email), yes = await c.proof('accept_invite', { inviteId: invite.id });
    const goes = round % 2 ? b.call('DELETE', `/v2/workspaces/${workspaceId}`) : b.call('DELETE', `/v2/workspaces/${workspaceId}/members/${a.id}`);
    const [joined, gone] = await Promise.all([c.call('POST', `/v2/invites/${invite.id}/accept`, undefined, yes), goes]);
    expect(gone[0]).toBe(204);
    expect([200, 404, 409]).toContain(joined[0]);
    const there = await data.db.select().from(workspaceMembers).where(and(eq(workspaceMembers.workspaceId, workspaceId), eq(workspaceMembers.userId, c.id)));
    expect(there).toHaveLength(joined[0] === 200 ? 1 : 0);
    // Whoever got in before it went heard that it did.
    expect(await c.notices()).toEqual(round % 2 && joined[0] === 200 ? ['workspace_deleted'] : []);
    if (!(round % 2)) expect(await data.db.select().from(workspaceInvites).where(and(eq(workspaceInvites.id, invite.id), eq(workspaceInvites.state, 'open')))).toEqual([]);
  }
}), 60000);

race('someone invited as an extension comes in reads only what somebody said yes to', () => withData(async (data) => {
  const s = await studio(data), room = `/v2/workspaces/${s.workspace}`;
  await data.db.delete(workspaceMembers).where(eq(workspaceMembers.userId, s.member.id));
  for (let round = 0; round < ROUNDS; round++) {
    const id = extensionId(100 + round), made = await lineOf(source(`one${round}`, '1')), before = (await s.owner.ask('GET', room)).body.extensions.map((one: { id: string }) => one.id);
    await s.owner.ask('POST', `${room}/library/objects`, await objectForm(made.objects));
    const asked = { to: `x${round}@example.com`, role: 'member' as const, extensions: before };
    const [invited, added] = await Promise.all([
      s.owner.signed('invite', { workspaceId: s.workspace, ...asked }, 'POST', `${room}/invites`, asked),
      s.owner.ask('POST', `${room}/library/push`, { extensions: [{ id, extensionId: `one${round}`, from: null, to: made.commit }] }),
    ]);
    expect([[201, 403], [409, 200]]).toContainEqual([invited.status, added.status]);
    expect([invited.body?.error?.code, added.body?.error?.code]).toEqual(invited.status === 201 ? [undefined, 'person_required'] : ['changed', undefined]);
    await data.db.delete(workspaceInvites);
  }
}), 60000);

race('a plan paid for as its workspace is deleted is not left running', () => withData(async (data) => selling(async () => {
  const s = await stack({ ...data, end: async () => {} });
  try {
    for (let round = 0; round < 6; round++) {
      const a = await seedSession(data, s.env, `a${round}@example.com`), other = await team(data, [[a, 'owner']]), own = { id: a.workspaceId!, as: () => ({ ...a.headers, 'X-Powermove-Workspace': a.workspaceId! }) };
      const { id, as } = round % 2 ? own : other, session = ((await (await checkout(s, as(a))).json()) as { url: string }).url.split('/').at(-1)!;
      const [, gone] = await Promise.all([Promise.resolve(s.stripe.pay(session)).catch(() => {}), s.request(`/v2/workspaces/${id}`, { method: 'DELETE' }, a.headers)]);
      expect(gone.status).toBe(204);
      await reconcileAll(data, s.env);
      const { subscription } = s.stripe.state.sessions.get(session)!;
      if (subscription) expect(s.stripe.state.subscriptions.get(subscription as string)!.status).toBe('canceled');
    }
  } finally { await s.stop(); }
})), 60000);

race('what someone gets back, or an admin looks into, as its 30 days end is there whole', () => withData(async (data) => {
  const { env, someone } = await cloud(data), a = await someone('ann', { plan: 'aero' }), gil = await someone('gil'), long = new Date(Date.now() - 31 * 86400000), other = localData(url!);
  /** What is there after the sweep came to it while `change` was being made. */
  const swept = async (at: { film?: string; team: string }, change: { deletedAt: null } | { suspendedAt: Date }) => {
    let sweep: Promise<void> | undefined;
    await other.tx(async (tx) => {
      await tx.execute(sql`select 1 from workspaces where id = ${at.team}::uuid for update`);
      if (at.film) await tx.update(projects).set(change).where(eq(projects.id, at.film));
      else await tx.update(workspaces).set(change).where(eq(workspaces.id, at.team));
      sweep = sweepStorage(data, env.MEDIA);
      await new Promise((resolve) => setTimeout(resolve, 300));
    });
    await sweep;
    const many = async (table: typeof projects | typeof workspaceMembers) => (await data.db.select().from(table).where(eq(table.workspaceId, at.team))).length;
    return [await many(projects), await many(workspaceMembers)];
  };
  try {
    for (const change of [{ deletedAt: null }, { suspendedAt: new Date() }]) {
      const one = await a.team(), film = await a.project('film', one.id);
      await data.db.update(projects).set({ deletedAt: long }).where(eq(projects.id, film));
      expect(await swept({ film, team: one.id }, change)).toEqual([1, 1]);
      const full = await a.team(), empty = await a.team();
      await a.project('film', full.id); await join(a, gil, { workspaceId: full.id, role: 'member' });
      for (const [{ id }, there] of [[full, [1, 2]], [empty, [0, 1]]] as const) {
        await data.db.update(workspaces).set({ deletedAt: long }).where(eq(workspaces.id, id));
        expect(await swept({ team: id }, change)).toEqual([...there]);
      }
    }
  } finally { await other.end(); }
}), 60000);

race('an upload someone goes on with as its time runs out is still theirs', () => withData(async (data) => {
  const s = await studio(data), other = localData(url!), at = `/v2/projects/${s.film}/uploads`;
  const { body: { id } } = await s.member.ask('POST', at, { kind: 'media', sha: 'a'.repeat(64), size: 10 });
  await data.db.update(uploads).set({ expiresAt: new Date(Date.now() - 1000) }).where(eq(uploads.id, id));
  try {
    let sweep: Promise<void> | undefined;
    await other.tx(async (tx) => {
      await tx.update(uploads).set({ expiresAt: new Date(Date.now() + 86400000) }).where(eq(uploads.id, id));
      sweep = sweepStorage(data, s.env.MEDIA);
      await new Promise((resolve) => setTimeout(resolve, 300));
    });
    await sweep;
    expect((await s.member.ask('POST', at, { kind: 'media', sha: 'a'.repeat(64), size: 10 })).body).toMatchObject({ state: 'open', id });
  } finally { await other.end(); }
}), 60000);

race('people on one branch at the same moment never lose each other’s work', () => withData(async (data) => {
  const s = await studio(data), one = await commitOf({ a: '1' }), project = `/v2/projects/${s.film}`;
  await pushed(s.owner, s.film, null, one);
  for (let round = 0; round < ROUNDS; round++) {
    const id = crypto.randomUUID(), at = `${project}/branches/${id}`, make = () => s.owner.ask('POST', `${project}/branches`, { id, name: `Cut ${round}`, from: one.commit });
    // Made twice, it is one.
    expect((await Promise.all([make(), make()])).map(({ status }) => status)).toEqual([200, 200]);
    const [a, b] = await Promise.all([commitOf({ a: `a${round}` }, [one.commit]), commitOf({ a: `b${round}` }, [one.commit])]), both = [[s.owner, a], [s.member, b]] as const;
    await Promise.all(both.map(([who, made]) => who.send(s.film, made.objects)));
    const push = ([who, made]: typeof both[number], from = one.commit) => who.ask('POST', `${at}/push`, { from, to: made.commit });
    const answers = await Promise.all(both.map((one) => push(one))), first = answers.findIndex(({ status }) => status === 200), won = both[first]![1];
    expect(answers.map(({ status }) => status).sort()).toEqual([200, 409]);
    expect(answers[1 - first]!.body.error).toMatchObject({ code: 'moved', refs: { project: { commit: won.commit } } });
    // The other's goes on from it. Taken away meanwhile, it is taken away as it was seen, or not at all.
    const merge = await commitOf({ a: `both${round}` }, [won.commit, both[1 - first]![1].commit]);
    await s.member.send(s.film, merge.objects);
    const [on, off] = await Promise.all([push([s.member, merge], won.commit), s.owner.ask('DELETE', `${at}?commit=${won.commit}`)]);
    if (on.status === 200) { expect(off.body.error).toMatchObject({ code: 'moved', refs: { project: { commit: merge.commit } } }); await s.owner.ask('DELETE', `${at}?commit=${merge.commit}`); }
    else { expect(on.body.error).toMatchObject({ code: 'branch_removed' }); expect(off.status).toBe(204); }
  }
}), 60000);

race('a branch put back as its 30 days end is there whole', () => withData(async (data) => {
  const s = await studio(data), one = await commitOf({ a: '1' }), cut = await commitOf({ a: 'cut' }, [one.commit]), project = `/v2/projects/${s.film}`, id = crypto.randomUUID(), other = localData(url!);
  await pushed(s.owner, s.film, null, one);
  await s.owner.ask('POST', `${project}/branches`, { id, name: 'Cut', from: one.commit });
  await s.owner.send(s.film, cut.objects);
  await s.owner.ask('POST', `${project}/branches/${id}/push`, { from: one.commit, to: cut.commit });
  await data.db.execute(sql`update project_branches set removed_at = now() - interval '31 days' where id = ${id}::uuid`);
  try {
    let purge: Promise<void> | undefined;
    await other.tx(async (tx) => {
      await pushLock(tx, s.workspace);
      await tx.execute(sql`update project_branches set removed_at = null where id = ${id}::uuid`);
      purge = purgeBranches(data);
      await new Promise((resolve) => setTimeout(resolve, 300));
    });
    await purge;
    expect((await s.owner.ask('GET', `${project}/branches/${id}/refs`)).body.project).toMatchObject({ commit: cut.commit });
    expect((await s.owner.request('POST', `${project}/objects/fetch`, { objects: [cut.commit] })).status).toBe(200);
  } finally { await other.end(); }
}), 60000);
