/* What a review link stores, and how each way of ending something ends it: never sooner, never the other's bytes, and never
   left behind. */
import { expect, setSystemTime, test } from 'bun:test';
import { eq, sql } from 'drizzle-orm';
import { runGc } from '../src/gc';
import { rowsOf } from '../src/db/list';
import type { Detail } from '@powermove/registry/wire';
import type { Data } from '../src/db/client';
import { notices, personKeys, projectMedia, reviews, subscriptions, workspaceMembers, workspaces } from '../src/db/schema';
import { checkout, pay } from './billing-helpers';
import { at, jpeg, mp4, type Reviewing } from './reviews-fixture';
import { GB, on, type Studio } from './storage-fixture';
import type { FakeR2 } from './r2';

const HOUR = 3_600_000, DAY = 24 * HOUR;
const keys = async (r: Reviewing) => (await r.files.list({ prefix: 'review/' })).objects.length;
const used = async (r: Reviewing, workspace = r.workspace) => (await r.owner.ask('GET', `/v2/workspaces/${workspace}/storage`)).body.used as number;
/** Days with the scheduled run in each. The plan is paid and everyone stays signed in. */
async function days(r: Reviewing, data: Data, count: number) {
  await data.db.execute(sql`update session set expires_at = now() + interval '10 years'`);
  for (let i = 0; i < count; i++) {
    setSystemTime(new Date(Date.now() + DAY));
    await data.db.execute(sql`update subscriptions set current_period_start = now() - interval '1 day', current_period_end = now() + interval '29 days'`);
    await runGc(data, r.env);
  }
}

test('every video and picture counts, and what a link lets go of is deleted, bytes and all', at(async (r, data) => {
  const link = await r.link(), before = await used(r), video = await r.send(link, mp4('one')), nova = await r.visitor(link, 'Nova'), note = await nova.write(video);
  await r.picture(link, `notes/${note.id}/still`); await r.picture(link, `notes/${note.id}/still`, r.member, jpeg(2));
  // The second picture of a note isn't kept: the first one stays.
  expect(await used(r) - before).toBe(mp4('one').length + 2 * jpeg().length);
  expect(new Uint8Array(await (await r.member.request('GET', `/v2/reviews/${link.id}/notes/${note.id}/still`)).arrayBuffer())).toEqual(jpeg());
  // The same file twice at one link is stored once, and goes when neither video has it.
  const again = await r.send(link, mp4('one'));
  expect(await used(r) - before).toBe(mp4('one').length + 3 * jpeg().length);
  await days(r, data, 1);
  expect(await keys(r)).toBe(4);
  await r.post(link, `videos/${video}/withdraw`); await days(r, data, 1);
  expect(await keys(r)).toBe(2);
  expect((await nova.play((await nova.page()).videos[0]!.src!)).status).toBe(206);
  await r.post(link, `videos/${again}/withdraw`); await days(r, data, 1);
  expect([await keys(r), await used(r)]).toEqual([0, before]);
}));

test('ending a link takes everything with it', at(async (r, data) => {
  const link = await r.link(), other = await r.link(), v = await r.send(link), kept = await r.send(other), nova = await r.visitor(link, 'Nova');
  await nova.write(v); await r.announce(link);
  await r.member.ask('POST', `/v2/reviews/${link.id}/uploads`, { kind: 'review', sha: 'a'.repeat(64), size: 5000 });
  expect((await r.member.ask('DELETE', `/v2/reviews/${link.id}`)).status).toBe(204);
  await days(r, data, 1);
  expect([await keys(r), r.files.uploads.size]).toEqual([2, 0]);
  await days(r, data, 31);
  for (const table of ['review_videos', 'review_files', 'reviews']) expect([table, rowsOf(await data.db.execute(sql`select 1 from ${sql.raw(table)}`)).length]).toEqual([table, table === 'review_files' ? 2 : 1]);
  expect(rowsOf(await data.db.execute(sql`select 1 from review_notes union all select 1 from review_visitors`))).toHaveLength(0);
  expect((await (await r.visitor(other)).page()).videos[0]!.id).toBe(kept);
}));

for (const first of ['footage', 'link'] as const) test(`the same file as footage and as a link’s video: ending the ${first} leaves the other`, at(async (r, data) => {
  const bytes = mp4('both'), sha = new Bun.CryptoHasher('sha256').update(bytes).digest('hex'), link = await r.link(r.member, { projectId: r.film, documentId: 'film' });
  await r.env.MEDIA.put(`media/${sha}`, bytes);
  await data.db.execute(sql`insert into media_blobs (sha256, key, size, ready) values (${sha}, ${`media/${sha}`}, ${bytes.length}, true)`);
  await data.db.execute(sql`insert into workspace_media (workspace_id, sha256, size, added_by, by_guest) values (${r.workspace}::uuid, ${sha}, ${bytes.length}, ${r.member.id}, false)`);
  await data.db.insert(projectMedia).values({ projectId: r.film, sha256: sha, size: bytes.length, state: 'stored', by: r.member.id, role: 'member' });
  const video = await r.send(link, bytes), nova = await r.visitor(link), { src } = (await nova.page()).videos[0]!, footage = () => r.env.MEDIA.head(`media/${sha}`);
  expect(await footage()).not.toBeNull();
  // A link doesn't take a project's bytes for its own, nor say that they are there.
  expect(await used(r)).toBeGreaterThanOrEqual(2 * bytes.length);
  if (first === 'link') {
    await r.post(link, `videos/${video}/remove`); await days(r, data, 3);
    expect(await footage()).not.toBeNull(); expect(await keys(r)).toBe(1);
  } else {
    await data.db.execute(sql`delete from project_media where sha256 = ${sha}`); await data.db.execute(sql`delete from workspace_media where sha256 = ${sha}`);
    await days(r, data, 40);
    expect(await footage()).toBeNull();
    expect((await nova.play(src!)).status).toBe(206);
  }
}));

test('a video that is two days in the making loses nothing; one nobody came back for goes after two weeks', at(async (r, data) => {
  const link = await r.link(), video = await r.announce(link), sha = await r.upload(link, mp4()), nova = await r.visitor(link);
  await r.picture(link, `videos/${video}/poster`);
  const cut = await r.link(), going = await r.announce(cut), bytes = mp4('cut'), { body: { id } } = await r.member.ask('POST', `/v2/reviews/${cut.id}/uploads`, { kind: 'review', sha: new Bun.CryptoHasher('sha256').update(bytes).digest('hex'), size: bytes.length });
  await days(r, data, 2);
  expect(await nova.page()).toMatchObject({ coming: true });
  expect((await r.ready(link, video, sha)).status).toBe(200);
  expect((await r.member.ask('PUT', `/v2/reviews/${cut.id}/uploads/${id}/parts/1`, bytes, { 'content-length': String(bytes.length) })).status).toBe(204);
  // Being made for longer still, what is up waits for as long as it does.
  const slow = await r.link(), late = await r.announce(slow), up = await r.upload(slow, mp4('slow'));
  await r.picture(slow, `videos/${late}/poster`); await days(r, data, 10);
  expect((await r.ready(slow, late, up)).status).toBe(200);
  await days(r, data, 8);
  expect((await r.member.ask('GET', `/v2/reviews/${cut.id}`)).body.videos).toMatchObject([{ id: going, state: 'withdrawn' }]);
  expect(await (await r.visitor(cut)).page()).toMatchObject({ videos: [], coming: false });
  expect([await keys(r), r.files.uploads.size]).toEqual([4, 0]);
}));

test('a file that is up and was never used goes after its three days, and a lost picture after an hour', at(async (r, data) => {
  const link = await r.link();
  await r.upload(link, mp4());
  await days(r, data, 2); expect(await keys(r)).toBe(1);
  await days(r, data, 2); expect(await keys(r)).toBe(0);
  await data.db.execute(sql`insert into review_files (id, kind, key, size) values (gen_random_uuid(), 'still', 'review/lost', 5)`); await r.files.put('review/lost', 'bytes');
  await runGc(data, r.env); expect(await keys(r)).toBe(1);
  setSystemTime(new Date(Date.now() + 2 * HOUR)); await runGc(data, r.env);
  expect(await keys(r)).toBe(0);
}));

test('a deleted project’s links are closed, come back with it, and go for good when it does', at(async (r, data) => {
  const link = await r.link(r.member, { projectId: r.film, documentId: 'film' });
  await r.send(link);
  const nova = await r.visitor(link, 'Nova'), { src } = (await nova.page()).videos[0]!, line = await nova.watch();
  expect((await r.owner.ask('DELETE', `/v2/projects/${r.film}`)).status).toBe(204);
  expect([(await nova.play(src!)).status, (await nova.ask('GET', '')).status, line.closed]).toEqual([404, 404, 4404]);
  expect((await r.member.ask('GET', `/v2/reviews/${link.id}`)).status).toBe(404);
  await days(r, data, 20); expect(await keys(r)).toBe(2);
  expect((await r.owner.ask('POST', `/v2/projects/${r.film}/restore`)).status).toBe(200);
  expect((await nova.play(src!)).status).toBe(206);
  await r.owner.ask('DELETE', `/v2/projects/${r.film}`); await days(r, data, 32);
  expect(await keys(r)).toBe(0);
}));

test('a deleted workspace’s links are closed, come back with it, and go for good when it does', at(async (r, data) => {
  const link = await r.link();
  await r.send(link);
  const nova = await r.visitor(link), { src } = (await nova.page()).videos[0]!;
  await nova.play(src!);
  await data.db.execute(sql`update subscriptions set status = 'canceled'`);
  expect((await r.owner.ask('DELETE', `/v2/workspaces/${r.workspace}`)).status).toBe(204);
  expect((await nova.play(src!)).status).toBe(404);
  expect((await r.owner.ask('POST', `/v2/workspaces/${r.workspace}/restore`)).status).toBe(200);
  expect((await nova.play(src!)).status).toBe(206);
  await r.owner.ask('DELETE', `/v2/workspaces/${r.workspace}`);
  for (let i = 0; i < 33; i++) { setSystemTime(new Date(Date.now() + DAY)); await runGc(data, r.env); }
  expect(await keys(r)).toBe(0);
}));

for (const how of ['leaves', 'deletes their account'] as const) test(`a suspended link stays whole when its sender ${how}, and goes once that is lifted`, at(async (r, data) => {
  const link = await r.link(), nova = await r.visitor(link, 'Nova');
  await nova.write(await r.send(link));
  const suspend = (at: Date | null) => data.db.update(reviews).set({ suspendedAt: at }).where(eq(reviews.id, link.id)), there = async () => [await keys(r), rowsOf(await data.db.execute(sql`select 1 from review_notes`)).length];
  await suspend(new Date());
  expect((await (how === 'leaves' ? r.member.ask('POST', `/v2/workspaces/${r.workspace}/leave`) : r.member.ask('DELETE', '/v1/me'))).status).toBe(204);
  await days(r, data, 2);
  expect(await there()).toEqual([2, 1]);
  expect((await r.member.ask('GET', `/v2/reviews/${link.id}`)).status).not.toBe(200);
  await suspend(null);
  await days(r, data, 1);
  expect(await there()).toEqual([0, 0]);
}));

test('one run deletes all that nobody has any more', at(async (r, data) => {
  await data.db.execute(sql`insert into review_files (review_id, kind, key, size, created_at) select null, 'still', 'review/' || i, 5, now() - interval '2 hours' from generate_series(1, 2500) i`);
  await r.files.put('review/2500', 'bytes');
  await days(r, data, 1);
  expect([await keys(r), rowsOf(await data.db.execute(sql`select 1 from review_files`)).length]).toEqual([0, 0]);
}));

for (const how of ['leaves', 'is removed', 'deletes their account'] as const) test(`someone ${how}: the links of what only they have end, a shared project’s go on`, at(async (r, data) => {
  const own = await r.link(), shared = await r.link(r.member, { projectId: r.film, documentId: 'film' }), others = await r.link(r.owner);
  for (const [link, who] of [[own, r.member], [shared, r.member], [others, r.owner]] as const) await r.send(link, mp4(), who);
  const at = await Promise.all([own, shared, others].map((link) => r.visitor(link))), src = await Promise.all(at.map(async (one) => (await one.page()).videos[0]!.src!)), playing = () => Promise.all(at.map(async (one, i) => (await one.play(src[i]!)).status));
  expect(await playing()).toEqual([206, 206, 206]);
  if (how === 'deletes their account') await data.db.delete(personKeys).where(eq(personKeys.userId, r.member.id));
  const answer = how === 'leaves' ? await r.member.ask('POST', `/v2/workspaces/${r.workspace}/leave`) : how === 'is removed' ? await r.owner.ask('DELETE', `/v2/workspaces/${r.workspace}/members/${r.member.id}`) : await r.member.ask('DELETE', '/v1/me');
  expect([how, answer]).toMatchObject([how, { status: 204 }]);
  expect(await playing()).toEqual([404, 206, 206]);
  expect((await r.owner.ask('GET', `/v2/reviews/${shared.id}`)).body).toMatchObject({ may: 'send', state: 'on' });
  // Back in the workspace, they don't get back what ended.
  if (how === 'leaves') { await data.db.insert(workspaceMembers).values({ workspaceId: r.workspace, userId: r.member.id, role: 'member' }); expect((await r.member.ask('GET', `/v2/reviews/${own.id}`)).status).toBe(404); }
  await days(r, data, 1);
  expect(await keys(r)).toBe(4);
}));

test('a project that moves takes its links along, and what they store counts there', at(async (r, data) => {
  const [to] = await data.db.insert(workspaces).values({ name: 'Second' }).returning();
  await data.db.insert(workspaceMembers).values({ workspaceId: to!.id, userId: r.owner.id, role: 'owner' });
  await data.db.insert(subscriptions).values({ id: 'sub2', userId: r.owner.id, workspaceId: to!.id, stripeCustomerId: 'cus2', stripePriceId: 'price', plan: 'aero', status: 'active', currentPeriodStart: new Date(Date.now() - DAY), currentPeriodEnd: new Date(Date.now() + 90 * DAY), stripeUpdatedAt: new Date() });
  const link = await r.link(r.member, { projectId: r.film, documentId: 'film' }), stays = await r.link();
  await r.send(link); await r.send(stays);
  const nova = await r.visitor(link, 'Nova'), weighs = mp4().length + jpeg().length, before = [await used(r), await used(r, to!.id)];
  expect((await r.owner.ask('POST', `/v2/projects/${r.film}/move`, { workspaceId: to!.id })).status).toBe(200);
  expect([await used(r), await used(r, to!.id)]).toEqual([before[0]! - weighs, before[1]! + weighs]);
  expect((await nova.page())).toMatchObject({ videos: [{ number: 1 }], me: { name: 'Nova' } });
  expect((await r.owner.ask('GET', `/v2/reviews/${link.id}`)).body.workspaceId).toBe(to!.id);
  // Its maker isn't in the new workspace, and it isn't theirs any more.
  expect((await r.member.ask('GET', `/v2/reviews/${link.id}`)).status).toBe(404);
  await days(r, data, 1);
  expect(await keys(r)).toBe(4);
}));

test('without Aero nothing new is made or sent; what there is can still be read and ended', at(async (r, data) => {
  const link = await r.link(), v1 = await r.send(link), waiting = await r.announce(link), nova = await r.visitor(link, 'Nova');
  await r.picture(link, `videos/${waiting}/poster`);
  for (const plan of ['aerolite', null]) {
    await data.db.update(subscriptions).set(plan ? { plan } : { status: 'canceled', currentPeriodEnd: new Date(Date.now() - 1) });
    const refused = [
      await r.member.ask('POST', `/v2/workspaces/${r.workspace}/reviews`, { id: crypto.randomUUID(), documentId: 'x', comp: 'main', client: 'x', title: 'y' }), await r.member.ask('POST', `/v2/reviews/${link.id}/uploads`, { kind: 'review', sha: 'b'.repeat(64), size: 5000 }),
      await r.member.ask('POST', `/v2/reviews/${link.id}/videos`, { id: crypto.randomUUID(), width: 64, height: 36, frameRate: { num: 24, den: 1 }, frames: 1, audio: false, commit: null, comp: 'main', range: { start: 0, end: 1 }, done: [] }),
    ];
    expect(refused.map(({ status, body }) => [status, body.error.code])).toEqual(Array(3).fill([402, 'plan_required']));
    expect((await r.member.ask('GET', `/v2/reviews/${link.id}`)).body.state).toBe('lapsed');
    // The client watches and writes as before.
    expect((await nova.play((await nova.page()).videos[0]!.src!)).status).toBe(206);
    await nova.write(v1);
  }
  expect((await r.post(link, `videos/${waiting}/withdraw`)).status).toBe(200);
  expect((await r.member.ask('DELETE', `/v2/reviews/${link.id}`)).status).toBe(204);
}));

/* Money: the plan ends, or goes down, as Stripe says it does. */
async function sent(t: Studio, data: Data, gb: number) {
  const files = t.s.env.REVIEWS as unknown as FakeR2, [review, video, poster, still] = Array.from({ length: 4 }, () => crypto.randomUUID()) as [string, string, string, string], v = crypto.randomUUID(), hash = crypto.randomUUID();
  for (const id of [video, poster, still]) await files.put(`review/${id}`, 'bytes');
  await data.db.execute(sql`insert into reviews (id, workspace_id, document_id, comp, client, title, secret_hash, secret_locked, download, by) values (${review}::uuid, ${t.id}::uuid, 'film', 'main', 'Nova', 'Spring', ${hash}, 'x', false, ${t.s.user.id})`);
  await data.db.execute(sql`insert into review_files (id, review_id, kind, key, sha256, size, by) values (${video}::uuid, ${review}::uuid, 'video', ${`review/${video}`}, ${'a'.repeat(64)}, ${gb * GB}, ${t.s.user.id}), (${poster}::uuid, ${review}::uuid, 'poster', ${`review/${poster}`}, null, 1000, ${t.s.user.id}), (${still}::uuid, ${review}::uuid, 'still', ${`review/${still}`}, null, 1000, ${t.s.user.id})`);
  await data.db.execute(sql`insert into review_videos (review_id, id, number, state, comp, range_start, range_end, width, height, rate_num, rate_den, frames, audio, by, ready_at, file_id, poster_id) values (${review}::uuid, ${v}::uuid, 1, 'ready', 'main', 0, 1, 64, 36, 24, 1, 48, true, ${t.s.user.id}, now(), ${video}::uuid, ${poster}::uuid)`);
  await data.db.execute(sql`with who as (insert into review_visitors (review_id, token_hash, name, face, colour) values (${review}::uuid, 'x', 'Nova', 'pip', 'red') returning id) insert into review_notes (review_id, id, video_id, visitor_id, frame, text, ink, still_id) select ${review}::uuid, gen_random_uuid(), ${v}::uuid, id, 3, 'Longer', '[]', ${still}::uuid from who`);
  const state = async () => { const { videos, notes, state } = await (await t.s.request(`/v2/reviews/${review}`, {}, t.s.user.headers)).json() as any; return [state, videos[0].state, notes.all]; };
  return { state, there: async () => Promise.all([video, poster, still].map(async (id) => await files.head(`review/${id}`) !== null)) };
}
/** What the notices of each kind say of videos at review links. */
const said = async (data: Data) => {
  const all: Record<string, unknown[]> = {};
  for (const { kind, detail } of await data.db.select().from(notices)) { const { footage } = detail as Detail, of = all[kind] ??= []; if (!of.includes(footage?.sent)) of.push(footage?.sent); }
  return all;
};
const removing = (t: Studio) => { (t.s.env as { STORAGE_REMOVAL?: string }).STORAGE_REMOVAL = '1'; };

test('a plan that ends: links work for the same 30 days, then their videos go, and notes and their pictures stay', on(async (t, data) => {
  removing(t);
  const link = await sent(t, data, 20);
  await t.s.stripe.end(t.subscription);
  await t.pass(29);
  expect(await link.state()).toEqual(['lapsed', 'ready', 1]);
  expect(t.mails().filter(({ to }) => to === 'jude@example.com')).toHaveLength(3);
  await t.pass(3);
  expect(await link.state()).toEqual(['lapsed', 'removed', 1]);
  // Paid in the two days after, it is all back.
  await pay(t.s, await checkout(t.s, t.as(t.s.user)));
  expect(await link.state()).toEqual(['on', 'ready', 1]);
  expect(await link.there()).toEqual([true, true, true]);
}));

test('a plan that ends and nobody pays: the bytes of the videos go, and nothing else', on(async (t, data) => {
  removing(t);
  const link = await sent(t, data, 20);
  await t.s.stripe.end(t.subscription);
  await t.pass(1);
  expect((await t.storage()).ending).toMatchObject({ onlyReviews: true });
  await t.pass(39);
  expect(await link.state()).toEqual(['lapsed', 'removed', 1]);
  expect(await link.there()).toEqual([false, true, true]);
  // The notice and the log call them what they are.
  expect(await said(data)).toEqual({ footage_ending: ['only'], footage_removed: ['only'] });
}));

test('a plan that ends with footage beside the videos of links: the notice says that both go', on(async (t, data) => {
  removing(t);
  await t.footage(1); await sent(t, data, 1);
  await t.s.stripe.end(t.subscription);
  await t.pass(1);
  expect(await said(data)).toEqual({ footage_ending: ['too'] });
  expect((await t.storage()).ending).toMatchObject({ why: 'plan', onlyReviews: false });
}));

test('down to Aerolite with footage that only just doesn’t fit beside the pictures of links: footage goes too, and the page says so', on(async (t, data) => {
  removing(t);
  await t.footage(10); await sent(t, data, 1);
  await t.s.stripe.switchPlan(t.subscription, 'powermove_aerolite_monthly');
  await t.pass(1);
  expect(await said(data)).toEqual({ footage_ending: ['too'] });
  expect((await t.storage()).ending).toMatchObject({ onlyReviews: false });
}));

test('down to Aerolite: the videos of links go in 30 days whatever room there is, footage that fits stays', on(async (t, data) => {
  removing(t);
  const file = await t.footage(1), link = await sent(t, data, 1);
  await t.s.stripe.switchPlan(t.subscription, 'powermove_aerolite_monthly');
  const each = async () => { if (t.s.stripe.state.subscriptions.get(t.subscription)!.items.data[0].current_period_end * 1000 <= Date.now()) await t.s.stripe.renew(t.subscription); };
  await t.pass(29, { each });
  expect(await link.state()).toEqual(['lapsed', 'ready', 1]);
  expect((await t.storage()).ending).toMatchObject({ why: 'plan', onlyReviews: true });
  await t.pass(12, { each });
  expect(await link.state()).toEqual(['lapsed', 'removed', 1]);
  expect(await link.there()).toEqual([false, true, true]);
  expect(await t.fate(file)).toBe('stored');
}));
