/* Two requests at the same moment. These need a real Postgres (TEST_DATABASE_URL, as in the README): the in-memory one
   runs one transaction at a time. */
import { expect, test } from 'bun:test';
import { and, eq } from 'drizzle-orm';
import { projectAccess } from '../src/access';
import { localData } from '../src/db/client';
import { creditLedger, projectGuests, projects, subscriptions, workspaceMembers } from '../src/db/schema';
import { MAX_TRANSCRIBING, reserve } from '../src/transcribe/meter';
import { withData } from './db';
import { cloud, code, join } from './people-helpers';

const url = process.env.TEST_DATABASE_URL, race = test.skipIf(!url), ROUNDS = 12;
const statuses = (answers: [number, unknown][]) => answers.map(([status]) => status).sort();

race('two owners going at once never leave a team without one', () => withData(async (data) => {
  const { someone } = await cloud(data, () => localData(url!)), a = await someone('ann', { plan: 'aero' });
  const team = await a.team(), at = `/v2/workspaces/${team.id}`;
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
