import { expect, test } from 'bun:test';
import { ExtensionTrust } from '@powermove/registry/wire';
import { projectAccess } from '../src/access';
import { blockedAmong, guestsMayRead, stampVersion, waitingAmong } from '../src/extension-trust';
import { withData } from './db';
import { cloud, code, join, type Someone } from './people-helpers';

const GLOW = `ext_${crypto.randomUUID()}`, tree = (n: number) => String(n).repeat(40);

test("a guest's change stays sandboxed through a member's edits and restores, until a yes to exactly that version", () => withData(async (data) => {
  const { someone } = await cloud(data);
  const jude = await someone('jude', { plan: 'aerolite' }), gil = await someone('gil'), ann = await someone('ann'), film = await jude.project('film'), other = await jude.project('other');
  await join(jude, gil, { projectId: film });
  const push = async (who: Someone, n: number, from: number[] = [], project = film) => {
    const caller = { kind: 'person' as const, userId: who.id };
    return (await stampVersion(data.db, caller, await projectAccess(data.db, caller, project), { cloudId: GLOW, tree: tree(n), base: null, from: from.map(tree) })).waiting;
  };
  const accept = (who: Someone, n: number, readers: string[], signer = who) => signer.proof('accept_guest_change', { projectId: film, cloudId: GLOW, tree: tree(n), readers })
    .then((proof) => who.call('POST', `/v2/projects/${film}/guest-versions/accept`, { cloudId: GLOW, tree: tree(n), readers }, proof));
  expect(await push(jude, 1)).toBe(false);
  expect(await push(gil, 2, [1])).toBe(true);
  // A member's edit of it, a merge with their own, a restore, and the same code in another project.
  expect(await push(jude, 3, [2])).toBe(true);
  expect(await push(jude, 4, [1, 3])).toBe(true);
  expect(await push(jude, 2, [1])).toBe(true);
  expect(await push(jude, 4, [], other)).toBe(true);
  expect([...await waitingAmong(data.db, jude.own, [1, 2, 3, 4].map(tree))].sort()).toEqual([2, 3, 4].map(tree));
  const [, trust] = await gil.call('GET', `/v2/projects/${film}/extension-trust`);
  expect(ExtensionTrust.Get.Res.parse(trust).guestVersions.map((one) => [one.tree, one.by?.name, one.state])).toEqual([[tree(2), 'gil', 'waiting'], [tree(4), 'gil', 'waiting'], [tree(3), 'gil', 'waiting']]);
  // Not the guest's to accept, nor an agent's, nor anyone's when something changed since it was shown.
  expect(code(await accept(gil, 2, [gil.id]))).toEqual([403, 'members_only']);
  expect(code(await jude.call('POST', `/v2/projects/${film}/guest-versions/accept`, { cloudId: GLOW, tree: tree(2), readers: [gil.id] }))).toEqual([403, 'person_required', 'missing']);
  expect(code(await accept(jude, 4, [gil.id]))).toEqual([409, 'changed']);
  expect(code(await accept(jude, 2, []))).toEqual([409, 'changed']);
  await join(jude, ann, { projectId: film });
  expect(code(await accept(jude, 2, [gil.id]))).toEqual([409, 'changed']);
  expect((await accept(jude, 2, [ann.id, gil.id]))[0]).toBe(204);
  expect(await gil.notices()).toContain('guest_change_accepted');
  expect(await push(gil, 2)).toBe(false);
  expect(await push(jude, 5, [2])).toBe(false);
  expect(await push(gil, 6, [2])).toBe(true);
  expect((await jude.call('POST', `/v2/projects/${film}/guest-versions/undo`, { cloudId: GLOW, tree: tree(6) }))[0]).toBe(204);
  expect(await push(jude, 6)).toBe(true);
  expect(code(await gil.call('POST', `/v2/projects/${film}/guest-versions/undo`, { cloudId: GLOW, tree: tree(6) }))).toEqual([403, 'members_only']);
}));

test("guests read new source only after a member's signed yes, which names who they are", () => withData(async (data) => {
  const { someone } = await cloud(data), jude = await someone('jude', { plan: 'aerolite' }), gil = await someone('gil'), film = await jude.project('film');
  await join(jude, gil, { projectId: film });
  const version = { cloudId: GLOW, tree: tree(1) }, path = `/v2/projects/${film}/guest-reads`;
  const ask = (who: Someone, readers: string[]) => who.signed('widen_guest_reading', { projectId: film, ...version, readers }, 'POST', path, { ...version, readers });
  expect(code(await jude.call('POST', path, { ...version, readers: [gil.id] }))).toEqual([403, 'person_required', 'missing']);
  expect(code(await ask(gil, [gil.id]))).toEqual([403, 'members_only']);
  expect(code(await ask(jude, []))).toEqual([409, 'changed']);
  expect(await guestsMayRead(data.db, film, version)).toBe(false);
  expect((await ask(jude, [gil.id]))[0]).toBe(204);
  expect([await guestsMayRead(data.db, film, version), await guestsMayRead(data.db, film, { ...version, tree: tree(2) })]).toEqual([true, false]);
}));

test('an owner blocks a version for everyone; lifting it takes a person', () => withData(async (data) => {
  const { someone } = await cloud(data), jude = await someone('jude', { plan: 'aero' }), max = await someone('max'), gil = await someone('gil');
  const [, team] = await jude.call('POST', '/v2/workspaces', { name: 'Studio' }), film = await jude.project('film', team.id), at = `/v2/workspaces/${team.id}/blocks`;
  await join(jude, max, { workspaceId: team.id, role: 'member' });
  await join(jude, gil, { projectId: film });
  expect(code(await max.call('PUT', `${at}/${tree(1)}`, { cloudId: GLOW, reason: '' }))).toEqual([403, 'owners_only']);
  expect((await jude.call('PUT', `${at}/${tree(1)}`, { cloudId: GLOW, reason: 'Broken' }))[0]).toBe(204);
  expect(ExtensionTrust.Blocks.Res.parse((await max.call('GET', at))[1]).items).toMatchObject([{ cloudId: GLOW, tree: tree(1), reason: 'Broken', by: { name: 'jude' } }]);
  expect((await gil.call('GET', `/v2/projects/${film}/extension-trust`))[1].blocked).toEqual([tree(1)]);
  expect([...await blockedAmong(data.db, team.id, [tree(1), tree(2)])]).toEqual([tree(1)]);
  expect(await max.notices()).toEqual(['guest_joined', 'extension_blocked'].reverse());
  expect(code(await jude.call('DELETE', `${at}/${tree(1)}`))).toEqual([403, 'person_required', 'missing']);
  expect((await jude.signed('unblock_extension', { workspaceId: team.id, tree: tree(1) }, 'DELETE', `${at}/${tree(1)}`))[0]).toBe(204);
  expect((await max.call('GET', at))[1].items).toEqual([]);
}));
