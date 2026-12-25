import { expect, test } from 'bun:test';
import { sql } from 'drizzle-orm';
import { sha256Hex } from '@powermove/registry/git';
import { Sync } from '@powermove/registry/wire';
import type { Data } from '../src/db/client';
import { subscriptions } from '../src/db/schema';
import { runGc } from '../src/gc';
import { purgeBranches } from '../src/sync/branches';
import { withData } from './db';
import { bytesOf, commitOf, extensionId, lineOf, lock, mediaForm, pushed, source, studio, type Files, type Made, type Obj, type Studio } from './sync-fixture';

type Who = Studio['owner'];
const code = (answer: { status: number; body: any }) => [answer.status, answer.body?.error?.code];
const [glow, rig] = [extensionId(1), extensionId(2)];
const [CUT, SHORT, THIRD] = ['c1111111-0000-4000-8000-000000000000', 'c2222222-0000-4000-8000-000000000000', 'c3333333-0000-4000-8000-000000000000'];
const line = (id: string, extensionId: string, from: string | null, to: string) => ({ id, extensionId, from, to });
const refs = async (who: Who, project: string, branch?: string) => who.ask('GET', `/v2/projects/${project}/${branch ? `branches/${branch}/` : ''}refs`);
const history = async (who: Who, project: string, branch?: string) => ((await who.ask('GET', `/v2/projects/${project}/${branch ? `branches/${branch}/` : ''}history`)).body.commits ?? []).map((one: any) => one.commit);
const reads = async (who: Who, project: string, sha: string) => (await who.request('POST', `/v2/projects/${project}/objects/fetch`, { objects: [sha] })).status === 200;
const make = (who: Who, project: string, id: string, name: string, from: string) => who.ask('POST', `/v2/projects/${project}/branches`, { id, name, from });
const remove = (who: Who, project: string, id: string, commit: string) => who.ask('DELETE', `/v2/projects/${project}/branches/${id}?commit=${commit}`);
const restore = (who: Who, project: string, id: string, name?: string) => who.ask('POST', `/v2/projects/${project}/branches/${id}/restore`, { name });
const removed = async (who: Who, project: string) => (await who.ask('GET', `/v2/projects/${project}/branches/removed`)).body.branches;
async function onto(who: Who, project: string, branch: string, from: string, made: Made, { also = [], ...more }: { also?: Obj[]; [key: string]: unknown } = {}) {
  await who.send(project, [...made.objects, ...also]);
  return who.ask('POST', `/v2/projects/${project}/branches/${branch}/push`, { from, to: made.commit, ...more });
}
const asset = (sha256: string) => JSON.stringify({ kind: 'asset', id: 'a', sha256 });
const later = async (data: Data, days: number) => { await data.db.execute(sql.raw(`update project_branches set removed_at = removed_at - interval '${days} days' where removed_at is not null`)); await purgeBranches(data); };

/** The film with one version, and a cut made from it. */
async function cutting(data: Data) {
  const s = await studio(data), one = await commitOf({ a: '1' });
  await pushed(s.owner, s.film, null, one);
  const made = await make(s.member, s.film, CUT, 'Alternate cut', one.commit);
  if (made.status !== 200) throw new Error(JSON.stringify(made));
  return { ...s, one, made: made.body };
}

test('a branch goes its own way beside Main, and is brought back into it', () => withData(async (data) => {
  const s = await cutting(data);
  expect(s.made).toMatchObject({ project: { commit: s.one.commit }, main: { commit: s.one.commit }, branches: [{ id: CUT, name: 'Alternate cut', commit: s.one.commit, waiting: false, by: { user: { id: s.member.id } }, madeBy: { user: { id: s.member.id } } }] });
  const cut = await commitOf({ a: '1', b: 'cut' }, [s.one.commit]), two = await commitOf({ a: '2' }, [s.one.commit]);
  expect((await onto(s.owner, s.film, CUT, s.one.commit, cut)).body).toMatchObject({ project: { commit: cut.commit, by: { user: { id: s.owner.id } } }, main: { commit: s.one.commit } });
  expect((await pushed(s.owner, s.film, s.one.commit, two)).body).toMatchObject({ project: { commit: two.commit }, branches: [{ commit: cut.commit }] });
  expect(await history(s.owner, s.film)).toEqual([two.commit, s.one.commit]);
  expect(await history(s.guest, s.film, CUT)).toEqual([cut.commit, s.one.commit]);
  // One that is behind is told where that branch is, not Main.
  const late = await commitOf({ a: '1', c: 'late' }, [s.one.commit]);
  expect((await onto(s.member, s.film, CUT, s.one.commit, late)).body.error).toMatchObject({ code: 'moved', refs: { project: { commit: cut.commit }, main: { commit: two.commit } } });
  expect(await history(s.member, s.film, CUT)).toEqual([cut.commit, s.one.commit]);
  // Into Main, and the branch on to where Main is.
  const merge = await commitOf({ a: '2', b: 'cut' }, [two.commit, cut.commit]);
  expect((await pushed(s.owner, s.film, two.commit, merge)).status).toBe(200);
  expect(new Set(await history(s.owner, s.film))).toEqual(new Set([merge, two, cut, s.one].map((made) => made.commit)));
  expect((await onto(s.guest, s.film, CUT, cut.commit, merge)).body).toMatchObject({ project: { commit: merge.commit }, main: { commit: merge.commit } });
  expect(code(await onto(s.member, s.film, CUT, merge.commit, cut))).toEqual([200, undefined]);
  expect((await refs(s.owner, s.film, CUT)).body.project.commit).toBe(merge.commit);
}));

test('Main takes a branch that brought the versions Main itself had not sent', () => withData(async (data) => {
  const s = await cutting(data), mine = await commitOf({ a: 'mine' }, [s.one.commit]), cut = await commitOf({ a: 'cut' }, [mine.commit]);
  await s.member.send(s.film, mine.objects);
  expect(code(await onto(s.member, s.film, CUT, s.one.commit, cut))).toEqual([200, undefined]);
  const merge = await commitOf({ a: 'cut' }, [mine.commit, cut.commit]), aside = await commitOf({ a: 'aside' }, [s.one.commit]);
  expect((await pushed(s.member, s.film, s.one.commit, merge)).body).toMatchObject({ project: { commit: merge.commit } });
  expect(new Set(await history(s.owner, s.film))).toEqual(new Set([merge, cut, mine, s.one].map((made) => made.commit)));
  // One made from another branch's alone still leaves Main's out.
  await pushed(s.owner, s.film, merge.commit, await commitOf({ a: 'on' }, [merge.commit]));
  const now = (await refs(s.owner, s.film)).body.project.commit;
  expect((await pushed(s.member, s.film, now, await commitOf({ a: 'out' }, [cut.commit]))).body.error).toMatchObject({ code: 'not_forward', reason: 'parents' });
  expect((await pushed(s.member, s.film, now, aside)).body.error).toMatchObject({ code: 'not_forward', reason: 'parents' });
}));

test('a branch is made once, from a version the project has, under a name of its own', () => withData(async (data) => {
  const s = await cutting(data), cut = await commitOf({ a: 'cut' }, [s.one.commit]), elsewhere = await commitOf({ x: '1' });
  await onto(s.member, s.film, CUT, s.one.commit, cut);
  await pushed(s.owner, s.other, null, elsewhere);
  // Asked again after the answer got lost, it is the same one, wherever it is by now.
  expect((await make(s.member, s.film, CUT, 'Alternate cut', s.one.commit)).body).toMatchObject({ project: { commit: cut.commit }, branches: [{ id: CUT }] });
  expect((await make(s.member, s.film, SHORT, 'ALTERNATE cut', s.one.commit)).body.error).toEqual({ code: 'branch_exists', branch: { id: CUT, name: 'Alternate cut' } });
  expect(code(await make(s.member, s.film, SHORT, 'main', s.one.commit))).toEqual([400, 'bad_request']);
  expect((await make(s.member, s.film, SHORT, 'Short', elsewhere.commit)).body.error).toMatchObject({ code: 'not_forward', commits: [elsewhere.commit] });
  expect(code(await make(s.stranger, s.film, SHORT, 'Short', s.one.commit))).toEqual([404, 'not_found']);
  expect((await make(s.member, s.film, SHORT, 'Short', cut.commit)).status).toBe(200);
  expect((await make(s.member, s.film, SHORT, 'Short', s.one.commit)).status).toBe(200);
  const third = await commitOf({ a: '3' }, [s.one.commit]);
  await pushed(s.owner, s.film, s.one.commit, third);
  expect((await make(s.member, s.film, SHORT, 'Short', third.commit)).body.error).toEqual({ code: 'branch_exists', branch: { id: SHORT, name: 'Short' } });
  // It is that project's alone.
  expect(code(await refs(s.owner, s.other, CUT))).toEqual([404, 'not_found']);
  expect(code(await make(s.owner, s.other, CUT, 'Mine', elsewhere.commit))).toEqual([400, 'bad_request']);
  expect(code(await onto(s.owner, s.other, CUT, elsewhere.commit, await commitOf({ x: '2' }, [elsewhere.commit])))).toEqual([404, 'not_found']);
  expect((await s.owner.ask('PATCH', `/v2/projects/${s.film}/branches/${SHORT}`, { name: 'Shorter' })).body.branches.map((one: any) => one.name).sort()).toEqual(['Alternate cut', 'Shorter']);
  expect(code(await s.owner.ask('PATCH', `/v2/projects/${s.film}/branches/${SHORT}`, { name: 'alternate CUT' }))).toEqual([409, 'branch_exists']);
  expect(code(await s.guest.ask('PATCH', `/v2/projects/${s.film}/branches/${SHORT}`, { name: 'Mine' }))).toEqual([403, 'members_only']);
  await data.db.delete(subscriptions);
  expect((await make(s.member, s.film, THIRD, 'Third', s.one.commit)).status).toBe(402);
}));

test('an app that knows only Main is told of Main, and moves nothing else', () => withData(async (data) => {
  const s = await cutting(data), cut = await commitOf({ a: 'cut' }, [s.one.commit]);
  const known = (body: any) => ({ project: body.project, extensions: body.extensions, held: body.held, blocked: body.blocked, as: body.as });
  const before = known((await refs(s.owner, s.film)).body), v1 = await lineOf(source('glow', 'one'));
  const with_ = await commitOf({ a: 'cut', ...lock({ [glow]: { id: 'glow', tree: v1.tree } }) }, [cut.commit]);
  await onto(s.member, s.film, CUT, s.one.commit, cut);
  const yes = { workspaceId: s.workspace, extensions: [`${glow} ${v1.tree}`] }, path = `/v2/projects/${s.film}/branches/${CUT}/push`, body = { from: cut.commit, to: with_.commit, extensions: [line(glow, 'glow', null, v1.commit)], withhold: true };
  const first = await onto(s.member, s.film, CUT, cut.commit, with_, { also: v1.objects, extensions: body.extensions, withhold: true });
  if (first.body?.error?.code === 'person_required') expect((await s.member.signed('share_extension', { ...yes, extensions: first.body.error.extensions }, 'POST', path, body)).status).toBe(200);
  expect((await refs(s.owner, s.film, CUT)).body.extensions).toMatchObject([{ id: glow }]);
  // What the branch uses isn't Main's, nor are its versions.
  expect(known((await refs(s.owner, s.film)).body)).toEqual(before);
  expect(await history(s.owner, s.film)).toEqual([s.one.commit]);
  // Its version put on Main is news there: being in the project isn't being on Main.
  expect((await s.owner.ask('POST', `/v2/projects/${s.film}/push`, { from: s.one.commit, to: cut.commit })).body).toMatchObject({ project: { commit: cut.commit } });
  expect(await history(s.owner, s.film)).toEqual([cut.commit, s.one.commit]);
  // Its owner can't end branches they weren't shown.
  const root = await commitOf({ a: 'anew' }), restart = (at?: string, branches = at && [{ id: CUT, commit: at }]) => s.owner.signed('start_history_again', { projectId: s.film, from: cut.commit, to: root.commit, extensions: [], ...at && { branches: [`${CUT} ${at}`] } }, 'POST', `/v2/projects/${s.film}/restart`, { from: cut.commit, to: root.commit, branches });
  await s.owner.send(s.film, root.objects);
  expect(code(await restart())).toEqual([409, 'changed']);
  // Nor what someone put on one since.
  const newer = await commitOf({ a: 'newer' }, [with_.commit]);
  expect((await onto(s.member, s.film, CUT, with_.commit, newer)).status).toBe(200);
  expect(code(await restart(with_.commit))).toEqual([409, 'changed']);
  for (const { commit } of [with_, newer]) expect(await reads(s.member, s.film, commit)).toBe(true);
  // What was signed is what is ended.
  expect(code(await s.owner.signed('start_history_again', { projectId: s.film, from: cut.commit, to: root.commit, extensions: [] }, 'POST', `/v2/projects/${s.film}/restart`, { from: cut.commit, to: root.commit, branches: [{ id: CUT, commit: newer.commit }] }))).toEqual([403, 'person_required']);
  // One that is gone by now is no longer what they were shown either.
  await remove(s.member, s.film, CUT, newer.commit);
  expect(code(await restart(newer.commit))).toEqual([409, 'changed']);
  await restore(s.member, s.film, CUT);
  expect((await restart(newer.commit)).body).toMatchObject({ project: { commit: root.commit }, branches: [] });
  expect(await reads(s.owner, s.film, with_.commit)).toBe(false);
  expect((await restart(newer.commit)).status).toBe(200);
  expect(code(await restore(s.owner, s.film, CUT))).toEqual([404, 'not_found']);
}));

test('a guest reads nothing through a branch that they couldn’t otherwise', () => withData(async (data) => {
  const s = await cutting(data), clip = bytesOf('unseen clip'), sha256 = await sha256Hex(clip), drive = 'd'.repeat(64);
  await s.member.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm([clip]));
  const r1 = await lineOf(source('rig', 'secret')), entries = lock({ [rig]: { id: 'rig', tree: r1.tree } });
  const hidden = await commitOf({ a: 'hidden', 'assets/a.json': asset(sha256), 'assets/b.json': asset(drive), ...entries }, [s.one.commit]);
  const more = { also: r1.objects, extensions: [line(rig, 'rig', null, r1.commit)], driveMedia: [{ sha256: drive, size: 9 }] };
  const asked = await onto(s.member, s.film, CUT, s.one.commit, hidden, more);
  expect(asked.body.error).toMatchObject({ code: 'needs_yes', exposures: [{ projectId: s.film, extensions: [{ id: rig, tree: r1.tree }] }] });
  const push = { from: s.one.commit, to: hidden.commit, extensions: more.extensions, driveMedia: more.driveMedia, withhold: true }, path = `/v2/projects/${s.film}/branches/${CUT}/push`;
  const first = await s.member.ask('POST', path, push);
  if (first.status !== 200) expect((await s.member.signed('share_extension', { workspaceId: s.workspace, extensions: first.body.error.extensions }, 'POST', path, push)).status).toBe(200);
  // One made from it starts for guests at the last version before it that is theirs.
  expect((await make(s.member, s.film, SHORT, 'Short', hidden.commit)).status).toBe(200);
  await s.member.ask('PUT', `/v2/projects/${s.film}/versions/${hidden.commit}/name`, { name: 'The big secret' });
  await s.member.ask('PUT', `/v2/projects/${s.film}/versions/${s.one.commit}/name`, { name: 'First' });

  const secrets = [hidden.commit, hidden.tree, r1.commit, r1.tree, ...hidden.objects.map(({ sha }) => sha)];
  const nothing = async () => {
    for (const branch of [undefined, CUT, SHORT]) {
      const { body } = await refs(s.guest, s.film, branch);
      expect(body).toMatchObject({ extensions: [], held: [], names: [{ commit: s.one.commit, name: 'First' }] });
      for (const secret of [...secrets, sha256, drive]) expect(JSON.stringify(body)).not.toContain(secret);
      expect(await history(s.guest, s.film, branch)).not.toContain(hidden.commit);
    }
    for (const sha of secrets) expect(await reads(s.guest, s.film, sha)).toBe(false);
    expect((await s.guest.ask('POST', `/v2/projects/${s.film}/missing`, { objects: [hidden.commit, r1.tree], media: [sha256, drive] })).body).toEqual({ objects: expect.arrayContaining([hidden.commit, r1.tree]), media: expect.arrayContaining([sha256, drive]) });
    for (const { state } of (await s.guest.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha256, drive] })).body.media) expect(state).toBe('unknown');
    const listed = await s.guest.ask('POST', `/v2/projects/${s.film}/objects/list`, { want: [hidden.commit], have: [] });
    expect(JSON.stringify(listed.body?.objects ?? [])).not.toContain(hidden.tree);
  };
  await nothing();
  expect((await refs(s.guest, s.film)).body).toMatchObject({ project: { commit: s.one.commit, waiting: false }, branches: [{ id: CUT, commit: s.one.commit, waiting: true }, { id: SHORT, commit: s.one.commit, waiting: true }] });
  // Nor by naming it: as where a branch begins, as what theirs comes from, or as where one goes.
  expect((await make(s.guest, s.film, THIRD, 'Mine', hidden.commit)).body.error).toMatchObject({ code: 'not_forward' });
  for (const parents of [[hidden.commit], [s.one.commit, hidden.commit]]) expect((await pushed(s.guest, s.film, s.one.commit, await commitOf({ a: '9' }, parents))).status).toBeGreaterThanOrEqual(400);
  expect((await s.guest.ask('POST', `/v2/projects/${s.film}/push`, { from: s.one.commit, to: hidden.commit })).status).toBeGreaterThanOrEqual(400);
  expect((await pushed(s.guest, s.film, s.one.commit, await commitOf({ 'assets/mine.json': asset(drive).replace('"a"', '"mine"') }, [s.one.commit]))).body.error).toMatchObject({ code: 'objects_missing' });
  expect((await s.guest.ask('PUT', `/v2/projects/${s.film}/versions/${hidden.commit}/name`, { name: 'x' })).status).toBe(404);
  await nothing();
  // Main goes on for them all the while, and moving on opens nothing of the branch.
  const two = await commitOf({ a: '2' }, [s.one.commit]), three = await commitOf({ a: '3' }, [two.commit]);
  expect((await pushed(s.guest, s.film, s.one.commit, two)).status).toBe(200);
  expect((await pushed(s.member, s.film, two.commit, three)).status).toBe(200);
  expect((await refs(s.guest, s.film)).body.project).toMatchObject({ commit: three.commit, waiting: false });
  await nothing();
  // A person's yes, which is the project's, lets them on.
  const body = { guests: [s.guest.id], extensions: [{ id: rig, tree: r1.tree }] };
  expect((await s.member.signed('widen_guest_reading', { projectId: s.film, guests: body.guests, extensions: [`${rig} ${r1.tree}`] }, 'POST', `/v2/projects/${s.film}/exposure`, body)).body.main.commit).toBe(three.commit);
  expect((await refs(s.guest, s.film, CUT)).body).toMatchObject({ project: { commit: hidden.commit, waiting: false }, extensions: [{ id: rig, commit: r1.commit }], names: [{ name: 'First' }, { name: 'The big secret' }] });
  expect(await reads(s.guest, s.film, r1.tree)).toBe(true);
  expect((await s.guest.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [sha256] })).body.media[0].state).toBe('stored');
}));

test('a branch a guest may read nothing of is none they are told of', () => withData(async (data) => {
  const s = await studio(data), r1 = await lineOf(source('rig', 'secret')), one = await commitOf(lock({ [rig]: { id: 'rig', tree: r1.tree } }));
  await pushed(s.member, s.film, null, one, { also: r1.objects, extensions: [line(rig, 'rig', null, r1.commit)], withhold: true });
  await make(s.member, s.film, CUT, 'Secret cut', one.commit);
  expect((await refs(s.member, s.film)).body.branches).toHaveLength(1);
  expect((await refs(s.guest, s.film)).body).toMatchObject({ project: null, main: null, branches: [], names: [] });
  for (const answer of [await refs(s.guest, s.film, CUT), await s.guest.ask('GET', `/v2/projects/${s.film}/branches/${CUT}/history`), await s.guest.ask('GET', `/v2/projects/${s.film}/branches/${CUT}/renders/people`), await remove(s.guest, s.film, CUT, one.commit)]) expect(code(answer)).toEqual([404, 'not_found']);
  await remove(s.member, s.film, CUT, one.commit);
  expect(code(await refs(s.guest, s.film, CUT))).toEqual([404, 'not_found']);
  expect(await removed(s.guest, s.film)).toEqual([]);
}));

test('taking a branch away is as it was last seen, and can be undone for 30 days', () => withData(async (data) => {
  const s = await cutting(data), cut = await commitOf({ a: 'cut' }, [s.one.commit]), after = await commitOf({ a: 'after' }, [cut.commit]);
  await onto(s.owner, s.film, CUT, s.one.commit, cut);
  // Someone pushed to it since.
  expect((await remove(s.member, s.film, CUT, s.one.commit)).body.error).toMatchObject({ code: 'moved', refs: { project: { commit: cut.commit } } });
  expect(code(await remove(s.guest, s.film, CUT, cut.commit))).toEqual([403, 'members_only']);
  expect((await remove(s.member, s.film, CUT, cut.commit)).status).toBe(204);
  expect((await remove(s.member, s.film, CUT, cut.commit)).status).toBe(204);
  expect((await refs(s.owner, s.film)).body.branches).toEqual([]);
  const [gone] = await removed(s.owner, s.film);
  expect(gone).toMatchObject({ id: CUT, name: 'Alternate cut', commit: cut.commit, removedBy: { user: { id: s.member.id } } });
  expect(Date.parse(gone.goneAt) - Date.now()).toBeGreaterThan(29.9 * 86_400_000);
  // Nothing is pushed into the dark.
  expect((await onto(s.owner, s.film, CUT, cut.commit, after)).body.error).toEqual({ code: 'branch_removed', branch: gone });
  expect((await refs(s.owner, s.film, CUT)).body.error).toEqual({ code: 'branch_removed', branch: gone });
  expect(await removed(s.guest, s.film)).toEqual([]);
  expect(code(await restore(s.guest, s.film, CUT))).toEqual([403, 'members_only']);
  // Its name was free, and somebody took it.
  await make(s.owner, s.film, SHORT, 'Alternate cut', s.one.commit);
  await later(data, 29);
  await runGc(data, s.env);
  expect(code(await restore(s.owner, s.film, CUT))).toEqual([409, 'branch_exists']);
  expect((await restore(s.owner, s.film, CUT, 'The old cut')).body).toMatchObject({ project: { commit: cut.commit }, branches: expect.arrayContaining([expect.objectContaining({ id: CUT, name: 'The old cut' })]) });
  expect((await onto(s.owner, s.film, CUT, cut.commit, after)).status).toBe(200);
  await remove(s.member, s.film, CUT, after.commit);
  // Over is over, also before the clean-up came by.
  await data.db.execute(sql`update project_branches set removed_at = removed_at - interval '31 days' where id = ${CUT}::uuid`);
  expect(code(await restore(s.owner, s.film, CUT))).toEqual([404, 'not_found']);
  expect(await removed(s.owner, s.film)).toEqual([]);
  // A guest looks after those they made.
  expect((await make(s.guest, s.film, THIRD, 'By a guest', s.one.commit)).status).toBe(200);
  expect((await remove(s.guest, s.film, THIRD, s.one.commit)).status).toBe(204);
  expect(await removed(s.guest, s.film)).toMatchObject([{ id: THIRD }]);
  expect((await restore(s.guest, s.film, THIRD)).status).toBe(200);
}));

test('clean-up takes nothing a branch still has, and in the end only what no other has', () => withData(async (data) => {
  const s = await cutting(data), files = [bytesOf('kept'), bytesOf('merged'), bytesOf('only there')], [kept, merged, only] = await Promise.all(files.map(sha256Hex)) as [string, string, string];
  await s.owner.ask('POST', `/v2/projects/${s.film}/media`, await mediaForm(files));
  const base = `/v2/workspaces/${s.workspace}/storage`, used = async () => (await s.owner.ask('GET', base)).body.used;
  const cut1 = await commitOf({ 'assets/a.json': asset(merged), 'assets/k.json': asset(kept) }, [s.one.commit]), cut2 = await commitOf({ 'assets/a.json': asset(only), 'assets/k.json': asset(kept) }, [cut1.commit]);
  await onto(s.member, s.film, CUT, s.one.commit, cut1);
  const merge = await commitOf({ 'assets/k.json': asset(kept) }, [s.one.commit, cut1.commit]);
  await pushed(s.owner, s.film, s.one.commit, merge);
  await onto(s.member, s.film, CUT, cut1.commit, cut2);
  // Another branch of the same counts nothing.
  const before = await used();
  await make(s.member, s.film, SHORT, 'Short', cut2.commit);
  expect(await used()).toBe(before);
  const take = async (sha256: string) => (await s.owner.ask('POST', `${base}/remove`, { media: [sha256] })).body;
  const old = async () => (await s.owner.ask('GET', `${base}/old`)).body.media.map((one: any) => one.sha256);
  // Files no newest version has, Main's or a branch's, are old ones.
  expect(await old()).toEqual([merged]);
  expect((await take(only)).error).toEqual({ code: 'in_use', media: [only] });
  await remove(s.member, s.film, SHORT, cut2.commit);
  await remove(s.member, s.film, CUT, cut2.commit);
  // Gone but for undoing it, which would need them.
  expect(await old()).toEqual([merged]);
  expect((await take(only)).error).toEqual({ code: 'in_use', media: [only] });
  const cleaned = async (days: number) => {
    await later(data, days);
    for (const [table, column] of [['workspace_objects', 'dropped_at'], ['workspace_media', 'removed_at'], ['objects', 'last_seen_at']]) await data.db.execute(sql.raw(`update ${table} set ${column} = ${column} - interval '1 day' where ${column} is not null`));
    await runGc(data, s.env);
  };
  await cleaned(29);
  expect(await used()).toBe(before);
  for (const sha of [cut1, cut2].flatMap((made) => [made.commit, made.tree])) expect(await reads(s.owner, s.film, sha)).toBe(true);
  // One comes back, and keeps all of it when the other's time is over.
  expect((await restore(s.member, s.film, SHORT)).body.project.commit).toBe(cut2.commit);
  await cleaned(2);
  expect(await reads(s.owner, s.film, cut2.commit)).toBe(true);
  expect((await s.member.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [only] })).body.media[0].state).toBe('stored');
  await remove(s.member, s.film, SHORT, cut2.commit);
  await cleaned(31);
  // What was merged is Main's history.
  for (const sha of [cut1.commit, cut1.tree, merge.commit]) expect(await reads(s.owner, s.film, sha)).toBe(true);
  expect(new Set(await history(s.owner, s.film))).toEqual(new Set([merge.commit, cut1.commit, s.one.commit]));
  for (const sha of [cut2.commit, cut2.tree]) expect(await reads(s.owner, s.film, sha)).toBe(false);
  expect(Object.fromEntries((await s.member.ask('POST', `/v2/projects/${s.film}/downloads`, { media: [kept, merged, only] })).body.media.map((one: any) => [one.sha256, one.state]))).toEqual({ [kept]: 'stored', [merged]: 'stored', [only]: 'unknown' });
  expect(await used()).toBeLessThan(before);
}));

test('a guest’s change and a blocked version are what they are on every branch', () => withData(async (data) => {
  const s = await studio(data), v1 = await lineOf(source('glow', 'one')), one = await commitOf(lock({ [glow]: { id: 'glow', tree: v1.tree } }));
  await pushed(s.owner, s.film, null, one, { also: v1.objects, extensions: [line(glow, 'glow', null, v1.commit)], withhold: true });
  await s.owner.signed('widen_guest_reading', { projectId: s.film, guests: [s.guest.id], extensions: [`${glow} ${v1.tree}`] }, 'POST', `/v2/projects/${s.film}/exposure`, { guests: [s.guest.id], extensions: [{ id: glow, tree: v1.tree }] });
  await make(s.guest, s.film, CUT, 'Theirs', one.commit);
  const theirs = await commitOf(source('glow', 'guest')), held: Files = lock({ [glow]: { id: 'glow', tree: theirs.tree, held: { base: v1.commit } } }), changed = await commitOf(held, [one.commit]);
  expect((await onto(s.guest, s.film, CUT, one.commit, changed, { also: theirs.objects })).status).toBe(200);
  // Main has none of it.
  expect((await refs(s.member, s.film)).body).toMatchObject({ held: [], extensions: [{ id: glow }] });
  expect((await refs(s.member, s.film, CUT)).body.held).toMatchObject([{ id: glow, tree: theirs.tree, guests: [{ user: { id: s.guest.id } }] }]);
  // Brought into Main by a member it is still the guest's, and in no line until a person says yes, on whichever branch it is.
  const merge = await commitOf(held, [one.commit, changed.commit]), v2 = await lineOf(source('glow', 'guest'), [v1.commit]), plain = await commitOf(lock({ [glow]: { id: 'glow', tree: theirs.tree } }), [merge.commit]);
  expect((await pushed(s.member, s.film, one.commit, plain, { also: [...merge.objects, ...v2.objects], extensions: [line(glow, 'glow', v1.commit, v2.commit)] })).body.error).toMatchObject({ code: 'guest_change' });
  const yes = { id: glow, tree: theirs.tree, guests: [s.guest.id] };
  expect((await s.member.signed('accept_guest_change', { projectId: s.film, ...yes }, 'POST', `/v2/projects/${s.film}/accept`, yes)).status).toBe(200);
  expect((await refs(s.member, s.film, CUT)).body.held).toMatchObject([{ id: glow, guests: [] }]);
  expect((await s.owner.ask('PUT', `/v2/workspaces/${s.workspace}/blocked/${glow}/${theirs.tree}`)).status).toBe(204);
  for (const branch of [undefined, CUT]) for (const who of [s.member, s.guest]) expect((await refs(who, s.film, branch)).body.blocked).toMatchObject([{ id: glow, tree: theirs.tree }]);
}));

test('a version is called one thing, by whoever said it last', () => withData(async (data) => {
  const s = await cutting(data), name = (who: Who, commit: string, called: string | null) => who.ask('PUT', `/v2/projects/${s.film}/versions/${commit}/name`, { name: called });
  expect((await name(s.owner, s.one.commit, ' Rough cut ')).status).toBe(204);
  expect((await name(s.guest, s.one.commit, 'Picture lock')).status).toBe(204);
  expect((await refs(s.member, s.film, CUT)).body.names).toMatchObject([{ commit: s.one.commit, name: 'Picture lock', by: { user: { id: s.guest.id }, as: 'guest' } }]);
  expect((await name(s.owner, s.one.commit, '')).status).toBe(400);
  expect((await name(s.stranger, s.one.commit, 'x')).status).toBe(404);
  expect((await name(s.owner, 'a'.repeat(40), 'x')).status).toBe(404);
  await name(s.owner, s.one.commit, null);
  expect((await refs(s.member, s.film)).body.names).toEqual([]);
}));

test('everyone sees who has which version, as far as they may read it', () => withData(async (data) => {
  const s = await cutting(data), cut = await commitOf({ a: 'cut' }, [s.one.commit]), r1 = await lineOf(source('rig', 'secret')), hidden = await commitOf(lock({ [rig]: { id: 'rig', tree: r1.tree } }), [s.one.commit]);
  const who = async (as: Who) => Object.fromEntries((await as.ask('GET', `/v2/projects/${s.film}/people/versions`)).body.people.map((one: any) => [one.user.id, one.has && [one.has.commit, one.has.branch]]));
  const has = (as: Who, commit: string, branch: string | null = null) => as.ask('PUT', `/v2/projects/${s.film}/versions/${commit}/has`, { branch });
  // A push says it by itself; the others say what they took in. Nobody is said to have what they never opened.
  expect(await who(s.owner)).toEqual({ [s.owner.id]: [s.one.commit, null], [s.member.id]: null, [s.guest.id]: null });
  expect((await has(s.member, s.one.commit)).status).toBe(204);
  await onto(s.member, s.film, CUT, s.one.commit, cut);
  expect((await has(s.guest, cut.commit, CUT)).status).toBe(204);
  expect(await who(s.owner)).toEqual({ [s.owner.id]: [s.one.commit, null], [s.member.id]: [cut.commit, CUT], [s.guest.id]: [cut.commit, CUT] });
  // Said again, it is still since when they had it.
  const at = async () => (await s.owner.ask('GET', `/v2/projects/${s.film}/people/versions`)).body.people.find((one: any) => one.user.id === s.guest.id).has.at, before = await at();
  await has(s.guest, cut.commit, CUT);
  expect(await at()).toBe(before);
  // A guest is shown the owners and guests, and of a version kept from them only that there is one.
  await pushed(s.owner, s.film, s.one.commit, hidden, { also: r1.objects, extensions: [line(rig, 'rig', null, r1.commit)], withhold: true });
  expect(await who(s.member)).toMatchObject({ [s.owner.id]: [hidden.commit, null] });
  expect(await who(s.guest)).toEqual({ [s.owner.id]: [null, null], [s.guest.id]: [cut.commit, CUT] });
  expect(code(await has(s.guest, hidden.commit))).toEqual([404, 'not_found']);
  expect(code(await has(s.member, 'a'.repeat(40)))).toEqual([404, 'not_found']);
  expect(code(await has(s.member, s.one.commit, SHORT))).toEqual([404, 'not_found']);
  expect(code(await has(s.stranger, s.one.commit))).toEqual([404, 'not_found']);
  expect(code(await s.stranger.ask('GET', `/v2/projects/${s.film}/people/versions`))).toEqual([404, 'not_found']);
}));

test('a guest isn’t told which member made or removed a branch, or named a version, unless they know them', () => withData(async (data) => {
  const s = await cutting(data), at = `/v2/projects/${s.film}`, two = await commitOf({ a: '2' }, [s.one.commit]);
  await make(s.member, s.film, CUT, 'Cut', s.one.commit);
  await s.member.ask('PUT', `${at}/versions/${s.one.commit}/name`, { name: 'Lock' });
  const nobody = () => ({ user: null, as: 'member', at: null });
  expect((await refs(s.guest, s.film)).body).toMatchObject({ project: { by: { user: { id: s.owner.id } } }, branches: [{ id: CUT, by: nobody(), madeBy: nobody() }], names: [{ name: 'Lock', by: nobody() }] });
  expect((await refs(s.owner, s.film)).body).toMatchObject({ branches: [{ madeBy: { user: { id: s.member.id } } }], names: [{ by: { user: { id: s.member.id } } }] });
  await make(s.guest, s.film, SHORT, 'Theirs', s.one.commit);
  await remove(s.member, s.film, SHORT, s.one.commit);
  expect(await removed(s.guest, s.film)).toMatchObject([{ id: SHORT, removedBy: nobody() }]);
  expect((await refs(s.guest, s.film, SHORT)).body.error).toMatchObject({ code: 'branch_removed', branch: { removedBy: nobody() } });
  // Once they pushed what the guest reads, they are someone.
  await pushed(s.member, s.film, s.one.commit, two);
  expect((await refs(s.guest, s.film)).body).toMatchObject({ branches: [{ madeBy: { user: { id: s.member.id } } }], names: [{ by: { user: { id: s.member.id } } }] });
  expect(await removed(s.guest, s.film)).toMatchObject([{ removedBy: { user: { id: s.member.id } } }]);
}));

test('a name that is taken by a branch a guest reads nothing of says only that', () => withData(async (data) => {
  const s = await studio(data), r1 = await lineOf(source('rig', 'secret')), old = await commitOf(lock({ [rig]: { id: 'rig', tree: r1.tree } })), open = await commitOf({ a: '1' }, [old.commit]);
  await pushed(s.member, s.film, null, old, { also: r1.objects, extensions: [line(rig, 'rig', null, r1.commit)], withhold: true });
  await make(s.member, s.film, CUT, 'Secret cut', old.commit);
  expect((await pushed(s.member, s.film, old.commit, open, { withhold: true })).status).toBe(200);
  expect((await refs(s.guest, s.film)).body).toMatchObject({ main: { commit: open.commit }, branches: [] });
  expect((await make(s.guest, s.film, SHORT, 'secret CUT', open.commit)).body.error).toEqual({ code: 'branch_exists', branch: { id: SHORT, name: 'secret CUT' } });
  expect((await make(s.member, s.film, SHORT, 'secret CUT', open.commit)).body.error).toEqual({ code: 'branch_exists', branch: { id: CUT, name: 'Secret cut' } });
}));

test('a branch’s name shows all it says, and looks like no other', () => withData(async (data) => {
  const s = await cutting(data), at = `/v2/projects/${s.film}`, named = async (name: string) => code(await make(s.guest, s.film, crypto.randomUUID(), name, s.one.commit));
  for (const name of ['Ma\u200bin', '\u202eniaM', 'Main\u200e', 'Main\nand more', 'Ma\u200din']) expect([name, await named(name)]).toEqual([name, [400, 'bad_request']]);
  expect(code(await s.guest.ask('PUT', `${at}/versions/${s.one.commit}/name`, { name: 'Final\u202e' }))).toEqual([400, 'bad_request']);
  for (const name of ['👨‍👩‍👧 cut', 'می‌خواهم', 'क्‍ष', 'İzmir']) expect([name, await named(name)]).toEqual([name, [200, undefined]]);
  expect(await named('Final cut')).toEqual([200, undefined]);
  for (const name of ['میخواهم', 'क्ष', 'i\u0307zmir', 'Final\u00a0cut', 'final  CUT']) expect([name, await named(name)]).toEqual([name, [409, 'branch_exists']]);
  // One from before names had to be so is still read, and still taken.
  await data.db.execute(sql`update project_branches set name = ${'Ro\u200bugh'} where name = 'क्‍ष'`);
  const [old] = (await refs(s.guest, s.film)).body.branches.filter((one: any) => one.name === 'Ro\u200bugh');
  expect(Sync.Refs.Res.safeParse((await refs(s.guest, s.film)).body).success).toBe(true);
  expect(await named('rough')).toEqual([409, 'branch_exists']);
  await remove(s.owner, s.film, old.id, s.one.commit);
  expect((await restore(s.owner, s.film, old.id)).status).toBe(200);
}));

test('a guest is told of nothing that only a removed branch has, but what they made they can take on', () => withData(async (data) => {
  const s = await cutting(data), at = `/v2/projects/${s.film}`, cut = await commitOf({ a: 'cut' }, [s.one.commit]), name = (commit: string, called: string) => s.owner.ask('PUT', `${at}/versions/${commit}/name`, { name: called });
  const names = async (who: Who) => (await refs(who, s.film)).body.names.map((one: any) => one.name).sort(), has = async (who: Who) => (await who.ask('GET', `${at}/people/versions`)).body.people.find((one: any) => one.user.id === s.owner.id).has;
  await onto(s.owner, s.film, CUT, s.one.commit, cut);
  await name(cut.commit, 'Wrong client'); await name(s.one.commit, 'First');
  expect(await names(s.guest)).toEqual(['First', 'Wrong client']);
  expect(await has(s.guest)).toMatchObject({ commit: cut.commit, branch: CUT });
  await remove(s.owner, s.film, CUT, cut.commit);
  expect(await names(s.guest)).toEqual(['First']);
  expect(await has(s.guest)).toMatchObject({ commit: null, branch: null });
  expect([await names(s.member), await has(s.member)]).toMatchObject([['First', 'Wrong client'], { commit: cut.commit, branch: CUT }]);
  await s.owner.ask('PUT', `${at}/versions/${cut.commit}/has`, { branch: null });
  expect(await has(s.guest)).toMatchObject({ commit: null, branch: null });
  // On a version Main has too, it is still that branch they were on.
  await s.owner.ask('PUT', `${at}/versions/${s.one.commit}/has`, { branch: null });
  expect(await has(s.guest)).toMatchObject({ commit: s.one.commit, branch: null });
  await data.db.execute(sql`update project_has set branch = ${CUT}::uuid where user_id = ${s.owner.id}`);
  expect(await has(s.guest)).toMatchObject({ commit: null, branch: null });
  // Whoever had it brings what they made from it into Main.
  const kept = await commitOf({ a: 'kept' }, [s.one.commit, cut.commit]);
  expect((await pushed(s.guest, s.film, s.one.commit, kept)).status).toBe(200);
  expect(await names(s.guest)).toEqual(['First', 'Wrong client']);
  // Their own they may put back.
  const own = await commitOf({ a: 'own' }, [kept.commit]);
  await make(s.guest, s.film, SHORT, 'Theirs', kept.commit); await onto(s.guest, s.film, SHORT, kept.commit, own); await name(own.commit, 'Mine');
  await remove(s.guest, s.film, SHORT, own.commit);
  expect(await names(s.guest)).toEqual(['First', 'Mine', 'Wrong client']);
}));
